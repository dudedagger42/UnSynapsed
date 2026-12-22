//! A screen holds artwork separately from the selected profile. Only edit
//! a previously read, unchanged slot. Activation never uploads a picture.
mod live;
mod visualizer;
use super::{
    Kind, LANGUAGES, Picture, RECEIVER, Setting, Slot,
    port::{Port, Screen},
    upload::Upload,
};
use crate::catalog::Value;
use anyhow::{Context, Result, bail, ensure};
pub use live::Shows;
use std::sync::{
    Arc,
    atomic::{AtomicU16, Ordering},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub slot: Slot,
    id: [u8; 20],
    enabled: Vec<u8>,
}
impl Item {
    pub fn custom(&self) -> bool {
        self.id.iter().any(|&v| v != 0)
    }
    pub fn enabled(&self) -> bool {
        self.enabled
            .get(usize::from(self.slot.index))
            .copied()
            .unwrap_or(1)
            != 0
    }
    pub fn last_enabled(&self) -> bool {
        self.enabled() && self.enabled.iter().filter(|&&n| n == 1).count() == 1
    }
    pub fn matches(&self, art: &Picture) -> bool {
        art.identifier() == self.id
    }
    fn flags(&self, on: bool) -> Result<(u8, Vec<u8>)> {
        let op = flag_command(self.slot.kind).context("This item has no rotation list")?;
        let mut next = self.enabled.clone();
        *next
            .get_mut(usize::from(self.slot.index))
            .context("Missing display flag")? = u8::from(on);
        ensure!(next.contains(&1), "Leave at least one item in rotation.");
        Ok((op, next))
    }
}
fn flag_command(kind: Kind) -> Option<u8> {
    match kind {
        Kind::Animation => Some(20),
        Kind::Image => Some(21),
        _ => None,
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub pid: u16,
    pub language: u8,
    pub active: u8,
    pub item: Option<Item>,
    audio: Option<visualizer::State>,
    pub(super) slides: Option<live::Ids>,
}
impl View {
    pub fn audio(&self) -> Option<Option<super::audio::Settings>> {
        self.audio.map(|v| v.config())
    }
    pub fn has_slides(&self) -> bool {
        self.slides.is_some()
    }
}
#[derive(Clone, Default)]
pub struct Progress(Arc<AtomicU16>);
impl Progress {
    pub fn fraction(&self) -> f32 {
        self.0.load(Ordering::Relaxed) as f32 / 1000.
    }
    fn step(&self, done: u16) {
        self.0.store(done, Ordering::Relaxed);
    }
}
pub enum Edit {
    Audio(super::audio::Program),
    System(super::stats::Program),
    Use {
        banner: super::Banner,
        picture: Option<Picture>,
    },
    Enable(bool),
    Language(u8),
}
pub struct Request {
    pub pid: u16,
    pub slot: Option<Slot>,
    pub edit: Option<(View, Edit)>,
    pub progress: Progress,
    system: bool,
    audio: bool,
}
impl Request {
    pub fn audio(pid: u16) -> Self {
        Self {
            audio: true,
            ..Self::read(pid, None)
        }
    }
    pub fn system(pid: u16) -> Self {
        Self {
            system: true,
            ..Self::read(pid, None)
        }
    }
    pub fn read(pid: u16, slot: Option<Slot>) -> Self {
        Self {
            pid,
            slot,
            system: false,
            audio: false,
            edit: None,
            progress: Progress::default(),
        }
    }
    pub fn change(view: View, action: Edit) -> Self {
        let slot = view.item.as_ref().map(|v| v.slot);
        Self {
            pid: view.pid,
            slot,
            system: view.slides.is_some(),
            audio: view.audio.is_some(),
            edit: Some((view, action)),
            progress: Progress::default(),
        }
    }
    pub fn confirmation(&self) -> String {
        match &self.edit {
            Some((_, Edit::Audio(plan))) => plan.confirmation(),
            Some((_, Edit::System(plan))) => {
                let date = if plan.date() {
                    " Date slides are refreshed at midnight while active."
                } else {
                    ""
                };
                format!(
                    "Replace the three System Info slide backgrounds on this display? They’re shared across profiles. UnSynapsed will update the selected readings while running.{date} Keep the device connected until setup finishes."
                )
            }
            Some((_, Edit::Language(n))) => format!(
                "Replace the display’s menu graphics with {}? This affects all profiles. Keep the device connected until verification finishes.",
                LANGUAGES
                    .get(usize::from(*n))
                    .unwrap_or(&"the selected language")
            ),
            Some((
                _,
                Edit::Use {
                    picture: Some(p), ..
                },
            )) => format!(
                "Replace {} on the display with this {} × {} picture ({} frames) and show it now? All profiles use this slot. You cannot undo the replacement. Keep the device connected until verification finishes.",
                self.slot.map_or_else(|| "this slot".into(), Slot::label),
                p.width,
                p.height,
                p.frames()
            ),
            _ => "Update the selected display item?".into(),
        }
    }
    fn execute(self, port: &mut impl Port) -> Result<View> {
        let before = inspect(port, self.pid, self.slot, self.system, self.audio)?;
        let Some((expected, edit)) = self.edit else {
            return Ok(before);
        };
        ensure!(
            before == expected,
            "The display changed. Read it again before saving."
        );
        let item = || before.item.as_ref().context("Select a display item");
        let mut slides = None;
        let mut title = None;
        match &edit {
            Edit::Audio(plan) => {
                title = Some(visualizer::install(
                    port,
                    self.pid,
                    plan,
                    &before,
                    &self.progress,
                )?)
            }
            Edit::System(plan) => {
                slides = Some(live::install(
                    port,
                    self.pid,
                    plan,
                    &before,
                    &self.progress,
                )?);
            }
            Edit::Language(lang) => {
                ensure!(
                    before.language != *lang,
                    "This language is already on the display."
                );
                let transfer = Upload::language(self.pid, *lang)?;
                if self.pid != RECEIVER && before.language < 2 {
                    port.control(5, 1, &[!before.language])?;
                }
                transfer.send(|p|port.packet(p),|n|self.progress.step(n)).context(
                    "Menu transfer incomplete. Reconnect and retry the same language to restore the menu.")?;
                port.control(5, 1, &[*lang])
                    .context("Menu graphics sent. Could not confirm the selected language.")?;
            }
            Edit::Enable(on) => {
                let (op, flags) = item()?.flags(*on)?;
                port.control(op, flags.len() as u8, &flags)?;
            }
            Edit::Use { banner, picture } => {
                let current = item()?;
                let slot = current.slot;
                let settings = if slot.kind == Kind::Banner && picture.is_none() {
                    // Recalling stored text preserves the device's image and
                    // scrolling parameters, which determine its pixel layout.
                    vec![]
                } else {
                    parameters(self.pid, slot, *banner)?
                };
                if let Some(art) = picture {
                    art.check(self.pid, slot.kind)?;
                    if slot.kind == Kind::Banner {
                        ensure!(
                            banner.valid(art.width, art.height),
                            "Render the banner again at this size."
                        );
                    }
                    if !current.matches(art) {
                        let transfer = Upload::picture(self.pid, slot, art)?;
                        transfer.send(|p| port.packet(p), |n| self.progress.step(n))?;
                    }
                    verify_art(port, slot, art)?;
                }
                if !current.enabled() {
                    let (op, flags) = current.flags(true)?;
                    port.control(op, flags.len() as u8, &flags)?;
                }
                if !settings.is_empty() {
                    port.control(2, settings.len() as u8, &settings)?;
                }
                let active = slot.kind.active();
                activate(port, self.pid, active)?;
            }
        }
        let after = inspect(port, self.pid, self.slot, self.system, self.audio)
            .context("Read the display again before retrying this change.")?;
        let ok = match edit {
            Edit::Audio(plan) => {
                after.active == 5
                    && after
                        .audio
                        .zip(title)
                        .is_some_and(|(a, id)| a.matches(&plan, id))
            }
            Edit::System(_) => after.active == 6 && after.slides == slides,
            Edit::Language(n) => after.language == n,
            Edit::Enable(on) => after.item.as_ref().is_some_and(|v| {
                v.enabled() == on && before.item.as_ref().is_some_and(|old| v.id == old.id)
            }),
            Edit::Use { picture, .. } => after.item.as_ref().is_some_and(|v| {
                v.enabled()
                    && v.slot.kind.active() == after.active
                    && picture.as_ref().map_or_else(
                        || before.item.as_ref().is_some_and(|old| v.id == old.id),
                        |p| v.matches(p),
                    )
            }),
        };
        ensure!(
            ok,
            "The display did not confirm this change. Read it again."
        );
        Ok(after)
    }
}

fn parameters(pid: u16, slot: Slot, banner: super::Banner) -> Result<Vec<u8>> {
    slot.check()?;
    let receiver = pid == RECEIVER;
    let mut payload = vec![slot.kind.active()];
    match slot.kind {
        // The receiver's selector starts at zero. The keyboard uses 1..=N.
        Kind::Animation | Kind::Image => payload.push(slot.index + u8::from(!receiver)),
        Kind::Banner => {
            ensure!(
                banner.direction <= 3 && banner.image.is_none_or(|id| id < 8),
                "Invalid banner configuration"
            );
            payload.extend_from_slice(&[
                u8::from(banner.image.is_some()),
                u8::from(banner.bottom),
                banner.direction,
                banner.image.unwrap_or(0),
            ]);
        }
        Kind::Emote if !receiver => return Ok(vec![]),
        Kind::Emote => (),
    }
    if !receiver {
        payload.resize(7, 0);
    }
    Ok(payload)
}
fn identifier(port: &mut impl Port, slot: Slot) -> Result<[u8; 20]> {
    identifier_at(port, slot.key())
}
fn identifier_at(port: &mut impl Port, key: [u8; 2]) -> Result<[u8; 20]> {
    let data = port.control(143, 22, &key)?;
    ensure!(
        data.len() == 22 && data[..2] == key,
        "Display returned a different slot"
    );
    Ok(data[2..].try_into()?)
}
fn verify_art(port: &mut impl Port, slot: Slot, art: &Picture) -> Result<()> {
    verify_at(port, slot.key(), art)
}
fn verify_at(port: &mut impl Port, key: [u8; 2], art: &Picture) -> Result<()> {
    ensure!(
        identifier_at(port, key)? == art.identifier(),
        "The display did not confirm the new item. It has not been activated."
    );
    let data = port.control(144, 7, &key)?;
    ensure!(
        data.len() == 7 && data[..2] == key && data[2] != 0 && data[3..] == art.sum(),
        "The display did not verify the picture checksum. It has not been activated."
    );
    Ok(())
}
fn activate(port: &mut impl Port, pid: u16, mode: u8) -> Result<()> {
    let width = Setting::Active.width(pid);
    port.control(13, width, &[mode, mode][..usize::from(width)])?;
    Ok(())
}
fn current(port: &mut impl Port, pid: u16) -> Result<u8> {
    let s = Setting::Active;
    let data = port.control(141, s.width(pid), &[])?;
    let Value::Oled(_, active) = s.decode(pid, &data)? else {
        bail!("Missing display state")
    };
    Ok(active)
}
fn inspect(
    port: &mut impl Port,
    pid: u16,
    slot: Option<Slot>,
    system: bool,
    audio: bool,
) -> Result<View> {
    ensure!(super::supported(pid), "No OLED display on this connection");
    let language = match port.control(133, 1, &[])?.as_slice() {
        [v @ 0..=1] => *v,
        [v @ 254..=255] if pid != RECEIVER => *v,
        _ => bail!("Unknown OLED language"),
    };
    let active = current(port, pid)?;
    let slides = if system { Some(live::ids(port)?) } else { None };
    let item = if let Some(slot) = slot {
        slot.check()?;
        let id = identifier(port, slot)?;
        let mut enabled = Vec::new();
        if let Some(op) = flag_command(slot.kind) {
            let count = slot.kind.count();
            let flags = port.control(op | 128, count, &[])?;
            ensure!(
                flags.len() >= usize::from(count),
                "Incomplete rotation list"
            );
            enabled.extend_from_slice(&flags[..usize::from(count)]);
            ensure!(enabled.iter().all(|n| *n <= 1), "Unknown rotation state");
        }
        Some(Item { slot, id, enabled })
    } else {
        None
    };
    Ok(View {
        audio: if audio {
            Some(visualizer::State::read(port, pid)?)
        } else {
            None
        },
        pid,
        language,
        active,
        item,
        slides,
    })
}

#[cfg(test)]
mod tests;
