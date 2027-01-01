//! Live scene ownership for the room, device pages and linked games.
use super::*;
mod ambient;
pub(super) use ambient::{AmbientEntry, requested_regions};
mod battery;
mod devices;
#[cfg(test)]
pub(super) use ambient::ambient_notice;
#[cfg(test)]
pub(in crate::ui) fn ambient_panel_for_test(ui: &mut Ui) {
    ambient::panel_for_test(ui);
}
pub(super) use ambient::{ambient_rate, screen_region};
mod selection;
mod startup;
use crate::catalog::{
    PRODUCTS,
    scenes::{self, Panel},
    units::Unit,
};
use crate::studio::{Blend, Group, Output, Program};
pub(super) use selection::Choose;
#[cfg(test)]
pub(super) use startup::Scope as StartupScope;
pub(super) use startup::Startup;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};
pub(super) struct StudioMap {
    pub id: Option<u8>,
    pub frames: Result<(), scenes::FrameIssue>,
    pub ports: Option<crate::studio::layout::Layout>,
}

pub(in crate::ui) fn frame_issue(issue: scenes::FrameIssue) -> String {
    match issue {
        scenes::FrameIssue::UnknownLayout => format!("00/86 · {}", tr("Unknown keyboard layout")),
        scenes::FrameIssue::ZonesOnly => tr("Zones").to_owned(),
        scenes::FrameIssue::NoCustomFrame => {
            format!("0F/81 · {} · {}", tr("Custom frame"), tr("Unavailable"))
        }
        scenes::FrameIssue::OtherRegions => {
            format!("0F/80 · {}", tr("Other lighting regions are present"))
        }
        scenes::FrameIssue::NotRgb => format!("0F/80 · {}", tr("RGB region inventory changed")),
        scenes::FrameIssue::Dimensions([x, y]) => format!(
            "0F/80 · {} · {x} × {y}",
            tr("Unexpected lighting dimensions")
        ),
        scenes::FrameIssue::Unverified => {
            tr("Check the lighting layout and live frame support").to_owned()
        }
    }
}

pub(super) fn blend_label(mode: Blend) -> &'static str {
    match mode {
        Blend::Normal => tr("Normal"),
        Blend::Add => tr("Additive"),
        Blend::Multiply => tr("Multiply"),
        Blend::Screen => tr("Screen blend"),
        Blend::Lighten => tr("Lighten"),
        Blend::Darken => tr("Darken"),
    }
}

pub(super) fn output_name(output: Output) -> &'static str {
    match output {
        Output::Mouse | Output::Dock => tr(output.name()),
        Output::Product(model) => PRODUCTS
            .get(&model)
            .filter(|p| p.model == model)
            .map_or(tr("Disconnected device"), |p| p.name),
    }
}

