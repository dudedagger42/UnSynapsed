//! Match the BSD callout node to its USB parent. Use the IORegistry entry
//! ID to reject a new attachment that reuses a path during discovery.
//! <https://developer.apple.com/documentation/iokit/communicating_with_a_modem_on_a_serial_port>
use super::{
    CFGetTypeID, IOObjectRelease, IORegistryEntryCreateCFProperty, IORegistryEntryGetParentEntry,
    Owned, Ref, cf_string, number,
};
use crate::catalog::units::{self, Unit};
use anyhow::{Result, ensure};
use std::{
    ffi::{CStr, c_char},
    path::PathBuf,
    ptr::null,
};

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> Ref;
    fn IOServiceGetMatchingServices(port: u32, matching: Ref, iter: *mut u32) -> i32;
    fn IOIteratorNext(iter: u32) -> u32;
    fn IOObjectConformsTo(object: u32, class: *const c_char) -> u32;
    fn IORegistryEntryGetRegistryEntryID(entry: u32, id: *mut u64) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringGetTypeID() -> usize;
    fn CFStringGetCString(s: Ref, bytes: *mut c_char, n: isize, encoding: u32) -> u8;
}
struct Object(u32);
impl Drop for Object {
    fn drop(&mut self) {
        // SAFETY: Object owns one nonzero IORegistry handle.
        unsafe {
            IOObjectRelease(self.0);
        }
    }
}

impl Object {
    fn property(&self, k: &CStr) -> Option<Owned> {
        let key = cf_string(k).ok()?;
        // SAFETY: the object and key stay alive and the result is retained.
        let p = unsafe { IORegistryEntryCreateCFProperty(self.0, key.0, null(), 0) };
        (!p.is_null()).then(|| Owned(p))
    }
    fn parent(&self) -> Option<Self> {
        let mut parent = 0;
        // SAFETY: valid parent slot and a static, NUL terminated plane name.
        let ok =
            unsafe { IORegistryEntryGetParentEntry(self.0, c"IOService".as_ptr(), &mut parent) };
        (ok == 0 && parent != 0).then(|| Self(parent))
    }
    fn physical(&self) -> Option<Unit> {
        // SAFETY: the owned service and static class string are live for this call.
        if unsafe { IOObjectConformsTo(self.0, c"IOUSBHostDevice".as_ptr()) } == 0 {
            return None;
        }
        let v = self.property(c"idVendor")?;
        let pid = u16::try_from(number(self.property(c"idProduct")?.0)).ok()?;
        let location = number(self.property(c"locationID")?.0);
        let mut arrival = 0;
        // SAFETY: this object owns a live IOService and the output is a u64.
        if number(v.0) != 0x1532
            || location == 0
            || location == -1
            || unsafe { IORegistryEntryGetRegistryEntryID(self.0, &mut arrival) } != 0
            || arrival == 0
        {
            return None;
        }
        Some(Unit::new(pid, &location.to_be_bytes(), arrival))
    }
    fn usb(&self) -> Option<u16> {
        let mut entry = self.parent()?;
        for _ in 0..16 {
            if let Some(v) = entry.property(c"idVendor")
                && let Some(p) = entry.property(c"idProduct")
            {
                return (number(v.0) == 0x1532)
                    .then(|| u16::try_from(number(p.0)).ok())
                    .flatten()
                    .filter(|pid| units::apple(*pid, || self.usb_ancestor()));
            }
            entry = entry.parent()?;
        }
        None
    }
    fn port(&self) -> Option<(u16, PathBuf, u64)> {
        let pid = self.usb()?;
        let callout = self.property(c"IOCalloutDevice")?;
        let mut id = 0;
        let mut buf = [0; 1024];
        // SAFETY: keep the typed string and service retained through both
        // calls. CFStringGetCString guarantees the NUL on success.
        let path = unsafe {
            if CFGetTypeID(callout.0) != CFStringGetTypeID()
                || CFStringGetCString(callout.0, buf.as_mut_ptr(), buf.len() as isize, 0x08000100)
                    == 0
                || IORegistryEntryGetRegistryEntryID(self.0, &mut id) != 0
                || id == 0
            {
                return None;
            }
            CStr::from_ptr(buf.as_ptr()).to_str().ok()?
        };
        let name = path.strip_prefix("/dev/cu.")?;
        (!name.is_empty() && !name.contains('/')).then(|| (pid, path.into(), id))
    }
}

/// Resolve the exact Core Audio engine UID back to the USB host device.
/// Display names and the order of Core Audio's device list are unstable.
pub(crate) fn audio_parent(uid: &str) -> Option<Unit> {
    let mut engines = enumerate_class(c"IOAudioEngine", |entry| {
        let label = entry.property(c"IOAudioEngineGlobalUniqueID")?;
        let mut name = [0; 1024];
        // SAFETY: the retained property has been checked as CFString, and
        // a successful copy includes the terminating NUL in the buffer.
        let text = unsafe {
            if CFGetTypeID(label.0) != CFStringGetTypeID()
                || CFStringGetCString(label.0, name.as_mut_ptr(), name.len() as isize, 0x08000100)
                    == 0
            {
                return None;
            }
            CStr::from_ptr(name.as_ptr()).to_str().ok()?
        };
        if text != uid {
            return None;
        }
        entry.usb_ancestor()
    })
    .ok()?;
    (engines.len() == 1).then(|| engines.remove(0))
}

pub(super) fn hid_parent(device: &Owned) -> Option<Unit> {
    // SAFETY: the HID service is borrowed, only its parents are owned.
    let borrowed = unsafe { super::IOHIDDeviceGetService(device.0) };
    if borrowed == 0 {
        return None;
    }
    std::mem::ManuallyDrop::new(Object(borrowed)).usb_ancestor()
}
impl Object {
    fn usb_ancestor(&self) -> Option<Unit> {
        let mut entry = self.parent()?;
        for _ in 0..16 {
            if let Some(unit) = entry.physical() {
                return Some(unit);
            }
            entry = entry.parent()?;
        }
        None
    }
}
pub fn physical() -> Result<Vec<Unit>> {
    enumerate_class(c"IOUSBHostDevice", Object::physical)
}
pub fn enumerate() -> Result<Vec<(u16, PathBuf, u64)>> {
    enumerate_class(c"IOSerialBSDClient", Object::port)
}
fn enumerate_class<T>(class: &CStr, read: impl Fn(&Object) -> Option<T>) -> Result<Vec<T>> {
    let mut iter = 0;
    // SAFETY: the dictionary is consumed once by IOServiceGetMatchingServices.
    unsafe {
        let filter = IOServiceMatching(class.as_ptr());
        ensure!(
            !filter.is_null()
                && IOServiceGetMatchingServices(0, filter, &mut iter) == 0
                && iter != 0,
            "No matching device list"
        );
    }
    let iter = Object(iter);
    let mut found = Vec::new();
    loop {
        // SAFETY: iterator retained in this scope, each returned object is owned.
        let next = unsafe { IOIteratorNext(iter.0) };
        if next == 0 {
            break;
        }
        if let Some(port) = read(&Object(next)) {
            found.push(port);
        }
    }
    Ok(found)
}
