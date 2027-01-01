//! Profile and window transitions all share one unsaved-changes check.
use super::*;
use std::collections::BTreeSet;

pub(in super::super) enum Intent {
    New(Option<Output>),
    Load(String),
    Delete(String),
    Exit,
}
impl Preferences {
    fn unique_scene(&self, base: &str) -> String {
        let base = base.trim();
        let mut i = 1;
        let mut name = base.to_owned();
        while self.scene_name_taken(&name) {
            i += 1;
            name = format!("{base} ({i})");
        }
        name
    }
    fn remove_timeline(&mut self, name: &str) {
        self.timelines.remove(name);
        self.hue.retarget(name, None);
        self.startup_lighting.retain(|_, s| s.name != name);
        self.global.retain(|link| !link.uses_scene(name));
        for game in self.games.values_mut() {
            game.scenes.retain(|_, s| s != name);
        }
    }
    fn write_timeline(&mut self, e: &Editor) -> Result<()> {
        e.validate(self)?;
        ensure!(
            e.loaded
                .as_deref()
                .is_none_or(|old| self.timelines.contains_key(old)),
            "The original timeline has changed."
        );
        let name = e.name.trim();
        if let Some(old) = e.loaded.as_deref()
            && old != name
        {
            ensure!(
                self.timelines.remove(old).is_some(),
                "The original timeline has changed."
            );
            self.hue.retarget(old, Some(name));
            for scene in self.startup_lighting.values_mut().filter(|s| s.name == old) {
                scene.name = name.into();
            }
            for link in &mut self.global {
                link.rename_scene(old, name);
            }
            for game in self.games.values_mut() {
                for reference in game.scenes.values_mut().filter(|s| *s == old) {
                    *reference = name.into();
                }
            }
        }
        self.startup_lighting.retain(|&target, s| {
            if s.name != name {
                return true;
            }
            let Some(content) = Startup::fingerprint(target, &Program::Layers(e.draft.clone()))
            else {
                return false;
            };
            s.content = content;
            true
        });
        self.timelines.insert(name.into(), e.draft.clone());
        Ok(())
    }

    fn write_timeline_copy(&mut self, e: &Editor) -> Result<String> {
        e.draft.validate()?;
        let name = self.unique_scene(&trf!(
            "{0} copy",
            e.name.trim().chars().take(37).collect::<String>()
        ));
        ensure!(
            !name.is_empty() && name.len() <= 256 && !name.chars().any(char::is_control),
            "Use a shorter name without control characters."
        );
        self.timelines.insert(name.clone(), e.draft.clone());
        Ok(name)
    }
}
/// The switch beside Apply.
pub(super) fn auto_apply(ui: &mut Ui, on: &mut bool) {
    let text =
        ui.painter()
            .layout_no_wrap(tr("Auto apply").to_owned(), FontId::proportional(14.), INK);
    let size = vec2(
        40. + text.size().x,
        ui.spacing().interact_size.y.max(text.size().y).max(18.),
    );
    let (r, label) = ui.allocate_exact_size(size, Sense::click());
    if label.clicked() {
        *on = !*on;
    }
    toggle(ui, pos2(r.left(), r.center().y - 9.), "auto-apply", on);
    ui.painter().galley(
        pos2(r.left() + 40., r.center().y - text.size().y / 2.),
        text,
        INK,
    );
    label.on_hover_text(tr(
        "Edits reach your devices right away. When off, they wait for Apply.",
    ));
}

/// How long an edit rests before Auto apply sends it.
const SETTLE: Duration = Duration::from_millis(200);

/// What Auto apply has seen. Only an edit in the open Studio counts.
#[derive(Default)]
pub(super) struct Follow {
    /// The lighting as it was opened or last sent.
    rested: Option<Timeline>,
    edit: Option<(Timeline, Instant)>,
    seen: u64,
}
impl Follow {
    /// Opening other lighting is not an edit.
    pub(super) fn reopened(&mut self) -> Self {
        Self {
            rested: None,
            edit: None,
            ..std::mem::take(self)
        }
    }
    fn forget(&mut self) {
        self.rested = None;
        self.edit = None;
    }
    /// The Studio is drawn. An edit doesn't outlive a visit to another page.
    fn drawn(&mut self, frame: u64) {
        if frame > self.seen + 1 {
            self.forget();
        }
        self.seen = frame;
    }
    /// An edit has settled and the devices don't have it yet.
    fn due(&mut self, draft: &Timeline, held: bool, lit: bool, now: Instant) -> bool {
        let rested = self.rested.get_or_insert_with(|| draft.clone());
        if !edited(rested, draft, lit) {
            self.edit = None;
            return false;
        }
        match &self.edit {
            Some((last, at)) if last == draft => !held && now.duration_since(*at) >= SETTLE,
            _ => {
                self.edit = Some((draft.clone(), now));
                false
            }
        }
    }
    fn sent(&mut self, draft: &Timeline) {
        self.rested = Some(draft.clone());
        self.edit = None;
    }
}
/// The lighting itself changed. Names, groups and hidden effects don't play.
/// Ambient has its own Start, and arranging devices starts nothing by itself.
fn edited(old: &Timeline, new: &Timeline, lit: bool) -> bool {
    let playing = |t: &Timeline| -> Vec<Layer> {
        t.layers
            .iter()
            .filter(|l| l.enabled())
            .cloned()
            .map(|mut l| {
                l.name.clear();
                l.folder = None;
                l
            })
            .collect()
    };
    (old.length, old.level) != (new.length, new.level)
        || old.layers != new.layers && playing(old) != playing(new)
        || lit && old.positions != new.positions
}

/// Every effect is hidden or turned off, so nothing should play.
fn unlit(t: &Timeline) -> bool {
    !t.layers.iter().any(Layer::enabled)
}

/// Test builds of December 2026 kept the open lighting here between starts.
pub(in super::super) const TAB_MEMORY: &str = "tab_memory";
/// Unsaved lighting for the next start. See `preferences/draft.rs`.
pub(in super::super) const DRAFT: &str = "studio_draft";
#[derive(Serialize, Deserialize)]
pub(in super::super) struct Draft {
    name: String,
    #[serde(default)]
    loaded: Option<String>,
    #[serde(default)]
    origin: Option<Output>,
    #[serde(default)]
    selected: usize,
    timeline: Timeline,
}
impl Draft {
    pub(in super::super) fn read(saved: &serde_json::Value) -> Option<Self> {
        let draft = Self::deserialize(saved).ok()?;
        draft.timeline.validate().is_ok().then_some(draft)
    }
}

