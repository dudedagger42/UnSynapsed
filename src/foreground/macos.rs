//! AX works on the polling worker without AppKit's main-thread requirements.
//! Query only the current application, its focused window and fullscreen bit.
//! Don't trigger permission prompts or invoke System Events.
use std::{
    ffi::{c_char, c_void},
    ptr::null,
};

type Ref = *const c_void;
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateSystemWide() -> Ref;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementGetPid(element: Ref, pid: *mut libc::pid_t) -> i32;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Ref, attribute: Ref, value: *mut Ref) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(p: Ref);
    fn CFStringCreateWithCString(a: Ref, s: *const c_char, enc: u32) -> Ref;
    fn CFGetTypeID(value: Ref) -> usize;
    fn CFHash(value: Ref) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(value: Ref) -> u8;
}

struct Owned(Ref);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}
fn cf_string(s: &std::ffi::CStr) -> Option<Owned> {
    // SAFETY: Create returns one owned reference or null.
    let raw = unsafe { CFStringCreateWithCString(null(), s.as_ptr(), 0x08000100) };
    (!raw.is_null()).then(|| Owned(raw))
}

fn attribute(element: &Owned, key: &std::ffi::CStr, expected_type: usize) -> Option<Owned> {
    let name = cf_string(key)?;
    let mut value = null();
    // SAFETY: All callers supply a live, type-checked AXUIElement. Copy
    // returns one owned CF object on success, released even on type mismatch.
    unsafe {
        if AXUIElementCopyAttributeValue(element.0, name.0, &mut value) != 0 || value.is_null() {
            return None;
        }
        let value = Owned(value);
        (CFGetTypeID(value.0) == expected_type).then_some(value)
    }
}

fn focused_app() -> Option<Owned> {
    // SAFETY: Create returns an owned element. Copying its focused application
    // gives the caller an independent reference, valid after the root drops.
    unsafe {
        let root = AXUIElementCreateSystemWide();
        if root.is_null() {
            return None;
        }
        let root = Owned(root);
        if AXUIElementSetMessagingTimeout(root.0, 0.15) != 0 {
            return None;
        }
        attribute(&root, c"AXFocusedApplication", AXUIElementGetTypeID())
    }
}

pub(crate) fn focused_bounds() -> Option<[i32; 4]> {
    // CGPoint and CGSize each consist of two CGFloat values on 64-bit macOS.
    #[repr(C)]
    #[derive(Default)]
    struct Pair(f64, f64);
    unsafe extern "C" {
        fn AXValueGetTypeID() -> usize;
        fn AXValueGetValue(value: Ref, kind: u32, result: *mut Pair) -> u8;
    }
    // SAFETY: both attributes are checked AXValues before reading a CGPoint
    // (type 1) or CGSize (type 2). Every owned reference stays in this scope.
    unsafe {
        if AXIsProcessTrusted() == 0 {
            return None;
        }
        let app = focused_app()?;
        let window = attribute(&app, c"AXFocusedWindow", AXUIElementGetTypeID())?;
        let pos = attribute(&window, c"AXPosition", AXValueGetTypeID())?;
        let size = attribute(&window, c"AXSize", AXValueGetTypeID())?;
        let (mut p, mut s) = (Pair::default(), Pair::default());
        if AXValueGetValue(pos.0, 1, &mut p) == 0 || AXValueGetValue(size.0, 2, &mut s) == 0 {
            return None;
        }
        Some([p.0 as i32, p.1 as i32, s.0 as i32, s.1 as i32])
    }
}

fn external_pid(app: &Owned) -> Option<i32> {
    let mut pid = 0;
    // SAFETY: the caller owns this AX element during the whole query.
    (unsafe { AXUIElementGetPid(app.0, &mut pid) } == 0
        && pid > 0
        && pid as u32 != std::process::id())
    .then_some(pid)
}

pub(crate) fn active_pid() -> Option<i32> {
    external_pid(&focused_app()?)
}

pub(crate) fn active_window() -> Option<u64> {
    // SAFETY: owned AX objects remain alive throughout the query.
    unsafe {
        let app = focused_app()?;
        let pid = external_pid(&app)?;
        if AXUIElementSetMessagingTimeout(app.0, 0.15) != 0 {
            return None;
        }
        let window = attribute(&app, c"AXFocusedWindow", AXUIElementGetTypeID())?;
        Some((u64::from(pid as u32) << 32) | u64::from(CFHash(window.0) as u32))
    }
}

pub(crate) fn foreground() -> Option<(bool, String)> {
    // SAFETY: Every AX read uses a live element,
    // bounded synchronous messaging, and a type-checked result. proc_name
    // writes at most the supplied buffer size. No references escape the call.
    unsafe {
        if AXIsProcessTrusted() == 0 {
            return None;
        }
        let app = focused_app()?;
        let mut pid = 0;
        if AXUIElementGetPid(app.0, &mut pid) != 0 || pid <= 0 {
            return None;
        }
        let window = attribute(&app, c"AXFocusedWindow", AXUIElementGetTypeID())?;
        let full = attribute(&window, c"AXFullScreen", CFBooleanGetTypeID())
            .is_some_and(|v| CFBooleanGetValue(v.0) != 0);
        let mut name = [0u8; 256];
        let n = libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32);
        if n <= 0 {
            return None;
        }
        let name = std::str::from_utf8(name.get(..n as usize)?)
            .ok()?
            .trim_end_matches('\0');
        Some((full, name.to_owned()))
    }
}
