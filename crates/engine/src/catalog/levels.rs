//! Per-device *system* volume and mute. Separate from onboard settings and
//! from the hardware-only USB microphone path. An edit names one endpoint
//! and one field. Only an explicit default-microphone shortcut resolves
//! the default input. Playback routing requires its own deliberate action.
pub mod outputs;
pub mod rates;
pub mod surround;
use super::{PRODUCTS, Product};
use anyhow::{Context, Result, ensure};

#[cfg(windows)]
use super::microphone::windows::mixer as backend;
#[cfg(target_os = "macos")]
#[path = "levels/macos.rs"]
mod backend;
#[cfg(target_os = "linux")]
#[path = "levels/linux.rs"]
mod backend;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Flow {
    Playback,
    Capture,
}
impl Flow {
    pub fn label(self) -> &'static str {
        match self {
            Self::Playback => "Playback",
            Self::Capture => "Microphone",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub flow: Flow,
    pub tab: &'static str,
    pub group: &'static str,
    pub level: &'static str,
    pub enable_key: Option<&'static str>,
}

// The USB microphone exposes a percentage fader. Its gain readout is
// piecewise linear in decibels with a fixed 4 dB offset. Keep tenths for
// the knots so both directions use the same rounding, including ties.
const GAIN: [(u16, u16); 9] = [
    (0, 40),
    (14, 61),
    (40, 109),
    (60, 160),
    (70, 193),
    (80, 237),
    (84, 258),
    (87, 277),
    (100, 400),
];
fn interpolate(x: u16, inverse: bool) -> u8 {
    let pair = |(p, d)| if inverse { (d, p) } else { (p, d) };
    for window in GAIN.windows(2) {
        let (a, b) = pair(window[0]);
        let (c, d) = pair(window[1]);
        if x <= c {
            let span = c - a;
            let denom = span * if inverse { 1 } else { 10 };
            return ((b * span + (d - b) * (x.max(a) - a) + denom / 2) / denom) as u8;
        }
    }
    if inverse { 100 } else { 40 }
}
pub fn gain_db(percent: u8) -> u8 {
    interpolate(percent.into(), false)
}
pub fn gain_percent(db: u8) -> u8 {
    interpolate(u16::from(db) * 10, true)
}

impl Binding {
    pub fn gain(self) -> bool {
        self.flow == Flow::Capture && self.level == "Gain"
    }
}

pub fn binding(p: &Product, flow: Flow) -> Option<Binding> {
    if p.bluetooth
        || p.variant == "Shared"
        || !matches!(
            p.family,
            "Audio" | "Speaker" | "Earbuds" | "Audio earphones" | "Microphone" | "Chair"
        )
    {
        return None;
    }
    if super::dsp::supported(p.pid) {
        let (level, toggle) = match flow {
            Flow::Capture => ("Gain", "Microphone On"),
            Flow::Playback => ("Headphone Volume", "Headphones On"),
        };
        return Some(Binding {
            flow,
            tab: "EQ",
            group: "Microphone",
            level,
            enable_key: Some(toggle),
        });
    }
    // The TE has two USB render endpoints. Its Volume Level card describes
    // the hardware wheels and has no stored fader. Offer the system channels
    // separately so a Game edit cannot be recalled on Chat (or vice versa).
    if p.pid == super::kraken::INLINE && flow == Flow::Playback {
        return Some(Binding {
            flow,
            tab: "Sound",
            group: "Volume Level",
            level: "Volume",
            enable_key: Some("Enabled"),
        });
    }
    let (tab, group, level) = match flow {
        Flow::Playback if p.model == 0xf1b => ("Sound", "Playback Volume", "Playback Volume"),
        Flow::Playback => ("Sound", "Volume", "Volume"),
        Flow::Capture if super::microphone::supported(p.pid) => return None,
        Flow::Capture if p.model == 0xf1b => ("Sound", "Mic Volume", "Mic Volume"),
        Flow::Capture => ("Mic", "Microphone", "Microphone Volume"),
    };
    let panel = crate::panels::for_tab(p.model, tab)
        .iter()
        .find(|g| g.title == group)?;
    if !panel
        .fields
        .iter()
        .any(|f| f.label == level && f.kind == "range" && f.min == 0 && f.max == 100)
    {
        return None;
    }
    let enabled = panel
        .fields
        .iter()
        .any(|f| f.label == "Enabled" && f.kind == "toggle");
    Some(Binding {
        flow,
        tab,
        group,
        level,
        enable_key: enabled.then_some("Enabled"),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    // Kept in memory only. Never export device instance IDs in a profile.
    pub id: String,
    pub label: String,
    // Preserve per-channel levels (including stereo balance) for stale
    // checks. A rounded UI percentage is insufficient.
    pub levels: Vec<f32>,
    pub muted: Option<bool>,
}
impl Channel {
    pub fn percent(&self) -> Option<u8> {
        if self.levels.is_empty() || self.levels.iter().any(|n| !(0.0..=1.0).contains(n)) {
            return None;
        }
        Some((self.levels.iter().copied().fold(0.0, f32::max) * 100.).round() as u8)
    }
    fn matches(&self, change: Change) -> bool {
        match change {
            Change::Volume(n) => self.percent() == Some(n),
            Change::Mute(m) => self.muted == Some(m),
        }
    }
}

/// A dial detent or button linked to the system's default input. An
/// adjustment must never unmute a muted microphone or enable boost.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MicAction {
    Down,
    Up,
    Toggle,
    ToggleAll,
}
impl MicAction {
    pub const ALL: [Self; 4] = [Self::Up, Self::Down, Self::Toggle, Self::ToggleAll];
    pub fn name(self) -> &'static str {
        match self {
            Self::Down => "Default microphone · Volume down",
            Self::Up => "Default microphone · Volume up",
            Self::Toggle => "Default microphone · Toggle mute",
            Self::ToggleAll => "Default microphone and output · Toggle mute",
        }
    }
    pub fn run(self) -> Result<String> {
        if self == Self::ToggleAll {
            return backend::toggle_both().map(|muted| {
                if muted {
                    "Microphone and output muted".into()
                } else {
                    "Microphone and output unmuted".into()
                }
            });
        }
        let change = backend::microphone(self)?;
        Ok(match change {
            Change::Mute(true) => "Microphone muted".into(),
            Change::Mute(false) => "Microphone unmuted".into(),
            Change::Volume(n) => format!("Microphone · {n}%"),
        })
    }
    pub(super) fn desired(self, level: Option<u8>, mute: Option<bool>) -> Result<Change> {
        match self {
            Self::ToggleAll => anyhow::bail!("Choose both audio endpoints."),
            Self::Toggle => Ok(Change::Mute(
                !mute.context("Microphone mute is unavailable")?,
            )),
            _ => {
                let level = level
                    .filter(|&n| n <= 100)
                    .context("Set microphone volume between 0% and 100% first")?;
                Ok(Change::Volume(if self == Self::Up {
                    (level + 2).min(100)
                } else {
                    level.saturating_sub(2)
                }))
            }
        }
    }
}

/// When the two states disagree, mute both. Only unmute the microphone
/// when *both* endpoints were muted and playback was restored successfully.
pub(super) fn sync_mute(
    input: bool,
    output: bool,
    mut set: impl FnMut(Flow, bool) -> Result<()>,
) -> Result<bool> {
    let mute = !(input && output);
    if mute && !input {
        set(Flow::Capture, true)?;
    }
    if output != mute {
        set(Flow::Playback, mute)?;
    }
    if !mute {
        set(Flow::Capture, false)?;
    }
    Ok(mute)
}
#[test]
fn paired_mute_never_opens_a_mic_on_disagreement_or_output_failure() {
    for initial in [[true, false], [false, true], [false, false], [true, true]] {
        let mut actual = initial;
        let expected = initial != [true, true];
        let muted = sync_mute(initial[0], initial[1], |flow, mute| {
            actual[usize::from(flow == Flow::Playback)] = mute;
            Ok(())
        })
        .unwrap();
        assert_eq!(muted, expected);
        assert_eq!(actual, [expected; 2]);
    }
    assert!(
        sync_mute(true, true, |flow, _| {
            assert_eq!(flow, Flow::Playback);
            anyhow::bail!("speaker disconnected")
        })
        .is_err()
    );
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Volume(u8),
    Mute(bool),
}
#[derive(Clone, Debug)]
pub struct Edit {
    pub before: Channel,
    pub change: Change,
}
impl Edit {
    pub fn verify(&self, current: &Channel) -> Result<()> {
        ensure!(
            current == &self.before && !current.id.is_empty(),
            "Audio endpoint changed. Refresh before editing."
        );
        ensure!(
            match self.change {
                Change::Volume(n) => n <= 100 && current.percent().is_some(),
                Change::Mute(_) => current.muted.is_some(),
            } && !current.matches(self.change),
            "Invalid or unchanged audio setting"
        );
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub pid: u16,
    pub flow: Flow,
    pub edit: Option<Edit>,
}
pub type Channels = Result<Vec<Channel>, String>;
impl Request {
    pub fn run(&self) -> Result<Vec<Channel>> {
        let p = PRODUCTS.get(&self.pid).context("Unknown audio device")?;
        // Headsets with independent USB gain controls still need a capture
        // endpoint picker. This exception is strictly read-only.
        if !(self.edit.is_none() && self.flow == Flow::Capture && surround::voice::supported(p.pid))
        {
            binding(p, self.flow).context("No volume control for this connection")?;
        }
        self.execute(
            || backend::list(self.pid, self.flow),
            |edit| backend::write(self.pid, self.flow, edit),
        )
    }
    fn execute(
        &self,
        mut list: impl FnMut() -> Result<Vec<Channel>>,
        write: impl FnOnce(&Edit) -> Result<()>,
    ) -> Result<Vec<Channel>> {
        let current = list()?;
        ensure!(
            !current.is_empty(),
            "No active {} channel on this USB device.",
            self.flow.label().to_lowercase()
        );
        for (i, c) in current.iter().enumerate() {
            ensure!(
                !c.id.is_empty() && !current[..i].iter().any(|r| r.id == c.id),
                "Ambiguous audio channel"
            );
        }
        let Some(edit) = &self.edit else {
            return Ok(current);
        };
        let find = |c: &&Channel| c.id == edit.before.id;
        edit.verify(
            current
                .iter()
                .find(find)
                .context("Audio channel disconnected")?,
        )?;
        write(edit)?;
        let after = list().context("Audio setting may have changed. Refresh to check.")?;
        ensure!(
            after.iter().filter(find).count() == 1
                && after
                    .iter()
                    .find(find)
                    .is_some_and(|c| c.matches(edit.change)),
            "The audio device reported a different value. Refresh to check."
        );
        Ok(after)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    #[test]
    fn mic_steps_do_not_change_mute_or_add_gain_beyond_the_nominal_range() {
        use MicAction::*;
        assert_eq!(
            Up.desired(Some(99), Some(true)).unwrap(),
            Change::Volume(100)
        );
        assert_eq!(Down.desired(Some(1), None).unwrap(), Change::Volume(0));
        assert!(Down.desired(None, Some(true)).is_err());
        assert!(Up.desired(Some(101), None).is_err());
        assert_eq!(
            Toggle.desired(None, Some(true)).unwrap(),
            Change::Mute(false)
        );
        assert!(Toggle.desired(Some(40), None).is_err());
    }
    #[test]
    fn selected_channel_checked_before_and_after_only_explicit_changes() {
        for pid in [0x057c, super::super::kraken::INLINE] {
            assert!(binding(&PRODUCTS[&pid], Flow::Playback).is_some());
            selected_channel(pid);
        }
    }
    fn selected_channel(pid: u16) {
        let mut game = Channel {
            id: "dev-game".into(),
            label: "Game".into(),
            levels: vec![0.50],
            muted: Some(false),
        };
        let chat = Channel {
            id: "dev-chat".into(),
            label: "Chat".into(),
            levels: vec![0.49],
            muted: Some(false),
        };
        let mut request = Request {
            pid,
            flow: Flow::Playback,
            edit: None,
        };
        assert!(
            request
                .execute(|| Ok(vec![chat.clone(), game.clone()]), |_| panic!())
                .is_ok()
        );
        request.edit = Some(Edit {
            before: game.clone(),
            change: Change::Volume(35),
        });
        let saved = game.clone();
        game.levels[0] = 0.501;
        assert_eq!(game.percent(), saved.percent());
        for readings in [
            vec![game],
            vec![chat.clone()],
            vec![saved.clone(), saved.clone()],
        ] {
            assert!(
                request
                    .execute(|| Ok(readings.clone()), |_| panic!())
                    .is_err()
            );
        }
        let count = Cell::new(0);
        let read = || {
            Ok(vec![
                chat.clone(),
                Channel {
                    levels: vec![if count.get() == 0 { 0.5 } else { 0.35 }],
                    ..saved.clone()
                },
            ])
        };
        assert!(request.execute(read, |_| Ok(())).is_err());
        let result = request
            .execute(read, |edit| {
                assert_eq!(edit.before.id, "dev-game");
                count.set(count.get() + 1);
                Ok(())
            })
            .unwrap();
        assert_eq!(count.get(), 1);
        assert_eq!(result[0], chat);
        assert_eq!(result[1].percent(), Some(35));
        assert!(
            Edit {
                before: saved.clone(),
                change: Change::Volume(101)
            }
            .verify(&saved)
            .is_err()
        );
        assert!(
            Edit {
                before: saved.clone(),
                change: Change::Mute(true)
            }
            .verify(&saved)
            .is_ok()
        );
    }
    #[test]
    fn separate_gain_and_headphone_faders_preserve_the_curve() {
        assert_eq!(
            [0, 14, 40, 50, 60, 70, 80, 84, 87, 100].map(gain_db),
            [4, 6, 11, 13, 16, 19, 24, 26, 28, 40]
        );
        for db in 4..=40 {
            assert_eq!(gain_db(gain_percent(db)), db);
        }
        for p in 1..=100 {
            assert!(gain_db(p) >= gain_db(p - 1));
        }
        for pid in [0x58e, 0x5a6] {
            let p = &PRODUCTS[&pid];
            let input = binding(p, Flow::Capture).unwrap();
            let output = binding(p, Flow::Playback).unwrap();
            assert!(input.gain() && !output.gain());
            assert_ne!(input.enable_key, output.enable_key);
            for b in [input, output] {
                let fields = &crate::panels::for_tab(p.model, b.tab)
                    .iter()
                    .find(|g| g.title == b.group)
                    .unwrap()
                    .fields;
                assert!(
                    fields
                        .iter()
                        .any(|f| f.label == b.level && f.kind == "range")
                );
                assert!(
                    fields
                        .iter()
                        .any(|f| f.label == b.enable_key.unwrap() && f.kind == "toggle")
                );
            }
        }
    }
    #[test]
    fn only_exact_usb_mixer_panels_request_the_matching_direction() {
        let bindings =
            |pid| [Flow::Capture, Flow::Playback].map(|f| binding(&PRODUCTS[&pid], f).is_some());
        assert_eq!(bindings(0x57c), [true, true]);
        assert_eq!(bindings(0x520), [true, true]);
        assert_eq!(bindings(0x548), [false, true]);
        assert_eq!(bindings(0xa7), [false, false]);
    }
}
