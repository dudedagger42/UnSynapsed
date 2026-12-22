//! Live camera fields carry the driver's bounds and units. Reopening a
//! profile on a different backend never reinterprets exposure ticks as stops.
use super::Property;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Unit {
    Native,
    Degrees,
    ArcSeconds,
    Stops,
    Ticks,
    IndexedEv,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dial {
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub value: i32,
    pub auto: Option<bool>,
    pub unit: Unit,
}
impl Dial {
    pub(super) fn level(v: u8) -> Self {
        Self {
            min: 0,
            max: 255,
            step: 1,
            value: i32::from(v),
            auto: None,
            unit: Unit::Native,
        }
    }
    pub(super) fn same_range(self, other: Self) -> bool {
        self.min == other.min
            && self.max == other.max
            && self.step == other.step
            && self.unit == other.unit
            && self.auto.is_some() == other.auto.is_some()
    }
    pub fn same(self, other: Self) -> bool {
        self.same_range(other)
            && self.auto == other.auto
            && (self.auto == Some(true) || self.value == other.value)
    }
    pub(super) fn accepts(self, n: i32) -> bool {
        self.min >= -2_000_000
            && self.max <= 2_000_000
            && self.min < self.max
            && self.step > 0
            && self.step <= self.max - self.min
            && (self.min..=self.max).contains(&n)
            && (n - self.min) % self.step == 0
    }
    pub fn valid(self, p: Property) -> bool {
        if !self.accepts(self.value) {
            return false;
        }
        if self.auto.is_some() && !p.automatic() {
            return false;
        }
        use Property::*;
        match p {
            Brightness | Contrast | Saturation => self.same_range(Self::level(0)),
            Balance => self.min >= 1000 && self.max <= 20000 && self.unit == Unit::Native,
            Exposure => match self.unit {
                Unit::Stops => self.min >= -32 && self.max <= 24,
                Unit::Ticks => self.min >= 1,
                _ => false,
            },
            Pan | Tilt => match self.unit {
                Unit::Degrees => self.min >= -360 && self.max <= 360,
                Unit::ArcSeconds => self.min >= -1_296_000 && self.max <= 1_296_000,
                _ => false,
            },
            Focus | Zoom | Sharpness | Gain => self.unit == Unit::Native && self.min >= 0,
            Flicker => {
                self.unit == Unit::Native
                    && (0..=1).contains(&self.min)
                    && self.max == 2
                    && self.step == 1
            }
            Isp(f) => f.accepts(self),
            LowLight => {
                self.unit == Unit::Native && self.min == 0 && self.max == 1 && self.step == 1
            }
            Picture | View => false,
        }
    }
    pub fn label(self) -> String {
        if self.auto == Some(true) {
            return "Auto".into();
        }
        match self.unit {
            Unit::Native => self.value.to_string(),
            Unit::IndexedEv => format!("{:+.1} EV", f64::from(self.value) / 10.),
            Unit::Degrees => format!("{}°", self.value),
            Unit::ArcSeconds => format!("{:.1}°", f64::from(self.value) / 3600.),
            Unit::Ticks => format!("{:.1} ms", f64::from(self.value) / 10.),
            Unit::Stops => {
                if self.value < 0 {
                    format!("1/{} s", 1_u64 << self.value.unsigned_abs().min(32))
                } else {
                    format!("{} s", 1_u64 << self.value.min(24))
                }
            }
        }
    }
}

/// Image controls in UI order: brightness, contrast and saturation, plus a
/// manual white point or the driver's automatic setting. The two optional
/// controls are present only on models with those extra image fields.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    pub levels: [u8; 3],
    pub balance: Dial,
    pub sharpness: Option<u8>,
    pub gain: Option<u8>,
}
pub const STYLES: [&str; 5] = ["Default", "Cool", "Vibrant", "Warm", "Custom"];
impl Picture {
    pub fn draft(pid: u16) -> Option<Self> {
        let (min, max, step, value) = match pid {
            0xe03 | 0xe05 => (2000, 7500, 10, 4000),
            0xe06 => (2800, 6500, 1, 5000),
            0xe08 | 0xe0a | 0xe0b => (2800, 7500, 10, 4000),
            0xe0c => (2800, 6500, 10, 4000),
            _ => return None,
        };
        let extra = matches!(pid, 0xe0a | 0xe0c);
        Self {
            levels: [128; 3],
            balance: Dial {
                min,
                max,
                step,
                value,
                auto: Some(true),
                unit: Unit::Native,
            },
            sharpness: extra.then_some(128),
            gain: extra.then_some(128),
        }
        .preset(pid, 0)
    }
    pub fn valid(self, pid: u16) -> bool {
        self.balance.valid(Property::Balance)
            && self.balance.auto.is_some()
            && ((self.sharpness.is_none() && self.gain.is_none()) || matches!(pid, 0xe0a | 0xe0c))
    }
    pub fn same_range(self, other: Self) -> bool {
        self.balance.same_range(other.balance)
            && self.sharpness.is_some() == other.sharpness.is_some()
            && self.gain.is_some() == other.gain.is_some()
    }
    pub fn same(self, other: Self) -> bool {
        self.levels == other.levels
            && self.balance.same(other.balance)
            && self.sharpness == other.sharpness
            && self.gain == other.gain
    }
    pub fn preset(mut self, pid: u16, index: usize) -> Option<Self> {
        let (levels, white) = match (pid, index) {
            (_, 0) => ([128; 3], None),
            (0xe06, 1) => ([85, 120, 180], Some(2800)),
            (0xe06, 2) => ([90, 170, 170], None),
            (0xe06, 3) => ([110, 128, 140], Some(5700)),
            (_, 1) => ([128; 3], Some(3950)),
            (_, 2) => ([121, 146, 136], None),
            (_, 3) => ([128; 3], Some(5000)),
            _ => return None,
        };
        self.levels = levels;
        self.balance.auto = Some(white.is_none());
        if let Some(k) = white {
            self.balance.value = k;
        }
        self.sharpness = self.sharpness.map(|_| 128);
        self.gain = self.gain.map(|_| if pid == 0xe0c { 0 } else { 128 });
        self.valid(pid).then_some(self)
    }
    pub fn index(self, pid: u16) -> usize {
        (0..4)
            .find(|&i| self.preset(pid, i).is_some_and(|p| p.same(self)))
            .unwrap_or(4)
    }
    pub fn parts(self) -> impl Iterator<Item = (Property, Dial)> {
        use Property::*;
        let [b, c, s] = self.levels;
        [
            (Brightness, Some(Dial::level(b))),
            (Contrast, Some(Dial::level(c))),
            (Saturation, Some(Dial::level(s))),
            (Sharpness, self.sharpness.map(Dial::level)),
            (Gain, self.gain.map(Dial::level)),
            (Balance, Some(self.balance)),
        ]
        .into_iter()
        .filter_map(|(p, v)| v.map(|v| (p, v)))
    }
}
