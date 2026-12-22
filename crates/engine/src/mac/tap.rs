//! A main-thread CoreGraphics event tap for one application. The event
//! mask is chosen by the caller. Detach the source before freeing state.
use anyhow::{Context, Result, ensure};
use objc2_core_foundation::{
    CFMachPort, CFRetained, CFRunLoop, CFRunLoopSource, kCFRunLoopCommonModes,
};
use objc2_core_graphics::{
    CGEvent, CGEventTapOptions, CGEventTapPlacement, CGEventTapProxy, CGEventType,
};
use std::{cell::RefCell, ffi::c_void, ptr::NonNull};
type Callback = unsafe extern "C-unwind" fn(
    CGEventTapProxy,
    CGEventType,
    *mut CGEvent,
    *mut c_void,
) -> *mut CGEvent;
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C-unwind" {
    // A disabled tap notification may arrive without a key event. Accept
    // a nullable event pointer in the callback, including on older macOS.
    #[link_name = "CGEventTapCreateForPid"]
    fn tap(
        pid: i32,
        place: CGEventTapPlacement,
        options: CGEventTapOptions,
        mask: u64,
        callback: Callback,
        info: *mut c_void,
    ) -> Option<NonNull<CFMachPort>>;
}

pub struct Tap<T> {
    port: CFRetained<CFMachPort>,
    run: CFRetained<CFRunLoop>,
    source: CFRetained<CFRunLoopSource>,
    pub state: Box<RefCell<T>>,
}
impl<T> Tap<T> {
    /// # Safety
    /// The callback must treat its data as a borrowed `RefCell<T>` on this
    /// thread, check for a null event and never retain either pointer.
    pub unsafe fn attach(
        pid: i32,
        options: CGEventTapOptions,
        mask: u64,
        callback: Callback,
        initial: T,
    ) -> Result<Self> {
        ensure!(
            pid > 0 && pid as u32 != std::process::id(),
            "Select a foreground game."
        );
        let run = CFRunLoop::main().context("Missing main run loop")?;
        ensure!(
            CFRunLoop::current()
                .as_deref()
                .is_some_and(|r| std::ptr::eq(r, &*run)),
            "Start game controls on the main thread."
        );
        let state = Box::new(RefCell::new(initial));
        let info = std::ptr::from_ref(&*state).cast_mut().cast();
        // SAFETY: the state stays pinned until the source is detached in Drop.
        let raw = unsafe {
            tap(
                pid,
                CGEventTapPlacement::HeadInsertEventTap,
                options,
                mask,
                callback,
                info,
            )
        }
        .context("Allow UnSynapsed access to the selected game's controls in System Settings.")?;
        // SAFETY: the create call returns one owned reference.
        let port = unsafe { CFRetained::from_raw(raw) };
        let source = CFMachPort::new_run_loop_source(None, Some(&port), 0)
            .context("Could not attach the game's input")?;
        // SAFETY: the named mode is a Core Foundation process constant.
        run.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
        CGEvent::tap_enable(&port, true);
        Ok(Self {
            port,
            run,
            source,
            state,
        })
    }
    pub fn running(&self) -> bool {
        self.port.is_valid() && CGEvent::tap_is_enabled(&self.port)
    }
    pub fn disable(&self) {
        CGEvent::tap_enable(&self.port, false);
    }
}
impl<T> Drop for Tap<T> {
    fn drop(&mut self) {
        self.disable();
        // SAFETY: the source and mode are the ones used in attach.
        self.run
            .remove_source(Some(&self.source), unsafe { kCFRunLoopCommonModes });
        self.port.invalidate();
    }
}
