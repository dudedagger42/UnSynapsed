//! Windows discovery for USB devices that do not necessarily expose HID.
//! Match hardware on the USB instance, then ask Configuration Manager for
//! the exact class interface belonging to that instance. Interface paths
//! are opaque. Discovery does not open a device or query its settings.
use anyhow::{Result, bail, ensure};
use windows_sys::{
    Win32::Devices::DeviceAndDriverInstallation::{
        CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_GETIDLIST_FILTER_ENUMERATOR,
        CM_GETIDLIST_FILTER_PRESENT, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW,
        CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW, CR_BUFFER_SMALL,
        CR_SUCCESS,
    },
    core::GUID,
};

// Hardware IDs are anchored to the USB bus and parsed separately from the
// instance string. The flag distinguishes a composite interface from its
// physical USB parent, so unplug checks count each device only once.
pub(super) fn product(instance: &str, known: fn(u16) -> bool) -> Option<(u16, bool)> {
    let instance = instance.to_ascii_uppercase();
    let (hardware, serial) = instance
        .strip_prefix(r"USB\VID_1532&PID_")?
        .split_once('\\')?;
    if serial.is_empty() || serial.contains('\\') {
        return None;
    }
    let (id, interface) = match hardware.split_once("&MI_") {
        Some((id, mi)) if mi.len() == 2 && mi.bytes().all(|b| b.is_ascii_hexdigit()) => (id, true),
        Some(_) => return None,
        None => (hardware, false),
    };
    if id.len() != 4 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let pid = u16::from_str_radix(id, 16).ok()?;
    known(pid).then_some((pid, interface))
}

fn strings(
    size: impl Fn(&mut u32) -> u32,
    fill: impl Fn(&mut [u16]) -> u32,
) -> Result<Vec<String>> {
    for _ in 0..3 {
        let mut len = 0;
        ensure!(
            size(&mut len) == CR_SUCCESS && (1..=1_048_576).contains(&len),
            "Cannot list USB devices"
        );
        let mut buffer = vec![0; len as usize];
        let status = fill(&mut buffer);
        if status == CR_BUFFER_SMALL {
            continue;
        }
        ensure!(
            status == CR_SUCCESS && buffer.last() == Some(&0),
            "USB enumeration failed"
        );
        return buffer
            .split(|&c| c == 0)
            .take_while(|id| !id.is_empty())
            .map(|id| Ok(String::from_utf16(id)?))
            .collect();
    }
    bail!("USB list changed during discovery")
}

pub(super) fn nodes(bus: &str) -> Result<Vec<String>> {
    let name: Vec<_> = bus.encode_utf16().chain([0]).collect();
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    // SAFETY: the enumerator is a terminated string. The count
    // and buffer lengths are in wide characters, and both calls are synchronous.
    strings(
        |len| unsafe { CM_Get_Device_ID_List_SizeW(len, name.as_ptr(), flags) },
        |buf| unsafe {
            CM_Get_Device_ID_ListW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, flags)
        },
    )
}

pub(super) fn physical(known: fn(u16) -> bool) -> Result<Vec<u16>> {
    Ok(nodes("USB")?
        .iter()
        .filter_map(|id| {
            let (pid, interface) = product(id, known)?;
            (!interface && super::units::node(pid, id)).then_some(pid)
        })
        .collect())
}

pub(super) fn interfaces(class: &GUID, known: fn(u16) -> bool) -> Result<Vec<(u16, String)>> {
    let mut found = Vec::new();
    for id in nodes("USB")? {
        let Some((pid, _)) = product(&id, known) else {
            continue;
        };
        if !super::units::node(pid, &id) {
            continue;
        }
        found.extend(paths_for(class, &id)?.into_iter().map(|path| (pid, path)));
    }
    Ok(found)
}

/// Every present interface of this class, on any bus.
pub(super) fn paths(class: &GUID) -> Result<Vec<String>> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    // SAFETY: a null instance ID asks for all devices. The size reported to
    // the OS is the allocated buffer length in WCHARs.
    strings(
        |len| unsafe { CM_Get_Device_Interface_List_SizeW(len, class, std::ptr::null(), flags) },
        |buf| unsafe {
            CM_Get_Device_Interface_ListW(
                class,
                std::ptr::null(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                flags,
            )
        },
    )
}

pub(super) fn paths_for(class: &GUID, id: &str) -> Result<Vec<String>> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let name: Vec<_> = id.encode_utf16().chain([0]).collect();
    // SAFETY: the instance ID is terminated and held across both calls.
    // The size reported to the OS is the allocated buffer length in WCHARs.
    strings(
        |len| unsafe { CM_Get_Device_Interface_List_SizeW(len, class, name.as_ptr(), flags) },
        |buf| unsafe {
            CM_Get_Device_Interface_ListW(
                class,
                name.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                flags,
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn usb_identity_is_exact_and_limited_to_the_selected_product_family() {
        let camera = super::super::camera::known;
        let stream = super::super::stream::known;
        assert_eq!(
            product(r"usb\vid_1532&pid_0e0b&mi_00\123", camera),
            Some((0x0e0b, true))
        );
        assert_eq!(
            product(r"USB\VID_1532&PID_0D06\123", stream),
            Some((0x0d06, false))
        );
        assert_eq!(
            product(r"USB\VID_1532&PID_0D09&MI_01\123", stream),
            Some((0x0d09, true))
        );
        for invalid in [
            r"HID\VID_1532&PID_0D06\123",
            r"USB\VID_0000&PID_0D06\VID_1532&PID_0D06",
            r"USB\VID_1532&PID_0D061\123",
            r"USB\VID_1532&PID_0D06&MI_1\123",
            r"USB\VID_1532&PID_0E03\123",
        ] {
            assert_eq!(product(invalid, stream), None);
        }
    }

    #[test]
    fn multi_string_retries_a_device_arrival_and_preserves_multiple_matches() {
        let len = Cell::new(1);
        let names = strings(
            |out| {
                *out = len.get();
                CR_SUCCESS
            },
            |data| {
                if data.len() < 5 {
                    len.set(5);
                    return CR_BUFFER_SMALL;
                }
                data.copy_from_slice(&[65, 0, 66, 0, 0]);
                CR_SUCCESS
            },
        )
        .unwrap();
        assert_eq!(names, ["A", "B"]);
        assert!(
            strings(
                |out| {
                    *out = 4;
                    CR_SUCCESS
                },
                |_| CR_BUFFER_SMALL
            )
            .is_err()
        );
    }
}
