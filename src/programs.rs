//! Identify running programs by the path of their image. Never read their
//! arguments or window titles.
use std::path::Path;
#[cfg(any(windows, target_os = "macos"))]
use std::path::PathBuf;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::{process_path, windows_image};

pub(crate) fn same_path(expected: &Path, actual: &Path) -> bool {
    if cfg!(windows) {
        expected
            .to_string_lossy()
            .replace('/', "\\")
            .eq_ignore_ascii_case(&actual.to_string_lossy().replace('/', "\\"))
    } else {
        expected == actual
    }
}

pub(crate) fn basename(s: &str) -> Option<String> {
    let n = s
        .trim()
        .trim_matches('"')
        .rsplit(['\\', '/'])
        .next()?
        .trim();
    if n.is_empty()
        || n == "."
        || n == ".."
        || n.len() > 255
        || n.chars()
            .any(|c| c.is_control() || matches!(c, '*' | '?' | ','))
    {
        return None;
    }
    Some(n.to_owned())
}

#[cfg(windows)]
pub(crate) fn process_path(pid: u32) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::{Foundation::CloseHandle, System::Threading::*};
    // SAFETY: Query only the image path for a matching process. Release
    // our limited-query handle before returning on either result.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut data = vec![0u16; 32768];
        let mut n = data.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, data.as_mut_ptr(), &mut n);
        CloseHandle(h);
        (ok != 0).then(|| std::ffi::OsString::from_wide(&data[..n as usize]).into())
    }
}
#[cfg(target_os = "macos")]
pub(crate) fn process_path(pid: i32) -> Option<PathBuf> {
    unsafe extern "C" {
        fn proc_pidpath(pid: i32, buf: *mut std::ffi::c_void, size: u32) -> i32;
    }
    let mut buf = [0u8; 4096];
    // SAFETY: proc_pidpath writes at most the buffer length supplied.
    let size = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    Some(PathBuf::from(
        std::str::from_utf8(buf.get(..usize::try_from(size).ok()?)?)
            .ok()?
            .trim_end_matches('\0'),
    ))
}

#[test]
fn basename_accepts_only_a_plain_file_name() {
    assert_eq!(basename(r"C:\A Dir\one.exe").as_deref(), Some("one.exe"));
    assert_eq!(basename("/opt/games/my game").as_deref(), Some("my game"));
    assert_eq!(basename("*"), None);
}
