//! Only consider evdev nodes below the HID interface proven in the passive
//! test. In particular, never enumerate or grab all keyboards in a seat.
use super::{ABS, KEY, MEDIA_DOWN, MEDIA_UP, MSC, REL, Virtual, WHEEL, WHEEL_HI};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io,
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::Path,
};

const E: u32 = b'E' as u32;
const U: u32 = b'U' as u32;
const STATE: libc::Ioctl = libc::_IOR::<Bits>(E, 0x18);
const DEVICE: libc::Ioctl = libc::_IOR::<libc::input_id>(E, 0x02);
const GRAB: libc::Ioctl = libc::_IOW::<i32>(E, 0x90);
const ABS_VOLUME: u16 = 32;
type Bits = [u8; libc::KEY_CNT / 8];

fn check(status: i32) -> io::Result<()> {
    if status < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn bitmap(fd: RawFd, request: libc::Ioctl) -> Result<Vec<u16>> {
    let mut bits: Bits = [0; size_of::<Bits>()];
    // SAFETY: all callers use EVIOCGKEY or EVIOCGBIT with sizeof(Bits).
    check(unsafe { libc::ioctl(fd, request, bits.as_mut_ptr()) })?;
    Ok((0..bits.len() * 8)
        .filter(|i| bits[i / 8] & (1 << (i % 8)) != 0)
        .map(|i| i as u16)
        .collect())
}
fn capabilities(fd: RawFd, ty: u16) -> Result<Vec<u16>> {
    bitmap(fd, libc::_IOR::<Bits>(E, 0x20 + u32::from(ty)))
}

struct Caps {
    key: Vec<u16>,
    rel: Vec<u16>,
    abs: Vec<u16>,
    msc: Vec<u16>,
}
impl Caps {
    fn read(fd: RawFd) -> Result<Self> {
        Ok(Self {
            key: capabilities(fd, KEY)?,
            rel: capabilities(fd, REL)?,
            abs: capabilities(fd, ABS)?,
            msc: capabilities(fd, MSC)?,
        })
    }
    fn usable(&self, media: bool) -> Result<bool> {
        let volume = self.key.contains(&MEDIA_UP) && self.key.contains(&MEDIA_DOWN);
        let wheel = self.rel.contains(&WHEEL) || self.rel.contains(&WHEEL_HI);
        if !(if media {
            volume
        } else {
            wheel || volume && self.abs.contains(&ABS_VOLUME)
        }) {
            return Ok(false);
        }
        // Reject typing, gamepad and mixed pointer/consumer nodes. A dedicated
        // USB mouse interface can have motion and buttons alongside the dial.
        ensure!(!self.key.iter().any(|&k| matches!(k, 2..=13 | 16..=27 | 29..=54 | 56..=58 | 97 | 100 | 125 | 126 | 0x130..=0x13f)),
            "Linux combined the wheel with typing or gamepad input. Cannot isolate it safely.");
        ensure!(
            !media || !wheel && !self.rel.iter().any(|&v| matches!(v, 0 | 1)),
            "Volume and a pointer share one Linux input. Cannot isolate the wheel."
        );
        ensure!(
            self.abs.iter().all(|&a| a == ABS_VOLUME),
            "The wheel shares an input with other axes."
        );
        Ok(true)
    }
    fn mirror(&self, source: RawFd) -> Result<Virtual> {
        Virtual::create(b"UnSynapsed wheel passthrough", |fd| {
            for (ty, list, nr) in [
                (KEY, &self.key, 101),
                (REL, &self.rel, 102),
                (ABS, &self.abs, 103),
                (MSC, &self.msc, 104),
            ] {
                if list.is_empty() {
                    continue;
                }
                // SAFETY: UI_SET_EVBIT and UI_SET_*BIT take integer arguments
                // for the new virtual device. No writes to the physical fd.
                unsafe {
                    check(libc::ioctl(fd, libc::_IOW::<i32>(U, 100), i32::from(ty)))?;
                    for &code in list {
                        check(libc::ioctl(fd, libc::_IOW::<i32>(U, nr), i32::from(code)))?;
                        if ty == ABS {
                            let mut setup: libc::uinput_abs_setup = std::mem::zeroed();
                            setup.code = code;
                            check(libc::ioctl(
                                source,
                                libc::_IOR::<libc::input_absinfo>(E, 0x40 + u32::from(code)),
                                &raw mut setup.absinfo,
                            ))?;
                            check(libc::ioctl(
                                fd,
                                libc::_IOW::<libc::uinput_abs_setup>(U, 4),
                                &setup,
                            ))?;
                        }
                    }
                }
            }
            Ok(())
        })
    }
}

fn numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn inputs(pid: u16, parent: &Path) -> Result<Vec<(File, Caps)>> {
    let mut found = Vec::new();
    for input in fs::read_dir(parent.join("input")).context("No Linux input node")? {
        let input = input?;
        if !numbered(&input.file_name().to_string_lossy(), "input") {
            continue;
        }
        for entry in fs::read_dir(input.path())? {
            let entry = entry?;
            if !numbered(&entry.file_name().to_string_lossy(), "event") {
                continue;
            }
            let path = Path::new("/dev/input").join(entry.file_name());
            let file = File::options()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
                .open(&path)
                .with_context(|| {
                    format!("Cannot read the input interface at {}", path.display())
                })?;
            let meta = file.metadata()?;
            let node = format!(
                "/sys/dev/char/{}:{}",
                libc::major(meta.rdev()),
                libc::minor(meta.rdev())
            );
            ensure!(
                meta.file_type().is_char_device()
                    && Path::new(&node).canonicalize()? == entry.path().canonicalize()?,
                "Input device changed"
            );
            let fd = file.as_raw_fd();
            // SAFETY: EVIOCGID fills one input_id on this open file.
            let id = unsafe {
                let mut id: libc::input_id = std::mem::zeroed();
                check(libc::ioctl(fd, DEVICE, &mut id))?;
                id
            };
            ensure!(
                id.bustype == 3 && id.vendor == 0x1532 && id.product == pid,
                "Unexpected input device"
            );
            let caps = Caps::read(fd)?;
            found.push((file, caps));
        }
    }
    Ok(found)
}

pub(super) struct Grab {
    pub(super) file: File,
    pub(super) mirror: Virtual,
    pub(super) high_res: bool,
}

impl Grab {
    pub(super) fn open(pid: u16, hidraw: &Path, media: bool) -> Result<Self> {
        let name = hidraw
            .file_name()
            .and_then(|s| s.to_str())
            .context("Invalid hidraw path")?;
        ensure!(
            hidraw.parent() == Some(Path::new("/dev")) && numbered(name, "hidraw"),
            "Unexpected hidraw path"
        );
        let parent = Path::new("/sys/class/hidraw")
            .join(name)
            .join("device")
            .canonicalize()?;
        let mut candidate = None;
        for (file, caps) in inputs(pid, &parent)? {
            let fd = file.as_raw_fd();
            if !caps.usable(media)? {
                continue;
            }
            ensure!(
                candidate.is_none(),
                "Multiple Linux inputs match the same wheel"
            );
            ensure!(
                capabilities(fd, 0)?
                    .iter()
                    .all(|&t| matches!(t, 0 | KEY | REL | ABS | MSC | 20)),
                "Wheel shares an unsupported Linux interface"
            );
            candidate = Some((file, caps));
        }
        let (file, caps) = candidate.context("Linux did not expose an isolated volume wheel")?;
        let fd = file.as_raw_fd();
        let mirror = caps.mirror(fd)?;
        exclusive(&file)?;
        Ok(Self {
            file,
            mirror,
            high_res: caps.rel.contains(&WHEEL_HI),
        })
    }
}

fn exclusive(file: &File) -> Result<()> {
    let fd = file.as_raw_fd();
    ensure!(
        bitmap(fd, STATE)?.is_empty(),
        "Release all controls before testing."
    );
    // SAFETY: EVIOCGRAB takes a scalar. Closing this exact file also
    // releases the grab on errors, a disconnect, or process exit.
    check(unsafe { libc::ioctl(fd, GRAB, 1) }).context("This input is already in use")?;
    // evdev starts queueing as soon as the file is opened. A completed
    // frame that predates EVIOCGRAB already reached the desktop. Never
    // forward it again through the virtual device.
    let mut pending = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one live pollfd inspected without waiting.
    let ready = unsafe { libc::poll(&mut pending, 1, 0) };
    check(ready)?;
    ensure!(
        ready == 0 && bitmap(fd, STATE)?.is_empty(),
        "The device was active during setup. Release the controls and try again."
    );

    Ok(())
}

impl Drop for Grab {
    fn drop(&mut self) {
        // SAFETY: the owning fd and virtual output still exist.
        unsafe {
            libc::ioctl(self.file.as_raw_fd(), GRAB, 0);
        }
    }
}

fn usb_number(path: &Path, name: &str) -> Option<u16> {
    u16::from_str_radix(fs::read_to_string(path.join(name)).ok()?.trim(), 16).ok()
}

impl Caps {
    fn pad_source(&self, pid: u16, interface: usize) -> Result<bool> {
        use crate::catalog::onboard::keypad;
        // Separate consumer and multimedia collections are left untouched.
        if interface == 2 {
            return Ok(!keypad::side(pid)
                && self.key.contains(&0x112)
                && self.rel.contains(&WHEEL)
                && self.abs.is_empty());
        }
        if !self.key.contains(&103) && !self.key.contains(&17) && !self.key.contains(&2) {
            return Ok(false);
        }
        ensure!(
            interface < 2
                && keypad::switches(pid)
                    .iter()
                    .all(|&(_, _, code)| self.key.contains(&code))
                && (keypad::side(pid) || [103, 108, 105, 106].iter().all(|k| self.key.contains(k)))
                && self.abs.is_empty()
                && self.rel.is_empty(),
            "This is not a separate keypad switch interface."
        );
        Ok(true)
    }
}

/// Only gaming keypads with a known layout and a single physical USB parent.
/// No enumeration of unrelated /dev/input events or global grabs.
pub(super) fn keypad_sources(
    pid: u16,
    plan: crate::catalog::onboard::keypad::Plan,
) -> Result<Vec<(usize, File)>> {
    use crate::catalog::onboard::keypad;
    ensure!(plan.valid_for(pid), "Unsupported USB keypad");
    let mut device = None;
    for entry in fs::read_dir("/sys/bus/usb/devices")? {
        let path = entry?.path();
        if usb_number(&path, "idVendor") == Some(0x1532)
            && usb_number(&path, "idProduct") == Some(pid)
            && crate::catalog::units::usb_parent(pid, &path)
        {
            ensure!(device.is_none(), "Connect just one keypad of this model");
            device = Some(path.canonicalize()?);
        }
    }
    let parent = device.context("Connect this keypad using USB")?;
    let mut files = Vec::new();
    let mut seen = [false; 3];
    for entry in fs::read_dir(&parent)? {
        let interface = entry?.path();
        let Some(n @ 0..=2) = usb_number(&interface, "bInterfaceNumber").map(usize::from) else {
            continue;
        };
        let Some(n) = keypad::source(pid, n) else {
            continue;
        };
        if !(if n == 2 { plan.wheel() } else { plan.keys() })
            || usb_number(&interface, "bInterfaceClass") != Some(3)
        {
            continue;
        }
        let expected = format!("0003:1532:{pid:04X}.");
        for child in fs::read_dir(interface)? {
            let child = child?;
            if !child
                .file_name()
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with(&expected)
            {
                continue;
            }
            let path = child.path().canonicalize()?;
            ensure!(path.starts_with(&parent), "The keypad USB path changed");
            for (file, caps) in inputs(pid, &path)? {
                if !caps.pad_source(pid, n)? {
                    continue;
                }
                ensure!(!seen[n], "Ambiguous keypad source");
                seen[n] = true;
                files.push((n, file));
            }
        }
    }
    ensure!(
        (!plan.keys() || (seen[0] && seen[1])) && (!plan.wheel() || seen[2]),
        "Linux did not expose the expected keypad interfaces"
    );
    for (_, file) in &files {
        exclusive(file)?;
    }
    Ok(files)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_combined_typing_and_sibling_mouse_collections() {
        let mut c = Caps {
            key: vec![113, 114, 115],
            rel: vec![],
            abs: vec![],
            msc: vec![4],
        };
        assert!(c.usable(true).unwrap());
        assert!(!c.usable(false).unwrap());
        c.key.push(30);
        assert!(c.usable(true).is_err());
        c.key.pop();
        c.rel.extend([0, 1, 8, 11]);
        assert!(c.usable(true).is_err());
        assert!(c.usable(false).unwrap());
        c.abs.push(0);
        assert!(c.usable(false).is_err());
        for s in ["event", "event123/other", "eventx", "hidraw0"] {
            assert!(!numbered(s, "event"));
        }
        assert!(numbered("event32", "event"));
    }
}
