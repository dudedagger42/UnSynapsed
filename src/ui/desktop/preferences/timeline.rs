//! Layer controls and a preview that always plays. The preview only repaints
//! the swatches. Live output is an explicit action.
use super::*;
mod art;
mod canvas;
mod colors;
mod controls;
pub(super) mod desk;
mod effect;
mod files;
mod rack;
use crate::studio::{Blend, Kind, Layer, Output, Program, Rgb, Timeline};
use crate::ui::studio::{RoomDevice, RoomState, UNSUPPORTED};
use std::time::Instant;
type Zones = BTreeMap<Output, Vec<(u8, &'static str)>>;

use crate::ui::studio::output_name;

/// How often the preview moves, in front of other windows or behind them.
const PREVIEW: Duration = Duration::from_millis(33);

pub(super) struct Editor {
    name: String,
    selected: usize,
    position: u32,
    draft: Timeline,
    /// When the preview began.
    since: Instant,
    loaded: Option<String>,
    origin: Option<Output>,
    pending: Option<controls::Intent>,
    leave: bool,
    files: Option<Box<files::Transfer>>,
    history: Vec<Edit>,
    redo: Vec<Edit>,
    edit_start: Option<Edit>,
    /// A working copy of the saved desk.
    desk: desk::Desk,
    /// New lighting flows across the desk from the start.
    seeded: bool,
    /// The last frame that showed the Studio.
    seen: u64,
    canvas: canvas::Canvas,
    rack: rack::Rack,
    colors: colors::Stops,
    /// What the devices were last asked to play from here.
    sent: Option<Sent>,
    /// The button was pressed while the last edit was still on its way.
    wanted: bool,
    pub(super) options: Options,
    /// With Auto apply on, an edit since then starts the lighting.
    rested: Option<Timeline>,
}
/// How the user set up the Studio. Kept for the next start.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(in crate::ui::desktop) struct Options {
    /// Edits reach the devices without Apply.
    auto: bool,
    /// How tall the effect list is, once the user changed it.
    effects: Option<u16>,
}
impl Options {
    pub(in crate::ui::desktop) fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Undo covers the lighting and the place of each device together.
#[derive(Clone, PartialEq)]
struct Edit {
    draft: Timeline,
    desk: desk::Desk,
}
impl Edit {
    /// The desk changed somewhere else. Keep following it.
    fn adopt(&mut self, desk: &desk::Desk) {
        let follows = self.draft.positions == desk::flow(&self.desk);
        if follows && !self.draft.positions.is_empty() {
            self.draft.positions = desk::flow(desk);
        }
        self.desk.clone_from(desk);
    }
}

struct Sent {
    draft: Timeline,
    at: Instant,
    /// The playback it became. Edits stop following once it has ended.
    token: u64,
}

/// What the Studio knows about the desk while it draws one frame.
struct Room<'a> {
    zones: &'a Zones,
    maps: &'a canvas::Maps,
    devices: &'a [RoomDevice],
    battery: Option<u8>,
    /// Why the devices can't be lit now.
    blocked: Option<&'a str>,
    rivals: Option<&'a str>,
    live: bool,
    prefs: &'a Preferences,
    desk: &'a desk::Desk,
}
/// Anything the editor can't do by itself.
enum Ask {
    Save,
    Switch(controls::Intent),
    Play,
    Stop,
    Check,
    /// The new desk, and whether more changes are on their way.
    Desk(desk::Desk, bool),
}

const AMBER: Color32 = Color32::from_rgb(240, 180, 84);
const DESK: Color32 = Color32::from_gray(19);
const SIDE: Color32 = Color32::from_gray(26);

