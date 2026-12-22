//! Live scene ownership for the room, device pages and linked games.
use super::*;
mod selection;
use crate::catalog::{
    PRODUCTS,
    scenes::{self, Panel},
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
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RoomState {
    Live,
    Ready,
    Checking,
    Unavailable(String),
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
    game: bool,
    start: Instant,
}
impl Run {
    fn single(&self, t: Output) -> Self {
        Self {
            targets: BTreeMap::from([(t, self.targets[&t].clone())]),
            ..self.clone()
        }
    }
}
enum Pending {
    Start(u64, Run),
    Stop(u64, Option<Output>),
}
#[derive(Default)]
pub(super) struct State {
    panels: BTreeMap<u16, Result<Panel, String>>,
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
        if let Some(p) = PRODUCTS.get(&pid) {
            let t = Output::Product(p.model);
            self.requested.remove(&t);
            self.paused.remove(&t);
            self.current.retain(|_, r| {
                r.targets.remove(&t);
                !r.targets.is_empty()
            });
        }
    }
    pub(super) fn refresh_ports(&mut self, pid: u16) {
        self.panels.remove(&pid);
    }
    pub(super) fn retry(&mut self) {
        self.panels.retain(|_, p| p.is_ok());
    }
    pub(super) fn has_game_links(&self) -> bool {
        !self.requested.is_empty() || self.current.values().any(|s| s.game)
    }
    pub(super) fn switching(&mut self) {
        self.requested.clear();
        self.paused.clear();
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
            Screen::GamerRoom | Screen::Shortcuts | Screen::Games | Screen::LinkedDevices
        ) || self.desk.games_open;
        for &pid in &self.hardware.connected {
            if self.studio.panels.contains_key(&pid)
                || !scenes::candidate(pid)
                || !self.hardware.allows_lighting(pid)
            {
                continue;
            }
            let output = Output::Product(PRODUCTS[&pid].model);
            let accessory = self.page == Screen::Product
                && self.product.opened(pid)
                && crate::studio::quick::handles(pid);
            if !editing
                && !accessory
                && !self
                    .game_links()
                    .values()
                    .any(|r| !r.removed && r.scenes.contains_key(&output))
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
            self.send(Job::Panel(pid));
            return;
        }
    }
    pub(super) fn panel_result(&mut self, pid: u16, r: Result<Panel, String>) {
        if self.hardware.connected.contains(&pid) {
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
    fn panel(&self, model: u16) -> Option<&Panel> {
        let pid = self.hardware.profile_connection(model)?;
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
            let state = if self.hardware.lighting_disabled {
                RoomState::Unavailable("Turn on Manage device lighting in Settings.".into())
            } else if !scenes::candidate(pid) {
                RoomState::Unavailable(UNSUPPORTED.into())
            } else if !self.hardware.allows_lighting(pid) {
                RoomState::Unavailable(
                    "Windows Dynamic Lighting controls this device. Turn it off in Windows Settings to use the Studio.".into(),
                )
            } else {
                match self.studio.panels.get(&pid) {
                    None => RoomState::Checking,
                    Some(Err(why)) => RoomState::Unavailable(why.clone()),
                    Some(Ok(_)) => self.room_state(output, RoomState::Ready),
                }
            };
            list.push(RoomDevice {
                output,
                name: p.name,
                state,
            });
        }
        list.sort_by_key(|d| d.name);
        list
    }
    fn room_state(&self, output: Output, other: RoomState) -> RoomState {
        if self.playing_on(output) {
            RoomState::Live
        } else {
            other
        }
    }
    /// Give each light of a frame-capable device its own color when an
    /// effect covers the whole device.
    fn resolved(&self, p: &Program, target: Output) -> Program {
        let mut p = p.for_output(target).into_owned();
        if let Program::Layers(t) = &mut p
            && let Output::Product(model) = target
            && let Some((id, true, own)) = self.studio_map(target)
            && let Some(map) = own
                .as_ref()
                .or_else(|| crate::studio::layout::find(model, id))
        {
            t.spread_over(target, id, map);
        }
        p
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
            game,
            start: Instant::now(),
        });
    }
    fn play_scene(&mut self, mut run: Run) {
        if !self.scene_ready() || run.targets.is_empty() {
            return;
        }
        let resolve = |(&t, p): (&Output, &Program)| (t, self.resolved(p, t));
        run.targets = run.targets.iter().map(resolve).collect();
        let mut panels = BTreeMap::new();
        for (&target, p) in &run.targets {
            if !self.can_play_target(target) || !self.scene_supported(p, target) {
                return;
            }
            if let Output::Product(model) = target
                && let Some(panel) = self.prepared_panel(model)
            {
                panels.insert(model, panel);
            }
        }
        self.studio.token = self.studio.token.wrapping_add(1).max(1);
        let token = self.studio.token;
        let replacing = run
            .targets
            .keys()
            .filter_map(|&t| Some((t, self.studio.running(t)?.0)))
            .collect();
        self.send(Job::Scene(Group {
            pid: self.pid,
            panels,
            slot: self.snap.slot,
            token,
            targets: run.targets.clone(),
            replacing,
            start: run.start,
        }));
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
        self.studio.current.values().any(|r| !r.game)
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
    pub(super) fn scene_result(&mut self, result: Result<(), String>) {
        let Some(op) = self.studio.pending.take() else {
            return;
        };
        match op {
            Pending::Start(token, run) if result.is_ok() => {
                self.notify_scene(&run.title);
                self.msg = format!("Playing “{}”", run.title);
                self.studio.started(token, run);
                self.studio.release.extend(self.studio.replaces.take());
            }
            Pending::Stop(token, only) => {
                self.studio.stopped(token, only);
                self.msg = "Stopped live lighting.".into();
            }
            _ => self.studio.replaces = None,
        }
        if let Err(e) = result {
            self.studio_released();
            self.info(e);
        }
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
        let mut wanted = BTreeMap::new();
        if !running.is_empty() {
            let programs = self.room_scenes();
            for game in running {
                if let Some(rule) = self.game_links().get(game) {
                    for (&t, name) in &rule.scenes {
                        if self.can_play_target(t)
                            && let Some(program) =
                                programs.get(name).filter(|p| self.scene_supported(p, t))
                        {
                            wanted.insert(
                                t,
                                Link {
                                    game: game.clone(),
                                    name: name.clone(),
                                    program: program.clone(),
                                },
                            );
                        }
                    }
                }
            }
        }
        // Only a scene still owned by that game can resume a previous
        // manual scene. A manual stop or an external write wins on exit.
        for target in self.studio.requested.keys().copied().collect::<Vec<_>>() {
            if wanted.contains_key(&target) || self.studio.requested.remove(&target).is_none() {
                continue;
            }
            if let Some((id, run)) = self.studio.running(target)
                && run.game
            {
                if let Some(previous) = self.studio.paused.remove(&target) {
                    self.play_scene(previous);
                } else {
                    self.stop_scene(id, Some(target));
                }
                return;
            }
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
        let selected = self.resolved(p, t);
        let p = &selected;
        if let Output::Product(model) = t {
            return self.panel(model).is_some_and(|panel| panel.supports(p));
        }
        p.supports(t == Output::Dock)
            && match p {
                Program::Preset(_) => true,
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
                ui.colored_label(GREEN, format!("{destination} · {}", run.title));
                if ui
                    .add_enabled(self.pending.is_none(), Button::new("Stop"))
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
    pub(super) fn scene_play_controls(&mut self, ui: &mut Ui, name: &str, program: Program) {
        let targets: Vec<_> = self
            .scene_outputs()
            .into_iter()
            .filter(|&t| self.can_play_target(t) && self.scene_supported(&program, t))
            .collect();
        if targets.is_empty() {
            return;
        }
        caption(
            ui,
            "Play live until stopped or the active slot changes. Stored lighting stays intact.",
        );
        ui.horizontal_wrapped(|ui| {
            for &target in &targets {
                let label = match target {
                    Output::Mouse => "Play on mouse".to_owned(),
                    Output::Dock => "Play on dock".to_owned(),
                    Output::Product(_) => format!("Play on {}", target.name()),
                };
                if ui
                    .add_enabled(self.scene_ready(), Button::new(label))
                    .clicked()
                {
                    self.start_scene(
                        name.into(),
                        BTreeMap::from([(target, program.clone())]),
                        false,
                    );
                }
            }
            if targets.len() > 1 && primary(ui, "Play in sync", self.scene_ready()) {
                self.start_scene(
                    name.into(),
                    targets.iter().map(|t| (*t, program.clone())).collect(),
                    false,
                );
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(name: &str, targets: &[Output], game: bool) -> Run {
        Run {
            title: name.into(),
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
        app.scene_result(Ok(()));
        assert!(app.studio_live());
        for id in [1, 3] {
            app.studio.pending = Some(Pending::Stop(id, None));
            app.scene_result(Ok(()));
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
        app.scene_result(Ok(()));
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
