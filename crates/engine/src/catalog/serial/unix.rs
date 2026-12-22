use super::known;
use anyhow::{Context, Result, ensure};
#[cfg(target_os = "linux")]
use std::{fs, os::unix::fs::MetadataExt, path::Path};
use std::{
    fs::File,
    io,
    mem::MaybeUninit,
    os::{
        fd::AsRawFd,
        unix::fs::{FileTypeExt, OpenOptionsExt},
    },
    path::PathBuf,
};

pub(super) struct Device {
    node: PathBuf,
    #[cfg(target_os = "linux")]
    sysfs: PathBuf,
    #[cfg(target_os = "macos")]
    entry: u64,
    pid: u16,
}

#[cfg(target_os = "linux")]
fn product(tty: &Path) -> Option<u16> {
    let interface = tty.join("device").canonicalize().ok()?;
    let usb = interface.parent()?;
    if fs::read_to_string(usb.join("idVendor")).ok()?.trim() != "1532" {
        return None;
    }
    let id = fs::read_to_string(usb.join("idProduct")).ok()?;
    let pid = u16::from_str_radix(id.trim(), 16).ok()?;
    (known(pid) && crate::catalog::units::usb_parent(pid, usb)).then_some(pid)
}

#[cfg(target_os = "macos")]
pub(super) fn devices() -> Result<Vec<(u16, Device)>> {
    Ok(crate::mac::ports::enumerate()?
        .into_iter()
        .filter(|(pid, _, _)| known(*pid))
        .map(|(pid, node, entry)| (pid, Device { pid, node, entry }))
        .collect())
}
#[cfg(target_os = "linux")]
pub(super) fn devices() -> Result<Vec<(u16, Device)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/sys/class/tty")? {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_str()
            .and_then(|s| s.strip_prefix("ttyACM"))
            .and_then(|n| n.parse::<u32>().ok())
            .is_none()
        {
            continue;
        }
        let sysfs = entry.path().canonicalize()?;
        if let Some(pid) = product(&sysfs) {
            found.push((
                pid,
                Device {
                    node: Path::new("/dev").join(name),
                    sysfs,
                    pid,
                },
            ));
        }
    }
    Ok(found)
}

pub(super) struct Port {
    pub(super) file: File,
    settings: libc::termios,
}

impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: the saved settings came from this tty and the file is
        // still open. Release the exclusive tty mode even on protocol errors.
        unsafe {
            libc::tcsetattr(self.file.as_raw_fd(), libc::TCSANOW, &self.settings);
            libc::ioctl(self.file.as_raw_fd(), libc::TIOCNXCL as _);
        }
    }
}

pub(super) fn open(device: Device, two_stops: bool) -> Result<Port> {
    let file = File::options()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_NOCTTY)
        .open(&device.node)?;
    let metadata = file.metadata()?;
    #[cfg(target_os = "linux")]
    {
        let dev = metadata.rdev();
        let path = PathBuf::from(format!(
            "/sys/dev/char/{}:{}",
            libc::major(dev),
            libc::minor(dev)
        ));
        ensure!(
            metadata.file_type().is_char_device()
                && path.canonicalize()? == device.sysfs
                && product(&device.sysfs) == Some(device.pid),
            "Serial device changed during discovery"
        );
    }
    #[cfg(target_os = "macos")]
    ensure!(
        metadata.file_type().is_char_device()
            && devices()?.iter().any(|(pid, d)| *pid == device.pid
                && device.entry == d.entry
                && device.node == d.node),
        "Serial device changed during discovery"
    );
    file.try_lock().context("Serial port in use")?;
    let fd = file.as_raw_fd();
    // SAFETY: tcgetattr initializes settings on success. The owned file
    // remains open through setup, the exchange and termios restoration.
    unsafe {
        let mut settings = MaybeUninit::uninit();
        if libc::tcgetattr(fd, settings.as_mut_ptr()) != 0
            || libc::ioctl(fd, libc::TIOCEXCL as _) != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let mut settings = settings.assume_init();
        let port = Port { file, settings };
        libc::cfmakeraw(&mut settings);
        settings.c_iflag &= !(libc::IXOFF | libc::IXANY);
        settings.c_cflag &= !libc::CRTSCTS;
        settings.c_cflag |= libc::CLOCAL | libc::CREAD;
        if two_stops {
            settings.c_cflag |= libc::CSTOPB;
        } else {
            settings.c_cflag &= !libc::CSTOPB;
        }
        if libc::cfsetispeed(&mut settings, libc::B115200) != 0
            || libc::cfsetospeed(&mut settings, libc::B115200) != 0
            || libc::tcsetattr(fd, libc::TCSANOW, &settings) != 0
        {
            return Err(io::Error::last_os_error().into());
        }
        Ok(port)
    }
}
