//! Virtual output for an explicitly started local switch session.
use super::*;
use std::ffi::CStr;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFDataCreate(a: Ref, bytes: *const u8, len: isize) -> Ref;
    fn CFDictionaryCreate(
        a: Ref,
        keys: *const Ref,
        values: *const Ref,
        count: isize,
        key_callbacks: Ref,
        value_callbacks: Ref,
    ) -> Ref;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
}
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDUserDeviceCreate(a: Ref, props: Ref) -> Ref;
    fn IOHIDUserDeviceHandleReport(dev: Ref, bytes: *const u8, len: isize) -> i32;
}
pub struct VirtualPad(Owned);
impl VirtualPad {
    pub fn new(name: &CStr, descriptor: &[u8]) -> Result<Self> {
        let keys = [cf_string(c"Product")?, cf_string(c"ReportDescriptor")?];
        let title = cf_string(name)?;
        let data = unsafe { CFDataCreate(null(), descriptor.as_ptr(), descriptor.len() as isize) };
        ensure!(!data.is_null(), "Couldn’t prepare HID report");
        let data = Owned(data);
        let dict = unsafe {
            CFDictionaryCreate(
                null(),
                [keys[0].0, keys[1].0].as_ptr(),
                [title.0, data.0].as_ptr(),
                2,
                (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast(),
            )
        };
        ensure!(!dict.is_null(), "Couldn’t describe HID device");
        let props = Owned(dict);
        let hid = unsafe { IOHIDUserDeviceCreate(null(), props.0) };
        ensure!(
            !hid.is_null(),
            "macOS couldn’t create the game device. Check the virtual HID entitlement."
        );
        Ok(Self(Owned(hid)))
    }
    pub fn report(&self, data: &[u8]) -> Result<()> {
        let result =
            unsafe { IOHIDUserDeviceHandleReport(self.0.0, data.as_ptr(), data.len() as isize) };
        ensure!(result == 0, "macOS refused controller input ({result:#x})");
        Ok(())
    }
}
