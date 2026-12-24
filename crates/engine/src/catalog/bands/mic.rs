//! Microphone EQ is stored per preset. The BlackShark transport wraps
//! an inner command pair. Barracuda uses class 24 and the microphone
//! selector on protocol 4. Kraken V4 Pro instead stores one Custom
//! curve and uses signed two’s complement gains on the audio transport.
use super::{
    Link,
    v4::{decode, encode},
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

pub(crate) fn airoha(pid: u16) -> bool {
    matches!(pid, 0x592 | 0x593)
}
fn fixed_presets(pid: u16) -> bool {
    matches!(pid, 0x567 | 0x568)
}
pub(super) fn valkyrie(pid: u16) -> bool {
    supports(pid) && !airoha(pid) && !fixed_presets(pid)
}
pub fn supports(pid: u16) -> bool {
    presets(pid).is_some()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Preset {
    Default,
    Flat,
    MicBoost,
    Broadcast,
    Esports,
    Conference,
    Custom,
}
fn presets(pid: u16) -> Option<[Preset; 4]> {
    use Preset::*;
    Some(match pid {
        0x576 | 0x577 | 0xa4e | 0xa55 | 0x101b | 0x101c => [Default, Flat, Broadcast, Esports],
        0x579 | 0x57a | 0xa51 | 0xa58 | 0x101e => [Default, MicBoost, Broadcast, Esports],
        _ if fixed_presets(pid) => [MicBoost, Broadcast, Conference, Custom],
        _ if airoha(pid) => [Default, MicBoost, Broadcast, Conference],
        _ => return None,
    })
}
impl Preset {
    fn name(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Flat => "Flat",
            Self::MicBoost => "Mic Boost",
            Self::Broadcast => "Broadcast",
            Self::Esports => "Esports",
            Self::Conference => "Conference",
            Self::Custom => "Custom",
        }
    }
    fn index(self, pid: u16) -> Result<u8> {
        let i = presets(pid)
            .and_then(|p| p.iter().position(|v| *v == self))
            .context("Unknown microphone preset")?;
        Ok(if fixed_presets(pid) {
            [1, 2, 3, 255][i]
        } else {
            i as u8 + 32
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bank {
    preset: Preset,
    pub gains: Option<[i8; 10]>,
}
impl Bank {
    pub fn name(self) -> &'static str {
        self.preset.name()
    }
    pub fn display(self) -> String {
        let label = self.name();
        match self.gains {
            None => label.into(),
            Some(g) => format!("{label} · {} dB", g.map(|v| v.to_string()).join(" / ")),
        }
    }
    pub fn selection(self) -> Self {
        Self {
            gains: None,
            ..self
        }
    }
    pub fn target(pid: u16, name: &str, gains: [i32; 10]) -> Option<Self> {
        let preset = presets(pid)?.into_iter().find(|p| p.name() == name)?;
        gains.iter().all(|n| n.unsigned_abs() <= 6).then_some(Self {
            preset,
            gains: (!fixed_presets(pid) || preset == Preset::Custom)
                .then_some(gains.map(|v| v as i8)),
        })
    }
}

fn curve(pid: u16, raw: &[u8]) -> Result<[i8; 10]> {
    if fixed_presets(pid) {
        let levels = <[u8; 10]>::try_from(raw)
            .context("Expected 10 microphone gains")?
            .map(|n| n as i8);
        ensure!(
            levels.iter().all(|n| n.unsigned_abs() <= 6),
            "Invalid microphone gain"
        );
        Ok(levels)
    } else {
        decode(raw)
    }
}
fn request(pid: u16, p: &[u8; 90]) -> Result<&[u8]> {
    let n = usize::from(p[5]);
    ensure!(
        supports(pid)
            && p[..5] == [0, 31, 0, 0, 0]
            && p[6] == 24
            && n <= 12
            && p[8 + n..88].iter().all(|v| *v == 0),
        "Invalid microphone EQ header"
    );
    Ok(&p[8..8 + n])
}
pub(crate) fn validate_v4(pid: u16, p: &[u8; 90]) -> Result<()> {
    let data = request(pid, p)?;
    let valid = match (p[7], data) {
        (128, [1, 2, 0]) | (129, [1, 2]) | (0, [1, 2, 0, 32..=35]) => true,
        (1, [1, 2, g @ ..]) => decode(g).is_ok(),
        _ => false,
    };
    ensure!(
        airoha(pid) && valid,
        "Unexpected microphone equalizer request"
    );
    Ok(())
}
pub fn inner(pid: u16, p: &[u8; 90]) -> Result<(u8, Vec<u8>, usize)> {
    let data = request(pid, p)?;
    ensure!(!airoha(pid), "Expected protocolAudio microphone");
    Ok(match (p[7], data) {
        (150, [0]) => (22, vec![], 1),
        (151, g) if g == [0; 10] => (23, vec![], 10),
        (22, [index])
            if presets(pid)
                .is_some_and(|list| list.iter().any(|v| v.index(pid).ok() == Some(*index))) =>
        {
            (150, data.to_vec(), 1)
        }
        (23, g) if curve(pid, g).is_ok() => (151, data.to_vec(), 1),
        _ => bail!("Unexpected microphone equalizer request"),
    })
}
fn active(l: &mut Link) -> Result<Preset> {
    let list = presets(l.pid).context("Unknown microphone")?;
    let d = if airoha(l.pid) {
        l.request(31, 24, 128, 3, &[1, 2, 0])?
    } else {
        l.request(31, 24, 150, 1, &[])?
    };
    let i = match d.as_slice() {
        [1, 2, 0, i] if airoha(l.pid) => *i,
        [i] if !airoha(l.pid) => *i,
        _ => bail!("Expected a microphone preset reply"),
    };
    // The Pro can report its power-on Default even though Synapse offers
    // only the three named presets and Custom. Reading 0 is not a request
    // to write an unconfigured bank.
    if i == 0 && fixed_presets(l.pid) {
        return Ok(Preset::Default);
    }
    list.into_iter()
        .find(|v| v.index(l.pid).ok() == Some(i))
        .with_context(|| format!("Unrecognized microphone preset {i}"))
}
pub fn read(l: &mut Link) -> Result<Bank> {
    let preset = active(l)?;
    if fixed_presets(l.pid) && preset != Preset::Custom {
        return Ok(Bank {
            preset,
            gains: None,
        });
    }
    let gains = if airoha(l.pid) {
        let raw = l.request(31, 24, 129, 2, &[1, 2])?;
        decode(
            raw.strip_prefix(&[1, 2])
                .context("Expected a microphone curve")?,
        )?
    } else {
        curve(l.pid, &l.request(31, 24, 151, 10, &[])?)?
    };
    ensure!(
        active(l)? == preset,
        "Microphone preset changed while reading"
    );
    Ok(Bank {
        preset,
        gains: Some(gains),
    })
}
fn select(l: &mut Link, from: Preset, to: Preset) -> Result<()> {
    let index = to.index(l.pid)?;
    ensure!(active(l)? == from, "Microphone preset changed");
    if airoha(l.pid) {
        l.request(31, 24, 0, 4, &[1, 2, 0, index])?;
    } else {
        l.request(31, 24, 22, 1, &[index])?;
    }
    ensure!(active(l)? == to, "Microphone selection was not confirmed");
    Ok(())
}
pub fn change(l: &mut Link, a: Bank, b: Bank) -> Result<()> {
    b.preset.index(l.pid)?;
    ensure!(
        a != b && (a.preset != b.preset || b.gains.is_some()),
        "No microphone edit"
    );
    if let Some(g) = b.gains {
        ensure!(
            g.iter().all(|n| n.unsigned_abs() <= 6),
            "Invalid microphone gain"
        );
        if fixed_presets(l.pid) {
            ensure!(
                b.preset == Preset::Custom,
                "Select Custom to edit microphone gains"
            );
        } else {
            ensure!(
                a.preset == b.preset,
                "Select the microphone preset before changing its bands"
            );
        }
    }
    ensure!(
        read(l)? == a,
        "Microphone EQ changed. Read the device again."
    );
    if a.preset == b.preset {
        return write_curve(l, b);
    }
    let attempt = select(l, a.preset, b.preset).and_then(|()| {
        if b.gains.is_none() {
            return Ok(());
        }
        let selected = read(l)?;
        ensure!(selected.preset == b.preset, "Microphone preset changed");
        if selected == b {
            Ok(())
        } else {
            write_curve(l, b)
        }
    });
    if let Err(e) = attempt {
        if select(l, b.preset, a.preset).is_ok() && read(l).ok() == Some(a) {
            bail!(
                "{e:#}. Previous microphone preset restored. Check the destination before retrying."
            );
        }
        return Err(e.context("Read the microphone settings again before retrying"));
    }
    Ok(())
}
fn write_curve(l: &mut Link, b: Bank) -> Result<()> {
    let g = b.gains.context("Expected microphone gains")?;
    if airoha(l.pid) {
        let mut data = vec![1, 2];
        data.extend(g.map(encode));
        l.request(31, 24, 1, 12, &data)?;
    } else {
        let payload = if fixed_presets(l.pid) {
            g.map(|v| v as u8)
        } else {
            g.map(encode)
        };
        l.request(31, 24, 23, 10, &payload)?;
    }
    ensure!(
        read(l)? == b,
        "Microphone curve was not confirmed. Read the device again."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::{Control, PRODUCTS},
        link::Transport,
    };
    #[derive(Default)]
    struct Device {
        pid: u16,
        active: u8,
        banks: [[u8; 10]; 5],
        reply: Option<[u8; 90]>,
    }
    impl Transport for Device {
        fn send(&mut self, p: &[u8; 90]) -> Result<()> {
            if airoha(self.pid) {
                validate_v4(self.pid, p)?;
            } else {
                inner(self.pid, p)?;
            }
            let mut ack = *p;
            ack[0] = 2;
            ack[8..].fill(0);
            let bank = &mut self.banks[self.active as usize];
            let response = match (p[7], airoha(self.pid)) {
                (128, true) => vec![1, 2, 0, 32 + self.active],
                (150, false) if fixed_presets(self.pid) => {
                    vec![[1, 2, 3, 255, 0][usize::from(self.active)]]
                }
                (150, false) => vec![32 + self.active],
                (129, true) => [&[1u8, 2][..], bank].concat(),
                (151, false) => bank.to_vec(),
                (0, true) | (22, false) => {
                    let id = p[7 + p[5] as usize];
                    self.active = if fixed_presets(self.pid) {
                        [1, 2, 3, 255].iter().position(|n| *n == id).unwrap() as u8
                    } else {
                        id - 32
                    };
                    vec![]
                }
                (1, true) | (23, false) => {
                    let offset = if airoha(self.pid) { 10 } else { 8 };
                    bank.copy_from_slice(&p[offset..offset + 10]);
                    vec![]
                }
                _ => unreachable!(),
            };
            ack[5] = response.len() as u8;
            ack[8..8 + response.len()].copy_from_slice(&response);
            ack[88] = ack[2..88].iter().fold(0, |a, x| a ^ x);
            self.reply = Some(ack);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.reply.take().unwrap())
        }
    }

    fn setup(pid: u16) -> (crate::equalizer::Editor<'static>, Link) {
        let panel = crate::panels::for_tab(PRODUCTS[&pid].model, Control::MicEq.tab_for(pid))
            .iter()
            .find(|p| p.title == Control::MicEq.label())
            .unwrap();
        let editor = crate::equalizer::Editor::open("Mic", panel, |_| None).unwrap();
        let device = Device {
            pid,
            ..Device::default()
        };
        (
            editor,
            Link {
                pid,
                io: Box::new(device),
            },
        )
    }

    #[test]
    fn a_kraken_can_start_at_default_without_an_unknown_microphone_error() -> Result<()> {
        for pid in [0x567, 0x568] {
            let mut link = Link {
                pid,
                io: Box::new(Device {
                    pid,
                    active: 4,
                    ..Device::default()
                }),
            };
            let old = read(&mut link)?;
            assert_eq!(old.name(), "Default");
            assert_eq!(old.gains, None);
            assert!(Bank::target(pid, "Default", [0; 10]).is_none());
            let new = Bank::target(pid, "Conference", [0; 10]).unwrap();
            change(&mut link, old, new)?;
            assert_eq!(read(&mut link)?, new);
        }
        Ok(())
    }
    #[test]
    fn switching_from_a_fixed_preset_to_custom_writes_only_the_microphone_bank() -> Result<()> {
        for pid in [0x567, 0x568] {
            let p = &PRODUCTS[&pid];
            assert!(
                p.controls.contains(&Control::MicEq) && p.controls.contains(&Control::PlaybackEq)
            );
            let (mut eq, mut l) = setup(pid);
            let old = read(&mut l)?;
            assert_eq!(old.name(), "Mic Boost");
            assert_eq!(old.gains, None);
            assert!(eq.select("", old.name()));
            eq.edit(vec![-3; 10]);
            assert_eq!(eq.title(), "Custom");
            let target = Bank::target(pid, "Custom", [-3; 10]).unwrap();
            change(&mut l, old, target)?;
            assert_eq!(read(&mut l)?, target);
            assert!(curve(pid, &[0x83; 10]).is_err());
            change(&mut l, target, old)?;
            assert_eq!(read(&mut l)?, old);
            change(&mut l, old, target.selection())?;
            assert_eq!(read(&mut l)?, target);
            assert!(
                change(
                    &mut l,
                    target,
                    Bank {
                        preset: Preset::Broadcast,
                        ..target
                    }
                )
                .is_err()
            );
            assert_eq!(read(&mut l)?, target);
        }
        Ok(())
    }
    #[test]
    fn firmware_presets_have_separate_curves_and_the_editor_preserves_their_names() -> Result<()> {
        let mut count = 0;
        for p in PRODUCTS
            .values()
            .filter(|p| supports(p.pid) && !fixed_presets(p.pid))
        {
            count += 1;
            let pid = p.pid;
            assert!(p.controls.contains(&Control::MicEq));
            let (mut eq, mut l) = setup(pid);
            let original = read(&mut l)?;
            assert_eq!(original.name(), "Default");
            assert!(Bank::target(pid, "Custom", [0; 10]).is_none());
            let target = Bank::target(pid, "Broadcast", [-3; 10]).unwrap();
            assert!(change(&mut l, original, target).is_err());
            change(&mut l, original, target.selection())?;
            let switched = read(&mut l)?;
            assert_eq!(switched.gains, Some([0; 10]));
            assert!(change(&mut l, original, target.selection()).is_err());
            change(&mut l, switched, target)?;
            change(&mut l, target, original.selection())?;
            assert_eq!(read(&mut l)?, original);
            change(&mut l, original, switched.selection())?;
            assert_eq!(read(&mut l)?, target);
            for preset in presets(pid).unwrap() {
                assert!(eq.select("", preset.name()));
                eq.edit(vec![-3; 10]);
                assert_eq!(eq.title(), preset.name());
                assert!(Bank::target(pid, preset.name(), [7; 10]).is_none());
            }
        }
        assert_eq!(count, 13);
        Ok(())
    }
}
