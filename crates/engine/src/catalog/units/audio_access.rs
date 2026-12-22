//! Linux access hints for the optional USB audio control rule.
use crate::catalog::{PRODUCTS, Product, emote};
use hidapi::{BusType, DeviceInfo, HidError};

fn interface(p: &Product) -> Option<i32> {
    match p.family {
        // The Emote's display uses HID even when its volume is OS-managed.
        "Microphone" if p.pid == emote::PID => Some(5),
        "Audio" | "Audio earphones" | "Earbuds" | "Speaker" | "Mixer" | "Microphone" => p.interface,
        _ => None,
    }
}

fn denied(e: &HidError) -> bool {
    match e {
        HidError::IoError { error } => error.kind() == std::io::ErrorKind::PermissionDenied,
        // hidapi's Linux backend interpolates the OS error into the message
        // on open. Match its localized representation, not English prose.
        HidError::HidApiError { message } => {
            message.ends_with(&std::io::Error::from_raw_os_error(libc::EACCES).to_string())
        }
        _ => false,
    }
}

pub(super) fn explain(d: &DeviceInfo, e: HidError) -> anyhow::Error {
    let pid = d.product_id();
    let index = d.interface_number();
    if d.vendor_id() == 0x1532
        && matches!(d.bus_type(), BusType::Usb)
        && denied(&e)
        && PRODUCTS.get(&pid).and_then(interface) == Some(index)
    {
        return anyhow::Error::new(e).context(format!(
            "Linux denied access to USB 1532:{pid:04X} interface {index}. Check devices/70-unsynapsed-audio.rules and reconnect the USB device"
        ));
    }
    e.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn distinguish_access_denied_from_a_device_that_was_unplugged() {
        let open_error = |code| HidError::HidApiError {
            message: format!(
                "failed to open device with path /dev/hidraw3: {}",
                std::io::Error::from_raw_os_error(code)
            ),
        };
        assert!(denied(&open_error(libc::EACCES)));
        assert!(!denied(&open_error(libc::ENOENT)));
        assert!(denied(
            &std::io::Error::from(std::io::ErrorKind::PermissionDenied).into()
        ));
    }

    #[test]
    fn audio_rule_matches_only_registered_usb_command_interfaces() {
        let rules = include_str!("../../../../../devices/70-unsynapsed-audio.rules");
        let mut granted = BTreeMap::new();
        assert!(rules.contains(r#"SUBSYSTEM!="hidraw", GOTO="unsynapsed_audio_end""#));
        for rule in rules.lines().filter(|s| s.contains("uaccess")) {
            let (ids, idx) = rule
                .strip_prefix(r#"ATTRS{idVendor}=="1532", ATTRS{idProduct}==""#)
                .unwrap()
                .strip_suffix(r#"", TAG+="uaccess""#)
                .unwrap()
                .split_once(r#"", ENV{.UNSYNAPSED_AUDIO_IFACE}==""#)
                .unwrap();
            for id in ids.split('|') {
                let pid = u16::from_str_radix(id, 16).unwrap();
                assert_eq!(id, format!("{pid:04x}"));
                assert!(granted.insert(pid, idx).is_none());
            }
        }
        for p in PRODUCTS.values() {
            if let Some(i) = interface(p) {
                assert_eq!(
                    granted.remove(&p.pid).unwrap(),
                    format!("{i:02x}"),
                    "{:04X}",
                    p.pid
                );
            }
        }
        assert!(granted.is_empty());
    }
}
