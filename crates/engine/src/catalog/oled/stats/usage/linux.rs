use super::{Ticks, load};
use std::{fs, path::PathBuf};

pub(super) fn ticks() -> Option<Ticks> {
    cpu(&fs::read_to_string("/proc/stat").ok()?)
}
fn cpu(raw: &str) -> Option<Ticks> {
    let mut row = raw.lines().next()?.split_ascii_whitespace();
    if row.next()? != "cpu" {
        return None;
    }
    // guest and guest_nice are already included in user and nice.
    let mut all = 0u64;
    let mut idle = 0u64;
    let mut count = 0;
    for (i, col) in row.take(8).enumerate() {
        let n = col.parse::<u64>().ok()?;
        all = all.checked_add(n)?;
        if matches!(i, 3 | 4) {
            idle = idle.checked_add(n)?;
        }
        count += 1;
    }
    (count >= 4).then_some(Ticks { all, idle })
}
pub(super) fn memory() -> Option<u8> {
    let raw = fs::read_to_string("/proc/meminfo").ok()?;
    let read = |key: &str| {
        raw.lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_ascii_whitespace()
            .next()?
            .parse::<u64>()
            .ok()
    };
    let total = read("MemTotal:")?;
    load(total.checked_sub(read("MemAvailable:")?)?, total)
}
pub(super) struct Gpu(Vec<PathBuf>);
impl Gpu {
    pub fn open() -> Option<Self> {
        let paths = fs::read_dir("/sys/class/drm")
            .ok()?
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .and_then(|n| n.strip_prefix("card"))
                    .is_some_and(|id| id.parse::<u16>().is_ok())
            })
            .map(|e| e.path().join("device/gpu_busy_percent"))
            .filter(|p| p.is_file())
            .take(16)
            .collect::<Vec<_>>();
        (!paths.is_empty()).then_some(Self(paths))
    }
    pub fn utilization(&mut self) -> Option<u8> {
        self.0
            .iter()
            .filter_map(|p| fs::read_to_string(p).ok()?.trim().parse().ok())
            .filter(|&v| v <= 100)
            .max()
    }
}

#[test]
fn aggregate_cpu_excludes_guest_fields_and_wait_is_idle() {
    let t = cpu("cpu 11 4 5 30 5 3 2 1 6 3\ncpu0 1 2 3").unwrap();
    assert_eq!((t.all, t.idle), (61, 35));
    assert!(cpu("cpu0 1 2 3 4 5").is_none());
}
