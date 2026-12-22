//! vJoy's installed C interface. Resolve the standard Program Files path from
//! Windows. Never load a library from PATH, the current directory or a profile.
use super::*;
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{FreeLibrary, HMODULE},
    System::{Com::CoTaskMemFree, LibraryLoader::*},
    UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath},
};
struct Module(HMODULE);
impl Module {
    fn open() -> Result<Self> {
        let dir = unsafe {
            let mut p = null_mut();
            let result = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, null_mut(), &mut p);
            if result < 0 || p.is_null() {
                CoTaskMemFree(p.cast());
                bail!("Windows couldn’t locate Program Files")
            }
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            let path = OsString::from_wide(std::slice::from_raw_parts(p, n));
            CoTaskMemFree(p.cast());
            PathBuf::from(path)
        };
        let dir = dir.join("vJoy").join(if cfg!(target_pointer_width = "64") {
            "x64"
        } else {
            "x86"
        });
        let path = dir.join("vJoyInterface.dll");
        let name = path
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let lib = unsafe {
            LoadLibraryExW(
                name.as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        ensure!(!lib.is_null(), "{}", Port::Joystick.backend());
        Ok(Self(lib))
    }
}
impl Drop for Module {
    fn drop(&mut self) {
        unsafe {
            FreeLibrary(self.0);
        }
    }
}
type Check = unsafe extern "C" fn(u32) -> i32;
type Bounds = unsafe extern "C" fn(u32, u32, *mut i32) -> i32;
type SetAxis = unsafe extern "C" fn(i32, u32, u32) -> i32;
type SetButton = unsafe extern "C" fn(i32, u32, u8) -> i32;
type Release = unsafe extern "C" fn(u32);
struct Api {
    _module: Module,
    status: Check,
    acquire: Check,
    release: Release,
    reset: Check,
    buttons: Check,
    min: Bounds,
    max: Bounds,
    axis: SetAxis,
    button: SetButton,
}
impl Api {
    fn load() -> Result<Self> {
        let module = Module::open()?;
        // The C signatures are those of vjoyinterface.h. Keep the module
        // alive until after the final neutral report and RelinquishVJD.
        macro_rules! sym {
            ($name:literal,$ty:ty) => {{
                let ptr = unsafe { GetProcAddress(module.0, $name.as_ptr().cast()) }
                    .context("Unsupported vJoy interface")?;
                unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(ptr) }
            }};
        }
        Ok(Self {
            status: sym!(c"GetVJDStatus", Check),
            acquire: sym!(c"AcquireVJD", Check),
            release: sym!(c"RelinquishVJD", Release),
            reset: sym!(c"ResetVJD", Check),
            buttons: sym!(c"GetVJDButtonNumber", Check),
            min: sym!(c"GetVJDAxisMin", Bounds),
            max: sym!(c"GetVJDAxisMax", Bounds),
            axis: sym!(c"SetAxis", SetAxis),
            button: sym!(c"SetBtn", SetButton),
            _module: module,
        })
    }
}
pub(in crate::game_keys::pad) struct Device {
    api: Api,
    id: u32,
    limits: [Option<(i32, i32)>; 6],
    buttons: u32,
    last: Option<Frame>,
}
fn axis(v: i16, lo: i32, hi: i32) -> i32 {
    let size = i64::from(hi) - i64::from(lo);
    let center = i64::from(lo) + (size + 1) / 2;
    let n = i64::from(v);
    if n < 0 {
        (center + n * (center - i64::from(lo)) / 128) as i32
    } else {
        (center + n * (i64::from(hi) - center) / 127) as i32
    }
}
impl Device {
    pub(super) fn open(rows: &[Destination]) -> Result<Self> {
        let mut need = [false; 6];
        let mut buttons = 0u32;
        for &d in rows {
            match d {
                Destination::Axis(dir) => {
                    let (rot, v) = dir.vector();
                    for (i, x) in v.into_iter().enumerate() {
                        if x != 0 {
                            need[i + if rot { 3 } else { 0 }] = true;
                        }
                    }
                }
                Destination::Button(i) => buttons |= 1 << (i - 1),
                _ => bail!("Invalid joystick output"),
            }
        }
        let api = Api::load()?;
        const FREE: i32 = 1;
        'devices: for id in 1..=16 {
            if unsafe {
                (api.status)(id) != FREE
                    || (api.buttons)(id) < (32 - buttons.leading_zeros()) as i32
            } {
                continue;
            }
            let mut limits = [None; 6];
            for (i, &used) in need.iter().enumerate() {
                if !used {
                    continue;
                }
                let (mut a, mut b) = (0, 0);
                let n = 0x30 + i as u32;
                if unsafe { (api.min)(id, n, &mut a) == 0 || (api.max)(id, n, &mut b) == 0 }
                    || a >= b
                {
                    continue 'devices;
                }
                limits[i] = Some((a, b));
            }
            if unsafe { (api.acquire)(id) } != 0 {
                let d = Self {
                    api,
                    id,
                    limits,
                    buttons,
                    last: None,
                };
                ensure!(
                    unsafe { (d.api.reset)(id) } != 0,
                    "vJoy couldn’t release the controls"
                );
                return Ok(d);
            }
        }
        bail!("{}", Port::Joystick.backend())
    }
    pub(super) fn send(&mut self, next: Frame) -> Result<()> {
        // A partial send invalidates the cache, so cleanup releases every
        // configured output even if the last update failed halfway through.
        let last = self.last.take();
        for (i, entry) in self.limits.iter().enumerate() {
            if let Some((lo, hi)) = *entry
                && last.is_none_or(|f| f.axes[i] != next.axes[i])
            {
                let value = axis(next.axes[i], lo, hi);
                ensure!(
                    unsafe { (self.api.axis)(value, self.id, 0x30 + i as u32) } != 0,
                    "vJoy axis unavailable"
                );
            }
        }
        let changed = self.buttons & last.map_or(u32::MAX, |f| f.buttons ^ next.buttons);
        for n in 0..24 {
            let bit = 1 << n;
            if changed & bit != 0 {
                ensure!(
                    unsafe {
                        (self.api.button)(i32::from(next.buttons & bit != 0), self.id, n + 1)
                    } != 0,
                    "vJoy button unavailable"
                );
            }
        }
        self.last = Some(next);
        Ok(())
    }
}
impl Drop for Device {
    fn drop(&mut self) {
        unsafe {
            (self.api.reset)(self.id);
            (self.api.release)(self.id);
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn full_range_hits_center_and_both_ends() {
        for (lo, hi, mid) in [(0, 32768, 16384), (1, 32768, 16385), (-32768, 32767, 0)] {
            assert_eq!(
                [-128, 0, 127].map(|v| super::axis(v, lo, hi)),
                [lo, mid, hi]
            );
        }
    }
}
