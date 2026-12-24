//! Paired-device GATT support. The explicit scan opens only the
//! services selected by the accessory and input device manifests. A
//! generic service UUID or a friendly name never authorizes a write.
use super::units::{self, Unit};
use super::{Change, Control, Product, Readings, Value};
use anyhow::{Context, Result, bail, ensure};
use std::rc::Rc;
#[cfg(unix)]
mod paired;
#[cfg_attr(windows, path = "ble/winrt.rs")]
#[cfg_attr(target_os = "macos", path = "ble/core_bluetooth.rs")]
#[cfg_attr(target_os = "linux", path = "ble/bluez.rs")]
mod transport;
#[cfg(unix)]
pub(crate) use paired::known_units;
#[cfg(unix)]
pub use paired::scan_for;
#[cfg(unix)]
use paired::shared;
use transport::Connection;
#[cfg(windows)]
pub(crate) use transport::known_units;
#[cfg(windows)]
pub use transport::scan_for;
#[cfg(windows)]
use transport::shared;
pub fn connected() -> Vec<u16> {
    known_units()
        .into_iter()
        .filter(|&u| units::accepts(u.pid, || Some(u)))
        .map(|u| u.pid)
        .collect()
}
fn unique<'a>(pid: u16, candidates: impl Iterator<Item = &'a Unit>) -> Result<Unit> {
    let mut selected = candidates
        .copied()
        .filter(|&u| u.pid == pid && units::accepts(pid, || Some(u)));
    let first = selected
        .next()
        .context("Scan paired Bluetooth devices first")?;
    ensure!(
        selected.next().is_none(),
        "Choose a specific Bluetooth device from the dashboard"
    );
    Ok(first)
}

mod accessory;
pub mod pod;

trait Channel {
    fn send(&self, data: &[u8]) -> Result<()>;
    fn receive(&self) -> Result<Vec<u8>>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Kitty,
    Pod,
    Rz30,
}
impl Family {
    fn ids(self) -> [u128; 3] {
        let audio = 0x416d0000_2d52_617a_6572_424c4501f40a;
        match self {
            Self::Rz30 => [
                0x52401523_f97c_7f90_0e7f_6c6f4e36db1c,
                0x52401524_f97c_7f90_0e7f_6c6f4e36db1c,
                0x52401525_f97c_7f90_0e7f_6c6f4e36db1c,
            ],
            _ => [
                if self == Self::Kitty {
                    0x416d656c_2d52_617a_6572_424c4501f40a
                } else {
                    0x0000fd65_0000_1000_8000_00805f9b34fb
                },
                audio,
                audio + (1u128 << 96),
            ],
        }
    }
    fn command(self, request: bool, command: bool) -> Result<bool> {
        ensure!(
            request || command,
            "Bluetooth command characteristic is read-only"
        );
        Ok(command && (self == Self::Kitty || !request))
    }
    fn of(pid: u16) -> Option<Self> {
        match pid {
            0x309 | 0x530 | 0x534 | 0x562 | 0x57e | 0x57f => Some(Self::Kitty),
            0x566 => Some(Self::Pod),
            0xf36 => Some(Self::Rz30),
            _ if supports_profiles(pid) => Some(Self::Rz30),
            _ => None,
        }
    }
}
pub(super) fn known(pid: u16) -> bool {
    Family::of(pid).is_some()
}

// BLE product IDs use a separate service and command set. A USB model
// with onboard memory does not imply support over Bluetooth.
fn profile_capacity(pid: u16) -> Option<u8> {
    let p = super::PRODUCTS.get(&pid)?;
    let spec = super::onboard::MODELS.get(&p.model)?;
    let supported = match p.family {
        "Mouse" => spec.feature("bleObm"),
        // Some keyboards can activate an existing slot over Bluetooth
        // even though the full memory editor requires USB.
        "Keyboard" => spec.feature("bleSwitchOnly"),
        _ => false,
    };
    (p.variant == "BLE" && supported && (1..=8).contains(&spec.slots)).then_some(spec.slots)
}

pub(crate) fn supports_profiles(pid: u16) -> bool {
    profile_capacity(pid).is_some()
}

fn parse_pnp(b: &[u8], family: Family) -> Result<u16> {
    let &[source, vl, vh, lo, hi, _, _] = b else {
        bail!("Invalid PnP ID")
    };
    let pid = u16::from_le_bytes([lo, hi]);
    ensure!(
        matches!(
            (source, u16::from_le_bytes([vl, vh]), pid),
            (2, 0x1532, _) | (1, 0x068e, _)
                // Naga V3 Pro reports Razer's Bluetooth company ID with USB source.
                | (2, 0x068e, 0x00e9)
        ),
        "Expected a Razer PnP ID"
    );
    ensure!(
        Family::of(pid) == Some(family),
        "Incorrect Bluetooth product"
    );
    Ok(pid)
}

// rzAWBLENotifyParser reserves type 2 for unsolicited events (e.g. battery
// changes). They share the reply characteristic and can arrive while idle.
fn is_headset_event(family: Family, data: &[u8]) -> bool {
    family == Family::Kitty
        && matches!(data, [_, 2, len, payload @ ..] if *len != 0 && usize::from(*len) == payload.len())
}

