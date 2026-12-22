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
    /// Requested devices that were left out before starting.
    skipped: scenes::Failures,
}
impl Run {
    fn single(&self, t: Output) -> Self {
        Self {
            targets: BTreeMap::from([(t, self.targets[&t].clone())]),
            skipped: Default::default(),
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
    // Waiting for consent to replace another app's custom lighting.
    review: Option<Run>,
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
    pub(super) fn panel_status(&mut self, ui: &mut Ui) {
        let mut retry = false;
        for (&pid, r) in &self.studio.panels {
            if let Err(reason) = r
                && let Some(p) = PRODUCTS.get(&pid)
            {
                ui.horizontal_wrapped(|ui| {
                    caption(ui, format!("{} · {reason}", p.name));
                    retry |= command(ui, "Check lighting again").clicked();
                });
            }
        }
        if retry {
            self.studio.retry();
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
            skipped: Default::default(),
        });
    }
    /// Start from a visible Play button. If another app's custom lighting
    /// would be replaced, ask first. Everything else uses `start_scene`,
    /// which never replaces it.
    pub(super) fn request_scene(&mut self, title: String, targets: BTreeMap<Output, Program>) {
        let mut run = Run {
            title,
            targets,
            game: false,
            start: Instant::now(),
            skipped: Default::default(),
        };
        if self.takeovers(&run).is_empty() {
            self.play_scene(run);
        } else if let Some(group) = self.group(&mut run, true) {
            self.studio.review = Some(run);
            self.confirmation = Some(Job::Scene(group));
        }
    }
    /// The confirmation closed. Rebuild the request from the current state.
    pub(super) fn takeover_answer(&mut self, accepted: bool) {
        if let Some(mut run) = self.studio.review.take()
            && accepted
        {
            run.start = Instant::now();
            if let Some(group) = self.group(&mut run, true) {
                self.launch(run, group);
            } else {
                self.msg = "The lighting device changed. Try again.".into();
            }
        }
    }
    pub(super) fn takeover_message(&self, group: &Group) -> String {
        let mut text = String::from("Replace the live lighting?");
        for panel in group.panels.values() {
            if let Some(t) = panel.takeover() {
                text.push_str(&format!(
                    "\n\n{}\n{}",
                    PRODUCTS[&panel.pid].name,
                    t.notice()
                ));
            }
        }
        text.push_str("\n\nOnboard profiles stay unchanged.");
        text
    }
    /// Devices that need consent for this run. Our own scenes never do.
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
        let pid = self.hardware.profile_connection(model)?;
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
                "Press Play in Gamer Room to replace its current lighting.".into(),
            );
        }
        if run.targets.is_empty() && !run.skipped.is_empty() {
            self.msg =
                "The current lighting cannot be restored. Press Play in Gamer Room to replace it."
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
        if run.targets.is_empty() {
            return None;
        }
        let mut panels = BTreeMap::new();
        for &target in run.targets.keys() {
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
        self.send(Job::Scene(group));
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
                self.inspect_again(failed.keys().copied());
                failed.append(&mut run.skipped);
                self.notify_scene(&run.title);
                self.msg = format!("Playing “{}”", run.title);
                if !failed.is_empty() {
                    let missing = scenes::describe(&failed);
                    if run.game {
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
            }
            Pending::Start(_, run) => self.inspect_again(run.targets.into_keys()),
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
            self.info(e);
        }
    }
    /// Read these devices again so a retry starts from their real state.
    fn inspect_again(&mut self, targets: impl Iterator<Item = Output>) {
        for t in targets {
            if let Output::Product(model) = t
                && let Some(pid) = self.hardware.profile_connection(model)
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
            .chain(scenes::rivals::warning().map(|text| ("Other apps", text)))
            .collect()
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
        let selected = p.for_output(t);
        let p = selected.as_ref();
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
    /// Connected devices that can play this program now.
    fn playable(&self, program: &Program) -> Vec<Output> {
        self.scene_outputs()
            .into_iter()
            .filter(|&t| self.can_play_target(t) && self.scene_supported(program, t))
            .collect()
    }
    /// Why nothing can play this program. Always gives a reason.
    fn apply_blocked(&self) -> String {
        if self.hardware.lighting_disabled {
            return "Manage device lighting is off in Settings → UnSynapsed.".into();
        }
        let candidates: Vec<_> = self
            .hardware
            .connected
            .iter()
            .filter(|&&pid| scenes::candidate(pid))
            .filter_map(|pid| PRODUCTS.get(pid))
            .collect();
        if candidates.is_empty() {
            return "No connected device has lighting this app can play.".into();
        }
        candidates
            .into_iter()
            .map(|p| {
                let reason = if self.panel(p.model).is_some() {
                    "This device cannot play this effect.".into()
                } else {
                    self.lighting_problem(Output::Product(p.model))
                        .unwrap_or_else(|| "Lighting is not ready.".into())
                };
                format!("{} · {reason}", p.name)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    /// The main button. It never disappears. When it cannot work it says why.
    pub(super) fn apply_control(&mut self, ui: &mut Ui, name: &str, program: Option<Program>) {
        let targets = program
            .as_ref()
            .map(|p| self.playable(p))
            .unwrap_or_default();
        let ready = !targets.is_empty() && self.scene_ready();
        if primary(ui, "Apply to devices", ready)
            && let Some(program) = &program
        {
            self.request_scene(
                name.into(),
                targets.iter().map(|t| (*t, program.clone())).collect(),
            );
        }
        if program.is_none() {
            caption(ui, "Finish editing this lighting first.");
        } else if targets.is_empty() {
            caption(ui, self.apply_blocked());
        }
    }
    pub(super) fn scene_play_controls(&mut self, ui: &mut Ui, name: &str, program: Program) {
        let targets = self.playable(&program);
        for (device, reason) in self.lighting_problems() {
            caption(ui, format!("{device} · {reason}"));
        }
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
                    self.request_scene(name.into(), BTreeMap::from([(target, program.clone())]));
                }
            }
            if targets.len() > 1 && primary(ui, "Play in sync", self.scene_ready()) {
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
            skipped: Default::default(),
        }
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