/// Rounder and quieter than the rest of the app, so the lights stand out.
fn soften(ui: &mut Ui) {
    let s = ui.style_mut();
    s.spacing.item_spacing = vec2(6., 6.);
    s.spacing.button_padding = vec2(10., 5.);
    s.spacing.slider_width = 150.;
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
/// Shortcuts belong to an open menu, dialog or text field first.
fn keys_free(ui: &Ui) -> bool {
    ui.is_enabled()
        && !Popup::is_any_open(ui.ctx())
        && ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none())
}
fn section(ui: &mut Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .size(11.5)
            .strong()
            .color(Color32::from_gray(128)),
    );
}
fn side(ui: &mut Ui, r: Rect, id: &'static str, contents: impl FnOnce(&mut Ui)) {
    ui.painter().rect_filled(r, 8, SIDE);
    let mut inner = child(ui, r.shrink2(vec2(12., 11.)), id);
    contents(&mut inner);
}
fn title_field(ui: &mut Ui, title: &mut String, placeholder: &str, width: f32) -> Response {
    let id = ui.make_persistent_id(("studio-name", placeholder));
    ui.add(
        TextEdit::singleline(title)
            .desired_width(width)
            .id(id)
            .hint_text(placeholder)
            .char_limit(48),
    )
}
fn swatch(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}
/// The largest control on the page, because it's the one people look for.
fn power(ui: &mut Ui, label: &str, width: f32, enabled: bool) -> Response {
    let stop = label == tr("Stop");
    let ink = if stop { INK } else { Color32::BLACK };
    let fill = if stop {
        Color32::from_gray(46)
    } else {
        accent()
    };
    let button = Button::new(RichText::new(label).size(14.5).strong().color(ink))
        .fill(fill)
        .corner_radius(8)
        .min_size(vec2(width, 34.));
    ui.add_enabled(enabled, button)
}
/// Play and Stop, always in the top right corner. Returns their left edge.
fn power_bar(ui: &mut Ui, bar: Rect, room: &Room<'_>, auto: &mut bool, asks: &mut Vec<Ask>) -> f32 {
    let mut ui = child(ui, bar, "studio-power");
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let play = power(ui, tr("Apply"), 110., room.blocked.is_none());
        if play
            .on_hover_text(tr(
                "Play this on every device marked Ready. Stored lighting isn't changed.",
            ))
            .clicked()
        {
            asks.push(Ask::Play);
        }
        if room.live {
            let stop = power(ui, tr("Stop"), 74., true);
            if stop
                .on_hover_text(tr("Give each device back its own lighting"))
                .clicked()
            {
                asks.push(Ask::Stop);
            }
        }
        if roomy(bar) {
            ui.add_space(4.);
            auto_apply(ui, auto);
        }
        ui.min_rect().left()
    })
    .inner
}
/// A narrow window has this switch in the menu instead.
fn roomy(bar: Rect) -> bool {
    bar.width() > 760.
}
fn auto_apply(ui: &mut Ui, on: &mut bool) {
    ui.checkbox(on, tr("Auto apply")).on_hover_text(tr(
        "Edits reach your devices right away. When off, they wait for Apply.",
    ));
}
/// Why the devices can't be lit, right under the button. The line is always
/// there, so the page doesn't jump while a device is busy.
fn power_note(ui: &Ui, bar: Rect, why: Option<&str>) -> f32 {
    let Some(why) = why else {
        return 16.;
    };
    let mut job =
        text::LayoutJob::simple(notice(why), FontId::proportional(12.5), AMBER, bar.width());
    job.halign = Align::RIGHT;
    let text = ui.painter().layout_job(job);
    let height = text.size().y.max(16.);
    ui.painter().galley(bar.right_bottom(), text, AMBER);
    height
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            name: String::new(),
            selected: 0,
            position: 0,
            draft: Self::blank(),
            since: Instant::now(),
            loaded: None,
            origin: None,
            pending: None,
            leave: false,
            files: None,
            history: Vec::new(),
            redo: Vec::new(),
            edit_start: None,
            desk: Default::default(),
            seeded: false,
            seen: 0,
            canvas: Default::default(),
            rack: Default::default(),
            colors: Default::default(),
            sent: None,
            wanted: false,
            options: Default::default(),
            rested: None,
        }
    }
}
// The engine treats a layer with the effect's built-in name as unnamed
// and follows effect changes. Never change a stored name just to render it.
fn layer_label(layer: &Layer) -> &str {
    if layer.name == layer.kind.label() {
        tr(layer.kind.label())
    } else {
        &layer.name
    }
}