impl Editor {
    /// Update the copy for the next start. Only unsaved lighting needs one.
    /// True when it changed.
    pub(in super::super) fn keep(&self, p: &Preferences, kept: &mut Option<Draft>) -> bool {
        if !self.changed(p) {
            return kept.take().is_some();
        }
        if kept.as_ref().is_some_and(|d| {
            d.name == self.name
                && d.loaded == self.loaded
                && d.origin == self.origin
                && d.selected == self.selected
                && d.timeline == self.draft
        }) || self.draft.validate().is_err()
        {
            return false;
        }
        *kept = Some(Draft {
            name: self.name.clone(),
            loaded: self.loaded.clone(),
            origin: self.origin,
            selected: self.selected,
            timeline: self.draft.clone(),
        });
        true
    }
    /// Open unsaved lighting that the last session left in the settings. This never
    /// plays it, and the settings keep it until it's saved or discarded.
    pub(in super::super) fn recover(&mut self, p: &Preferences) -> bool {
        if self.loaded.is_some() || self.changed(p) {
            return false;
        }
        let older = p.extensions.get(TAB_MEMORY).and_then(|m| m.get("studio"));
        let Some(d) = [p.extensions.get(DRAFT), older]
            .into_iter()
            .flatten()
            .find_map(Draft::read)
        else {
            return false;
        };
        self.load(&d.name, d.timeline);
        self.loaded = d.loaded.filter(|name| p.timelines.contains_key(name));
        self.origin = d.origin;
        self.selected = d.selected.min(self.draft.layers.len() - 1);
        self.recovered = true;
        true
    }
    pub(super) fn changed(&self, p: &Preferences) -> bool {
        if let Some(old) = self.loaded.as_deref() {
            return old != self.name.trim() || p.timelines.get(old) != Some(&self.draft);
        }
        let mut seed = Editor::blank();
        seed.layers[0].target = self.origin;
        if !self.name.trim().is_empty() {
            return true;
        }
        // Following the desk isn't an edit.
        self.draft != seed && {
            seed.positions = desk::flow(&self.desk);
            self.draft != seed
        }
    }
    fn validate(&self, p: &Preferences) -> Result<()> {
        let name = self.name.trim();
        ensure!(!name.is_empty(), "Enter a timeline name.");
        ensure!(
            name.len() <= 256 && !name.chars().any(char::is_control),
            "Use a shorter name without control characters."
        );
        ensure!(
            (self.loaded.as_deref() == Some(name)
                && p.timelines.contains_key(name)
                && !p.scenes.contains_key(name))
                || !p.scene_name_taken(name),
            "This name is already in use. Choose another name."
        );
        self.draft.validate()?;
        if let Some(old) = &self.loaded {
            p.check_preview_link(old, &self.draft)?;
        }
        Ok(())
    }
    /// Row A of the Studio shell: the Chroma Effect selector, its misc menu
    /// and the timeline name field.
    /// Saved lighting, its name and Save. Rarely used controls are in the menu.
    pub(super) fn title_bar(
        &mut self,
        ui: &mut Ui,
        p: &Preferences,
        auto: Option<&mut bool>,
        asks: &mut look::Asks,
    ) {
        ui.menu_button("☰", |ui| {
            ui.set_min_width(210.);
            if let Some(auto) = auto {
                auto_apply(ui, auto);
                ui.separator();
            }
            if ui.button(tr("New lighting")).clicked() {
                asks.request = Some(Intent::New(None));
                ui.close();
            }
            if !p.timelines.is_empty() {
                ui.separator();
            }
            ScrollArea::vertical().max_height(320.).show(ui, |ui| {
                for name in p.timelines.keys() {
                    let on = self.loaded.as_ref() == Some(name);
                    if ui.selectable_label(on, name).clicked() {
                        if !on {
                            asks.request = Some(Intent::Load(name.clone()));
                        }
                        ui.close();
                    }
                }
                p.kept.rows(ui, &p.timelines);
            });
            ui.separator();
            if ui.button(tr("Rename")).clicked() {
                self.focus_name = true;
                ui.close();
            }
            if ui
                .add_enabled(
                    self.loaded.is_some() && self.draft.validate().is_ok(),
                    Button::new(tr("Save as copy")),
                )
                .clicked()
            {
                asks.copy = true;
                ui.close();
            }
            self.transfer_buttons(ui, p);
            if let Some(name) = &self.loaded
                && ui.button(tr("Remove")).clicked()
            {
                asks.request = Some(Intent::Delete(name.clone()));
                ui.close();
            }
            ui.separator();
            ui.checkbox(&mut self.show_timeline, tr("Timeline"));
            if !self.show_timeline {
                let label = if self.paused {
                    tr("Play preview")
                } else {
                    tr("Pause preview")
                };
                if ui.button(label).clicked() {
                    self.paused = !self.paused;
                    ui.close();
                }
            }
            let mut layers = !self.hide_layers;
            if ui.checkbox(&mut layers, tr("LAYERS")).changed() {
                self.hide_layers = !layers;
            }
            let mut properties = !self.hide_properties;
            if ui.checkbox(&mut properties, tr("PROPERTIES")).changed() {
                self.hide_properties = !properties;
            }
            ui.menu_button(tr("Canvas shortcuts"), canvas::shortcuts_panel);
        })
        .response
        .on_hover_text(tr("Saved lighting"));
        let can_save = self.changed(p) && self.validate(p).is_ok();
        let save = text_width(ui, tr("Save"), 14.) + 40.;
        let width = (ui.available_width() - save).clamp(40., 190.);
        let field = title_field(ui, &mut self.name, "Untitled lighting", width);
        if std::mem::take(&mut self.focus_name) {
            field.request_focus();
        }
        asks.save |= can_save && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let mut button = ui.add_enabled(can_save, Button::new(tr("Save")));
        if self.changed(p)
            && let Err(error) = self.validate(p)
        {
            button = button.on_disabled_hover_text(notice(error.to_string()));
        }
        asks.save |= button.clicked();
    }
}
impl App {
    pub(in crate::ui) fn confirming_studio_exit(&self) -> bool {
        matches!(self.desk.prefs.studio.pending, Some(Intent::Exit))
    }
    pub(in crate::ui) fn studio_modal_open(&self) -> bool {
        let studio = &self.desk.prefs.studio;
        studio.pending.is_some() || studio.files.is_some()
    }
    pub(in crate::ui) fn studio_dirty(&self) -> bool {
        self.desk.prefs.studio.changed(&self.desk.prefs.data)
    }
    pub(in crate::ui) fn open_studio(&mut self, target: Output) {
        if self.defer_assignment(assignment::Leave::Studio(target)) {
            return;
        }
        self.go(Screen::GamerRoom);
        self.desk.prefs.room_tab = super::super::RoomTab::Studio;
        let dirty = self.studio_dirty();
        let editor = &mut self.desk.prefs.studio;
        if editor.loaded.is_none() && !dirty {
            if editor.origin != Some(target) {
                self.studio.load_ambient(None);
            }
            editor.origin = Some(target);
            editor.draft.layers[0].target = Some(target);
            editor.canvas.focus_target(target);
        } else if let Some(index) = editor
            .draft
            .layers
            .iter()
            .position(|l| l.targets().any(|t| t == target))
            .or_else(|| {
                let mut layers = editor.draft.layers.iter();
                layers.position(|l| l.on(target).is_some())
            })
        {
            editor.selected = index;
            editor.canvas.focus_target(target);
        } else {
            self.studio_request(Intent::New(Some(target)));
        }
    }
    /// Lighting that was opened from the last session is saved or discarded.
    fn forget_recovered(&mut self) {
        let recovered = std::mem::take(&mut self.desk.prefs.studio.recovered);
        if !self.desk.prefs.draft.forget() && !recovered {
            return;
        }
        let mut next = self.desk.prefs.data.clone();
        next.keep_draft(None);
        self.store_preferences(next);
    }
    fn store_timeline(&mut self) -> bool {
        let mut next = self.desk.prefs.data.clone();
        if let Err(e) = next.write_timeline(&self.desk.prefs.studio) {
            self.info(format!("{e:#}"));
            return false;
        }
        if !self.store_preferences(next) {
            return false;
        }
        let p = &mut self.desk.prefs;
        let name = p.studio.name.trim().to_owned();
        let old = p.studio.loaded.replace(name.clone());
        p.studio.name.clone_from(&name);
        if let Some(old) = old.filter(|old| old != &name) {
            self.wifi.hue.retarget_scene(&old, Some(&name));
            self.retarget_stand_scene(&old, Some(&name));
        }
        true
    }
    fn store_timeline_copy(&mut self) -> bool {
        let mut next = self.desk.prefs.data.clone();
        let name = match next.write_timeline_copy(&self.desk.prefs.studio) {
            Ok(name) => name,
            Err(e) => {
                self.info(format!("{e:#}"));
                return false;
            }
        };
        // Only change the editor's identity after a successful local save.
        // Existing shortcuts, games and Hue references still point to the original.
        if !self.store_preferences(next) {
            return false;
        }
        let editor = &mut self.desk.prefs.studio;
        editor.loaded = Some(name.clone());
        editor.name = name;
        true
    }
    pub(super) fn studio_request(&mut self, action: Intent) {
        if self.studio_dirty() || matches!(action, Intent::Delete(_)) {
            self.desk.prefs.studio.pending = Some(action);
        } else {
            self.studio_switch(action);
        }
    }
    fn studio_switch(&mut self, action: Intent) {
        let p = &mut self.desk.prefs;
        match action {
            Intent::Load(name) => {
                if let Some(draft) = p.data.timelines.get(&name) {
                    self.studio.load_ambient(draft.ambient);
                    p.studio.load(&name, draft.clone());
                }
            }
            Intent::New(target) => {
                self.studio.load_ambient(None);
                p.studio.load("", Editor::blank());
                p.studio.origin = target;
                p.studio.draft.layers[0].target = target;
            }
            Intent::Delete(name) => {
                let mut next = p.data.clone();
                next.remove_timeline(&name);
                if self.store_preferences(next) {
                    self.wifi.hue.retarget_scene(&name, None);
                    self.retarget_stand_scene(&name, None);
                    self.studio_switch(Intent::New(None));
                }
            }
            Intent::Exit => {
                self.forget_recovered();
                self.desk.prefs.studio.leave = true;
            }
        }
    }
    pub(in crate::ui) fn confirm_studio_exit(&mut self) {
        self.desk.prefs.studio.pending = Some(Intent::Exit);
    }
    pub(in crate::ui) fn studio_dialog(&mut self, ctx: &Context) {
        if self.desk.message.is_some() {
            return;
        }
        if self.desk.prefs.studio.pending.is_none() {
            self.lighting_files(ctx);
        }
        if let Some(action) = self.desk.prefs.studio.pending.take() {
            let mut proceed = false;
            let mut save = false;
            let mut cancel = false;
            let prefs = &mut self.desk.prefs;
            let state = &mut prefs.studio;
            let m = Modal::new(Id::new("studio-change")).show(ctx, |ui| {
                ui.set_width((ctx.content_rect().width() - 48.).clamp(180., 420.));
                if let Intent::Delete(name) = &action {
                    heading(ui, tr("Remove timeline"));
                    ui.label(trf!("Remove “{0}” and its game and shortcut links? Unsaved edits to this timeline will be discarded.", name));
                    ui.horizontal(|ui| {
                        proceed = primary(ui, tr("Remove"), true);
                        cancel = command(ui, tr("Cancel")).clicked();
                    });
                } else {
                    heading(ui, tr("Save lighting changes?"));
                    ui.label(tr("The current Studio timeline has unsaved changes."));
                    // Let the user name a new draft or correct a conflicting
                    // rename without abandoning the requested switch or exit.
                    let width = ui.available_width().min(260.);
                    let field = title_field(ui, &mut state.name, "Untitled lighting", width);
                    let entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if state.loaded.is_none() && !entered && ui.memory(|m| m.focused().is_none()) {
                        field.request_focus();
                    }
                    let valid = state.validate(&prefs.data);
                    if let Err(e) = &valid {
                        caption(ui, notice(e.to_string()));
                    }
                    ui.horizontal_wrapped(|ui| {
                        save = primary(ui, tr("Save"), valid.is_ok());
                        proceed = command(ui, tr("Discard changes")).clicked();
                        cancel = command(ui, tr("Cancel")).clicked();
                    });
                    save |= entered && valid.is_ok();
                }
            });
            if proceed {
                self.studio_switch(action);
            } else if save {
                if self.store_timeline() {
                    self.studio_switch(action);
                } else {
                    // A failed save must not silently cancel a pending switch/exit.
                    // The error is shown by the normal message dialog.
                    self.desk.prefs.studio.pending = Some(action);
                }
            } else if !cancel && !m.should_close() {
                self.desk.prefs.studio.pending = Some(action);
            }
        }
        if std::mem::take(&mut self.desk.prefs.studio.leave) {
            self.finish_exit(ctx);
        }
    }
    pub(in crate::ui) fn edit_ambient_preset(
        &mut self,
        preset: Option<crate::studio::ambient::Preset>,
        dragging: bool,
    ) {
        let editor = &mut self.desk.prefs.studio;
        if editor.draft.ambient != preset {
            let original = editor.now();
            editor.draft.ambient = preset;
            editor.record_edit(original, dragging);
        }
    }

