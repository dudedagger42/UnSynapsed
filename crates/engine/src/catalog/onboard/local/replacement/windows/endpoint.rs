//! Match the controller, input interface and physical USB device by container.
//! No class-wide input subscription and no paths from saved profiles.
use super::super::protocol::{KEYPAD_WHEEL, PORTS, Source};
use crate::catalog::devnode::Node;
use crate::catalog::usb_windows::{nodes, paths_for, product};
use anyhow::{Context, Result, ensure};
use windows_sys::{
    Win32::Devices::Properties::{
        DEVPKEY_Device_Service, DEVPKEY_Device_UpperFilters, DEVPROP_TYPE_STRING,
        DEVPROP_TYPE_STRING_LIST,
    },
    core::GUID,
};

const CONTROL: GUID = GUID::from_u128(0xe3be005d_d130_4910_88ff_09ae02f680e9);
const ACCESSORY: GUID = GUID::from_u128(0x601d9c3d_bc56_47bb_afcc_bc3809858d98);
const MISSING: &str = "No compatible filter found. Replacing this control needs the optional UnSynapsed Controls driver. The original action is unchanged.";

fn exact(id: &str, bus: &str, pid: u16, ports: &[&str]) -> bool {
    let mut parts = id.split('\\');
    let (Some(b), Some(hw), Some(instance), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    !instance.is_empty()
        && b.eq_ignore_ascii_case(bus)
        && ports
            .iter()
            .any(|port| hw.eq_ignore_ascii_case(&format!("VID_1532&PID_{pid:04X}&MI_{port}")))
}

fn single(bus: &str, missing: &'static str, matches: impl Fn(&str) -> bool) -> Result<String> {
    let mut candidates = nodes(bus)?.into_iter().filter(|s| matches(s));
    let id = candidates.next().context(missing)?;
    ensure!(
        candidates.next().is_none(),
        "Connect only one device of this model."
    );
    Ok(id)
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum Route {
    Accessory(Vec<(Source, String)>),
    Existing(String),
}

fn child(input: &Node) -> Result<Option<String>> {
    let mut channels = vec![];
    for id in input.children()? {
        if id
            .to_ascii_uppercase()
            .starts_with("UNSYNAPSED\\CONTROLS\\")
        {
            channels.extend(paths_for(&ACCESSORY, &id)?);
        }
    }
    ensure!(channels.len() <= 1, "Ambiguous accessory interface");
    Ok(channels.pop())
}

/// Resolve the whole group before opening it. Prefer the independent
/// driver. An incomplete installation must never mix two backends.
pub(super) fn route(pid: u16, mask: u32) -> Result<Route> {
    let usb = single(
        "USB",
        "Connect the device or its USB receiver and try again.",
        |id| product(id, |_| true) == Some((pid, false)) && crate::catalog::units::node(pid, id),
    )?;
    let parent = Node::locate(&usb)?.container()?;
    let hids = nodes("HID")?;
    let mut ports = Vec::new();
    let mut inputs = Vec::new();
    let mut primary = 0;
    for (index, port) in PORTS.iter().enumerate() {
        let source = Source::new(pid, index as u16);
        let selected = mask & source.allowed();
        if selected == 0 {
            continue;
        }
        ensure!(source.accepts(selected), "Invalid accessory selection");
        let mut matched = hids
            .iter()
            .filter(|id| exact(id, "HID", pid, &[port]) && crate::catalog::units::node(pid, id));
        let Some(hid) = matched.next() else {
            ensure!(
                index == 1,
                "Missing the device's dedicated USB input interface"
            );
            continue;
        };
        ensure!(matched.next().is_none(), "Ambiguous input interface");
        let input = Node::locate(hid)?;
        let service = if selected & KEYPAD_WHEEL == 0 {
            "kbdhid"
        } else {
            "mouhid"
        };
        ensure!(
            parent == input.container()?
                && input.contains(&DEVPKEY_Device_Service, DEVPROP_TYPE_STRING, service)?,
            "Unexpected input interface. Reconnect this device and retry."
        );
        if index != 1 {
            primary |= selected;
        }
        if let Some(path) = child(&input)? {
            ports.push((source, path));
        }
        inputs.push(input);
    }
    ensure!(mask != 0 && primary == mask, "Unsupported input selection");
    if !ports.is_empty() {
        ensure!(
            ports.len() == inputs.len(),
            "UnSynapsed Controls is missing a required interface. Reconnect the device."
        );
        return Ok(Route::Accessory(ports));
    }

    // Compatibility with an already installed vendor filter. Never load,
    // install or start any vendor software, or fall back after a failed test.
    for input in inputs {
        ensure!(
            input
                .contains(
                    &DEVPKEY_Device_UpperFilters,
                    DEVPROP_TYPE_STRING_LIST,
                    &format!("RzDev_{pid:04x}")
                )
                .unwrap_or(false),
            MISSING
        );
    }
    let control = single("RZCONTROL", MISSING, |id| {
        exact(id, "RZCONTROL", pid, &["00", "01", "02"]) && crate::catalog::units::node(pid, id)
    })?;
    let driver = Node::locate(&control)?;
    ensure!(
        parent == driver.container()?
            && driver.contains(&DEVPKEY_Device_Service, DEVPROP_TYPE_STRING, "RzCommon")?,
        MISSING
    );
    let mut paths = paths_for(&CONTROL, &control)?;
    ensure!(paths.len() == 1, MISSING);
    Ok(Route::Existing(paths.remove(0)))
}

/// Read PnP metadata on demand. Do not open a handle or request a mode
/// change. The replacement test always performs its own fresh discovery.
pub fn windows_support(pid: u16) -> String {
    describe_support(pid, route)
}

fn describe_support(pid: u16, lookup: impl Fn(u16, u32) -> Result<Route>) -> String {
    let keys = Source::new(pid, 0).allowed();
    let mask = keys | Source::new(pid, 2).allowed();
    if mask == 0 {
        return "This device has no local assignments that require a Windows input filter.".into();
    }
    let controls = if keys != 0 {
        "Keypad, wheel and thumbstick"
    } else if mask & KEYPAD_WHEEL != 0 {
        "Keyboard wheel"
    } else {
        "Side buttons"
    };
    let status = match lookup(pid, mask) {
        Ok(Route::Accessory(_)) => "UnSynapsed Controls detected. These remaps can use the independent driver without Razer software.".to_owned(),
        Ok(Route::Existing(_)) => "Only the Razer filter was found. These remaps need that driver until UnSynapsed Controls is installed. The Synapse app can stay closed.".to_owned(),
        Err(e) => format!("{e:#}"),
    };
    format!(
        "{controls}\n\n{status}\n\nThis check reads device information only. Use Test replacement to verify your selected controls."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn support_check_distinguishes_independent_and_existing_filters() {
        let independent = describe_support(0x0226, |pid, mask| {
            assert_eq!(pid, 0x0226);
            assert_eq!(mask, super::super::super::protocol::ROTATION);
            Ok(Route::Accessory(vec![(
                Source::new(pid, 2),
                "private path".into(),
            )]))
        });
        assert!(independent.contains("UnSynapsed Controls detected"));
        assert!(!independent.contains("private path"));
        let existing = describe_support(0x0053, |_, mask| {
            assert_eq!(mask, 0xfff);
            Ok(Route::Existing("private path".into()))
        });
        assert!(existing.contains("Only the Razer filter"));
        assert!(!existing.contains("private path"));
        let missing = describe_support(0x0244, |pid, mask| {
            assert_eq!(mask, Source::new(pid, 0).allowed() | KEYPAD_WHEEL);
            anyhow::bail!(MISSING)
        });
        assert!(missing.contains("No compatible filter"));
        let unrelated = describe_support(0x02eb, |_, _| panic!("unexpected PnP scan"));
        assert!(unrelated.contains("no local assignments"));
    }

    #[test]
    fn exact_keyboard_interface_excludes_mice_and_related_receivers() {
        let target = r"HID\VID_1532&PID_02c4&MI_02\usb";
        let ok = |s: &str| exact(s, "HID", 0x2c4, &["02"]);
        assert!(ok(target));
        assert!(ok(&target.to_ascii_lowercase()));
        for different in ["01&Col02", "02&Col01", "02A", "00", "01"] {
            assert!(!ok(&target.replace("MI_02", &format!("MI_{different}"))));
        }
        assert!(!ok(&target.replace("1532", "1234")));
        assert!(!ok(&target.replace("02c4", "02c2")));
        assert!(!ok(&target.replace("HID", "USB")));
        assert!(!ok(&format!(r"{target}\extra")));
    }
}
