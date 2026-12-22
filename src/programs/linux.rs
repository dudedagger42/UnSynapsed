//! Wine and Proton use shared loaders. Linked Games follows the mapped PE
//! image when one is identifiable. This never grants permission to launch it.
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

pub(crate) fn windows_image(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
}

pub(crate) fn process_path(pid: u32) -> Option<PathBuf> {
    let dir = PathBuf::from(format!("/proc/{pid}"));
    let file = fs::read_link(dir.join("exe")).ok()?;
    if matches!(
        file.file_name().and_then(|name| name.to_str()),
        Some("wine" | "wine64" | "wine-preloader" | "wine64-preloader")
    ) && let Ok(maps) = File::open(dir.join("maps"))
        && let Some(image) = mapped_image(maps)
    {
        return Some(image);
    }
    Some(file)
}

// Wine maps PE headers privately at file offset zero. The text section can
// be anonymous. Never infer a game from command lines, titles or arguments.
fn mapped_image(maps: impl Read) -> Option<PathBuf> {
    let mut found: Option<PathBuf> = None;
    let mut lines = BufReader::new(maps.take(1024 * 1024));
    let mut line = Vec::new();
    while lines.read_until(b'\n', &mut line).ok()? > 0 {
        if !line.ends_with(b"\n") {
            return None;
        }
        if let Ok(s) = std::str::from_utf8(&line[..line.len() - 1])
            && let Some(slash) = s.find('/')
            && windows_image(Path::new(&s[slash..]))
        {
            let path = Path::new(&s[slash..]);
            let mut fields = s[..slash].split_ascii_whitespace();
            if matches!(fields.nth(1), Some("r--p" | "r-xp" | "rw-p"))
                && fields.next().is_some_and(|n| n.bytes().all(|v| v == b'0'))
            {
                // Multiple images cannot identify the main program reliably.
                if found.as_deref().is_some_and(|old| old != path) {
                    return None;
                }
                found = Some(path.to_owned());
            }
        }
        line.clear();
    }
    (lines.into_inner().limit() > 0).then_some(found).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wine_loader_uses_only_an_unambiguous_mapped_header() {
        let maps = "100-200 r-xp 00000000 08:01 1 /usr/bin/wine64\n\
                    200-300 r--p 00000000 08:01 2 /games/My Game/Arena.EXE\n\
                    300-400 r-xp 00001000 08:01 2 /games/My Game/Arena.EXE\n\
                    400-500 r--p 00000000 08:01 3 /games/old.exe (deleted)\n";
        assert_eq!(
            mapped_image(maps.as_bytes()),
            Some("/games/My Game/Arena.EXE".into())
        );
        let two = format!("{maps}500-600 r--p 00000000 08:01 4 /games/other.exe\n");
        assert_eq!(mapped_image(two.as_bytes()), None);
        assert_eq!(
            mapped_image(&b"400-500 r--p 00000100 08:01 3 /games/other.exe\n"[..]),
            None
        );
    }
}