    pub(in crate::ui) fn ambient_draft(&self) -> &Timeline {
        &self.desk.prefs.studio.draft
    }

    fn play_draft(&mut self, targets: Vec<Output>, leaving: BTreeSet<Output>, by_itself: bool) {
        let state = &mut self.desk.prefs.studio;
        let program = crate::ui::studio::saved_playback(&state.draft);
        let title = match state.name.trim() {
            "" => tr("Timeline").to_owned(),
            name => name.to_owned(),
        };
        state.follow.sent(&state.draft);
        self.play_studio(title, &program, targets, leaving, by_itself);
    }
    pub(in crate::ui) fn auto_applies(&self) -> bool {
        self.desk.prefs.data.studio_auto_apply
    }
    #[cfg(test)]
    pub(in crate::ui) fn test_auto_apply(&mut self, on: bool) {
        self.desk.prefs.data.studio_auto_apply = on;
    }
    /// With Auto apply on, an edit reaches the devices once it settles.
    fn follow_edits(&mut self, ui: &Ui) {
        let lit = self.devices_lit();
        let state = &mut self.desk.prefs.studio;
        state.follow.drawn(ui.ctx().cumulative_frame_nr());
        if !self.desk.prefs.data.studio_auto_apply {
            state.follow.forget();
            return;
        }
        let playable = state.draft.validate().is_ok();
        if !playable && !unlit(&state.draft) {
            return;
        }
        let held = ui.input(|i| i.pointer.any_down());
        let due = state.follow.due(&state.draft, held, lit, Instant::now());
        if state.follow.edit.is_none() {
            return;
        }
        if !due || self.studio_modal_open() || !self.scene_ready() {
            ui.ctx().request_repaint_after(Duration::from_millis(60));
            return;
        }
        let state = &self.desk.prefs.studio;
        let program = crate::ui::studio::saved_playback(&state.draft);
        let targets = if playable {
            self.auto_apply_outputs(&program)
        } else {
            Vec::new()
        };
        let leaving = self.uncovered_outputs(&state.draft);
        if !targets.is_empty() {
            self.desk.prefs.studio.animate();
        }
        // Without a device to light, a later connection must not start this.
        self.play_draft(targets, leaving, true);
    }
    pub(in super::super) fn studio_editor(&mut self, ui: &mut Ui) {
        let all = ui.available_rect_before_wrap();
        ui.painter().rect_filled(all, 8, look::DESK);
        let mut page = child(ui, all.shrink2(vec2(12., 10.)), "studio-page");
        look::soften(&mut page);
        self.studio_page(&mut page);
        ui.advance_cursor_after_rect(all);
    }
    fn studio_maps(&self, zones: &Zones) -> canvas::Maps {
        zones
            .keys()
            .filter_map(|&t| self.studio_map(t).map(|layout| (t, layout)))
            .collect()
    }
    fn studio_page(&mut self, ui: &mut Ui) {
        let zones = self.studio_zones();
        let maps = self.studio_maps(&zones);
        let devices = self.studio_devices();
        // Layout choices are saved when the pointer lets go.
        if !ui.input(|i| i.pointer.primary_down() || i.pointer.primary_released()) {
            let prefs = &mut self.desk.prefs;
            prefs.studio.rack.effects = prefs.data.studio_effects_height;
            prefs.studio.show_timeline = prefs.data.studio_timeline;
        }
        let mut auto = self.desk.prefs.data.studio_auto_apply;
        let apply = {
            let state = &self.desk.prefs.studio;
            let open = !self.studio_modal_open();
            let program = (state.draft.validate().is_ok() && open)
                .then(|| crate::ui::studio::saved_playback(&state.draft));
            let leaving = if program.is_some() || open && unlit(&state.draft) {
                self.uncovered_outputs(&state.draft)
            } else {
                BTreeSet::new()
            };
            self.studio_apply(&state.name, program.as_ref(), leaving)
        };
        let power = look::Power {
            apply: &apply,
            auto: &mut auto,
            live: self.scenes_running(),
            can_stop: self.scene_ready(),
            after: self.after_stop(),
        };
        let clocks = self.studio_clocks(&self.desk.prefs.studio.draft);
        let prefs = &mut self.desk.prefs;
        prefs.studio.clocks = clocks;
        let frame = ui.ctx().cumulative_frame_nr();
        let places = &self.desk.places;
        prefs.studio.meet_desk(&places.desk, frame, &prefs.data);
        let (asks, original) = prefs.studio.shell(ui, &prefs.data, Some(power));
        let look::Asks {
            mut save,
            copy,
            request,
            applied,
            stop,
        } = asks;
        if applied {
            // The current draft plays as it is. Saving stays a separate choice.
            self.play_draft(apply.targets, apply.leaving, false);
        }
        if stop {
            self.stop_all_scenes();
        }
        if auto != self.desk.prefs.data.studio_auto_apply {
            let mut next = self.desk.prefs.data.clone();
            next.studio_auto_apply = auto;
            self.store_preferences(next);
            self.forget_held_edits();
        }
        {
            let prefs = &self.desk.prefs;
            let state = &prefs.studio;
            if state.changed(&prefs.data)
                && !state.name.trim().is_empty()
                && let Err(error) = state.validate(&prefs.data)
            {
                ui.colored_label(Color32::LIGHT_RED, notice(error.to_string()));
            }
        }
        ScrollArea::both()
            .id_salt("studio-workspace")
            .auto_shrink([false, false])
            .show_viewport(ui, |ui, viewport| {
                // Account for each open panel, its divider and the inner
                // card padding. A fixed 1000-point workspace hid Properties
                // at the app's minimum window width.
                let min_width = self.desk.prefs.studio.workspace_min_width();
                ui.set_width(viewport.width().max(min_width));
                let prefs = &mut self.desk.prefs;
                let state = &mut prefs.studio;
                let mut swatches = prefs.data.color_swatches.clone();
                let again = state.draw_workspace(
                    ui,
                    &devices,
                    &zones,
                    &maps,
                    self.snap.battery,
                    original,
                    viewport.height(),
                    Palette {
                        swatches: &mut swatches,
                        studio: &mut self.studio,
                    },
                );
                let nudging = state.canvas.nudging;
                if std::mem::take(&mut state.canvas.moved) || nudging {
                    self.desk.places.set(state.desk.clone(), nudging);
                }
                save |= state.canvas.save && state.changed(&prefs.data);
                if let Some(model) = state.canvas.retry_lighting.take()
                    && let Some(pid) = self.hardware.profile_connection(model)
                {
                    self.studio.refresh_panel(pid);
                }
                let open_ambient = state.rack.open_ambient;
                if again {
                    self.retry_panels();
                }
                let prefs = &self.desk.prefs;
                if swatches != prefs.data.color_swatches {
                    let mut next = prefs.data.clone();
                    next.color_swatches = swatches;
                    self.store_preferences(next);
                }
                if open_ambient {
                    self.open_ambient_tab();
                    ui.ctx().request_repaint();
                }
                let saved = if copy {
                    self.store_timeline_copy()
                } else if save {
                    self.store_timeline()
                } else {
                    true
                };
                let editing = !save
                    && !copy
                    && request.is_none()
                    && !open_ambient
                    && !self.studio_modal_open();
                if saved && let Some(action) = request {
                    self.studio_request(action);
                }
                // Scroll down for one device at a time.
                self.scene_stop_controls(ui);
                let state = &self.desk.prefs.studio;
                if state.draft.validate().is_ok() {
                    let name = if state.name.is_empty() {
                        tr("Timeline").to_owned()
                    } else {
                        state.name.clone()
                    };
                    let program = crate::ui::studio::saved_playback(&state.draft);
                    let can_save = editing
                        && self.studio_dirty()
                        && state.validate(&self.desk.prefs.data).is_ok();
                    self.scene_play_controls(
                        ui,
                        name.trim(),
                        &program,
                        can_save.then_some(Self::store_timeline),
                    );
                }
                crate::ui::focus::reveal(ui);
            });
        let state = &self.desk.prefs.studio;
        let (effects, timeline) = (state.rack.effects, state.show_timeline);
        let data = &self.desk.prefs.data;
        if (effects, timeline) != (data.studio_effects_height, data.studio_timeline)
            && !ui.input(|i| i.pointer.primary_down())
        {
            let mut next = data.clone();
            next.studio_effects_height = effects;
            next.studio_timeline = timeline;
            self.store_preferences(next);
        }
        if !self.studio_dirty() {
            self.forget_recovered();
        }
        self.follow_edits(ui);
    }

