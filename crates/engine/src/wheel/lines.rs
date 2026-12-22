//! Temporary Windows wheel line override. The file stays locked while the
//! override is active and survives a crash. Never change the user's registry.
use anyhow::{Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{Error, ErrorKind, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::PathBuf,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_BROADCAST, SPI_GETWHEELSCROLLLINES, SPI_SETWHEELSCROLLLINES, SendNotifyMessageW,
    SystemParametersInfoW, WM_SETTINGCHANGE,
};

fn lines() -> Result<u32> {
    let mut n = 0u32;
    // SAFETY: This SPI operation writes one UINT to pvParam.
    if unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, (&raw mut n).cast(), 0) } == 0 {
        return Err(Error::last_os_error().into());
    }
    Ok(n)
}
fn set(n: u32) -> Result<()> {
    // SAFETY: uiParam contains the line count. No pointer or persistent
    // profile update is used. Broadcast so applications see the change.
    if unsafe { SystemParametersInfoW(SPI_SETWHEELSCROLLLINES, n, std::ptr::null_mut(), 0) } == 0 {
        return Err(Error::last_os_error().into());
    }
    ensure!(lines()? == n, "Windows wheel setting readback differs");
    // SAFETY: Both arguments are scalars. Notify asynchronously so a
    // nonresponsive window cannot block the worker during shutdown.
    unsafe {
        SendNotifyMessageW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            SPI_SETWHEELSCROLLLINES as usize,
            0,
        );
    }
    Ok(())
}

fn path() -> Result<PathBuf> {
    Ok(crate::storage::directory()?.join("wheel-lines-recovery.bin"))
}
fn record(n: u32) -> [u8; 12] {
    let mut data = *b"ORWL00000000";
    data[4..8].copy_from_slice(&n.to_le_bytes());
    data[8..12].copy_from_slice(&(!n).to_le_bytes());
    data
}
fn restore_value(data: &[u8; 12], current: u32) -> Result<Option<u32>> {
    let n = u32::from_le_bytes(data[4..8].try_into()?);
    ensure!(
        record(n) == *data && n != 1,
        "Invalid wheel recovery record"
    );
    Ok((current == 1).then_some(n))
}

#[derive(Default)]
pub struct Lines {
    journal: Option<File>,
    active: bool,
}
impl Lines {
    pub fn enter(&mut self) -> Result<()> {
        if self.active {
            ensure!(lines()? == 1, "Windows wheel settings changed elsewhere");
            return Ok(());
        }
        let file = path()?;
        fs::create_dir_all(file.parent().unwrap())?;
        let before = lines()?;
        if before == 1 {
            self.active = true;
            return Ok(());
        }
        // Never overwrite an existing journal or take over another session.
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .read(true)
            .share_mode(0)
            .open(&file)?;
        f.write_all(&record(before))?;
        f.sync_all()?;
        if lines()? != before {
            drop(f);
            fs::remove_file(file)?;
            anyhow::bail!("Windows wheel settings changed during setup");
        }
        self.journal = Some(f);
        self.active = true;
        set(1)
    }
    pub fn leave(&mut self) -> Result<()> {
        use std::io::Seek;
        self.active = false;
        if let Some(mut f) = self.journal.take() {
            f.rewind()?;
            let mut data = [0; 12];
            f.read_exact(&mut data)?;
            if let Some(previous) = restore_value(&data, lines()?)? {
                set(previous)?;
            }
            drop(f);
            fs::remove_file(path()?)?;
        }
        Ok(())
    }
}
impl Drop for Lines {
    fn drop(&mut self) {
        let _ = self.leave();
    }
}
pub fn recover() -> Result<()> {
    let lock = OpenOptions::new().read(true).share_mode(0).open(path()?);
    match lock {
        Ok(f) => Lines {
            journal: Some(f),
            active: true,
        }
        .leave(),
        // A sharing violation means the owning instance is still alive.
        Err(e) if e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(32) => Ok(()),
        Err(e) => Err(e.into()),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restore_only_our_temporary_value_and_preserve_page_mode() {
        for n in [0, 3, 10, u32::MAX] {
            assert_eq!(restore_value(&record(n), 1).unwrap(), Some(n));
            assert_eq!(restore_value(&record(n), 7).unwrap(), None);
        }
        assert!(restore_value(&record(1), 1).is_err());
        assert!(restore_value(&[0; 12], 1).is_err());
    }
}
