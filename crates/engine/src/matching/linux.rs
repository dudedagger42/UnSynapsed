//! On a native X11 desktop the master pointer has no physical identity.
//! Prefer XI2 source IDs there. On Wayland use readable relative mouse
//! event nodes only. Never grab an input device or request higher privileges.
use super::*;
use anyhow::Context;
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::{FileTypeExt, OpenOptionsExt},
    path::Path,
};
mod x11;

pub(super) fn compare(
    pid: u16,
    base: u16,
    update: impl Fn(Progress) -> Result<bool>,
) -> Result<()> {
    if std::env::var_os("WAYLAND_DISPLAY").is_none()
        && let Ok(session) = x11::Session::open(pid)
    {
        return session.run(base, update);
    }
    let mut mice = Vec::new();
    for entry in fs::read_dir("/sys/class/input")?.flatten() {
        let name = entry.file_name();
        let Some(n) = name
            .to_str()
            .and_then(|v| v.strip_prefix("event"))
            .and_then(|v| v.parse::<usize>().ok())
        else {
            continue;
        };
        let info = entry.path().join("device");
        let Some(target) = sensor(&info, pid) else {
            continue;
        };
        let Ok(file) = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(Path::new("/dev/input").join(name))
        else {
            continue;
        };
        if file.metadata()?.file_type().is_char_device() {
            mice.push((n, file, target));
        }
    }
    ensure!(
        mice.iter().any(|(_, _, v)| *v) && mice.iter().any(|(_, _, v)| !*v),
        "Two readable mouse sensors are required. Connect both mice or use Compare movement or Known DPI instead."
    );
    let mut m = Measure::new(base);
    loop {
        for (id, file, selected) in &mut mice {
            drain(file, |x, y| m.add(*selected, *id, x, y))?;
        }
        if update(m.poll()?)? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn sensor(path: &Path, pid: u16) -> Option<bool> {
    let hex = |field: &str| {
        let value = fs::read_to_string(path.join(field)).ok()?;
        u32::from_str_radix(value.trim(), 16).ok()
    };
    let mask = fs::read_to_string(path.join("capabilities/rel")).ok()?;
    // Both REL_X and REL_Y, and a mouse handler. A keyboard with a scroll
    // wheel or a touchpad with absolute contacts is not a reference mouse.
    if u64::from_str_radix(mask.split_whitespace().next_back()?, 16).ok()? & 3 != 3
        || !fs::read_dir(path).ok()?.flatten().any(|v| {
            v.file_name()
                .to_str()
                .is_some_and(|s| s.starts_with("mouse"))
        })
    {
        return None;
    }
    Some(hex("id/vendor")? == 0x1532 && hex("id/product")? == u32::from(pid))
}
fn drain(file: &mut File, mut add: impl FnMut(i32, i32) -> Result<()>) -> Result<()> {
    const SIZE: usize = size_of::<libc::input_event>();
    let mut buf = [0; SIZE * 128];
    for _ in 0..16 {
        let count = match file.read(&mut buf) {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
            result => result.context("A mouse disconnected during calibration")?,
        };
        ensure!(count != 0 && count % SIZE == 0, "Incomplete motion report");
        for row in buf[..count].chunks_exact(SIZE) {
            // timestamp size depends on ABI. The final fields always occupy 8 bytes.
            let data = &row[SIZE - 8..];
            let kind = u16::from_ne_bytes([data[0], data[1]]);
            let code = u16::from_ne_bytes([data[2], data[3]]);
            ensure!(
                (kind, code) != (0, 3),
                "Motion packets were dropped. Try a slower sweep."
            );
            if kind == 2 && code <= 1 {
                let v = i32::from_ne_bytes(data[4..].try_into()?);
                if code == 0 {
                    add(v, 0)?;
                } else {
                    add(0, v)?;
                }
            }
        }
    }
    anyhow::bail!("Too many reports. Try a slower sweep.")
}
