//! Live scene ownership for the room, device pages and linked games.
use super::*;
mod selection;
use crate::catalog::{
    PRODUCTS,
    scenes::{self, Panel},
    units::Unit,
};
use crate::studio::{Group, Output, Program};
pub(super) use selection::Choose;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Instant,
};
pub(super) const UNSUPPORTED: &str = "This model can't play effects yet.";
/// A device in the Studio list. Say why one can't play instead of hiding it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RoomDevice {
    pub output: Output,
    pub name: &'static str,
    pub state: RoomState,
    /// What to expect from a device that can play.
    pub note: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RoomState {
    Live,
    Ready,
    Checking,
    Unavailable(String),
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

#[derive(Clone, PartialEq, Eq)]
struct Link {
    game: String,
    name: String,
    program: Program,
}
#[derive(Clone)]
struct Run {
    title: String,
    targets: BTreeMap<Output, Program>,
    // A model may be visible through multiple connections. A suspended
    // preview belongs to the exact connection on which it was started.
    routes: BTreeMap<Output, (u16, Unit)>,
    game: bool,
    start: Instant,
    /// Requested devices that were left out before starting.
    skipped: scenes::Failures,
    /// Follows an edit of lighting that already plays.
    edit: bool,
}
impl Run {
    fn single(&self, t: Output) -> Self {
        Self {
            targets: BTreeMap::from([(t, self.targets[&t].clone())]),
            skipped: Default::default(),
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
/// Reads that may fail right after a device is plugged in.
const QUICK_READS: u8 = 3;
enum Pending {
    Start(u64, Run),
    Stop(u64, Option<Output>),
}
#[derive(Default)]
pub(super) struct State {
    panels: BTreeMap<u16, Result<Panel, String>>,
    probing: Option<(u16, Unit)>,
    /// Failed reads in a row for each connection, and when the last one ended.
    failures: BTreeMap<u16, (u8, Instant)>,
    token: u64,
    current: BTreeMap<u64, Run>,
    paused: BTreeMap<Output, Run>,
    pending: Option<Pending>,
    requested: BTreeMap<Output, Link>,
    /// Scenes to stop as soon as the worker is free, one at a time.
    release: BTreeSet<u64>,
    /// The scene that the pending one takes over from.
    replaces: Option<u64>,
}
#[cfg(test)]
impl State {
    pub(super) fn panel_sample(&mut self, pid: u16, panel: Panel) {
        self.panels.insert(pid, Ok(panel));
    }
    pub(super) fn start_sample(&mut self, id: u64, targets: BTreeMap<Output, Program>) {
        let run = Run {
            title: "Studio".into(),
            targets,
            routes: BTreeMap::new(),
            game: false,
            start: Instant::now(),
            skipped: Default::default(),
            edit: false,
        };
        self.pending = Some(Pending::Start(id, run));
    }
}
impl State {
    fn running(&self, t: Output) -> Option<(u64, &Run)> {
        self.current
            .iter()
            .find(|(_, run)| run.targets.contains_key(&t))
            .map(|(&id, run)| (id, run))
    }
    pub(super) fn tokens(&mut self, tokens: &BTreeMap<Output, u64>) {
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
    fn started(&mut self, id: u64, run: Run) {
        for &t in run.targets.keys() {
            if run.game {
                if let Some((_, old)) = self.running(t)
                    && !old.game
                {
                    self.paused.insert(t, old.single(t));
                }
            } else {
                self.paused.remove(&t);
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
        self.panels.remove(&pid);
        self.failures.remove(&pid);
        if let Some(p) = PRODUCTS.get(&pid) {
            self.forget(Output::Product(p.model), pid);
            // The dongle could not reach a keyboard on its cable. Now it can.
            let same = |id: &u16| PRODUCTS.get(id).is_some_and(|q| q.model == p.model);
            self.panels.retain(|id, r| r.is_ok() || !same(id));
            self.failures.retain(|id, _| !same(id));
        }
    }
    /// How long to wait before a failed read is tried again. A device needs a
    /// moment after it is plugged in, and one on a dongle can wake up later.
    fn patience(&self, pid: u16, wireless: bool) -> Option<Duration> {
        let (count, at) = self.failures.get(&pid)?;
        let wait = if *count <= QUICK_READS {
            2
        } else if wireless {
            15
        } else {
            return None;
        };
        Some(Duration::from_secs(wait).saturating_sub(at.elapsed()))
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
    }
    pub(super) fn refresh_panel(&mut self, pid: u16) {
        self.panels.remove(&pid);
    }
    pub(super) fn retry(&mut self) {
        self.panels.retain(|_, p| p.is_ok());
        self.failures.clear();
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
                | Screen::Modules
                | Screen::Shortcuts
                | Screen::Games
                | Screen::LinkedDevices
        ) || self.desk.games_open;
        for &pid in &self.hardware.connected {
            let known = match self.studio.panels.get(&pid) {
                None => false,
                Some(Ok(_)) => true,
                // Another connection may already light the same device.
                Some(Err(_)) => {
                    let p = &PRODUCTS[&pid];
                    let wireless =
                        p.variant == "Receiver" || self.hardware.radios.contains_key(&pid);
                    match self.studio.patience(pid, wireless) {
                        Some(wait) if self.panel(p.model).is_none() => {
                            if !wait.is_zero() {
                                ctx.request_repaint_after(wait);
                            }
                            !wait.is_zero()
                        }
                        _ => true,
                    }
                }
            };
            if known || !scenes::candidate(pid) || !self.hardware.allows_lighting(pid) {
                continue;
            }
            let output = Output::Product(PRODUCTS[&pid].model);
            let accessory = self.page == Screen::Product
                && self.product.opened(pid)
                && (crate::studio::quick::handles(pid) || scenes::dock::supported(pid));
            if !editing
                && !accessory
                && !self.game_links().values().any(|r| {
                    !r.removed
                        && (r.scenes.contains_key(&output)
                            || r.profile_lighting.contains_key(&output))
                })
                && !self.global_links().iter().any(|l| l.uses_output(output))
            {
                continue;
            }
            if self
                .playback
                .get(&pid)
                .is_some_and(|s| s.replacing() != 0 && s.needs_mode())
            {
                continue;
            }
            let Some(unit) = self.hardware.arrival(pid) else {
                continue;
            };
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
            if r.is_ok() {
                self.studio.failures.remove(&pid);
            } else {
                let failed = self
                    .studio
                    .failures
                    .entry(pid)
                    .or_insert((0, Instant::now()));
                *failed = (failed.0.saturating_add(1), Instant::now());
            }
            self.studio.panels.insert(pid, r);
        }
    }
    fn prepared_panel(&self, model: u16) -> Option<Panel> {
        let prefs = self
            .library
            .products
            .get(&model)
            .and_then(|s| s.preferences.get(&s.selected));
        Some(self.panel(model)?.clone().with_cables(prefs))
    }
    pub(super) fn studio_map(
        &self,
        t: Output,
    ) -> Option<(u8, bool, Option<crate::studio::layout::Layout>)> {
        match t {
            Output::Product(model) => {
                let panel = self.prepared_panel(model)?;
                let (id, live) = panel.lighting_map()?;
                Some((id, live, panel.port_map()))
            }
            Output::Mouse | Output::Dock => Some((0, false, None)),
        }
    }
    /// A dongle stays connected while its device runs on the cable, and then
    /// it cannot reach the device. So the cable goes first where it works.
    fn lighting_connection(&self, model: u16) -> Option<u16> {
        let working = |main: bool| {
            self.hardware.connected.iter().copied().find(|pid| {
                PRODUCTS.get(pid).is_some_and(|p| {
                    p.model == model
                        && p.variant != "Shared"
                        && !p.dedicated()
                        && (!main || p.variant == "Main")
                }) && scenes::candidate(*pid)
                    && !matches!(self.studio.panels.get(pid), Some(Err(_)))
            })
        };
        let usual = self.hardware.profile_connection(model);
        let failed = |pid: &u16| matches!(self.studio.panels.get(pid), Some(Err(_)));
        working(true)
            .or_else(|| usual.filter(|pid| !failed(pid)))
            .or_else(|| working(false))
            .or(usual)
    }
    fn panel(&self, model: u16) -> Option<&Panel> {
        let pid = self.lighting_connection(model)?;
        self.studio
            .panels
            .get(&pid)?
            .as_ref()
            .ok()
            .filter(|_| self.hardware.allows_lighting(pid))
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
    pub(super) fn recheck_lighting(&mut self) {
        self.studio.retry();
    }
    pub(super) fn room_devices(&self) -> Vec<RoomDevice> {
        let mut list = Vec::<RoomDevice>::new();
        for output in [Output::Mouse, Output::Dock] {
            if self.can_play_target(output) {
                list.push(RoomDevice {
                    output,
                    name: output.name(),
                    state: self.room_state(output, RoomState::Ready),
                    note: None,
                });
            }
        }
        for &pid in &self.hardware.connected {
            let Some(p) = PRODUCTS.get(&pid) else {
                continue;
            };
            let output = Output::Product(p.model);
            let lit = scenes::candidate(pid)
                || matches!(p.family, "Keyboard" | "Mouse" | "Mouse mat" | "Laptop");
            if !lit
                || p.dedicated()
                || p.variant == "Shared"
                || list.iter().any(|d| d.output == output)
            {
                continue;
            }
            // Show the connection that lights the device, not the first one.
            let pid = self.lighting_connection(p.model).unwrap_or(pid);
            let problem = self.lighting_problem(output);
            let mut note = None;
            let state = if self.hardware.lighting_disabled {
                RoomState::Unavailable("Turn on Manage device lighting in Settings.".into())
            } else if !scenes::candidate(pid) {
                RoomState::Unavailable(UNSUPPORTED.into())
            } else if !self.hardware.allows_lighting(pid) {
                RoomState::Unavailable(problem.unwrap_or_else(|| "Lighting is not ready.".into()))
            } else {
                match self.studio.panels.get(&pid) {
                    None => RoomState::Checking,
                    // It was just plugged in and is tried again by itself.
                    Some(Err(_))
                        if self
                            .studio
                            .failures
                            .get(&pid)
                            .is_some_and(|f| f.0 <= QUICK_READS) =>
                    {
                        RoomState::Checking
                    }
                    Some(Err(why)) => RoomState::Unavailable(why.clone()),
                    Some(Ok(_)) => {
                        note = problem;
                        self.room_state(output, RoomState::Ready)
                    }
                }
            };
            list.push(RoomDevice {
                output,
                name: p.name,
                state,
                note,
            });
        }
        list.sort_by_key(|d| d.name);
        list
    }
    /// Other lighting software that can replace the colors.
    pub(super) fn lighting_rivals(&self) -> Option<String> {
        scenes::rivals::warning()
    }
    fn room_state(&self, output: Output, other: RoomState) -> RoomState {
        if self.playing_on(output) {
            RoomState::Live
        } else {
            other
        }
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
            v.insert(name.clone(), Program::Layers(t.clone()));
        }
        v
    }
    pub(super) fn lighting_profile(&self, target: Output, name: &str) -> Option<Program> {
        if self.hardware.lighting_disabled {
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
        self.pending.is_none()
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
            title,
            targets,
            routes: BTreeMap::new(),
            game,
            start: Instant::now(),
            skipped: Default::default(),
            edit: false,
        });
    }
    /// Send an edit of lighting that plays. It never takes over foreign
    /// lighting and never asks.
    pub(super) fn update_scene(&mut self, title: String, mut targets: BTreeMap<Output, Program>) {
        targets
            .retain(|&t, _| self.studio.running(t).is_some() || self.needs_takeover(t).is_none());
        self.play_scene(Run {
            title,
            targets,
            routes: BTreeMap::new(),
            game: false,
            start: Instant::now(),
            skipped: Default::default(),
            edit: true,
        });
    }
    /// Start from a visible Play button. Only this may replace another app's
    /// custom lighting.
    pub(super) fn request_scene(&mut self, title: String, targets: BTreeMap<Output, Program>) {
        let mut run = Run {
            title,
            targets,
            routes: BTreeMap::new(),
            game: false,
            start: Instant::now(),
            skipped: Default::default(),
            edit: false,
        };
        let takeover = !self.takeovers(&run).is_empty();
        if !takeover {
            self.play_scene(run);
        } else if let Some(group) = self.group(&mut run, true) {
            self.launch(run, group);
        }
    }
    /// Devices that show lighting from elsewhere. Our own scenes never do.
    fn takeovers(&self, run: &Run) -> Vec<Output> {
        run.targets
            .keys()
            .copied()
            .filter(|&t| self.needs_takeover(t).is_some() && self.studio.running(t).is_none())
            .collect()
    }
    pub(super) fn needs_takeover(&self, t: Output) -> Option<scenes::Takeover> {
        let Output::Product(model) = t else {
            return None;
        };
        self.panel(model)?.takeover()
    }
    /// Why a connected device cannot play, or only plays whole zones.
    /// `None` for a fully available device or one that is not connected.
    pub(super) fn lighting_problem(&self, t: Output) -> Option<String> {
        let Output::Product(model) = t else {
            return None;
        };
        let pid = self.lighting_connection(model)?;
        if self.hardware.lighting_disabled {
            return Some("Manage device lighting is off in Settings → UnSynapsed.".into());
        }
        if !self.hardware.allows_lighting(pid) {
            return Some(
                "Windows Dynamic Lighting controls this device. Switch it to UnSynapsed in Settings → UnSynapsed → Device lighting."
                    .into(),
            );
        }
        if !scenes::candidate(pid) {
            return Some("This connection has no live lighting.".into());
        }
        match self.studio.panels.get(&pid) {
            None => Some("Checking lighting…".into()),
            Some(Err(reason)) => Some(reason.clone()),
            Some(Ok(panel)) if panel.experimental() => Some(
                "Individual lights are experimental on this model. Check the device for the result."
                    .into(),
            ),
            Some(Ok(panel)) => panel
                .frames_blocked()
                .map(|why| format!("Only whole zones are available: {why}.")),
        }
    }
    fn play_scene(&mut self, mut run: Run) {
        for t in self.takeovers(&run) {
            run.targets.remove(&t);
            run.skipped.insert(
                t,
                "Press Apply in Studio to replace its current lighting.".into(),
            );
        }
        if run.targets.is_empty() && !run.skipped.is_empty() {
            self.msg =
                "The current lighting cannot be restored. Press Apply in Studio to replace it."
                    .into();
            return;
        }
        if let Some(group) = self.group(&mut run, false) {
            self.launch(run, group);
        }
    }
    /// Leaves out devices that cannot play, so they never stop the others.
    fn group(&mut self, run: &mut Run, takeover: bool) -> Option<Group> {
        if !self.scene_ready() {
            return None;
        }
        run.targets.retain(|&target, p| {
            let playable = self.can_play_target(target) && self.scene_supported(p, target);
            if !playable {
                let reason = self
                    .lighting_problem(target)
                    .unwrap_or_else(|| "This device cannot play this effect.".into());
                run.skipped.insert(target, reason);
            }
            playable
        });
        let mut panels = BTreeMap::new();
        let mut changed = Vec::new();
        let mut unknown = false;
        for &target in run.targets.keys() {
            let panel = if let Output::Product(model) = target {
                self.prepared_panel(model).map(|panel| (model, panel))
            } else {
                None
            };
            let pid = match (&panel, target) {
                (Some((_, panel)), _) => Some(panel.pid),
                (None, Output::Product(_)) => None,
                _ => Some(route(self.pid).pid),
            };
            // A preview or a question belongs to the exact connection it was
            // made for. A device that was replugged since is left out.
            let current = pid.and_then(|pid| Some((pid, self.hardware.arrival(pid)?)));
            unknown |= current.is_none();
            match current {
                Some(at) if *run.routes.entry(target).or_insert(at) == at => {
                    panels.extend(panel);
                }
                _ => changed.push(target),
            }
        }
        for target in changed {
            run.targets.remove(&target);
            run.skipped
                .insert(target, "Refresh the device before starting a scene.".into());
        }
        run.routes.retain(|t, _| run.targets.contains_key(t));
        if run.targets.is_empty() {
            if unknown {
                self.info("Refresh the device before starting a scene.");
            }
            return None;
        }
        self.studio.token = self.studio.token.wrapping_add(1).max(1);
        let token = self.studio.token;
        let replacing = run
            .targets
            .keys()
            .filter_map(|&t| Some((t, self.studio.running(t)?.0)))
            .collect();
        Some(Group {
            pid: self.pid,
            panels,
            slot: self.snap.slot,
            token,
            targets: run.targets.clone(),
            replacing,
            start: run.start,
            takeover,
        })
    }
    fn launch(&mut self, run: Run, group: Group) {
        let token = group.token;
        self.send(Job::Scene(group, run.routes.values().copied().collect()));
        if self.pending.is_some() {
            self.studio.pending = Some(Pending::Start(token, run));
        }
    }
    fn stop_scene(&mut self, id: u64, only: Option<Output>) {
        if self.pending.is_some() || self.studio.pending.is_some() {
            return;
        }
        self.send(Job::StopScene(id, only));
        if self.pending.is_some() {
            self.studio.pending = Some(Pending::Stop(id, only));
        }
    }
    /// Lighting that was started by hand, not by a game.
    pub(super) fn studio_live(&self) -> bool {
        let starting = matches!(&self.studio.pending, Some(Pending::Start(_, r)) if !r.game);
        starting || self.studio.current.values().any(|r| !r.game)
    }
    pub(super) fn stop_studio(&mut self) {
        self.studio_released();
        let s = &mut self.studio;
        // A linked game must not bring stopped lighting back when it ends.
        s.paused.clear();
        let manual = s.current.iter().filter(|(_, r)| !r.game);
        s.release.extend(manual.map(|(&id, _)| id));
        if let Some(Pending::Start(id, run)) = &s.pending
            && !run.game
        {
            s.release.insert(*id);
        }
        self.release_scenes();
    }
    pub(super) fn starting(&self) -> Option<u64> {
        match &self.studio.pending {
            Some(Pending::Start(id, _)) => Some(*id),
            _ => None,
        }
    }
    pub(super) fn plays(&self, id: u64) -> bool {
        self.studio.current.contains_key(&id)
    }
    /// Nothing else is lighting this device.
    pub(super) fn yields(&self, t: Output, to: Option<u64>) -> bool {
        self.studio.running(t).is_none_or(|(id, _)| Some(id) == to)
    }
    /// Once the pending scene plays, stop what is left of an earlier one.
    pub(super) fn take_over(&mut self, id: Option<u64>) {
        self.studio.replaces = id;
    }
    pub(super) fn release_scene(&mut self, id: u64) {
        self.studio.release.insert(id);
    }
    pub(super) fn release_scenes(&mut self) {
        if self.stopped || self.pending.is_some() || self.studio.pending.is_some() {
            return;
        }
        let s = &mut self.studio;
        s.release.retain(|id| s.current.contains_key(id));
        if let Some(&id) = s.release.first() {
            self.stop_scene(id, None);
        }
    }
    pub(super) fn scene_result(&mut self, result: Result<scenes::Started, String>) {
        let Some(op) = self.studio.pending.take() else {
            return;
        };
        match op {
            Pending::Start(token, mut run) if result.is_ok() => {
                let scenes::Started {
                    mut failed,
                    unconfirmed,
                } = result.clone().unwrap_or_default();
                run.targets.retain(|t, _| !failed.contains_key(t));
                run.routes.retain(|t, _| run.targets.contains_key(t));
                self.inspect_again(failed.keys().copied());
                failed.append(&mut run.skipped);
                self.notify_scene(&run.title);
                self.msg = format!("Playing “{}”", run.title);
                if !failed.is_empty() {
                    let missing = scenes::describe(&failed);
                    if run.game || run.edit {
                        self.msg.push_str(&format!(". Not playing on {missing}"));
                    } else {
                        self.info(format!(
                            "Playing “{}”, but not on every device.\n{missing}",
                            run.title
                        ));
                    }
                }
                if !unconfirmed.is_empty() {
                    let names: Vec<_> = unconfirmed.iter().map(|t| t.name()).collect();
                    self.msg.push_str(&format!(
                        ". Not confirmed by {}. Check its lights",
                        names.join(", ")
                    ));
                }
                self.studio.started(token, run);
                self.studio.release.extend(self.studio.replaces.take());
            }
            Pending::Start(_, run) => {
                self.studio.replaces = None;
                self.inspect_again(run.targets.into_keys());
            }
            Pending::Stop(token, only) => {
                self.studio.stopped(token, only);
                // The next check sees what the device shows now.
                self.studio
                    .panels
                    .retain(|_, p| !matches!(p, Ok(p) if p.takeover().is_some()));
                self.msg = "Stopped live lighting.".into();
            }
        }
        if let Err(e) = result {
            self.studio_released();
            self.info(e);
        }
    }
    /// Read these devices again so a retry starts from their real state.
    fn inspect_again(&mut self, targets: impl Iterator<Item = Output>) {
        for t in targets {
            if let Output::Product(model) = t
                && let Some(pid) = self.lighting_connection(model)
            {
                self.studio.panels.remove(&pid);
            }
        }
    }
    /// Reasons that connected devices cannot play or only play whole zones.
    fn lighting_problems(&self) -> Vec<(&'static str, String)> {
        self.hardware
            .connected
            .iter()
            .filter(|&&pid| scenes::candidate(pid))
            .filter_map(|pid| PRODUCTS.get(pid))
            .filter_map(|p| Some((p.name, self.lighting_problem(Output::Product(p.model))?)))
            .chain(scenes::rivals::warning().map(|text| (tr("Other apps"), text)))
            .collect()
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
                if !self.can_play_target(target) {
                    continue;
                }
                let program = if rule.profile_lighting.contains_key(&target) {
                    self.lighting_profile(target, name)
                } else {
                    self.timelines()
                        .get(name)
                        .cloned()
                        .map(Program::Layers)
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
            || self.desk.games_open
            || self.welcome.is_some()
        {
            return;
        }
        let wanted = self.game_lighting(self.game_links(), running);
        // Only a scene still owned by that game can resume a previous
        // manual scene. A manual stop or an external write wins on exit.
        self.studio.requested.retain(|t, _| wanted.contains_key(t));
        if let Some((target, id)) = self.studio.retiring(&wanted) {
            if let Some(previous) = self.studio.paused.remove(&target) {
                self.play_scene(previous);
            }
            // If resuming isn't possible, or a queued resume failed on
            // the previous tick, release just this game's original token.
            if self.studio.pending.is_none() {
                self.stop_scene(id, Some(target));
            }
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
    pub(super) fn can_play_target(&self, t: Output) -> bool {
        if self.hardware.lighting_disabled {
            return false;
        }
        match t {
            Output::Mouse => self.online && self.snap.slot > 0,
            Output::Dock => self.online && self.snap.slot > 0 && route(self.pid).paired().is_some(),
            Output::Product(model) => self.panel(model).is_some(),
        }
    }
    pub(super) fn scene_supported(&self, p: &Program, t: Output) -> bool {
        let selected = p.for_output(t);
        let p = selected.as_ref();
        if let Output::Product(model) = t {
            return self.panel(model).is_some_and(|panel| panel.supports(p));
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
    pub(super) fn stop_playing_on(&mut self, target: Output) {
        if let Some((id, _)) = self.studio.running(target) {
            self.stop_scene(id, Some(target))
        }
    }
    pub(super) fn run_port_lighting(&mut self, target: Output, program: Program) {
        self.start_scene("Quick Effects".into(), [(target, program)].into(), false)
    }
    pub(super) fn play_profile_scene(&mut self, target: Output, name: String) {
        if self.hardware.lighting_disabled {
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
        if let Some((id, run)) = self.studio.running(target)
            && run.title == name
        {
            self.stop_scene(id, Some(target));
        } else if self.can_play_target(target)
            && let Some(p) = self
                .room_scenes()
                .remove(&name)
                .filter(|p| self.scene_supported(p, target))
        {
            self.start_scene(name, BTreeMap::from([(target, p)]), false);
        }
    }
    pub(super) fn scene_stop_controls(&mut self, ui: &mut Ui) {
        let mut stop = None;
        for (&id, run) in &self.studio.current {
            ui.horizontal_wrapped(|ui| {
                let destination = run
                    .targets
                    .keys()
                    .map(|t| t.name())
                    .collect::<Vec<_>>()
                    .join(" + ");
                ui.colored_label(accent(), format!("{destination} · {}", run.title));
                if ui
                    .add_enabled(self.pending.is_none(), Button::new(tr("Stop")))
                    .clicked()
                {
                    stop = Some(id);
                }
            });
        }
        if let Some(id) = stop {
            self.stop_scene(id, None);
        }
    }
    /// Connected devices that can play this program now.
    fn playable(&self, program: &Program) -> Vec<Output> {
        self.scene_outputs()
            .into_iter()
            .filter(|&t| self.can_play_target(t) && self.scene_supported(program, t))
            .collect()
    }
    pub(super) fn scene_play_controls(&mut self, ui: &mut Ui, name: &str, program: Program) {
        let targets = self.playable(&program);
        for (device, reason) in self.lighting_problems() {
            caption(ui, format!("{} · {}", device, notice(reason)));
        }
        if targets.is_empty() {
            return;
        }
        caption(
            ui,
            tr("Play live until stopped or the active slot changes. Stored lighting stays intact."),
        );
        ui.horizontal_wrapped(|ui| {
            for &target in &targets {
                let label = match target {
                    Output::Mouse => tr("Play on mouse").to_owned(),
                    Output::Dock => tr("Play on dock").to_owned(),
                    Output::Product(_) => trf!("Play on {0}", output_name(target)),
                };
                if ui
                    .add_enabled(self.scene_ready(), Button::new(label))
                    .clicked()
                {
                    self.request_scene(name.into(), BTreeMap::from([(target, program.clone())]));
                }
            }
            if targets.len() > 1 && primary(ui, tr("Play in sync"), self.scene_ready()) {
                self.request_scene(
                    name.into(),
                    targets.iter().map(|t| (*t, program.clone())).collect(),
                );
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_dongle_is_read_again_by_itself_and_after_the_cable_is_gone() {
        const CABLE: u16 = 0x02d7;
        const DONGLE: u16 = 0x02d5;
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.online = false;
        app.welcome = None;
        app.page = Screen::GamerRoom;
        app.hardware.connected = vec![DONGLE];
        let unit = Unit::new(DONGLE, b"dongle", 1);
        app.hardware.arrivals.insert(DONGLE, unit);
        let fail = |app: &mut App| {
            app.studio.probing = Some((DONGLE, unit));
            app.panel_result(DONGLE, Err("device status 4".into()));
        };
        for n in 1..=QUICK_READS {
            fail(&mut app);
            assert_eq!(app.room_devices()[0].state, RoomState::Checking);
            assert_eq!(app.studio.failures[&DONGLE].0, n);
            assert!(app.studio.patience(DONGLE, false).is_some());
        }
        fail(&mut app);
        assert!(matches!(
            app.room_devices()[0].state,
            RoomState::Unavailable(_)
        ));
        // Only a wireless device can still turn up later.
        assert!(app.studio.patience(DONGLE, false).is_none());
        assert!(app.studio.patience(DONGLE, true).unwrap() > Duration::from_secs(10));
        // Without the cable, the dongle starts over.
        app.studio.disconnected(CABLE);
        assert!(app.studio.panels.is_empty() && app.studio.failures.is_empty());
        assert_eq!(app.room_devices()[0].state, RoomState::Checking);
    }

    #[test]
    fn focus_changes_use_saved_dock_light_independently_of_unsupported_mouse_effects() {
        use crate::games::{Game, Games, effective};
        let mut app = App::workspace(&Context::default());
        app.online = true;
        app.pid = DOCK;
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
            title: name.into(),
            routes: BTreeMap::new(),
            targets: targets
                .iter()
                .copied()
                .map(|t| (t, Program::Preset(Light::default())))
                .collect(),
            game,
            start: Instant::now(),
            skipped: Default::default(),
            edit: false,
        }
    }
    #[test]
    fn stop_covers_every_scene_started_by_hand_but_no_game() {
        let mut app = App::workspace(&Context::default());
        assert!(!app.studio_live());
        let two = [Output::Mouse, Output::Product(0xc0)];
        app.studio.started(1, run("One", &two, false));
        app.studio.started(2, run("Linked", &[Output::Mouse], true));
        assert!(app.studio.paused.contains_key(&Output::Mouse));
        // Another scene is on its way to the devices when Stop is pressed.
        let next = run("Two", &[Output::Dock], false);
        app.studio.pending = Some(Pending::Start(3, next));
        app.stop_studio();
        assert_eq!(app.studio.release, BTreeSet::from([1, 3]));
        assert!(app.studio.paused.is_empty());
        app.scene_result(Ok(Default::default()));
        assert!(app.studio_live());
        for id in [1, 3] {
            app.studio.pending = Some(Pending::Stop(id, None));
            app.scene_result(Ok(Default::default()));
        }
        assert!(!app.studio_live());
        assert_eq!(app.studio.running(Output::Mouse).unwrap().0, 2);
        app.release_scenes();
        assert!(app.studio.release.is_empty() && app.studio.pending.is_none());
    }
    #[test]
    fn an_edit_stops_the_devices_it_leaves_and_never_takes_one_from_another_scene() {
        let mut app = App::workspace(&Context::default());
        let (a, b) = (Output::Product(0xc0), Output::Dock);
        app.studio.started(1, run("Studio", &[a, b], false));
        app.studio.pending = Some(Pending::Start(2, run("Studio", &[a], false)));
        assert_eq!(app.starting(), Some(2));
        app.take_over(Some(1));
        app.scene_result(Ok(Default::default()));
        assert!(app.plays(1) && app.plays(2));
        assert_eq!(app.studio.release, BTreeSet::from([1]));
        assert!(app.yields(a, Some(2)) && !app.yields(b, Some(2)));
        assert!(app.yields(Output::Mouse, Some(2)));
        // A scene that couldn't start leaves the old one alone.
        app.studio.release.clear();
        app.studio.pending = Some(Pending::Start(3, run("Studio", &[a], false)));
        app.take_over(Some(2));
        app.scene_result(Err("Busy".into()));
        assert!(app.studio.release.is_empty() && app.studio.replaces.is_none());
        assert!(app.plays(2) && !app.plays(3));
    }
    #[test]
    fn a_cabled_keyboard_is_lit_through_its_cable_while_the_dongle_is_plugged_in() {
        let (cable, dongle) = (0x2d7, 0x2d5);
        let mut app = App::workspace(&Context::default());
        app.hardware.connected = vec![dongle];
        assert_eq!(app.lighting_connection(cable), Some(dongle));
        // The dongle was found first and is still the selected connection.
        app.hardware.select(dongle);
        app.hardware.connected = vec![dongle, cable];
        assert_eq!(app.lighting_connection(cable), Some(cable));
        for pid in [dongle, cable] {
            app.studio.panel_sample(pid, Panel::foreign_sample(pid));
        }
        assert_eq!(app.panel(cable).unwrap().pid, cable);
        // The dongle's own failed check is not the device's state.
        let state = |app: &App| {
            let list = app.room_devices();
            let mut found = list.iter().filter(|d| d.output == Output::Product(cable));
            let ready = matches!(found.next().unwrap().state, RoomState::Ready);
            assert!(found.next().is_none());
            ready
        };
        let failed = Err("05/84 device status 4".into());
        app.studio.panels.insert(dongle, failed);
        assert!(state(&app));
        app.studio
            .panel_sample(dongle, Panel::foreign_sample(dongle));
        // A cable that only charges does not hide the working dongle.
        app.studio.panels.insert(cable, Err("No reply".into()));
        assert_eq!(app.panel(cable).unwrap().pid, dongle);
        assert!(state(&app));
        app.hardware.connected = vec![dongle];
        assert_eq!(app.lighting_connection(cable), Some(dongle));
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
