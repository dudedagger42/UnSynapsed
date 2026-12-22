//! Inspect a Windows shortcut once, on the approval thread. Only the
//! canonical executable path and its revision survive in the saved action.
use super::{local_path, resolve, resolve_local};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize, IPersistFile, STGM_READ,
        },
        UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink},
    },
    core::{HSTRING, Interface},
};

fn is_link(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
}

pub(super) fn application_path(path: &Path) -> Result<PathBuf> {
    if !is_link(path) {
        ensure!(
            !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("url")),
            "Internet shortcuts such as Steam game links need a launcher. Browse for the application's .exe instead."
        );
        return resolve(path);
    }
    let link = resolve_local(path, |p| local_path(p) && is_link(p))?;
    let meta = fs::metadata(&link)?;
    ensure!(
        meta.is_file() && meta.len() <= 1024 * 1024,
        "Choose a local Windows shortcut or browse for the .exe."
    );
    let target = with_link(|shell, file| {
        // GetArguments and GetPath return UTF-16 including a final NUL.
        // Never ask the shell to search for, repair or execute the target.
        let mut buf = vec![0u16; 32768];
        // SAFETY: the filename and output live for each synchronous COM call.
        unsafe {
            file.Load(&HSTRING::from(link.as_path()), STGM_READ)
                .context("Cannot read this Windows shortcut. Browse for the .exe instead.")?;
            shell.GetArguments(&mut buf)?;
            ensure!(
                buf[0] == 0,
                "This shortcut requires command-line arguments. Only direct launches are supported. Browse for the application's .exe instead."
            );
            shell.GetPath(&mut buf, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
        }
        let len = buf
            .iter()
            .position(|&n| n == 0)
            .context("Invalid shortcut path")?;
        Ok(PathBuf::from(String::from_utf16(&buf[..len])?))
    })?;
    resolve(&target)
        .context("The shortcut must point directly to a local .exe. Browse for the .exe instead.")
}

fn with_link<T>(inspect: impl FnOnce(&IShellLinkW, &IPersistFile) -> Result<T>) -> Result<T> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: balances one successful initialization on this thread.
            unsafe { CoUninitialize() }
        }
    }
    // SAFETY: the COM interfaces belong to this apartment and are released
    // before its guard on both success and error.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file = shell.cast::<IPersistFile>()?;
        inspect(&shell, &file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::launcher::Launch;

    fn save_link(link: &Path, target: &Path, args: &str) -> Result<()> {
        with_link(|shell, file| {
            // SAFETY: create only a shortcut in the test's private temporary directory.
            unsafe {
                shell.SetPath(&HSTRING::from(target))?;
                shell.SetArguments(&HSTRING::from(args))?;
                file.Save(&HSTRING::from(link), true)?;
            }
            Ok(())
        })
    }

    #[test]
    fn a_shortcut_approves_the_executable_once_and_cannot_redirect_playback() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("My app.LNK");
        let exe = dir.path().join("My app.exe");
        fs::write(&exe, b"MZ fixture")?;
        save_link(&path, &exe, "")?;
        let approved = Launch::approve(path.to_str().unwrap(), false)?;
        assert_eq!(approved, Launch::approve(exe.to_str().unwrap(), false)?);
        fs::remove_file(&path)?;
        approved.verify()?;
        fs::write(&exe, b"MZ replacement")?;
        assert!(approved.verify().is_err());
        assert!(
            !Launch::Program {
                file: path,
                revision: [1; 32]
            }
            .valid()
        );
        Ok(())
    }

    #[test]
    fn rejects_indirect_targets_and_launch_arguments() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let exe = dir.path().join("App.exe");
        let script = dir.path().join("Script.cmd");
        let path = dir.path().join("App.lnk");
        let other = dir.path().join("Other.lnk");
        fs::write(&exe, b"MZ fixture")?;
        fs::write(&script, b"MZ fixture")?;
        save_link(&path, &exe, "--game 123")?;
        let error = Launch::approve(path.to_str().unwrap(), false).unwrap_err();
        assert!(error.to_string().contains("arguments"));
        save_link(&other, &script, "")?;
        assert!(application_path(&other).is_err());
        assert!(application_path(&dir.path().join("Steam.url")).is_err());
        Ok(())
    }
}
