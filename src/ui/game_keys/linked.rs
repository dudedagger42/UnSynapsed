//! Exact-program links for local profiles. Remember only the reviewed
//! mapping digest. Rebuild the actions from the library before activation.
use super::*;
use crate::{
    game_keys::assignments,
    games::{Game, LocalKeys},
    product::Profiles,
};
use anyhow::{Context as _, Result, ensure};
use std::collections::BTreeSet;

fn profile_names(game: &Game) -> String {
    game.local_inputs()
        .map(|k| k.profile.as_str())
        .collect::<Vec<_>>()
        .join(" + ")
}

fn plan(
    p: &Product,
    profile: &str,
    set: &Profiles,
    macros: &[crate::bindings::Sequence],
    sources: assignments::Sources<'_>,
    dpi: Option<(u16, [u16; 2])>,
) -> Result<Config> {
    ensure!(
        set.entries.contains_key(profile),
        "Choose a local input profile"
    );
    // Avoid cloning every other profile when checking a running link.
    let mut selected = Profiles {
        selected: profile.into(),
        entries: std::collections::BTreeMap::from([(profile.into(), set.entries[profile].clone())]),
        ..Profiles::default()
    };
    if let Some(prefs) = set.preferences.get(profile) {
        selected.preferences.insert(profile.into(), prefs.clone());
    }
    if let Some(values) = set.settings.get(profile) {
        selected.settings.insert(profile.into(), values.clone());
    }
    let mut c = Config::linked(p, &selected, macros, sources)?;
    c.live_dpi = dpi;
    ensure!(
        c.travel.is_none(),
        "Test analogue assignments on the device page"
    );
    if c.empty() {
        anyhow::bail!(
            "{}",
            c.skipped().first().map_or(
                "Save a supported button, key or gaming rule first.",
                String::as_str
            )
        );
    }
    Ok(c)
}

fn follow(game: &mut Game, model: u16, old: &str, new: Option<&str>) {
    for slot in [&mut game.keyboard, &mut game.mouse] {
        if let Some(link) = slot.as_mut()
            && link.model == model
            && link.profile == old
        {
            if let Some(new) = new {
                link.profile = new.into()
            } else {
                *slot = None;
            }
        }
    }
    if game.mouse.is_none() {
        game.local_dpi = false;
    }
}

