//! Local calendar time for displays and room light clocks. Resolve the
//! time zone at the time of sampling, including daylight saving changes.
use anyhow::Result;
#[cfg(unix)]
use anyhow::ensure;
pub fn local() -> Result<[i32; 7]> {
    #[cfg(windows)]
    let fields = {
        use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetLocalTime};
        let mut t = SYSTEMTIME::default();
        // SAFETY: the OS fills a valid SYSTEMTIME supplied by this stack frame.
        unsafe { GetLocalTime(&mut t) };
        [
            t.wYear,
            t.wMonth,
            t.wDay,
            t.wHour,
            t.wMinute,
            t.wSecond,
            t.wMilliseconds,
        ]
        .map(i32::from)
    };
    #[cfg(unix)]
    let fields = {
        use std::time::SystemTime;
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
        let secs: libc::time_t = now.as_secs().try_into()?;
        let mut out = std::mem::MaybeUninit::uninit();
        // SAFETY: localtime_r fills caller-owned tm on non-null success.
        let t = unsafe {
            ensure!(
                !libc::localtime_r(&secs, out.as_mut_ptr()).is_null(),
                "Clock unavailable"
            );
            out.assume_init()
        };
        [
            t.tm_year + 1900,
            t.tm_mon + 1,
            t.tm_mday,
            t.tm_hour,
            t.tm_min,
            t.tm_sec,
            now.subsec_millis() as i32,
        ]
    };
    Ok(fields)
}
