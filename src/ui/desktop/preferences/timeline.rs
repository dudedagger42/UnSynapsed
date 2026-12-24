//! Layer controls and a draggable, time-scaled preview. Playing the timeline
//! in the editor only repaints the swatches. Live output is an explicit action.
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
type Zones = BTreeMap<Output, Vec<(u8, &'static str)>>;
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
enum Handle {
    Start,
    End,
    Slide,
    Order,
}
impl Handle {
    fn hit(pos: Pos2, clip: Rect, left: Rect) -> Option<Self> {
        if left.contains(pos) {
            return Some(Self::Order);
        }
        if !clip.expand(2.).contains(pos) {
            return None;
        }
        let grip = (clip.width() * 0.28).min(6.);
        Some(if pos.x <= clip.left() + grip {
            Self::Start
        } else if pos.x >= clip.right() - grip {
            Self::End
        } else {
            Self::Slide
        })
    }
    fn cursor(self, drag: bool) -> CursorIcon {
        match self {
            Self::Start | Self::End => CursorIcon::ResizeHorizontal,
            _ if drag => CursorIcon::Grabbing,
            _ => CursorIcon::Grab,
        }
    }
}
#[derive(Clone, Copy)]
struct Drag {
    source: usize,
    start: u32,
    end: u32,
    mode: Handle,
}
impl Drag {
    fn apply(self, l: &mut Layer, dx: f32, length: u32) {
        let shift = |point: u32| (point as f32 + dx).round().clamp(0., length as f32) as u32;
        match self.mode {
            Handle::Start => l.start = shift(self.start).min(self.end - 1),
            Handle::End => l.end = shift(self.end).max(self.start + 1),
            Handle::Slide => {
                let duration = self.end - self.start;
                l.start = shift(self.start).min(length - duration);
                l.end = l.start + duration;
            }
            Handle::Order => {}
        }
    }
}
pub(super) struct Editor {
    name: String,
    selected: usize,
    position: u32,
    draft: Timeline,
    animation: Option<(Instant, u32)>,
    loaded: Option<String>,
    origin: Option<Output>,
    pending: Option<controls::Intent>,
    leave: bool,
    files: Option<Box<files::Transfer>>,
    moving: Option<Drag>,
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
    tracks: bool,
    /// What the devices were last asked to play from here.
    sent: Option<Sent>,
    /// The draft that waits for the user to allow a takeover.
    asked: Option<Timeline>,
    /// The button was pressed while the last edit was still on its way.
    wanted: bool,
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
        (&mut w.active, SELECTED, GREEN),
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
    s.visuals.selection.stroke = Stroke::new(1., GREEN);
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
    let stop = label == "Stop";
    let ink = if stop { INK } else { Color32::BLACK };
    let fill = if stop { Color32::from_gray(46) } else { GREEN };
    let button = Button::new(RichText::new(label).size(14.5).strong().color(ink))
        .fill(fill)
        .corner_radius(8)
        .min_size(vec2(width, 34.));
    ui.add_enabled(enabled, button)
}
/// Play and Stop, always in the top right corner. Returns their left edge.
fn power_bar(ui: &mut Ui, bar: Rect, room: &Room<'_>, asks: &mut Vec<Ask>) -> f32 {
    let mut ui = child(ui, bar, "studio-power");
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let play = power(ui, "Light up devices", 146., room.blocked.is_none());
        if play
            .on_hover_text("Play this on every device marked Ready. Stored lighting isn't changed.")
            .clicked()
        {
            asks.push(Ask::Play);
        }
        if room.live {
            let stop = power(ui, "Stop", 74., true);
            if stop
                .on_hover_text("Give each device back its own lighting")
                .clicked()
            {
                asks.push(Ask::Stop);
            }
            if bar.width() > 1100. {
                let (dot, _) = ui.allocate_exact_size(vec2(12., 34.), Sense::hover());
                ui.painter().circle_filled(dot.center(), 4., GREEN);
                ui.label(RichText::new("Live").color(GREEN).strong())
                    .on_hover_text("Edits reach your devices as you make them");
            }
        }
        ui.min_rect().left()
    })
    .inner
}
/// Why the devices can't be lit, right under the button. The line is always
/// there, so the page doesn't jump while a device is busy.
fn power_note(ui: &Ui, bar: Rect, why: Option<&str>) -> f32 {
    let Some(why) = why else {
        return 16.;
    };
    let mut job =
        text::LayoutJob::simple(why.into(), FontId::proportional(12.5), AMBER, bar.width());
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
            animation: Some((Instant::now(), 0)),
            loaded: None,
            origin: None,
            pending: None,
            leave: false,
            files: None,
            moving: None,
            history: Vec::new(),
            redo: Vec::new(),
            edit_start: None,
            desk: Default::default(),
            seeded: false,
            seen: 0,
            canvas: Default::default(),
            rack: Default::default(),
            colors: Default::default(),
            tracks: false,
            sent: None,
            asked: None,
            wanted: false,
        }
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
            tracks: self.tracks,
            sent: self.sent.take(),
            canvas: std::mem::take(&mut self.canvas),
            desk: std::mem::take(&mut self.desk),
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
    fn resize(&mut self, length: u32) {
        let old = self.draft.length;
        for l in &mut self.draft.layers {
            let scaled = |x: u32| (u64::from(x) * u64::from(length) / u64::from(old)) as u32;
            l.start = scaled(l.start).min(length - 1);
            l.end = scaled(l.end).clamp(l.start + 1, length);
        }
        self.draft.length = length;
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
    fn title_bar(&mut self, ui: &mut Ui, room: &Room<'_>, asks: &mut Vec<Ask>, width: f32) {
        ui.menu_button("☰", |ui| {
            ui.set_min_width(210.);
            if ui.button("New lighting").clicked() {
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
                .add_enabled(self.loaded.is_some(), Button::new("Save as copy"))
                .clicked()
            {
                let base = self.name.trim().chars().take(37).collect::<String>();
                self.name = room.prefs.unique_scene(&format!("{base} copy"));
                self.loaded = None;
                asks.push(Ask::Save);
                ui.close();
            }
            self.transfer_buttons(ui, room.prefs);
            if let Some(name) = &self.loaded
                && ui.button("Remove").clicked()
            {
                asks.push(Ask::Switch(controls::Intent::Delete(name.clone())));
                ui.close();
            }
        })
        .response
        .on_hover_text("Saved lighting");
        let field = title_field(ui, &mut self.name, "Untitled lighting", width);
        let changed = self.changed(room.prefs);
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        if ui.add_enabled(changed, Button::new("Save")).clicked() || changed && enter {
            asks.push(Ask::Save);
        }
    }
    fn edit_bar(&mut self, ui: &mut Ui) -> (bool, bool) {
        let mut step = (false, false);
        ui.add_space(8.);
        let free = self.moving.is_none() && self.edit_start.is_none() && keys_free(ui);
        let keys = |ui: &Ui, m, k| free && ui.input_mut(|i| i.consume_key(m, k));
        let redo = keys(ui, Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
            || keys(ui, Modifiers::COMMAND, Key::Y);
        let undo = !redo && keys(ui, Modifiers::COMMAND, Key::Z);
        step.0 = undo
            | ui.add_enabled(!self.history.is_empty(), Button::new("Undo"))
                .clicked();
        step.1 = redo
            | ui.add_enabled(!self.redo.is_empty(), Button::new("Redo"))
                .clicked();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(4.);
            ui.add(Slider::new(&mut self.draft.level, 0..=100).suffix("%"));
            if ui.available_width() > 70. {
                ui.label(RichText::new("Brightness").size(13.).color(SOFT));
            }
        });
        step
    }
    fn device_list(&mut self, ui: &mut Ui, room: &Room<'_>, asks: &mut Vec<Ask>) {
        section(ui, "DEVICES");
        if room.devices.is_empty() {
            caption(ui, "No lighting devices connected");
        }
        let layer = &self.draft.layers[self.selected];
        let own = layer.target;
        let mut aim = None;
        let mut retry = false;
        for d in room.devices {
            let (color, note) = match &d.state {
                RoomState::Live => (GREEN, None),
                RoomState::Ready => (GREEN, None),
                RoomState::Checking => (SOFT, Some("Checking…")),
                RoomState::Unavailable(why) => (AMBER, Some(why.as_str())),
            };
            let tall = note.is_some();
            let size = vec2(ui.available_width(), if tall { 38. } else { 26. });
            let (r, hit) = ui.allocate_exact_size(size, Sense::click());
            let p = ui.painter();
            if own == Some(d.output) || hit.hovered() {
                let shade = if own == Some(d.output) { 46 } else { 36 };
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
                let text = input_line(ui, note, 11.5, room_for, color);
                p.galley(pos2(r.left() + 23., r.top() + 22.), text, color);
            }
            if hit.clicked() {
                aim = Some(d.output);
            }
            let problem = matches!(&d.state, RoomState::Unavailable(why) if why != UNSUPPORTED);
            hit.on_hover_ui(|ui| {
                ui.set_max_width(300.);
                ui.label(match &d.state {
                    RoomState::Live => "Playing now. Click to light only this device.",
                    RoomState::Ready => "Ready. Click to light only this device.",
                    RoomState::Checking => "Reading what this device supports.",
                    RoomState::Unavailable(why) => why,
                });
                if let Some(note) = &d.note {
                    ui.label(note);
                }
            });
            retry |= problem;
        }
        if let Some(why) = room.rivals {
            ui.colored_label(AMBER, RichText::new(why).size(11.5));
        }
        if retry && ui.small_button("Check again").clicked() {
            asks.push(Ask::Check);
        }
        if let Some(target) = aim {
            self.aim(target, room);
        }
    }
    fn play_bar(&mut self, ui: &mut Ui) {
        let playing = self.animation.is_some();
        let (r, hit) = ui.allocate_exact_size(vec2(30., 26.), Sense::click());
        let p = ui.painter();
        let ink = if hit.hovered() { Color32::WHITE } else { INK };
        if hit.hovered() {
            p.rect_filled(r, 6, Color32::from_gray(46));
        }
        let c = r.center();
        if playing {
            for x in [-3.5, 3.5] {
                let bar = Rect::from_center_size(c + vec2(x, 0.), vec2(3.5, 12.));
                p.rect_filled(bar, 1, ink);
            }
        } else {
            let points = vec![c + vec2(-4., -6.5), c + vec2(7., 0.), c + vec2(-4., 6.5)];
            p.add(Shape::convex_polygon(points, ink, Stroke::NONE));
        }
        if hit
            .on_hover_text(if playing {
                "Pause the preview"
            } else {
                "Play the preview"
            })
            .clicked()
        {
            self.animation = (!playing).then(|| (Instant::now(), self.position));
        }
        ui.label(
            RichText::new(format!(
                "{:.1} / {:.1} s",
                self.position as f32 / 1000.,
                self.draft.length as f32 / 1000.
            ))
            .size(12.5)
            .color(SOFT),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let label = if self.tracks {
                "Hide timeline"
            } else {
                "Timeline"
            };
            if ui.button(label).clicked() {
                self.tracks = !self.tracks;
            }
            if self.tracks {
                let mut seconds = f64::from(self.draft.length) / 1000.;
                if ui
                    .add(
                        DragValue::new(&mut seconds)
                            .range(0.1..=300.)
                            .speed(0.05)
                            .fixed_decimals(1)
                            .suffix(" s"),
                    )
                    .changed()
                {
                    self.resize((seconds * 1000.).round() as u32);
                }
                ui.label(RichText::new("Loop length").size(13.).color(SOFT));
                return;
            }
            let (r, hit) = ui.allocate_exact_size(
                vec2((ui.available_width() - 6.).max(16.), 26.),
                Sense::click_and_drag(),
            );
            let track = Rect::from_center_size(r.center(), vec2(r.width() - 12., 4.));
            let last = self.draft.length - 1;
            if (hit.dragged() || hit.clicked())
                && let Some(at) = hit.interact_pointer_pos()
            {
                let part = ((at.x - track.left()) / track.width()).clamp(0., 1.);
                self.animation = None;
                self.position = (part * last as f32).round() as u32;
            }
            let x = lerp(track.x_range(), self.position as f32 / last.max(1) as f32);
            let p = ui.painter();
            p.rect_filled(track, 2, Color32::from_gray(48));
            p.rect_filled(track.with_max_x(x), 2, GREEN.gamma_multiply(0.7));
            p.circle_filled(pos2(x, track.center().y), 5., INK);
        });
    }
    fn draw(&mut self, ui: &mut Ui, room: &Room<'_>) -> Vec<Ask> {
        soften(ui);
        let mut asks = Vec::new();
        if let Some((since, at)) = self.animation {
            self.position = ((u128::from(at) + since.elapsed().as_millis())
                % u128::from(self.draft.length)) as u32;
            // Nobody watches the preview closely behind another window.
            let wait = if ui.input(|i| i.focused) { 50 } else { 250 };
            ui.ctx().request_repaint_after(Duration::from_millis(wait));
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
        let edge = power_bar(ui, top, room, &mut asks);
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
                self.title_bar(ui, room, &mut asks, field);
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
        let low = if self.tracks {
            (74. + self.draft.layers.len() as f32 * 41.).min(all.height() * 0.42)
        } else {
            30.
        };
        let (stage, strip) = middle.split_top_bottom_at_y(middle.bottom() - low);
        self.canvas(
            &mut child(ui, stage.with_max_y(stage.bottom() - gap), "studio-stage"),
            room,
        );
        let mut strip = child(ui, strip, "studio-time");
        strip.horizontal(|ui| self.play_bar(ui));
        if self.tracks {
            self.tracks(&mut strip);
        }
        side(ui, left, "studio-left", |ui| {
            ScrollArea::vertical()
                .id_salt("rack")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    self.device_list(ui, room, &mut asks);
                    ui.add_space(8.);
                    self.layer_panel(ui);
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
impl Editor {
    fn tracks(&mut self, ui: &mut Ui) {
        let length = self.draft.length;
        let to_time = |fraction: f32| (fraction.clamp(0., 1.) * length as f32).round() as u32;
        let rows = self.draft.layers.len();
        let label = (ui.available_width() * 0.24).clamp(92., 210.);
        let (r, s) =
            ui.allocate_exact_size(vec2(ui.available_width(), 28.), Sense::click_and_drag());
        let range = (r.left() + label)..=r.right().max(r.left() + label + 8.);
        let x = |ms: u32| lerp(range.clone(), ms as f32 / length as f32);
        if (s.dragged() || s.clicked())
            && let Some(p) = s.interact_pointer_pos()
        {
            self.animation = None;
            self.position = to_time((p.x - x(0)) / (x(length) - x(0))).min(length - 1);
        }
        ui.painter().text(
            r.left_center(),
            Align2::LEFT_CENTER,
            "",
            FontId::proportional(13.),
            SOFT,
        );
        for i in 0..=4 {
            let pos = pos2(x(i * length / 4), r.center().y);
            ui.painter().text(
                pos,
                if i == 4 {
                    Align2::RIGHT_CENTER
                } else {
                    Align2::LEFT_CENTER
                },
                format!("{:.2}s", i as f32 * length as f32 / 4000.),
                FontId::proportional(12.),
                SOFT,
            );
        }
        let mut reorder = None;
        let pointer = ui.input(|i| i.pointer.interact_pos());
        ScrollArea::vertical()
            .id_salt("tracks")
            .max_height(240.)
            .show(ui, |ui| {
                for (i, l) in self.draft.layers.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        let (r, s) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 35.),
                            Sense::click_and_drag(),
                        );
                        let painter = ui.painter();
                        painter.rect_filled(
                            r,
                            6,
                            Color32::from_gray(if self.selected == i { 44 } else { 27 }),
                        );
                        let left = Rect::from_min_max(r.min, pos2(x(0) - 5., r.bottom()));
                        for col in [6., 10.] {
                            for dy in [-6., -2., 2., 6.] {
                                painter.circle_filled(
                                    left.left_center() + vec2(col, dy),
                                    1.35,
                                    SOFT,
                                );
                            }
                        }
                        let color = if l.enabled() { INK } else { SOFT };
                        let name = input_line(ui, &l.name, 14., left.width() - 22., color);
                        painter.galley(
                            left.left_center() + vec2(18., -name.size().y / 2.),
                            name,
                            color,
                        );
                        let clip = Rect::from_min_max(
                            pos2(x(l.start), r.top() + 4.),
                            pos2(x(l.end).max(x(l.start) + 1.), r.bottom() - 4.),
                        );
                        // Share each edge between its two triangles so anti-aliasing
                        // never reveals the track beneath the gradient.
                        let pieces = if l.kind == Kind::Static {
                            1
                        } else {
                            clip.width().clamp(1., 90.) as u32
                        };
                        let mut strip = Mesh::default();
                        for n in 0..=pieces {
                            let phase = n as f32 / pieces as f32;
                            let x = clip.left() + clip.width() * phase;
                            let col = l
                                .sample(phase, 0, Some((phase * 100.) as u8), phase)
                                .unwrap_or_default();
                            let color =
                                swatch(col).gamma_multiply(if l.enabled() { 0.83 } else { 0.20 });
                            strip.colored_vertex(pos2(x, clip.top()), color);
                            strip.colored_vertex(pos2(x, clip.bottom()), color);
                            if n != 0 {
                                let i = n * 2;
                                strip.indices.extend([i - 2, i, i + 1, i - 2, i + 1, i - 1]);
                            }
                        }
                        painter.add(Shape::mesh(strip));
                        if self.selected == i {
                            painter.rect_stroke(
                                clip,
                                2,
                                Stroke::new(1., GREEN),
                                StrokeKind::Inside,
                            );
                        }
                        if self.selected == i && clip.width() > 16. {
                            for x in [clip.left() + 3., clip.right() - 3.] {
                                painter.line_segment(
                                    [pos2(x, clip.top() + 6.), pos2(x, clip.bottom() - 6.)],
                                    Stroke::new(1.5, Color32::WHITE),
                                );
                            }
                        }
                        let cursor = x(self.position);
                        line(
                            ui,
                            pos2(cursor, r.top()),
                            pos2(cursor, r.bottom()),
                            Color32::WHITE,
                        );
                        if s.clicked() || s.drag_started() {
                            self.selected = i;
                        }
                        if let Some(handle) = s.hover_pos().and_then(|p| Handle::hit(p, clip, left))
                        {
                            ui.ctx().set_cursor_icon(handle.cursor(false));
                        }
                        if s.drag_started_by(PointerButton::Primary)
                            && let Some(mode) = ui
                                .input(|input| input.pointer.press_origin())
                                .and_then(|p| Handle::hit(p, clip, left))
                        {
                            self.moving = Some(Drag {
                                source: i,
                                start: l.start,
                                end: l.end,
                                mode,
                            });
                            self.animation = None;
                        }
                        if let Some(drag) = self.moving {
                            if drag.mode == Handle::Order
                                && let Some(p) = pointer
                            {
                                let half = ui.spacing().item_spacing.y * 0.5;
                                if (p.y >= r.top() - half || i == 0)
                                    && (p.y < r.bottom() + half || i + 1 == rows)
                                {
                                    let below = p.y > r.center().y;
                                    let y = if below { r.bottom() - 1. } else { r.top() + 1. };
                                    let gap = i + usize::from(below);
                                    line(ui, pos2(r.left(), y), pos2(r.right(), y), GREEN);
                                    reorder =
                                        Some((drag.source, gap - usize::from(gap > drag.source)));
                                    let scroll = ui.clip_rect();
                                    if scroll.intersects(r)
                                        && (p.y < scroll.top() + 8. || p.y > scroll.bottom() - 8.)
                                    {
                                        ui.scroll_to_rect(r.expand(22.), None);
                                    }
                                }
                            }
                            if drag.source == i && s.dragged() {
                                if let Some((origin, p)) =
                                    ui.input(|i| i.pointer.press_origin()).zip(pointer)
                                {
                                    drag.apply(
                                        l,
                                        (p.x - origin.x) / (x(length) - x(0)) * length as f32,
                                        length,
                                    );
                                }
                                ui.ctx().set_cursor_icon(drag.mode.cursor(true));
                            }
                        }
                        if s.hovered() && s.hover_pos().is_some_and(|p| left.contains(p)) {
                            s.on_hover_text(format!("{} · Drag to reorder layers", l.name));
                        }
                    });
                }
            });
        if !ui.input(|i| i.pointer.primary_down()) {
            if let Some((source, dest)) = reorder
                && ui.input(|i| i.pointer.button_released(PointerButton::Primary))
                && source != dest
                && source < rows
                && dest < rows
            {
                let folder = self.draft.layers[dest].folder.clone();
                self.selected = self.draft.move_layers(
                    source..source + 1,
                    dest + usize::from(dest > source),
                    folder,
                );
            }
            self.moving = None;
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scrubbing_and_dragging_are_local_and_use_the_same_scale() {
        let mut s = Editor::default();
        s.draft.layers[0].end = 2000;
        let ctx = eframe::egui::Context::default();
        let run = |s: &mut Editor, events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800., 480.))),
                events,
                ..Default::default()
            };
            crate::ui::offscreen_frame(&ctx, input, |ui| {
                ui.set_width(800.);
                s.tracks(ui);
            });
        };
        let down = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        run(&mut s, vec![]);
        let p = pos2(496., 14.);
        run(&mut s, vec![Event::PointerMoved(p), down(p, true)]);
        run(&mut s, vec![down(p, false)]);
        assert!(s.position.abs_diff(2000) < 100, "{}", s.position);
        let (p, q) = (pos2(300., 48.), pos2(452., 48.));
        run(&mut s, vec![Event::PointerMoved(p), down(p, true)]);
        run(&mut s, vec![Event::PointerMoved(q)]);
        run(&mut s, vec![down(q, false)]);
        assert_eq!(
            (s.draft.layers[0].start, s.draft.layers[0].end),
            (1000, 3000)
        );
    }
    #[test]
    fn clips_cannot_be_trimmed_to_zero_or_slid_past_the_loop() {
        let mut layer = Layer::new(Kind::Wave, 2000);
        layer.start = 1000;
        for (mode, delta, start, end) in [
            (Handle::Start, 2000., 1999, 2000),
            (Handle::End, -2000., 1000, 1001),
            (Handle::Slide, -2000., 0, 1000),
            (Handle::Slide, 4000., 3000, 4000),
        ] {
            let mut l = layer.clone();
            Drag {
                source: 0,
                start: layer.start,
                end: layer.end,
                mode,
            }
            .apply(&mut l, delta, 4000);
            assert_eq!((l.start, l.end), (start, end));
        }
    }
    #[test]
    fn resizing_to_a_short_loop_keeps_even_tiny_layers_editable() {
        let mut s = Editor::default();
        s.draft.layers.push(Layer::new(Kind::Wave, s.draft.length));
        s.draft.layers[1].start = s.draft.length - 1;
        let old = s.now();
        s.resize(100);
        s.draft.validate().unwrap();
        assert_eq!(s.draft.layers[1].start, 99);
        s.remember(old);
        assert_eq!(s.history.len(), 1);
    }
}
