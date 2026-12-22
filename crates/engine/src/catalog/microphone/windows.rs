//! Endpoint IDs are opaque. Follow
//! the endpoint topology to its adapter and read the USB instance ID there.
use super::{Control, Endpoint, Reading, known};
pub(in crate::catalog) mod mixer;
use crate::meter::windows::{Apartment, Com, Device, Enumerator, Raw, check, enumerator};
use anyhow::{Context, Result, bail, ensure};
use std::ptr;
use windows_sys::{
    Win32::{
        Foundation::PROPERTYKEY,
        Media::Audio::{
            DEVICE_STATE_ACTIVE, ENDPOINT_HARDWARE_SUPPORT_MUTE, ENDPOINT_HARDWARE_SUPPORT_VOLUME,
            eCapture,
        },
        System::{
            Com::{
                CLSCTX_ALL, CoTaskMemFree,
                StructuredStorage::{PROPVARIANT, PropVariantClear, PropVariantToString},
            },
            Variant::VT_LPWSTR,
        },
    },
    core::{GUID, HRESULT},
};

fn usb_id(instance: &str) -> Option<(u16, bool)> {
    super::super::usb_windows::product(instance, known)
}

pub(super) fn present() -> Result<Vec<u16>> {
    super::super::usb_windows::physical(known)
}

const IID_TOPOLOGY: GUID = GUID::from_u128(0x2a07407e_6497_4a18_9787_32f79bd0d98f);
const IID_VOLUME: GUID = GUID::from_u128(0x5cdf2c82_841e_4546_9722_0cf74078229a);
const INSTANCE_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0x78c34fc8_104a_4aca_9ea4_524d52996e57),
    pid: 256,
};

// SDK vtable prefixes following IUnknown. Unused slots are pointer-sized.
// mmdeviceapi.h, devicetopology.h, propsys.h and endpointvolume.h
#[repr(C)]
struct Collection {
    count: unsafe extern "system" fn(Raw, *mut u32) -> HRESULT,
    item: unsafe extern "system" fn(Raw, u32, *mut Raw) -> HRESULT,
}
#[repr(C)]
struct Topology {
    connector_count: unsafe extern "system" fn(Raw, *mut u32) -> HRESULT,
    connector: unsafe extern "system" fn(Raw, u32, *mut Raw) -> HRESULT,
}
#[repr(C)]
struct Connector {
    _through_get_connector_id_connected_to: [usize; 7],
    device_id_connected_to: unsafe extern "system" fn(Raw, *mut *mut u16) -> HRESULT,
}
#[repr(C)]
struct Properties {
    _get_count_and_at: [usize; 2],
    get_value: unsafe extern "system" fn(Raw, *const PROPERTYKEY, *mut PROPVARIANT) -> HRESULT,
}
#[repr(C)]
struct Volume {
    _through_set_master_db: [usize; 4],
    set_scalar: unsafe extern "system" fn(Raw, f32, *const GUID) -> HRESULT,
    _get_master_db: usize,
    get_scalar: unsafe extern "system" fn(Raw, *mut f32) -> HRESULT,
    _channel_levels: [usize; 4],
    set_mute: unsafe extern "system" fn(Raw, i32, *const GUID) -> HRESULT,
    get_mute: unsafe extern "system" fn(Raw, *mut i32) -> HRESULT,
    _step_functions: [usize; 3],
    hardware_support: unsafe extern "system" fn(Raw, *mut u32) -> HRESULT,
}

