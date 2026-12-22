//! rzDevice40 separates playback from microphone EQ by a selector.
//! Two older providers send zero-padded queries, while the Chroma
//! earphones include the preset with their bands. Gains are sign-magnitude.
use super::{Bank, Link, mic::airoha};
use anyhow::{Context, Result, bail, ensure};

pub fn supports(pid: u16) -> bool {
    matches!(
        pid,
        0x592 | 0x593 | 0x5ab | 0x5ad | 0x5b9 | 0xa61 | 0xa64 | 0xa68 | 0xa6c | 0xa81
    )
}
fn speaker(pid: u16) -> bool {
    matches!(pid, 0x5ab | 0x5ad)
}
fn legacy(pid: u16) -> bool {
    matches!(pid, 0x5ab | 0xa81)
}
fn custom(pid: u16) -> u8 {
    if speaker(pid) { 16 } else { 31 }
}
fn editable(pid: u16, index: u8) -> bool {
    airoha(pid) || index == custom(pid)
}
fn valid(pid: u16, index: u8) -> bool {
    if airoha(pid) {
        return index <= 3;
    }
    supports(pid)
        && (matches!(index, 1..=3)
            || index == custom(pid)
            || index == 0 && speaker(pid)
            || index == 4 && pid == 0x5b9)
}
pub(super) fn target(pid: u16, name: &str, gains: [i32; 10], edited: bool) -> Option<Bank> {
    let mut index = match name {
        "Default" => 0,
        "Game" => 1,
        "Music" => 2,
        "Movie" => 3,
        "Voice" => 4,
        "Custom" => custom(pid),
        _ => return None,
    };
    if !valid(pid, index) || gains.iter().any(|g| g.unsigned_abs() > 6) {
        return None;
    }
    if edited && !airoha(pid) {
        index = custom(pid);
    }
    Some(Bank {
        index,
        enabled: None,
        gains: editable(pid, index).then_some(gains.map(|v| v as i8)),
    })
}
pub(super) fn encode(g: i8) -> u8 {
    if g < 0 {
        128 | g.unsigned_abs()
    } else {
        g as u8
    }
}
pub(super) fn decode(raw: &[u8]) -> Result<[i8; 10]> {
    let bytes: [u8; 10] = raw.try_into().context("Expected ten equalizer bands")?;
    ensure!(
        bytes.iter().all(|n| (*n & 127) <= 6),
        "Unexpected equalizer gain"
    );
    Ok(bytes.map(|v| {
        if v & 128 != 0 {
            -((v & 127) as i8)
        } else {
            v as i8
        }
    }))
}
fn query(pid: u16, op: u8) -> Vec<u8> {
    match (op, legacy(pid)) {
        (128, true) => vec![1, 0],
        (129, true) => {
            let mut b = vec![0; 12];
            b[0] = 1;
            b
        }
        (129, false) if pid != 0x5b9 => vec![1, 1],
        _ => vec![1, 1, 0],
    }
}
fn band_args(pid: u16, index: u8, g: [i8; 10]) -> Vec<u8> {
    let mut a = if speaker(pid) || pid == 0x5b9 {
        vec![1, 1, 0, index]
    } else {
        vec![1, 1]
    };
    a.extend(g.map(encode));
    a
}
pub fn validate(pid: u16, p: &[u8; 90]) -> Result<()> {
    let n = usize::from(p[5]);
    ensure!(
        supports(pid)
            && p[..5] == [0, 31, 0, 0, 0]
            && p[6] == 24
            && n <= 14
            && p[8 + n..88].iter().all(|v| *v == 0),
        "Invalid playback equalizer header"
    );
    let ok = match (p[7], &p[8..8 + n]) {
        (op @ (128 | 129), a) => a == query(pid, op),
        (0, [1, 1, 0, i]) => valid(pid, *i) && (pid != 0x5b9 || *i == custom(pid)),
        (1, [1, 1, 0, i, g @ ..]) if speaker(pid) || pid == 0x5b9 => {
            valid(pid, *i)
                && decode(g).is_ok()
                && (*i == custom(pid) || pid == 0x5b9 && g == [0; 10])
        }
        (1, [1, 1, g @ ..]) if !speaker(pid) && pid != 0x5b9 => decode(g).is_ok(),
        _ => false,
    };
    ensure!(ok, "Unsupported playback equalizer command");
    Ok(())
}
trait Io {
    fn pid(&self) -> u16;
    fn call(&mut self, op: u8, data: &[u8]) -> Result<Vec<u8>>;
}
impl Io for Link {
    fn pid(&self) -> u16 {
        self.pid
    }
    fn call(&mut self, op: u8, data: &[u8]) -> Result<Vec<u8>> {
        // In the older GETs only the profile is a selector. Padding is
        // transmitted but is replaced with the speaker ID and report data.
        let args = if op >= 128 && legacy(self.pid) {
            &data[..1]
        } else {
            data
        };
        self.request(31, 24, op, data.len() as u8, args)
    }
}
fn active(io: &mut impl Io) -> Result<u8> {
    let pid = io.pid();
    ensure!(supports(pid), "Unknown playback route");
    let data = io.call(128, &query(pid, 128))?;
    let [1, t, 0, index] = data.as_slice() else {
        bail!("Expected the active playback preset")
    };
    ensure!(
        (*t == 1 || legacy(pid) && *t == 0) && valid(pid, *index),
        "Unexpected equalizer preset or target"
    );
    Ok(*index)
}
fn current(io: &mut impl Io) -> Result<Bank> {
    let pid = io.pid();
    let index = active(io)?;
    let gains = if editable(pid, index) {
        let raw = io.call(129, &query(pid, 129))?;
        let g = match raw.as_slice() {
            [1, 1, 0, i, g @ ..] if pid == 0x5b9 && *i == index => decode(g)?,
            [1, t, g @ ..] if pid != 0x5b9 && (*t == 1 || legacy(pid) && *t == 0) => decode(g)?,
            _ => bail!("Unexpected playback equalizer bank"),
        };
        ensure!(
            active(io)? == index,
            "Equalizer preset changed while reading"
        );
        Some(g)
    } else {
        None
    };
    Ok(Bank {
        index,
        gains,
        enabled: None,
    })
}
fn select(io: &mut impl Io, from: u8, to: u8) -> Result<()> {
    let pid = io.pid();
    ensure!(
        valid(pid, to) && active(io)? == from,
        "Equalizer selection changed"
    );
    if pid == 0x5b9 && to != custom(pid) {
        io.call(1, &band_args(pid, to, [0; 10]))?;
    } else {
        // Requesting the existing Custom bank must never write ten zeroes to it.
        io.call(0, &[1, 1, 0, to])?;
    }
    ensure!(active(io)? == to, "Playback preset was not confirmed");
    Ok(())
}
fn update(io: &mut impl Io, old: Bank, new: Bank) -> Result<()> {
    let pid = io.pid();
    ensure!(
        new != old
            && valid(pid, new.index)
            && new.enabled.is_none()
            && (new.index != old.index || new.gains.is_some()),
        "Invalid playback change"
    );
    if let Some(g) = new.gains {
        ensure!(
            editable(pid, new.index) && g.iter().all(|n| n.unsigned_abs() <= 6),
            "Invalid Custom equalizer bands"
        );
    }
    ensure!(
        current(io)? == old,
        "Playback settings changed. Read the device again."
    );
    let attempt = (|| -> Result<()> {
        if old.index != new.index {
            select(io, old.index, new.index)?;
        }
        if let Some(g) = new.gains {
            let before = if old.index == new.index {
                old
            } else {
                current(io)?
            };
            ensure!(before.index == new.index, "Playback preset changed");
            if before != new {
                io.call(1, &band_args(pid, new.index, g))?;
                ensure!(current(io)? == new, "Playback curve was not confirmed");
            }
        }
        Ok(())
    })();
    if let Err(e) = attempt {
        if old.index != new.index
            && select(io, new.index, old.index).is_ok()
            && current(io).ok() == Some(old)
        {
            bail!("{e:#}. Previous preset restored. Check the destination curve before retrying.");
        }
        return Err(e.context("Refresh the playback equalizer before retrying"));
    }
    Ok(())
}
pub fn read(l: &mut Link) -> Result<Bank> {
    current(l)
}
pub fn change(l: &mut Link, a: Bank, b: Bank) -> Result<()> {
    update(l, a, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{Control, PRODUCTS};
    struct Unit {
        pid: u16,
        i: u8,
        g: [i8; 10],
        writes: Vec<Vec<u8>>,
        ignore: bool,
    }
    impl Io for Unit {
        fn pid(&self) -> u16 {
            self.pid
        }
        fn call(&mut self, op: u8, a: &[u8]) -> Result<Vec<u8>> {
            let mut p = [0; 90];
            p[1] = 31;
            p[5..8].copy_from_slice(&[a.len() as u8, 24, op]);
            p[8..8 + a.len()].copy_from_slice(a);
            validate(self.pid, &p)?;
            match op {
                128 => return Ok(vec![1, 1, 0, self.i]),
                129 => {
                    let mut result = vec![1, 1];
                    if self.pid == 0x5b9 {
                        result.extend([0, self.i]);
                    }
                    result.extend(self.g.map(encode));
                    return Ok(result);
                }
                0 => self.i = a[3],
                1 => {
                    if a.len() == 14 {
                        self.i = a[3];
                    }
                    if editable(self.pid, self.i) && !self.ignore {
                        self.g = decode(&a[a.len() - 10..])?;
                    }
                }
                _ => unreachable!(),
            }
            self.writes.push(a.to_vec());
            Ok(vec![])
        }
    }
    #[test]
    fn airoha_uses_the_speaker_selector_and_edits_one_named_bank() {
        for pid in [0x592, 0x593] {
            let mut io = Unit {
                pid,
                i: 0,
                g: [-5; 10],
                writes: vec![],
                ignore: false,
            };
            let old = current(&mut io).unwrap();
            assert_eq!(old.name(), "Default");
            assert!(old.target(pid, "Custom", [0; 10], false).is_none());
            let game = old.target(pid, "Game", [-4; 10], true).unwrap();
            update(&mut io, old, game.selection()).unwrap();
            let active = current(&mut io).unwrap();
            assert_eq!(active.name(), "Game");
            assert_eq!(active.gains, old.gains);
            update(&mut io, active, game).unwrap();
            assert_eq!(io.writes[0], [1, 1, 0, 1]);
            assert_eq!(io.writes[1][..3], [1, 1, 132]);
            assert_eq!(current(&mut io).unwrap(), game);
        }
    }
    #[test]
    fn playback_switch_and_edit_preserve_the_previous_curve() {
        let mut count = 0;
        for p in PRODUCTS
            .values()
            .filter(|p| supports(p.pid) && !airoha(p.pid))
        {
            count += 1;
            let pid = p.pid;
            assert!(p.controls.contains(&Control::PlaybackEq));
            let tab = Control::PlaybackEq.tab_for(pid);
            assert!(
                crate::panels::for_tab(p.model, tab)
                    .iter()
                    .any(|g| g.title == "Audio Equalizer")
            );
            let mut io = Unit {
                pid,
                i: 1,
                g: [-5; 10],
                writes: vec![],
                ignore: false,
            };
            let old = current(&mut io).unwrap();
            let new = old.target(pid, "Custom", [0; 10], false).unwrap();
            update(&mut io, old, new.selection()).unwrap();
            assert_eq!(io.g, [-5; 10]);
            assert_eq!(io.writes, [vec![1, 1, 0, custom(pid)]]);
            let prior = current(&mut io).unwrap();
            let mut g = [0; 10];
            g[4] = -6;
            g[9] = 3;
            let next = prior.target(pid, "Game", g, true).unwrap();
            update(&mut io, prior, next).unwrap();
            assert_eq!(current(&mut io).unwrap(), next);
            let n = if speaker(pid) || pid == 0x5b9 { 14 } else { 12 };
            assert_eq!(io.writes[1].len(), n);
            assert_eq!(io.writes[1][n - 6], 134);
            assert_eq!(io.writes[1][n - 1], 3);
            assert!(update(&mut io, prior, next).is_err());
            assert!(prior.target(pid, "Game", [7; 10], true).is_none());
            assert_eq!(io.writes.len(), 2);
            update(&mut io, next, old).unwrap();
            assert_eq!(io.writes[2].len(), if pid == 0x5b9 { 14 } else { 4 });
            io.ignore = true;
            assert!(update(&mut io, old, new).is_err());
            assert_eq!(current(&mut io).unwrap(), old);
            assert_eq!(io.g[4], -6);
            assert_eq!(old.target(pid, "Voice", g, false).is_some(), pid == 0x5b9);
            assert_eq!(old.target(pid, "Default", g, false).is_some(), speaker(pid));
        }
        assert_eq!(count, 8);
        assert!(decode(&[255; 10]).is_err());
    }
}
