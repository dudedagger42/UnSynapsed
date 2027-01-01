//! The Studio's rounded look, its top row and the device list.
use super::*;
use crate::ui::studio::{ApplyButton, DeviceState};

pub(super) const AMBER: Color32 = Color32::from_rgb(240, 180, 84);
pub(super) const DESK: Color32 = Color32::from_gray(19);
const SIDE: Color32 = Color32::from_gray(26);
/// Space between the panels, wide enough to drag.
pub(super) const GAP: f32 = 8.;
pub(super) const LEFT: f32 = 236.;
pub(super) const RIGHT: f32 = 262.;

/// Rounder and quieter than the rest of the app, so the lights stand out.
pub(super) fn soften(ui: &mut Ui) {
    let s = ui.style_mut();
    s.spacing.item_spacing = vec2(6., 6.);
    s.spacing.button_padding = vec2(10., 5.);
    let w = &mut s.visuals.widgets;
    for (state, fill, ink) in [
        (&mut w.inactive, Color32::from_gray(41), INK),
        (&mut w.hovered, Color32::from_gray(56), Color32::WHITE),
        (&mut w.active, accent_fill(), accent()),
        (&mut w.open, Color32::from_gray(56), Color32::WHITE),
    ] {
        state.corner_radius = CornerRadius::same(6);
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::NONE;
        state.fg_stroke = Stroke::new(1.5, ink);
    }
    // Checkboxes and sliders use this one. Buttons use the weaker fill.
    w.inactive.bg_fill = Color32::from_gray(62);
    w.noninteractive.bg_stroke = Stroke::new(1., Color32::from_gray(42));
    s.visuals.selection.stroke = Stroke::new(1., accent());
}
pub(super) fn section(ui: &mut Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .size(11.5)
            .strong()
            .color(Color32::from_gray(128)),
    );
}
pub(super) fn side(ui: &mut Ui, r: Rect, id: &'static str, contents: impl FnOnce(&mut Ui)) {
    ui.painter().rect_filled(r, 8, SIDE);
    contents(&mut child(ui, r.shrink2(vec2(12., 11.)), id));
}

/// What the page's top row asks for.
#[derive(Default)]
pub(super) struct Asks {
    pub(super) save: bool,
    pub(super) copy: bool,
    pub(super) request: Option<controls::Intent>,
    pub(super) applied: bool,
    pub(super) stop: bool,
}
/// Apply, Auto apply and Stop, always in the top right corner.
pub(super) struct Power<'a> {
    pub(super) apply: &'a ApplyButton,
    pub(super) auto: &'a mut bool,
    pub(super) live: bool,
    pub(super) can_stop: bool,
    /// What Stop does to the lit devices.
    pub(super) after: String,
}
impl Power<'_> {
    /// A narrow window has the switch in the menu instead.
    pub(super) fn roomy(bar: Rect) -> bool {
        bar.width() > 760.
    }
    /// Returns the left edge of the buttons.
    fn bar(&mut self, ui: &mut Ui, bar: Rect, asks: &mut Asks) -> f32 {
        let mut ui = child(ui, bar, "studio-power");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            asks.applied = self.apply.show(ui);
            if self.live {
                let label = RichText::new(tr("Stop")).size(14.5).strong().color(INK);
                let stop = Button::new(label)
                    .fill(Color32::from_gray(46))
                    .corner_radius(8)
                    .min_size(vec2(74., 34.));
                asks.stop = ui
                    .add_enabled(self.can_stop, stop)
                    .on_hover_text(self.after.as_str())
                    .clicked();
            }
            if Self::roomy(bar) {
                ui.add_space(4.);
                controls::auto_apply(ui, self.auto);
            }
            ui.min_rect().left()
        })
        .inner
    }
    /// Why the devices can't be lit, right under the button. The line is
    /// always there, so the page doesn't jump while a device is busy.
    fn note(&self, ui: &Ui, bar: Rect) -> f32 {
        let Some(why) = self.apply.blocked() else {
            return 16.;
        };
        let mut job = text::LayoutJob::simple(
            tr(why).into(),
            FontId::proportional(12.5),
            AMBER,
            bar.width(),
        );
        job.halign = Align::RIGHT;
        let text = ui.painter().layout_job(job);
        let height = text.size().y.max(16.);
        ui.painter().galley(bar.right_bottom(), text, AMBER);
        height
    }
}

