//! Compare only relative X/Y values from non-exclusively opened mice on
//! the calibration worker's private run loop. Release access on every exit.
use super::*;
use crate::matching::{Measure, Progress};
type ValueCallback = unsafe extern "C" fn(*mut c_void, i32, Ref, Ref);
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDDeviceRegisterInputValueCallback(
        d: Ref,
        callback: Option<ValueCallback>,
        ctx: *mut c_void,
    );
    fn IOHIDValueGetElement(v: Ref) -> Ref;
    fn IOHIDValueGetIntegerValue(v: Ref) -> isize;
    fn IOHIDElementGetUsagePage(element: Ref) -> u32;
    fn IOHIDElementGetUsage(element: Ref) -> u32;
    fn IOHIDElementIsRelative(element: Ref) -> u8;
}

struct Reading {
    meter: RefCell<Measure>,
    failed: Cell<bool>,
}
struct Observer {
    reading: Rc<Reading>,
    target: bool,
    device: Device,
    mode: Rc<Owned>,
}

unsafe extern "C" fn change(ctx: *mut c_void, code: i32, _sender: Ref, value: Ref) {
    // SAFETY: each observer is retained until after the last callback is
    // removed on this same thread. IOHID owns the value for this call.
    let o = unsafe { &*ctx.cast::<Observer>() };
    if code != 0 || value.is_null() {
        o.reading.failed.set(true);
        return;
    }
    let element = unsafe { IOHIDValueGetElement(value) };
    if element.is_null()
        || unsafe { IOHIDElementGetUsagePage(element) != 1 || IOHIDElementIsRelative(element) == 0 }
    {
        return;
    }
    let axis = unsafe { IOHIDElementGetUsage(element) };
    if !matches!(axis, 0x30 | 0x31) {
        return;
    }
    let Ok(delta) = i32::try_from(unsafe { IOHIDValueGetIntegerValue(value) }) else {
        o.reading.failed.set(true);
        return;
    };
    let (x, y) = if axis == 0x30 { (delta, 0) } else { (0, delta) };
    let Ok(mut m) = o.reading.meter.try_borrow_mut() else {
        o.reading.failed.set(true);
        return;
    };
    if m.add(o.target, o.device.0.0 as usize, x, y).is_err() {
        o.reading.failed.set(true);
    }
}
unsafe extern "C" fn detach(ctx: *mut c_void, _code: i32, _sender: Ref) {
    let observer = unsafe { &*ctx.cast::<Observer>() };
    observer.reading.failed.set(true);
}
impl Drop for Observer {
    fn drop(&mut self) {
        unsafe {
            let device = self.device.0.0;
            IOHIDDeviceUnscheduleFromRunLoop(device, CFRunLoopGetCurrent(), self.mode.0);
            IOHIDDeviceRegisterInputValueCallback(device, None, null_mut());
            IOHIDDeviceRegisterRemovalCallback(device, None, null_mut());
        }
    }
}

pub fn compare(pid: u16, base: u16, update: impl Fn(Progress) -> Result<bool>) -> Result<()> {
    let run_loop = unsafe { CFRunLoopGetCurrent() };
    ensure!(!run_loop.is_null(), "Unable to compare mouse movement");
    let mode = Rc::new(cf_string(c"UnSynapsed.compare")?);
    let reading = Rc::new(Reading {
        meter: RefCell::new(Measure::new(base)),
        failed: Cell::new(false),
    });
    let mut listeners = Vec::new();
    for entry in devices()? {
        if prop(&entry, c"PrimaryUsagePage") != 1 || prop(&entry, c"PrimaryUsage") != 2 {
            continue;
        }
        let target =
            prop(&entry, c"VendorID") == 0x1532 && prop(&entry, c"ProductID") == i32::from(pid);
        let d = entry.0;
        if unsafe { IOHIDDeviceOpen(d, 0) } != 0 {
            continue;
        }
        let o = Rc::new(Observer {
            reading: reading.clone(),
            mode: mode.clone(),
            device: Device(entry, 0),
            target,
        });
        let context = Rc::as_ptr(&o).cast_mut().cast();
        listeners.push(o);
        unsafe {
            IOHIDDeviceRegisterInputValueCallback(d, Some(change), context);
            IOHIDDeviceRegisterRemovalCallback(d, Some(detach), context);
            IOHIDDeviceScheduleWithRunLoop(d, run_loop, mode.0);
        }
    }
    ensure!(
        listeners.iter().any(|o| o.target) && listeners.iter().any(|o| !o.target),
        "Connect two accessible mice. If Input Monitoring is unavailable, use Compare movement or Known DPI."
    );
    loop {
        let status = unsafe { CFRunLoopRunInMode(mode.0, 0.01, 0) };
        ensure!(
            !reading.failed.get() && status == 3,
            "A mouse disconnected or movement was ambiguous. Retry with two mice."
        );
        if update(reading.meter.borrow().poll()?)? {
            return Ok(());
        }
    }
}
