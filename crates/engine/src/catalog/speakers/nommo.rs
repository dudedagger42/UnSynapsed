//! First-generation Nommo Pro. Unlike the signed ten-band curves used
//! by later speakers, this EQ has eight unsigned gains at profile zero.
use super::{Link, TX, Value};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

pub const PID: u16 = 0x518;
pub const FREQUENCIES: [u16; 8] = [60, 250, 500, 1000, 2000, 4000, 8000, 16000];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Program {
    Game,
    Music,
    Movie,
}
impl Program {
    pub fn label(self) -> &'static str {
        match self {
            Self::Game => "Game",
            Self::Music => "Music",
            Self::Movie => "Movie",
        }
    }
    fn id(self) -> u8 {
        match self {
            Self::Game => 1,
            Self::Music => 2,
            Self::Movie => 3,
        }
    }
    pub fn gains(self) -> [i32; 8] {
        match self {
            Self::Game => [4, 3, 2, 0, 0, 2, 3, 4],
            Self::Music => [-2, -2, 0, 0, 0, 2, 3, 4],
            Self::Movie => [4, 3, 2, 0, 0, 0, -1, -2],
        }
    }
}
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Thx,
    Dolby(Program),
    Preset(Program),
    Custom,
}
impl Mode {
    fn code(self) -> (bool, u8) {
        match self {
            Self::Thx => (false, 0),
            Self::Dolby(p) => (true, p.id()),
            Self::Preset(p) => (false, p.id()),
            Self::Custom => (false, 16),
        }
    }
    fn from(dolby: bool, id: u8) -> Result<Self> {
        let program = match id {
            0 if !dolby => return Ok(Self::Thx),
            16 if !dolby => return Ok(Self::Custom),
            1 => Program::Game,
            2 => Program::Music,
            3 => Program::Movie,
            _ => bail!("Unrecognized speaker preset. Refresh the connection."),
        };
        Ok(if dolby {
            Self::Dolby(program)
        } else {
            Self::Preset(program)
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Equalizer {
    pub mode: Mode,
    // Preserve exact device values, including between-step gains.
    bands: [u8; 8],
}
impl Default for Equalizer {
    fn default() -> Self {
        Self {
            mode: Mode::Thx,
            bands: [50; 8],
        }
    }
}
impl Equalizer {
    pub fn valid(self) -> bool {
        self.bands.iter().all(|&v| v <= 100)
    }
    pub fn describe(self) -> String {
        match self.mode {
            Mode::Thx => "THX".into(),
            Mode::Dolby(p) => format!("Dolby · {}", p.label()),
            Mode::Preset(p) => p.label().into(),
            Mode::Custom => "Custom".into(),
        }
    }
    pub fn gains(self) -> [i32; 8] {
        if let Mode::Preset(p) = self.mode {
            return p.gains();
        }
        self.bands.map(|raw| (i32::from(raw) * 18 + 50) / 100 - 9)
    }
    pub fn edit(&mut self, db: [i32; 8]) {
        let original = self.gains();
        for (i, band) in self.bands.iter_mut().enumerate() {
            if self.mode != Mode::Custom || original[i] != db[i] {
                *band = (((db[i].clamp(-9, 9) + 9) * 100 + 9) / 18) as u8;
            }
        }
        self.mode = Mode::Custom;
    }
    pub fn reset(&mut self) {
        self.mode = Mode::Custom;
        self.bands = [50; 8];
    }
}

pub fn bass(l: &mut Link) -> Result<Value> {
    ensure!(l.pid == PID, "Wrong speaker");
    match l.request(TX, 8, 135, 2, &[0])?.as_slice() {
        [0, level @ 0..=100] => Ok(Value::Monitor(*level)),
        _ => bail!("Invalid bass level or profile"),
    }
}
pub(crate) fn set_bass(l: &mut Link, n: u8) -> Result<()> {
    ensure!(l.pid == PID && n <= 100, "Invalid bass setting");
    l.request(TX, 8, 7, 2, &[0, n])?;
    Ok(())
}
fn dolby(l: &mut Link) -> Result<bool> {
    let bytes = l.request(TX, 8, 140, 11, &[0])?;
    ensure!(
        matches!(bytes.len(), 2 | 11) && bytes[0] == 0 && bytes[1] <= 1,
        "Invalid Dolby reply"
    );
    Ok(bytes[1] == 1)
}
fn preset(l: &mut Link) -> Result<u8> {
    match l.request(TX, 8, 130, 2, &[0])?.as_slice() {
        [0, id @ (0..=3 | 16)] => Ok(*id),
        _ => bail!("Wrong speaker preset or profile"),
    }
}
fn selected(l: &mut Link) -> Result<(bool, u8)> {
    Ok((dolby(l)?, preset(l)?))
}
pub fn read(l: &mut Link) -> Result<Equalizer> {
    ensure!(l.pid == PID, "Wrong speaker");
    let (active, id) = selected(l)?;
    let mode = Mode::from(active, id)?;
    let raw = l.request(TX, 8, 132, 9, &[0])?;
    ensure!(
        raw.len() == 9 && raw[0] == 0,
        "Unexpected speaker EQ profile or band count"
    );
    let eq = Equalizer {
        mode,
        bands: raw[1..].try_into()?,
    };
    ensure!(
        eq.valid() && selected(l)? == (active, id),
        "Speaker EQ changed or reported an unsupported gain"
    );
    Ok(eq)
}
fn select(l: &mut Link, previous: (bool, u8), target: (bool, u8)) -> Result<()> {
    if previous.0 != target.0 {
        l.request(TX, 8, 12, 11, &[0, u8::from(target.0)])?;
        let now = selected(l)?;
        if now == target {
            return Ok(());
        }
        ensure!(
            now == (target.0, previous.1),
            "Speaker preset changed while switching Dolby modes"
        );
    }
    if previous.1 != target.1 {
        l.request(TX, 8, 2, 2, &[0, target.1])?;
        ensure!(
            selected(l)? == target,
            "The speaker did not confirm the new preset"
        );
    }
    Ok(())
}
pub fn change(l: &mut Link, old: Equalizer, new: Equalizer) -> Result<()> {
    ensure!(
        new.valid() && old != new && read(l)? == old,
        "Speaker settings changed. Refresh and try again."
    );
    let before = old.mode.code();
    let after = new.mode.code();
    let result = (|| -> Result<()> {
        select(l, before, after)?;
        if new.mode == Mode::Custom && new.bands != old.bands {
            let active = read(l)?;
            ensure!(
                active.mode == Mode::Custom && active.bands == old.bands,
                "Custom EQ changed. Refresh before editing."
            );
            let mut data = [0; 9];
            data[1..].copy_from_slice(&new.bands);
            l.request(TX, 8, 4, 9, &data)?;
        }
        let actual = read(l)?;
        ensure!(
            actual.mode == new.mode && (new.mode != Mode::Custom || actual.bands == new.bands),
            "The speaker did not confirm the EQ"
        );
        Ok(())
    })();
    if let Err(error) = result {
        // Only roll back a transition we can still identify. Never retry
        // a band write or replace an unknown custom bank.
        if before != after
            && let Ok(state) = selected(l)
            && state != before
            && (state == after || state == (after.0, before.1))
            && select(l, state, before).is_ok()
            && selected(l).ok() == Some(before)
        {
            return Err(error).context("Previous mode restored. Refresh to check the custom EQ.");
        }
        return Err(error).context("Refresh to check the speaker settings.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Control, tests::fake};
    #[test]
    fn thx_dolby_and_custom_selectors_share_one_guarded_bank() -> Result<()> {
        let mut l = fake(PID);
        let mut previous = read(&mut l)?;
        assert_eq!(previous.mode, Mode::Preset(Program::Game));
        let mut custom = previous;
        custom.edit([1, 2, 3, 4, -5, -6, -7, -8]);
        change(&mut l, previous, custom)?;
        assert!(change(&mut l, previous, custom).is_err());
        assert_eq!(read(&mut l)?.gains(), [1, 2, 3, 4, -5, -6, -7, -8]);
        previous = custom;
        for mode in [
            Mode::Dolby(Program::Music),
            Mode::Dolby(Program::Movie),
            Mode::Thx,
            Mode::Custom,
        ] {
            let next = Equalizer { mode, ..custom };
            change(&mut l, previous, next)?;
            assert_eq!(read(&mut l)?, next);
            previous = next;
        }
        let old = bass(&mut l)?;
        Control::BassBoost.change(&mut l, old, Value::Monitor(77))?;
        assert_eq!(bass(&mut l)?, Value::Monitor(77));
        assert!(set_bass(&mut l, 101).is_err());
        assert!(set_bass(&mut fake(0x55a), 100).is_err());
        Ok(())
    }
    #[test]
    fn speaker_band_gains_preserve_raw_neighbours() {
        let mut eq = Equalizer {
            mode: Mode::Custom,
            bands: [0, 49, 51, 56, 99, 24, 40, 64],
        };
        for db in -9..=9 {
            let mut next = eq.gains();
            next[3] = db;
            eq.edit(next);
            assert_eq!(eq.gains(), next);
            assert_eq!(eq.bands[1], 49);
            assert_eq!(eq.bands[2], 51);
        }
    }
}
