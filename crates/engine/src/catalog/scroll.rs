//! Profile wheel commands shared by the Basilisk generations. Early devices
//! expose the tactile/free-spin switch. Later revisions add two independent
//! five-step adjustments. The three-mode wheel also has an enable mask.
use super::{Control, Link, PRODUCTS, Value, onboard};
use crate::product::{Preference, Preferences, preference_key};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

const ADDRESS: u8 = 0x1f;
const MODE: (u8, u8) = (2, 0x30);
const MASK: (u8, u8) = (0x15, 0x0b);
pub const MODES: [&str; 3] = ["Tactile", "Free-Spin", "Precision Tactile"];
pub const DISABLE: [&str; 3] = [
    "Disable Tactile",
    "Disable Free-Spin",
    "Disable Precision Tactile",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cycle {
    pub active: u8,
    pub enabled: u8,
}
impl Default for Cycle {
    fn default() -> Self {
        Self {
            active: 0,
            enabled: 7,
        }
    }
}

impl Cycle {
    fn valid(self) -> bool {
        self.active < 3 && (1..=7).contains(&self.enabled) && self.enabled & (1 << self.active) != 0
    }
    pub fn label(self) -> String {
        let Some(name) = MODES.get(usize::from(self.active)) else {
            return "Unknown wheel mode".into();
        };
        let disabled = MODES
            .iter()
            .enumerate()
            .filter(|(n, _)| self.enabled & (1 << n) == 0)
            .map(|(_, s)| *s)
            .collect::<Vec<_>>();
        if disabled.is_empty() {
            name.to_string()
        } else {
            format!("{name} · {} disabled", disabled.join(", "))
        }
    }
    pub fn pick(&mut self, n: u8) {
        if n < 3 {
            self.enabled |= 1 << n;
            self.active = n;
        }
    }
    pub fn disable(&mut self, n: u8, off: bool) {
        if n >= 3 {
            return;
        }
        if !off {
            self.enabled |= 1 << n;
            return;
        }
        let remaining = self.enabled & !(1 << n);
        if remaining == 0 {
            return;
        }
        self.enabled = remaining;
        if self.active == n {
            self.active = remaining.trailing_zeros() as u8;
        }
    }
    fn restore(prefs: &Preferences) -> Option<Self> {
        let get = |label: &str| prefs.get(&preference_key("Customize", "Scroll Wheel", label));
        let Preference::Choice(name) = get("Scrolling Mode")? else {
            return None;
        };
        let active = MODES.iter().position(|s| s == name)? as u8;
        let mut enabled = 7;
        for (i, n) in DISABLE.into_iter().enumerate() {
            let Preference::Toggle(disable) = get(n)? else {
                return None;
            };
            if *disable {
                enabled &= !(1 << i);
            }
        }
        let cycle = Self { active, enabled };
        cycle.valid().then_some(cycle)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Mode,
    Reel,
    Acceleration,
}
impl Field {
    pub fn label(self) -> &'static str {
        match self {
            Self::Mode => "Scrolling Mode",
            Self::Reel => "Smart-Reel Speed",
            Self::Acceleration => "Acceleration Level",
        }
    }
    fn op(self) -> (u8, u8) {
        match self {
            Self::Mode => MODE,
            Self::Reel => (2, 0x23),
            Self::Acceleration => (2, 0x22),
        }
    }
    pub fn initial(self) -> Value {
        match self {
            Self::Mode => Value::WheelModes(Cycle::default()),
            _ => Value::WheelLevel(2),
        }
    }
    pub fn accepts(self, v: Value) -> bool {
        match (self, v) {
            (Self::Mode, Value::WheelModes(set)) => set.valid(),
            (Self::Reel | Self::Acceleration, Value::WheelLevel(n)) => n <= 4,
            _ => false,
        }
    }
    pub fn preference(self, prefs: &Preferences) -> Option<Value> {
        if self == Self::Mode {
            return Cycle::restore(prefs).map(Value::WheelModes);
        }
        let Preference::Number(n @ 0..=4) =
            prefs.get(&preference_key("Customize", "Scroll Wheel", self.label()))?
        else {
            return None;
        };
        Some(Value::WheelLevel(*n as u8))
    }
    pub(super) fn read(self, l: &mut Link, slot: u8) -> Result<Value> {
        ensure!(
            PRODUCTS
                .get(&l.pid)
                .is_some_and(|p| p.controls.contains(&Control::Scroll(self)))
                && onboard::spec(l.pid).is_some_and(|spec| (1..=spec.slots).contains(&slot)),
            "Unrecognized wheel or slot"
        );
        let raw = read(l, slot, self.op())?;
        let v = if self == Self::Mode {
            Value::WheelModes(Cycle {
                active: raw,
                enabled: read(l, slot, MASK)?,
            })
        } else {
            Value::WheelLevel(raw)
        };
        ensure!(
            self.accepts(v),
            "Inconsistent {} on device. Read the wheel again.",
            self.label()
        );
        Ok(v)
    }
    pub(super) fn write(self, l: &mut Link, slot: u8, before: Value, target: Value) -> Result<()> {
        ensure!(
            self.accepts(target) && self.read(l, slot)? == before,
            "Wheel changed since the last read"
        );
        match (before, target) {
            (Value::WheelLevel(_), Value::WheelLevel(level)) => set(l, slot, self.op(), level),
            (Value::WheelModes(old), Value::WheelModes(next)) => change_cycle(l, slot, old, next),
            _ => bail!("Incompatible wheel profile"),
        }
    }
}

pub(super) fn register(model: u16, controls: &mut Vec<Control>) {
    if model == 226 {
        controls.push(Control::Scroll(Field::Mode));
    } else {
        controls.push(Control::FreeSpin);
    }
    controls.push(Control::SmartReel);
    if matches!(model, 203 | 204 | 214 | 226 | 45066) {
        controls.push(Control::Scroll(Field::Reel));
    }
    controls.push(Control::Acceleration);
    if matches!(model, 203 | 204 | 214 | 226 | 45066) {
        controls.push(Control::Scroll(Field::Acceleration));
    }
}

fn read(l: &mut Link, slot: u8, (class, op): (u8, u8)) -> Result<u8> {
    match l.request(ADDRESS, class, op | 0x80, 2, &[slot])?.as_slice() {
        &[id, value] if id == slot => Ok(value),
        _ => bail!("Unexpected wheel profile reply"),
    }
}
fn set(l: &mut Link, slot: u8, (class, op): (u8, u8), value: u8) -> Result<()> {
    l.request(ADDRESS, class, op, 2, &[slot, value])?;
    l.confirm(|l| Ok(read(l, slot, (class, op))? == value), "Scroll wheel")
}
fn change_cycle(l: &mut Link, slot: u8, initial: Cycle, next: Cycle) -> Result<()> {
    // Enable the destination before selecting it. Never temporarily leave
    // zero modes enabled or disable the current mode in the middle of a move.
    let start = onboard::active(l)?;
    let guard = |l: &mut Link| -> Result<()> {
        ensure!(onboard::active(l)? == start, "Active wheel profile changed");
        Ok(())
    };
    let mut last = initial;
    for (op, requested) in [
        (MASK, initial.enabled | next.enabled),
        (MODE, next.active),
        (MASK, next.enabled),
    ] {
        let mut expected = last;
        if op == MASK {
            expected.enabled = requested;
        } else {
            expected.active = requested;
        }
        if last == expected {
            continue;
        }
        guard(l)?;
        ensure!(
            Field::Mode.read(l, slot)? == Value::WheelModes(last),
            "Wheel changed. Read the current settings before retrying."
        );
        set(l, slot, op, requested)
            .context("Wheel settings may have changed. Read them again before retrying.")?;
        last = expected;
    }
    guard(l)?;
    ensure!(
        Field::Mode.read(l, slot)? == Value::WheelModes(next),
        "Wheel was not retained"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_cycle_keeps_one_mode_and_selecting_a_disabled_mode_enables_it() {
        let mut c = Cycle::default();
        c.disable(0, true);
        assert_eq!(
            c,
            Cycle {
                active: 1,
                enabled: 6
            }
        );
        c.disable(1, true);
        c.disable(2, true);
        assert_eq!(
            c,
            Cycle {
                active: 2,
                enabled: 4
            }
        );
        c.pick(0);
        assert_eq!(
            c,
            Cycle {
                active: 0,
                enabled: 5
            }
        );
        for active in 0..=4 {
            for enabled in 0..=9 {
                assert_eq!(
                    Cycle { active, enabled }.valid(),
                    active < 3 && enabled < 8 && enabled & (1 << active) != 0
                );
            }
        }
    }
}
