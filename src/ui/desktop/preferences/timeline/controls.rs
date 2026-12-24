//! Profile and window transitions all share one unsaved-changes check.
use super::*;

pub(super) enum Intent {
    New(Option<Output>),
    Load(String),
    Delete(String),
    Exit,
}
impl Preferences {
    pub(super) fn unique_scene(&self, base: &str) -> String {
        let base = base.trim();
        let mut i = 1;
        let mut name = base.to_owned();
        while self.scenes.contains_key(&name) || self.timelines.contains_key(&name) {
            i += 1;
            name = format!("{base} ({i})");
        }
        name
    }
    fn remove_timeline(&mut self, name: &str) {
        self.timelines.remove(name);
        self.hue.retarget(name, None);
        self.global.retain(|link| !link.uses_scene(name));
        for game in self.games.values_mut() {
            game.scenes.retain(|_, s| s != name);
        }
    }
    fn write_timeline(&mut self, e: &Editor) -> Result<()> {
        e.validate(self)?;
        let name = e.name.trim();
        if let Some(old) = e.loaded.as_deref()
            && old != name
        {
            ensure!(
                self.timelines.remove(old).is_some(),
                "The original timeline has changed."
            );
            self.hue.retarget(old, Some(name));
            for link in &mut self.global {
                link.rename_scene(old, name);
            }
            for game in self.games.values_mut() {
                for reference in game.scenes.values_mut().filter(|s| *s == old) {
                    *reference = name.into();
                }
            }
        }
        self.timelines.insert(name.into(), e.draft.clone());
        Ok(())
    }
}
impl Editor {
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
            !p.scenes.contains_key(name)
                && (self.loaded.as_deref() == Some(name) || !p.timelines.contains_key(name)),
            "This name is already in use. Choose another name."
        );
        self.draft.validate()
    }
}
/// What the devices get. An effect without lights stays in the Studio.
fn lit(draft: &Timeline) -> Timeline {
    let mut draft = draft.clone();
    draft.layers.retain(|l| !canvas::nothing(l));
    draft
}
impl Editor {
    /// Auto apply is on and the devices don't have the last edit yet.
    fn unsent_edit(&mut self) -> bool {
        if !self.options.auto {
            self.rested = None;
            return false;
        }
        match &self.sent {
            Some(sent) => sent.draft != self.draft,
            // Opening lighting is not an edit, so nothing starts by itself.
            None => {
                let rested = self.rested.get_or_insert_with(|| self.draft.clone());
                edited(rested, &self.draft)
            }
        }
    }
}
/// The lighting itself changed. Arranging the desk is not an edit.
fn edited(old: &Timeline, new: &Timeline) -> bool {
    let mut new = new.clone();
    new.positions.clone_from(&old.positions);
    *old != new
}
impl App {
    pub(in crate::ui) fn studio_dirty(&self) -> bool {
        self.desk.prefs.studio.changed(&self.desk.prefs.data)
    }
    pub(in crate::ui) fn open_studio(&mut self, target: Output) {
        self.go(Screen::GamerRoom);
        let dirty = self.studio_dirty();
        let editor = &mut self.desk.prefs.studio;
        if editor.loaded.is_none() && !dirty {
            editor.origin = Some(target);
            editor.draft.layers[0].target = Some(target);
            // Not an edit, so Auto apply starts nothing.
            editor.rested = None;
            editor.canvas.reset_view();
        } else if let Some(index) = editor
            .draft
            .layers
            .iter()
            .position(|l| l.target == Some(target) || l.parts.contains_key(&target))
            .or_else(|| {
                let whole = |l: &Layer| l.target.is_none() && l.parts.is_empty();
                editor.draft.layers.iter().position(whole)
            })
        {
            editor.selected = index;
            editor.canvas.reset_view();
        } else {
            self.studio_request(Intent::New(Some(target)));
        }
    }
    fn store_timeline(&mut self) -> bool {
        if self.desk.prefs.studio.name.trim().is_empty() {
            let name = self.desk.prefs.data.unique_scene(tr("My lighting"));
            self.desk.prefs.studio.name = name;
        }
        let mut next = self.desk.prefs.data.clone();
        if let Err(e) = next.write_timeline(&self.desk.prefs.studio) {
            self.info(format!("{e:#}"));
            return false;
        }
        if !self.store_preferences(next) {
            return false;
        }
        let p = &mut self.desk.prefs;
        let name = p.studio.name.trim();
        if let Some(old) = p.studio.loaded.as_deref().filter(|&old| old != name) {
            self.wifi.hue.retarget_scene(old, Some(name));
        }
        p.studio.loaded = Some(name.into());
        p.studio.name = name.into();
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
                    p.studio.load(&name, draft.clone());
                }
            }
            Intent::New(target) => {
                p.studio.load("", Editor::blank());
                p.studio.origin = target;
                p.studio.draft.layers[0].target = target;
            }
            Intent::Delete(name) => {
                let mut next = p.data.clone();
                next.remove_timeline(&name);
                if self.store_preferences(next) {
                    self.wifi.hue.retarget_scene(&name, None);
                    self.studio_switch(Intent::New(None));
                }
            }
            Intent::Exit => {
                self.desk.prefs.studio.leave = true;
            }
        }
    }
    pub(in crate::ui) fn confirm_studio_exit(&mut self) {
        self.desk.prefs.studio.pending = Some(Intent::Exit);
    }
    pub(in crate::ui) fn studio_dialog(&mut self, ctx: &Context) {
        if self.desk.prefs.studio.pending.is_none() {
            self.lighting_files(ctx);
        }
        if let Some(action) = self.desk.prefs.studio.pending.take() {
            let mut proceed = false;
            let mut save = false;
            let mut cancel = false;
            let state = &self.desk.prefs.studio;
            let m = Modal::new(Id::new("studio-change")).show(ctx, |ui| {
                ui.set_width(420.);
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
                    let valid = state.validate(&self.desk.prefs.data);
                    if let Err(e) = &valid {
                        caption(ui, notice(e.to_string()));
                    }
                    ui.horizontal(|ui| {
                        save = primary(ui, tr("Save"), valid.is_ok());
                        proceed = command(ui, tr("Discard changes")).clicked();
                        cancel = command(ui, tr("Cancel")).clicked();
                    });
                }
            });
            if proceed || save && self.store_timeline() {
                self.studio_switch(action);
            } else if !save && !cancel && !m.should_close() {
                self.desk.prefs.studio.pending = Some(action);
            }
        }
        if std::mem::take(&mut self.desk.prefs.studio.leave) {
            self.finish_exit(ctx);
        }
    }
    pub(in super::super) fn studio_editor(&mut self, ui: &mut Ui) {
        let zones = self.studio_zones();
        let maps = zones
            .keys()
            .filter_map(|&t| self.studio_map(t).map(|layout| (t, layout)))
            .collect();
        let devices = self.studio_devices();
        let live = self.studio_live();
        let blocked = self.studio_blocked(&devices);
        let battery = self.snap.battery;
        let rivals = self.lighting_rivals();
        let prefs = &mut self.desk.prefs;
        let asks = prefs.studio.draw(
            ui,
            &Room {
                zones: &zones,
                maps: &maps,
                devices: &devices,
                battery,
                blocked: blocked.as_deref(),
                rivals: rivals.as_deref(),
                live,
                prefs: &prefs.data,
                desk: &self.desk.places.desk,
            },
        );
        for ask in asks {
            match ask {
                Ask::Save => {
                    self.store_timeline();
                }
                Ask::Switch(action) => self.studio_request(action),
                Ask::Play if self.scene_ready() => self.send_studio(false),
                // Still busy with the last edit. Play as soon as it is done.
                Ask::Play => self.desk.prefs.studio.wanted = true,
                Ask::Stop => {
                    self.desk.prefs.studio.wanted = false;
                    self.stop_studio();
                }
                Ask::Check => self.recheck_lighting(),
                Ask::Desk(desk, hold) => self.desk.places.set(desk, hold),
            }
        }
        if self.desk.prefs.studio.wanted {
            if self.scene_ready() {
                self.desk.prefs.studio.wanted = false;
                self.send_studio(false);
            } else {
                ui.ctx().request_repaint_after(Duration::from_millis(60));
            }
        }
        self.follow_edits(ui);
    }
    /// With Auto apply on, an edit reaches the devices once it settles.
    /// Otherwise it waits for the button.
    fn follow_edits(&mut self, ui: &Ui) {
        if let Some(sent) = &self.desk.prefs.studio.sent
            && self.starting().is_none()
            && !self.plays(sent.token)
        {
            // It was stopped or replaced elsewhere.
            self.studio_released();
        }
        let state = &mut self.desk.prefs.studio;
        let new = state.unsent_edit();
        let since = state.sent.as_ref().map(|s| s.at.elapsed());
        // With every effect hidden there is nothing to send.
        if !new || ui.input(|i| i.pointer.any_down()) || self.studio_dark() {
            return;
        }
        if since.is_none_or(|t| t >= Duration::from_millis(250)) && self.scene_ready() {
            self.send_studio(true);
            self.desk.prefs.studio.rested = None;
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(60));
        }
    }
    /// The device list for this draft. Say which device can't play it.
    fn studio_devices(&self) -> Vec<RoomDevice> {
        let mut devices = self.room_devices();
        let draft = &self.desk.prefs.studio.draft;
        if draft.validate().is_err() {
            return devices;
        }
        let draft = lit(draft);
        let program = Program::Layers(draft.clone());
        for d in &mut devices {
            // Effects can belong to other devices only. That is no problem.
            if d.state == RoomState::Ready
                && draft.selected(d.output).layers.iter().any(|l| l.enabled())
                && !self.scene_supported(&program, d.output)
            {
                d.state = RoomState::Unavailable("This device cannot play this effect.".into());
            }
        }
        devices
    }
    /// Why the draft can't be sent to the devices.
    fn studio_blocked(&self, devices: &[RoomDevice]) -> Option<String> {
        if let Err(e) = self.desk.prefs.studio.draft.validate() {
            return Some(format!("{e:#}"));
        }
        if self.studio_dark() {
            return Some("Select one or more lights on the device map.".into());
        }
        if self.hardware.lighting_disabled {
            return Some("Turn on Manage device lighting in Settings.".into());
        }
        if self.studio_program().is_empty() {
            let ready = |d: &RoomDevice| matches!(d.state, RoomState::Ready | RoomState::Live);
            if devices.is_empty() {
                return Some("No lighting devices connected".into());
            } else if !devices.iter().any(ready) {
                if devices.iter().any(|d| d.state == RoomState::Checking) {
                    return Some("Reading what this device supports.".into());
                }
                for d in devices {
                    if let RoomState::Unavailable(why) = &d.state {
                        return Some(format!("{}: {why}", d.name));
                    }
                }
            }
            return Some("No connected device can play this yet. See the device list.".into());
        }
        // While it plays, edits wait for their turn by themselves.
        let follows = self.studio_live() && self.desk.prefs.studio.sent.is_some();
        (!follows && !self.scene_ready()).then(|| "Finish the current operation first.".into())
    }
    /// No visible effect has any lights.
    fn studio_dark(&self) -> bool {
        let layers = &self.desk.prefs.studio.draft.layers;
        !layers.iter().any(|l| l.enabled() && !canvas::nothing(l))
    }
    /// The draft, for each connected device that is able to play it.
    fn studio_program(&self) -> BTreeMap<Output, Program> {
        let draft = &self.desk.prefs.studio.draft;
        if draft.validate().is_err() {
            return BTreeMap::new();
        }
        let program = Program::Layers(lit(draft));
        self.scene_outputs()
            .into_iter()
            .filter(|&t| self.can_play_target(t) && self.scene_supported(&program, t))
            .map(|t| (t, program.clone()))
            .collect()
    }
    fn send_studio(&mut self, update: bool) {
        let mut targets = self.studio_program();
        let state = &self.desk.prefs.studio;
        let draft = state.draft.clone();
        let old = state.sent.as_ref().map(|s| s.token);
        let name = state.name.trim();
        let title = if name.is_empty() { "Studio" } else { name }.to_owned();
        if update {
            // An edit never takes a device back from a game or another scene.
            // Nor does it replace another app's lighting. Only the button does.
            targets.retain(|&t, _| {
                self.yields(t, old) && (self.playing_on(t) || self.needs_takeover(t).is_none())
            });
        }
        if targets.is_empty() {
            if let Some(old) = old {
                self.release_scene(old);
            }
            self.studio_released();
            return;
        }
        if update {
            self.update_scene(title, targets);
        } else {
            self.request_scene(title, targets);
        }
        self.studio_sent(draft);
    }
    fn studio_sent(&mut self, draft: Timeline) {
        let old = self.desk.prefs.studio.sent.as_ref().map(|s| s.token);
        let new = self.starting();
        if new.is_some() {
            self.take_over(old);
        }
        self.desk.prefs.studio.rested = None;
        self.desk.prefs.studio.sent = new.or(old).map(|token| Sent {
            draft,
            at: Instant::now(),
            token,
        });
    }
    pub(in crate::ui) fn studio_released(&mut self) {
        self.desk.prefs.studio.rested = None;
        self.desk.prefs.studio.sent = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        e.load("Stars", p.timelines["Stars"].clone());
        assert!(!e.changed(&p));
        e.name = "Reserved".into();
        let old = p.clone();
        assert!(p.write_timeline(&e).is_err());
        assert!(p == old);
        e.name = "Sky".into();
        p.write_timeline(&e).unwrap();
        assert_eq!(p.games["game.exe"].scenes[&Output::Mouse], "Sky");
        assert!(!p.timelines.contains_key("Stars"));
        p.remove_timeline("Sky");
        assert!(p.games["game.exe"].scenes.is_empty());
    }

    #[test]
    fn only_the_button_replaces_other_lighting_and_edits_never_do() {
        const PID: u16 = 0x02D7;
        let mut app = App::workspace(&Context::default());
        app.online = false;
        app.hardware.connected.push(PID);
        let unit = |arrival| crate::catalog::units::Unit::new(PID, b"keyboard", arrival);
        app.hardware.arrivals.insert(PID, unit(1));
        let panel = crate::catalog::scenes::Panel::foreign_sample(PID);
        app.studio.panel_sample(PID, panel);
        let devices = app.room_devices();
        assert_eq!(devices[0].state, RoomState::Ready);
        assert_eq!(app.studio_blocked(&devices), None);

        // An edit of playing lighting leaves the other app's picture alone.
        app.desk.prefs.studio.sent = Some(Sent {
            draft: app.desk.prefs.studio.draft.clone(),
            at: Instant::now(),
            token: 9,
        });
        app.send_studio(true);
        assert!(app.starting().is_none() && app.confirmation.is_none());
        assert!(app.desk.prefs.studio.sent.is_none());
        app.update_scene("Studio".into(), app.studio_program());
        assert!(app.starting().is_none() && app.confirmation.is_none());

        // Right after a replug the button says why nothing starts.
        app.hardware.arrivals.clear();
        app.send_studio(false);
        assert!(app.starting().is_none());
        let shown = app.desk.message.take().unwrap_or_default();
        assert!(shown.contains("Refresh the device"), "{shown}");
        app.hardware.arrivals.insert(PID, unit(1));

        // Pressing Apply is the decision. Nothing asks again.
        app.send_studio(false);
        assert!(app.confirmation.is_none());

        // An effect that this keyboard can't play is named as the reason.
        app.hardware.connected = vec![PID];
        let panel = crate::catalog::scenes::Panel::foreign_sample(PID);
        app.studio.panel_sample(PID, panel);
        app.desk.prefs.studio.draft.layers[0].change(crate::studio::Kind::Battery);
        let why = app.studio_blocked(&app.studio_devices()).unwrap();
        assert!(why.contains("BlackWidow") && why.contains("cannot play"));
        app.desk.prefs.studio.draft.layers[0].change(crate::studio::Kind::Wave);

        app.studio.start_sample(4, app.studio_program());
        assert!(app.studio_live(), "Stop is available while it starts");
    }

    #[test]
    fn edits_wait_for_apply_unless_auto_apply_is_on() {
        type Change = fn(&mut Timeline);
        let changes: [Change; 5] = [
            |t| t.layers.swap(0, 1),
            |t| t.layers[0].change(crate::studio::Kind::Fire),
            |t| t.level = 20,
            |t| t.layers.truncate(1),
            |t| t.layers[0].target = Some(Output::Product(0x0226)),
        ];
        let mut two = Editor::blank();
        two.layers
            .push(crate::studio::Layer::new(crate::studio::Kind::Static, 4000));
        for change in changes {
            for playing in [true, false] {
                let mut e = Editor::default();
                e.load("Two", two.clone());
                if playing {
                    e.sent = Some(Sent {
                        draft: two.clone(),
                        at: Instant::now(),
                        token: 1,
                    });
                }
                assert!(!e.unsent_edit());
                change(&mut e.draft);
                assert!(!e.unsent_edit(), "off by default");
                e.load("Two", two.clone());
                e.options.auto = true;
                assert!(!e.unsent_edit(), "opening lighting is not an edit");
                change(&mut e.draft);
                assert!(e.unsent_edit());
                assert!(e.unsent_edit(), "until it was sent");
            }
        }
        // Moving a device around starts nothing.
        let mut e = Editor::default();
        e.options.auto = true;
        assert!(!e.unsent_edit());
        e.draft.positions = [(Output::Mouse, [0, 0])].into();
        assert!(!e.unsent_edit());
    }

    #[test]
    fn the_apply_button_is_always_in_view_and_says_why_it_is_off() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.page = Screen::GamerRoom;
        let why = app.studio_blocked(&app.room_devices());
        assert!(why.is_some(), "nothing is connected");
        let device = |state| {
            let output = Output::Product(0x226);
            let name = output.name();
            vec![RoomDevice {
                output,
                name,
                state,
                note: None,
            }]
        };
        let off = device(RoomState::Unavailable("Broken.".into()));
        let text = app.studio_blocked(&off).unwrap();
        assert!(text.contains("Broken.") && text.contains(off[0].name));
        assert!(app.studio_blocked(&device(RoomState::Checking)).is_some());
        app.hardware.lighting_disabled = true;
        assert!(app.studio_blocked(&off).unwrap().contains("Settings"));

        let long = "Windows Dynamic Lighting controls this device. Turn it off in Windows Settings to use the Studio.";
        for (w, h) in [
            (480., 400.),
            (640., 504.),
            (800., 504.),
            (920., 504.),
            (1280., 674.),
            (2560., 1300.),
        ] {
            for (live, blocked) in [
                (false, None),
                (true, None),
                (false, Some(long)),
                (true, Some(long)),
            ] {
                let ctx = Context::default();
                let mut e = Editor::default();
                let size = Rect::from_min_size(Pos2::ZERO, vec2(w, h));
                let mut frame = |events| {
                    let input = RawInput {
                        screen_rect: Some(size),
                        events,
                        ..Default::default()
                    };
                    let mut asks = vec![];
                    let out = crate::ui::offscreen_frame(&ctx, input, |ui| {
                        let room = Room {
                            zones: &Zones::new(),
                            maps: &Default::default(),
                            devices: &[],
                            battery: None,
                            blocked,
                            rivals: None,
                            live,
                            prefs: &Preferences::default(),
                            desk: &Default::default(),
                        };
                        asks = e.draw(ui, &room);
                    });
                    (out, asks)
                };
                frame(vec![]);
                let (out, _) = frame(vec![]);
                let find = |text: &str| {
                    out.shapes.iter().find_map(|s| match &s.shape {
                        Shape::Text(t) if t.galley.text() == text => {
                            Some((t.visual_bounding_rect(), s.clip_rect))
                        }
                        _ => None,
                    })
                };
                let case = format!("{w}x{h} live {live} {blocked:?}");
                let (button, clip) = find("Apply").expect(&case);
                assert!(
                    size.contains_rect(button) && clip.contains_rect(button),
                    "{case}"
                );
                assert_eq!(find("Stop").is_some(), live, "{case}");
                if let Some((stop, _)) = find("Stop") {
                    assert!(stop.right() < button.left(), "{case}");
                }
                for text in ["Undo", "Save"] {
                    let (r, clip) = find(text).expect(&case);
                    assert!(
                        clip.contains_rect(r) && !r.intersects(button),
                        "{case} {text}"
                    );
                }
                if let Some(why) = blocked {
                    let (r, clip) = find(why).expect(&case);
                    assert!(
                        clip.contains_rect(r) && size.contains_rect(r),
                        "{case} {r:?}"
                    );
                    assert!(r.top() > button.bottom() && r.top() < button.bottom() + 24.);
                }
                let pos = button.center();
                let press = |pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                frame(vec![Event::PointerMoved(pos), press(true)]);
                let (_, asks) = frame(vec![press(false)]);
                let played = asks.iter().any(|a| matches!(a, Ask::Play));
                assert_eq!(played, blocked.is_none(), "{case}");
            }
        }
    }

    #[test]
    fn opening_studio_from_a_device_is_not_an_edit_but_changes_protect_switch_and_exit() {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.open_studio(Output::Dock);
        // Auto apply must not take it for one either.
        let studio = &mut app.desk.prefs.studio;
        studio.options.auto = true;
        assert!(!studio.unsent_edit());
        app.open_studio(Output::Mouse);
        assert!(!app.desk.prefs.studio.unsent_edit());
        app.open_studio(Output::Dock);
        assert!(!app.desk.prefs.studio.unsent_edit());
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
        assert!(matches!(app.desk.prefs.studio.pending, Some(Intent::Exit)));
        assert!(!app.closing);
    }
}
