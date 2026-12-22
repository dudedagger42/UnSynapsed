//! Audio Meter samples the default Windows multimedia **render** endpoint.
//! GetPeakValue returns one level. No recording stream or microphone is opened.
use anyhow::Result;

pub const AVAILABLE: bool = cfg!(windows);

#[cfg(any(windows, test))]
fn normalized(peak: f32) -> Result<f32> {
    anyhow::ensure!((0.0..=1.0).contains(&peak), "Invalid audio output level");
    Ok(peak)
}

#[cfg(windows)]
pub use windows::{Meter, open};

#[cfg(windows)]
pub mod windows {
    use super::{Result, normalized};
    use anyhow::{Context, ensure};
    use std::{
        ffi::c_void,
        ptr::{self, NonNull},
    };
    use windows_sys::core::{GUID, HRESULT, IUnknown_Vtbl};

    const ENUMERATOR: GUID = GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
    const IID_ENUMERATOR: GUID = GUID::from_u128(0xa95664d2_9614_4f35_a746_de8db63617e6);
    const IID_METER: GUID = GUID::from_u128(0xc02216f6_8c67_4b5b_9d00_d008e73e0064);
    const INPROC_SERVER: u32 = 1;
    const RENDER: i32 = 0;
    const MULTIMEDIA: i32 = 1;
    const MULTITHREADED: u32 = 0;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, mode: u32) -> HRESULT;
        fn CoUninitialize();
        fn CoCreateInstance(
            class: *const GUID,
            outer: *mut c_void,
            context: u32,
            iid: *const GUID,
            result: *mut *mut c_void,
        ) -> HRESULT;
    }

    // Prefixes of the Windows SDK vtables in mmdeviceapi.h and endpointvolume.h.
    #[repr(C)]
    pub struct Vtable<T> {
        base: IUnknown_Vtbl,
        pub methods: T,
    }
    pub type Raw = *mut c_void;
    #[repr(C)]
    pub struct Enumerator {
        pub enumerate: unsafe extern "system" fn(Raw, i32, u32, *mut Raw) -> HRESULT,
        pub default_endpoint: unsafe extern "system" fn(Raw, i32, i32, *mut Raw) -> HRESULT,
        pub get_device: unsafe extern "system" fn(Raw, *const u16, *mut Raw) -> HRESULT,
    }
    #[repr(C)]
    pub struct Device {
        pub activate: unsafe extern "system" fn(Raw, *const GUID, u32, Raw, *mut Raw) -> HRESULT,
        pub open_properties: unsafe extern "system" fn(Raw, u32, *mut Raw) -> HRESULT,
        pub get_id: unsafe extern "system" fn(Raw, *mut *mut u16) -> HRESULT,
        pub get_state: unsafe extern "system" fn(Raw, *mut u32) -> HRESULT,
    }
    #[repr(C)]
    struct AudioMeter {
        get_peak: unsafe extern "system" fn(Raw, *mut f32) -> HRESULT,
    }

    pub fn check(status: HRESULT, action: &str) -> Result<()> {
        ensure!(status >= 0, "{action} failed (HRESULT 0x{status:08X})");
        Ok(())
    }

    // Uninitialization must run on the same thread as initialization.
    pub struct Apartment(std::marker::PhantomData<Raw>);
    impl Drop for Apartment {
        fn drop(&mut self) {
            // Each successful initialization, including S_FALSE, needs a release.
            unsafe { CoUninitialize() };
        }
    }

    // Own one interface reference. NonNull keeps it on the worker thread.
    pub struct Com<T>(NonNull<*const Vtable<T>>);
    impl<T> Com<T> {
        /// # Safety
        /// The call must return a new COM reference whose vtable matches T.
        pub unsafe fn acquire(
            action: &str,
            call: impl FnOnce(*mut Raw) -> HRESULT,
        ) -> Result<Self> {
            let mut result = ptr::null_mut();
            check(call(&mut result), action)?;
            Ok(Self(
                NonNull::new(result.cast()).context("Missing audio interface")?,
            ))
        }
        pub fn raw(&self) -> Raw {
            self.0.as_ptr().cast()
        }
        pub fn vtable(&self) -> &Vtable<T> {
            // The interface pointer starts with the vtable pointer and we hold a reference.
            unsafe { &**self.0.as_ptr() }
        }
    }
    impl<T> Drop for Com<T> {
        fn drop(&mut self) {
            unsafe { (self.vtable().base.Release)(self.raw()) };
        }
    }

    pub struct Meter {
        meter: Com<AudioMeter>,
        // Struct fields drop in declaration order. Release the meter before COM.
        _apartment: Apartment,
    }

    // Bind the apartment first so local COM references drop before it, even
    // on an early return while looking up an endpoint.
    pub fn enumerator() -> Result<(Apartment, Com<Enumerator>)> {
        // SAFETY: the IID identifies IMMDeviceEnumerator. The null outer
        // disables aggregation. Keep the apartment alive past all references.
        unsafe {
            check(
                CoInitializeEx(ptr::null_mut(), MULTITHREADED),
                "Audio COM initialization",
            )?;
            let apartment = Apartment(std::marker::PhantomData);
            let devices = Com::<Enumerator>::acquire("Audio device enumeration", |out| {
                CoCreateInstance(
                    &ENUMERATOR,
                    ptr::null_mut(),
                    INPROC_SERVER,
                    &IID_ENUMERATOR,
                    out,
                )
            })?;
            Ok((apartment, devices))
        }
    }

    pub fn open() -> Result<Meter> {
        let (apartment, devices) = enumerator()?;
        // SAFETY: the IIDs identify exactly these SDK interfaces.
        // IAudioMeterInformation takes no activation parameters.
        unsafe {
            let output = Com::<Device>::acquire("Default audio output", |out| {
                (devices.vtable().methods.default_endpoint)(devices.raw(), RENDER, MULTIMEDIA, out)
            })?;
            let meter = Com::<AudioMeter>::acquire("Audio output meter", |out| {
                (output.vtable().methods.activate)(
                    output.raw(),
                    &IID_METER,
                    INPROC_SERVER,
                    ptr::null_mut(),
                    out,
                )
            })?;
            Ok(Meter {
                meter,
                _apartment: apartment,
            })
        }
    }

    impl Meter {
        pub fn peak(&mut self) -> Result<f32> {
            let mut peak = 0.0;
            // The interface is alive and GetPeakValue writes one FLOAT.
            let status =
                unsafe { (self.meter.vtable().methods.get_peak)(self.meter.raw(), &mut peak) };
            check(status, "Reading audio output level")?;
            normalized(peak)
        }
    }
}

#[cfg(not(windows))]
pub struct Meter;

#[cfg(not(windows))]
pub fn open() -> Result<Meter> {
    anyhow::bail!("Audio Meter requires Windows audio output metering")
}

#[cfg(not(windows))]
impl Meter {
    pub fn peak(&mut self) -> Result<f32> {
        anyhow::bail!("Audio Meter requires Windows audio output metering")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn output_levels_keep_the_full_range_and_reject_invalid_samples() {
        for n in [0.0, 0.001, 0.25, 0.5, 1.0] {
            assert_eq!(super::normalized(n).unwrap(), n);
        }
        for n in [-0.1, 1.01, f32::INFINITY, f32::NEG_INFINITY, f32::NAN] {
            assert!(super::normalized(n).is_err());
        }
    }
}
