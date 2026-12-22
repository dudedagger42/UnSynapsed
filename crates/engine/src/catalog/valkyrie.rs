//! Valkyrie T3 playback and microphone paths. These reports use the
//! standard group and profile zero. Older audio products use other formats.
use super::{Control, Link, Value, audio};
use anyhow::{Result, bail, ensure};

const TX: u8 = 0x1f;
const GROUP: u8 = 1;
const CUSTOM: u8 = 31;
pub const SIDE: &str = "Mic Monitoring (Sidetone)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Sidetone(u8),
    Monitoring,
    Noise,
    NoiseAi,
    NoiseKitty,
}

pub(super) fn controls(pid: u16) -> Vec<Control> {
    use Setting::*;
    if !supports(pid) {
        return vec![];
    }
    let mut controls = vec![Control::PlaybackEq];
    let fields: &[Setting] = match pid {
        0x5b2 | 0x5b3 => &[Monitoring, Sidetone(15), NoiseAi],
        // The 0x5b6 sidetone slider uses the host audio service.
        id if fixed(id) => &[NoiseKitty],
        _ => &[Sidetone(15), Noise],
    };
    controls.extend(fields.iter().copied().map(Control::Valkyrie));
    controls
}
pub fn supports(pid: u16) -> bool {
    audio::valkyrie(pid) || pid == 0x5b6
}
pub fn fixed(pid: u16) -> bool {
    matches!(pid, 0x5b6 | 0x5a4)
}
pub fn eq_tab(pid: u16) -> &'static str {
    if matches!(pid, 0x5b2 | 0x5b3 | 0x5b6 | 0x5a4) {
        "EQ"
    } else {
        "Sound"
    }
}

impl Setting {
    pub fn group(self) -> &'static str {
        match self {
            Self::Monitoring | Self::Sidetone(_) => SIDE,
            Self::Noise => "Mic Enhancements",
            Self::NoiseAi => "Microphone",
            Self::NoiseKitty => "Enhancements",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Monitoring => "Enable sidetone",
            Self::Sidetone(_) => SIDE,
            Self::Noise | Self::NoiseKitty => "Mic Noise Cancellation",
            Self::NoiseAi => "Mic AI Noise Cancellation",
        }
    }
    pub fn matches(self, group: &str, label: &str) -> bool {
        self.group() == group
            && if self == Self::Monitoring {
                label == "Enabled"
            } else {
                self.label() == label
            }
    }
    pub fn base(self) -> Value {
        if matches!(self, Self::Sidetone(_)) {
            Value::MonitorLevel(0)
        } else {
            Value::Toggle(false)
        }
    }
    pub fn accepts(self, v: Value) -> bool {
        match (self, v) {
            (Self::Sidetone(max), Value::MonitorLevel(n)) => n <= max,
            (Self::Sidetone(_), _) => false,
            (_, Value::Toggle(_)) => true,
            _ => false,
        }
    }
    pub(super) fn read(self, l: &mut Link) -> Result<Value> {
        ensure!(
            controls(l.pid).contains(&Control::Valkyrie(self)),
            "Headset setting is unavailable"
        );
        match self {
            Self::Sidetone(max) => match l.request(TX, 24, 0x83, 3, &[0, 3])?.as_slice() {
                [0, n] | [0, 3, n] if *n <= max => Ok(Value::MonitorLevel(*n)),
                _ => bail!("Unknown sidetone level or channel"),
            },
            Self::Monitoring => match l.request(TX, 24, 0x84, 3, &[0, 3])?.as_slice() {
                [0, 3, n @ 0..=1] => Ok(Value::Toggle(*n != 0)),
                _ => bail!("Unknown sidetone switch or channel"),
            },
            _ => match l.request(TX, 24, 0x8f, 2, &[0])?.as_slice() {
                [0, n @ 0..=1] => Ok(Value::Toggle(*n != 0)),
                _ => bail!("Unknown mic noise setting or profile"),
            },
        }
    }
    pub(super) fn write(self, l: &mut Link, v: Value) -> Result<()> {
        ensure!(
            controls(l.pid).contains(&Control::Valkyrie(self)) && self.accepts(v),
            "Invalid headset value"
        );
        match (self, v) {
            (Self::Sidetone(_), Value::MonitorLevel(n)) => l.request(TX, 24, 3, 3, &[0, 3, n])?,
            (Self::Monitoring, Value::Toggle(on)) => {
                l.request(TX, 24, 4, 3, &[0, 3, u8::from(on)])?
            }
            (_, Value::Toggle(on)) => l.request(TX, 24, 15, 2, &[0, u8::from(on)])?,
            _ => bail!("Invalid headset setting"),
        };
        Ok(())
    }
}

fn valid_preset(pid: u16, index: u8) -> bool {
    if fixed(pid) {
        matches!(index, 1..=3 | CUSTOM)
    } else {
        index <= 3
    }
}
fn raw_band(n: u8) -> bool {
    matches!(n,0..=6 | 129..=134)
}
pub(super) fn allowed(pid: u16, b: &[u8; 90]) -> bool {
    if !supports(pid) || b[6] != 24 || b[8] != 0 {
        return false;
    }
    let n = b[5] as usize;
    if n > 12 || b[8 + n..88].iter().any(|&v| v != 0) {
        return false;
    }
    match (b[7], &b[8..8 + n]) {
        (0x80 | 0x81, [0, GROUP]) => true,
        (0, [0, GROUP, 0, i]) => valid_preset(pid, *i),
        (1, [0, GROUP, levels @ ..]) => levels.len() == 10 && levels.iter().all(|&x| raw_band(x)),
        (0x8f, [0, 0]) | (15, [0, 0..=1]) => true,
        (0x83, [0, 3, 0]) | (3, [0, 3, 0..=15]) => !fixed(pid),
        (0x84, [0, 3, 0]) | (4, [0, 3, 0..=1]) => matches!(pid, 0x5b2 | 0x5b3),
        _ => false,
    }
}

