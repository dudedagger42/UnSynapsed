//! Local configuration paths, file locking and integrity checks.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Names the settings folder. The executable has the same name.
pub(crate) const APP_NAME: &str = "UnSynapsed";

pub fn directory() -> Result<PathBuf> {
    Ok(directories::BaseDirs::new()
        .ok_or_else(|| anyhow::anyhow!("No configuration folder"))?
        .config_local_dir()
        .join(APP_NAME))
}

pub(crate) fn exports() -> Result<PathBuf> {
    Ok(directory()?.join("exports"))
}

/// Serialize cooperating writers across the compare-and-replace sequence.
/// Keep the lock file's identity stable even when the data file is replaced.
pub fn lock(path: &Path) -> Result<fs::File> {
    let parent = path.parent().context("Missing settings folder")?;
    fs::create_dir_all(parent)?;
    let mut name = path
        .file_name()
        .context("Missing settings filename")?
        .to_owned();
    name.push(".lock");
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(name))?;
    file.try_lock()
        .context("Could not lock settings. Close other instances and retry")?;
    Ok(file)
}

pub(crate) fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

// The caller holds the sibling lock. Also compare the source bytes immediately
// before replacement to catch edits by other tools while staging the write.
pub(crate) fn persist_checked(
    path: &Path,
    original: Option<&[u8]>,
    data: &(impl serde::Serialize + ?Sized),
) -> Result<()> {
    let mut temp =
        tempfile::NamedTempFile::new_in(path.parent().context("Missing settings folder")?)?;
    serde_json::to_writer_pretty(&mut temp, data)?;
    temp.as_file().sync_all()?;
    let staged = fs::read(temp.path())?;
    if let Some(bytes) = original {
        ensure!(
            fs::read(path)? == bytes,
            "Local data changed. Reopen the app before saving"
        );
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    ensure!(fs::read(path)? == staged, "Could not verify the saved file");
    Ok(())
}

pub(crate) fn sha256(path: &Path) -> Result<[u8; 32]> {
    use ring::digest;
    use std::io::Read;
    let mut input = fs::File::open(path)?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buffer = [0; 64 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            return Ok(hash.finish().as_ref().try_into().unwrap());
        }
        hash.update(&buffer[..n]);
    }
}

#[test]
fn lock_follows_the_path_across_replacements() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("new/settings.json");
    let held = lock(&path)?;
    fs::write(&path, "one")?;
    tempfile::NamedTempFile::new_in(path.parent().unwrap())?.persist(&path)?;
    assert!(lock(&path).is_err());
    let _other = lock(&path.with_file_name("labels.json"))?;
    drop(held);
    let _again = lock(&path)?;
    Ok(())
}

pub(crate) fn local(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(p)) = path.components().next() else {
            return false;
        };
        let Prefix::Disk(drive) = p.kind() else {
            return false;
        };
        let root = [u16::from(drive), 58, 92, 0];
        // SAFETY: root is a NUL-terminated absolute drive root.
        matches!(
            unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) },
            2 | 3 | 5 | 6
        ) && path
            .components()
            .all(|p| !matches!(p,Component::Normal(name) if name.to_string_lossy().contains(':')))
    }
    #[cfg(not(windows))]
    {
        true
    }
}