fn kitty(io: &dyn Channel, cmd: u8, arg: Option<u8>, len: usize) -> Result<Vec<u8>> {
    let data = [cmd, 0, u8::from(arg.is_some()), arg.unwrap_or_default()];
    io.send(&data[..3 + usize::from(arg.is_some())])?;
    let reply = io.receive()?;
    ensure!(
        reply.len() == 3 + len && reply.starts_with(&[cmd, 1, len as u8]),
        "Unexpected Bluetooth headset response"
    );
    Ok(reply[3..].to_vec())
}
fn kitty_id(io: &dyn Channel) -> Result<u16> {
    // AudioAWKittyBLE names the two product-ID bytes type and model.
    let pid = u16::from_be_bytes(kitty(io, 3, None, 2)?.try_into().unwrap());
    ensure!(
        Family::of(pid) == Some(Family::Kitty),
        "Unknown Bluetooth headset"
    );
    Ok(pid)
}
// AudioAWKittyBLE overrides AudioAWBase's minute-based timer commands.
// The wire value is an index, including zero for disabled.
const KITTY_TIMER: [u8; 6] = [0, 5, 15, 30, 45, 60];
fn set_kitty_timer(io: &dyn Channel, minutes: u8) -> Result<()> {
    let index = KITTY_TIMER
        .iter()
        .position(|&m| m == minutes)
        .context("Unsupported sleep timer")?;
    ensure!(
        kitty(io, 167, Some(index as u8), 1)? == [0],
        "Sleep timer rejected"
    );
    Ok(())
}
fn read(io: &dyn Channel, pid: u16, c: Control) -> Result<Value> {
    if Family::of(pid) != Some(Family::Kitty) {
        return accessory::read(io, pid);
    }
    Ok(match c {
        Control::BluetoothSleep => {
            let index = kitty(io, 39, None, 1)?[0];
            let &minutes = KITTY_TIMER
                .get(usize::from(index))
                .context("Invalid sleep timer")?;
            Value::PowerMinutes(minutes)
        }
        Control::BluetoothLight => {
            let raw = kitty(io, 65, None, 1)?[0];
            // Kitty V2 editions 134 and 137 scale the UI to 60% of
            // the firmware range. Keep the exact byte for conflict checks.
            if pid == 0x562 && matches!(kitty(io, 4, None, 1)?[0], 134 | 137) {
                ensure!(raw <= 153, "Headset brightness outside the edition range");
                Value::LimitedBrightness(raw)
            } else {
                Value::Brightness(raw)
            }
        }
        _ => bail!("Unsupported Bluetooth control"),
    })
}

pub(super) struct Session {
    pub(super) pid: u16,
    connection: Rc<Connection>,
    initial: Vec<(Control, Value)>,
}
pub fn profiles(pid: u16) -> Result<(u8, u8, Vec<u8>)> {
    let capacity = profile_capacity(pid).context("No Bluetooth profile support")?;
    accessory::profiles(shared(pid)?.as_ref(), capacity)
}

/// Keep the verified subscription alive across inspection, activation and
/// readback. Each operation still resolves the current device via shared().
pub fn profile_connection(pid: u16) -> Result<impl Drop> {
    ensure!(supports_profiles(pid), "No Bluetooth profile support");
    shared(pid)
}

pub(crate) fn activate_profile(
    pid: u16,
    slot: u8,
    validate: impl FnOnce(u8, u8, Vec<u8>) -> Result<()>,
) -> Result<()> {
    let capacity = profile_capacity(pid).context("No Bluetooth profile support")?;
    ensure!(
        capacity > 1 && (1..=capacity).contains(&slot),
        "Invalid Bluetooth profile slot"
    );
    accessory::activate_profile(shared(pid)?.as_ref(), capacity, slot, validate)
}

pub(super) fn open(p: &Product) -> Result<(Session, Readings)> {
    let connection = shared(p.pid)?;
    let mut initial = vec![];
    let readings = p
        .controls
        .iter()
        .map(|&c| {
            let result = read(connection.as_ref(), p.pid, c);
            if let Ok(v) = result {
                initial.push((c, v));
            }
            (c, result.map_err(|e| format!("{e:#}")))
        })
        .collect();
    Ok((
        Session {
            pid: p.pid,
            connection,
            initial,
        },
        readings,
    ))
}
impl Session {
    pub(super) fn apply(self, c: Change) -> Result<()> {
        ensure!(
            self.pid == c.pid
                && c.next != c.previous
                && self.initial.contains(&(c.control, c.previous)),
            "Read Bluetooth controls again"
        );
        let io = self.connection.as_ref();
        let family = Family::of(c.pid).context("Unknown Bluetooth model")?;
        let pid = if family == Family::Kitty {
            kitty_id(io)?
        } else {
            io.product(family)?
        };
        ensure!(
            pid == c.pid && read(io, pid, c.control)? == c.previous,
            "Bluetooth device or value changed"
        );
        match (family, c.control, c.next) {
            (Family::Kitty, Control::BluetoothSleep, Value::PowerMinutes(n)) => {
                set_kitty_timer(io, n)?
            }
            (
                Family::Kitty,
                Control::BluetoothLight,
                Value::Brightness(v) | Value::LimitedBrightness(v),
            ) => {
                ensure!(
                    matches!(
                        (c.previous, c.next),
                        (Value::Brightness(_), Value::Brightness(_))
                            | (
                                Value::LimitedBrightness(_),
                                Value::LimitedBrightness(0..=153)
                            )
                    ),
                    "Wrong headset brightness scale"
                );
                ensure!(kitty(io, 193, Some(v), 1)? == [0], "Brightness rejected");
            }
            (Family::Rz30, Control::BluetoothLight, Value::Brightness(_)) => {
                accessory::write(io, pid, c.next)?
            }
            _ => bail!("Invalid Bluetooth setting"),
        }
        ensure!(
            read(io, pid, c.control)? == c.next,
            "Bluetooth change was not confirmed"
        );
        Ok(())
    }
}
#[cfg(test)]
pub(super) mod tests;