// Same model-keyed product photos as the dashboard. The artwork key
// is never substituted for the verified transport identity used by playback.
fn output_thumbnail(
    ui: &mut Ui,
    photos: &mut photos::Photos,
    artwork: &art::Artwork,
    output: Output,
    size: f32,
) {
    let (bounds, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    output_photo_at(ui, photos, artwork, output, bounds);
}

fn output_photo_at(
    ui: &Ui,
    photos: &mut photos::Photos,
    artwork: &art::Artwork,
    output: Output,
    bounds: Rect,
) {
    let model = match output {
        Output::Mouse => crate::model::WIRED,
        Output::Dock => crate::model::DOCK,
        Output::Product(model) => model,
    };
    if let Some(p) = PRODUCTS.get(&model)
        && !photos.draw(ui, p.model, bounds)
    {
        artwork.device_symbol(ui, p.family, bounds.center(), bounds.width().min(30.));
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Link {
    game: String,
    name: String,
    program: Program,
}
// The next manual Ambient setup cannot restart a stopped game scene or
// invalidate a macro's saved revision. Centers still shape ordinary waves.
fn same_playback(t: &crate::studio::Timeline, program: &Program) -> bool {
    matches!(program, Program::Layers(p)
        if p.ambient.is_none() && p.extents.is_empty()
        && (p.length, p.level, &p.layers, &p.positions) == (t.length, t.level, &t.layers, &t.positions))
}

pub(super) fn saved_playback(t: &crate::studio::Timeline) -> Program {
    let mut playback = t.clone();
    playback.extents.clear();
    playback.ambient = None;
    Program::Layers(playback)
}

/// The lighting has an effect for this device.
fn lights(t: &crate::studio::Timeline, target: Output) -> bool {
    t.layers
        .iter()
        .filter(|l| l.enabled())
        .filter_map(|l| l.on(target))
        .any(|l| l.mask != [u8::MAX].into())
}

pub(super) fn offline_layer(layer: &crate::studio::Layer) -> bool {
    let mut targets = layer.targets().peekable();
    targets.peek().is_some() && targets.all(offline_output)
}

pub(super) fn offline_output(target: Output) -> bool {
    matches!(target, Output::Product(model) if crate::studio::layout::design::preview_only(model))
}

pub(super) fn offline_only(t: &crate::studio::Timeline) -> bool {
    t.layers.iter().filter(|l| l.enabled()).all(offline_layer)
}

/// The user can only give this lighting up, so nothing else replaces it.
const OTHER_LIGHTING: &str = "Another app’s lighting is on this device. Apply in Chroma Studio replaces it. Stop then shows the effect saved on the device, or keeps the last colors if none can be read.";
/// Who started a scene.
#[derive(Clone, Copy, Default, PartialEq)]
enum Origin {
    #[default]
    Other,
    /// The Studio's Apply button.
    Studio,
    /// An edit in the Studio that is sent by itself.
    Edit,
}
/// Who ends a scene.
#[derive(Clone, Copy, Default, PartialEq)]
enum Stopper {
    #[default]
    User,
    /// The game that lit it has ended.
    Game,
    /// The Studio's lighting doesn't cover the device any more.
    Studio,
}
#[derive(Clone)]
struct Run {
    origin: Origin,
    startup: Option<Box<Startup>>,
    title: String,
    targets: BTreeMap<Output, Program>,
    // A model may be visible through multiple connections. A suspended
    // preview belongs to the exact connection on which it was started.
    routes: BTreeMap<Output, (u16, Unit)>,
    game: bool,
    start: Instant,
}
impl Run {
    /// A multi-device run can lose an output without changing token.
    fn scope(&self, token: u64) -> Id {
        self.targets.keys().fold(Id::new(token), |id, t| id.with(t))
    }

    fn single(&self, t: Output) -> Self {
        Self {
            targets: BTreeMap::from([(t, self.targets[&t].clone())]),
            routes: self
                .routes
                .get(&t)
                .map(|&route| (t, route))
                .into_iter()
                .collect(),
            ..self.clone()
        }
    }
}
/// What a device gets once the game that covers it has ended.
#[derive(Clone, Default)]
struct Held {
    /// The Studio's latest lighting, or none to get its own lighting back.
    next: Option<Run>,
    /// Sent by Auto apply. Switching that off drops it.
    edit: bool,
    released: bool,
    /// The first try after the release. The device may not be ready yet.
    tried: Option<Instant>,
    /// The worker has it. Only a start that worked takes it out.
    sent: bool,
    /// How often the worker got it.
    sends: u8,
    /// No other try before this.
    again: Option<Instant>,
}
impl Held {
    fn send(&mut self) {
        self.tried.get_or_insert_with(Instant::now);
        self.sent = true;
        self.sends += 1;
    }
    /// The device didn't take it.
    fn failed(&mut self) {
        self.sent = false;
        self.again = Some(Instant::now() + HELD_PAUSE);
    }
    fn given_up(&self) -> bool {
        self.sends >= HELD_SENDS || self.tried.is_some_and(|at| at.elapsed() >= HELD_RETRY)
    }
}
/// How long a free device can take to get ready for what was held.
const HELD_RETRY: Duration = Duration::from_secs(10);
const HELD_PAUSE: Duration = Duration::from_secs(2);
const HELD_SENDS: u8 = 5;
/// The first wait before a device that couldn't be read is read again. It
/// doubles up to 16 times this.
const PROBE_PAUSE: Duration = Duration::from_secs(15);
enum Pending {
    Start(u64, Run),
    Stop(u64, Option<Output>, Option<Box<Run>>),
    Restart(u64, Output, Id, Box<Run>),
}
#[derive(Default)]
pub(super) struct State {
    ambient: ambient::Controls,
    battery: battery::Resume,
    panels: BTreeMap<u16, (Unit, Result<Panel, String>)>,
    /// Apply was pressed just now. Nothing else may replace another app's
    /// lighting, which nobody can bring back.
    takeover: bool,
    probing: Option<(u16, Unit)>,
    /// When a panel was last read without success, and how often in a row.
    unread: BTreeMap<u16, (Instant, u32)>,
    token: u64,
    current: BTreeMap<u64, Run>,
    /// When the animation on every playing device started, from the worker.
    pub(super) clocks: BTreeMap<Output, (u64, Instant)>,
    /// Scenes that Stop still has to end.
    stopping: BTreeSet<u64>,
    stopper: Stopper,
    /// Devices that get their own lighting back after the next start.
    leaving: BTreeSet<Output>,
    /// The worker left the scene playing, because a game covers it.
    kept: bool,
    /// Auto apply sent the Studio's latest lighting.
    by_itself: bool,
    /// Devices whose lighting the user ended. Only a press lights them again.
    ended: BTreeSet<Output>,
    paused: BTreeMap<Output, Run>,
    /// Edits that the worker kept from a device in a game.
    held: BTreeMap<Output, Held>,
    /// Why the latest edit didn't start on a device.
    refused: BTreeMap<Output, String>,
    pending: Option<Pending>,
    requested: BTreeMap<Output, Link>,
    // Only loading desktop preferences at launch can arm these outputs.
    // A cold start can wait for the saved endpoint. A resume after a game
    // must still see the exact device arrival paused by that game.
    pub(super) startup: BTreeMap<Output, Option<(u16, Unit)>>,
    // A device page asked for this connection's lighting capabilities.
    pub(super) wanted: Option<(u16, Unit)>,
    picker: Option<devices::Picker>,
    revision: u64,
}
impl State {
    pub(super) fn timelines_changed(&mut self) {
        self.picker = None;
        self.revision = self.revision.wrapping_add(1);
    }
    #[cfg(test)]
    pub(in crate::ui) fn test_panel(&mut self, pid: u16, unit: Unit, panel: Panel) {
        self.panels.insert(pid, (unit, Ok(panel)));
    }
    #[cfg(test)]
    pub(in crate::ui) fn test_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(in crate::ui) fn ambient_preview_open(&self) -> bool {
        self.ambient.preview_open()
    }

    /// A click may replace or stop only the playback that was visible
    /// when the pointer went down. Keep sliders on their stable IDs.
    pub(in crate::ui) fn playback_scope(&self) -> Id {
        self.current
            .iter()
            .fold(Id::new(self.token), |scope, (&token, run)| {
                scope.with(run.scope(token))
            })
    }
    /// A handoff gives up the old receipt without sending Stop or restoring
    /// colors. A synchronized scene may still own its other outputs.
    pub(super) fn relinquish(&mut self, excluded: &BTreeSet<String>) {
        self.relinquish_routes(|&(_, u)| !excluded.contains(&u.folder()));
    }
    pub(super) fn relinquish_endpoint(&mut self, pid: u16, unit: Unit) {
        self.relinquish_routes(|&route| route != (pid, unit));
    }
    fn relinquish_routes(&mut self, allowed: impl Fn(&(u16, Unit)) -> bool) {
        let prune = |run: &mut Run| {
            run.routes.retain(|_, route| allowed(route));
            run.targets.retain(|out, _| run.routes.contains_key(out));
            !run.targets.is_empty()
        };
        self.current.retain(|_, run| prune(run));
        self.paused.retain(|_, run| prune(run));
        self.held
            .retain(|_, held| held.next.as_mut().is_none_or(prune));
        match &mut self.pending {
            Some(Pending::Start(_, run)) => {
                prune(run);
            }
            Some(Pending::Stop(_, _, resume)) => {
                resume.take_if(|run| !prune(run));
            }
            Some(Pending::Restart(_, _, _, run)) => {
                prune(run);
            }
            None => {}
        }
        // A delayed panel probe or a stale picker cannot authorize playback.
        self.panels.retain(|&pid, (u, _)| allowed(&(pid, *u)));
        self.wanted.take_if(|r| !allowed(r));
        self.picker = None;
    }

    fn running(&self, t: Output) -> Option<(u64, &Run)> {
        self.current
            .iter()
            .find(|(_, run)| run.targets.contains_key(&t))
            .map(|(&id, run)| (id, run))
    }
    /// Games and rules kept the other devices of an automatic start or stop.
    /// The worker doesn't come back to the ones in `failed`.
    fn trim(&mut self, token: u64, left: &BTreeSet<Output>, failed: &BTreeMap<Output, String>) {
        let mut refused = |t: Output, mut new: Held| match self.held.get_mut(&t) {
            Some(held) if held.sent && failed.contains_key(&t) => held.failed(),
            Some(held) if held.sent => {
                held.sent = false;
                held.released = false;
                held.tried = None;
            }
            _ => {
                if failed.contains_key(&t) {
                    // Nobody reports it as free, so it's tried again from here.
                    new.released = true;
                    new.send();
                    new.failed();
                }
                self.held.insert(t, new);
            }
        };
        match &mut self.pending {
            Some(Pending::Start(id, run)) if *id == token => {
                for &t in run.targets.keys().filter(|t| !left.contains(t)) {
                    let next = Some(run.single(t));
                    let held = Held {
                        next,
                        edit: run.origin == Origin::Edit,
                        ..Held::default()
                    };
                    refused(t, held);
                }
                run.targets.retain(|t, _| left.contains(t));
                run.routes.retain(|t, _| left.contains(t));
            }
            Some(Pending::Stop(id, Some(t), _)) if *id == token => {
                self.kept = !left.contains(t);
                if self.kept {
                    let held = Held {
                        edit: self.by_itself,
                        ..Held::default()
                    };
                    refused(*t, held);
                }
            }
            _ => {}
        }
    }
    /// The game that covered these devices has ended.
    pub(super) fn release(&mut self, free: &BTreeSet<Output>) {
        for (_, held) in self.held.iter_mut().filter(|(t, _)| free.contains(t)) {
            held.released = true;
        }
    }
    /// Devices that the Studio lit and its lighting doesn't cover any more.
    fn uncovered(&self, covers: impl Fn(Output) -> bool) -> BTreeSet<Output> {
        self.current
            .values()
            .chain(self.paused.values())
            .filter(|run| run.origin != Origin::Other && !run.game)
            .flat_map(|run| run.targets.keys().copied())
            .filter(|&t| !covers(t))
            .collect()
    }
    pub(super) fn tokens(&mut self, tokens: &BTreeMap<Output, u64>) {
        for (id, run) in self.current.iter().filter(|(_, run)| run.game) {
            for t in run.targets.keys().filter(|t| tokens.get(t) != Some(id)) {
                // What follows the game may have ended its scene already.
                if self.held.get(t).is_some_and(|held| held.sends == 0) {
                    self.held.remove(t);
                }
            }
        }
        self.current.retain(|&id, r| {
            r.targets.retain(|t, _| tokens.get(t) == Some(&id));
            !r.targets.is_empty()
        });
        let current = &self.current;
        self.paused.retain(|t, _| {
            current
                .values()
                .any(|r| r.game && r.targets.contains_key(t))
        });
    }
    fn started(&mut self, id: u64, mut run: Run) {
        if run.origin == Origin::Edit {
            run.origin = Origin::Studio;
        }
        if !run.game && run.startup.is_none() {
            self.ended.retain(|t| !run.targets.contains_key(t));
        }
        for &t in run.targets.keys() {
            self.refused.remove(&t);
            if run.game {
                if let Some(held) = self.held.get_mut(&t) {
                    // It waits for the end of this game now.
                    *held = Held {
                        next: held.next.take(),
                        edit: held.edit,
                        ..Held::default()
                    };
                }
                if let Some((_, old)) = self.running(t)
                    && !old.game
                    // Capture always requires an explicit Start Ambient.
                    && !matches!(&old.targets[&t], Program::Layers(timeline)
                        if timeline.layers.iter().any(|l| l.quick.is_some_and(|q| q.screen.is_some())))
                {
                    self.paused.insert(t, old.single(t));
                }
            } else {
                self.paused.remove(&t);
                self.held.remove(&t);
            }
            self.current.retain(|_, r| {
                r.targets.remove(&t);
                !r.targets.is_empty()
            });
        }
        self.current.insert(id, run);
    }
    fn stopped(&mut self, id: u64, only: Option<Output>) {
        if let Some(run) = self.current.get_mut(&id) {
            run.targets.retain(|t, _| {
                if only.is_none_or(|one| one == *t) {
                    self.paused.remove(t);
                    self.held.remove(t);
                    false
                } else {
                    true
                }
            });
            if run.targets.is_empty() {
                self.current.remove(&id);
            }
        }
    }
    pub(super) fn disconnected(&mut self, pid: u16) {
        self.battery.disconnected(pid);
        self.panels.remove(&pid);
        self.unread.remove(&pid);
        if let Some(p) = PRODUCTS.get(&pid) {
            self.refused.remove(&Output::Product(p.model));
            self.forget(Output::Product(p.model), pid);
        }
    }
    fn forget(&mut self, target: Output, pid: u16) {
        if let Some((id, run)) = self.running(target) {
            if run
                .routes
                .get(&target)
                .is_some_and(|&(owner, _)| owner != pid)
            {
                return;
            }
            self.stopped(id, Some(target));
        }
        self.requested.remove(&target);
        self.paused.remove(&target);
        self.held.remove(&target);
    }
    pub(super) fn refresh_panel(&mut self, pid: u16) {
        self.panels.remove(&pid);
    }
    /// A device that couldn't be read may have been asleep.
    fn read_again(&self, pid: u16, held: bool) -> bool {
        (self.foreign(pid) || matches!(self.panels.get(&pid), Some((_, Err(_)))))
            && self.unread.get(&pid).is_some_and(|&(at, failures)| {
                let pause = PROBE_PAUSE * 2_u32.pow(failures.saturating_sub(1).min(4));
                at.elapsed() >= if held { HELD_PAUSE } else { pause }
            })
    }
    pub(super) fn check_panel_slot(&mut self, pid: u16, slot: Option<&Slot>) {
        // The first explicit controls read can confirm an earlier Studio
        // probe. Keep it while the slot and its identity are unchanged.
        if let Some((_, Ok(panel))) = self.panels.get(&pid)
            && panel.slot().is_some()
            && panel.slot() != slot
        {
            self.refresh_panel(pid);
        }
    }
    /// The device shows another app's lighting, and none of our scenes.
    fn foreign(&self, pid: u16) -> bool {
        let playing = PRODUCTS
            .get(&pid)
            .is_some_and(|p| self.running(Output::Product(p.model)).is_some());
        !playing && matches!(self.panels.get(&pid), Some((_, Ok(panel))) if panel.foreign())
    }
    pub(super) fn show_panel_error(&mut self, ui: &mut Ui, pid: u16) -> bool {
        let reason = match self.panels.get(&pid) {
            Some((_, Err(reason))) => reason.as_str(),
            _ if self.foreign(pid) => OTHER_LIGHTING,
            _ => return false,
        };
        caption(ui, notice(reason));
        if command(ui, tr("Check lighting again")).clicked() {
            self.refresh_panel(pid);
        }
        true
    }
    pub(super) fn retry(&mut self) {
        self.panels.retain(|_, (_, p)| p.is_ok());
        self.forget_foreign();
    }
    /// Read the devices again that showed another app's lighting, except where
    /// our own scene took its place.
    fn forget_foreign(&mut self) {
        let current = &self.current;
        self.panels.retain(|pid, (_, p)| {
            !p.as_ref().is_ok_and(Panel::foreign)
                || PRODUCTS.get(pid).is_some_and(|p| {
                    let out = Output::Product(p.model);
                    current.values().any(|run| run.targets.contains_key(&out))
                })
        });
    }
    // A manual preview can replace an unreadable startup effect. Clear
    // only its failed probe. A fresh read still has to verify every zone.
    pub(super) fn preview_succeeded(&mut self, pid: u16) {
        if self.foreign(pid) || matches!(self.panels.get(&pid), Some((_, Err(_)))) {
            self.panels.remove(&pid);
        }
    }
    pub(super) fn panel_status(&mut self, ui: &mut Ui) {
        self.panels.retain(|pid, (_, panel)| {
            if let Err(reason) = panel
                && let Some(p) = PRODUCTS.get(pid)
            {
                return !ui
                    .horizontal_wrapped(|ui| {
                        caption(ui, format!("{} · {}", p.name, notice(&*reason)));
                        command(ui, tr("Check lighting again")).clicked()
                    })
                    .inner;
            }
            true
        });
    }
    pub(super) fn has_game_links(&self) -> bool {
        !self.requested.is_empty() || self.current.values().any(|s| s.game)
    }
    pub(super) fn switching(&mut self, model: u16, pid: u16) {
        // select_existing stops both dedicated previews. The catalog
        // worker only releases the panel on the switching connection.
        if model == WIRED {
            self.forget(Output::Mouse, pid);
            self.forget(Output::Dock, pid);
        } else {
            self.refresh_panel(pid);
            self.forget(Output::Product(model), pid);
        }
    }
    fn retiring(&self, wanted: &BTreeMap<Output, Link>) -> Option<(Output, u64)> {
        // A failed replacement can leave the old token running. Only
        // release it after attempting the new link, never a manual scene.
        for (&id, run) in &self.current {
            if run.game {
                for (&target, program) in &run.targets {
                    if wanted.get(&target).is_none_or(|link| {
                        self.requested.get(&target) == Some(link) && &link.program != program
                    }) {
                        return Some((target, id));
                    }
                }
            }
        }
        None
    }
}
impl App {
    pub(super) fn poll_panels(&mut self, ctx: &Context) {
        if self.closing
            || self.stopped
            || self.welcome.is_some()
            || self.recorder.is_some()
            || !self.scene_ready()
            || self.scan.is_some()
            || self.product.memory_busy()
            || ctx.input(|i| i.pointer.primary_down())
        {
            return;
        }
        let editing = matches!(
            self.page,
            Screen::GamerRoom
                | Screen::LightingScenes
                | Screen::LightingSettings
                | Screen::Shortcuts
                | Screen::Games
                | Screen::LinkedDevices
        ) || self.desk.games_open;
        let wanted = self.studio.wanted.take();
        for &pid in &self.hardware.connected {
            let Some(product) = PRODUCTS.get(&pid) else {
                continue;
            };
            // Leave a deliberately selected receiver accessible.
            if self.hardware.receiver_beside_cable(pid)
                && self.hardware.profile_connection(product.model) != Some(pid)
            {
                self.studio.panels.remove(&pid);
                continue;
            }
            let Some(unit) = self.hardware.arrival(pid) else {
                continue;
            };
            if self
                .studio
                .panels
                .get(&pid)
                .is_some_and(|(old, _)| *old != unit)
            {
                self.studio.refresh_panel(pid);
                self.studio.unread.remove(&pid);
            }
            let output = Output::Product(product.model);
            let held = self.studio.held.get(&output).is_some_and(|h| h.released);
            let resume = self.battery_due(pid);
            if self.studio.panels.contains_key(&pid) {
                if let Some((unit, name)) = resume {
                    self.resume_battery(unit, name);
                    return;
                }
                if !self.studio.read_again(pid, held) {
                    continue;
                }
            }
            if !scenes::candidate(pid) || !self.hardware.allows_lighting(pid) {
                continue;
            }
            let accessory = self.page == Screen::Product
                && self.product.opened(pid)
                && (wanted == Some((pid, unit))
                    || crate::studio::quick::handles(pid)
                    || scenes::dock::supported(pid));
            if !editing
                && !accessory
                && !held
                && resume.is_none()
                && !self.game_links().values().any(|r| {
                    !r.removed
                        && (r.scenes.contains_key(&output)
                            || r.profile_lighting.contains_key(&output))
                })
                && !self.global_links().iter().any(|l| l.uses_output(output))
                && !self.startup_panel_due(ctx, output, pid, unit)
            {
                continue;
            }
            if self.playback.get(&pid).is_some_and(|s| s.blocks_inspect()) {
                continue;
            }
            self.send(Job::Panel(pid));
            if self.pending.is_some() {
                self.studio.probing = Some((pid, unit));
            }
            return;
        }
    }
    pub(super) fn panel_result(&mut self, pid: u16, r: Result<Panel, String>) {
        // An aborted probe can arrive after the inventory for a replacement.
        // Do not cache that failure against the new connection.
        if let Some((device, unit)) = self.studio.probing.take()
            && device == pid
            && self.hardware.arrival(pid) == Some(unit)
            && self.hardware.connected.contains(&pid)
        {
            // The other app may end soon. Look again like after an error.
            if r.as_ref().is_ok_and(|panel| !panel.foreign()) {
                self.studio.unread.remove(&pid);
            } else {
                let last = self.studio.unread.get(&pid).map_or(0, |&(_, n)| n);
                self.studio.unread.insert(pid, (Instant::now(), last + 1));
            }
            self.studio.panels.insert(pid, (unit, r));
        }
    }
    pub(super) fn prepared_panel(&self, model: u16) -> Option<Panel> {
        let prefs = self
            .library
            .products
            .get(&model)
            .and_then(|s| s.preferences.get(&s.selected));
        Some(self.panel(model)?.clone().with_cables(prefs))
    }
    pub(super) fn studio_map(&self, t: Output) -> Option<StudioMap> {
        match t {
            Output::Product(model) => {
                let panel = self.prepared_panel(model)?;
                Some(StudioMap {
                    id: panel.lighting_map().map(|(id, _)| id),
                    frames: panel.frame_check(),
                    ports: panel.port_map(),
                })
            }
            Output::Mouse | Output::Dock => Some(StudioMap {
                id: Some(0),
                frames: Err(scenes::FrameIssue::ZonesOnly),
                ports: None,
            }),
        }
    }
    fn panel(&self, model: u16) -> Option<&Panel> {
        let pid = self.hardware.profile_connection(model)?;
        let (unit, result) = self.studio.panels.get(&pid)?;
        result.as_ref().ok().filter(|panel| {
            panel.pid == pid
                && self.hardware.allows_lighting(pid)
                && self.hardware.allows_lighting(unit.pid)
                && self.hardware.arrival(pid).as_ref() == Some(unit)
        })
    }
    pub(super) fn studio_zones(&self) -> BTreeMap<Output, Vec<(u8, &'static str)>> {
        let mut zones = BTreeMap::new();
        if self.has_profile_target(Target::Mouse) {
            zones.insert(Output::Mouse, route(self.pid).model.zones.to_vec());
        }
        if self.has_profile_target(Target::Dock) {
            zones.insert(Output::Dock, vec![(DOCK_ZONE, "Dock")]);
        }
        for t in self.scene_outputs() {
            if let Output::Product(model) = t
                && let Some(panel) = self.panel(model)
            {
                zones.insert(t, panel.labels().collect());
            }
        }
        zones
    }
    pub(super) fn scene_outputs(&self) -> BTreeSet<Output> {
        let mut list = BTreeSet::from([Output::Mouse, Output::Dock]);
        for &pid in self.studio.panels.keys() {
            if let Some(p) = PRODUCTS.get(&pid)
                && self.panel(p.model).is_some()
            {
                list.insert(Output::Product(p.model));
            }
        }
        list
    }
    pub(super) fn room_scenes(&self) -> BTreeMap<String, Program> {
        let mut v = BTreeMap::new();
        for (name, light) in self.saved_scenes() {
            v.insert(name.clone(), Program::Preset(*light));
        }
        for (name, t) in self.timelines() {
            // Room shortcuts and stand actions store a name even with no
            // device attached. Only offer timelines with a live destination.
            if !offline_only(t) {
                v.insert(name.clone(), saved_playback(t));
            }
        }
        v
    }
    pub(super) fn lighting_profile(&self, target: Output, name: &str) -> Option<Program> {
        if self.output_paused(target) {
            return None;
        }
        let program = if let Output::Product(model) = target {
            // A linked profile names a model, not the editor's last tab.
            // Don't move its lighting between two simultaneous connections.
            let mut routes = self.hardware.connected.iter().filter(|&pid| {
                PRODUCTS
                    .get(pid)
                    .is_some_and(|p| p.model == model && !p.dedicated() && p.variant != "Shared")
            });
            let panel = self.panel(model)?;
            let pid = routes.next()?;
            if routes.next().is_some() || panel.pid != *pid {
                return None;
            }
            panel.profile(self.library.products.get(&model)?, name)?
        } else {
            let device = target.dedicated()?;
            let profile = self.linked_profile(device, name)?;
            let zones = profile
                .lights
                .iter()
                .filter(|&(&id, _)| (id == DOCK_ZONE) == (target == Output::Dock))
                .map(|(&id, &light)| (id, light))
                .collect();
            Program::Zones(zones)
        };
        self.scene_supported(&program, target).then_some(program)
    }
    pub(super) fn scene_ready(&self) -> bool {
        !self.closing
            && !self.stopped
            && self.pending.is_none()
            && !self.switching_busy()
            && self.studio.pending.is_none()
            && !self.writes.in_progress()
            && !self.pair.busy()
            && self.onboard.is_none()
            && self.confirmation.is_none()
    }
    pub(super) fn start_scene(
        &mut self,
        title: String,
        targets: BTreeMap<Output, Program>,
        game: bool,
    ) {
        self.play_scene(Run {
            origin: Origin::default(),
            startup: None,
            title,
            targets,
            routes: BTreeMap::new(),
            game,
            start: Instant::now(),
        });
    }
    /// Play the Studio's lighting. The devices in `leaving` get their own
    /// lighting back. An edit that is sent by itself leaves games, rules and
    /// everything the user stopped alone.
    pub(super) fn play_studio(
        &mut self,
        title: String,
        program: &Program,
        targets: Vec<Output>,
        leaving: BTreeSet<Output>,
        by_itself: bool,
    ) {
        if !self.scene_ready() {
            return;
        }
        if !by_itself {
            self.studio.ended.clear();
        }
        self.studio.held.clear();
        self.studio.refused.clear();
        self.studio.by_itself = by_itself;
        if by_itself {
            self.play_after_games(&title, program, &leaving);
        } else {
            self.studio
                .paused
                .retain(|t, run| run.origin == Origin::Other || !leaving.contains(t));
        }
        self.studio.leaving = leaving;
        self.studio.takeover = !by_itself;
        if targets.is_empty() {
            self.stop_next_scene();
            self.studio.takeover = false;
            return;
        }
        self.play_scene(Run {
            origin: if by_itself {
                Origin::Edit
            } else {
                Origin::Studio
            },
            startup: None,
            title,
            targets: targets.into_iter().map(|t| (t, program.clone())).collect(),
            routes: BTreeMap::new(),
            game: false,
            start: Instant::now(),
        });
        self.studio.takeover = false;
        if self.studio.pending.is_none() {
            self.studio.leaving.clear();
        }
    }
    /// A game's own scene keeps its devices. When it ends, they get this edit
    /// and not the lighting from before, unless Auto apply is off by then.
    fn play_after_games(&mut self, title: &str, program: &Program, leaving: &BTreeSet<Output>) {
        for &t in leaving {
            if self.studio.running(t).is_some_and(|(_, run)| run.game) {
                let held = Held {
                    edit: true,
                    ..Held::default()
                };
                self.studio.held.insert(t, held);
            }
        }
        for t in self.playable_outputs(program) {
            if let Some(route) = self.scene_route(t)
                && !leaving.contains(&t)
                && !self.studio.ended.contains(&t)
                && self.studio.running(t).is_some_and(|(_, run)| run.game)
            {
                let next = Run {
                    origin: Origin::Edit,
                    startup: None,
                    title: title.to_owned(),
                    targets: [(t, program.clone())].into(),
                    routes: [(t, route)].into(),
                    game: false,
                    start: Instant::now(),
                };
                let held = Held {
                    next: Some(next),
                    edit: true,
                    ..Held::default()
                };
                self.studio.held.insert(t, held);
            }
        }
    }
    /// With Auto apply off, its waiting edits never light a device.
    pub(super) fn forget_held_edits(&mut self) {
        if !self.auto_applies() {
            self.studio.held.retain(|_, held| !held.edit);
            self.studio
                .refused
                .retain(|_, why| why == scenes::KEEPS_WAVE);
        }
    }
    /// The worker's answer to a change that skips some devices.
    pub(super) fn scene_reached(
        &mut self,
        token: u64,
        left: &BTreeSet<Output>,
        failed: &BTreeMap<Output, String>,
    ) {
        self.studio.trim(token, left, failed);
        if let Some(Pending::Start(id, run)) = &self.studio.pending
            && *id == token
            && run.origin != Origin::Edit
            && !failed.is_empty()
        {
            let skipped = failed
                .iter()
                .map(|(&t, why)| format!("{}\n{why}", output_name(t)));
            self.info(skipped.collect::<Vec<_>>().join("\n\n"));
        }
        for (&t, why) in failed {
            self.studio.refused.insert(t, why.clone());
            if why == scenes::KEEPS_WAVE {
                // Another try can't end differently.
                self.studio.held.remove(&t);
                continue;
            }
            if let Some((pid, _)) = self.scene_route(t)
                && (crate::studio::quick::handles(pid) || !self.quick_port_playing(t, pid))
            {
                self.studio.refresh_panel(pid);
            }
        }
    }
    /// Send what was kept from a device, now that the device is free or awake.
    /// It stays here until it plays, but not for long.
    pub(super) fn resume_held(&mut self, ctx: &Context) {
        self.forget_held_edits();
        let held = self.studio.held.iter().filter(|(_, held)| held.released);
        let released: Vec<_> = held.map(|(&t, held)| (t, held.clone())).collect();
        for (t, held) in released {
            if !self.scene_ready() {
                return;
            }
            let running = self.studio.running(t);
            if running.is_some_and(|(_, run)| run.game) {
                // This waits for the end of the game's own scene.
                continue;
            }
            let mine = running.filter(|(_, run)| run.origin != Origin::Other);
            let stop = mine.map(|(id, _)| id);
            let nothing = held.next.is_none() && stop.is_none();
            if self.studio.ended.contains(&t) || nothing || held.given_up() {
                self.studio.held.remove(&t);
                continue;
            }
            let now = Instant::now();
            if let Some(at) = held.again.filter(|&at| at > now) {
                ctx.request_repaint_after(at - now);
                continue;
            }
            if let Some(mut run) = held.next {
                if run.origin == Origin::Studio {
                    // A game may have taken the lights in the meantime.
                    run.origin = Origin::Edit;
                }
                if self.can_play_target(t) && self.scene_route(t).is_some() {
                    self.play_scene(run);
                }
            } else if let Some(id) = stop {
                self.studio.by_itself = held.edit;
                self.end_scene(id, Some(t), Stopper::Studio);
            }
            let sent = self.studio.pending.is_some();
            let Some(held) = self.studio.held.get_mut(&t) else {
                continue;
            };
            if sent {
                held.send();
                return;
            }
            held.tried.get_or_insert(now);
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
    fn scene_route(&self, target: Output) -> Option<(u16, Unit)> {
        let pid = match target {
            Output::Product(model) => self.panel(model)?.pid,
            Output::Mouse | Output::Dock => route(self.pid).pid,
        };
        Some((pid, self.hardware.arrival(pid)?))
    }
    fn play_scene(&mut self, mut run: Run) {
        if !self.scene_ready() || run.targets.is_empty() {
            return;
        }
        let mut panels = BTreeMap::new();
        for (&target, p) in &run.targets {
            let takeover = self.studio.takeover && self.needs_takeover(target);
            if !(takeover || self.can_play_target(target)) || !self.scene_supported(p, target) {
                return;
            }
            if let Output::Product(model) = target {
                let Some(mut panel) = self.prepared_panel(model) else {
                    return;
                };
                if takeover {
                    panel.allow_takeover();
                }
                panels.insert(model, panel);
            }
            let Some(route) = self.scene_route(target) else {
                self.info("Refresh the device before starting a scene.");
                return;
            };
            if *run.routes.entry(target).or_insert(route) != route {
                return;
            }
        }
        self.studio.token = self.studio.token.wrapping_add(1).max(1);
        let token = self.studio.token;
        let replacing = run
            .targets
            .keys()
            .filter_map(|&t| Some((t, self.studio.running(t)?.0)))
            .collect();
        let group = Group {
            pid: self.pid,
            panels,
            slot: self.snap.slot,
            token,
            targets: run.targets.clone(),
            replacing,
            start: run.start,
        };
        let arrivals = run.routes.values().copied().collect();
        let job = if let Some(approval) = run.startup.as_deref() {
            if !group.replacing.is_empty() || group.targets.len() != 1 {
                return;
            }
            let slot = if group.panels.is_empty() {
                approval.scope.slot.clone()
            } else {
                None
            };
            Job::StartupScene(group, arrivals, slot)
        } else if run.origin == Origin::Edit {
            Job::AutoScene(group, arrivals)
        } else {
            Job::Scene(group, arrivals)
        };
        self.send(job);
        if self.pending.is_some() {
            self.studio.pending = Some(Pending::Start(token, run));
        }
    }
    fn stop_scene(&mut self, id: u64, only: Option<Output>) {
        self.end_scene(id, only, Stopper::User);
    }
    fn end_scene(&mut self, id: u64, only: Option<Output>, stopper: Stopper) {
        if self.pending.is_some() || self.studio.pending.is_some() {
            return;
        }
        self.stop_battery_resume(id, only);
        self.send(match only {
            Some(t) if stopper == Stopper::Studio => Job::AutoStop(id, t),
            _ => Job::StopScene(id, only),
        });
        if self.pending.is_some() {
            self.studio.stopper = stopper;
            self.studio.kept = false;
            self.studio.pending = Some(Pending::Stop(id, only, None));
        }
    }
    pub(super) fn scene_result(&mut self, result: Result<(), String>) {
        let Some(op) = self.studio.pending.take() else {
            return;
        };
        self.battery_result(matches!(&op, Pending::Start(..)) && result.is_ok());
        // The device list says why an automatic start failed. Without any
        // device left, `scene_reached` has told it already.
        let told = match (&result, &op) {
            (Err(e), Pending::Start(_, run)) if run.origin == Origin::Edit => {
                let left = run.targets.keys().map(|&t| (t, e.clone()));
                self.studio.refused.extend(left);
                true
            }
            (_, Pending::Start(_, run)) => run.targets.is_empty(),
            _ => false,
        };
        match op {
            Pending::Start(token, mut run) if result.is_ok() => {
                // Never give a replacement device an earlier arrival's Stop
                // button or suspended scene after a late worker completion.
                if !self.hardware.inventory_failed() {
                    run.targets.retain(|target, _| {
                        run.routes
                            .get(target)
                            .is_some_and(|&(pid, unit)| self.hardware.arrival(pid) == Some(unit))
                    });
                }
                if !run.targets.is_empty() {
                    self.notify_scene(&run.title);
                    self.msg = format!("Playing “{}”", run.title);
                    if run.startup.is_none() && !run.game && run.title == "Quick Effects" {
                        for (&target, program) in &run.targets {
                            self.remember_frame_quick_startup(target, program);
                        }
                    }
                    if !run.game && run.startup.is_none() {
                        for route in run.routes.values() {
                            self.devices.reset_lighting.remove(route);
                        }
                    }
                    self.studio.started(token, run);
                }
                self.stop_next_scene();
            }
            Pending::Start(_, run) if !run.game => {
                for (target, (pid, unit)) in run.routes {
                    if matches!(target, Output::Product(_))
                        && self.hardware.arrival(pid) == Some(unit)
                        // A rejected update can leave the verified owner
                        // running. Keep its panel and Stop until the worker
                        // reports a changed token or the device is replaced.
                        && (crate::studio::quick::handles(pid) || !self.quick_port_playing(target, pid))
                    {
                        self.studio.refresh_panel(pid);
                    }
                }
            }
            // A failed preflight can leave the player running. Keep Stop
            // available until success or a confirmed change of worker tokens.
            Pending::Restart(token, target, scope, mut run) if result.is_ok() => {
                self.studio.stopped(token, Some(target));
                self.studio.forget_foreign();
                if run.targets.contains_key(&target)
                    && self.scene_scope(target) == scope
                    && run.routes.get(&target).copied() == self.scene_route(target)
                    && !self.playing_on(target)
                {
                    run.start = Instant::now();
                    self.play_scene(*run);
                }
            }
            Pending::Stop(..) if result.is_ok() && self.studio.kept => self.stop_next_scene(),
            Pending::Stop(token, only, resume) if result.is_ok() => {
                let stopper = self.studio.stopper;
                if stopper == Stopper::User {
                    let run = self.studio.current.get(&token);
                    let ended: Vec<_> = run
                        .into_iter()
                        .flat_map(|run| run.targets.keys().copied())
                        .filter(|t| only.is_none_or(|one| one == *t))
                        .chain(only)
                        .collect();
                    self.studio.ended.extend(ended);
                }
                // What follows the game's scene still has to start.
                let next = only
                    .filter(|_| stopper == Stopper::Game)
                    .and_then(|t| Some((t, self.studio.held.remove(&t)?)));
                self.studio.stopped(token, only);
                self.studio.forget_foreign();
                self.studio.held.extend(next);
                if let (Some(target), Some(previous)) = (only, resume)
                    && let Some(&route) = previous.routes.get(&target)
                    && self.scene_route(target) == Some(route)
                    && let Some(approval) = previous.startup.as_deref()
                    && self.startup_lighting().get(&target) == Some(approval)
                {
                    self.studio.startup.insert(target, Some(route));
                }
                if stopper != Stopper::Studio {
                    self.msg = "Stopped live lighting.".into();
                }
                self.stop_next_scene();
            }
            _ => {}
        }
        if let Err(e) = result {
            for held in self.studio.held.values_mut().filter(|held| held.sent) {
                held.failed();
            }
            self.studio.stopping.clear();
            self.studio.leaving.clear();
            if !told {
                self.info(e);
            }
        }
    }
    /// The worker's list of playing scenes. Other lighting that the user chose
    /// for a device ends its scene without a Stop. A device that fell asleep
    /// only lost it, and gets the next edit again.
    pub(super) fn scene_tokens(&mut self, tokens: &BTreeMap<Output, u64>, lost: &BTreeSet<Output>) {
        if self.studio.pending.is_none() {
            let ended: Vec<_> = self
                .studio
                .current
                .iter()
                .filter(|(_, run)| !run.game)
                .flat_map(|(id, run)| run.targets.keys().map(move |t| (id, t, run.routes.get(t))))
                .filter(|&(id, &t, route)| {
                    tokens.get(&t) != Some(id)
                        && !lost.contains(&t)
                        && route.is_some()
                        && self.scene_route(t).as_ref() == route
                })
                .map(|(_, &t, _)| t)
                .collect();
            self.studio.ended.extend(ended);
        }
        self.studio.tokens(tokens);
    }
    fn game_lighting(
        &self,
        links: &crate::games::Games,
        active: &[String],
    ) -> BTreeMap<Output, Link> {
        let mut wanted = BTreeMap::new();
        for game in active {
            let Some(rule) = links.get(game).filter(|g| !g.removed) else {
                continue;
            };
            for (&target, name) in rule.profile_lighting.iter().chain(&rule.scenes) {
                // A target still waiting for its connection must not block
                // the other links or be marked requested before it can play.
                if !self.can_play_target(target)
                    || self
                        .scene_route(target)
                        .is_none_or(|route| self.devices.reset_lighting.contains(&route))
                {
                    continue;
                }
                let program = if rule.profile_lighting.contains_key(&target) {
                    self.lighting_profile(target, name)
                } else {
                    self.timelines()
                        .get(name)
                        .map(saved_playback)
                        .or_else(|| self.saved_scenes().get(name).copied().map(Program::Preset))
                        .filter(|p| self.scene_supported(p, target))
                };
                if let Some(program) = program {
                    wanted.insert(
                        target,
                        Link {
                            game: game.clone(),
                            name: name.clone(),
                            program,
                        },
                    );
                }
            }
        }
        wanted
    }
    pub(super) fn linked_lighting(&mut self, running: &[String]) {
        if self.hardware.lighting_disabled {
            return;
        }
        if !self.scene_ready()
            || self.import_modal()
            || self.studio_modal_open()
            || self.desk.games_open
            || self.welcome.is_some()
        {
            return;
        }
        self.forget_held_edits();
        let wanted = self.game_lighting(self.game_links(), running);
        // Only a scene still owned by that game can resume a previous
        // manual scene. A manual stop or an external write wins on exit.
        self.studio.requested.retain(|t, _| wanted.contains_key(t));
        if let Some((target, id)) = self.studio.retiring(&wanted) {
            // The Studio may have moved on from what played before the game.
            if !self.studio.held.contains_key(&target)
                && let Some(previous) = self.studio.paused.get(&target).cloned()
            {
                // A startup grant never authorizes replacing another session. Stop
                // the game first, then run all the startup checks again.
                if previous.startup.is_some() {
                    self.studio.paused.remove(&target);
                    self.end_scene(id, Some(target), Stopper::Game);
                    if !wanted.contains_key(&target)
                        && let Some(Pending::Stop(_, _, resume)) = &mut self.studio.pending
                    {
                        *resume = Some(Box::new(previous));
                    }
                    return;
                }
                let held = Held {
                    next: Some(previous),
                    ..Held::default()
                };
                self.studio.held.insert(target, held);
            }
            self.studio
                .held
                .retain(|&t, held| t != target || held.next.is_some());
            let next = self.studio.held.get_mut(&target).and_then(|held| {
                held.released = true;
                held.next.clone().filter(|_| held.sends == 0)
            });
            if let Some(mut run) = next
                && self.can_play_target(target)
                && self.scene_route(target).is_some()
            {
                if run.origin == Origin::Edit {
                    run.origin = Origin::Studio;
                }
                self.play_scene(run);
            }
            if self.studio.pending.is_some() {
                if let Some(held) = self.studio.held.get_mut(&target) {
                    held.send();
                }
                return;
            }
            // If resuming isn't possible yet, or a queued resume failed on
            // the previous tick, release just this game's original token.
            // `resume_held` tries again after that.
            self.end_scene(id, Some(target), Stopper::Game);
            return;
        }
        let mut start = BTreeMap::new();
        let mut names = BTreeSet::new();
        for (&target, link) in &wanted {
            if self.studio.requested.get(&target) != Some(link) {
                start.insert(target, link.program.clone());
                names.insert(link.name.clone());
            }
        }
        self.studio.requested = wanted;
        if !start.is_empty() {
            self.start_scene(
                names.into_iter().collect::<Vec<_>>().join(" + "),
                start,
                true,
            );
        }
    }
    pub(super) fn output_paused(&self, target: Output) -> bool {
        self.hardware.lighting_disabled
            || match target {
                Output::Mouse | Output::Dock => {
                    self.hardware.lighting_opted_out(route(self.pid).pid)
                }
                Output::Product(model) => self
                    .hardware
                    .profile_connection(model)
                    .is_some_and(|pid| self.hardware.lighting_opted_out(pid)),
            }
    }

    pub(super) fn can_play_target(&self, t: Output) -> bool {
        if self.hardware.lighting_disabled {
            return false;
        }
        match t {
            Output::Mouse => {
                self.online
                    && self.snap.slot > 0
                    && !self.hardware.lighting_opted_out(route(self.pid).pid)
            }
            Output::Dock => {
                self.online
                    && self.snap.slot > 0
                    && route(self.pid).paired().is_some()
                    && !self.hardware.lighting_opted_out(route(self.pid).pid)
            }
            Output::Product(model) => self.panel(model).is_some() && !self.needs_takeover(t),
        }
    }
    /// Only a pressed Apply lights this device.
    fn needs_takeover(&self, t: Output) -> bool {
        let Output::Product(model) = t else {
            return false;
        };
        !self.hardware.lighting_disabled
            && self
                .panel(model)
                .is_some_and(|panel| self.studio.foreign(panel.pid))
    }
    // Check each live connection, including its verified layout and cable
    // map. Keep offline scene authoring available. The worker always checks
    // the actual program again before replacing any live effect.
    pub(super) fn room_effects(&self, ctx: &Context) -> [bool; FX.len()] {
        let mut available = [false; FX.len()];
        let mut online = false;
        for out in self.scene_outputs() {
            if !self.can_play_target(out) || self.scene_route(out).is_none() {
                continue;
            }
            online = true;
            let effects = match out {
                Output::Product(model) => {
                    let Some(panel) = self.prepared_panel(model) else {
                        continue;
                    };
                    // Constructing a frame selection visits every mapped LED.
                    // Cache by the full checked panel, not only by product ID.
                    ctx.data_mut(|data| {
                        let id = Id::new(("room-effects", model));
                        let last =
                            data.get_temp_mut_or_default::<Option<(Panel, [bool; FX.len()])>>(id);
                        if let Some((previous, effects)) = last
                            && *previous == panel
                        {
                            return *effects;
                        }
                        let effects = std::array::from_fn(|i| {
                            panel.supports(&Program::Preset(Light {
                                effect: i as u8,
                                ..Light::default()
                            }))
                        });
                        *last = Some((panel, effects));
                        effects
                    })
                }
                Output::Mouse | Output::Dock => {
                    std::array::from_fn(|i| Light::available(i as u8, out == Output::Dock))
                }
            };
            for (enabled, supported) in available.iter_mut().zip(effects) {
                *enabled |= supported;
            }
        }
        if online { available } else { [true; FX.len()] }
    }

    pub(super) fn scene_supported(&self, p: &Program, t: Output) -> bool {
        let selected = p.for_output(t);
        let p = selected.as_ref();
        if let Output::Product(model) = t {
            // Use the same profile-specific cable map as the worker request.
            // This does not grant an endpoint or bypass live zone validation.
            return self
                .prepared_panel(model)
                .is_some_and(|panel| panel.supports(p));
        }
        p.supports(t == Output::Dock)
            && match p {
                Program::Preset(_) => true,
                Program::Catalog(_) => false,
                Program::Zones(zones) => {
                    t == Output::Dock
                        || zones
                            .keys()
                            .all(|id| route(self.pid).model.zones.iter().any(|z| z.0 == *id))
                }
                Program::Layers(timeline) => match t {
                    Output::Dock => timeline.uses(DOCK_ZONE),
                    Output::Mouse => route(self.pid)
                        .model
                        .zones
                        .iter()
                        .any(|z| timeline.uses(z.0)),
                    Output::Product(_) => false,
                },
            }
    }
    pub(super) fn playing_dock_battery(&self, pid: u16) -> bool {
        let target = Output::Product(pid);
        self.studio.running(target).is_some_and(|(_, run)| {
            matches!(&run.targets[&target], Program::Catalog(profile) if profile.follows_battery())
        })
    }
    pub(super) fn dock_battery_program(&self, pid: u16, level: Option<u8>) -> Option<Program> {
        self.panel(pid)?.battery_level(level)
    }
    pub(super) fn playing_on(&self, target: Output) -> bool {
        self.studio.running(target).is_some()
    }
    // Profiles and the Studio canvas use model IDs. An edit on one
    // connection must not implicitly stop a preview on another unit.
    pub(super) fn scene_on_connection(&self, target: Output, pid: u16) -> bool {
        self.hardware.arrival(pid).is_some_and(|unit| {
            self.studio
                .running(target)
                .is_some_and(|(_, run)| run.routes.get(&target) == Some(&(pid, unit)))
        })
    }
    // A port preference edit may update its own quick preview, but must
    // not implicitly replace a Studio scene or game lighting session.
    pub(super) fn quick_port_playing(&self, target: Output, pid: u16) -> bool {
        self.scene_on_connection(target, pid)
            && self.studio.running(target).is_some_and(|(_, run)| {
                !run.game
                    && run.title == "Quick Effects"
                    && matches!(&run.targets[&target], Program::Layers(t)
                        if !t.layers.is_empty() && t.layers.iter().all(|l| l.quick.is_some()))
            })
    }
    pub(super) fn stop_playing_on(&mut self, target: Output) {
        if let Some((id, _)) = self.studio.running(target) {
            self.stop_scene(id, Some(target))
        }
    }
    // Restart is deliberately different from a live parameter edit. Stop
    // and verify restoration first; never start after a failed stop.
    pub(super) fn restart_quick_lighting(&mut self, target: Output, pid: u16, program: Program) {
        if !self.scene_ready() || !self.quick_port_playing(target, pid) {
            return;
        }
        let Some((token, current)) = self.studio.running(target) else {
            return;
        };
        let mut run = current.single(target);
        run.startup = None;
        run.targets.insert(target, program);
        let scope = self.scene_scope(target);
        self.stop_scene(token, Some(target));
        if matches!(self.studio.pending, Some(Pending::Stop(..))) {
            self.studio.pending = Some(Pending::Restart(token, target, scope, Box::new(run)));
        }
    }

    pub(super) fn run_port_lighting(&mut self, target: Output, program: Program) {
        self.start_scene("Quick Effects".into(), [(target, program)].into(), false)
    }
    pub(super) fn play_profile_scene(&mut self, target: Output, name: String) {
        if self.output_paused(target) {
            return;
        }
        if self.can_play_target(target)
            && let Some(p) = self
                .room_scenes()
                .remove(&name)
                .filter(|p| self.scene_supported(p, target))
        {
            self.start_scene(name, BTreeMap::from([(target, p)]), false);
        } else {
            self.msg = format!("Profile switched. Lighting scene “{name}” is unavailable.");
        }
    }
    pub(super) fn toggle_shortcut_scene(&mut self, target: Output, name: String) {
        if self.output_paused(target) {
            return;
        }
        let Some(program) = self.room_scenes().remove(&name) else {
            return;
        };
        if let Some((id, run)) = self.studio.running(target)
            && run.title == name
            && run.targets.get(&target) == Some(&program)
            && run
                .routes
                .get(&target)
                .copied()
                .is_some_and(|route| self.scene_route(target) == Some(route))
        {
            self.stop_scene(id, Some(target));
        } else if self.can_play_target(target) && self.scene_supported(&program, target) {
            self.start_scene(name, BTreeMap::from([(target, program)]), false);
        }
    }
    pub(super) fn scene_stop_controls(&mut self, ui: &mut Ui) {
        if self.studio.current.is_empty() {
            return;
        }
        let mut stop = None;
        compact_card(ui, |ui| stop = self.requested_stop(ui));
        if let Some(id) = stop {
            self.stop_scene(id, None);
        }
    }
    fn requested_stop(&self, ui: &mut Ui) -> Option<u64> {
        let mut stop = None;
        for (&id, run) in &self.studio.current {
            ui.horizontal_wrapped(|ui| {
                let destination = run
                    .targets
                    .keys()
                    .map(|&t| output_name(t))
                    .collect::<Vec<_>>()
                    .join(" + ");
                ui.colored_label(GREEN, format!("{destination} · {}", run.title));
                let clicked = ui.push_id(("stop-scene", run.scope(id)), |ui| {
                    ui.add_enabled(
                        self.pending.is_none() && self.studio.pending.is_none(),
                        Button::new(tr("Stop")),
                    )
                    .clicked()
                });
                if clicked.inner {
                    stop = Some(id);
                }
            });
            requested_regions(ui, run.targets.values(), true);
        }
        stop
    }

    /// Connected devices that can play this now.
    fn playable_outputs(&self, program: &Program) -> Vec<Output> {
        self.outputs_for(program, false)
    }
    /// With `press` also those that show another app's lighting.
    fn outputs_for(&self, program: &Program, press: bool) -> Vec<Output> {
        self.scene_outputs()
            .into_iter()
            .filter(|&t| {
                (self.can_play_target(t) || press && self.needs_takeover(t))
                    && self.scene_route(t).is_some()
                    && self.scene_supported(program, t)
            })
            .collect()
    }

    /// Auto apply lights the same devices as Apply, but leaves a game's scene
    /// alone and doesn't relight what the user stopped.
    pub(super) fn auto_apply_outputs(&self, program: &Program) -> Vec<Output> {
        let mut targets = self.playable_outputs(program);
        targets.retain(|t| {
            !self.studio.ended.contains(t)
                && self.studio.running(*t).is_none_or(|(_, run)| !run.game)
        });
        targets
    }
    pub(super) fn uncovered_outputs(&self, draft: &crate::studio::Timeline) -> BTreeSet<Output> {
        let program = saved_playback(draft);
        self.studio.uncovered(|t| {
            // Support is only known while the device can be controlled.
            lights(draft, t)
                && (!self.can_play_target(t)
                    || self.scene_route(t).is_none()
                    || self.scene_supported(&program, t))
        })
    }
    /// The clocks of the devices that play exactly this lighting.
    pub(super) fn studio_clocks(
        &self,
        draft: &crate::studio::Timeline,
    ) -> BTreeMap<Output, Instant> {
        let clocks = self.studio.clocks.iter();
        clocks
            .filter(|&(&t, &(token, _))| {
                self.studio
                    .running(t)
                    .is_some_and(|(id, run)| id == token && same_playback(draft, &run.targets[&t]))
            })
            .map(|(&t, &(_, start))| (t, start))
            .collect()
    }
    /// What the last Apply asked the worker for.
    #[cfg(test)]
    pub(super) fn test_request(&self) -> Group {
        let Some(Pending::Start(token, run)) = &self.studio.pending else {
            panic!("no scene was sent");
        };
        let models = run.targets.keys().filter_map(|t| match t {
            Output::Product(model) => Some(*model),
            _ => None,
        });
        Group {
            pid: self.pid,
            panels: models
                .map(|model| (model, self.prepared_panel(model).unwrap()))
                .collect(),
            slot: self.snap.slot,
            token: *token,
            targets: run.targets.clone(),
            replacing: run
                .targets
                .keys()
                .filter_map(|&t| Some((t, self.studio.running(t)?.0)))
                .collect(),
            start: run.start,
        }
    }
    /// The worker plays it.
    #[cfg(test)]
    pub(super) fn test_played(&mut self, clocks: BTreeMap<Output, (u64, Instant)>) {
        self.pending = None;
        self.scene_result(Ok(()));
        self.studio.clocks = clocks;
    }
    /// Lighting that no game started is playing.
    pub(super) fn devices_lit(&self) -> bool {
        self.studio.current.values().any(|run| !run.game)
    }
    pub(super) fn scenes_running(&self) -> bool {
        !self.studio.current.is_empty()
    }
    /// Stop one scene after the other. Each stop waits for the previous one.
    pub(super) fn stop_all_scenes(&mut self) {
        self.studio.leaving.clear();
        self.studio.held.clear();
        self.studio.stopping = self.studio.current.keys().copied().collect();
        self.stop_next_scene();
    }
    fn stop_next_scene(&mut self) {
        while let Some(id) = self.studio.stopping.pop_first() {
            if self.studio.current.contains_key(&id) {
                self.stop_scene(id, None);
                return;
            }
        }
        while let Some(t) = self.studio.leaving.pop_first() {
            if let Some((id, run)) = self.studio.running(t)
                && run.origin != Origin::Other
            {
                self.end_scene(id, Some(t), Stopper::Studio);
                return;
            }
        }
    }
    /// What Stop does to the devices that are lit now.
    pub(super) fn after_stop(&self) -> String {
        let lit = self.studio.current.values().flat_map(|r| r.targets.keys());
        let (keep, back): (BTreeSet<_>, BTreeSet<_>) = lit
            .copied()
            .partition(|t| matches!(t, Output::Product(model) if scenes::keeps_colors(*model)));
        let mut lines = Vec::new();
        if !back.is_empty() || keep.is_empty() {
            lines.push(tr("Give each device back its own lighting").to_owned());
        }
        lines.extend(keep.into_iter().map(|t| {
            trf!(
                "{0} keeps the last colors, because it can’t report earlier ones.",
                output_name(t)
            )
        }));
        lines.join("\n")
    }
    /// Why a connected device isn't in the Studio, or `None` while it's about
    /// to be read.
    fn unusable(&self, pid: u16) -> Option<&'static str> {
        if !scenes::candidate(pid) {
            return Some("No compatible lighting zones");
        }
        if self.hardware.lighting_paused(pid) {
            return Some("Manage device lighting is off in Settings → Lighting.");
        }
        #[cfg(windows)]
        if let Some(why) = crate::catalog::dynamic_lighting::blocked(&self.hardware.owners, pid) {
            return Some(why);
        }
        self.hardware
            .arrival(pid)
            .is_none()
            .then_some("Could not identify this device’s connection. Refresh the device list.")
    }
    /// The devices for the Studio's list, in the order of the page.
    pub(super) fn studio_devices(&self) -> Vec<(Output, DeviceState)> {
        let mut list = BTreeMap::new();
        for t in self.scene_outputs() {
            let live = self.studio.running(t).is_some();
            let ready = self.can_play_target(t);
            if let Some(why) = self.studio.refused.get(&t) {
                list.insert(t, DeviceState::Refused(why.clone()));
            } else if live {
                list.insert(t, DeviceState::Live);
            } else if self.needs_takeover(t) {
                list.insert(t, DeviceState::Blocked(OTHER_LIGHTING.into()));
            } else if ready {
                list.insert(t, DeviceState::Ready);
            } else if matches!(t, Output::Product(_)) {
                list.insert(t, DeviceState::Off);
            }
        }
        for (pid, (_, panel)) in &self.studio.panels {
            if let (Some(p), Err(why)) = (PRODUCTS.get(pid), panel) {
                list.entry(Output::Product(p.model))
                    .or_insert_with(|| DeviceState::Blocked(why.clone()));
            }
        }
        if let Some((pid, _)) = self.studio.probing
            && let Some(p) = PRODUCTS.get(&pid)
        {
            list.entry(Output::Product(p.model))
                .or_insert(DeviceState::Checking);
        }
        let mut other = BTreeMap::new();
        for &pid in &self.hardware.connected {
            if let Some(p) = PRODUCTS.get(&pid)
                && !p.dedicated()
                && !self.hardware.receiver_beside_cable(pid)
                && !list.contains_key(&Output::Product(p.model))
            {
                let state = match self.unusable(pid) {
                    Some(why) => DeviceState::Unusable(why),
                    None => DeviceState::Checking,
                };
                other.insert(Output::Product(p.model), (scenes::candidate(pid), state));
            }
        }
        // Name a device without lights only if nothing else would be listed.
        let empty = list.is_empty() && !other.values().any(|(lights, _)| *lights);
        for (target, (lights, state)) in other {
            if lights || empty {
                list.insert(target, state);
            }
        }
        list.into_iter().collect()
    }
    /// Read the devices again that couldn't be read.
    pub(super) fn retry_panels(&mut self) {
        self.studio.refused.clear();
        self.studio.retry();
    }

    /// The Studio's Apply button. A press is bound to the devices that were
    /// shown, so a device replaced in between never gets the lighting.
    pub(super) fn studio_apply(
        &self,
        name: &str,
        program: Option<&Program>,
        leaving: BTreeSet<Output>,
    ) -> ApplyButton {
        let targets = program.map_or_else(Vec::new, |p| self.outputs_for(p, true));
        let blocked = if self.hardware.lighting_disabled {
            Some(
                "Scenes are saved locally. Enable Manage device lighting in Settings to play them on devices.",
            )
        } else if program.is_some() && targets.is_empty() && leaving.is_empty() {
            Some("No compatible lighting zones")
        } else {
            None
        };
        ApplyButton {
            scope: self.scene_command_scope(targets.iter().copied()).with((
                "studio-apply",
                name,
                &targets,
                &leaving,
            )),
            ready: self.scene_ready() && !(targets.is_empty() && leaving.is_empty()),
            blocked,
            targets,
            leaving,
        }
    }

    pub(super) fn scene_play_controls(
        &mut self,
        ui: &mut Ui,
        name: &str,
        program: &Program,
        save: Option<fn(&mut Self) -> bool>,
    ) {
        if self.hardware.lighting_disabled {
            caption(
                ui,
                tr(
                    "Scenes are saved locally. Enable Manage device lighting in Settings to play them on devices.",
                ),
            );
            return;
        }
        let targets = self.playable_outputs(program);
        // Live targets remain stoppable even if the new draft is incompatible.
        let displayed: BTreeSet<_> = targets
            .iter()
            .copied()
            .chain(
                self.studio
                    .current
                    .values()
                    .flat_map(|run| run.targets.keys().copied()),
            )
            .collect();
        let mut launch = None;
        let mut stop = None;
        let ready = self.scene_ready();
        let mut save_first = None;
        // The displayed list can include devices we can only stop. Bind a
        // press to the eligible set as well as the visible connections.
        let scope = self
            .scene_command_scope(displayed.iter().copied())
            .with((name, &targets));
        compact_card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                heading(ui, tr("Devices"));
                if targets.len() > 1
                    && ui
                        .push_id(scope, |ui| primary(ui, tr("Play in sync"), ready))
                        .inner
                {
                    launch = Some(targets.clone());
                }
                if save.is_some()
                    && !targets.is_empty()
                    && ui
                        .push_id(scope.with("save-and-play"), |ui| {
                            primary(ui, tr("Save and play on all"), ready)
                        })
                        .inner
                {
                    save_first = save;
                    launch = Some(targets.clone());
                }
                if self.page.in_studio() && command(ui, tr("Device lighting")).clicked() {
                    self.go(Screen::LightingSettings);
                }
            });
            if displayed.is_empty() {
                caption(ui, tr("No compatible lighting zones"));
                return;
            }
            caption(
                ui,
                tr(
                    "Play live until stopped or the active slot changes. Stored lighting stays intact.",
                ),
            );
            let width = ui.available_width().max(1.);
            let gap = 8.;
            let (columns, tile_width) = room_tile_grid(width, gap);
            let displayed: Vec<_> = displayed.into_iter().collect();
            let action_height = room_action_height(ui.spacing().interact_size.y);
            for row in displayed.chunks(columns) {
                let (bounds, _) =
                    ui.allocate_exact_size(vec2(width, 68. + action_height + 10.), Sense::hover());
                for (column, &target) in row.iter().enumerate() {
                    let tile = Rect::from_min_size(
                        bounds.min + vec2(column as f32 * (tile_width + gap), 0.),
                        vec2(tile_width, bounds.height()),
                    );
                    ui.painter().rect_filled(tile, 5, TILE);
                    let mut tile_ui = child(ui, tile, ("room-device", scope, target));
                    let running = self.studio.running(target).map(|(id, _)| id);
                    let photo_size = (tile.width() * 0.24).clamp(1., 48.);
                    let photo =
                        Rect::from_min_size(tile.min + vec2(8., 10.), Vec2::splat(photo_size));
                    output_photo_at(&tile_ui, &mut self.photos, &self.artwork, target, photo);
                    let left = (photo.right() + 8.).min(tile.right());
                    let right = (tile.right() - 8.).max(left);
                    let title = Rect::from_min_max(
                        pos2(left, tile.top() + 5.),
                        pos2(right, tile.top() + 39.),
                    );
                    if title.width() > 2. {
                        fit_label(&tile_ui, title, Align::Min, output_name(target), 14., INK);
                        tile_ui
                            .interact(title, tile_ui.id().with("name"), Sense::hover())
                            .on_hover_text(output_name(target));
                    }
                    if running.is_some() {
                        let status = Rect::from_min_max(
                            pos2(left, tile.top() + 39.),
                            pos2(right, tile.top() + 60.),
                        );
                        if status.width() > 2. {
                            let label = if let Some(Program::Preset(l)) = self
                                .studio
                                .running(target)
                                .and_then(|(_, r)| r.targets.get(&target))
                                && let Some(name) = FX.get(l.effect as usize)
                            {
                                trf!("Running · {0}", tr(name))
                            } else {
                                tr("Running").to_owned()
                            };
                            fit_label(&tile_ui, status, Align::Min, &label, 12., GREEN);
                        }
                    }
                    let action = Rect::from_min_max(
                        pos2(
                            (tile.left() + 8.).min(tile.right()),
                            tile.bottom() - 10. - action_height,
                        ),
                        pos2(
                            (tile.right() - 8.).max((tile.left() + 8.).min(tile.right())),
                            tile.bottom() - 10.,
                        ),
                    );
                    let compatible = targets.contains(&target);
                    let stop_ready = self.pending.is_none() && self.studio.pending.is_none();
                    // Replacing a live effect already has a token-checked
                    // worker path. Do not force a stop/restore cycle first.
                    let split = running.is_some() && compatible && action.width() >= 112.;
                    let (play_bounds, stop_bounds) = if split {
                        (
                            Rect::from_min_max(
                                action.min,
                                pos2(action.center().x - 3., action.bottom()),
                            ),
                            Rect::from_min_max(
                                pos2(action.center().x + 3., action.top()),
                                action.max,
                            ),
                        )
                    } else {
                        (action, action)
                    };
                    if compatible && (running.is_none() || split) {
                        let mut play = child(&mut tile_ui, play_bounds, "play");
                        if !ready {
                            play.disable();
                        }
                        if play
                            .put(
                                play_bounds,
                                Button::new(tr("Play")).min_size(play_bounds.size()),
                            )
                            .clicked()
                        {
                            launch = Some(vec![target]);
                        }
                    }
                    if let Some(id) = running {
                        let mut stop_ui = child(&mut tile_ui, stop_bounds, "stop");
                        if !stop_ready {
                            stop_ui.disable();
                        }
                        if stop_ui
                            .put(
                                stop_bounds,
                                Button::new(tr("Stop")).min_size(stop_bounds.size()),
                            )
                            .clicked()
                        {
                            stop = Some((id, target));
                        }
                    }
                }
            }
        });
        if let Some((id, target)) = stop {
            self.stop_scene(id, Some(target));
        } else if let Some(targets) = launch
            && save_first.is_none_or(|store| store(self))
        {
            self.start_scene(
                name.into(),
                targets.into_iter().map(|t| (t, program.clone())).collect(),
                false,
            );
        }
    }
}

