//! One audio band on Kraken V4 Pro. Fixed presets never rewrite the custom
//! band. The two custom parameters are separate controller operations.
use super::Link;
pub use super::accessory::GAIN;
use anyhow::{Context, Result, bail, ensure};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Profile {
    Controlled,
    Balanced,
    Dynamic,
    Custom { upper: u8, gain: u8 },
    // The V4 X firmware accepts only a profile selector.
    StoredCustom,
}

impl Profile {
    pub const PRESETS: [Self; 3] = [Self::Controlled, Self::Balanced, Self::Dynamic];
    pub fn name(self) -> &'static str {
        match self {
            Self::Controlled => "Controlled",
            Self::Balanced => "Balanced",
            Self::Dynamic => "Dynamic",
            Self::StoredCustom | Self::Custom { .. } => "Custom",
        }
    }
    pub fn display(self) -> String {
        if let Self::Custom { upper, gain } = self {
            format!("Custom · 20–{upper} Hz · {gain}%")
        } else {
            self.name().into()
        }
    }
    pub fn customize(self) -> Self {
        Self::Custom {
            upper: if matches!(self, Self::Controlled | Self::Balanced) {
                110
            } else {
                200
            },
            gain: 100,
        }
    }
    pub(super) fn mode(self) -> u8 {
        match self {
            Self::Controlled => 1,
            Self::Balanced => 2,
            Self::Dynamic => 3,
            Self::StoredCustom | Self::Custom { .. } => 4,
        }
    }
    pub fn valid(self, pid: u16) -> bool {
        matches!(pid, 0x567 | 0x568 | 0x59f)
            && match self {
                Self::StoredCustom => pid == 0x59f,
                Self::Custom { upper, gain } => {
                    pid != 0x59f && (20..=200).contains(&upper) && gain <= 100
                }
                _ => true,
            }
    }
}

fn get(l: &mut Link, cmd: u8) -> Result<u8> {
    let [v] = l.request(31, 22, cmd | 128, 0, &[])?[..] else {
        bail!("Invalid haptic reply")
    };
    Ok(v)
}
pub(super) fn read(l: &mut Link) -> Result<Profile> {
    ensure!(
        matches!(l.pid, 0x567 | 0x568 | 0x59f),
        "No audio band on this device"
    );
    let p = match get(l, 36)? {
        k @ 1..=3 => Profile::PRESETS[usize::from(k - 1)],
        4 if l.pid == 0x59f => Profile::StoredCustom,
        4 => Profile::Custom {
            upper: get(l, 35)?,
            gain: get(l, 12)?,
        },
        _ => bail!("Unknown Audio-to-Haptics profile"),
    };
    ensure!(p.valid(l.pid), "Invalid haptic frequency or gain");
    Ok(p)
}
fn write(l: &mut Link, cmd: u8, v: u8) -> Result<()> {
    l.request(31, 22, cmd, 1, &[v])?;
    Ok(())
}

// Billie T1 exposes a separate Audio-to-Haptics gain. Selecting a profile
// or enabling the overall haptic motors leaves this control untouched.
pub(super) fn gain(l: &mut Link) -> Result<u8> {
    ensure!(matches!(l.pid, 0x567 | 0x568), "No headset haptic gain");
    let pct = get(l, 9)?;
    ensure!(GAIN.contains(&pct), "Unknown audio-to-haptics intensity");
    Ok(pct)
}

pub(super) fn set_gain(l: &mut Link, pct: u8) -> Result<()> {
    ensure!(
        matches!(l.pid, 0x567 | 0x568) && GAIN.contains(&pct),
        "Unsupported audio-to-haptics intensity"
    );
    write(l, 9, pct)
}
/// Select the stored custom band without replacing its cutoff or gain.
/// An uncertain write can be rolled back only when our requested mode is live.
pub(super) fn recall(l: &mut Link, before: Profile, target: u8) -> Result<Profile> {
    ensure!(
        (1..=4).contains(&target) && read(l)? == before,
        "Haptics setting changed"
    );
    if before.mode() == target {
        return Ok(before);
    }
    let result = write(l, 36, target)
        .and_then(|()| read(l))
        .and_then(|value| {
            ensure!(value.mode() == target, "Haptic selection was not confirmed");
            Ok(value)
        });
    if let Err(e) = result {
        if get(l, 36)? == target {
            write(l, 36, before.mode())?;
            ensure!(
                read(l)? == before,
                "Could not confirm the previous haptic preset"
            );
        }
        return Err(e);
    }
    result
}
pub(super) fn change(l: &mut Link, before: Profile, after: Profile) -> Result<()> {
    ensure!(after.valid(l.pid) && before != after, "Invalid audio band");
    ensure!(read(l)? == before, "Haptic profile changed. Refresh first");
    let mut undo = Vec::with_capacity(3);
    let result = (|| -> Result<()> {
        if before.mode() != after.mode() {
            undo.push((36, before.mode(), after.mode()));
            write(l, 36, after.mode())?;
        }
        let mut current = read(l)?;
        ensure!(
            current.mode() == after.mode(),
            "Profile switch not confirmed"
        );
        if let (
            Profile::Custom { upper, gain },
            Profile::Custom {
                upper: want,
                gain: amount,
            },
        ) = (current, after)
        {
            ensure!(
                before.mode() != 4 || before == current,
                "Audio band changed"
            );
            for (cmd, old, new) in [(35, upper, want), (12, gain, amount)] {
                if old == new {
                    continue;
                }
                undo.push((cmd, old, new));
                write(l, cmd, new)?;
                let expected = Profile::Custom {
                    upper: want,
                    gain: if cmd == 35 { gain } else { amount },
                };
                current = read(l)?;
                ensure!(current == expected, "Audio band change not confirmed");
            }
        }
        ensure!(
            current == after,
            "Profile did not match the requested setting"
        );
        Ok(())
    })();
    if let Err(error) = result {
        let restored = (|| -> Result<()> {
            for (cmd, old, new) in undo.into_iter().rev() {
                if cmd != 36 {
                    ensure!(get(l, 36)? == 4, "Profile changed");
                }
                let now = get(l, cmd)?;
                if now == old {
                    continue;
                }
                ensure!(now == new, "Control changed");
                write(l, cmd, old)?;
                ensure!(get(l, cmd)? == old, "Could not restore haptic setting");
            }
            ensure!(read(l)? == before, "Refresh the haptic profile");
            Ok(())
        })();
        if let Err(rollback) = restored {
            bail!("{error}. Check Audio-to-Haptics before retrying. {rollback}");
        }
        return Err(error)
            .context("Audio-to-Haptics could not be applied. Previous settings restored");
    }
    Ok(())
}