fn adapter_id(devices: &Com<Enumerator>, endpoint: &Com<Device>) -> Result<String> {
    // SAFETY: each interface above matches the named SDK method's result.
    // The connector allocates an opaque ID that is passed straight back
    // to GetDevice. Its memory and the property variant are freed even on
    // lookup or conversion failure.
    unsafe {
        let topology = Com::<Topology>::acquire("Capture topology", |out| {
            (endpoint.vtable().methods.activate)(
                endpoint.raw(),
                &IID_TOPOLOGY,
                CLSCTX_ALL,
                ptr::null_mut(),
                out,
            )
        })?;
        let mut count = 0;
        check(
            (topology.vtable().methods.connector_count)(topology.raw(), &mut count),
            "Capture connectors",
        )?;
        ensure!(count == 1, "Ambiguous capture topology");
        let connector = Com::<Connector>::acquire("Capture connector", |out| {
            (topology.vtable().methods.connector)(topology.raw(), 0, out)
        })?;
        let mut id = ptr::null_mut();
        check(
            (connector.vtable().methods.device_id_connected_to)(connector.raw(), &mut id),
            "Audio adapter ID",
        )?;
        ensure!(!id.is_null(), "Missing audio adapter ID");
        let adapter = Com::<Device>::acquire("Audio adapter", |out| {
            (devices.vtable().methods.get_device)(devices.raw(), id, out)
        });
        CoTaskMemFree(id.cast());
        let adapter = adapter?;
        let properties = Com::<Properties>::acquire("Audio adapter properties", |out| {
            (adapter.vtable().methods.open_properties)(adapter.raw(), 0, out)
        })?;
        let mut value = PROPVARIANT::default();
        let mut text = [0; 512];
        let status =
            (properties.vtable().methods.get_value)(properties.raw(), &INSTANCE_ID, &mut value);
        let result = check(status, "Audio USB instance ID").and_then(|()| {
            ensure!(
                value.Anonymous.Anonymous.vt == VT_LPWSTR,
                "Unexpected adapter ID type"
            );
            check(
                PropVariantToString(&value, text.as_mut_ptr(), text.len() as u32),
                "Audio adapter identity",
            )
        });
        PropVariantClear(&mut value);
        result?;
        let end = text
            .iter()
            .position(|&unit| unit == 0)
            .context("Invalid adapter ID")?;
        Ok(String::from_utf16(&text[..end])?)
    }
}

struct Microphone {
    endpoint: Com<Device>,
    volume: Com<Volume>,
    devices: Com<Enumerator>,
    instance: String,
    // Drop all COM references before uninitializing this worker apartment.
    _apartment: Apartment,
}

pub(super) fn open(pid: u16) -> Result<impl Endpoint> {
    ensure!(
        known(pid) && present()?.into_iter().filter(|&p| p == pid).count() == 1,
        "Connect one USB microphone of this model"
    );
    let (apartment, devices) = enumerator()?;
    let mut selected = None;
    // SAFETY: EnumAudioEndpoints returns IMMDeviceCollection, Item returns
    // IMMDevice and IID_VOLUME requests IAudioEndpointVolume. All out pointers
    // refer to initialized locals and all references stay on this thread.
    unsafe {
        let list = Com::<Collection>::acquire("Capture endpoints", |out| {
            (devices.vtable().methods.enumerate)(devices.raw(), eCapture, DEVICE_STATE_ACTIVE, out)
        })?;
        let mut count = 0;
        check(
            (list.vtable().methods.count)(list.raw(), &mut count),
            "Capture endpoint count",
        )?;
        for index in 0..count {
            let device = Com::<Device>::acquire("Capture endpoint", |out| {
                (list.vtable().methods.item)(list.raw(), index, out)
            })?;
            let Ok(id) = adapter_id(&devices, &device) else {
                continue;
            };
            if usb_id(&id).is_some_and(|(model, _)| model == pid)
                && crate::catalog::units::node(pid, &id)
            {
                ensure!(selected.is_none(), "Multiple matching microphone endpoints");
                selected = Some((device, id));
            }
        }
        let (endpoint, instance) =
            selected.context("No active microphone on the selected USB adapter")?;
        let volume = Com::<Volume>::acquire("Microphone controls", |out| {
            (endpoint.vtable().methods.activate)(
                endpoint.raw(),
                &IID_VOLUME,
                CLSCTX_ALL,
                ptr::null_mut(),
                out,
            )
        })?;
        Ok(Microphone {
            endpoint,
            volume,
            devices,
            instance,
            _apartment: apartment,
        })
    }
}

