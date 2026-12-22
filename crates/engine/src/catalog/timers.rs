//! Battery-mode timers. A per-connection opt-in is required. The product's
//! Power page supplies the exact timeout choices and presence of a switch.
use super::{Control, Link, Value};
use anyhow::{Context, Result, bail, ensure};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Minutes(u8, u8),
    Presets,
}

pub const PRESETS: [u8; 5] = [1, 3, 5, 10, 15];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Dim,
    // The chair exposes one device-wide switch under Lighting. It shares
    // the protocol with the timed control but has no profile timer of its own.
    GlobalDim,
    DimTime(Range),
    Automatic,
    SleepTime(Range),
}

pub fn add(controls: &mut Vec<Control>, model: u16, tx: u8) -> Result<()> {
    let panels = crate::panels::for_tab(model, "Power");
    for dim in [true, false] {
        let group = panels
            .iter()
            .find(|g| {
                if dim {
                    g.title == "Dim Lighting"
                } else {
                    matches!(g.title.as_str(), "Power Saving" | "Wireless Power Saving")
                }
            })
            .context("Missing battery timer panel")?;
        let f = group
            .fields
            .iter()
            .find(|f| f.label == "Timeout" && f.unit == "min")
            .context("Missing timeout")?;
        let range = match (f.kind.as_str(), f.min, f.max, f.step) {
            ("range", 1, 15, 1) => Range::Minutes(1, 15),
            ("range", 15, 60, 1) if !dim => Range::Minutes(15, 60),
            ("choice", _, _, _) if f.options == PRESETS.map(|n| n.to_string()) => Range::Presets,
            _ => bail!("Unknown timer grid for {model:04X}"),
        };
        if group
            .fields
            .iter()
            .any(|f| f.label == "Enabled" && f.kind == "toggle")
        {
            controls.push(Control::Timer(
                if dim { Field::Dim } else { Field::Automatic },
                tx,
            ));
        }
        controls.push(Control::Timer(
            if dim {
                Field::DimTime(range)
            } else {
                Field::SleepTime(range)
            },
            tx,
        ));
    }
    Ok(())
}

impl Field {
    pub fn dim(self) -> bool {
        matches!(self, Self::GlobalDim | Self::Dim | Self::DimTime(_))
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Dim | Self::GlobalDim => "Dim lighting when idle",
            Self::DimTime(_) => "Dim after",
            Self::Automatic => "Enter sleep mode when idle",
            Self::SleepTime(_) => "Sleep after",
        }
    }
    pub fn base(self) -> Value {
        match self {
            Self::DimTime(Range::Minutes(..)) => Value::Sleep(120),
            Self::DimTime(Range::Presets) => Value::Sleep(300),
            Self::SleepTime(_) => Value::Sleep(900),
            _ => Value::Toggle(true),
        }
    }
    pub fn accepts(self, v: Value) -> bool {
        match (self, v) {
            (Self::GlobalDim | Self::Dim | Self::Automatic, Value::Toggle(_)) => true,
            (Self::DimTime(grid) | Self::SleepTime(grid), Value::Sleep(seconds))
                if seconds.is_multiple_of(60) =>
            {
                let n = seconds / 60;
                match grid {
                    Range::Presets => PRESETS.iter().any(|&m| u16::from(m) == n),
                    Range::Minutes(lo, hi) => (u16::from(lo)..=u16::from(hi)).contains(&n),
                }
            }
            _ => false,
        }
    }

    fn code(self) -> (u8, u8, &'static [u8]) {
        match self {
            Self::GlobalDim | Self::Dim | Self::DimTime(_) => (0x0b, 5, &[0]),
            Self::Automatic => (0x08, 2, &[0]),
            Self::SleepTime(_) => (0x03, 2, &[]),
        }
    }

    fn report(self, link: &mut Link, tx: u8) -> Result<(Vec<u8>, Value)> {
        let (id, len, selector) = self.code();
        let data = link.request(tx, 7, id | 0x80, len, selector)?;
        let value = match (self, data.as_slice()) {
            (Self::GlobalDim | Self::Dim | Self::DimTime(_), [0, on @ 0..=1, h, l, 0..=100]) => {
                let seconds = u16::from_be_bytes([*h, *l]);
                ensure!(
                    (60..=900).contains(&seconds) && seconds.is_multiple_of(60),
                    "Invalid dimming timer"
                );
                if matches!(self, Self::GlobalDim | Self::Dim) {
                    Value::Toggle(*on != 0)
                } else {
                    Value::Sleep(seconds)
                }
            }
            (Self::Automatic, [0, on @ 0..=1]) => Value::Toggle(*on != 0),
            (Self::SleepTime(_), [h, l]) => {
                let seconds = u16::from_be_bytes([*h, *l]);
                ensure!(
                    (60..=3600).contains(&seconds) && seconds.is_multiple_of(60),
                    "Invalid sleep timer"
                );
                Value::Sleep(seconds)
            }
            _ => bail!("Unexpected battery timer selector or state"),
        };
        Ok((data, value))
    }

    pub(super) fn read(self, link: &mut Link, tx: u8) -> Result<Value> {
        self.report(link, tx).map(|(_, v)| v)
    }

    pub(super) fn change(self, link: &mut Link, tx: u8, old: Value, new: Value) -> Result<()> {
        ensure!(self.accepts(new), "Invalid battery timer choice");
        let (mut data, current) = self.report(link, tx)?;
        ensure!(current == old, "Battery timer changed. Read controls again");
        // The dimming switch, duration and percentage share a report. Preserve
        // both other fields even when loading a profile from a different host.
        match (self, new) {
            (Self::Automatic | Self::GlobalDim | Self::Dim, Value::Toggle(on)) => {
                data[1] = u8::from(on)
            }
            (Self::DimTime(_), Value::Sleep(seconds)) => {
                data[2..4].copy_from_slice(&seconds.to_be_bytes())
            }
            (Self::SleepTime(_), Value::Sleep(seconds)) => {
                data.copy_from_slice(&seconds.to_be_bytes())
            }
            _ => bail!("Invalid battery timer"),
        }
        let (id, len, _) = self.code();
        link.request(tx, 7, id, len, &data)?;
        ensure!(
            self.report(link, tx)?.0 == data,
            "Device did not confirm the battery timer"
        );
        Ok(())
    }
}