/// The picture changes while the lighting plays.
fn moves(t: &Timeline) -> bool {
    t.layers.iter().filter(|l| l.enabled()).any(|l| {
        let whole = l.start == 0 && l.end == t.length && l.motion.cycles == 0;
        match l.kind {
            // A key press shows its own animation.
            Kind::Reactive => false,
            Kind::Static | Kind::Battery | Kind::Audio => !whole,
            _ => !whole || l.motion.period != Some(0),
        }
    })
}

/// A click on a device, or a wish to read the failed ones again.
#[derive(Default)]
pub(super) struct Picked {
    pub(super) device: Option<(Output, Modifiers)>,
    /// An effect from the list was dropped on a device.
    pub(super) effect: Option<(Kind, Output)>,
    pub(super) again: bool,
}
pub(super) fn device_list(
    ui: &mut Ui,
    devices: &[(Output, DeviceState)],
    chosen: &[Output],
) -> Picked {
    let mut out = Picked::default();
    section(ui, tr("DEVICES"));
    if devices.is_empty() {
        caption(ui, tr("No lighting devices connected"));
    }
    let mut failed = false;
    for (output, state) in devices {
        let (color, note) = match state {
            DeviceState::Live | DeviceState::Ready => (GREEN, None),
            DeviceState::Off => (SOFT, None),
            DeviceState::Checking => (SOFT, Some(tr("Checking…").to_owned())),
            DeviceState::Blocked(why) | DeviceState::Refused(why) => (AMBER, Some(notice(why))),
            DeviceState::Unusable(why) => (SOFT, Some(tr(why).to_owned())),
        };
        let size = vec2(ui.available_width(), if note.is_some() { 38. } else { 26. });
        let (r, hit) = ui.allocate_exact_size(size, Sense::click());
        let p = ui.painter();
        let on = chosen.contains(output);
        let known = !matches!(
            state,
            DeviceState::Checking | DeviceState::Blocked(_) | DeviceState::Unusable(_)
        );
        let over = known && hit.dnd_hover_payload::<Kind>().is_some();
        if on || over || hit.hovered() {
            p.rect_filled(r, 6, Color32::from_gray(if on { 46 } else { 36 }));
        }
        if over {
            p.rect_stroke(r, 6, Stroke::new(2., accent()), StrokeKind::Inside);
            if let Some(kind) = hit.dnd_release_payload::<Kind>() {
                out.effect = Some((*kind, *output));
            }
        }
        let dot = pos2(r.left() + 11., r.top() + 13.);
        if matches!(state, DeviceState::Live) {
            p.circle_filled(dot, 7., GREEN.gamma_multiply(0.25));
        }
        p.circle_filled(dot, 3.5, color);
        let width = r.width() - 28.;
        let name = input_line(ui, output_name(*output), 14., width, INK);
        p.galley(
            pos2(r.left() + 23., r.top() + 13. - name.size().y / 2.),
            name,
            INK,
        );
        if let Some(note) = &note {
            let text = input_line(ui, note, 11.5, width, color);
            p.galley(pos2(r.left() + 23., r.top() + 22.), text, color);
        }
        if hit.clicked() {
            out.device = Some((*output, ui.input(|i| i.modifiers)));
        }
        failed |= matches!(state, DeviceState::Blocked(_) | DeviceState::Refused(_));
        hit.on_hover_ui(|ui| {
            ui.set_max_width(300.);
            ui.label(output_name(*output));
            match state {
                DeviceState::Live => {
                    ui.label(tr("Playing now. Click to select its lights."));
                }
                DeviceState::Ready => {
                    ui.label(tr("Ready. Click to select its lights."));
                }
                DeviceState::Checking => {
                    ui.label(tr("Reading what this device supports."));
                }
                DeviceState::Blocked(why) | DeviceState::Refused(why) => {
                    ui.label(notice(why));
                }
                DeviceState::Unusable(why) => {
                    ui.label(tr(why));
                }
                DeviceState::Off => {}
            }
        });
    }
    if failed && ui.small_button(tr("Check again")).clicked() {
        out.again = true;
    }
    out
}