/// BlackShark and Barracuda store a separate curve in every preset.
/// On the Kitty models only the Custom preset has programmable bands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Bank {
    pub index: u8,
    pub gains: Option<[i8; 10]>,
}
impl Bank {
    pub fn name(self) -> &'static str {
        match self.index {
            0 => "Default",
            1 => "Game",
            2 => "Music",
            3 => "Movie",
            CUSTOM => "Custom",
            _ => "Unknown",
        }
    }
    pub fn selection(self) -> Self {
        Self {
            index: self.index,
            gains: None,
        }
    }
    pub fn describe(self) -> String {
        match self.gains {
            Some(g) => format!(
                "{} · {} dB",
                self.name(),
                g.map(|n| n.to_string()).join(" / ")
            ),
            None => self.name().to_owned(),
        }
    }
    pub fn named(pid: u16, name: &str, gains: [i8; 10]) -> Option<Self> {
        let index = match name {
            "Default" => 0,
            "Game" => 1,
            "Music" => 2,
            "Movie" => 3,
            "Custom" => CUSTOM,
            _ => return None,
        };
        let bank = Self {
            index,
            gains: (!fixed(pid) || index == CUSTOM).then_some(gains),
        };
        bank.valid(pid).then_some(bank)
    }
    fn valid(self, pid: u16) -> bool {
        supports(pid)
            && valid_preset(pid, self.index)
            && match self.gains {
                None => fixed(pid) && self.index != CUSTOM,
                Some(g) => {
                    (!fixed(pid) || self.index == CUSTOM) && g.iter().all(|n| (-6..=6).contains(n))
                }
            }
    }
}

fn active(l: &mut Link) -> Result<u8> {
    ensure!(supports(l.pid), "Unsupported equalizer");
    match l.request(TX, 24, 0x80, 2, &[0, GROUP])?.as_slice() {
        [0, GROUP, 0, n] if valid_preset(l.pid, *n) => Ok(*n),
        _ => bail!("Unknown headset preset or EQ group"),
    }
}
pub(super) fn read(l: &mut Link) -> Result<Bank> {
    let index = active(l)?;
    let gains = if !fixed(l.pid) || index == CUSTOM {
        let v = l.request(TX, 24, 0x81, 2, &[0, GROUP])?;
        ensure!(
            v.len() == 12 && v[..2] == [0, GROUP] && v[2..].iter().all(|&x| raw_band(x)),
            "Unexpected EQ channel or band data"
        );
        ensure!(active(l)? == index, "Headset preset changed");
        Some(std::array::from_fn(|i| {
            let n = v[2 + i];
            if n > 128 { -((n - 128) as i8) } else { n as i8 }
        }))
    } else {
        None
    };
    Ok(Bank { index, gains })
}
pub(super) fn change(l: &mut Link, old: Bank, new: Bank) -> Result<()> {
    ensure!(
        old.valid(l.pid)
            && old != new
            && (new.valid(l.pid)
                || (new.gains.is_none()
                    && old.index != new.index
                    && valid_preset(l.pid, new.index))),
        "Invalid headset curve"
    );
    ensure!(
        Control::PlaybackEq.read(l)? == Value::HeadphoneEq(old),
        "Headset changed. Read the controls again."
    );
    if old.index == new.index {
        return set_curve(l, new);
    }
    // The preset menu only activates a bank. Editing a band on a fixed
    // preset also has to carry that first edit over to the Custom bank.
    l.request(TX, 24, 0, 4, &[0, GROUP, 0, new.index])?;
    ensure!(
        active(l)? == new.index,
        "Headset did not confirm the new preset"
    );
    if new.gains.is_none() {
        return Ok(());
    }
    let result = (|| -> Result<()> {
        let current = read(l)?;
        ensure!(current.index == new.index, "Headset preset changed");
        if current != new {
            set_curve(l, new)?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        if active(l).ok() == Some(new.index)
            && l.request(TX, 24, 0, 4, &[0, GROUP, 0, old.index]).is_ok()
            && read(l).ok() == Some(old)
        {
            bail!("{e}. Previous preset restored. Check the edited bands before trying again.")
        }
        bail!("{e}. Refresh to check the current equalizer.")
    }
    Ok(())
}
fn set_curve(l: &mut Link, new: Bank) -> Result<()> {
    let Some(levels) = new.gains else {
        bail!("This preset is fixed")
    };
    let mut b = [0; 12];
    b[1] = GROUP;
    for (dst, n) in b[2..].iter_mut().zip(levels) {
        *dst = if n < 0 {
            128 + n.unsigned_abs()
        } else {
            n as u8
        };
    }
    l.request(TX, 24, 1, 12, &b)?;
    ensure!(
        Control::PlaybackEq.read(l)? == Value::HeadphoneEq(new),
        "The headset did not confirm the new curve"
    );
    Ok(())
}
