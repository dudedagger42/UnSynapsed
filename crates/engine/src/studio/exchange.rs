//! Local lighting files. Imports are data-only. A file can describe a set
//! of visual lights, but never a transport, endpoint or hardware address.
use super::*;
use anyhow::{Context, bail};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
mod chroma;
const LIMIT: u64 = 16 * 1024 * 1024;
const EXT: &str = "unsynapsed-lighting";

pub fn accepts(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("ChromaEffects") || s.eq_ignore_ascii_case(EXT))
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    version: u8,
    timelines: BTreeMap<String, Timeline>,
}
pub struct Entry {
    pub title: String,
    pub data: Option<Timeline>,
    pub notes: BTreeSet<String>,
    pub selected: bool,
}
impl Entry {
    fn new(title: &str) -> Self {
        Self {
            title: title
                .chars()
                .filter(|c| !c.is_control())
                .take(96)
                .collect::<String>()
                .trim()
                .to_owned(),
            data: None,
            notes: BTreeSet::new(),
            selected: false,
        }
    }
    fn finish(&mut self, t: Result<Timeline>) {
        match t.and_then(|t| {
            t.validate()?;
            Ok(t)
        }) {
            Ok(t) => {
                self.data = Some(t);
                self.selected = self.notes.is_empty();
            }
            Err(e) => {
                self.notes.insert(format!("{e:#}"));
            }
        }
    }
}

fn parse(bytes: &[u8], native: bool) -> Result<Vec<Entry>> {
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if native {
        let b: Backup = serde_json::from_slice(bytes)?;
        ensure!(b.version == 1, "Unsupported lighting backup version.");
        ensure!(
            (1..=256).contains(&b.timelines.len()),
            "Choose a backup with 1 to 256 timelines."
        );
        Ok(b.timelines
            .into_iter()
            .map(|(name, t)| {
                let mut entry = Entry::new(&name);
                entry.finish(Ok(t));
                entry
            })
            .collect())
    } else {
        chroma::parse(bytes)
    }
}

pub fn open(path: &Path) -> Result<Vec<Entry>> {
    ensure!(
        accepts(path) && crate::storage::local(path) && fs::symlink_metadata(path)?.is_file(),
        "Choose a local .ChromaEffects file or lighting backup."
    );
    let f = fs::File::open(path)?;
    let mut data = Vec::new();
    f.take(LIMIT + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= LIMIT,
        "Choose a lighting file under 16 MiB."
    );
    parse(
        &data,
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case(EXT)),
    )
}
pub fn export(folder: &Path, scenes: BTreeMap<String, Timeline>) -> Result<PathBuf> {
    ensure!(crate::storage::local(folder), "Choose a local folder.");
    ensure!(
        (1..=256).contains(&scenes.len()),
        "Select 1 to 256 timelines."
    );
    for (name, t) in &scenes {
        ensure!(!name.trim().is_empty(), "Enter a name before exporting.");
        t.validate()?;
    }
    let bytes = serde_json::to_vec(&Backup {
        version: 1,
        timelines: scenes,
    })?;
    ensure!(bytes.len() as u64 <= LIMIT, "Export fewer scenes at once.");
    fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    for n in 1..=1000 {
        let suffix = if n == 1 {
            String::new()
        } else {
            format!(" ({n})")
        };
        let path = folder.join(format!("UnSynapsed Lighting{suffix}.{EXT}"));
        match temp.persist_noclobber(&path) {
            Ok(_) => return Ok(path),
            Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => temp = e.file,
            Err(e) => return Err(e.error.into()),
        }
    }
    bail!("Choose a folder with fewer lighting backups.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backup_roundtrip_does_not_overwrite_other_files_or_use_scene_names_as_paths() -> Result<()> {
        let d = tempfile::tempdir()?;
        let mut t = Timeline::default();
        t.layers[0].motion.center = [126, 745];
        t.layers[0].folder = Some(Folder {
            name: "A".into(),
            visible: true,
        });
        let library = BTreeMap::from([("../Sun".into(), t.clone())]);
        let main = export(d.path(), library.clone())?;
        let next = export(d.path(), library)?;
        assert_ne!(main, next);
        assert_eq!(main.parent(), Some(d.path()));
        let entries = open(&main)?;
        assert_eq!(entries[0].data.as_ref(), Some(&t));
        assert!(entries[0].selected);
        assert!(parse(br#"{"version":3,"timelines":{}}"#, true).is_err());
        Ok(())
    }
}
