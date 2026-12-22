//! The window owns the hardware worker even while hidden. File locks are
//! released by the OS on crashes. Never remove a lock file while it is in use.
use anyhow::{Context, Result, bail, ensure};
#[cfg(test)]
mod tests;
use std::{
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
};

pub struct Instance {
    root: PathBuf,
    // Remove the old endpoint before allowing a new owner to bind it.
    listener: Option<platform::Listener>,
    owner: File,
    // Serialize launches until the first window has an activation endpoint.
    starting: Option<File>,
}

fn root() -> Result<PathBuf> {
    let base = directories::BaseDirs::new().context("No local data directory")?;
    // Keep instance locks and the activation endpoint out of profile backups.
    let root = base.data_local_dir().join("UnSynapsed-runtime");
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&root)?;
    ensure!(root.symlink_metadata()?.is_dir(), "Invalid runtime folder");
    Ok(root)
}

fn file(root: &Path, name: &str) -> Result<File> {
    Ok(File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(name))?)
}

fn gate(root: &Path) -> Result<File> {
    let guard = file(root, "start.lock")?;
    guard.lock()?;
    Ok(guard)
}

fn claim(root: &Path) -> Result<Option<File>> {
    let owner = file(root, "hardware.lock")?;
    match owner.try_lock() {
        Ok(()) => Ok(Some(owner)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

impl Instance {
    pub fn start(restart: bool) -> Result<Option<Self>> {
        Self::start_at(root()?, restart, platform::activate)
    }

    fn start_at(
        root: PathBuf,
        restart: bool,
        activate: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<Option<Self>> {
        // The supervisor holds start.lock until its child confirms a painted
        // frame. Even that child must obtain the exclusive hardware lock.
        let starting = if restart { None } else { Some(gate(&root)?) };
        let Some(owner) = claim(&root)? else {
            if restart {
                bail!("Could not transfer ownership during restart")
            }
            activate(&root)?;
            return Ok(None);
        };
        Ok(Some(Self {
            root,
            owner,
            starting,
            listener: None,
        }))
    }

    pub fn attach(&mut self, cc: &eframe::CreationContext<'_>) -> Result<()> {
        self.listener = Some(platform::listen(&self.root, cc)?);
        self.starting = None;
        Ok(())
    }

    pub fn handoff(mut self) -> Result<File> {
        let guard = match self.starting.take() {
            Some(guard) => guard,
            None => gate(&self.root)?,
        };
        self.listener = None;
        drop(self.owner);
        Ok(guard)
    }
}

/// Inventory only enumerates interfaces. These commands also issue device
/// reports and must not compete with the desktop or a second diagnostic.
pub fn diagnostic(command: &str) -> Result<Option<(File, File)>> {
    if !matches!(
        command,
        "--status"
            | "--read-controls"
            | "--check-device"
            | "--check-lighting"
            | "--probe"
            | "--device-report"
    ) {
        return Ok(None);
    }
    diagnostic_at(&root()?).map(Some)
}

fn diagnostic_at(root: &Path) -> Result<(File, File)> {
    let guard = file(root, "start.lock")?;
    guard
        .try_lock()
        .context("Another diagnostic or a restart is in progress")?;
    let owner = claim(root)?
        .context("The desktop is using the device. Exit UnSynapsed before running this check.")?;
    // Keep launchers waiting for this command, never try to activate it.
    Ok((owner, guard))
}

#[cfg(windows)]
mod platform {
    use super::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    pub struct Listener;

    pub fn listen(root: &Path, cc: &eframe::CreationContext<'_>) -> Result<Listener> {
        let RawWindowHandle::Win32(window) = cc.window_handle()?.as_raw() else {
            bail!("Expected a Windows desktop window");
        };
        let pid = std::process::id();
        fs::write(root.join("window"), format!("{pid} {}", window.hwnd))?;
        Ok(Listener)
    }

    pub fn activate(root: &Path) -> Result<()> {
        let record = fs::read_to_string(root.join("window"))?;
        let (pid, window) = record.split_once(' ').context("Missing window ID")?;
        let pid = pid.parse::<u32>()?;
        let hwnd = window.parse::<isize>()? as windows_sys::Win32::Foundation::HWND;
        // Only request activation of the registered window. Forward no
        // arguments, device actions, file paths or other user data.
        unsafe {
            let mut actual = 0;
            ensure!(
                GetWindowThreadProcessId(hwnd, &mut actual) != 0 && pid == actual,
                "Previous window is closing"
            );
            AllowSetForegroundWindow(pid);
            let show = if IsIconic(hwnd) != 0 {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            ShowWindowAsync(hwnd, show);
            SetForegroundWindow(hwnd);
            // Also synchronize eframe visibility after a tray hide.
            ensure!(
                PostMessageW(hwnd, crate::tray::ACTIVATE, 0, 0) != 0,
                "Could not activate the existing window"
            );
        }
        Ok(())
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use crate::tray::WindowMode;
    use eframe::egui::Context;
    use std::os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt},
        net::UnixDatagram,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    pub struct Listener {
        path: PathBuf,
        stopping: Arc<AtomicBool>,
    }

    pub fn listen(root: &Path, cc: &eframe::CreationContext<'_>) -> Result<Listener> {
        bind(root, cc.egui_ctx.clone(), WindowMode::for_window(cc))
    }

    pub(super) fn endpoint(root: &Path) -> Result<PathBuf> {
        let path = root.join("show.sock");
        // macOS has 104 bytes for the socket path including its terminator.
        // Keep long home and XDG paths usable without relocating the locks.
        if path.as_os_str().len() < 104 {
            return Ok(path);
        }
        let meta = root.metadata()?;
        let uid = unsafe { libc::geteuid() };
        let dir = Path::new("/tmp").join(format!(
            "UnSynapsed-{uid}-{:x}-{:x}",
            meta.dev(),
            meta.ino()
        ));
        match fs::DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            _ => {}
        }
        let meta = dir.symlink_metadata()?;
        ensure!(
            meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0,
            "Invalid private activation directory"
        );
        Ok(dir.join("show.sock"))
    }

    pub(super) fn bind(root: &Path, ctx: Context, window: WindowMode) -> Result<Listener> {
        let path = endpoint(root)?;
        if let Ok(meta) = path.symlink_metadata() {
            ensure!(meta.file_type().is_socket(), "Unexpected activation file");
            fs::remove_file(&path)?;
        }
        let socket = UnixDatagram::bind(&path)?;
        let stopping = Arc::new(AtomicBool::new(false));
        let listener = Listener {
            path,
            stopping: stopping.clone(),
        };
        std::thread::Builder::new()
            .name("show-window".into())
            .spawn(move || {
                let mut buf = [0; 2];
                loop {
                    let received = socket.recv(&mut buf);
                    if stopping.load(Ordering::Acquire) {
                        break;
                    }
                    match received {
                        Ok(1) if buf[0] == 1 => window.show(&ctx),
                        Ok(_) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })?;
        Ok(listener)
    }

    pub fn activate(root: &Path) -> Result<()> {
        send(&endpoint(root)?)
    }

    fn send(path: &Path) -> Result<()> {
        let sender = UnixDatagram::unbound()?;
        sender.set_nonblocking(true)?;
        sender.send_to(&[1], path)?;
        Ok(())
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            self.stopping.store(true, Ordering::Release);
            let _ = send(&self.path);
            let _ = fs::remove_file(&self.path);
        }
    }
}