/// How a device can take part in the Studio right now.
pub(super) enum DeviceState {
    Live,
    Ready,
    /// Lighting is turned off in Settings.
    Off,
    Checking,
    Blocked(String),
    /// It can be lit, but the latest edit failed to start on it.
    Refused(String),
    /// Connected, but the Studio has no way to light it right now.
    Unusable(&'static str),
}
pub(super) struct ApplyButton {
    scope: Id,
    ready: bool,
    blocked: Option<&'static str>,
    pub(super) targets: Vec<Output>,
    /// Devices that get their own lighting back.
    pub(super) leaving: BTreeSet<Output>,
}
impl ApplyButton {
    pub(super) fn show(&self, ui: &mut Ui) -> bool {
        ui.push_id(self.scope, |ui| {
            // The largest control on the page, because people look for it.
            let label = RichText::new(tr("Apply")).size(14.5).strong().color(BLACK);
            let button = Button::new(label)
                .fill(accent())
                .corner_radius(8)
                .min_size(vec2(110., 34.));
            ui.add_enabled(self.ready, button).clicked()
        })
        .inner
    }
    /// Why nothing can be lit.
    pub(super) fn blocked(&self) -> Option<&'static str> {
        self.blocked
    }
}

// Leave room for the active UI theme's minimum button height, rather than
// clipping a full-size widget inside a 24-point action row.
fn room_action_height(interact: f32) -> f32 {
    interact.max(32.) + 4.
}

