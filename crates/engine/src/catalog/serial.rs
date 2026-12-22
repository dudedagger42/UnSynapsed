//! Serial interfaces are matched to a Razer USB parent. Never scan or open
//! an arbitrary port by number or try unrelated protocols during discovery.
use anyhow::{Context, Result, ensure};
use std::fs::File;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as platform;

fn known(pid: u16) -> bool {
    super::stream::known(pid) || super::nxp::known(pid)
}
pub fn connected() -> Vec<u16> {
    platform::devices()
        .unwrap_or_default()
        .into_iter()
        .map(|(pid, _)| pid)
        .collect()
}
pub(super) fn with<R>(pid: u16, run: impl FnOnce(&mut File) -> Result<R>) -> Result<R> {
    ensure!(known(pid), "Unsupported USB serial device");
    let mut ports = platform::devices()?
        .into_iter()
        .filter(|(id, _)| *id == pid);
    let (_, device) = ports.next().context("No matching USB serial port")?;
    ensure!(
        ports.next().is_none(),
        "Multiple matching serial interfaces. Connect one device"
    );
    let mut port = platform::open(device, super::stream::known(pid))?;
    run(&mut port.file)
}