    pub(in super::super) fn room_ambient(&mut self, ui: &mut Ui) {
        let zones = self.studio_zones();
        let state = &self.desk.prefs.studio;
        let positions = state.canvas.origins(&state.draft, &zones);
        let layer = std::mem::take(&mut self.desk.prefs.studio.rack.open_ambient);
        self.studio_ambient(ui, &positions, layer);
        if positions.is_empty() {
            return;
        }
        // Which part of the screen each device shows.
        let maps = self.studio_maps(&zones);
        let state = &mut self.desk.prefs.studio;
        CollapsingHeader::new(tr("Arrange"))
            .id_salt("ambient-areas")
            .show(ui, |ui| state.ambient_areas(ui, &zones, &maps));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_overview_keeps_the_properties_visible_at_minimum_width() {
        let mut missing = vec![];
        let old = Language::current();
        for &language in Language::ALL {
            language.activate();
            let ctx = Context::default();
            crate::ui::style::configure(&ctx);
            let mut app = App::workspace(&ctx);
            let size = vec2(920., 630.);
            for _ in 0..2 {
                let frame = crate::ui::offscreen_frame(
                    &ctx,
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ui| app.gamer_room(ui),
                );
                // Visible and Opacity are under More options.
                for name in ["Brightness", "Reset", "Everything"] {
                    let visible = frame.shapes.iter().any(|s| {
                        let Shape::Text(text) = &s.shape else {
                            return false;
                        };
                        text.galley.text() == tr(name)
                            && !text.galley.elided
                            && s.clip_rect
                                .expand(1.)
                                .contains_rect(text.visual_bounding_rect())
                    });
                    if !visible {
                        missing.push((language, name));
                    }
                }
            }
            assert!(!app.studio_dirty());
        }
        old.activate();
        assert!(missing.is_empty(), "{missing:?}");
    }
    fn grant(target: Output, name: &str) -> Startup {
        Startup {
            name: name.into(),
            scope: crate::ui::studio::StartupScope {
                endpoint: "test".into(),
                profile: None,
                local: false,
                slot: Some(Slot::named(1, "Default")),
            },
            content: Startup::fingerprint(target, &Program::Layers(Timeline::default())).unwrap(),
        }
    }

    #[test]
    fn lighting_from_a_test_build_keeps_every_device_and_the_unsaved_draft() {
        let timeline = |kind: &str| {
            serde_json::json!({"length":4000,"level":35,"layers":[{
                "name":kind,"kind":kind,"visible":true,"opacity":100,"blend":"Normal",
                "mask":[15],"target":"Dock",
                "parts":{
                    "Dock":{"Zones":[15]},
                    "Product-026B":{"Lights":{"layout":1,"cells":[
                        crate::studio::layout::find(619, 1).unwrap().visible().next().unwrap().id
                    ]}}
                },
                "angle":0,"start":0,"end":4000,"reverse":false,
                "stops":{"0":[1,2,3],"1000":[1,2,3]}}]})
        };
        let draft = serde_json::json!({
            "name":"Night","loaded":null,"origin":null,"selected":0,
            "timeline":timeline("Wave")
        });
        let file = serde_json::json!({
            "schema_version":1,"welcome_complete":true,
            "tab_memory":{"last":"studio","spots":{},"studio":draft},
            "timelines":{"Desk":timeline("Static")}
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("desktop.json");
        std::fs::write(&path, file.to_string()).unwrap();
        let read = || -> serde_json::Value {
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
        };
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        let editor = &app.desk.prefs.studio;
        assert_eq!((editor.name.as_str(), &editor.loaded), ("Night", &None));
        assert_eq!(editor.draft.layers[0].parts.len(), 2);
        let night = editor.draft.clone();
        assert!(app.studio_dirty() && !app.studio.test_pending());

        // Another setting is written. Nothing is lost, also after a crash.
        let mut next = app.desk.prefs.data.clone();
        next.hide_notices = true;
        assert!(app.store_preferences(next));
        assert_eq!(read()["timelines"], file["timelines"]);
        assert_eq!(read()["tab_memory"], file["tab_memory"]);

        // Once it's saved, the next start doesn't bring the old copy back.
        assert!(app.store_timeline());
        app.studio_switch(Intent::Exit);
        assert_eq!(app.timelines()["Night"], night);
        assert_eq!(read()["tab_memory"]["last"], "studio");
        assert!(read()["tab_memory"].get("studio").is_none());
        let mut again = App::workspace(&ctx);
        again.test_desktop(&dir);
        assert!(!again.studio_dirty() && again.desk.prefs.studio.name.is_empty());
        assert_eq!(again.timelines()["Night"], night);
    }

    #[test]
    fn an_offline_only_edit_can_be_saved_as_a_copy_without_replacing_a_game_link() {
        let mut p = Preferences::default();
        let mut game = crate::games::Game::new_link();
        game.scenes.insert(Output::Mouse, "Stars".into());
        p.games.insert("game.exe".into(), game);
        p.timelines.insert("Stars".into(), Timeline::default());
        let before = p.clone();
        let mut editor = Editor::default();
        editor.load("Stars", Timeline::default());
        let layer = &mut editor.draft.layers[0];
        layer.target = Some(Output::Product(0x0221));
        layer.pixels = Some(crate::studio::layout::Selection {
            layout: 1,
            cells: crate::studio::layout::design::find(0x0221, 1)
                .unwrap()
                .all(),
        });
        let mut live = Layer::new(crate::studio::Kind::Static, editor.draft.length);
        live.visible = false;
        editor.draft.layers.push(live);
        let error = p.write_timeline(&editor).unwrap_err();
        assert!(error.to_string().contains("Save as copy"));
        assert!(before == p);
        editor.draft.layers[1].visible = true;
        assert!(editor.validate(&p).is_ok());
        editor.draft.layers[1].visible = false;
        editor.name = "Offline".into();
        editor.loaded = None;
        p.write_timeline(&editor).unwrap();
        assert_eq!(p.timelines["Stars"], before.timelines["Stars"]);
        assert_eq!(p.timelines["Offline"], editor.draft);
        assert!(p.games == before.games && !p.scene_linked("Offline"));
        assert!(p.portable_preferences().is_ok());
    }

    #[test]
    fn a_scene_name_alone_or_a_preset_cannot_grant_startup_playback() {
        let legacy = br#"{"language":"de","startup_lighting":{"Mouse":"Stars"}}"#;
        let mut p = Preferences::decode(Some(legacy)).unwrap();
        assert_eq!(p.language.as_deref(), Some("de"));
        assert!(p.startup_lighting.is_empty());
        p.startup_lighting
            .insert(Output::Mouse, grant(Output::Mouse, "Stars"));
        p.scenes.insert("Stars".into(), Light::default());
        let bytes = serde_json::to_vec(&p).unwrap();
        let clean = Preferences::decode(Some(&bytes)).unwrap();
        assert!(clean.startup_lighting.is_empty());
        assert!(clean.scenes.contains_key("Stars"));
    }

    #[test]
    fn old_build_or_import_reusing_a_name_cannot_reuse_an_approval() {
        let mut prefs = Preferences::default();
        prefs.timelines.insert("Stars".into(), Timeline::default());
        prefs
            .startup_lighting
            .insert(Output::Mouse, grant(Output::Mouse, "Stars"));
        let saved = serde_json::to_value(&prefs).unwrap();
        let decode = |value: &serde_json::Value| {
            Preferences::decode(Some(&serde_json::to_vec(value).unwrap())).unwrap()
        };
        assert_eq!(decode(&saved).startup_lighting, prefs.startup_lighting);
        let mut legacy = saved.clone();
        let approval = legacy["startup_lighting"]["Mouse"].as_object_mut().unwrap();
        assert_eq!(approval["endpoint"], "test");
        assert!(approval.remove("content").is_some());
        assert!(decode(&legacy).startup_lighting.is_empty());
        // A build that does not understand the startup map saved a
        // different, otherwise valid timeline under the same name.
        let mut replaced = saved;
        replaced["timelines"]["Stars"]["level"] = 8.into();
        let next = decode(&replaced);
        assert!(next.startup_lighting.is_empty());
        assert_eq!(next.timelines["Stars"].level, 8);
    }

    #[test]
    fn explicit_safe_edits_and_renames_keep_the_matching_startup_selection() {
        let mut prefs = Preferences::default();
        let mut editor = Editor::default();
        editor.load("Stars", Timeline::default());
        prefs.timelines.insert("Stars".into(), editor.draft.clone());
        let original = grant(Output::Mouse, "Stars");
        prefs
            .startup_lighting
            .insert(Output::Mouse, original.clone());
        editor.name = "Night".into();
        editor.draft.level = 8;
        prefs.write_timeline(&editor).unwrap();
        let encoded = serde_json::to_vec(&prefs).unwrap();
        let reopened = Preferences::decode(Some(&encoded)).unwrap();
        let saved = &reopened.startup_lighting[&Output::Mouse];
        assert_eq!(saved.name, "Night");
        assert_eq!(saved.scope, original.scope);
        assert_ne!(saved.content, original.content);
    }

    #[test]
    fn saving_an_input_layer_removes_only_affected_startup_grants() {
        for kind in [Kind::Audio, Kind::Reactive] {
            let mut p = Preferences::default();
            let mut e = Editor::default();
            e.load("Stars", Timeline::default());
            p.timelines.insert("Stars".into(), e.draft.clone());
            for target in [Output::Mouse, Output::Dock] {
                p.startup_lighting.insert(target, grant(target, "Stars"));
            }
            let mut input = Layer::new(kind, e.draft.length);
            input.target = Some(Output::Mouse);
            e.draft.layers.push(input);
            p.write_timeline(&e).unwrap();
            assert_eq!(
                p.startup_lighting,
                [(Output::Dock, grant(Output::Dock, "Stars"))].into()
            );
            // Also fail closed when the modified timeline is read from disk.
            p.startup_lighting
                .insert(Output::Mouse, grant(Output::Mouse, "Stars"));
            let bytes = serde_json::to_vec(&p).unwrap();
            let clean = Preferences::decode(Some(&bytes)).unwrap();
            assert_eq!(
                clean.startup_lighting,
                [(Output::Dock, grant(Output::Dock, "Stars"))].into()
            );
        }
    }

    #[test]
    fn ambient_drag_undo_redo_and_opening_a_plain_timeline_do_not_start_playback() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let initial = app.ambient_draft().clone();
        let mut preset = crate::studio::ambient::Preset {
            region: [5, 0, 100, 100],
            spatial: true,
            rate: Default::default(),
            tuning: Default::default(),
            overlay: None,
        };
        for left in [7, 11, 15] {
            preset.region[0] = left;
            app.edit_ambient_preset(Some(preset), true);
        }
        let editor = &mut app.desk.prefs.studio;
        editor.record_edit(editor.now(), false);
        let steps: Vec<_> = editor.history.iter().map(|step| &step.draft).collect();
        assert_eq!(steps, [&initial]);
        let mut key = |key| {
            let modifiers = Modifiers::COMMAND;
            let _ = crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    events: vec![Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                },
                |ui| editor.toolbar(ui),
            );
            editor.draft.ambient
        };
        assert_eq!(key(Key::Z), None);
        assert_eq!(key(Key::Y), Some(preset));
        app.studio_switch(Intent::New(None));
        assert_eq!(app.ambient_draft(), &initial);
        assert!(!app.studio_dirty());
    }

    #[test]
    fn new_lighting_starts_with_a_bright_wave_and_is_not_an_edit() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let bright = |app: &App| {
            let t = app.ambient_draft();
            assert_eq!((t.level, t.layers.len()), (80, 1));
            assert_eq!(t.layers[0].kind, crate::studio::Kind::Wave);
            assert!(!app.studio_dirty());
            t.validate().unwrap();
        };
        bright(&app);
        app.desk.prefs.studio.draft.level = 20;
        assert!(app.studio_dirty());
        app.studio_switch(Intent::New(None));
        bright(&app);
    }

