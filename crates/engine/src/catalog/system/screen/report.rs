//! Read-only factory measurements. The file may contain a header, a
//! summary, and several tables. Never derive a pass or fail from an
//! unidentified column. In particular, a numeric column isn't always ΔE.
use anyhow::{Context, Result, ensure};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const TITLE: &str = "Laptop Display Calibration";
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_COLUMNS: usize = 128;
const MAX_ROWS: usize = 16384;

pub struct Report {
    pub file: PathBuf,
    pub records: Vec<csv::StringRecord>,
    pub columns: usize,
}

impl Report {
    pub fn load(path: &Path) -> Result<Self> {
        ensure!(
            crate::storage::local(path)
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("csv")),
            "Choose a local calibration CSV file."
        );
        let info = std::fs::symlink_metadata(path)?;
        ensure!(
            info.is_file() && info.len() <= MAX_BYTES as u64,
            "Choose a regular file up to 2 MiB."
        );
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take((MAX_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= MAX_BYTES,
            "Calibration report exceeds 2 MiB."
        );
        let bytes = if let Some(payload) = bytes.strip_prefix(&[0xff, 0xfe]) {
            ensure!(payload.len().is_multiple_of(2), "Incomplete UTF-16 data.");
            let data = payload
                .chunks_exact(2)
                .map(|v| u16::from_le_bytes([v[0], v[1]]))
                .collect::<Vec<_>>();
            String::from_utf16(&data)?.into_bytes()
        } else {
            bytes
        };
        let text = std::str::from_utf8(&bytes)?.trim_start_matches('\u{feff}');
        ensure!(
            !text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n')),
            "Unsupported binary data."
        );
        let mut input = csv::ReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .from_reader(text.as_bytes());
        let mut records = Vec::new();
        let mut columns = 0usize;
        let mut cells = 0;
        for record in input.records() {
            let r = record.context("Invalid CSV row")?;
            columns = columns.max(r.len());
            cells += r.len();
            ensure!(
                columns <= MAX_COLUMNS && records.len() < MAX_ROWS && cells <= 200_000,
                "Report contains too many rows or columns."
            );
            ensure!(
                r.iter().all(|s| s.len() <= 4096),
                "Unexpectedly long calibration field."
            );
            records.push(r);
        }
        ensure!(
            columns > 1 && !records.is_empty(),
            "No comma-separated measurements found."
        );
        Ok(Self {
            file: path.to_owned(),
            records,
            columns,
        })
    }

    pub fn series(&self, column: usize) -> Vec<(usize, f64)> {
        self.records
            .iter()
            .enumerate()
            .filter_map(|(row, r)| {
                let value = r.get(column)?.trim().parse::<f64>().ok()?;
                (value.is_finite() && value.abs() < 1e100).then_some((row, value))
            })
            .collect()
    }
}

#[cfg(windows)]
pub fn factory() -> Result<PathBuf> {
    use std::{os::windows::ffi::OsStringExt, ptr::null_mut};
    use windows_sys::Win32::{
        System::Com::CoTaskMemFree,
        UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath},
    };
    let mut raw = null_mut();
    // SAFETY: Shell allocates one NUL-terminated wide string. Copy it
    // before freeing it, including on failure if Shell supplied a pointer.
    let root = unsafe {
        let hr = SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, null_mut(), &mut raw);
        if hr < 0 || raw.is_null() {
            CoTaskMemFree(raw.cast());
            anyhow::bail!("Could not find the Windows program data folder.")
        }
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let p = std::ffi::OsString::from_wide(std::slice::from_raw_parts(raw, len));
        CoTaskMemFree(raw.cast());
        PathBuf::from(p)
    };
    Ok(root
        .join("Portrait Displays")
        .join("Razer")
        .join("cvt_DisplayP3.csv"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quoted_metadata_numeric_samples_and_result_are_preserved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let p = dir.path().join("factory.CSV");
        for wide in [false, true] {
            let data = "\"Panel, built-in\",P3\r\nPatch,Value\r\n10,0.21\r\n20,-0.34\r\nNotes\r\nResult,Pass\r\n";
            let bytes = if wide {
                std::iter::once(0xfeffu16)
                    .chain(data.encode_utf16())
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>()
            } else {
                data.as_bytes().to_vec()
            };
            std::fs::write(&p, &bytes)?;
            let report = Report::load(&p)?;
            assert_eq!(report.records[0].get(0), Some("Panel, built-in"));
            assert_eq!(report.series(1), vec![(2, 0.21), (3, -0.34)]);
            assert_eq!(report.records[5].get(1), Some("Pass"));
            assert_eq!(std::fs::read(&p)?, bytes);
        }
        Ok(())
    }
    #[test]
    fn no_invalid_chart_or_file_interpretation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let p = dir.path().join("report.csv");
        std::fs::write(&p, "Sample,Value\n1,NaN\n2,1e999\n3,=1+2\n")?;
        let report = Report::load(&p)?;
        assert!(report.series(1).is_empty());
        assert_eq!(report.records[3].get(1), Some("=1+2"));
        for data in [
            "".into(),
            "broken".into(),
            "incomplete,\0".into(),
            ",".repeat(MAX_COLUMNS),
            "a,b\n".repeat(MAX_ROWS + 1),
            "a".repeat(MAX_BYTES + 1),
        ] {
            std::fs::write(&p, data)?;
            assert!(Report::load(&p).is_err());
        }
        assert!(Report::load(Path::new("../factory.csv")).is_err());
        Ok(())
    }
}
