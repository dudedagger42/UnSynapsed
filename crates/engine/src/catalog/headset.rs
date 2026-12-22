//! Hardware audio assignments. The same layout key is used for an EQ
//! button, a roller and three separate multi-function button triggers.
//! Only the connected product's transport decides which setting exists.
use super::{Control, PRODUCTS, Product, Value};
use crate::link::Link;
use anyhow::{Context, Result, ensure};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Setting {
    Button,
    Roller,
    Single,
    Double,
    Hold,
    Dial,
    Cycle,
}

pub const DIAL: &[(u16, &str)] = &[
    (0, "Volume"),
    (16, "Switch audio EQ"),
    (17, "Haptic intensity"),
    (18, "Switch input source"),
    (19, "Mic monitoring"),
    (20, "Game / chat balance"),
    (21, "Lighting brightness"),
    (22, "OLED brightness"),
    (23, "Haptics profile"),
];

impl Setting {
    pub const ALL: [Self; 7] = [
        Self::Button,
        Self::Roller,
        Self::Single,
        Self::Double,
        Self::Hold,
        Self::Dial,
        Self::Cycle,
    ];
    pub fn tab(self) -> &'static str {
        match self {
            Self::Dial | Self::Cycle => "OLED",
            _ => "Sound",
        }
    }
    pub fn group(self) -> &'static str {
        match self {
            Self::Button => "Audio button",
            Self::Roller => "Roller",
            Self::Single | Self::Double | Self::Hold => "Multi-function button",
            Self::Dial | Self::Cycle => "Control knob",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Button => "Button function",
            Self::Roller => "Roller function",
            Self::Single => "Single press",
            Self::Double => "Double press",
            Self::Hold => "Long press",
            Self::Dial => "Active dial mode",
            Self::Cycle => "Dial modes",
        }
    }
    pub fn options(self) -> &'static [(u16, &'static str)] {
        match self {
            Self::Button => &[(0, "Switch audio EQ"), (1, "Toggle mic monitoring")],
            Self::Roller => &[
                (0, "Game / chat balance"),
                (1, "Sidetone level"),
                (2, "Footstep scaling"),
                (3, "Bluetooth volume"),
                (47, "Disabled"),
            ],
            Self::Single | Self::Double | Self::Hold => &[
                (3, "Cycle ANC modes"),
                (4, "Bluetooth volume"),
                (5, "Bluetooth voice assistant"),
                (255, "Disabled"),
            ],
            Self::Dial | Self::Cycle => DIAL,
        }
    }
    pub fn initial(self) -> Value {
        Value::Headset(
            self,
            match self {
                Self::Single => 3,
                Self::Double => 4,
                Self::Hold => 5,
                Self::Cycle => 0x1ff,
                _ => 0,
            },
        )
    }
    pub fn describe(self, raw: u16) -> String {
        if self == Self::Cycle && self.accepts(raw) {
            return format!("{} dial modes", raw.count_ones());
        }
        self.options()
            .iter()
            .find(|&&(v, _)| v == raw)
            .map_or("Unknown function", |&(_, label)| label)
            .into()
    }
    pub fn accepts(self, v: u16) -> bool {
        if self == Self::Cycle {
            (1..=0x1ff).contains(&v)
        } else {
            self.options().iter().any(|&(n, _)| n == v)
        }
    }
    pub(super) fn trigger(self) -> Option<u8> {
        match self {
            Self::Single => Some(0),
            Self::Double => Some(1),
            Self::Hold => Some(2),
            _ => None,
        }
    }

    fn checked(self, l: &Link) -> Result<()> {
        ensure!(
            PRODUCTS
                .get(&l.pid)
                .is_some_and(|p| p.controls.contains(&Control::Headset(self))),
            "Unsupported headset assignment on this connection"
        );
        Ok(())
    }
    pub(super) fn read(self, l: &mut Link) -> Result<Value> {
        self.current(l).map(|v| Value::Headset(self, v))
    }
    // Internal selector, translated by the USB adapter. No raw opcode,
    // target or payload is ever recovered from a local profile.
    fn current(self, l: &mut Link) -> Result<u16> {
        self.checked(l)?;
        let bytes = l.request(31, 24, 0x9c, 3, &[self as u8])?;
        let &[tag, hi, lo] = bytes.as_slice() else {
            anyhow::bail!("Incomplete headset assignment")
        };
        let raw = u16::from_be_bytes([hi, lo]);
        ensure!(
            tag == self as u8 && self.accepts(raw),
            "Unexpected headset assignment"
        );
        Ok(raw)
    }
    fn compatible(mode: u16, mask: u16) -> Result<()> {
        let i = DIAL
            .iter()
            .position(|&(v, _)| v == mode)
            .context("Unknown dial mode")?;
        ensure!(
            mask & (1 << i) != 0,
            "Keep the active mode enabled. Enable a mode before selecting it."
        );
        Ok(())
    }
    pub(super) fn write(self, l: &mut Link, raw: u16) -> Result<()> {
        self.checked(l)?;
        ensure!(self.accepts(raw), "Invalid headset assignment");
        match self {
            Self::Cycle => Self::compatible(Self::Dial.current(l)?, raw)?,
            Self::Dial => Self::compatible(raw, Self::Cycle.current(l)?)?,
            _ => (),
        }
        let [hi, lo] = raw.to_be_bytes();
        l.request(31, 24, 0x1c, 3, &[self as u8, hi, lo])?;
        Ok(())
    }
}

pub fn input(p: &Product, id: &str) -> Option<Setting> {
    match (p.model, id) {
        (0x567, "KEY_VOLUME") => Some(Setting::Dial),
        (0x567 | 0x56b | 0x587, "KEY_SWITCH_AUDIO_EQ") => Some(Setting::Button),
        (0x576 | 0x579 | 0xa4e | 0xa51 | 0x101c | 0x101e, "KEY_SWITCH_AUDIO_EQ") => {
            Some(Setting::Roller)
        }
        (0x593, "KEY_SWITCH_AUDIO_EQ") => Some(Setting::Single),
        _ => None,
    }
}
