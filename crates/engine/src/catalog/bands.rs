//! The protocolAudio family numbers its preset groups separately from
//! Valkyrie, and uses ten signed two's-complement gains. Preset selection
//! and band writes are distinct gestures: switching must not overwrite a
//! curve someone previously stored in the destination bank. With Kraken
//! V4 Pro the host also supplies the bands on explicit preset edits.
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
// On 0555 the firmware echoes 1E/9E but it does not bypass the audible
// curve. HyperSpeed does gate the DSP on this bit. Listening tests:
// https://github.com/openrazer/openrazer/pull/2862#issuecomment-5038360561
pub fn audible_switch(pid: u16) -> bool {
    matches!(pid, 0x565 | 0x56e | 0x567 | 0x568)
}

// Billie T1 sends 93 (name) and 95 (signed levels) even for Game, Movie
// and Music. A selector alone may leave the old bands. See Synapse 1383 and
// https://github.com/RGBLizard/razer-kraken-v4-pro-linux/blob/main/captures/B-eq-sound.hid-out.tsv
pub fn host_curves(pid: u16) -> bool {
    matches!(pid, 0x567 | 0x568)
}

// Use the same signed dB table as the editor. Never accept arbitrary
// levels under a factory name, including from a saved profile.
fn factory_curve(pid: u16, index: u8) -> Option<[i8; 10]> {
    if !host_curves(pid) || !matches!(index, 7..=9) {
        return None;
    }
    let (_, title) = PRESETS.iter().find(|(i, _)| *i == index)?;
    let (_, panel) = super::game_audio::equalizer(super::PRODUCTS.get(&pid)?.model)?;
    let (_, curve) = panel
        .equalizer
        .as_ref()?
        .modes
        .iter()
        .flat_map(|mode| &mode.curves)
        .find(|(name, _)| name == title)?;
    let gains: [i32; 10] = curve.as_slice().try_into().ok()?;
    let range = gain_range(pid)?;
    gains
        .iter()
        .all(|n| range.contains(n))
        .then(|| gains.map(|n| n as i8))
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
            0x565 | 0x56e | 0x567 | 0x568 => index == CUSTOM,
            _ => true,
        }
}
pub fn gain_range(pid: u16) -> Option<std::ops::RangeInclusive<i32>> {
    supports(pid).then_some(match pid {
        0x555 => -5..=5,
        0x565 | 0x56e => -9..=6,
        0x56b | 0x56c => -12..=12,
        _ => -6..=6,
    })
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
        if !valid_index(pid, index) {
            return None;
        }
        if edited && !editable(pid, index) {
            index = CUSTOM;
        }
        let range = gain_range(pid)?;
        if editable(pid, index) && !gains.iter().all(|g| range.contains(g)) {
            return None;
        }
        Some(Self {
            index,
            enabled: self.enabled,
            gains: if editable(pid, index) {
                Some(gains.map(|n| n as i8))
            } else if host_curves(pid) {
                Some(factory_curve(pid, index)?)
            } else {
                None
            },
        })
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Op {
    Preset,
    SetPreset(u8),
    Bands,
    SetBands([i8; 10]),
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
                Self::SetBands(g) => gain_range(pid)
                    .is_some_and(|range| g.iter().all(|n| range.contains(&i32::from(*n)))),
                Self::SetGroup(1 | 2) => pid == 0x555,
                Self::SetGroup(_) => false,
                Self::Enabled => audible_switch(pid) || pid == 0x555,
                Self::Enable(_) => audible_switch(pid),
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
    /// Allow a wireless DSP to finish a selection before readback.
    fn settle(&mut self) -> Result<()> {
        Ok(())
    }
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
    // 0555 can answer 0x1D with a constant 1 even for esports. Its actual
    // preset (0x13) identifies the family unambiguously.
    Ok(i)
}
pub(super) fn read(io: &mut impl Io) -> Result<Bank> {
    let pid = io.pid();
    ensure!(supports(pid), "Unsupported equalizer route");
    let index = active(io)?;
    let enabled = if audible_switch(pid) {
        Some(match byte(io, Op::Enabled)? {
            0 => false,
            1 => true,
            _ => bail!("Unknown onboard EQ state"),
        })
    } else {
        None
    };
    let gains = if editable(pid, index) || host_curves(pid) {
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
// Synapse 1365 / AudioMxicDevice, confirmed against the owner's USB
// captures and listening tests in https://github.com/openrazer/openrazer/pull/2862.
// 0x93 selects a preset, 0x9D selects the family. A family transition can
// recall its last preset. Never send curve data until the actual ID is stable.
fn select_once(io: &mut impl Io, index: u8) -> Result<()> {
    let mxic = io.pid() == 0x555;
    if mxic {
        ensure!(byte(io, Op::Enabled)? <= 1, "Unexpected EQ status");
    }
    io.run(Op::SetPreset(index))?;
    if mxic {
        io.run(Op::SetGroup(group(index)))?;
        io.settle()?;
    }
    Ok(())
}

fn select(io: &mut impl Io, old: u8, index: u8) -> Result<()> {
    let pid = io.pid();
    ensure!(
        valid_index(pid, index) && active(io)? == old,
        "Equalizer selection changed"
    );
    let sent = select_once(io, index);
    let actual = active(io)?;
    if actual == index && old != index && pid != 0x555 {
        // A lost ACK on a one-command selector is resolved by readback.
        return Ok(());
    }
    sent?;
    if pid == 0x555
        && group(old) != group(index)
        && actual != index
        && valid_index(pid, actual)
        && group(actual) == group(index)
    {
        ensure!(active(io)? == actual, "Equalizer selection changed");
        select_once(io, index)?;
        ensure!(active(io)? == index, "EQ preset was not confirmed");
    } else {
        ensure!(actual == index, "EQ preset was not confirmed");
    }
    Ok(())
}

fn set_switch(io: &mut impl Io, target: Bank) -> Result<()> {
    let sent = io.run(Op::Enable(target.enabled.context("Expected an EQ switch")?));
    if read(io)? != target {
        sent?;
        bail!("Onboard equalizer switch was not confirmed");
    }
    Ok(())
}

fn curve(io: &mut impl Io, before: Bank, after: Bank) -> Result<()> {
    let gains = after.gains.context("Missing EQ bands")?;
    let mxic = io.pid() == 0x555;
    if mxic {
        select(io, before.index, before.index)?;
        ensure!(read(io)? == before, "Equalizer changed before the edit");
    }
    let sent = io.run(Op::SetBands(gains));
    if mxic {
        io.settle()?;
    }
    if read(io)? != after {
        sent?;
        bail!("Equalizer curve was not confirmed");
    }
    if mxic {
        // A verified 0x95 only updates storage. Latch those bands into
        // the audible DSP with a selector alone, never a second upload.
        select(io, after.index, after.index)?;
        ensure!(read(io)? == after, "Equalizer changed during activation");
    }
    Ok(())
}

pub(super) fn change(io: &mut impl Io, old: Bank, new: Bank) -> Result<()> {
    let pid = io.pid();
    ensure!(
        old != new && supports(pid) && read(io)? == old,
        "Headset equalizer changed. Read again."
    );
    let switch = old.enabled != new.enabled;
    ensure!(
        audible_switch(pid) == new.enabled.is_some(),
        "Invalid EQ switch"
    );
    if switch && old.index == new.index && (new.gains == old.gains || new.gains.is_none()) {
        return set_switch(
            io,
            Bank {
                enabled: new.enabled,
                ..old
            },
        );
    }
    ensure!(
        valid_index(pid, new.index) && (!switch || new.enabled == Some(true)),
        "Invalid equalizer preset or switch"
    );
    if let Some(g) = new.gains {
        ensure!(
            (editable(pid, new.index) || factory_curve(pid, new.index) == Some(g))
                && Op::SetBands(g).valid(pid),
            "Invalid equalizer gains"
        );
    } else {
        ensure!(old.index != new.index, "No EQ preset change");
    }

    // Enable only on a combined edit explicitly requested by the caller.
    // Profile matching and a linked game's selector preserve the switch.
    let start = Bank {
        enabled: new.enabled,
        ..old
    };
    if switch {
        set_switch(io, start)?;
    }
    let mut destination = None;
    let attempt = (|| -> Result<()> {
        // Synapse reselects Custom before a band edit even if it was
        // already active. Linked Games and legacy selectors have no
        // curve and must never trigger an inferred upload. Some hubs
        // load the bands on selection alone. Always check before writing.
        // https://github.com/Sebax95/Razer-Kraken-V4-Pro-Battery-Detector-Linux#protocol
        let apply_curve = host_curves(pid) && new.gains.is_some();
        let selecting = old.index != new.index || apply_curve;
        if selecting {
            select(io, old.index, new.index)?;
        }
        let before = if selecting { read(io)? } else { start };
        ensure!(
            before.index == new.index
                && before.enabled == new.enabled
                && (!apply_curve || before.gains == start.gains || before == new),
            "Preset changed. Read the headset again."
        );
        destination = Some(before);
        if new.gains.is_some() && before != new {
            curve(io, before, new)?;
        }
        Ok(())
    })();
    if let Err(e) = attempt {
        // Only restore a bank that still matches a verified snapshot.
        // A change to another preset or curve belongs to someone else.
        let restore = (|| -> Result<()> {
            let mut live = read(io)?;
            if let Some(before) = destination
                && live == new
                && live != before
            {
                curve(io, live, before)?;
                live = before;
            }
            if destination == Some(live) && live.index != old.index {
                select(io, live.index, old.index)?;
                live = read(io)?;
            }
            ensure!(live == start, "EQ state changed");
            if switch {
                set_switch(io, old)?;
            }
            Ok(())
        })();
        return Err(match restore {
            Ok(()) => e.context("Previous headset EQ confirmed"),
            Err(reason) => e.context(format!(
                "Could not confirm the original EQ ({reason:#}). Read the headset again"
            )),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fake {
        pid: u16,
        index: u8,
        gains: [i8; 10],
        audible: [i8; 10],
        recalled: Option<u8>,
        changed_bands: Option<[i8; 10]>,
        lost_ack: Option<Op>,
        enabled: bool,
        ignore: bool,
        sets: Vec<Op>,
    }
    fn fake(pid: u16) -> Fake {
        Fake {
            pid,
            index: 7,
            gains: [0; 10],
            audible: [0; 10],
            recalled: None,
            changed_bands: None,
            lost_ack: None,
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
                Bands => return Ok(self.gains.map(|n| n as u8).to_vec()),
                Enabled => return Ok(vec![self.enabled.into()]),
                SetPreset(i) => {
                    self.index = self.recalled.take().unwrap_or(i);
                    if let Some(g) = self.changed_bands.take() {
                        self.gains = g;
                    }
                    self.audible = self.gains;
                }
                SetGroup(_) => {}
                SetBands(g) => {
                    if !self.ignore {
                        self.gains = g
                    }
                }
                Enable(a) => self.enabled = a,
            }
            self.sets.push(op);
            if self.lost_ack == Some(op) {
                self.lost_ack = None;
                bail!("Lost response");
            }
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
            if pid == 0x555 {
                assert_eq!(io.sets, [Op::SetPreset(8), Op::SetGroup(1)]);
            } else {
                assert_eq!(io.sets, [Op::SetPreset(8)]);
            }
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
    fn kraken_named_curves_match_synapse_and_keep_the_local_custom_curve() -> Result<()> {
        use crate::{catalog::game_audio, equalizer::Editor};
        use Op::*;
        // B-eq-sound, requests 2773/2813, 11979/12015, 23279/23315.
        let custom = [3, -4, 5, 0, 0, 0, 0, 0, 0, 0];
        for pid in [0x567, 0x568] {
            let mut io = fake(pid);
            io.index = CUSTOM;
            io.gains = custom;
            let (section, panel) = game_audio::equalizer(0x567).unwrap();
            let mut eq = Editor::open(section, panel, |_| None).unwrap();
            assert!(eq.select("Standard", "Custom"));
            eq.edit(custom.map(i32::from).to_vec());
            assert_eq!(eq.title(), "Custom");
            for (name, index, levels) in [
                ("Game", 7, [-4, -1, 1, 2, 3, 3, 3, 3, 3, 2]),
                ("Movie", 9, [5, 5, 0, -2, -2, 1, 4, 5, 4, 2]),
                ("Music", 8, [4, 3, 2, 1, 1, 1, 2, 2, 1, 0]),
                ("Custom", CUSTOM, custom),
            ] {
                let saved = eq.preferences();
                eq = Editor::open(section, panel, |k| saved.get(k)).unwrap();
                assert!(eq.select("Standard", name));
                let before = read(&mut io)?;
                let after = before
                    .target(pid, name, eq.gains().try_into()?, eq.changed())
                    .unwrap();
                assert_eq!(after.gains, Some(levels));
                io.sets.clear();
                io.lost_ack = Some(SetBands(levels));
                change(&mut io, before, after)?;
                assert_eq!(io.sets, [SetPreset(index), SetBands(levels)]);
                assert_eq!(read(&mut io)?, after);
            }
            let before = read(&mut io)?;
            // Local edits can also keep a factory label. They still
            // travel as Custom, without replacing the user's Custom row.
            assert!(eq.select("Standard", "Game"));
            eq.edit(vec![2; 10]);
            let saved = eq.preferences();
            let mut eq = Editor::open(section, panel, |k| saved.get(k)).unwrap();
            assert_eq!(eq.title(), "Game");
            let adjust = before
                .target(pid, eq.title(), eq.gains().try_into()?, eq.changed())
                .unwrap();
            assert!(eq.select("Standard", "Custom"));
            assert_eq!(eq.gains(), custom.map(i32::from));
            io.sets.clear();
            change(&mut io, before, adjust)?;
            assert_eq!(io.sets, [SetPreset(CUSTOM), SetBands([2; 10])]);
        }
        Ok(())
    }
    #[test]
    fn kraken_recalled_levels_need_no_upload_and_links_only_select() -> Result<()> {
        for pid in [0x567, 0x568] {
            let mut io = fake(pid);
            let old = read(&mut io)?;
            let movie = old.target(pid, "Movie", [0; 10], false).unwrap();
            io.changed_bands = movie.gains;
            change(&mut io, old, movie)?;
            assert_eq!(read(&mut io)?, movie);
            // A temporary selector can recall a bank that was edited
            // outside the app. Do not "correct" its levels to defaults.
            io.changed_bands = Some([3; 10]);
            change(&mut io, movie, old.selection())?;
            assert_eq!(io.gains, [3; 10]);
            assert_eq!(io.sets, [Op::SetPreset(9), Op::SetPreset(7)]);
        }
        Ok(())
    }
    #[test]
    fn shared_eq_rejects_mislabeled_levels_and_external_changes() -> Result<()> {
        let mut io = fake(0x568);
        let old = read(&mut io)?;
        let target = old.target(io.pid, "Music", [0; 10], false).unwrap();
        let invalid = Bank {
            gains: Some([4; 10]),
            ..target
        };
        assert!(change(&mut io, old, invalid).is_err());
        assert!(io.sets.is_empty());
        io.changed_bands = Some([2; 10]);
        assert!(change(&mut io, old, target).is_err());
        assert_eq!(io.sets, [Op::SetPreset(8)]);
        assert_eq!(io.gains, [2; 10]);
        Ok(())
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
        assert_eq!(io.sets, [Op::SetPreset(252), Op::SetGroup(2)]);
        assert_eq!(read(&mut io).unwrap(), valorant);
        assert!(before.target(0x565, "Valorant", [1; 10], false).is_none());
        assert_eq!(valorant.enabled, None);
        assert!(Op::Enable(false).command(io.pid).is_err());
    }

    #[test]
    fn blackshark_latches_one_verified_curve_only_after_the_family_change_settles() {
        use Op::*;
        let mut io = fake(0x555);
        io.recalled = Some(250);
        let before = read(&mut io).unwrap();
        let bands = [-4, -3, -2, -1, 0, 1, 2, 3, 4, 5];
        let next = before
            .target(io.pid, "Valorant", bands.map(i32::from), true)
            .unwrap();
        io.lost_ack = Some(SetBands(bands));
        change(&mut io, before, next).unwrap();
        assert_eq!(io.audible, bands);
        assert_eq!(read(&mut io).unwrap(), next);
        assert_eq!(
            io.sets,
            [
                SetPreset(252),
                SetGroup(2),
                SetPreset(252),
                SetGroup(2),
                SetPreset(252),
                SetGroup(2),
                SetBands(bands),
                SetPreset(252),
                SetGroup(2)
            ]
        );
        // An unexpected same-family change cannot authorize a band write.
        io.recalled = Some(254);
        io.sets.clear();
        let target = next.target(io.pid, "CS:GO", [1; 10], true).unwrap();
        assert!(change(&mut io, next, target).is_err());
        assert_eq!(io.sets, [SetPreset(251), SetGroup(2)]);
        assert_eq!(io.gains, bands);
        assert_eq!(io.index, 254);
    }

    #[test]
    fn intentional_eq_edits_can_enable_the_engine_and_restore_on_failure() {
        use Op::*;
        for pid in [0x565, 0x56e, 0x567, 0x568] {
            let mut io = fake(pid);
            io.enabled = false;
            let old = read(&mut io).unwrap();
            assert_eq!(old.gains, host_curves(pid).then_some([0; 10]));
            let mut target = old.target(pid, "Game", [-4; 10], true).unwrap();
            target.enabled = Some(true);
            assert_eq!(target.index, CUSTOM);
            let invalid = Bank {
                gains: Some([100; 10]),
                ..target
            };
            assert!(change(&mut io, old, invalid).is_err());
            assert!(io.sets.is_empty());
            io.ignore = true;
            assert!(change(&mut io, old, target).is_err());
            assert_eq!(read(&mut io).unwrap(), old);
            assert_eq!(
                io.sets,
                [
                    Enable(true),
                    SetPreset(CUSTOM),
                    SetBands([-4; 10]),
                    SetPreset(7),
                    Enable(false)
                ]
            );
            io.ignore = false;
            io.sets.clear();
            io.lost_ack = Some(Enable(true));
            change(&mut io, old, target).unwrap();
            assert_eq!(read(&mut io).unwrap(), target);
            assert_eq!(
                io.sets,
                [Enable(true), SetPreset(CUSTOM), SetBands([-4; 10])]
            );
        }
    }
}