// Row geometry is independent of label lengths and device count.
fn room_tile_grid(width: f32, gap: f32) -> (usize, f32) {
    let columns = (((width + gap) / (250. + gap)).floor() as usize).clamp(1, 4);
    let tile_width = ((width - (columns - 1) as f32 * gap) / columns as f32).max(1.);
    (columns, tile_width)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn argb_quick_edits_only_replace_the_matching_quick_session() {
        use crate::catalog::{presets::port_key, strips};
        use crate::product::{Preference, Preferences};
        let mut app = App::workspace(&Context::default());
        let pid = strips::USB;
        let target = Output::Product(pid);
        let unit = Unit::new(pid, b"argb", 1);
        app.hardware.arrivals.insert(pid, unit);
        let prefs = Preferences::from([
            (
                port_key(None, "Quick Effect"),
                Preference::Choice("Static".into()),
            ),
            (port_key(None, "Color"), Preference::Color([255, 0, 0])),
        ]);
        let program = crate::studio::quick::make(pid, &[26], None, |k| prefs.get(k)).unwrap();
        for (title, game, is_quick, expected) in [
            ("Studio scene", false, true, false),
            ("Quick Effects", true, true, false),
            ("Quick Effects", false, false, false),
            ("Quick Effects", false, true, true),
        ] {
            app.studio.current.clear();
            let mut run = run(title, &[target], game);
            run.routes.insert(target, (pid, unit));
            if is_quick {
                run.targets.insert(target, program.clone());
            }
            app.studio.started(17, run);
            assert_eq!(app.quick_port_playing(target, pid), expected);
        }
        app.hardware
            .arrivals
            .insert(pid, Unit::new(pid, b"argb", 2));
        assert!(!app.quick_port_playing(target, pid));
        assert!(app.pending.is_none());
    }

    #[test]
    fn gamer_room_action_row_respects_theme_height() {
        for minimum in [18., 24., 32., 44., 56.] {
            let height = room_action_height(minimum);
            assert!(height >= minimum + 4.);
            let tile_height = 68. + height + 10.;
            assert_eq!(tile_height - 10. - height, 68.);
        }
    }

    #[test]
    fn gamer_room_tiles_fit_every_row() {
        for width in [120., 250., 510., 800., 1160., 1880.] {
            let (columns, tile) = room_tile_grid(width, 8.);
            assert!((1..=4).contains(&columns));
            assert!(tile * columns as f32 + 8. * (columns - 1) as f32 <= width + 0.01);
        }
    }

    #[test]
    fn quick_effects_follow_the_live_map_and_keep_the_disconnected_editor_open() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let pid = 0x28d;
        assert_eq!(app.room_effects(&ctx), [true; FX.len()]);
        app.hardware.connected.push(pid);
        let unit = Unit::new(pid, b"check", 1);
        app.hardware.arrivals.insert(pid, unit);
        for frames in [true, false, true] {
            app.studio
                .panels
                .insert(pid, (unit, Ok(Panel::ambient_sample(pid, 5, 1, frames))));
            let effects = app.room_effects(&ctx);
            assert!(effects[1]);
            assert!(!effects[7]);
            for i in [4, 5, 6, 8, 9] {
                assert_eq!(effects[i], frames, "effect {i}");
            }
            assert_eq!(effects[10], frames && crate::meter::AVAILABLE);
            assert_eq!(effects, app.room_effects(&ctx));
            assert!(app.studio.current.is_empty());
        }
    }

    #[test]
    fn gamer_room_running_device_can_replace_or_stop_without_a_write() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let pid = 0x28d;
        let target = Output::Product(pid);
        app.hardware.connected.push(pid);
        app.hardware
            .arrivals
            .insert(pid, Unit::new(pid, b"test", 1));
        app.studio.panels.insert(
            pid,
            (
                app.hardware.arrivals[&pid],
                Ok(Panel::static_sample(pid, 5)),
            ),
        );
        let program = Program::Preset(Light {
            effect: 1,
            ..Default::default()
        });
        app.studio.started(
            17,
            Run {
                origin: Origin::default(),
                startup: None,
                title: "Existing".into(),
                targets: BTreeMap::from([(target, program.clone())]),
                routes: BTreeMap::from([(target, (pid, app.hardware.arrivals[&pid]))]),
                game: false,
                start: Instant::now(),
            },
        );
        let frame = crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
            ui.set_width(700.);
            app.scene_play_controls(ui, "New", &program, None);
        });
        for label in ["Play", "Stop"] {
            assert!(frame.shapes.iter().any(|s| matches!(&s.shape,
                Shape::Text(t) if t.galley.text() == tr(label)
                    && s.clip_rect.expand(0.5).contains_rect(t.visual_bounding_rect()))));
        }
        assert!(app.pending.is_none());
        assert_eq!(app.studio.running(target).unwrap().0, 17);
    }

    #[test]
    fn lighting_settings_stop_is_only_shown_on_the_original_arrival() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let pid = 0x28d;
        let target = Output::Product(pid);
        let unit = Unit::new(pid, b"original", 1);
        app.hardware.connected.push(pid);
        app.hardware.arrivals.insert(pid, unit);
        app.studio.started(
            17,
            Run {
                origin: Origin::default(),
                startup: None,
                title: "Existing".into(),
                targets: BTreeMap::from([(target, Program::Preset(Light::default()))]),
                routes: BTreeMap::from([(target, (pid, unit))]),
                game: false,
                start: Instant::now(),
            },
        );
        for (fresh, disabled) in [(true, false), (true, true), (false, false)] {
            app.hardware.lighting_disabled = disabled;
            if !fresh {
                app.hardware
                    .arrivals
                    .insert(pid, Unit::new(pid, b"original", 2));
            }
            let frame = crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1200., 800.))),
                    ..Default::default()
                },
                |ui| app.lighting_preferences(ui),
            );
            let stop = frame.shapes.iter().any(|shape| {
                matches!(&shape.shape,
                Shape::Text(text) if text.galley.text() == tr("Stop"))
            });
            assert_eq!(stop, fresh && !disabled);
            assert!(app.pending.is_none());
            assert_eq!(app.studio.running(target).unwrap().0, 17);
        }
    }

    #[test]
    fn kraken_lighting_retry_is_scoped_to_the_hub() {
        let ctx = Context::default();
        let mut state = State::default();
        let hub = crate::catalog::oled::RECEIVER;
        state.panels.insert(
            hub,
            (
                Unit::new(hub, b"hub", 1),
                Err("Headset not connected".into()),
            ),
        );
        state.panels.insert(
            0x55a,
            (
                Unit::new(0x55a, b"headset", 1),
                Err("The lighting target changed".into()),
            ),
        );
        let frame = crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
            ui.set_width(300.);
            assert!(!state.show_panel_error(ui, 0x567));
            assert!(state.show_panel_error(ui, hub));
        });
        for label in ["Headset not connected", "Check lighting again"] {
            assert!(
                frame
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape, Shape::Text(t)
                if t.galley.text() == tr(label)))
            );
        }
        state.refresh_panel(hub);
        assert!(!state.panels.contains_key(&hub));
        assert!(state.panels.contains_key(&0x55a));
    }

    #[test]
    fn editor_only_changes_do_not_rearm_stopped_game_lighting() {
        use crate::studio::{Timeline, ambient};
        let mut t = Timeline::default();
        t.positions.insert(Output::Dock, [30, 60]);
        let original = saved_playback(&t);
        t.extents.insert(Output::Dock, [300, 240]);
        t.ambient = Some(ambient::Preset {
            region: [25, 0, 75, 100],
            spatial: true,
            rate: ambient::Rate::TEN,
            tuning: Default::default(),
            overlay: None,
        });
        use crate::bindings::switch::scene_revision;
        assert_eq!(original, saved_playback(&t));
        assert_eq!(
            scene_revision(&original).unwrap(),
            scene_revision(&saved_playback(&t)).unwrap()
        );
        assert!(!saved_playback(&t).screen());
        t.positions.insert(Output::Dock, [220, 300]);
        assert_ne!(original, saved_playback(&t));
    }

    #[test]
    fn linked_keyboard_recovers_after_a_manual_preview_without_disturbing_mouse_or_dock() {
        use crate::games::{Game, Games, effective};
        use crate::product::{Preference, preference_key};
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let keyboard = 0x28d;
        let targets = [(keyboard, 5), (0xa7, 5), (0xa4, 10)];
        let mut links = Games::new();
        for (pid, zone) in targets {
            app.hardware.connected.push(pid);
            app.hardware
                .arrivals
                .insert(pid, Unit::new(pid, b"test", 1));
            app.studio.panels.insert(
                pid,
                (
                    app.hardware.arrivals[&pid],
                    Ok(Panel::static_sample(pid, zone)),
                ),
            );
        }
        for (id, name, rgb) in [
            ("a.exe", "Files", [10, 20, 30]),
            ("b.exe", "Video", [70, 80, 90]),
        ] {
            let mut game = Game {
                program: Some(std::env::temp_dir().join(id)),
                ..Game::new_link()
            };
            for (pid, _) in targets {
                let model = PRODUCTS[&pid].model;
                let set = app.library.products.entry(model).or_default();
                set.entries.insert(name.into(), Default::default());
                set.preferences.insert(
                    name.into(),
                    [
                        (
                            preference_key("Lighting", "Effects", "Quick Effect"),
                            Preference::Choice("Static".into()),
                        ),
                        (
                            preference_key("Lighting", "Effects", "Color"),
                            Preference::Color(rgb),
                        ),
                    ]
                    .into(),
                );
                game.profile_lighting
                    .insert(Output::Product(model), name.into());
            }
            links.insert(id.into(), game);
        }
        let resolve = |app: &App, id: &str| {
            let path = std::env::temp_dir().join(id);
            app.game_lighting(&links, &effective(&links, &[], Some(&path)))
        };
        let key = Output::Product(keyboard);
        app.studio.panels.insert(
            keyboard,
            (app.hardware.arrivals[&keyboard], Err("Unavailable".into())),
        );
        let active = resolve(&app, "a.exe");
        assert_eq!(active.len(), 2);
        assert!(!active.contains_key(&key));
        let frame =
            crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| app.studio.panel_status(ui));
        assert!(frame.shapes.iter().any(
            |s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == tr("Check lighting again"))
        ));
        app.studio.preview_succeeded(0xa7);
        assert_eq!(app.studio.panels.len(), 3);
        app.studio.preview_succeeded(keyboard);
        assert!(!app.studio.panels.contains_key(&keyboard));
        assert!(resolve(&app, "a.exe") == active);
        let unit = app.hardware.arrivals[&keyboard];
        app.studio.probing = Some((keyboard, unit));
        app.panel_result(keyboard, Ok(Panel::static_sample(keyboard, 5)));
        let first = resolve(&app, "a.exe");
        let second = resolve(&app, "b.exe");
        assert_eq!(first.len(), 3);
        assert_eq!(second.len(), 3);
        assert!(resolve(&app, "a.exe") == first);
        for (target, link) in &first {
            assert_eq!(link.name, "Files");
            assert_eq!(second[target].name, "Video");
            assert!(link.program != second[target].program);
        }
        app.hardware.arrivals.remove(&keyboard);
        assert!(resolve(&app, "a.exe") == active);
        app.hardware.arrivals.insert(keyboard, unit);
        assert!(resolve(&app, "a.exe") == first);
        #[cfg(windows)]
        {
            app.hardware
                .owners
                .insert(keyboard, crate::catalog::dynamic_lighting::Owner::Windows);
            assert!(resolve(&app, "a.exe") == active);
        }
        assert!(resolve(&app, "other.exe").is_empty());
        assert!(app.pending.is_none());
    }

    #[test]
    fn scene_and_startup_pages_discover_panels_without_visiting_studio_first() {
        let ctx = Context::default();
        for page in [
            Screen::GamerRoom,
            Screen::LightingScenes,
            Screen::LightingSettings,
            Screen::StartupLighting,
            Screen::Shortcuts,
            Screen::Games,
            Screen::WifiLights,
            Screen::Dashboard,
        ] {
            let mut app = App::workspace(&ctx);
            let pid = 0x28d;
            let unit = Unit::new(pid, b"keyboard", 1);
            app.go(page);
            app.hardware.connected = vec![pid];
            app.hardware.arrivals.insert(pid, unit);
            app.poll_panels(&ctx);
            assert_eq!(
                app.studio.probing,
                (!matches!(page, Screen::WifiLights | Screen::Dashboard)).then_some((pid, unit)),
                "{page:?}"
            );
        }
    }

    #[test]
    fn panels_are_not_probed_through_an_idle_dongle() {
        use crate::catalog::units::Unit;
        let mut app = App::workspace(&Context::default());
        app.page = Screen::GamerRoom;
        app.hardware.connected = vec![0x296, 0x298];
        for pid in [0x296, 0x298] {
            let unit = Unit::new(pid, b"keyboard", 1);
            app.hardware.arrivals.insert(pid, unit);
        }
        app.poll_panels(&Context::default());
        assert_eq!(app.studio.probing.map(|(pid, _)| pid), Some(0x298));
        app.pending = None;
        app.panel_result(0x298, Ok(Panel::static_sample(0x298, 5)));
        app.hardware.select(0x296);
        app.poll_panels(&Context::default());
        assert_eq!(app.studio.probing.map(|(pid, _)| pid), Some(0x296));
        app.pending = None;
        app.panel_result(0x296, Ok(Panel::static_sample(0x296, 5)));
        app.poll_panels(&Context::default());
        assert_eq!(app.panel(0x298).map(|p| p.pid), Some(0x296));
        app.hardware.select(0x298);
        app.poll_panels(&Context::default());
        assert_eq!(app.panel(0x298).map(|p| p.pid), Some(0x298));
        assert!(!app.studio.panels.contains_key(&0x296));
    }
    #[test]
    fn a_lighting_page_asks_for_capabilities_only_when_timelines_exist() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let dir = tempfile::tempdir().unwrap();
        app.test_desktop(&dir);
        let unit = Unit::new(0x22b, b"keypad", 1);
        app.hardware.connected = vec![0x22b];
        app.hardware.arrivals.insert(0x22b, unit);
        app.open_product(0x22b);
        let frame = |app: &mut App| {
            crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
                app.device_scene_controls(ui, Output::Product(0x22b), 0x22b)
            });
        };
        frame(&mut app);
        assert_eq!(app.studio.wanted, None);
        app.save_test_timeline("Stars", Default::default());
        frame(&mut app);
        assert_eq!(app.studio.wanted, Some((0x22b, unit)));
        assert!(app.studio.pending.is_none(), "Opening a page plays nothing");
        app.poll_panels(&ctx);
        assert_eq!(app.studio.probing, Some((0x22b, unit)));
    }
    #[test]
    fn a_startup_scene_starts_once_when_its_device_is_ready() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        app.save_test_timeline("Stars", Default::default());
        let unit = Unit::new(WIRED, b"mouse", 1);
        assert!(
            app.save_startup_lighting(
                Output::Mouse,
                Some(Startup {
                    name: "Stars".into(),
                    scope: StartupScope {
                        endpoint: unit.folder(),
                        profile: None,
                        local: false,
                        slot: Some(Slot::named(1, "Default")),
                    },
                    content: Startup::fingerprint(
                        Output::Mouse,
                        &Program::Layers(Default::default())
                    )
                    .unwrap(),
                })
            )
        );
        assert!(app.studio.startup.is_empty());
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        app.pid = WIRED;
        app.hardware.connected.push(WIRED);
        app.hardware
            .arrivals
            .insert(WIRED, Unit::new(WIRED, b"mouse", 2));
        // Not ready: nothing is attempted, so it can still start later.
        app.poll_startup_lighting(&ctx);
        assert!(app.studio.startup.contains_key(&Output::Mouse));
        assert!(app.studio.pending.is_none());
        app.online = true;
        app.snap.slot = 1;
        app.pending = None;
        app.poll_startup_lighting(&ctx);
        assert!(matches!(app.studio.pending, Some(Pending::Start(..))));
        app.studio.pending = None;
        app.pending = None;
        app.poll_startup_lighting(&ctx);
        assert!(app.studio.pending.is_none());
    }
    #[test]
    fn focus_changes_use_saved_dock_light_independently_of_unsupported_mouse_effects() {
        use crate::games::{Game, Games, effective};
        let mut app = App::workspace(&Context::default());
        app.online = true;
        app.pid = DOCK;
        let pid = route(DOCK).pid;
        app.hardware
            .arrivals
            .insert(pid, Unit::new(pid, b"dock", 1));
        app.snap.slot = 1;
        let mut links = Games::new();
        for (id, name, level) in [("a.exe", "Video", 10), ("b.exe", "Browser", 70)] {
            for (target, zone, effect) in [
                (Target::Dock, DOCK_ZONE, 1),
                (Target::Mouse, route(DOCK).model.zones[0].0, 10),
            ] {
                app.library.profiles.push(Profile {
                    name: name.into(),
                    target,
                    lights: [(
                        zone,
                        Light {
                            level,
                            effect,
                            ..Default::default()
                        },
                    )]
                    .into(),
                    ..Default::default()
                });
            }
            links.insert(
                id.into(),
                Game {
                    program: Some(std::env::temp_dir().join(id)),
                    profile_lighting: [(Output::Dock, name.into()), (Output::Mouse, name.into())]
                        .into(),
                    ..Game::new_link()
                },
            );
        }
        let resolve = |app: &App, id: &str| {
            let path = std::env::temp_dir().join(id);
            app.game_lighting(&links, &effective(&links, &[], Some(&path)))
        };
        for (id, level) in [("a.exe", 10), ("b.exe", 70), ("a.exe", 10)] {
            let active = resolve(&app, id);
            assert_eq!(active.len(), 1);
            let Program::Zones(zones) = &active[&Output::Dock].program else {
                panic!("expected saved dock lighting")
            };
            assert_eq!(zones[&DOCK_ZONE].level, level);
        }
        assert!(resolve(&app, "outside.exe").is_empty());
        app.hardware.lighting_disabled = true;
        assert!(resolve(&app, "a.exe").is_empty());
        app.hardware.lighting_disabled = false;
        app.online = false;
        assert!(resolve(&app, "a.exe").is_empty());
        app.online = true;
        app.library.profiles.push(app.library.profiles[0].clone());
        assert!(
            resolve(&app, "a.exe").is_empty(),
            "Ambiguous saved dock profile"
        );
        assert_eq!(resolve(&app, "b.exe").len(), 1);
    }
    fn run(name: &str, targets: &[Output], game: bool) -> Run {
        Run {
            origin: Origin::default(),
            startup: None,
            title: name.into(),
            routes: BTreeMap::new(),
            targets: targets
                .iter()
                .copied()
                .map(|t| (t, Program::Preset(Light::default())))
                .collect(),
            game,
            start: Instant::now(),
        }
    }
    #[test]
    fn a_connected_device_without_a_way_to_light_it_says_why() {
        let mut app = App::workspace(&Context::default());
        let blade = Output::Product(0x029f);
        let why = |app: &App| match app.studio_devices().as_slice() {
            [] => None,
            [(t, DeviceState::Unusable(why))] => Some((*t, *why)),
            [(t, DeviceState::Checking)] => Some((*t, "Checking")),
            [(t, DeviceState::Live | DeviceState::Ready)] => Some((*t, "")),
            _ => panic!("Unexpected device list"),
        };
        assert_eq!(why(&app), None);
        app.hardware.connected = vec![0x029f];
        let (t, reason) = why(&app).unwrap();
        assert!(t == blade && reason.contains("connection"), "{reason}");
        let unit = Unit::new(0x029f, b"built in", 1);
        app.hardware.arrivals.insert(0x029f, unit);
        app.hardware.lighting_disabled = true;
        assert!(why(&app).unwrap().1.contains("Manage device lighting"));
        app.hardware.lighting_disabled = false;
        assert_eq!(why(&app), Some((blade, "Checking")));
        let panel = Panel::ambient_sample(0x029f, 5, 1, true);
        app.studio.panels.insert(0x029f, (unit, Ok(panel)));
        assert_eq!(why(&app), Some((blade, "")));
        // A device without lights is named only when the list is empty.
        app.hardware.connected.push(0x000e);
        assert_eq!(why(&app), Some((blade, "")));
        app.hardware.connected = vec![0x000e];
        app.studio.panels.clear();
        assert_eq!(
            why(&app),
            Some((Output::Product(0x000e), "No compatible lighting zones"))
        );
    }

    #[test]
    fn stop_names_the_devices_that_keep_their_last_colors() {
        let mut app = App::workspace(&Context::default());
        let own = tr("Give each device back its own lighting");
        assert_eq!(app.after_stop(), own);
        let blade = Output::Product(0x029f);
        app.studio.started(4, run("Studio", &[blade], false));
        assert!(!app.after_stop().contains(own));
        assert!(app.after_stop().starts_with(output_name(blade)));
        app.studio.started(5, run("Studio", &[Output::Dock], false));
        let both = app.after_stop();
        assert!(both.starts_with(own) && both.contains(output_name(blade)));
    }

    #[test]
    fn an_automatic_start_only_counts_where_the_worker_played_it() {
        let mut state = State::default();
        let both = [Output::Mouse, Output::Dock];
        state.pending = Some(Pending::Start(3, run("Studio", &both, false)));
        state.trim(2, &BTreeSet::new(), &BTreeMap::new());
        state.trim(3, &[Output::Dock].into(), &BTreeMap::new());
        let Some(Pending::Start(_, left)) = state.pending.take() else {
            panic!("the start is still on its way");
        };
        assert!(left.targets.keys().eq([&Output::Dock]));
        // A game covers the scene that should end.
        state.pending = Some(Pending::Stop(3, Some(Output::Dock), None));
        state.trim(3, &BTreeSet::new(), &BTreeMap::new());
        assert!(state.kept);

        // Only lighting from the Studio is the Studio's to end.
        let mut mine = run("Studio", &both, false);
        mine.origin = Origin::Edit;
        state.started(4, mine);
        state.started(5, run("Quick Effects", &[Output::Product(0x28d)], false));
        let mut draft = crate::studio::Timeline::default();
        draft.layers.truncate(1);
        assert!(state.uncovered(|t| lights(&draft, t)).is_empty());
        draft.layers[0].target = Some(Output::Dock);
        assert_eq!(
            state.uncovered(|t| lights(&draft, t)),
            [Output::Mouse].into()
        );
        draft.layers[0].visible = false;
        assert_eq!(state.uncovered(|t| lights(&draft, t)), both.into());
        state.started(6, run("Game", &both, true));
        assert_eq!(
            state.uncovered(|t| lights(&draft, t)),
            both.into(),
            "paused under a game"
        );
    }
    #[test]
    fn edits_during_a_game_reach_the_device_once_it_is_free() {
        use crate::studio::{Kind, Layer, Timeline};
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_auto_apply(true);
        let pid = 0x28d;
        let t = Output::Product(pid);
        let unit = Unit::new(pid, b"keyboard", 1);
        app.hardware.connected = vec![pid];
        app.hardware.arrivals.insert(pid, unit);
        app.studio
            .test_panel(pid, unit, Panel::static_sample(pid, 5));
        let program = |level| {
            saved_playback(&Timeline {
                level,
                layers: vec![Layer::new(Kind::Static, 4000)],
                ..Default::default()
            })
        };
        let edit = |app: &mut App, level| {
            let title = "Studio".to_owned();
            app.play_studio(title, &program(level), vec![t], BTreeSet::new(), true);
        };
        let finish = |app: &mut App| {
            assert!(app.studio.pending.is_some());
            app.pending = None;
            app.scene_result(Ok(()));
        };
        // The worker's answer while a game covers the device.
        let refuse = |app: &mut App| {
            let (Some(Pending::Start(id, _)) | Some(Pending::Stop(id, ..))) = app.studio.pending
            else {
                panic!("nothing was sent");
            };
            app.scene_reached(id, &BTreeSet::new(), &BTreeMap::new());
            finish(app);
        };
        let free = |app: &mut App| {
            app.studio.release(&[t].into());
            app.resume_held(&ctx);
        };
        let level = |app: &App| match &app.studio.running(t)?.1.targets[&t] {
            Program::Layers(timeline) => Some(timeline.level),
            _ => None,
        };
        edit(&mut app, 60);
        finish(&mut app);
        for next in [70, 80] {
            edit(&mut app, next);
            refuse(&mut app);
            app.resume_held(&ctx);
            assert!(app.studio.pending.is_none(), "the game still runs");
            assert_eq!(level(&app), Some(60));
        }
        free(&mut app);
        finish(&mut app);
        assert_eq!(level(&app), Some(80));
        assert!(app.studio.held.is_empty());

        // The edited lighting leaves the device out.
        app.play_studio("Studio".into(), &program(80), vec![], [t].into(), true);
        refuse(&mut app);
        assert_eq!(level(&app), Some(80));
        free(&mut app);
        finish(&mut app);
        assert!(level(&app).is_none() && app.studio.ended.is_empty());

        // The user's Stop ends what was waiting.
        edit(&mut app, 60);
        finish(&mut app);
        edit(&mut app, 70);
        refuse(&mut app);
        app.stop_playing_on(t);
        finish(&mut app);
        free(&mut app);
        assert!(app.studio.pending.is_none() && level(&app).is_none());

        // Asleep is not stopped, but other lighting is the user's choice.
        for (lost, ended) in [([t].into(), false), (BTreeSet::new(), true)] {
            edit(&mut app, 60);
            finish(&mut app);
            app.scene_tokens(&BTreeMap::new(), &lost);
            assert!(level(&app).is_none());
            assert_eq!(app.auto_apply_outputs(&program(70)).is_empty(), ended);
        }

        // After a game, the lighting from before goes on with its own clock.
        edit(&mut app, 60);
        finish(&mut app);
        let start = app.studio.running(t).unwrap().1.start;
        app.start_scene("Game".into(), [(t, program(10))].into(), true);
        finish(&mut app);
        assert_ne!(app.studio.running(t).unwrap().1.start, start);
        app.linked_lighting(&[]);
        finish(&mut app);
        assert_eq!(level(&app), Some(60));
        assert_eq!(app.studio.running(t).unwrap().1.start, start);

        // The same with a scene that is linked to the game.
        edit(&mut app, 60);
        finish(&mut app);
        app.start_scene("Game".into(), [(t, program(10))].into(), true);
        finish(&mut app);
        app.play_studio("Studio".into(), &program(90), vec![], [].into(), true);
        assert!(app.studio.pending.is_none());
        assert_eq!(level(&app), Some(10));
        app.linked_lighting(&[]);
        finish(&mut app);
        assert_eq!(level(&app), Some(90));

        // The device isn't ready the moment the game lets go of it.
        edit(&mut app, 50);
        refuse(&mut app);
        let panel = app.studio.panels.remove(&pid).unwrap();
        free(&mut app);
        assert!(app.studio.pending.is_none() && app.studio.held.contains_key(&t));
        app.studio.panels.insert(pid, panel);
        app.resume_held(&ctx);
        finish(&mut app);
        assert_eq!(level(&app), Some(50));
        // It doesn't wait forever.
        edit(&mut app, 40);
        refuse(&mut app);
        app.studio.panels.remove(&pid);
        free(&mut app);
        let long_ago = Instant::now().checked_sub(HELD_RETRY);
        app.studio.held.get_mut(&t).unwrap().tried = Some(long_ago.unwrap());
        app.resume_held(&ctx);
        assert!(app.studio.held.is_empty() && app.studio.pending.is_none());
    }
    #[test]
    fn a_failed_start_after_a_game_is_tried_again_but_not_forever() {
        use crate::studio::{Kind, Layer, Timeline};
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_auto_apply(true);
        let pid = 0x28d;
        let t = Output::Product(pid);
        let unit = Unit::new(pid, b"keyboard", 1);
        app.hardware.connected = vec![pid];
        app.hardware.arrivals.insert(pid, unit);
        let ready = |app: &mut App| {
            app.studio
                .test_panel(pid, unit, Panel::static_sample(pid, 5));
        };
        ready(&mut app);
        let program = |level| {
            saved_playback(&Timeline {
                level,
                layers: vec![Layer::new(Kind::Static, 4000)],
                ..Default::default()
            })
        };
        let answer = |app: &mut App, result: Result<(), String>| {
            assert!(app.studio.pending.is_some());
            app.pending = None;
            app.scene_result(result);
        };
        let level = |app: &App| match &app.studio.running(t)?.1.targets[&t] {
            Program::Layers(timeline) => Some(timeline.level),
            _ => None,
        };
        // The pause between two tries is over, and the device was read again.
        let later = |app: &mut App| {
            ready(app);
            app.studio.held.get_mut(&t).unwrap().again = None;
            app.resume_held(&ctx);
        };
        let game = |app: &mut App| {
            app.start_scene("Game".into(), [(t, program(10))].into(), true);
            answer(app, Ok(()));
        };
        let edit = |app: &mut App, level| {
            let title = "Studio".to_owned();
            app.play_studio(title, &program(level), vec![], [].into(), true);
            app.linked_lighting(&[]);
        };
        // The start that follows the game fails. The game's scene ends, and
        // then the edit is sent again until it plays.
        game(&mut app);
        edit(&mut app, 70);
        answer(&mut app, Err("No response".into()));
        ready(&mut app);
        app.linked_lighting(&[]);
        assert!(matches!(app.studio.pending, Some(Pending::Stop(..))));
        answer(&mut app, Ok(()));
        app.resume_held(&ctx);
        assert!(app.studio.pending.is_none(), "not right away");
        later(&mut app);
        answer(&mut app, Err("No response".into()));
        // The worker leaves it out of a start.
        later(&mut app);
        let Some(Pending::Start(id, _)) = app.studio.pending else {
            panic!("sent again");
        };
        app.scene_reached(id, &BTreeSet::new(), &[(t, "No response".into())].into());
        assert!(!app.studio.panels.contains_key(&pid), "read it again");
        answer(&mut app, Ok(()));
        assert!(level(&app).is_none() && app.studio.held.contains_key(&t));
        later(&mut app);
        answer(&mut app, Ok(()));
        assert_eq!(level(&app), Some(70));
        assert!(app.studio.held.is_empty());

        // It gives up at some point.
        game(&mut app);
        edit(&mut app, 80);
        answer(&mut app, Err("No response".into()));
        ready(&mut app);
        app.linked_lighting(&[]);
        answer(&mut app, Ok(()));
        for _ in 1..HELD_SENDS {
            later(&mut app);
            answer(&mut app, Err("No response".into()));
        }
        later(&mut app);
        assert!(app.studio.pending.is_none() && app.studio.held.is_empty());
    }
    #[test]
    fn an_edit_that_fails_on_one_device_says_why_and_is_sent_again() {
        use crate::studio::{Kind, Layer, Timeline};
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_auto_apply(true);
        let pids = [0x28d, 0x26c];
        let [a, b] = pids.map(Output::Product);
        let ready = |app: &mut App, pid| {
            let unit = Unit::new(pid, b"keyboard", 1);
            app.hardware.arrivals.insert(pid, unit);
            app.studio
                .test_panel(pid, unit, Panel::static_sample(pid, 5));
        };
        for pid in pids {
            app.hardware.connected.push(pid);
            ready(&mut app, pid);
        }
        let program = saved_playback(&Timeline {
            layers: vec![Layer::new(Kind::Static, 4000)],
            ..Default::default()
        });
        let answer = |app: &mut App| {
            assert!(app.studio.pending.is_some());
            app.pending = None;
            app.scene_result(Ok(()));
        };
        let why = |app: &App| {
            let list = app.studio_devices();
            list.into_iter().find_map(|(t, state)| match state {
                DeviceState::Refused(why) => Some((t, why)),
                _ => None,
            })
        };
        app.play_studio("Studio".into(), &program, vec![a, b], [].into(), true);
        let Some(Pending::Start(id, _)) = app.studio.pending else {
            panic!("the edit was sent");
        };
        app.scene_reached(id, &[a].into(), &[(b, "No response".into())].into());
        answer(&mut app);
        assert!(app.studio.running(a).is_some() && app.studio.running(b).is_none());
        assert!(!app.studio.panels.contains_key(&pids[1]), "read it again");
        ready(&mut app, pids[1]);
        assert_eq!(why(&app), Some((b, "No response".into())));
        assert_eq!(app.studio.held[&b].sends, 1);
        app.resume_held(&ctx);
        assert!(app.studio.pending.is_none(), "not right away");

        app.studio.held.get_mut(&b).unwrap().again = None;
        app.resume_held(&ctx);
        let Some(Pending::Start(_, run)) = &app.studio.pending else {
            panic!("sent again without another edit");
        };
        assert!(run.targets.keys().eq([&b]));
        answer(&mut app);
        assert!(app.studio.running(a).is_some() && app.studio.running(b).is_some());
        assert!(app.studio.held.is_empty() && why(&app).is_none());
    }
    #[test]
    fn a_scene_that_a_device_can_never_play_is_not_sent_again() {
        use crate::studio::{Kind, Layer, Timeline};
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_auto_apply(true);
        let pids = [0x28d, 0x26c];
        let [a, b] = pids.map(Output::Product);
        for pid in pids {
            let unit = Unit::new(pid, b"keyboard", 1);
            app.hardware.connected.push(pid);
            app.hardware.arrivals.insert(pid, unit);
            app.studio
                .test_panel(pid, unit, Panel::static_sample(pid, 5));
        }
        let program = saved_playback(&Timeline {
            layers: vec![Layer::new(Kind::Static, 4000)],
            ..Default::default()
        });
        let never = || scenes::KEEPS_WAVE.to_owned();
        for by_itself in [true, false] {
            for some in [true, false] {
                app.desk.message = None;
                let title = "Studio".to_owned();
                app.play_studio(title, &program, vec![a, b], [].into(), by_itself);
                let Some(Pending::Start(id, _)) = app.studio.pending else {
                    panic!("the scene was sent");
                };
                let mut left = BTreeSet::from([a]);
                let mut failed = BTreeMap::from([(b, never())]);
                if !some {
                    left.clear();
                    failed.insert(a, never());
                }
                app.scene_reached(id, &left, &failed);
                app.pending = None;
                app.scene_result(if some { Ok(()) } else { Err(never()) });
                app.resume_held(&ctx);
                assert!(app.studio.held.is_empty() && app.studio.pending.is_none());
                let list = app.studio_devices();
                let refused = list.iter().filter(
                    |(_, state)| matches!(state, DeviceState::Refused(why) if *why == never()),
                );
                assert_eq!(refused.count(), failed.len());
                // Only an answer to a press opens a dialog. It names the device.
                let told = app.desk.message.clone().unwrap_or_default();
                assert_eq!(told.is_empty(), by_itself);
                assert_eq!(told.contains(output_name(b)), !by_itself);
            }
        }
    }
    #[test]
    fn a_device_that_could_not_be_read_is_read_again_later() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.go(Screen::GamerRoom);
        let pid = 0x28d;
        let unit = Unit::new(pid, b"keyboard", 1);
        app.hardware.connected = vec![pid];
        app.hardware.arrivals.insert(pid, unit);
        for (failures, wait) in [(1, 15), (2, 30), (3, 60)] {
            app.poll_panels(&ctx);
            assert_eq!(app.studio.probing, Some((pid, unit)));
            app.pending = None;
            app.panel_result(pid, Err("No response".into()));
            app.poll_panels(&ctx);
            assert_eq!(app.studio.probing, None);
            let (at, count) = app.studio.unread.get_mut(&pid).unwrap();
            assert_eq!(*count, failures);
            *at = at.checked_sub(Duration::from_secs(wait)).unwrap();
        }
        app.poll_panels(&ctx);
        app.pending = None;
        app.panel_result(pid, Ok(Panel::static_sample(pid, 5)));
        assert!(app.studio.unread.is_empty());
    }
    #[test]
    fn switching_auto_apply_off_drops_its_waiting_edits() {
        use crate::studio::{Kind, Layer, Timeline};
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let pid = 0x28d;
        let t = Output::Product(pid);
        let unit = Unit::new(pid, b"keyboard", 1);
        app.hardware.connected = vec![pid];
        app.hardware.arrivals.insert(pid, unit);
        app.studio
            .test_panel(pid, unit, Panel::static_sample(pid, 5));
        let program = |level| {
            saved_playback(&Timeline {
                level,
                layers: vec![Layer::new(Kind::Static, 4000)],
                ..Default::default()
            })
        };
        let play = |app: &mut App, level, by_itself| {
            let targets = if app.studio.running(t).is_some_and(|(_, run)| run.game) {
                vec![]
            } else {
                vec![t]
            };
            let title = "Studio".to_owned();
            app.play_studio(title, &program(level), targets, [].into(), by_itself);
        };
        let finish = |app: &mut App| {
            assert!(app.studio.pending.is_some());
            app.pending = None;
            app.scene_result(Ok(()));
        };
        let level = |app: &App| match &app.studio.running(t)?.1.targets[&t] {
            Program::Layers(timeline) => Some(timeline.level),
            _ => None,
        };
        // A game covers the lighting from Apply, and the edit after it waits.
        app.test_auto_apply(true);
        play(&mut app, 60, false);
        finish(&mut app);
        play(&mut app, 70, true);
        let Some(Pending::Start(id, _)) = app.studio.pending else {
            panic!("the edit was sent");
        };
        app.scene_reached(id, &BTreeSet::new(), &BTreeMap::new());
        finish(&mut app);
        app.test_auto_apply(false);
        app.studio.release(&[t].into());
        app.resume_held(&ctx);
        assert!(app.studio.held.is_empty() && app.studio.pending.is_none());
        assert_eq!(level(&app), Some(60));

        // A scene linked to the game. What Apply sent comes back, whether the
        // edit changed the lighting or left the device out.
        for leave in [false, true] {
            app.test_auto_apply(true);
            app.start_scene("Game".into(), [(t, program(10))].into(), true);
            finish(&mut app);
            if leave {
                app.play_studio("Studio".into(), &program(80), vec![], [t].into(), true);
            } else {
                play(&mut app, 80, true);
            }
            assert!(app.studio.pending.is_none() && app.studio.held.contains_key(&t));
            app.test_auto_apply(false);
            app.linked_lighting(&[]);
            finish(&mut app);
            assert_eq!(level(&app), Some(60));
        }

        // What Auto apply was already playing comes back like any lighting
        // from before the game. Only the edit during the game doesn't.
        app.test_auto_apply(true);
        play(&mut app, 50, true);
        finish(&mut app);
        app.start_scene("Game".into(), [(t, program(10))].into(), true);
        finish(&mut app);
        play(&mut app, 80, true);
        app.test_auto_apply(false);
        app.linked_lighting(&[]);
        finish(&mut app);
        assert_eq!(level(&app), Some(50));

        // With Auto apply on, a device that was left out goes dark.
        app.test_auto_apply(true);
        app.start_scene("Game".into(), [(t, program(10))].into(), true);
        finish(&mut app);
        app.play_studio("Studio".into(), &program(80), vec![], [t].into(), true);
        app.linked_lighting(&[]);
        finish(&mut app);
        assert!(level(&app).is_none());
    }
    #[test]
    fn handing_off_a_receiver_prunes_live_pending_and_suspended_targets_only_on_that_route() {
        let mut state = State::default();
        let dock = Unit::new(DOCK, b"dock", 7);
        let keyboard = Unit::new(0x28d, b"other", 1);
        let keys = Output::Product(keyboard.pid);
        let scene = |game| {
            let mut r = run("Desk", &[Output::Mouse, Output::Dock, keys], game);
            r.routes = [
                (Output::Mouse, (DOCK, dock)),
                (Output::Dock, (DOCK, dock)),
                (keys, (keyboard.pid, keyboard)),
            ]
            .into();
            r
        };
        state.started(1, scene(false));
        state.started(2, scene(true));
        assert_eq!(state.paused.len(), 3);
        state.pending = Some(Pending::Start(3, scene(false)));
        state.relinquish(&[dock.folder()].into());
        let Some(Pending::Start(3, pending)) = &state.pending else {
            panic!()
        };
        for r in [pending, &state.current[&2], &state.paused[&keys]] {
            assert_eq!(r.targets.keys().copied().collect::<Vec<_>>(), [keys]);
            assert_eq!(r.routes[&keys], (keyboard.pid, keyboard));
            assert_eq!(r.routes.len(), 1);
        }
        assert_eq!(state.paused.len(), 1);
        state.pending = Some(Pending::Stop(
            2,
            Some(keys),
            Some(Box::new(scene(false).single(keys))),
        ));
        state.relinquish(&[keyboard.folder()].into());
        assert!(matches!(state.pending, Some(Pending::Stop(_, _, None))));
        assert!(state.current.is_empty() && state.paused.is_empty());
    }

    #[test]
    fn stale_panel_reply_does_not_disable_lighting_for_a_replacement() {
        let mut app = App::workspace(&Context::default());
        let pid = 0x28d;
        let old = Unit::new(pid, b"keyboard", 1);
        let new = Unit::new(pid, b"keyboard", 2);
        app.hardware.connected.push(pid);
        app.hardware.arrivals.insert(pid, new);
        app.studio.probing = Some((pid, old));
        app.panel_result(pid, Err("Reconnected".into()));
        assert!(!app.studio.panels.contains_key(&pid));
        app.studio.probing = Some((pid, new));
        app.panel_result(pid, Err("Unavailable".into()));
        assert!(app.studio.panels.contains_key(&pid));
    }
    #[test]
    fn a_paused_preview_cannot_resume_on_a_replugged_mouse() {
        let mut app = App::workspace(&Context::default());
        app.online = true;
        app.pid = WIRED;
        app.snap.slot = 1;
        let old = Unit::new(WIRED, b"mouse", 1);
        let mut manual = run("Manual", &[Output::Mouse], false);
        manual.routes.insert(Output::Mouse, (WIRED, old));
        app.studio.started(1, manual);
        app.studio.started(2, run("Game", &[Output::Mouse], true));
        let paused = app.studio.paused.remove(&Output::Mouse).unwrap();
        assert_eq!(paused.routes[&Output::Mouse], (WIRED, old));
        app.hardware
            .arrivals
            .insert(WIRED, Unit::new(WIRED, b"mouse", 2));
        assert!(app.scene_ready() && app.can_play_target(Output::Mouse));
        assert!(app.scene_supported(&paused.targets[&Output::Mouse], Output::Mouse));
        app.play_scene(paused);
        assert!(app.scene_ready());
        app.disconnect_mouse();
        assert!(app.studio.current.is_empty());
    }
    #[test]
    fn slot_switches_release_only_the_worker_outputs_they_stop() {
        let keyboard = Output::Product(0x28d);
        let targets = [Output::Mouse, Output::Dock, keyboard];
        for (model, pid, remaining) in [
            (WIRED, DOCK, vec![keyboard]),
            (0x28d, 0x28d, vec![Output::Mouse, Output::Dock]),
        ] {
            let mut state = State::default();
            state.started(1, run("Manual", &targets, false));
            let mut game = run("Game", &targets, true);
            game.routes
                .insert(keyboard, (0x28d, Unit::new(0x28d, b"keyboard", 1)));
            for (&target, program) in &game.targets {
                state.requested.insert(
                    target,
                    Link {
                        game: "game.exe".into(),
                        name: game.title.clone(),
                        program: program.clone(),
                    },
                );
            }
            state.started(2, game);
            state.switching(model, pid);
            assert_eq!(state.requested.len(), remaining.len());
            assert_eq!(state.paused.len(), remaining.len());
            assert!(state.retiring(&state.requested).is_none());
            for target in remaining {
                assert_eq!(state.paused[&target].title, "Manual");
                assert!(state.requested.contains_key(&target));
                let (next, id) = state.retiring(&BTreeMap::new()).unwrap();
                assert_eq!(id, 2);
                state.stopped(id, Some(next));
            }
            assert!(state.current.is_empty());
        }
    }

    #[test]
    fn implicit_stop_matches_the_original_connection_and_arrival() {
        let mut app = App::workspace(&Context::default());
        let (a, b) = (0x00a7, 0x00a8);
        let target = Output::Product(PRODUCTS[&a].model);
        assert_eq!(PRODUCTS[&a].model, PRODUCTS[&b].model);
        let unit = Unit::new(a, b"mouse", 1);
        app.hardware.connected = vec![a, b];
        app.hardware.arrivals.insert(a, unit);
        app.hardware.arrivals.insert(b, Unit::new(b, b"other", 1));
        let mut preview = run("Manual", &[target], false);
        preview.routes.insert(target, (a, unit));
        app.studio.started(1, preview);
        assert!(app.scene_on_connection(target, a));
        assert!(!app.scene_on_connection(target, b));
        app.hardware.arrivals.insert(a, Unit::new(a, b"mouse", 2));
        assert!(!app.scene_on_connection(target, a));
        assert!(app.playing_on(target));
    }

    #[test]
    fn losing_a_second_connection_preserves_the_first_connections_preview() {
        let model = PRODUCTS[&0xa7].model;
        let other = PRODUCTS
            .values()
            .find(|p| p.model == model && p.pid != 0xa7)
            .unwrap();
        let output = Output::Product(model);
        let mut state = State::default();
        let mut preview = run("Manual", &[output], false);
        preview
            .routes
            .insert(output, (0xa7, Unit::new(0xa7, b"mouse", 1)));
        state.started(1, preview);
        state.disconnected(other.pid);
        assert_eq!(state.running(output).unwrap().0, 1);
        state.disconnected(0xa7);
        assert!(state.running(output).is_none());
    }

    #[test]
    fn failed_link_changes_retire_the_previous_game_but_never_a_manual_override() {
        let t = Output::Mouse;
        let mut state = State::default();
        state.started(1, run("Old", &[t], true));
        let wanted = BTreeMap::from([(
            t,
            Link {
                game: "game.exe".into(),
                name: "Next".into(),
                program: Program::Preset(Light {
                    level: 37,
                    ..Default::default()
                }),
            },
        )]);
        assert!(state.retiring(&wanted).is_none());
        // The worker rejected the replacement and the old token survived.
        state.requested = wanted.clone();
        assert_eq!(state.retiring(&wanted), Some((t, 1)));
        // A failed resume must also release the game after the request is gone.
        state.requested.clear();
        assert_eq!(state.retiring(&BTreeMap::new()), Some((t, 1)));
        state.started(2, run("Manual", &[t], false));
        assert!(state.retiring(&BTreeMap::new()).is_none());
    }

    #[test]
    fn game_can_pause_one_target_but_a_manual_change_cancels_restore() {
        let mut s = State::default();
        s.started(1, run("Both", &[Output::Mouse, Output::Dock], false));
        s.started(2, run("Linked", &[Output::Mouse], true));
        assert_eq!(s.running(Output::Mouse).unwrap().0, 2);
        assert_eq!(s.running(Output::Dock).unwrap().0, 1);
        assert_eq!(s.paused[&Output::Mouse].title, "Both");
        s.started(3, run("Nested", &[Output::Mouse], true));
        assert_eq!(s.paused[&Output::Mouse].title, "Both");
        s.started(4, run("User", &[Output::Mouse], false));
        assert!(s.paused.is_empty());
        s.stopped(3, None);
        assert_eq!(s.running(Output::Mouse).unwrap().0, 4);
        s.started(5, run("Again", &[Output::Dock], true));
        s.tokens(&BTreeMap::from([(Output::Mouse, 4)]));
        assert!(s.paused.is_empty() && s.running(Output::Dock).is_none());
    }
}