    #[test]
    fn renaming_preserves_links_and_a_collision_does_not_replace_another_timeline() {
        let mut p = Preferences::default();
        let mut e = Editor {
            name: "Stars".into(),
            ..Default::default()
        };
        p.write_timeline(&e).unwrap();
        p.games
            .entry("game.exe".into())
            .or_default()
            .scenes
            .insert(Output::Mouse, "Stars".into());
        p.scenes.insert("Reserved".into(), Light::default());
        p.startup_lighting
            .insert(Output::Mouse, grant(Output::Mouse, "Stars"));
        e.load("Stars", p.timelines["Stars"].clone());
        assert!(!e.changed(&p));
        e.name = "Reserved".into();
        let old = p.clone();
        assert!(p.write_timeline(&e).is_err());
        assert!(p == old);
        e.name = "Sky".into();
        p.write_timeline(&e).unwrap();
        assert_eq!(p.games["game.exe"].scenes[&Output::Mouse], "Sky");
        assert_eq!(p.startup_lighting[&Output::Mouse].name, "Sky");
        assert!(!p.timelines.contains_key("Stars"));
        p.remove_timeline("Sky");
        assert!(p.games["game.exe"].scenes.is_empty());
        assert!(p.startup_lighting.is_empty());
    }

    #[test]
    fn a_new_timeline_can_be_named_and_saved_from_the_switch_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        app.open_studio(Output::Dock);
        app.desk.prefs.studio.draft.level = 88;
        app.open_studio(Output::Mouse);
        let mut frame = |events| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 800.))),
                    events,
                    ..Default::default()
                },
                |ui| app.studio_dialog(ui.ctx()),
            );
        };
        let enter = || Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(vec![]);
        frame(vec![]);
        // The dialog opens with the name field ready for typing.
        frame(vec![Event::Text("Stars".into())]);
        frame(vec![enter()]);
        assert!(app.desk.prefs.data.timelines.contains_key("Stars"));
        assert!(app.desk.prefs.studio.pending.is_none());
        // The switch the user asked for went through.
        assert_eq!(app.desk.prefs.studio.origin, Some(Output::Mouse));
    }

    #[test]
    fn invalid_or_failed_dialog_saves_keep_the_draft_and_pending_switch() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        app.save_test_timeline("Taken", Default::default());
        app.open_studio(Output::Dock);
        app.desk.prefs.studio.draft.level = 88;
        app.open_studio(Output::Mouse);
        let frame = |app: &mut App, events| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 540.))),
                    events,
                    ..Default::default()
                },
                |ui| app.studio_dialog(ui.ctx()),
            );
        };
        let key = |key, pressed| Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        frame(&mut app, vec![Event::Text("Taken".into())]);
        frame(&mut app, vec![key(Key::Enter, true)]);
        assert_eq!(app.timelines()["Taken"].level, Timeline::default().level);
        assert!(app.desk.prefs.studio.pending.is_some());
        assert_eq!(app.desk.prefs.studio.draft.level, 88);
        assert!(app.desk.message.is_none());
        app.desk.prefs.studio.name = "New".into();
        frame(&mut app, vec![key(Key::Enter, false)]);
        let mut other = App::workspace(&ctx);
        other.test_desktop(&dir);
        other.save_test_timeline("Another", Default::default());
        frame(&mut app, vec![key(Key::Enter, true)]);
        assert!(app.desk.message.is_some(), "save conflict was reported");
        assert!(matches!(
            app.desk.prefs.studio.pending,
            Some(Intent::New(Some(Output::Mouse)))
        ));
        assert!(!app.timelines().contains_key("New"));
        assert_eq!(app.desk.prefs.studio.name, "New");
        app.desk.message = None;
        frame(&mut app, vec![key(Key::Enter, false)]);
        frame(&mut app, vec![key(Key::Escape, true)]);
        assert!(app.desk.prefs.studio.pending.is_none());
        assert_eq!(app.desk.prefs.studio.origin, Some(Output::Dock));
        assert_eq!(app.desk.prefs.studio.draft.level, 88);
    }

    #[test]
    fn gamer_room_copy_does_not_rename_or_retarget_original() {
        let mut p = Preferences::default();
        let mut e = Editor {
            name: "Original".into(),
            ..Default::default()
        };
        p.write_timeline(&e).unwrap();
        p.games
            .entry("game.exe".into())
            .or_default()
            .scenes
            .insert(Output::Mouse, "Original".into());
        e.load("Original", p.timelines["Original"].clone());
        e.draft.level = 77;
        let copy = p.write_timeline_copy(&e).unwrap();
        assert_ne!(copy, "Original");
        assert_eq!(p.timelines[&copy].level, 77);
        assert_ne!(p.timelines["Original"].level, 77);
        assert_eq!(p.games["game.exe"].scenes[&Output::Mouse], "Original");
        assert_eq!(e.loaded.as_deref(), Some("Original"));
        assert_eq!(e.name, "Original");
        let before = p.clone();
        e.draft.layers.clear();
        assert!(p.write_timeline_copy(&e).is_err());
        assert!(p == before);
    }

    #[test]
    fn gamer_room_failed_copy_save_keeps_original_editor_identity() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        // No test desktop path: persistence is deliberately unavailable.
        let draft = Timeline::default();
        let prefs = &mut app.desk.prefs;
        prefs
            .data
            .timelines
            .insert("Original".into(), draft.clone());
        prefs.studio.load("Original", draft);
        prefs.studio.draft.level = 72;
        assert!(!app.store_timeline_copy());
        let prefs = &app.desk.prefs;
        assert_eq!(prefs.studio.loaded.as_deref(), Some("Original"));
        assert_eq!(prefs.studio.name, "Original");
        assert_eq!(prefs.studio.draft.level, 72);
        assert_eq!(prefs.data.timelines.len(), 1);
        assert_ne!(prefs.data.timelines["Original"].level, 72);
    }

    #[test]
    fn gamer_room_missing_original_cannot_be_recreated_by_stale_editor() {
        let mut p = Preferences::default();
        let mut e = Editor {
            name: "Original".into(),
            ..Default::default()
        };
        p.write_timeline(&e).unwrap();
        e.load("Original", p.timelines["Original"].clone());
        p.remove_timeline("Original");
        assert!(p.write_timeline(&e).is_err());
        assert!(!p.timelines.contains_key("Original"));
    }

    #[test]
    fn opening_studio_from_a_device_is_not_an_edit_but_changes_protect_switch_and_exit() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.open_studio(Output::Dock);
        assert!(!app.studio_dirty());
        assert_eq!(
            app.desk.prefs.studio.draft.layers[0].target,
            Some(Output::Dock)
        );
        app.desk.prefs.studio.draft.level = 88;
        app.open_studio(Output::Mouse);
        assert!(app.studio_dirty());
        assert!(matches!(
            app.desk.prefs.studio.pending,
            Some(Intent::New(Some(Output::Mouse)))
        ));
        assert_eq!(app.desk.prefs.studio.draft.level, 88);
        app.request_exit(&ctx);
        assert!(app.confirming_studio_exit());
        assert!(!app.closing);
        let escape = Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        for events in [vec![], vec![], vec![escape]] {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    events,
                    ..Default::default()
                },
                |ui| app.studio_dialog(ui.ctx()),
            );
        }
        assert!(!app.confirming_studio_exit());
        assert!(!app.closing && app.studio_dirty());
    }

    #[test]
    fn only_a_settled_edit_is_due_and_a_stopped_device_stays_dark() {
        let start = Instant::now();
        let later = start + SETTLE;
        let mut old = Timeline::default();
        old.layers.push(Layer::new(Kind::Static, old.length));
        type Change = fn(&mut Timeline);
        let changes: [Change; 5] = [
            |t| t.layers.swap(0, 1),
            |t| t.layers[0].change(Kind::Fire),
            |t| t.level = 20,
            |t| t.layers.truncate(1),
            |t| t.layers[0].target = Some(Output::Dock),
        ];
        for change in changes {
            let mut f = Follow::default();
            assert!(!f.due(&old, false, false, start), "opening is not an edit");
            assert!(!f.due(&old, false, false, later));
            let mut new = old.clone();
            change(&mut new);
            assert!(!f.due(&new, false, false, start), "wait until it settles");
            assert!(!f.due(&new, true, false, later), "still dragging");
            assert!(f.due(&new, false, false, later));
            // Undone again before it was sent.
            assert!(!f.due(&old, false, false, later) && f.edit.is_none());
            f.sent(&new);
            assert!(!f.due(&new, false, false, later + SETTLE));
            // Other lighting was opened, or the Studio was left and reopened.
            f = f.reopened();
            assert!(!f.due(&old, false, false, later) && f.edit.is_none());
            f.drawn(5);
            assert!(!f.due(&new, false, false, later) && f.edit.is_none());
        }
        // These don't change what plays.
        type Quiet = fn(&mut Timeline);
        let quiet: [Quiet; 3] = [
            |t| t.layers[0].name = "Mine".into(),
            |t| {
                t.layers[0].folder = Some(crate::studio::Folder {
                    name: "Group".into(),
                    visible: true,
                })
            },
            |t| {
                let mut hidden = Layer::new(Kind::Fire, t.length);
                hidden.visible = false;
                t.layers.insert(0, hidden);
            },
        ];
        for change in quiet {
            let mut new = old.clone();
            change(&mut new);
            assert!(!edited(&old, &new, true));
        }
        let mut f = Follow::default();
        let mut moved = old.clone();
        moved.positions.insert(Output::Dock, [200, 0]);
        assert!(!f.due(&old, false, false, start));
        assert!(!f.due(&moved, false, false, start) && f.edit.is_none());
        assert!(!f.due(&moved, false, true, start) && f.edit.is_some());
    }

    #[test]
    fn a_device_without_the_effect_gets_its_own_lighting_back() {
        use crate::catalog::{scenes::Panel, units::Unit};
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        let pids = [0x28d, 0x26c];
        let [a, b] = pids.map(Output::Product);
        for pid in pids {
            let unit = Unit::new(pid, b"keyboard", 1);
            app.hardware.connected.push(pid);
            app.hardware.arrivals.insert(pid, unit);
            app.studio
                .test_panel(pid, unit, Panel::static_sample(pid, 5));
        }
        app.desk.prefs.data.studio_auto_apply = true;
        app.open_studio(a);
        let frame = |app: &mut App| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 740.))),
                    ..Default::default()
                },
                |ui| app.gamer_room(ui),
            );
        };
        let settle = |app: &mut App| {
            frame(app);
            std::thread::sleep(SETTLE + Duration::from_millis(30));
            frame(app);
        };
        let finish = |app: &mut App| {
            assert!(app.studio.test_pending());
            app.pending = None;
            app.scene_result(Ok(()));
        };
        let lit = |app: &App| [a, b].map(|t| app.playing_on(t));
        settle(&mut app);
        let effect = |target| {
            let mut l = Layer::new(Kind::Static, 1000);
            l.target = Some(target);
            l
        };
        app.desk.prefs.studio.draft.layers = vec![effect(a), effect(b)];
        settle(&mut app);
        finish(&mut app);
        assert_eq!((lit(&app), app.studio.test_pending()), ([true; 2], false));
        // Turned off on one device: first the rest, then that device.
        app.desk.prefs.studio.draft.layers[1].visible = false;
        settle(&mut app);
        finish(&mut app);
        assert_eq!(lit(&app), [true, true]);
        finish(&mut app);
        assert_eq!(
            (lit(&app), app.studio.test_pending()),
            ([true, false], false)
        );
        // That wasn't the user's Stop, so the effect can come back.
        app.desk.prefs.studio.draft.layers[1].visible = true;
        settle(&mut app);
        finish(&mut app);
        assert_eq!(lit(&app), [true; 2]);
        // Neither does an effect for lights that the device doesn't have.
        app.desk.prefs.studio.draft.layers[1].mask.insert(7);
        settle(&mut app);
        finish(&mut app);
        finish(&mut app);
        assert_eq!(
            (lit(&app), app.studio.test_pending()),
            ([true, false], false)
        );
        app.desk.prefs.studio.draft.layers[1].mask.clear();
        settle(&mut app);
        finish(&mut app);
        assert_eq!(lit(&app), [true; 2]);
        // Without any effect, every device gets its own lighting back.
        for l in &mut app.desk.prefs.studio.draft.layers {
            l.visible = false;
        }
        settle(&mut app);
        finish(&mut app);
        finish(&mut app);
        assert_eq!((lit(&app), app.studio.test_pending()), ([false; 2], false));
    }

    #[test]
    fn auto_apply_is_off_at_first_remembered_and_never_relights_a_stopped_device() {
        use crate::catalog::{scenes::Panel, units::Unit};
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        let pid = 0x28d;
        let target = Output::Product(pid);
        let unit = Unit::new(pid, b"keyboard", 1);
        app.hardware.connected = vec![pid];
        app.hardware.arrivals.insert(pid, unit);
        app.studio
            .test_panel(pid, unit, Panel::static_sample(pid, 5));
        app.open_studio(target);
        let frame = |app: &mut App, events| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 740.))),
                    events,
                    ..Default::default()
                },
                |ui| app.gamer_room(ui),
            )
        };
        let settle = |app: &mut App| {
            frame(app, vec![]);
            std::thread::sleep(SETTLE + Duration::from_millis(30));
            frame(app, vec![]);
        };
        let finish = |app: &mut App| {
            assert!(app.studio.test_pending());
            app.pending = None;
            app.scene_result(Ok(()));
        };
        settle(&mut app);
        app.desk.prefs.studio.draft.level = 60;
        settle(&mut app);
        assert!(!app.studio.test_pending(), "off by default");
        // The switch itself is not an edit.
        let shown = frame(&mut app, vec![]);
        let at = shown
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == tr("Auto apply") => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Missing Auto apply");
        let event = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&mut app, vec![Event::PointerMoved(at), event(true)]);
        frame(&mut app, vec![event(false)]);
        assert!(app.desk.prefs.data.studio_auto_apply);
        let bytes = serde_json::to_vec(&app.desk.prefs.data).unwrap();
        assert!(Preferences::decode(Some(&bytes)).unwrap().studio_auto_apply);
        settle(&mut app);
        assert!(!app.studio.test_pending());
        app.desk.prefs.studio.draft.level = 70;
        settle(&mut app);
        finish(&mut app);
        assert!(app.playing_on(target));
        assert!(app.timelines().is_empty());
        settle(&mut app);
        assert!(!app.studio.test_pending(), "sent once");
        // Stopped on another page.
        app.stop_playing_on(target);
        finish(&mut app);
        assert!(!app.playing_on(target));
        for _ in 0..3 {
            crate::ui::offscreen_frame(&ctx, RawInput::default(), |_| {});
        }
        settle(&mut app);
        app.desk.prefs.studio.draft.level = 80;
        settle(&mut app);
        assert!(!app.studio.test_pending());
    }

    #[test]
    fn apply_is_in_view_and_plays_an_unnamed_draft_without_saving_it() {
        use crate::catalog::{scenes::Panel, units::Unit};
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        let pid = 0x28d;
        let target = Output::Product(pid);
        let frame = |app: &mut App, events| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 740.))),
                    events,
                    ..Default::default()
                },
                |ui| app.gamer_room(ui),
            )
        };
        let button = |app: &mut App| {
            frame(app, vec![]);
            frame(app, vec![])
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == tr("Apply") => {
                        let at = t.visual_bounding_rect();
                        assert!(s.clip_rect.contains_rect(at), "Apply is out of view");
                        Some(at.center())
                    }
                    _ => None,
                })
                .expect("Missing Apply")
        };
        let event = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        // Nothing connected: visible, but it does nothing.
        app.open_studio(target);
        let at = button(&mut app);
        frame(&mut app, vec![Event::PointerMoved(at), event(at, true)]);
        frame(&mut app, vec![event(at, false)]);
        assert!(!app.studio.test_pending());

        let connect = |app: &mut App, id: &[u8], number| {
            let unit = Unit::new(pid, id, number);
            app.hardware.connected = vec![pid];
            app.hardware.arrivals.insert(pid, unit);
            app.studio
                .test_panel(pid, unit, Panel::static_sample(pid, 5));
        };
        connect(&mut app, b"keyboard", 1);
        // A keyboard replaced during the press gets nothing.
        let at = button(&mut app);
        frame(&mut app, vec![Event::PointerMoved(at), event(at, true)]);
        connect(&mut app, b"replacement", 2);
        frame(&mut app, vec![event(at, false)]);
        assert!(!app.studio.test_pending());

        let at = button(&mut app);
        frame(&mut app, vec![Event::PointerMoved(at), event(at, true)]);
        frame(&mut app, vec![event(at, false)]);
        assert!(app.studio.test_pending());
        assert!(app.timelines().is_empty());
        app.pending = None;
        app.scene_result(Ok(()));
        assert!(app.playing_on(target));
    }

    #[test]
    fn saving_is_local_and_explicit_playback_checks_the_connection_and_reports_failures() {
        use crate::catalog::{scenes::Panel, units::Unit};
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        let pid = 0x28d;
        let target = Output::Product(pid);
        let unit = Unit::new(pid, b"keyboard", 1);
        app.hardware.connected = vec![pid];
        app.hardware.arrivals.insert(pid, unit);
        app.studio
            .test_panel(pid, unit, Panel::static_sample(pid, 5));
        app.open_studio(target);
        app.desk.prefs.studio.name = "Save apply".into();
        let frame = |app: &mut App, events| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 1450.))),
                    events,
                    ..Default::default()
                },
                |ui| app.gamer_room(ui),
            )
        };
        let click = |app: &mut App, label: &str, replace: bool| {
            let out = frame(app, vec![]);
            let pos = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label => {
                        Some(t.visual_bounding_rect().center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("Missing {label}"));
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame(app, vec![Event::PointerMoved(pos), button(true)]);
            if replace {
                let other = Unit::new(pid, b"replacement", 2);
                app.hardware.arrivals.insert(pid, other);
                app.studio
                    .test_panel(pid, other, Panel::static_sample(pid, 5));
            }
            frame(app, vec![button(false)]);
        };
        click(&mut app, tr("Save"), false);
        assert_eq!(app.timelines()["Save apply"], app.desk.prefs.studio.draft);
        assert!(!app.studio.test_pending());
        app.desk.prefs.studio.draft.level = 40;
        let play = tr("Save and play on all");
        click(&mut app, play, true);
        assert!(!app.studio.test_pending());
        assert!(app.studio_dirty());
        click(&mut app, play, false);
        assert_eq!(app.timelines()["Save apply"].level, 40);
        assert!(app.studio.test_pending());
        app.pending = None;
        app.scene_result(Ok(()));
        assert!(app.playing_on(target));

        app.desk.prefs.studio.draft.level = 50;
        click(&mut app, play, false);
        assert_eq!(app.timelines()["Save apply"].level, 50);
        assert!(app.studio.test_pending());
        app.pending = None;
        app.scene_result(Err("Simulated device write failed".into()));
        assert_eq!(
            app.desk.message.as_deref(),
            Some("Simulated device write failed")
        );
    }
}
