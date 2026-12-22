use super::supported;
use crate::product::{Preference, Preferences};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preset {
    Podcast,
    Arena,
    Callout,
    Studio,
    Custom,
}
impl Preset {
    pub const ALL: [Self; 5] = [
        Self::Podcast,
        Self::Arena,
        Self::Callout,
        Self::Studio,
        Self::Custom,
    ];
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn name(self) -> &'static str {
        ["Podcast", "Arena", "FPS-Callout", "Studio", "Custom"][self.index()]
    }
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| {
            name.eq_ignore_ascii_case(p.name())
                || (*p == Self::Callout && name.eq_ignore_ascii_case("fpscallout"))
        })
    }
    // The sixth preset profile holds Custom. Profile five is reserved.
    pub(super) fn profile(self) -> u8 {
        [1, 2, 3, 4, 6][self.index()]
    }
    pub(super) fn id(self) -> u8 {
        [6, 7, 8, 9, 16][self.index()]
    }
    pub(super) fn from_id(n: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == n)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum Filter {
    HighPass = 1,
    LowPass,
    LowShelf,
    HighShelf,
    Peak,
}
impl Filter {
    pub const ALL: [Self; 5] = [
        Self::HighPass,
        Self::LowPass,
        Self::LowShelf,
        Self::HighShelf,
        Self::Peak,
    ];
    pub fn from_id(n: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|v| *v as u8 == n)
    }
    pub fn name(self) -> &'static str {
        [
            "High Pass",
            "Low Pass",
            "Low Shelf",
            "High Shelf",
            "Peaking",
        ][self as usize - 1]
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Band {
    pub on: bool,
    pub frequency: u16,
    /// Signed tenths of one dB and unsigned tenths of Q.
    pub gain: i8,
    pub q: u8,
    pub filter: Filter,
}
impl Band {
    fn new(frequency: u16, gain: i8, q: u8, filter: Filter) -> Self {
        Self {
            on: true,
            frequency,
            gain,
            q,
            filter,
        }
    }
    pub fn valid(self) -> bool {
        (20..=20000).contains(&self.frequency)
            && self.gain.unsigned_abs() <= 120
            && (3..=150).contains(&self.q)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Voice {
    pub on: bool,
    pub level: u8,
}
impl Default for Voice {
    fn default() -> Self {
        Self {
            on: false,
            level: 50,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Curve {
    pub preset: Preset,
    pub bands: [Band; 8],
    pub bass: Voice,
    pub exciter: Voice,
    pub cutoff: u16,
}
impl Curve {
    pub fn new(preset: Preset) -> Self {
        // Frequency (Hz), gain and Q are the initial values from the product definitions.
        let keys = match preset {
            Preset::Podcast => [
                (200, 20, 10),
                (350, -40, 20),
                (600, -30, 30),
                (1500, -20, 20),
                (3500, 30, 10),
                (7000, -30, 40),
                (12000, 20, 10),
                (20000, 0, 10),
            ],
            Preset::Arena => [
                (220, 10, 10),
                (400, -50, 20),
                (900, -20, 20),
                (2500, 40, 15),
                (4500, 30, 15),
                (7500, -40, 40),
                (10000, 10, 10),
                (20000, 0, 10),
            ],
            Preset::Callout => [
                (200, -20, 10),
                (450, -20, 20),
                (800, -40, 30),
                (2500, 40, 15),
                (4500, -30, 40),
                (7500, -30, 30),
                (10000, 10, 10),
                (20000, 0, 10),
            ],
            Preset::Studio => [
                (250, -30, 20),
                (600, -30, 20),
                (1200, -20, 30),
                (3000, 20, 10),
                (5000, 20, 10),
                (8000, -30, 40),
                (12000, 40, 10),
                (20000, 0, 10),
            ],
            Preset::Custom => [
                (80, 0, 10),
                (200, 0, 10),
                (400, 0, 10),
                (2000, 0, 10),
                (4000, 0, 10),
                (6000, 0, 10),
                (9000, 0, 10),
                (20000, 0, 10),
            ],
        };
        let bands = std::array::from_fn(|i| {
            let (f, g, q) = keys[i];
            let mut b = Band::new(
                f,
                g,
                q,
                match i {
                    0 => Filter::LowShelf,
                    6 if preset != Preset::Custom => Filter::HighShelf,
                    _ => Filter::Peak,
                },
            );
            b.on = i != 7;
            b
        });
        Self {
            preset,
            bands,
            bass: Voice::default(),
            exciter: Voice::default(),
            cutoff: match preset {
                Preset::Custom => 0,
                Preset::Arena | Preset::Callout => 160,
                _ => 80,
            },
        }
    }
    pub fn valid(self) -> bool {
        self.bands.iter().all(|b| b.valid())
            && self.bass.level <= 100
            && self.exciter.level <= 100
            && matches!(self.cutoff, 0 | 40 | 80 | 160)
    }
    pub(super) fn all_bands(self) -> [Band; 10] {
        let voice = |v: Voice, hz, filter| Band {
            on: v.on,
            frequency: hz,
            gain: (i16::from(v.level) - 50) as i8,
            q: 7,
            filter,
        };
        std::array::from_fn(|i| match i {
            8 => voice(self.bass, 300, Filter::LowShelf),
            9 => voice(self.exciter, 6000, Filter::HighShelf),
            _ => self.bands[i],
        })
    }
}
pub const KEY: &str = "Seiren parametric EQ banks";
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presets([Option<Curve>; 5]);
impl Presets {
    pub fn validate(&self, pid: u16) -> bool {
        supported(pid)
            && self
                .0
                .iter()
                .enumerate()
                .all(|(i, b)| b.is_none_or(|c| c.valid() && c.preset.index() == i))
    }
    pub fn get(pid: u16, prefs: Option<&Preferences>) -> Self {
        match prefs.and_then(|p| p.get(KEY)) {
            Some(Preference::Parametric(b)) if b.validate(pid) => **b,
            _ => Self::default(),
        }
    }
    pub fn insert(&mut self, c: Curve) {
        if c.valid() {
            self.0[c.preset.index()] = Some(c);
        }
    }
    pub fn save(self, prefs: &mut Preferences) {
        prefs.insert(KEY.into(), Preference::Parametric(Box::new(self)));
    }
    pub fn selected(&self, p: Preset) -> Curve {
        self.0[p.index()].unwrap_or_else(|| Curve::new(p))
    }
}
