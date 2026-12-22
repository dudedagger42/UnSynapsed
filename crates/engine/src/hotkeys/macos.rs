//! RegisterEventHotKey delivers only requested shortcuts on the app event loop.
use super::*;
use anyhow::{Result, ensure};
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
type Handle = *mut c_void;
type Handler = unsafe extern "C" fn(Handle, Handle, Handle) -> i32;
#[repr(C)]
struct Id {
    signature: u32,
    index: u32,
}
#[repr(C)]
struct Spec {
    class: u32,
    kind: u32,
}
#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> Handle;
    fn InstallEventHandler(
        target: Handle,
        callback: Handler,
        n: u32,
        list: *const Spec,
        context: Handle,
        out: *mut Handle,
    ) -> i32;
    fn RemoveEventHandler(handler: Handle) -> i32;
    fn RegisterEventHotKey(
        code: u32,
        mods: u32,
        key: Id,
        target: Handle,
        options: u32,
        out: *mut Handle,
    ) -> i32;
    fn UnregisterEventHotKey(key: Handle) -> i32;
    fn GetEventParameter(
        event: Handle,
        name: u32,
        kind: u32,
        ty: *const u32,
        len: u32,
        size: *mut u32,
        data: Handle,
    ) -> i32;
}
struct Listener {
    keys: Vec<Chord>,
    events: Events,
}
const SIGNATURE: u32 = u32::from_be_bytes(*b"UnSy");
unsafe extern "C" fn callback(_: Handle, event: Handle, data: Handle) -> i32 {
    let mut id = Id {
        signature: 0,
        index: 0,
    };
    // SAFETY: Carbon passes the boxed Listener while the handler is installed.
    let ok = unsafe {
        GetEventParameter(
            event,
            u32::from_be_bytes(*b"----"),
            u32::from_be_bytes(*b"hkid"),
            null(),
            size_of::<Id>() as u32,
            null_mut(),
            (&mut id as *mut Id).cast(),
        )
    };
    if ok != 0 || id.signature != SIGNATURE || data.is_null() {
        return -9874;
    }
    let listener = unsafe { &*data.cast::<Listener>() };
    if let Some(&key) = listener.keys.get(id.index as usize) {
        listener.events.notify(key);
    }
    0
}
pub(crate) struct Owner {
    registrations: Vec<Handle>,
    handler: Handle,
    _listener: Box<Listener>,
}
impl Owner {
    pub(super) fn new(keys: Vec<Chord>, events: Events) -> Result<(Self, Errors)> {
        let mut errors = Errors::new();
        let mut listener = Box::new(Listener { keys, events });
        let mut handler = null_mut();
        let spec = Spec {
            class: u32::from_be_bytes(*b"keyb"),
            kind: 5,
        };
        // SAFETY: registration and removal run on the main application thread.
        unsafe {
            let app = GetApplicationEventTarget();
            ensure!(
                InstallEventHandler(
                    app,
                    callback,
                    1,
                    &spec,
                    (&mut *listener as *mut Listener).cast(),
                    &mut handler
                ) == 0,
                "Cannot register shortcuts."
            );
            let mut registrations = vec![];
            for (index, k) in listener.keys.iter().enumerate() {
                let mut handle = null_mut();
                let m = u32::from(k.mods);
                let mods = ((m & 1) << 12) | ((m & 2) << 8) | ((m & 4) << 9) | ((m & 8) << 5);
                let key = Id {
                    signature: SIGNATURE,
                    index: index as u32,
                };
                if let Some(code) = crate::keycodes::code(k.usage)
                    && RegisterEventHotKey(code.into(), mods, key, app, 0, &mut handle) == 0
                {
                    registrations.push(handle);
                } else {
                    errors.insert(*k, "Unavailable or already registered by macOS.".into());
                }
            }
            Ok((
                Self {
                    registrations,
                    handler,
                    _listener: listener,
                },
                errors,
            ))
        }
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        // SAFETY: the Listener outlives the handler and all its registrations.
        unsafe {
            for &key in &self.registrations {
                UnregisterEventHotKey(key);
            }
            RemoveEventHandler(self.handler);
        }
    }
}