fn require_hardware(control: Control, mask: u32) -> Result<()> {
    let bit = match control {
        Control::MicrophoneVolume => ENDPOINT_HARDWARE_SUPPORT_VOLUME,
        Control::MicrophoneMute => ENDPOINT_HARDWARE_SUPPORT_MUTE,
        _ => bail!("Invalid microphone control"),
    };
    ensure!(
        mask & bit != 0,
        "No hardware support for this microphone control"
    );
    Ok(())
}

impl Endpoint for Microphone {
    fn read(&self, control: Control) -> Result<Reading> {
        let v = &self.volume.vtable().methods;
        let raw = self.volume.raw();
        let mut state = 0;
        let mut mask = 0;
        // SAFETY: the endpoint and volume references are held for this
        // session, and each method writes one DWORD, BOOL or FLOAT.
        unsafe {
            check(
                (self.endpoint.vtable().methods.get_state)(self.endpoint.raw(), &mut state),
                "Microphone state",
            )?;
            ensure!(
                state == DEVICE_STATE_ACTIVE,
                "Microphone is no longer active"
            );
            check(
                (v.hardware_support)(raw, &mut mask),
                "Microphone capabilities",
            )?;
            require_hardware(control, mask)?;
            match control {
                Control::MicrophoneMute => {
                    let mut value = 0;
                    check((v.get_mute)(raw, &mut value), "Microphone mute")?;
                    Ok(Reading::Mute(value != 0))
                }
                Control::MicrophoneVolume => {
                    let mut value = f32::NAN;
                    check((v.get_scalar)(raw, &mut value), "Microphone volume")?;
                    Ok(Reading::Volume(value))
                }
                _ => bail!("Invalid microphone control"),
            }
        }
    }

    fn write(&self, setting: Reading) -> Result<()> {
        let (pid, _) = usb_id(&self.instance).context("Missing microphone identity")?;
        ensure!(
            present()?.into_iter().filter(|&p| p == pid).count() == 1
                && adapter_id(&self.devices, &self.endpoint)? == self.instance,
            "Microphone connection changed. Read again"
        );
        let v = &self.volume.vtable().methods;
        let raw = self.volume.raw();
        // SAFETY: Session checked the hardware flag on this same handle
        // immediately before the edit. The event context GUID is optional.
        unsafe {
            match setting {
                Reading::Mute(mute) => check(
                    (v.set_mute)(raw, i32::from(mute), ptr::null()),
                    "Microphone mute",
                ),
                Reading::Volume(level) => {
                    check((v.set_scalar)(raw, level, ptr::null()), "Microphone volume")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_identity_excludes_receivers_and_virtual_or_similarly_named_inputs() {
        assert_eq!(usb_id(r"USB\VID_1532&PID_0542\123"), Some((0x0542, false)));
        assert_eq!(
            usb_id(r"usb\vid_1532&pid_058c&mi_03\123"),
            Some((0x058c, true))
        );
        for invalid in [
            r"USB\VID_1532&PID_052C\123",
            r"USB\VID_1532&PID_056A\123",
            r"USB\VID_1532&PID_0542F\123",
            r"SWD\MMDEVAPI\USB\VID_1532&PID_0542\123",
            r"USB\VID_1337&PID_0542\VID_1532&PID_0542",
        ] {
            assert_eq!(usb_id(invalid), None);
        }
    }

    #[test]
    fn software_and_meter_only_capabilities_never_enable_an_edit() {
        for mask in 0..=7 {
            assert_eq!(
                require_hardware(Control::MicrophoneVolume, mask).is_ok(),
                mask & 1 != 0
            );
            assert_eq!(
                require_hardware(Control::MicrophoneMute, mask).is_ok(),
                mask & 2 != 0
            );
        }
    }
}