fn blend_label(mode: Blend) -> &'static str {
    match mode {
        Blend::Normal => tr("Normal"),
        Blend::Add => tr("Additive"),
        Blend::Multiply => tr("Multiply"),
        Blend::Screen => tr("Screen blend"),
        Blend::Lighten => tr("Lighten"),
        Blend::Darken => tr("Darken"),
    }
}

impl Editor {
    /// Start with something alive instead of one flat color.
    pub(super) fn blank() -> Timeline {
        let mut t = Timeline {
            level: 80,
            ..Default::default()
        };
        t.layers[0].change(Kind::Wave);
        t
    }
    fn load(&mut self, name: &str, t: Timeline) {
        self.canvas.renew();
        *self = Self {
            name: name.into(),
            loaded: (!name.is_empty()).then(|| name.to_owned()),
            draft: t,
            sent: self.sent.take(),
            canvas: std::mem::take(&mut self.canvas),
            desk: std::mem::take(&mut self.desk),
            options: self.options,
            ..Default::default()
        };
    }
    fn now(&self) -> Edit {
        Edit {
            draft: self.draft.clone(),
            desk: self.desk.clone(),
        }
    }
    fn remember(&mut self, old: Edit) {
        if old != self.now() && self.history.last() != Some(&old) {
            if self.history.len() >= 60 {
                self.history.remove(0);
            }
            self.history.push(old);
            self.redo.clear();
        }
    }
    /// True when the draft was replaced from the history.
    fn step(&mut self, undo: bool, redo: bool) -> bool {
        let (from, to) = if redo {
            (&mut self.redo, &mut self.history)
        } else if undo {
            (&mut self.history, &mut self.redo)
        } else {
            return false;
        };
        let Some(next) = from.pop() else {
            return false;
        };
        to.push(Edit {
            draft: std::mem::replace(&mut self.draft, next.draft),
            desk: self.desk.clone(),
        });
        if self.desk != next.desk {
            self.desk = next.desk;
            self.canvas.moved = true;
            self.canvas.reset_view();
        }
        self.selected = self.selected.min(self.draft.layers.len() - 1);
        self.position = self.position.min(self.draft.length - 1);
        true
    }
    fn title_bar(
        &mut self,
        ui: &mut Ui,
        room: &Room<'_>,
        asks: &mut Vec<Ask>,
        width: f32,
        wide: bool,
    ) {
        ui.menu_button("☰", |ui| {
            ui.set_min_width(210.);
            if !wide {
                auto_apply(ui, &mut self.options.auto);
                ui.separator();
            }
            if ui.button(tr("New lighting")).clicked() {
                asks.push(Ask::Switch(controls::Intent::New(None)));
                ui.close();
            }
            if !room.prefs.timelines.is_empty() {
                ui.separator();
            }
            ScrollArea::vertical().max_height(320.).show(ui, |ui| {
                for name in room.prefs.timelines.keys() {
                    let on = self.loaded.as_ref() == Some(name);
                    if ui.selectable_label(on, name).clicked() {
                        if !on {
                            asks.push(Ask::Switch(controls::Intent::Load(name.clone())));
                        }
                        ui.close();
                    }
                }
            });
            ui.separator();
            if ui
                .add_enabled(self.loaded.is_some(), Button::new(tr("Save as copy")))
                .clicked()
            {
                let base = self.name.trim().chars().take(37).collect::<String>();
                self.name = room.prefs.unique_scene(&trf!("{0} copy", base));
                self.loaded = None;
                asks.push(Ask::Save);
                ui.close();
            }
            self.transfer_buttons(ui, room.prefs);
            if let Some(name) = &self.loaded
                && ui.button(tr("Remove")).clicked()
            {
                asks.push(Ask::Switch(controls::Intent::Delete(name.clone())));
                ui.close();
            }
        })
        .response
        .on_hover_text(tr("Saved lighting"));
        let field = title_field(ui, &mut self.name, "Untitled lighting", width);
        let changed = self.changed(room.prefs);
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if ui.add_enabled(changed, Button::new(tr("Save"))).clicked() || changed && enter {
            asks.push(Ask::Save);
        }
    }
    fn edit_bar(&mut self, ui: &mut Ui) -> (bool, bool) {
        let mut step = (false, false);
        ui.add_space(8.);
        let free = self.edit_start.is_none() && keys_free(ui);
        let keys = |ui: &Ui, m, k| free && ui.input_mut(|i| i.consume_key(m, k));
        let redo = keys(ui, Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || keys(ui, Modifiers::COMMAND, Key::Y);
        let undo = !redo && keys(ui, Modifiers::COMMAND, Key::Z);
        step.0 = undo
            | ui.add_enabled(!self.history.is_empty(), Button::new(tr("Undo")))
                .clicked();
        step.1 = redo
            | ui.add_enabled(!self.redo.is_empty(), Button::new(tr("Redo")))
                .clicked();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.);
            ui.add(Slider::new(&mut self.draft.level, 0..=100).suffix("%"));
            if ui.available_width() > 70. {
                ui.label(RichText::new(tr("Brightness")).size(13.).color(SOFT));
            }
        });
        step
    }
    fn device_list(&mut self, ui: &mut Ui, room: &Room<'_>, asks: &mut Vec<Ask>) {
        section(ui, tr("DEVICES"));
        if room.devices.is_empty() {
            caption(ui, tr("No lighting devices connected"));
        }
        let mut aim = None;
        let mut retry = false;
        for d in room.devices {
            let (color, note) = match &d.state {
                RoomState::Live => (GREEN, None),
                RoomState::Ready => (GREEN, None),
                RoomState::Checking => (SOFT, Some(tr("Checking…"))),
                RoomState::Unavailable(why) => (AMBER, Some(why.as_str())),
            };
            let tall = note.is_some();
            let size = vec2(ui.available_width(), if tall { 38. } else { 26. });
            let (r, hit) = ui.allocate_exact_size(size, Sense::click());
            let p = ui.painter();
            let chosen = self.canvas.has_picks(d.output);
            if chosen || hit.hovered() {
                let shade = if chosen { 46 } else { 36 };
                p.rect_filled(r, 6, Color32::from_gray(shade));
            }
            let dot = pos2(r.left() + 11., r.top() + 13.);
            if matches!(d.state, RoomState::Live) {
                p.circle_filled(dot, 7., GREEN.gamma_multiply(0.25));
            }
            p.circle_filled(dot, 3.5, color);
            let room_for = r.width() - 28.;
            let name = input_line(ui, d.name, 14., room_for, INK);
            p.galley(
                pos2(r.left() + 23., r.top() + 13. - name.size().y / 2.),
                name,
                INK,
            );
            if let Some(note) = note {
                let text = input_line(ui, &notice(note), 11.5, room_for, color);
                p.galley(pos2(r.left() + 23., r.top() + 22.), text, color);
            }
            if hit.clicked() {
                aim = Some(d.output);
            }
            let problem = matches!(&d.state, RoomState::Unavailable(why) if why != UNSUPPORTED);
            hit.on_hover_ui(|ui| {
                let mut reason = None;
                ui.set_max_width(300.);
                ui.label(match &d.state {
                    RoomState::Live => tr("Playing now. Click to select its lights."),
                    RoomState::Ready => tr("Ready. Click to select its lights."),
                    RoomState::Checking => tr("Reading what this device supports."),
                    RoomState::Unavailable(why) => reason.insert(notice(why)),
                });
                if let Some(note) = &d.note {
                    ui.label(notice(note));
                }
            });
            retry |= problem;
        }
        if let Some(why) = room.rivals {
            ui.colored_label(AMBER, RichText::new(notice(why)).size(11.5));
        }
        if retry && ui.small_button(tr("Check again")).clicked() {
            asks.push(Ask::Check);
        }
        if let Some(target) = aim {
            self.aim(target, ui.input(|i| i.modifiers), room);
        }
    }
    fn draw(&mut self, ui: &mut Ui, room: &Room<'_>) -> Vec<Ask> {
        soften(ui);
        let mut asks = Vec::new();
        self.position = (self.since.elapsed().as_millis() % u128::from(self.draft.length)) as u32;
        // Nobody sees a minimized or hidden window.
        if ui.input(|i| i.viewport().visible() != Some(false)) {
            ui.ctx().request_repaint_after(PREVIEW);
        }
        let frame = ui.ctx().cumulative_frame_nr();
        if frame > self.seen + 1 {
            self.canvas.let_go();
        }
        self.seen = frame;
        if self.desk != *room.desk {
            let mut now = self.now();
            now.adopt(room.desk);
            // Saved lighting only changes when the user edits it.
            if self.loaded.is_none() {
                self.draft = now.draft;
            }
            self.desk = now.desk;
            for edit in self.history.iter_mut().chain(&mut self.redo) {
                edit.adopt(room.desk);
            }
            self.edit_start = None;
        }
        if !std::mem::replace(&mut self.seeded, true)
            && self.loaded.is_none()
            && self.draft.positions.is_empty()
            && !self.changed(room.prefs)
        {
            self.draft.positions = desk::flow(&self.desk);
        }
        let mut original = self.now();
        let all = ui.available_rect_before_wrap();
        ui.painter().rect_filled(all, 0, DESK);
        let all = all.shrink2(vec2(12., 10.));
        let gap = 8.;
        let (top, rest) = all.split_top_bottom_at_y(all.top() + 38.);
        // The button is placed first. Everything else gets what is left.
        let edge = power_bar(ui, top, room, &mut self.options.auto, &mut asks);
        let note = power_note(ui, top, room.blocked);
        let mut rest = rest.with_min_y(rest.top() + note);
        let title = top.with_max_x(edge - 8.);
        let two_rows = title.width() < 640.;
        let field = if two_rows {
            (title.width() - 110.).clamp(40., 190.)
        } else {
            190.
        };
        let (undo, redo) = child(ui, title, "studio-top")
            .horizontal_centered(|ui| {
                self.title_bar(ui, room, &mut asks, field, roomy(top));
                if two_rows {
                    (false, false)
                } else {
                    self.edit_bar(ui)
                }
            })
            .inner;
        let (undo, redo) = if two_rows {
            let (row, below) = rest.split_top_bottom_at_y(rest.top() + 34.);
            rest = below.with_min_y(below.top() + gap);
            child(ui, row, "studio-edit")
                .horizontal_centered(|ui| self.edit_bar(ui))
                .inner
        } else {
            (undo, redo)
        };
        if self.step(undo, redo) {
            original = self.now();
        }
        let (left, rest) = rest.split_left_right_at_x(rest.left() + 236.);
        let (middle, right) = rest.split_left_right_at_x(rest.right() - 262.);
        let middle = middle.shrink2(vec2(gap, 0.));
        self.canvas(&mut child(ui, middle, "studio-stage"), room);
        side(ui, left, "studio-left", |ui| {
            let (upper, lower) = self.divide(ui);
            ScrollArea::vertical()
                .id_salt("rack")
                .auto_shrink([false, false])
                .show(&mut child(ui, upper, "studio-rack"), |ui| {
                    self.device_list(ui, room, &mut asks);
                    ui.add_space(8.);
                    self.layer_panel(ui, room);
                });
            ScrollArea::vertical()
                .id_salt("effects")
                .auto_shrink([false, false])
                .show(&mut child(ui, lower, "studio-effects"), |ui| {
                    self.palette(ui, room);
                });
        });
        side(ui, right, "studio-right", |ui| {
            ScrollArea::vertical()
                .id_salt("inspector")
                .auto_shrink([false, false])
                .show(ui, |ui| self.inspector(ui, room));
        });
        if self.canvas.save && self.changed(room.prefs) {
            asks.push(Ask::Save);
        }
        ui.advance_cursor_after_rect(all);
        if std::mem::take(&mut self.canvas.moved) || self.canvas.nudging {
            asks.push(Ask::Desk(self.desk.clone(), self.canvas.nudging));
        }
        if ui.input(|i| i.pointer.primary_down()) || self.canvas.nudging {
            if original != self.now() {
                self.edit_start.get_or_insert(original);
            }
        } else {
            let old = self.edit_start.take().unwrap_or(original);
            self.remember(old);
        }
        asks
    }
    /// Share the left side between the layers and the effects. Drag the line
    /// between them, or double-click it to start over.
    fn divide(&mut self, ui: &Ui) -> (Rect, Rect) {
        const GRIP: f32 = 13.;
        const LEAST: f32 = 64.;
        let all = ui.available_rect_before_wrap();
        let most = (all.height() - GRIP - 110.).max(LEAST);
        let fit = |height: f32| height.min(most).max(LEAST);
        let chosen = self.options.effects.map(f32::from);
        let place = |height: f32| {
            let line = all.bottom() - height;
            Rect::from_x_y_ranges(all.x_range(), line - GRIP..=line)
        };
        let mut grip = place(fit(chosen.unwrap_or_else(rack::palette_height)));
        let hit = ui
            .interact(grip, ui.id().with("effects-grip"), Sense::click_and_drag())
            .on_hover_and_drag_cursor(CursorIcon::ResizeVertical);
        if hit.double_clicked() {
            self.options.effects = None;
        } else if hit.dragged()
            && let Some(at) = hit.interact_pointer_pos()
        {
            let height = fit(all.bottom() - at.y - GRIP / 2.);
            self.options.effects = Some(height as u16);
            grip = place(height);
        }
        let ink = if hit.hovered() || hit.dragged() {
            accent()
        } else {
            Color32::from_gray(58)
        };
        let p = ui.painter();
        p.hline(all.x_range(), grip.center().y, Stroke::new(1., ink));
        let knob = Rect::from_center_size(grip.center(), vec2(34., 4.));
        p.rect_filled(knob, 2, ink);
        (all.with_max_y(grip.top()), all.with_min_y(grip.bottom()))
    }
    /// Update the copy for the next start. True when it changed.
    pub(super) fn keep(&self, p: &Preferences, kept: &mut Option<Draft>) -> bool {
        if self.loaded.is_none() && !self.changed(p) {
            return kept.take().is_some();
        }
        if let Some(d) = kept
            && d.name == self.name
            && d.loaded == self.loaded
            && d.origin == self.origin
            && d.selected == self.selected
            && d.timeline == self.draft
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
    /// Open that copy again. This never plays it.
    pub(super) fn restore(&mut self, d: Draft, p: &Preferences, desk: &desk::Desk) {
        if d.timeline.validate().is_err() {
            return;
        }
        self.load(&d.name, d.timeline);
        self.loaded = d.loaded.filter(|name| p.timelines.contains_key(name));
        self.origin = d.origin;
        self.selected = d.selected.min(self.draft.layers.len() - 1);
        self.desk.clone_from(desk);
    }
    #[cfg(test)]
    pub(super) fn kept_name(&self) -> &str {
        &self.name
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    /// Draws the Studio in a window and returns when it wants to draw again.
    fn wait(e: &mut Editor, focused: bool, minimized: bool) -> Duration {
        let ctx = Context::default();
        let mut wait = Duration::MAX;
        // The first frames of a new window always ask for another one.
        for _ in 0..8 {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 784.))),
                focused,
                ..Default::default()
            };
            let window = input.viewports.entry(ViewportId::ROOT).or_default();
            window.minimized = Some(minimized);
            window.occluded = Some(false);
            let out = crate::ui::offscreen_frame(&ctx, input, |ui| {
                let room = Room {
                    zones: &Zones::new(),
                    maps: &Default::default(),
                    devices: &[],
                    battery: None,
                    blocked: None,
                    rivals: None,
                    live: false,
                    prefs: &Preferences::default(),
                    desk: &Default::default(),
                };
                e.draw(ui, &room);
            });
            wait = out.viewport_output[&ViewportId::ROOT].repaint_delay;
        }
        wait
    }
    #[test]
    fn the_preview_is_as_smooth_behind_other_windows_and_rests_when_minimized() {
        for focused in [true, false] {
            let next = wait(&mut Editor::default(), focused, false);
            assert!(next <= PREVIEW, "{focused} {next:?}");
        }
        assert!(wait(&mut Editor::default(), false, true) > PREVIEW);
    }
    #[test]
    fn stored_clip_times_and_length_survive_the_preview() {
        let mut t = Editor::blank();
        t.length = 2500;
        t.layers[0].start = 300;
        t.layers[0].end = 1700;
        let mut e = Editor::default();
        e.load("Saved", t.clone());
        wait(&mut e, true, false);
        assert_eq!(e.draft, t);
        assert!(e.position < t.length);
    }
}
