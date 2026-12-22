//! The protocolAudio family numbers its preset groups separately from
//! Valkyrie, and uses ten signed two's-complement gains. Preset selection
//! and band writes are distinct gestures: switching must not overwrite a
//! curve someone previously stored in the destination bank.
pub mod mic;
pub mod order;
pub mod v4;
use super::Link;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

const CUSTOM: u8 = 255;
pub(super) fn supports(pid: u16) -> bool {
    matches!(
        pid,
        0x555 | 0x565 | 0x56e | 0x567 | 0x568 | 0x56b | 0x56c | 0x574 | 0x587 | 0x588
    )
}
pub(super) fn modern(pid: u16) -> bool {
    supports(pid) && pid != 0x555
}
fn has_switch(pid: u16) -> bool {
    matches!(pid, 0x555 | 0x565 | 0x56e | 0x567 | 0x568)
}
fn valid_index(pid: u16, index: u8) -> bool {
    supports(pid)
        && (matches!(index, 7..=9 | CUSTOM) || pid == 0x555 && (250..=254).contains(&index))
}
fn group(index: u8) -> u8 {
    if (250..=254).contains(&index) { 2 } else { 1 }
}
fn editable(pid: u16, index: u8) -> bool {
    valid_index(pid, index)
        && match pid {
            0x555 => index >= 250,
            0x567 | 0x568 => index == CUSTOM,
            _ => true,
        }
}
fn limits(pid: u16) -> u8 {
    match pid {
        0x555 => 5,
        0x56b | 0x56c | 0x565 | 0x56e => 12,
        _ => 6,
    }
}
const PRESETS: [(u8, &str); 9] = [
    (7, "Game"),
    (8, "Music"),
    (9, "Movie"),
    (250, "Apex Legends"),
    (251, "CS:GO"),
    (252, "Valorant"),
    (253, "Fortnite"),
    (254, "Call of Duty"),
    (CUSTOM, "Custom"),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Bank {
    pub index: u8,
    pub gains: Option<[i8; 10]>,
    pub enabled: Option<bool>,
}
impl Bank {
    pub fn name(self) -> &'static str {
        match self.index {
            0 => return "Default",
            1 => return "Game",
            2 => return "Music",
            3 => return "Movie",
            4 => return "Voice",
            16 | 31 => return "Custom",
            _ => {}
        }
        PRESETS
            .iter()
            .find(|(n, _)| *n == self.index)
            .map_or("Unknown", |(_, s)| s)
    }
    pub fn display(self) -> String {
        let status = if self.enabled == Some(false) {
            " · Off"
        } else {
            ""
        };
        if let Some(g) = self.gains {
            format!(
                "{}{} · {} dB",
                self.name(),
                status,
                g.map(|n| n.to_string()).join(" / ")
            )
        } else {
            format!("{}{status}", self.name())
        }
    }
    pub fn selection(self) -> Self {
        Self {
            gains: None,
            ..self
        }
    }
    pub fn target(self, pid: u16, name: &str, gains: [i32; 10], edited: bool) -> Option<Self> {
        if v4::supports(pid) {
            return v4::target(pid, name, gains, edited);
        }
        let mut index = PRESETS.iter().find(|(_, s)| *s == name)?.0;
        if !valid_index(pid, index)
            || gains
                .iter()
                .any(|g| g.unsigned_abs() > u32::from(limits(pid)))
        {
            return None;
        }
        if edited && !editable(pid, index) {
            index = CUSTOM;
        }
        Some(Self {
            index,
            enabled: self.enabled,
            gains: editable(pid, index).then_some(gains.map(|n| n as i8)),
        })
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Op {
    Preset,
    SetPreset(u8),
    Bands,
    SetBands([i8; 10]),
    Group,
    SetGroup(u8),
    Enabled,
    Enable(bool),
}
impl Op {
    fn valid(self, pid: u16) -> bool {
        supports(pid)
            && match self {
                Self::Preset | Self::Bands => true,
                Self::SetPreset(n) => valid_index(pid, n),
                Self::SetBands(g) => g.iter().all(|n| n.unsigned_abs() <= limits(pid)),
                Self::Group | Self::SetGroup(1 | 2) => pid == 0x555,
                Self::SetGroup(_) => false,
                Self::Enabled | Self::Enable(_) => has_switch(pid),
            }
    }
    pub(super) fn command(self, pid: u16) -> Result<(u8, Vec<u8>, usize)> {
        ensure!(self.valid(pid), "Unsupported headset equalizer request");
        use Op::*;
        Ok(match self {
            Preset => (19, vec![], 1),
            SetPreset(i) => (147, vec![i], 1),
            Bands => (21, vec![], 10),
            SetBands(g) => (149, g.map(|n| n as u8).to_vec(), 1),
            Group => (29, vec![], 1),
            SetGroup(n) => (157, vec![n], 1),
            Enabled => (30, vec![], 1),
            Enable(on) => (158, vec![on.into()], 1),
        })
    }
    pub(super) fn packet(pid: u16, p: &[u8; 90]) -> Result<Self> {
        ensure!(
            modern(pid)
                && p[..5] == [0, 31, 0, 0, 0]
                && p[6] == 24
                && p[5] <= 10
                && p[8 + usize::from(p[5])..88].iter().all(|n| *n == 0),
            "Unexpected headset EQ header"
        );
        let op = match (p[7], &p[8..8 + usize::from(p[5])]) {
            (0x93, [0]) => Self::Preset,
            (0x95, [0, 0, 0, 0, 0, 0, 0, 0, 0, 0]) => Self::Bands,
            (0x9e, [0]) => Self::Enabled,
            (19, [i]) => Self::SetPreset(*i),
            (21, b) if b.len() == 10 => Self::SetBands(std::array::from_fn(|i| b[i] as i8)),
            (30, [0 | 1]) => Self::Enable(p[8] == 1),
            _ => bail!("Unknown headset equalizer command"),
        };
        ensure!(op.valid(pid), "Invalid headset equalizer command");
        Ok(op)
    }
}
pub(super) trait Io {
    fn pid(&self) -> u16;
    fn run(&mut self, op: Op) -> Result<Vec<u8>>;
}
impl Io for Link {
    fn pid(&self) -> u16 {
        self.pid
    }
    fn run(&mut self, op: Op) -> Result<Vec<u8>> {
        ensure!(modern(self.pid), "Expected a protocolAudio device");
        let (cmd, args, n) = op.command(self.pid)?;
        self.request(
            31,
            24,
            cmd ^ 128,
            if args.is_empty() {
                n as u8
            } else {
                args.len() as u8
            },
            &args,
        )
    }
}
fn byte(io: &mut impl Io, op: Op) -> Result<u8> {
    match io.run(op)?.as_slice() {
        [v] => Ok(*v),
        _ => bail!("Invalid headset equalizer response"),
    }
}
fn active(io: &mut impl Io) -> Result<u8> {
    let i = byte(io, Op::Preset)?;
    ensure!(
        i == 0 || valid_index(io.pid(), i),
        "Unknown equalizer preset {i}"
    );
    if io.pid() == 0x555 {
        ensure!(
            byte(io, Op::Group)? == group(i),
            "Equalizer group changed. Read again."
        );
    }
    Ok(i)
}
pub(super) fn read(io: &mut impl Io) -> Result<Bank> {
    let pid = io.pid();
    ensure!(supports(pid), "Unsupported equalizer route");
    let index = active(io)?;
    let enabled = if has_switch(pid) {
        Some(match byte(io, Op::Enabled)? {
            0 => false,
            1 => true,
            _ => bail!("Unknown onboard EQ state"),
        })
    } else {
        None
    };
    let gains = if editable(pid, index) {
        let data: [u8; 10] = io
            .run(Op::Bands)?
            .as_slice()
            .try_into()
            .context("Expected ten equalizer bands")?;
        let gains = data.map(|v| v as i8);
        ensure!(Op::SetBands(gains).valid(pid), "Unexpected equalizer gain");
        Some(gains)
    } else {
        None
    };
    ensure!(
        active(io)? == index,
        "Equalizer preset changed. Read again."
    );
    Ok(Bank {
        index,
        gains,
        enabled,
    })
}
fn select(io: &mut impl Io, old: u8, index: u8) -> Result<()> {
    ensure!(
        active(io)? == old && valid_index(io.pid(), index),
        "Equalizer selection changed"
    );
    if group(old) != group(index) {
        io.run(Op::SetGroup(group(index)))?;
        ensure!(
            byte(io, Op::Group)? == group(index),
            "EQ group was not confirmed"
        );
    }
    io.run(Op::SetPreset(index))?;
    ensure!(active(io)? == index, "EQ preset was not confirmed");
    Ok(())
}
pub(super) fn change(io: &mut impl Io, old: Bank, new: Bank) -> Result<()> {
    let pid = io.pid();
    ensure!(
        old != new && supports(pid) && read(io)? == old,
        "Headset equalizer changed. Read again."
    );
    if old.enabled != new.enabled {
        ensure!(
            has_switch(pid) && old.index == new.index && old.gains == new.gains,
            "Change the EQ switch separately"
        );
        io.run(Op::Enable(new.enabled.context("Expected an EQ switch")?))?;
        ensure!(
            read(io)? == new,
            "Onboard equalizer switch was not confirmed"
        );
        return Ok(());
    }
    ensure!(valid_index(pid, new.index), "Invalid equalizer preset");
    if let Some(g) = new.gains {
        ensure!(
            editable(pid, new.index) && Op::SetBands(g).valid(pid),
            "Invalid equalizer gains"
        );
    }
    let attempt = (|| -> Result<()> {
        if old.index != new.index {
            select(io, old.index, new.index)?;
        }
        if new.gains.is_none() {
            ensure!(old.index != new.index, "No EQ preset change");
            return Ok(());
        }
        let before = if old.index == new.index {
            old
        } else {
            read(io)?
        };
        ensure!(
            before.index == new.index && before.enabled == new.enabled,
            "Preset changed. Read the headset again."
        );
        if before == new {
            return Ok(());
        }
        let g = new.gains.unwrap();
        io.run(Op::SetBands(g))?;
        ensure!(
            read(io)? == new,
            "Equalizer curve was not confirmed. Read the headset again."
        );
        Ok(())
    })();
    if let Err(e) = attempt {
        if old.index != new.index
            && valid_index(pid, old.index)
            && active(io).ok() == Some(new.index)
            && select(io, new.index, old.index).is_ok()
            && read(io).ok() == Some(old)
        {
            bail!("{e:#}. Previous preset restored. Check the destination bands before retrying.");
        }
        return Err(e.context("Refresh the headset equalizer before retrying"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fake {
        pid: u16,
        index: u8,
        group: u8,
        gains: [i8; 10],
        enabled: bool,
        ignore: bool,
        sets: Vec<Op>,
    }
    fn fake(pid: u16) -> Fake {
        Fake {
            pid,
            index: 7,
            group: 1,
            gains: [0; 10],
            enabled: true,
            ignore: false,
            sets: vec![],
        }
    }
    impl Io for Fake {
        fn pid(&self) -> u16 {
            self.pid
        }
        fn run(&mut self, op: Op) -> Result<Vec<u8>> {
            op.command(self.pid)?;
            use Op::*;
            match op {
                Preset => return Ok(vec![self.index]),
                Group => return Ok(vec![self.group]),
                Bands => return Ok(self.gains.map(|n| n as u8).to_vec()),
                Enabled => return Ok(vec![self.enabled.into()]),
                SetPreset(i) => self.index = i,
                SetGroup(i) => self.group = i,
                SetBands(g) => {
                    if !self.ignore {
                        self.gains = g
                    }
                }
                Enable(a) => self.enabled = a,
            }
            self.sets.push(op);
            Ok(vec![])
        }
    }
    #[test]
    fn routing_matches_the_eq_cards_and_only_verified_banks_accept_writes() {
        use crate::catalog::{Control, PRODUCTS};
        let mut count = 0;
        for p in PRODUCTS.values().filter(|p| supports(p.pid)) {
            let pid = p.pid;
            count += 1;
            assert!(p.controls.contains(&Control::PlaybackEq), "{pid:04x}");
            let tab = Control::PlaybackEq.tab_for(pid);
            assert!(
                crate::panels::for_tab(p.model, tab)
                    .iter()
                    .any(|g| g.title == "Audio Equalizer"),
                "{pid:04x} {tab}"
            );
            let mut io = fake(pid);
            let old = read(&mut io).unwrap();
            let named = old.target(pid, "Music", [0; 10], false).unwrap();
            change(&mut io, old, named.selection()).unwrap();
            assert_eq!(io.sets, [Op::SetPreset(8)]);
            let old = read(&mut io).unwrap();
            let mut gains = [0; 10];
            gains[8] = -5;
            let adjusted = old.target(pid, "Music", gains, true).unwrap();
            change(&mut io, old, adjusted).unwrap();
            assert_eq!(io.index, if editable(pid, 8) { 8 } else { CUSTOM });
            assert_eq!(read(&mut io).unwrap(), adjusted);
            assert_eq!(io.gains[8], -5);
            io.sets.clear();
            let other = adjusted
                .target(pid, "Movie", [1; 10], false)
                .unwrap()
                .selection();
            io.index = 9;
            assert!(change(&mut io, adjusted, other).is_err());
            assert!(io.sets.is_empty());
            assert!(old.target(pid, "Music", [13; 10], true).is_none());
        }
        assert_eq!(count, 10);
    }
    #[test]
    fn a_switch_cannot_overwrite_the_curve_and_a_failed_custom_edit_restores_the_preset() {
        let mut io = fake(0x567);
        let old = read(&mut io).unwrap();
        let mut off = old;
        off.enabled = Some(false);
        change(&mut io, old, off).unwrap();
        assert_eq!(io.sets, [Op::Enable(false)]);
        let edited = off.target(io.pid, "Game", [4; 10], true).unwrap();
        assert_eq!(edited.index, CUSTOM);
        io.ignore = true;
        assert!(change(&mut io, off, edited).is_err());
        assert_eq!(read(&mut io).unwrap(), off);
        assert_eq!(io.sets.len(), 4);
    }
    #[test]
    fn only_blackshark_v2_pro_changes_the_esports_group() {
        let mut io = fake(0x555);
        let before = read(&mut io).unwrap();
        let valorant = before.target(io.pid, "Valorant", [0; 10], false).unwrap();
        change(&mut io, before, valorant.selection()).unwrap();
        assert_eq!(io.sets, [Op::SetGroup(2), Op::SetPreset(252)]);
        assert_eq!(read(&mut io).unwrap(), valorant);
        assert!(before.target(0x565, "Valorant", [1; 10], false).is_none());
        io.group = 1;
        assert!(read(&mut io).is_err());
    }
}
