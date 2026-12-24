//! The legacy Barracuda combines mode and level in one byte. Other devices
//! report them independently, even when the level isn't exposed in their UI.
use super::{Link, Value};
use anyhow::{Result, bail, ensure};

pub const GROUP: &str = "Active Noise Cancellation";
pub const ANC: u8 = 1;
pub const AMBIENT: u8 = 80;

pub fn modern(pid: u16) -> bool {
    matches!(
        pid,
        0x576 | 0x577 | 0x592 | 0x593 | 0x5b9 | 0xa4e | 0xa55 | 0xa61 | 0x101b | 0x101c
    )
}
pub fn adjustable(pid: u16) -> bool {
    matches!(pid, 0x539 | 0x583)
}

pub fn draft(pid: u16) -> Value {
    let (state, level) = match pid {
        0x539 | 0x583 | 0xa61 => (ANC, 10),
        0x592 | 0x593 => (ANC, 4),
        0x5b9 => (ANC, 1),
        _ => (0, 1),
    };
    Value::Cancellation { state, level }
}
pub fn from_legacy(raw: u8) -> Result<Value> {
    let (state, level) = match raw {
        0 => (0, 0),
        1..=10 => (ANC, raw),
        255 => (AMBIENT, 0),
        _ => bail!("Unknown cancellation level"),
    };
    Ok(Value::Cancellation { state, level })
}

pub fn legacy(value: Value) -> Result<u8> {
    match value {
        Value::Cancellation { state: 0, level: 0 } => Ok(0),
        Value::Cancellation {
            state: ANC,
            level: level @ 1..=10,
        } => Ok(level),
        Value::Cancellation {
            state: AMBIENT,
            level: 0,
        } => Ok(255),
        _ => bail!("Invalid cancellation mode or level"),
    }
}
pub fn valid(state: u8, level: u8) -> bool {
    matches!(state, 0 | ANC | AMBIENT) && matches!(level, 0..=10 | AMBIENT)
}

pub(super) fn writable(pid: u16, state: u8, level: u8) -> bool {
    modern(pid) && valid(state, level) && (pid != 0x101b || (1..=4).contains(&level))
}

pub fn accepts(pid: u16, v: Value) -> bool {
    if adjustable(pid) {
        legacy(v).is_ok()
    } else {
        matches!(v, Value::Cancellation { state, level } if writable(pid, state, level))
    }
}
pub(super) fn read(l: &mut Link) -> Result<Value> {
    ensure!(
        modern(l.pid),
        "No active noise cancellation on this interface"
    );
    match l.request(31, 24, 0x86, 1, &[1])?.as_slice() {
        &[1, state, level] if valid(state, level) => Ok(Value::Cancellation { state, level }),
        _ => bail!("Unexpected noise cancellation profile, mode or level"),
    }
}
pub(super) fn write(l: &mut Link, value: Value) -> Result<()> {
    ensure!(
        modern(l.pid) && accepts(l.pid, value),
        "Invalid noise cancellation control"
    );
    if let Value::Cancellation { state, level } = value {
        l.request(31, 24, 6, 3, &[1, state, level])?;
    }
    Ok(())
}
