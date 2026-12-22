//! Linked Games accepts Windows images that run under Wine and Proton.
//! This never grants permission to launch them.
use crate::programs::windows_image;
use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

pub(super) fn application(file: &Path) -> Result<PathBuf> {
    if !windows_image(file) {
        return crate::launcher::application(file);
    }
    let info = file.symlink_metadata()?;
    ensure!(info.is_file(), "Choose a local game executable.");
    let mut image = File::open(file)?;
    let mut header = [0; 64];
    if image.read_exact(&mut header).is_ok() && header.starts_with(b"MZ") {
        let offset = u32::from_le_bytes(header[60..64].try_into().unwrap());
        if offset >= 64 && u64::from(offset) + 4 <= info.len() {
            image.seek(SeekFrom::Start(u64::from(offset)))?;
            let mut signature = [0; 4];
            image.read_exact(&mut signature)?;
            ensure!(&signature == b"PE\0\0", "Choose a Windows game executable.");
            return Ok(file.to_owned());
        }
    }
    // An ELF can have an .exe suffix too.
    crate::launcher::application(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn wine_link_accepts_a_pe_without_an_execute_bit_and_cannot_launch_it() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let file = temp.path().join("Arena.EXE");
        let mut data = [0; 68];
        data[..2].copy_from_slice(b"MZ");
        data[60] = 64;
        data[64..].copy_from_slice(b"PE\0\0");
        fs::write(&file, data)?;
        let mut game = crate::games::Game::default();
        let text = file.to_str().unwrap();
        assert_eq!(game.target(text)?, "Arena.EXE");
        assert!(game.matches_focus("Arena.EXE", &file.canonicalize()?));
        assert!(crate::launcher::Launch::approve(text, false).is_err());
        fs::write(&file, &data[..64])?;
        assert!(game.target(text).is_err());
        Ok(())
    }
}
