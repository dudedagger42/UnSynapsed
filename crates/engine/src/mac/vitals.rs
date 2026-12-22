//! Local power-source and graphics counters for the system display.
//! Skip missing statistics and external UPS or peripheral batteries.
use super::*;
use crate::catalog::system::banks::{Source, Supply};
use std::ffi::CStr;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFArrayGetCount(a: Ref) -> isize;
    fn CFArrayGetValueAtIndex(a: Ref, index: isize) -> Ref;
    fn CFDictionaryGetValue(d: Ref, key: Ref) -> Ref;
    fn CFDictionaryGetTypeID() -> usize;
}
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> Ref;
    fn IOPSCopyPowerSourcesList(snapshot: Ref) -> Ref;
    fn IOPSGetPowerSourceDescription(snapshot: Ref, source: Ref) -> Ref;
    fn IOServiceMatching(name: *const c_char) -> Ref;
    fn IOServiceGetMatchingService(port: u32, matching: Ref) -> u32;
}
fn get(dict: Ref, key: &CStr) -> Option<Ref> {
    let key = cf_string(key).ok()?;
    // SAFETY: the caller owns the dictionary (or its snapshot). Returned
    // values below are only inspected while their dictionary is still live.
    unsafe {
        if dict.is_null() || CFGetTypeID(dict) != CFDictionaryGetTypeID() {
            return None;
        }
        let v = CFDictionaryGetValue(dict, key.0);
        (!v.is_null()).then_some(v)
    }
}

pub(crate) fn battery() -> Option<Supply> {
    // SAFETY: balance Copy with Owned. The snapshot retains each description.
    unsafe {
        let raw = IOPSCopyPowerSourcesInfo();
        if raw.is_null() {
            return None;
        }
        let snapshot = Owned(raw);
        let list = IOPSCopyPowerSourcesList(snapshot.0);
        if list.is_null() {
            return None;
        }
        let list = Owned(list);
        let internal = cf_string(c"InternalBattery").ok()?;
        for i in 0..CFArrayGetCount(list.0) {
            let item = CFArrayGetValueAtIndex(list.0, i);
            if item.is_null() {
                continue;
            }
            let d = IOPSGetPowerSourceDescription(snapshot.0, item);
            if get(d, c"Type").is_none_or(|t| CFEqual(t, internal.0) == 0) {
                continue;
            }
            let max = number(get(d, c"Max Capacity")?);
            let val = number(get(d, c"Current Capacity")?);
            let percent = if max > 0 && (0..=max).contains(&val) {
                Some(((i64::from(val) * 100 + i64::from(max) / 2) / i64::from(max)) as u8)
            } else {
                None
            };
            let source = get(d, c"Power Source State").and_then(|p| {
                if CFEqual(p, cf_string(c"AC Power").ok()?.0) != 0 {
                    Some(Source::Plugged)
                } else if CFEqual(p, cf_string(c"Battery Power").ok()?.0) != 0 {
                    Some(Source::Battery)
                } else {
                    None
                }
            });
            return Some(Supply { source, percent });
        }
        None
    }
}
pub(crate) fn gpu() -> Option<u8> {
    let key = cf_string(c"PerformanceStatistics").ok()?;
    // SAFETY: the service lookup consumes the match dictionary. We release
    // the service immediately after copying its property.
    let value = unsafe {
        let matcher = IOServiceMatching(c"IOAccelerator".as_ptr());
        if matcher.is_null() {
            return None;
        }
        let service = IOServiceGetMatchingService(0, matcher);
        if service == 0 {
            return None;
        }
        let result = IORegistryEntryCreateCFProperty(service, key.0, null(), 0);
        IOObjectRelease(service);
        if result.is_null() {
            return None;
        }
        Owned(result)
    };
    u8::try_from(number(get(value.0, c"Device Utilization %")?))
        .ok()
        .filter(|v| *v <= 100)
}
