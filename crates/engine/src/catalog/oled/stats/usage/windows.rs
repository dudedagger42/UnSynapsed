use super::Ticks;
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::{
        Performance::*,
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::GetSystemTimes,
    },
};

pub(super) fn ticks() -> Option<Ticks> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // SAFETY: valid, independent outputs. The kernel total includes idle time.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    let to_u64 = |t: FILETIME| u64::from(t.dwLowDateTime) | (u64::from(t.dwHighDateTime) << 32);
    Some(Ticks {
        all: to_u64(kernel).checked_add(to_u64(user))?,
        idle: to_u64(idle),
    })
}
pub(super) fn memory() -> Option<u8> {
    let mut status = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: dwLength describes the supplied output buffer.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0 && status.dwMemoryLoad <= 100)
        .then_some(status.dwMemoryLoad as u8)
}

/// Count the busiest hardware engine, aggregating clients of the same
/// engine. Only its utilization is displayed. No process list is kept.
pub(super) struct Gpu {
    query: PDH_HQUERY,
    counter: PDH_HCOUNTER,
}
impl Drop for Gpu {
    fn drop(&mut self) {
        // SAFETY: this object owns the query and all attached counters.
        unsafe {
            PdhCloseQuery(self.query);
        }
    }
}
impl Gpu {
    pub fn open() -> Option<Self> {
        let mut q = std::ptr::null_mut();
        // SAFETY: NULL selects live local counters, with no log file.
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut q) } != 0 {
            return None;
        }
        let mut gpu = Self {
            query: q,
            counter: std::ptr::null_mut(),
        };
        let path = windows_sys::core::w!(r"\GPU Engine(*)\Utilization Percentage");
        // SAFETY: valid query handle, literal wide path and counter output.
        unsafe {
            if PdhAddEnglishCounterW(q, path, 0, &mut gpu.counter) != 0
                || PdhCollectQueryData(q) != 0
            {
                return None;
            }
        }
        Some(gpu)
    }
    pub fn utilization(&mut self) -> Option<u8> {
        let mut bytes = 0;
        let mut n = 0;
        // SAFETY: PDH first reports the size required, including instance names.
        unsafe {
            if PdhCollectQueryData(self.query) != 0
                || PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut bytes,
                    &mut n,
                    std::ptr::null_mut(),
                ) != PDH_MORE_DATA
            {
                return None;
            }
        }
        if !(1..=4_194_304).contains(&bytes) {
            return None;
        }
        let mut data = vec![0u64; (bytes as usize).div_ceil(8)];
        let ptr = data.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        // SAFETY: storage is 64-bit aligned, with at least the requested size.
        // A changing list can race the size query. Wait for a fresh sample.
        if unsafe {
            PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, &mut n, ptr)
        } != 0
        {
            return None;
        }
        let len = bytes as usize;
        if len > data.len() * 8 || n as usize > len / size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>() {
            return None;
        }
        // SAFETY: successful call initialized n complete structures.
        let rows = unsafe { std::slice::from_raw_parts(ptr, n as usize) };
        let mut engines = std::collections::BTreeMap::new();
        for entry in rows {
            let status = entry.FmtValue.CStatus;
            if !matches!(status, 0 | 1) {
                continue;
            }
            let offset = (entry.szName as usize).checked_sub(ptr as usize)?;
            if offset >= len || offset % 2 != 0 {
                return None;
            }
            // SAFETY: the name starts on an aligned offset in the same
            // allocation. Bound the terminator search by the reported size.
            let chars = unsafe {
                std::slice::from_raw_parts(
                    data.as_ptr().cast::<u16>().add(offset / 2),
                    (len - offset) / 2,
                )
            };
            let name = String::from_utf16(&chars[..chars.iter().position(|&c| c == 0)?]).ok()?;
            let Some((_, engine)) = name.split_once("_luid_") else {
                continue;
            };
            // SAFETY: the format above explicitly requests a double.
            let value = unsafe { entry.FmtValue.Anonymous.doubleValue };
            if value.is_finite() && value >= 0. {
                *engines.entry(engine.to_string()).or_insert(0.0) += value;
            }
        }
        engines
            .into_values()
            .reduce(f64::max)
            .map(|x| x.round().clamp(0., 100.) as u8)
    }
}
