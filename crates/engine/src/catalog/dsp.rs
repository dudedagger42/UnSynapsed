//! On-device microphone processing. The firmware has a shared module switch
//! table, separate parameter blocks, and a different bank for each EQ preset.
//! A switch must never be inferred from a nonzero knob or threshold.
mod curve;
#[cfg(test)]
pub(super) mod tests;
mod wire;
use super::{Control, Link, Value};
use anyhow::{Result, bail, ensure};
pub use curve::{Band, Curve, Filter, Preset, Presets};
use serde::{Deserialize, Serialize};
pub(super) use wire::allowed;

const PRO: u16 = 0x58e;
const CHROMA: u16 = 0x5a6;
pub fn supported(pid: u16) -> bool {
    matches!(pid, PRO | CHROMA)
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Dial,
    Multi,
    Automatic,
    Gate,
    Suppression,
    Compressor,
    Limiter,
    Reverb,
    DeEsser,
    Eq,
    Peak,
    MuteLight,
    Headphones,
    Input,
}
use Field::*;
pub(super) fn controls(pid: u16) -> Vec<Control> {
    if !supported(pid) {
        return vec![];
    }
    [
        Dial,
        Multi,
        Automatic,
        Eq,
        DeEsser,
        Gate,
        Compressor,
        Suppression,
        Reverb,
        Limiter,
        Peak,
        Input,
        Headphones,
        MuteLight,
    ]
    .into_iter()
    .filter(|f| f.available(pid))
    .map(Control::Processor)
    .collect()
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateSettings {
    pub enabled: bool,
    pub threshold: i8,
    pub attack: u8,
    pub hold: u8,
    pub release: u16,
    /// Tenths of one dB, non-positive.
    pub decay: i16,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompressorSettings {
    pub enabled: bool,
    pub threshold: i8,
    pub attack: u16,
    pub release: u16,
    /// Ratio multiplied by ten.
    pub ratio: u16,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Setting {
    Switch(bool),
    Gate(GateSettings),
    Compressor(CompressorSettings),
    Reverb { enabled: bool, room: u8, level: u8 },
    Suppression { enabled: bool, level: u8 },
    DeEsser(u8),
    HeadphoneDial(bool),
    Eq(Curve),
}
impl Setting {
    pub fn summary(self) -> String {
        let on = |v| if v { "On" } else { "Off" };
        match self {
            Self::Switch(v) => on(v).into(),
            Self::Gate(v) => format!(
                "{} · {} dB · {} ms attack · {} ms hold · {} ms release · {:.1} dB decay",
                on(v.enabled),
                v.threshold,
                v.attack,
                v.hold,
                v.release,
                v.decay as f32 / 10.
            ),
            Self::Compressor(v) => format!(
                "{} · {} dB · {:.1}∶1 · {} ms attack · {} ms release",
                on(v.enabled),
                v.threshold,
                v.ratio as f32 / 10.,
                v.attack,
                v.release
            ),
            Self::Reverb {
                enabled,
                room,
                level,
            } => format!(
                "{} · {} · {level}%",
                on(enabled),
                ROOMS.get(room as usize).unwrap_or(&"Unknown")
            ),
            Self::Suppression { enabled, level } => format!("{} · {level}%", on(enabled)),
            Self::DeEsser(0) => "Off".into(),
            Self::DeEsser(n) => format!("{n}%"),
            Self::HeadphoneDial(v) => if v { "Headphone Volume" } else { "Mic Gain" }.into(),
            Self::Eq(v) => format!(
                "{} · {} active bands",
                v.preset.name(),
                v.bands.iter().filter(|b| b.on).count()
            ),
        }
    }
}
pub const ROOMS: [&str; 4] = ["Small", "Medium", "Large", "Plate"];
impl Field {
    pub fn available(self, pid: u16) -> bool {
        supported(pid) && (pid == CHROMA || !matches!(self, Multi | MuteLight | Headphones | Input))
    }
    pub fn group(self) -> &'static str {
        match self {
            Dial => "Front Dial",
            Multi => "Mute Button",
            Automatic => "Automatic Gain Control",
            Gate => "Noise Gate",
            Suppression => "AI Noise Suppression",
            Compressor => "Compressor",
            Limiter => "Limiter",
            Reverb => "Reverb",
            Eq => "Parametric Equalizer",
            DeEsser => "De-Esser",
            Peak => "Peaking Indicator",
            MuteLight => "Mute Effect",
            Headphones => "Headphone Volume Adjustment Indicator",
            Input => "Microphone Volume Adjustment Indicator",
        }
    }
    pub fn tab(self, pid: u16) -> &'static str {
        match self {
            Peak | MuteLight | Headphones | Input => "Lighting",
            Gate | Suppression | Compressor | Reverb | Limiter => "Effects",
            Dial | Multi if pid == CHROMA => "Mic",
            _ => "EQ",
        }
    }
    pub fn initial(self, pid: u16) -> Setting {
        match self {
            Dial => Setting::HeadphoneDial(false),
            Multi | Limiter | Peak | Headphones | Input | MuteLight => Setting::Switch(true),
            Automatic => Setting::Switch(false),
            Gate => Setting::Gate(if pid == PRO {
                GateSettings {
                    enabled: false,
                    threshold: -65,
                    attack: 4,
                    hold: 40,
                    release: 400,
                    decay: -1200,
                }
            } else {
                GateSettings {
                    enabled: false,
                    threshold: -60,
                    attack: 10,
                    hold: 50,
                    release: 150,
                    decay: -60,
                }
            }),
            Compressor => Setting::Compressor(CompressorSettings {
                enabled: false,
                threshold: -18,
                ratio: 40,
                attack: 10,
                release: 150,
            }),
            Suppression => Setting::Suppression {
                enabled: true,
                level: 50,
            },
            Reverb => Setting::Reverb {
                enabled: false,
                room: 0,
                level: 10,
            },
            Eq => Setting::Eq(Curve::new(Preset::Podcast)),
            DeEsser => Setting::DeEsser(0),
        }
    }
    pub fn accepts(self, pid: u16, s: Setting) -> bool {
        self.available(pid)
            && match (self, s) {
                (Dial, Setting::HeadphoneDial(_))
                | (
                    Multi | Automatic | Peak | Input | Headphones | MuteLight | Limiter,
                    Setting::Switch(_),
                ) => true,
                (Gate, Setting::Gate(v)) => {
                    (-120..=0).contains(&v.threshold)
                        && v.attack <= 200
                        && (1..=5000).contains(&v.release)
                        && v.hold <= 100
                        && (-1200..=0).contains(&v.decay)
                }
                (Compressor, Setting::Compressor(v)) => {
                    (-60..=0).contains(&v.threshold)
                        && v.attack <= 200
                        && (1..=5000).contains(&v.release)
                        && (10..=1000).contains(&v.ratio)
                }
                (Suppression, Setting::Suppression { level: 0..=100, .. })
                | (
                    Reverb,
                    Setting::Reverb {
                        room: 0..=3,
                        level: 0..=100,
                        ..
                    },
                )
                | (DeEsser, Setting::DeEsser(0..=100)) => true,
                (Eq, Setting::Eq(c)) => c.valid(),
                _ => false,
            }
    }
    pub fn read(self, l: &mut Link) -> Result<Value> {
        ensure!(self.available(l.pid), "Unsupported microphone effect");
        let result = wire::read(self, l)?;
        ensure!(
            self.accepts(l.pid, result),
            "Unknown {} settings",
            self.group()
        );
        Ok(Value::Processor(result))
    }
    pub fn change(self, l: &mut Link, old: Value, new: Value) -> Result<()> {
        let (Value::Processor(a), Value::Processor(b)) = (old, new) else {
            bail!("Expected a microphone setting")
        };
        ensure!(
            a != b && self.accepts(l.pid, a) && self.accepts(l.pid, b),
            "Invalid {} edit",
            self.group()
        );
        ensure!(
            self.read(l)? == old,
            "{} changed on the microphone. Refresh it before editing.",
            self.group()
        );
        wire::change(self, l, a, b)?;
        ensure!(
            self.read(l)? == new,
            "The microphone did not confirm {}. Refresh the device.",
            self.group()
        );
        Ok(())
    }
}
