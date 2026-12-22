//! Headset and earbud voice prompts. A prompt index of 0 is the microphone
//! mute announcement. FF is the entire bank and is only valid on earbuds.
use super::{Control, Link, Value, audio};
use anyhow::{Result, bail, ensure};
const TX: u8 = 0x1f;
pub const GROUP: &str = "Audio Prompts";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Microphone,
    All,
    Volume,
}

pub fn controls(pid: u16) -> impl Iterator<Item = Control> {
    use Setting::*;
    let fields: &[Setting] = match pid {
        0x5b2 | 0x5b3 => &[Microphone, Volume],
        0x576 | 0x577 | 0x579 | 0x57a | 0x57c | 0x57d | 0x592 | 0x593 | 0xa4e | 0xa55 | 0xa51
        | 0xa58 | 0xa54 | 0xa5b | 0x101b | 0x101c | 0x101e | 0x1021 | 0x1022 => &[Microphone],
        _ if audio::earbuds(pid) => &[All],
        _ => &[],
    };
    fields.iter().copied().map(Control::Prompt)
}

// Report-ID 7 Valkyrie T3. The other transports have a dedicated encoder.
pub(super) fn allowed(pid: u16, p: &[u8; 90]) -> bool {
    if !audio::valkyrie(pid) || p[1] != TX || p[11..88].iter().any(|v| *v != 0) {
        return false;
    }
    let field = match p[5..11] {
        [2, 24, 0x90, 1, 0, 0] | [3, 24, 0x10, 1, 0, 0..=1] => Setting::Microphone,
        [3, 24, 0x83, 0, 4, 0] | [3, 24, 3, 0, 4, 1..=15] => Setting::Volume,
        _ => return false,
    };
    controls(pid).any(|c| c == Control::Prompt(field))
}

impl Setting {
    pub fn tab(self) -> &'static str {
        if self == Self::All {
            "Enhancement"
        } else {
            "Mic"
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Microphone => "Mic Mute / Unmute",
            Self::All => "Voice prompts",
            Self::Volume => "Prompt Volume",
        }
    }
    pub fn field(self) -> &'static str {
        if self == Self::All {
            "Enabled"
        } else {
            self.label()
        }
    }
    pub fn base(self) -> Value {
        match self {
            Self::Volume => Value::MonitorLevel(12),
            _ => Value::Toggle(self == Self::All),
        }
    }
    pub fn accepts(self, value: Value) -> bool {
        matches!(
            (self, value),
            (Self::Volume, Value::MonitorLevel(1..=15))
                | (Self::All | Self::Microphone, Value::Toggle(_))
        )
    }
    fn index(self) -> u8 {
        if self == Self::All { 255 } else { 0 }
    }
    pub(super) fn read(self, l: &mut Link) -> Result<Value> {
        ensure!(
            controls(l.pid).any(|c| c == Control::Prompt(self)),
            "Audio prompt is unavailable on this device"
        );
        if self == Self::Volume {
            return match l.request(TX, 24, 0x83, 3, &[0, 4])?.as_slice() {
                [0, 4, n @ 1..=15] => Ok(Value::MonitorLevel(*n)),
                _ => bail!("Unexpected voice prompt volume channel or level"),
            };
        }
        let i = self.index();
        match l.request(TX, 24, 0x90, 2, &[1, i])?.as_slice() {
            [1, index, on @ 0..=1] if *index == i => Ok(Value::Toggle(*on == 1)),
            _ => bail!("Unexpected voice prompt selector or value"),
        }
    }
    pub(super) fn write(self, l: &mut Link, v: Value) -> Result<()> {
        ensure!(
            controls(l.pid).any(|c| c == Control::Prompt(self)) && self.accepts(v),
            "Invalid audio prompt setting"
        );
        match v {
            Value::Toggle(on) => l.request(TX, 24, 0x10, 3, &[1, self.index(), u8::from(on)])?,
            Value::MonitorLevel(n) => l.request(TX, 24, 3, 3, &[0, 4, n])?,
            _ => bail!("Invalid audio prompt value"),
        };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_audio_prompt_has_a_route_and_its_own_valid_range() {
        let mut models = std::collections::BTreeSet::new();
        let mut routes = 0;
        for p in super::super::PRODUCTS.values() {
            let mut n = 0;
            for &c in &p.controls {
                let Control::Prompt(s) = c else {
                    continue;
                };
                n += 1;
                assert!(
                    crate::panels::for_tab(p.model, s.tab())
                        .iter()
                        .any(|g| g.title == GROUP && g.fields.iter().any(|f| f.label == s.field()))
                );
                assert!(s.accepts(s.base()));
                if s == Setting::Volume {
                    assert!(
                        !s.accepts(Value::MonitorLevel(0)) && !s.accepts(Value::MonitorLevel(16))
                    );
                }
            }
            if n > 0 {
                routes += 1;
                models.insert(p.model);
            }
        }
        assert_eq!((models.len(), routes), (16, 26));
    }
    #[test]
    fn t3_preserves_selector_and_rejects_unsupported_volume_writes() {
        let mut p = [0; 90];
        p[1] = 31;
        p[5..11].copy_from_slice(&[3, 24, 16, 1, 0, 1]);
        assert!(allowed(0x57c, &p));
        p[9] = 255;
        assert!(!allowed(0x57c, &p));
        p[5..11].copy_from_slice(&[3, 24, 3, 0, 4, 15]);
        assert!(allowed(0x5b2, &p) && !allowed(0x57c, &p));
        p[10] = 16;
        assert!(!allowed(0x5b2, &p));
    }
}