impl App {
    pub(in crate::ui) fn follow_key_link(&mut self, model: u16, old: &str, new: Option<&str>) {
        self.edit_local_approvals(model, |a| a.follow(old, new));
        self.follow_headset_settings(model, old, new);
        let mut games = self.game_links().clone();
        for game in games.values_mut() {
            follow(game, model, old, new);
        }
        if &games != self.game_links() && !self.save_game_links(games) {
            self.info("The profile changed. Check its links in Linked Games.");
        }
    }
    pub(in crate::ui) fn linkable_keys(&self, mouse: bool) -> Vec<LocalKeys> {
        let mut result = Vec::new();
        if mouse {
            result.extend(
                self.library
                    .profiles
                    .iter()
                    .filter(|p| p.target == Target::Mouse)
                    .map(|p| LocalKeys {
                        model: WIRED,
                        profile: p.name.clone(),
                    }),
            );
        }
        for (&model, set) in &self.library.products {
            if model != WIRED
                && PRODUCTS
                    .get(&model)
                    .is_some_and(|p| assignments::linkable(p, mouse))
            {
                for profile in set.entries.keys() {
                    result.push(LocalKeys {
                        model,
                        profile: profile.clone(),
                    });
                }
            }
        }
        result
    }
    fn dedicated_profile(&self, key: &LocalKeys) -> Option<&Profile> {
        self.library
            .profiles
            .iter()
            .find(|p| p.target == Target::Mouse && p.name == key.profile)
    }
    // Opening the device reads settings but defers both layers of button
    // reports. A link can be reviewed or restored before Customize ever opens.
    fn needs_linked_button_scan(&self, game: &Game) -> bool {
        game.mouse.as_ref().is_some_and(|k| k.model == WIRED)
            && self.ready()
            && !self.desk.scanned
            && self.confirmation.is_none()
            && !self.pair.busy()
            && !self.writes.in_progress()
    }
    // A background inventory can find the receiver after the initial
    // connection attempt. Reopen only for a focused, approved mouse link.
    // A sleeping receiver may stay visible, so throttle these reads.
    fn linked_mouse_to_open(&self, game: &Game) -> Option<u16> {
        let key = game.mouse.as_ref()?;
        if self.online
            || key.model != WIRED
            || game.local_approval.is_none()
            || self.pending.is_some()
            || self.confirmation.is_some()
            || self.pair.busy()
            || self.writes.in_progress()
            || self.desk.assignment
            || self.dirty()
        {
            return None;
        }
        self.dedicated_profile(key)?;
        let route = self.hardware.editor_route()?;
        if self
            .game_keys
            .last_mouse_open
            .is_some_and(|(pid, last)| pid == route.id && last.elapsed() < Duration::from_secs(5))
        {
            return None;
        }
        Some(route.id)
    }
    pub(in crate::ui) fn linked_dpi(&self, key: &LocalKeys) -> Option<(u16, [u16; 2])> {
        use crate::catalog::{
            Value,
            sensitivity::{Action, Sensor},
        };
        let (pid, pair) = if key.model == WIRED {
            let profile = self.dedicated_profile(key)?;
            (self.pid, *profile.stages.get(profile.active)?)
        } else {
            let pid = self.hardware.profile_connection(key.model)?;
            let set = self.library.products.get(&key.model)?;
            let table = set
                .stage_options
                .get(&key.profile)
                .and_then(|s| s.get(&pid))
                .and_then(|s| s.local_table(pid));
            let pair = if let Some((active, rows)) = table {
                *rows.get(active)?
            } else {
                let settings = set.settings.get(&key.profile)?.get(&pid)?;
                let Value::Dpi(x, y) = super::super::hardware::selected_dpi(
                    *settings.get("DPI").or_else(|| settings.get("DPI stages"))?,
                )?
                else {
                    return None;
                };
                [x, y]
            };
            (pid, pair)
        };
        let sensor = Sensor::new(pid)?;
        (sensor.model == key.model && sensor.accepts(Action::Clutch(pair))).then_some((pid, pair))
    }
    fn input_plan(&self, key: &LocalKeys, mouse: bool, with_dpi: bool) -> Result<(u16, Config)> {
        let dpi =
            if with_dpi {
                Some(self.linked_dpi(key).context(
                    "Save a supported DPI for this connection or disable temporary DPI.",
                )?)
            } else {
                None
            };
        let (pid, config) = if key.model == WIRED {
            ensure!(
                mouse && self.online,
                "Wake the mouse and refresh the device list."
            );
            if self.snap.bindings.is_empty() {
                ensure!(
                    self.desk.scanned && self.pending.is_none(),
                    "Reading mouse button assignments…"
                );
                anyhow::bail!(
                    "No mouse button assignments were read. Wake the mouse and refresh the device list."
                );
            }
            let set = assignments::project_mouse(
                self.dedicated_profile(key)
                    .context("Choose another mouse profile")?,
            );
            let sources = assignments::Sources {
                plate: self.hardware.plates.get(&self.pid).copied(),
                live: Some((self.pid, &self.snap.bindings)),
            };
            (
                self.pid,
                plan(
                    &PRODUCTS[&WIRED],
                    &key.profile,
                    &set,
                    &self.library.macros,
                    sources,
                    dpi,
                )?,
            )
        } else {
            let mut ready = self
                .hardware
                .connected
                .iter()
                .filter_map(|pid| PRODUCTS.get(pid))
                .filter(|p| p.model == key.model);
            let p = ready.next().context(if mouse {
                "Connect the mouse first"
            } else {
                "Connect the keyboard first"
            })?;
            ensure!(
                assignments::linkable(p, mouse),
                "Choose a matching device profile"
            );
            ensure!(ready.next().is_none(), "Keep one connection to this device");
            let set = self
                .library
                .products
                .get(&key.model)
                .context("Choose another profile")?;
            let sources = assignments::Sources {
                plate: self.hardware.plates.get(&p.pid).copied(),
                live: None,
            };
            (
                p.pid,
                plan(p, &key.profile, set, &self.library.macros, sources, dpi)?,
            )
        };
        ensure!(
            self.playback.get(&pid).is_none_or(|s| s.automatic()),
            "Stop the other input session first"
        );
        if let Some(label) = self.conflicting_shortcut(&config) {
            anyhow::bail!("Disable the global shortcut {label} first")
        }
        Ok((pid, config))
    }
    fn linked_plan(&self, game: &Game) -> Result<(u16, Config)> {
        match (&game.keyboard, &game.mouse) {
            (Some(k), Some(m)) => {
                let (pid, keyboard) = self.input_plan(k, false, false)?;
                let (_, mouse) = self.input_plan(m, true, game.local_dpi)?;
                Ok((pid, keyboard.with_mouse(mouse)?))
            }
            (Some(k), None) => self.input_plan(k, false, false),
            (None, Some(m)) => self.input_plan(m, true, game.local_dpi),
            _ => anyhow::bail!("Choose an input profile first"),
        }
    }
    fn armed_key_link(&self, s: &Session, focused: bool) -> bool {
        let Some(g) = self.game_links().get(&s.game).filter(|g| {
            !g.removed && g.local_inputs().next().is_some() && g.program.as_ref() == Some(&s.path)
        }) else {
            return false;
        };
        // Recheck the exact reviewed actions before installing a filter.
        // Inactive links need no macro compilation or OS probes.
        !focused
            || self
                .linked_plan(g)
                .is_ok_and(|(pid, c)| pid == s.pid && s.config == c)
    }
    pub(in crate::ui) fn review_changed_links(&mut self) {
        self.game_keys.retry_link = None;
        self.game_keys.failed_link = None;
        if self.game_keys.linked.is_empty() {
            return;
        }
        let mut sessions = std::mem::take(&mut self.game_keys.linked);
        sessions.retain(|s| self.armed_key_link(s, true));
        self.game_keys.linked = sessions;
    }
    fn linked_permitted(&self) -> bool {
        self.game_keys.armed.is_none()
            && self.game_keys.tester.is_none()
            && self.recorder.is_none()
            && self.editor.game_take.is_none()
            && self.load_error.is_none()
            && self.welcome.is_none()
            && !self.closing
            && !self.stopped
    }
    // Start on the first matching focus, including a program that was already
    // open at startup. Do not install hooks or probe background executables.
    fn restore_focused_link(&mut self) {
        let Some((id, game)) = self.games.focus.as_deref().and_then(|path| {
            self.game_links().iter().find(|(id, game)| {
                game.local_approval.is_some()
                    && game.program.is_some()
                    && game.matches_focus(id, path)
            })
        }) else {
            self.game_keys.retry_link = None;
            self.game_keys.failed_link = None;
            return;
        };
        let Some(path) = game.program.as_ref() else {
            return;
        };
        if self.game_keys.failed_link.as_ref() == Some(id) {
            return;
        }
        if let Some(pid) = self.linked_mouse_to_open(game) {
            self.game_keys.last_mouse_open = Some((pid, Instant::now()));
            self.send(Job::Open(pid));
            return;
        }
        if self.needs_linked_button_scan(game) {
            self.read_assignments();
            return;
        }
        if self
            .game_keys
            .linked
            .iter()
            .any(|s| crate::programs::same_path(path, &s.path))
            || self
                .game_keys
                .retry_link
                .as_ref()
                .is_some_and(|(key, last)| key == id && last.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        let id = id.clone();
        let Ok((pid, config)) = self.linked_plan(game) else {
            // Hardware discovery and connection changes can lag behind focus.
            self.game_keys.retry_link = Some((id, Instant::now()));
            return;
        };
        if !config
            .approval(game)
            .is_ok_and(|v| Some(v) == game.local_approval)
        {
            self.game_keys.retry_link = Some((id, Instant::now()));
            return;
        }
        match Session::new(
            pid,
            profile_names(game),
            id.clone(),
            path.clone(),
            config,
            &self.worker,
        ) {
            Ok(session) => {
                self.game_keys.retry_link = None;
                self.game_keys.linked.push(session);
            }
            Err(e) => {
                self.game_keys.failed_link = Some(id);
                self.info(format!("Could not restore local inputs. {e:#}"));
            }
        }
    }
    pub(super) fn poll_linked_keys(&mut self, ctx: &Context) {
        if self.games.focus.is_none() {
            self.game_keys.retry_link = None;
        }
        if self.game_keys.failed_link.as_ref().is_some_and(|id| {
            !self.games.focus.as_deref().is_some_and(|path| {
                self.game_links()
                    .get(id)
                    .is_some_and(|g| g.matches_focus(id, path))
            })
        }) {
            self.game_keys.failed_link = None;
        }
        if self.linked_inputs_paused() {
            for s in &mut self.game_keys.linked {
                s.release_focus();
            }
            return;
        }
        let enabled = self.linked_permitted();
        if self.game_keys.linked.is_empty() && (self.games.focus.is_none() || !enabled) {
            return;
        }
        let delay = Duration::from_millis(120);
        ctx.request_repaint_after(delay);
        if enabled && self.game_keys.check.is_some_and(|t| t.elapsed() < delay) {
            return;
        }
        self.game_keys.check = Some(Instant::now());
        if enabled {
            self.restore_focused_link();
        }
        let mut sessions = std::mem::take(&mut self.game_keys.linked);
        let active = self.games.focus.as_deref().and_then(|p| {
            sessions
                .iter()
                .position(|s| crate::programs::same_path(p, &s.path))
        });
        // Release the old mapping before installing the next one, even when
        // tabbing backwards through the list of enabled applications.
        for (i, s) in sessions.iter_mut().enumerate() {
            if active != Some(i) && s.active() {
                s.release_focus();
            }
        }
        for (i, mut s) in sessions.into_iter().enumerate() {
            let focused = active == Some(i);
            if !enabled || !self.armed_key_link(&s, focused) {
                if let Err(e) = s.stop() {
                    self.info(format!("Local key playback stopped. {e:#}"))
                }
                continue;
            }
            // Give a reviewed foreground link exclusive use of its devices.
            // Default device assignments resume once the program loses focus.
            if focused {
                let conflicts = self
                    .playback
                    .iter()
                    .filter_map(|(&pid, session)| {
                        (session.automatic() && (pid == s.pid || s.config.includes(pid)))
                            .then_some(pid)
                    })
                    .collect::<Vec<_>>();
                if !conflicts.into_iter().all(|pid| self.stop_playback(pid)) {
                    self.game_keys.failed_link = Some(s.game.clone());
                    continue;
                }
            }
            if focused && let Err(e) = s.poll() {
                self.game_keys.failed_link = Some(s.game.clone());
                self.info(format!("Local key playback stopped. {e:#}"))
            } else {
                if focused
                    && let Some(request) = s.local_buttons()
                    && self.worker.submit(Job::LiveButtons(request)).is_err()
                {
                    self.worker_stopped();
                    return;
                }
                if focused && let Some((pid, _)) = s.config.live_dpi {
                    let expected = if self.online && pid == self.pid {
                        Some(self.snap.slot)
                    } else {
                        self.active_catalog_slot(pid)
                    };
                    if let Some(request) = s.local_sensitivity(expected)
                        && self.worker.submit(Job::Sensitivity(request)).is_err()
                    {
                        self.worker_stopped();
                        return;
                    }
                }
                self.game_keys.linked.push(s);
            }
        }
    }
    fn disable_input_link(&mut self, id: &str) {
        if self
            .game_links()
            .get(id)
            .is_some_and(|g| g.local_approval.is_some())
            && !self.save_input_approvals(&[(id.into(), None)])
        {
            return;
        }
        self.game_keys.linked.retain(|s| s.game != id);
        self.game_keys.retry_link = None;
        self.game_keys.failed_link = None;
    }
    pub(super) fn linked_key_status(&mut self, ui: &mut Ui) {
        let mut paused = self.linked_inputs_paused();
        if (paused
            || !self.game_keys.linked.is_empty()
            || self
                .game_links()
                .values()
                .any(|g| g.local_approval.is_some()))
            && ui
                .checkbox(&mut paused, "Pause local profile switching")
                .changed()
            && self.pause_linked_inputs(paused)
        {
            for s in &mut self.game_keys.linked {
                s.release_focus();
            }
            self.game_keys.failed_link = None;
        }
        let mut drop = None;
        for (i, s) in self.game_keys.linked.iter().enumerate() {
            let game = self.game_links().get(&s.game);
            let title = game.map_or(s.game.as_str(), |g| g.title(&s.game));
            let saved = game.is_some_and(|g| g.local_approval.is_some());
            ui.push_id(("active-keys", i), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        if paused { SOFT } else { GREEN },
                        format!(
                            "{} · {} · {} · {}",
                            title,
                            s.profile,
                            if saved { "Automatic" } else { "This session" },
                            if paused {
                                "Paused"
                            } else if s.active() {
                                "On"
                            } else {
                                "Waiting for focus"
                            }
                        ),
                    );
                    if command(ui, if saved { "Disable" } else { "Stop" }).clicked() {
                        drop = Some(s.game.clone());
                    }
                });
            });
        }
        if let Some(id) = drop {
            self.disable_input_link(&id);
        }
    }
    pub(in crate::ui) fn linked_key_panel(&mut self, ui: &mut Ui) {
        if !self.linked_permitted() {
            return;
        }
        self.linked_key_status(ui);
        let waiting: Vec<_> = self
            .game_links()
            .iter()
            .filter(|(_, g)| !g.removed && g.local_inputs().next().is_some())
            .filter_map(|(id, g)| {
                Some((
                    id.clone(),
                    g.title(id).to_owned(),
                    g.clone(),
                    g.program.clone()?,
                ))
            })
            .filter(|(_, _, _, path)| {
                !self
                    .game_keys
                    .linked
                    .iter()
                    .any(|s| crate::programs::same_path(&s.path, path))
            })
            .collect();
        if waiting.is_empty() {
            return;
        }
        if waiting
            .iter()
            .any(|(_, _, game, _)| self.needs_linked_button_scan(game))
        {
            self.read_assignments();
        }
        let mut occupied = BTreeSet::new();
        CollapsingHeader::new(format!("Local input profiles  ·  {}", waiting.len()))
            .id_salt("review-inputs")
            .default_open(true)
            .show(ui, |ui| {
                caption(
                    ui,
                    "Mappings follow the focused program, including while UnSynapsed runs in the tray. Changed mappings and macros need a new review.",
                );
                ui.checkbox(&mut self.game_keys.session_only, "This session only");
                let remember = !self.game_keys.session_only;
                let mut ready = Vec::new();
                let mut enable_one = None;
                for (id, title, game, path) in waiting {
                    if !occupied.insert(path.clone()) {
                        continue;
                    }
                    ui.push_id(("linked-input", &id), |ui| {
                        ui.separator();
                        ui.label(RichText::new(title).strong());
                        caption(ui, path.display().to_string());
                        for key in game.local_inputs() {
                            ui.label(format!(
                                "{}   ·   {}",
                                super::super::games::device_name(key.model),
                                key.profile
                            ));
                        }
                        let (pid, c) = match self.linked_plan(&game) {
                            Ok(v) => v,
                            Err(e) => {
                                caption(ui, e.to_string());
                                if game.local_approval.is_some() && small(ui, "Disable automatic switching").clicked() {
                                    self.disable_input_link(&id);
                                }
                                return;
                            }
                        };
                        if let Some(approved) = game.local_approval {
                            let current = c.approval(&game).is_ok_and(|digest| digest == approved);
                            ui.horizontal_wrapped(|ui| {
                                if current {
                                    if self.linked_inputs_paused() {
                                        ui.colored_label(SOFT, "Automatic · Paused");
                                    } else {
                                        ui.colored_label(GREEN, "Automatic · Waiting for focus");
                                    }
                                } else {
                                    ui.label("Mappings changed. Review before enabling again.");
                                }
                                if small(ui, "Disable").clicked() {
                                    self.disable_input_link(&id);
                                }
                            });
                            if current { return; }
                        }
                        if c.needs_filter() {
                            caption(ui, c.warning(game.mouse.is_some()));
                            if c.legacy_macros().is_some() {
                                caption(ui, LEGACY_MACRO_HINT);
                            }
                            if game.mouse.is_some() {
                                caption(ui, "Use standard device outputs. A button that already runs an onboard macro may have no separate key to intercept.");
                            }
                            caption(ui, "Games using raw input may ignore these mappings.");
                        }
                        if let Some(buttons) = &c.live_buttons {
                            ui.label(format!("Temporary side buttons   {}", buttons.len()));
                            caption(ui, "These buttons change directly on the mouse while this program has focus. UnSynapsed restores them when you switch away.");
                        }
                        if let Some((_, [x,y])) = c.live_dpi {
                            ui.label(format!("Temporary DPI   {x} × {y}"));
                        }
                        for desc in c.assigned() {
                            ui.label(desc);
                        }
                        for pair in &c.pairs {
                            ui.label(format!(
                                "Snap Tap   {} + {}",
                                crate::bindings::key_name(pair[0]),
                                crate::bindings::key_name(pair[1])
                            ));
                        }
                        #[cfg(windows)]
                        if let Some(desc) = c.blocked_labels() {
                            ui.label(format!("Disabled    {desc}"));
                        }
                        for skip in c.skipped() {
                            caption(ui, format!("Skipped    {skip}"));
                        }
                        if command(ui, if remember { "Enable automatically" } else { "Enable for this session" }).clicked() {
                            enable_one = Some(ready.len());
                        }
                        ready.push((pid, profile_names(&game), id.clone(), path, c));
                    });
                }
                let mode = if remember { "automatically" } else { "for this session" };
                let all = ready.len() > 1 && command(ui, format!("Enable all {} available links {mode}", ready.len())).clicked();
                let mut sessions = Vec::new();
                for (i, (pid, name, id, path, c)) in ready.into_iter().enumerate() {
                    if all || enable_one == Some(i) {
                        match Session::new(pid, name, id, path, c, &self.worker) {
                            Ok(s) => sessions.push(s),
                            Err(e) => {
                                self.info(format!("Could not enable local inputs. {e:#}"));
                                return;
                            }
                        }
                    }
                }
                if !sessions.is_empty() {
                    let approvals: Result<Vec<_>> = sessions.iter().map(|s| {
                        let game = self.game_links().get(&s.game).context("Link changed")?;
                        let approval = remember.then(|| s.config.approval(game)).transpose()?;
                        Ok((s.game.clone(), approval))
                    }).collect();
                    match approvals {
                        Ok(changes) if self.save_input_approvals(&changes) => {
                            self.game_keys.linked.extend(sessions);
                            self.game_keys.failed_link = None;
                        }
                        Ok(_) => (),
                        Err(e) => self.info(format!("Could not approve local inputs. {e:#}")),
                    }
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn imported_mouse_link_reads_buttons_without_opening_customize_or_saving_a_slot() -> Result<()>
    {
        let mut app = App::workspace(&Context::default());
        app.hardware.refresh(
            Ok(crate::worker::Inventory {
                usb: vec![crate::pairing::DOCK_PRO],
                radios: [(DONGLE, crate::pairing::DOCK_PRO)].into(),
                plates: [(DONGLE, 12)].into(),
                ..Default::default()
            }),
            true,
        );
        let route = app.hardware.editor_route().unwrap();
        assert_eq!(route.id, DONGLE);
        app.connect_editor(
            route.id,
            Snapshot::default(),
            crate::synapse::profiles::fixtures::imported_mouse(),
        );
        let choices = app.linkable_keys(true);
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0].profile, "First");
        let mut game = Game {
            program: Some(std::env::temp_dir().join("app.exe")),
            mouse: Some(choices[0].clone()),
            ..Game::new_link()
        };
        assert!(game.valid("app.exe"));
        assert!(app.needs_linked_button_scan(&game));
        assert!(app.linked_plan(&game).is_err());
        // A missing source must not result in approval of a DPI-only subset.
        game.local_dpi = true;
        assert!(app.linked_plan(&game).is_err());
        // A one-button refresh before the initial scan is still partial.
        app.snap.bindings.insert(
            64,
            Binding {
                value: 30,
                ..Binding::new(ActionKind::Shortcut)
            }
            .encode()?,
        );
        assert!(app.needs_linked_button_scan(&game));
        app.desk.scanned = true;
        assert!(!app.needs_linked_button_scan(&game));
        assert!(app.linked_plan(&game).is_err());
        let mut scan = app.snap.clone();
        scan.bindings.insert(
            65,
            Binding {
                value: 31,
                ..Binding::new(ActionKind::Shortcut)
            }
            .encode()?,
        );
        app.refresh_settings(scan, crate::worker::KeyRead::Scanned(Default::default()));
        let (pid, config) = app.linked_plan(&game)?;
        assert_eq!(pid, DONGLE);
        assert_eq!(config.live_dpi, Some((DONGLE, [1800, 1900])));
        assert!(config.uses(31));
        assert!(config.approval(&game).is_ok());
        assert!(game.devices.is_empty());
        assert!(app.stored_choices().is_empty());
        app.disconnect_mouse();
        assert_eq!(app.linked_mouse_to_open(&game), None);
        game.local_approval = Some(config.approval(&game)?);
        assert_eq!(app.linked_mouse_to_open(&game), Some(DONGLE));
        app.game_keys.last_mouse_open = Some((DONGLE, Instant::now()));
        assert_eq!(app.linked_mouse_to_open(&game), None);
        app.game_keys.last_mouse_open = None;
        app.desk.assignment = true;
        assert_eq!(app.linked_mouse_to_open(&game), None);
        Ok(())
    }
    #[test]
    fn dedicated_mouse_can_follow_more_applications_than_slots_without_selecting_or_storing()
    -> Result<()> {
        let mut app = App::workspace(&Context::default());
        app.online = true;
        app.pid = DOCK;
        app.snap.slot = 1;
        app.snap.bindings.insert(
            3,
            Binding {
                value: 3,
                ..Binding::new(ActionKind::Mouse)
            }
            .encode()?,
        );
        let mut games = crate::games::Games::new();
        for i in 1..=12 {
            let name = format!("Profile {i}");
            let mut profile = Profile {
                name: name.clone(),
                stages: vec![[800 + i * 100; 2]],
                active: 0,
                ..Default::default()
            };
            profile.maps.insert(
                3,
                Binding {
                    value: 4 + i,
                    ..Binding::new(ActionKind::Shortcut)
                },
            );
            app.library.profiles.push(profile);
            let program = format!("app{i}.exe");
            games.insert(
                program.clone(),
                Game {
                    program: Some(std::env::temp_dir().join(program)),
                    mouse: Some(LocalKeys {
                        model: WIRED,
                        profile: name,
                    }),
                    local_dpi: true,
                    ..Game::new_link()
                },
            );
        }
        let before = app.library.clone();
        let all: Vec<_> = games.keys().cloned().collect();
        let mut previous = None;
        for i in [1, 12, 3, 1, 0] {
            let window = std::env::temp_dir().join(format!("app{i}.exe"));
            let active = crate::games::effective(&games, &all, Some(&window));
            if i == 0 {
                assert!(active.is_empty());
                continue;
            }
            assert_eq!(active.len(), 1);
            let g = &games[&active[0]];
            assert!(g.devices.is_empty());
            let (pid, c) = app.linked_plan(g)?;
            assert_eq!(pid, DOCK);
            assert_eq!(c.live_dpi, Some((DOCK, [800 + i * 100; 2])));
            assert!(c.uses(crate::game_keys::pointer::Button::Middle as u8));
            let mut changed = c.clone();
            changed.live_dpi = Some((DOCK, [1500, 1800]));
            assert_ne!(c.approval(g)?, changed.approval(g)?);
            assert_ne!(previous.as_ref(), Some(&c));
            previous = Some(c);
        }
        assert_eq!(before, app.library);
        assert!(app.stored_choices().is_empty());
        assert_eq!(app.snap.slot, 1);
        Ok(())
    }
    #[test]
    fn one_profile_can_be_played_without_changing_the_desktop_selection() -> Result<()> {
        let mut set = Profiles::default();
        let name = set.selected.clone();
        set.copy_active("Racing".into(), false);
        set.selected = name;
        set.entries.get_mut("Racing").unwrap()[0].insert(
            "KEY_A".into(),
            crate::product::Assignment {
                binding: Binding::new(ActionKind::Disabled),
                name: None,
            },
        );
        let p = &PRODUCTS[&0x203];
        assert!(plan(p, "Racing", &set, &[], Default::default(), None)?.uses(4));
        assert!(plan(p, &set.selected, &set, &[], Default::default(), None).is_err());
        assert_ne!(set.selected, "Racing");
        Ok(())
    }
    #[test]
    fn links_require_a_path_and_track_only_matching_renames() {
        let key = LocalKeys {
            model: 0x203,
            profile: "Racing".into(),
        };
        let mut g = Game {
            keyboard: Some(key.clone()),
            ..Default::default()
        };
        assert!(!g.valid("race"));
        g.program = Some(std::env::temp_dir().join("race"));
        assert!(g.valid("race"));
        assert!(g.linked());
        follow(&mut g, 0x209, "Racing", None);
        assert_eq!(g.keyboard, Some(key));
        follow(&mut g, 0x203, "Racing", Some("Driving"));
        assert_eq!(g.keyboard.as_ref().unwrap().profile, "Driving");
        follow(&mut g, 0x203, "Driving", None);
        assert!(!g.linked());
    }
}
