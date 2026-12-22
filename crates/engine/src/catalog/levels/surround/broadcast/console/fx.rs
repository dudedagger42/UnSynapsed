//! Desktop DSP parameters. These are intentionally independent of USB
//! effect toggles. Importing a profile never changes analog preamp power.
use super::*;

pub const MIC: usize = 0;
pub const LINE: usize = 5;
pub const HZ: [u16; 10] = [30, 60, 120, 250, 500, 1000, 2000, 4000, 8000, 16000];
pub const EQ: [(&str, [i8; 10]); 4] = [
    ("Default", [0; 10]),
    ("Radio Voice", [-5, -2, 0, 1, 1, 2, 3, 3, 1, -2]),
    ("Balanced", [3, 3, 2, 1, 1, 1, 2, 2, 3, 0]),
    ("Mid Focused", [-8, -6, -3, 1, 2, 2, 2, 2, 0, -4]),
];
pub const VOICES: [&str; 4] = ["Cartoon", "Monster", "Low Pitch", "High Pitch"];
pub const ROOMS: [(&str, Room); 5] = [
    (
        "Arena",
        Room {
            size: 100,
            decay: 27,
            gain: 60,
            delay: 190,
        },
    ),
    (
        "Chapel",
        Room {
            size: 60,
            decay: 22,
            gain: 30,
            delay: 150,
        },
    ),
    (
        "Library",
        Room {
            size: 40,
            decay: 17,
            gain: 50,
            delay: 150,
        },
    ),
    (
        "Marble Room",
        Room {
            size: 30,
            decay: 8,
            gain: 20,
            delay: 140,
        },
    ),
    (
        "Small Concert Hall",
        Room {
            size: 50,
            decay: 12,
            gain: 20,
            delay: 110,
        },
    ),
];
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub size: u8,
    pub decay: u8,
    pub gain: u8,
    pub delay: u16,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gate {
    pub enabled: bool,
    pub threshold: i8,
    pub attenuation: i8,
    pub attack: u8,
    pub release: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Compressor {
    pub enabled: bool,
    pub threshold: i8,
    pub knee: u8,
    pub ratio: u8,
    pub makeup: u8,
    pub attack: u8,
    pub release: u8,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effects {
    pub voice: bool,
    pub preset: u8,
    pub reverb: bool,
    pub room: Room,
    pub shift: bool,
    pub semitones: i8,
    pub fade: bool,
    pub reduction: u8,
    pub eq: [i8; 10],
    pub compressor: Compressor,
    pub gate: Gate,
}
impl Default for Effects {
    fn default() -> Self {
        Self {
            voice: false,
            preset: 0,
            reverb: false,
            room: ROOMS[2].1,
            shift: false,
            semitones: 1,
            fade: false,
            reduction: 20,
            eq: [0; 10],
            compressor: Compressor {
                enabled: false,
                threshold: -15,
                knee: 30,
                ratio: 2,
                makeup: 6,
                attack: 30,
                release: 150,
            },
            gate: Gate {
                enabled: false,
                threshold: -15,
                attenuation: -20,
                attack: 100,
                release: 100,
            },
        }
    }
}
impl Effects {
    pub(super) fn valid(&self) -> bool {
        let c = self.compressor;
        let g = self.gate;
        let r = self.room;
        (self.preset as usize) < VOICES.len()
            && (-12..=12).contains(&self.semitones)
            && self.reduction <= 100
            && self.eq.iter().all(|b| (-12..=12).contains(b))
            && (-60..=0).contains(&g.threshold)
            && (-60..=0).contains(&g.attenuation)
            && (1..=128).contains(&g.attack)
            && (1..=128).contains(&g.release)
            && (-38..=0).contains(&c.threshold)
            && c.knee <= 76
            && (1..=10).contains(&c.ratio)
            && c.makeup <= 22
            && (1..=50).contains(&c.attack)
            && (1..=200).contains(&c.release)
            && r.size <= 100
            && (1..=50).contains(&r.decay)
            && r.gain <= 100
            && (1..=500).contains(&r.delay)
    }
}