impl Editor {
    /// Keep saving and the device controls above the workspace. Returns the
    /// draft after undo or redo and before any other change.
    pub(super) fn shell(
        &mut self,
        ui: &mut Ui,
        p: &Preferences,
        mut power: Option<Power<'_>>,
    ) -> (Asks, Edit) {
        // A tab/device change can interrupt a gesture while the Studio is
        // hidden. Commit that edit once, but never reorder on a later click.
        // An arrow key that is still down goes on with its own edit.
        if !self.canvas.nudging
            && !ui.input(|i| i.pointer.primary_down() || i.pointer.primary_released())
        {
            self.moving = None;
            if let Some(old) = self.edit_start.take() {
                self.remember(old);
            }
        }
        // Without the timeline there is no Play button, so moving effects play
        // until they're paused in the menu. They also play behind another
        // window, but nobody sees a minimized or hidden one.
        if power.is_some() && !self.show_timeline {
            let plays = !self.paused
                && moves(&self.draft)
                && ui.input(|i| i.viewport().visible() != Some(false));
            if !plays {
                self.animation = None;
            } else if self.animation.is_none() {
                self.animation = Some((Instant::now(), self.position));
            }
        }
        self.follow_devices(Instant::now());
        if let Some((since, at)) = self.animation {
            self.position = ((u128::from(at) + since.elapsed().as_millis())
                % u128::from(self.draft.length)) as u32;
            ui.ctx().request_repaint_after(Duration::from_millis(30));
        }
        self.selected = self.selected.min(self.draft.layers.len() - 1);
        self.position = self.position.min(self.draft.length - 1);
        let mut asks = Asks::default();
        let all = ui.available_rect_before_wrap();
        let top = all.with_max_y(all.top() + 38.);
        // The button is placed first. Everything else gets what is left.
        let (edge, note) = match &mut power {
            Some(power) => (power.bar(ui, top, &mut asks), power.note(ui, top)),
            None => (top.right(), 0.),
        };
        // The canvas moves with the devices, also next to the timeline.
        if asks.applied {
            self.paused = false;
            self.animate();
        }
        let title = top.with_max_x((edge - GAP).max(top.left() + 40.));
        let two_rows = title.width() < 720.;
        let auto = power.filter(|_| !Power::roomy(top)).map(|power| power.auto);
        let mut original = None;
        child(ui, title, "studio-top").horizontal_centered(|ui| {
            self.title_bar(ui, p, auto, &mut asks);
            if !two_rows {
                ui.add_space(8.);
                original = Some(self.edit_bar(ui));
            }
        });
        let mut bottom = top.bottom() + note;
        if two_rows {
            let row = Rect::from_x_y_ranges(all.x_range(), bottom..=bottom + 34.);
            child(ui, row, "studio-edit").horizontal_centered(|ui| {
                original = Some(self.edit_bar(ui));
            });
            bottom = row.bottom() + GAP;
        }
        ui.advance_cursor_after_rect(all.with_max_y(bottom));
        let original = original.unwrap_or_else(|| self.now());
        (asks, original)
    }
    /// A moving canvas shows the same moment as the devices that play the
    /// draft. It goes on from there once the draft is edited.
    fn follow_devices(&mut self, now: Instant) {
        self.moments.clear();
        if self.animation.is_none() {
            return;
        }
        let length = u128::from(self.draft.length.max(1));
        let moment =
            |start: Instant| (now.saturating_duration_since(start).as_millis() % length) as u32;
        self.moments = self
            .clocks
            .iter()
            .map(|(&t, &start)| (t, moment(start)))
            .collect();
        // The timeline has a single playhead. It belongs to the chosen device.
        let layer = self.draft.layers.get(self.selected);
        let chosen = self.canvas.picked_devices();
        let shown = chosen
            .chain(layer.into_iter().flat_map(Layer::targets))
            .find_map(|t| self.moments.get(&t))
            .or_else(|| self.moments.values().next());
        if let Some(&at) = shown {
            self.animation = Some((now, at));
        }
    }
    /// The devices play this scene now, so the canvas moves too.
    pub(super) fn animate(&mut self) {
        if self.animation.is_none() && moves(&self.draft) {
            self.animation = Some((Instant::now(), self.position));
        }
    }
    /// Undo, redo and brightness.
    fn edit_bar(&mut self, ui: &mut Ui) -> Edit {
        self.toolbar(ui);
        let original = self.now();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.);
            ui.spacing_mut().slider_width = 135.;
            ui.add(Slider::new(&mut self.draft.level, 0..=100).suffix("%"));
            if ui.available_width() > 70. {
                ui.label(RichText::new(tr("Brightness")).size(13.).color(SOFT));
            }
        });
        original
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_moving_effects_animate() {
        let still = |kind| {
            !moves(&Timeline {
                layers: vec![Layer::new(kind, 4000)],
                ..Default::default()
            })
        };
        for kind in [Kind::Static, Kind::Reactive, Kind::Battery] {
            assert!(still(kind), "{kind:?}");
        }
        for kind in [Kind::Wave, Kind::Breathing, Kind::Fire, Kind::Gradient] {
            assert!(!still(kind), "{kind:?}");
        }
        let mut t = Timeline {
            layers: vec![Layer::new(Kind::Static, 2000)],
            ..Default::default()
        };
        assert!(moves(&t), "it ends halfway");
        t.layers = vec![Layer::new(Kind::Wave, 4000)];
        t.layers[0].visible = false;
        assert!(!moves(&t));
    }

    #[test]
    fn the_canvas_starts_with_the_devices_and_keeps_its_place() {
        let mut e = Editor {
            position: 700,
            ..Default::default()
        };
        e.draft.layers[0].change(Kind::Static);
        e.animate();
        assert!(e.animation.is_none());
        e.draft.layers[0].change(Kind::Wave);
        e.animate();
        let started = e.animation;
        assert!(started.is_some_and(|(_, at)| at == 700));
        e.animate();
        assert_eq!(e.animation, started);
    }

    #[test]
    fn every_device_has_its_own_clock_in_the_canvas() {
        let mut e = Editor::default();
        e.draft.layers[0].change(Kind::Wave);
        let (a, b, idle) = (Output::Mouse, Output::Dock, Output::Product(0x226));
        let start = Instant::now();
        let later = |ms| start + Duration::from_millis(ms);
        e.clocks = [(a, start), (b, later(300))].into();
        // Paused or scrubbed, the canvas stays where it is.
        e.position = 77;
        e.follow_devices(later(1000));
        assert!(e.moments.is_empty() && e.animation.is_none());
        // The clock of the canvas itself no longer counts.
        e.animation = Some((start, 1234));
        e.follow_devices(later(1000));
        assert_eq!(e.moments, [(a, 1000), (b, 700)].into());
        assert!(!e.moments.contains_key(&idle));
        assert_eq!(e.animation, Some((later(1000), 1000)));
        e.draft.layers[0].target = Some(b);
        e.follow_devices(later(1000));
        assert_eq!(e.animation, Some((later(1000), 700)));
        // The loop has the length of the scene.
        e.follow_devices(later(300 + u64::from(e.draft.length) + 5));
        assert_eq!(e.moments[&b], 5);
        // An edit goes on from the moment the devices show.
        e.clocks.clear();
        e.follow_devices(later(9000));
        assert!(e.moments.is_empty());
        assert_eq!(
            e.animation,
            Some((later(300 + u64::from(e.draft.length) + 5), 5))
        );
    }

    #[test]
    fn an_effect_dropped_on_a_device_in_the_list_plays_there() {
        let ctx = Context::default();
        let target = Output::Product(0x226);
        let devices = [(target, DeviceState::Ready)];
        let frame = |events| {
            let mut picked = Picked::default();
            let shown = crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(240., 300.))),
                    events,
                    ..Default::default()
                },
                |ui| picked = device_list(ui, &devices, &[]),
            );
            (shown, picked)
        };
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![]);
        let (shown, _) = frame(vec![]);
        let name = output_name(target);
        let row = shown
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == name => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("the device has a row");
        let away = pos2(200., 280.);
        frame(vec![Event::PointerMoved(away), button(away, true)]);
        eframe::egui::DragAndDrop::set_payload(&ctx, Kind::Wave);
        assert!(frame(vec![Event::PointerMoved(row)]).1.effect.is_none());
        let (_, picked) = frame(vec![button(row, false)]);
        assert_eq!(picked.effect, Some((Kind::Wave, target)));
        assert!(picked.device.is_none());
    }
}
