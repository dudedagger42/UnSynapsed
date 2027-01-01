//! Layer controls and a draggable, time-scaled preview. Playing the timeline
//! in the editor only repaints the swatches. Live output is an explicit action.
use super::*;
mod art;
mod canvas;
mod colors;
pub(super) const MAX_SWATCHES: usize = colors::MAX_SWATCHES;

/// The draft owns edits and undo history. Saved swatches and a live
/// screen preview each have their own lifetime, outside of the timeline.
struct Palette<'a> {
    swatches: &'a mut Vec<Rgb>,
    studio: &'a mut crate::ui::studio::State,
}
mod controls;
pub(super) use controls::{DRAFT, Draft, TAB_MEMORY};
pub(super) mod desk;
mod effect;
mod files;
mod look;
mod panel;
mod rack;
use crate::studio::{Blend, Kind, Layer, Output, Program, Rgb, Timeline};
use desk::Desk;
use std::time::Instant;
type Zones = BTreeMap<Output, Vec<(u8, &'static str)>>;

use crate::ui::studio::output_name;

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
                let duration = self.end.saturating_sub(self.start).clamp(1, length);
                l.start = shift(self.start).min(length - duration);
                l.end = l.start + duration;
            }
            Handle::Order => {}
        }
    }
}
/// One step of the undo history.
#[derive(Clone, PartialEq, Debug)]
struct Edit {
    draft: Timeline,
    desk: Desk,
}
impl Edit {
    /// The devices were moved elsewhere. Going back to this step keeps that.
    fn adopt(&mut self, desk: &Desk) {
        let t = &mut self.draft;
        if !t.positions.is_empty() && t.positions == desk::travel(&self.desk, &t.extents) {
            t.positions = desk::travel(desk, &t.extents);
        }
        self.desk.clone_from(desk);
    }
}
#[derive(Default)]
pub(super) struct Editor {
    name: String,
    selected: usize,
    position: u32,
    draft: Timeline,
    /// Where the devices stand. It belongs to the user, not to the draft.
    desk: Desk,
    /// This draft had its chance to follow the desk.
    seeded: bool,
    /// The last frame that showed the Studio.
    seen: u64,
    animation: Option<(Instant, u32)>,
    /// When the devices that play the draft started, from the worker.
    clocks: BTreeMap<Output, Instant>,
    /// What those devices show right now. The others use `position`.
    moments: BTreeMap<Output, u32>,
    /// The preview rests while the timeline and its Play button are hidden.
    paused: bool,
    loaded: Option<String>,
    origin: Option<Output>,
    pending: Option<controls::Intent>,
    leave: bool,
    files: Option<Box<files::Transfer>>,
    moving: Option<Drag>,
    history: Vec<Edit>,
    redo: Vec<Edit>,
    edit_start: Option<Edit>,
    canvas: canvas::Canvas,
    rack: rack::Rack,
    colors: colors::Stops,
    hide_layers: bool,
    hide_properties: bool,
    properties_width: Option<f32>,
    /// The misc menu asked for the timeline name field to take focus.
    focus_name: bool,
    follow: controls::Follow,
    /// The timeline under the canvas. Off until the user asks for it.
    show_timeline: bool,
    /// More options starts open.
    more: bool,
    /// The settings still hold unsaved lighting that was opened at the start.
    recovered: bool,
}

// Egui can wrap just the slider track, leaving the value and caption
// past the end of a toolbar. Reserve the whole row before laying it out.
fn labeled_slider(ui: &mut Ui, slider: Slider<'_>, label: &str) -> Response {
    let padding = 60. + ui.spacing().item_spacing.x * 2.;
    let label_width = text_width(ui, label, 14.) + 4.;
    let width = ui
        .max_rect()
        .width()
        .min(ui.spacing().slider_width + padding + label_width);
    let track = width - padding - label_width;
    let stacked = track < 72.;
    let layout = if stacked {
        Layout::top_down(Align::Min)
    } else {
        Layout::left_to_right(Align::Center)
    };
    ui.allocate_ui_with_layout(vec2(width, ui.spacing().interact_size.y), layout, |ui| {
        if stacked {
            let caption = ui.label(label);
            ui.spacing_mut().slider_width = (width - padding).max(32.);
            ui.add(slider).labelled_by(caption.id)
        } else {
            ui.spacing_mut().slider_width = track;
            ui.add(slider.text(label))
        }
    })
    .inner
}

fn preview_chip(ui: &mut Ui, rgb: Rgb, level: u8, label: &str) {
    let text = ui
        .painter()
        .layout_no_wrap(label.into(), FontId::proportional(14.), INK);
    let (r, _) = ui.allocate_exact_size(vec2(32. + text.size().x, 24.), Sense::hover());
    ui.painter().rect_filled(
        Rect::from_min_size(r.min + vec2(0., 2.), vec2(24., 20.)),
        3,
        swatch(rgb).gamma_multiply(level as f32 / 100.),
    );
    ui.painter().galley(
        pos2(r.left() + 30., r.center().y - text.size().y / 2.),
        text,
        INK,
    );
}

// A deterministic level sweep keeps audio gradients visible when scrubbing
// or playing the editor preview. It never opens the system audio meter.
fn preview_level(ms: u32, length: u32) -> f32 {
    let cycle = length.clamp(100, 2000);
    let phase = ((ms % cycle) as f32 / cycle as f32 + 0.25).fract();
    1. - (phase * 2. - 1.).abs()
}

// Reserve a bounded rectangle before drawing any panel. Long layer lists
// and properties scroll within their own column, not over the timeline.
#[cfg(test)]
fn panel(
    ui: &mut Ui,
    id: &'static str,
    width: f32,
    height: f32,
    scroll: bool,
    contents: impl FnOnce(&mut Ui),
) {
    let (bounds, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    ui.painter().rect_filled(bounds, 3, Color32::from_gray(26));
    let mut column = child(ui, bounds.shrink(10.), id);
    column.spacing_mut().item_spacing.x = 7.;
    if scroll {
        ScrollArea::vertical()
            .id_salt("panel-scroll")
            .auto_shrink([false, false])
            .show(&mut column, contents);
    } else {
        contents(&mut column);
    }
}

/// The line between two panels. It's always visible, so people find it.
fn grip_line(ui: &Ui, r: Rect, handle: &Response) {
    let ink = if handle.hovered() || handle.dragged() {
        accent()
    } else {
        Color32::from_gray(72)
    };
    ui.painter()
        .vline(r.center().x, r.y_range(), Stroke::new(2., ink));
}

/// The COLOR section of the right column (title, rainbow or own colors, stops
/// editor and the Ambient eyedropper).
fn color_section(
    ui: &mut Ui,
    l: &mut Layer,
    colors: &mut colors::Stops,
    position: Option<u32>,
    selected: usize,
    ambient: Option<crate::studio::ambient::Preset>,
    palette: &mut Palette<'_>,
) {
    if l.kind != Kind::Battery {
        look::section(ui, &crate::i18n::uppercase(tr("Color")));
    }
    if l.kind.has_gradient() {
        ui.horizontal(|ui| {
            for (own, name) in [(false, tr("Rainbow")), (true, tr("My colors"))] {
                ui.selectable_value(&mut l.motion.palette, own, name);
            }
        });
    }
    if panel::color(l.kind, l.motion.palette) == panel::ColorMode::None {
        *colors = colors::Stops::default();
        return;
    }
    colors.show(
        ui,
        l,
        position,
        selected,
        palette.swatches,
        palette.studio.ambient_preview_open(),
    );
    if colors.active_color(l).is_some()
        && let Some(rgb) = palette
            .studio
            .color_preview(ui, ambient, colors.eyedropper_armed())
    {
        colors.apply_picked(l, rgb);
    }
    ui.add_space(6.);
}

fn workspace_height(available: f32) -> f32 {
    // Allow a compact but usable editor on short windows; the outer
    // workspace can scroll if even that minimum does not fit.
    available.clamp(344., 1000.)
}

fn title_field(ui: &mut Ui, title: &mut String, placeholder: &str, width: f32) -> Response {
    let id = ui.make_persistent_id(("studio-name", placeholder));
    let placeholder = tr(placeholder);
    if ui.memory(|m| m.has_focus(id)) || title.is_empty() {
        return ui.add(
            TextEdit::singleline(title)
                .desired_width(width)
                .id(id)
                .hint_text(placeholder)
                .char_limit(48),
        );
    }
    let response = ui.add(
        TextEdit::singleline(title)
            .desired_width(width)
            .id(id)
            .text_color(Color32::TRANSPARENT)
            .char_limit(48),
    );
    let r = response.rect;
    let text = input_line(ui, title, 14., r.width() - 10., INK);
    ui.painter()
        .galley(r.left_center() + vec2(5., -text.size().y * 0.5), text, INK);
    response.on_hover_text(title.as_str())
}
fn swatch(rgb: Rgb) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}
// The engine treats a layer with the effect's built-in name as unnamed
// and follows effect changes. Never change a stored name just to render it.
fn effect_label(kind: Kind) -> &'static str {
    tr(kind.label())
}

fn layer_label(layer: &Layer) -> &str {
    if layer.name == layer.kind.label() {
        effect_label(layer.kind)
    } else {
        &layer.name
    }
}

use crate::ui::studio::blend_label;

/// Keys reach the canvas only while nothing else is waiting for them.
fn keys_free(ui: &Ui) -> bool {
    ui.is_enabled()
        && !Popup::is_any_open(ui.ctx())
        && ui.memory(|m| m.focused().is_none() && m.top_modal_layer().is_none())
}

impl Editor {
    /// Start with something alive instead of one flat color.
    fn blank() -> Timeline {
        let mut t = Timeline {
            level: 80,
            ..Default::default()
        };
        t.layers[0].change(Kind::Wave);
        t
    }
    pub(super) fn fresh() -> Self {
        Self {
            draft: Self::blank(),
            ..Default::default()
        }
    }
    fn load(&mut self, name: &str, t: Timeline) {
        let preview_height = self.canvas.preview_height;
        *self = Self {
            name: name.into(),
            hide_layers: self.hide_layers,
            hide_properties: self.hide_properties,
            properties_width: self.properties_width,
            loaded: (!name.is_empty()).then(|| name.to_owned()),
            rack: rack::Rack {
                width: self.rack.width,
                effects: self.rack.effects,
                ..Default::default()
            },
            draft: t,
            desk: std::mem::take(&mut self.desk),
            seen: self.seen,
            follow: self.follow.reopened(),
            show_timeline: self.show_timeline,
            paused: self.paused,
            recovered: self.recovered,
            ..Default::default()
        };
        self.canvas.preview_height = preview_height;
    }
    fn now(&self) -> Edit {
        Edit {
            draft: self.draft.clone(),
            desk: self.desk.clone(),
        }
    }
    /// The Studio is on screen. Pick up a desk that another window or the last
    /// session arranged, and let new lighting flow across it.
    fn meet_desk(&mut self, desk: &Desk, frame: u64, p: &Preferences) {
        if frame > self.seen + 1 {
            self.canvas.let_go();
        }
        self.seen = frame;
        if self.desk != *desk {
            let mut now = self.now();
            now.adopt(desk);
            // Saved lighting changes only when the user changes it.
            if self.loaded.is_none() {
                self.draft = now.draft;
            }
            self.desk = now.desk;
            for edit in self.history.iter_mut().chain(&mut self.redo) {
                edit.adopt(desk);
            }
            self.edit_start = None;
        }
        if !std::mem::replace(&mut self.seeded, true)
            && self.loaded.is_none()
            && self.draft.positions.is_empty()
            && !self.changed(p)
        {
            self.draft.positions = desk::flow(&self.desk);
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
        self.position = self.position.min(length - 1);
    }
    /// Undo or redo one step.
    fn step(&mut self, undo: bool) {
        let (from, to) = if undo {
            (&mut self.history, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.history)
        };
        let Some(next) = from.pop() else {
            return;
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
    }
    fn toolbar(&mut self, ui: &mut Ui) {
        let history_idle = self.moving.is_none() && self.edit_start.is_none();
        let can_undo =
            history_idle && ui.ctx().memory(|m| m.focused().is_none()) && ui.is_enabled();
        let redo = can_undo
            && ui.input_mut(|i| {
                i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)
                    || i.consume_key(Modifiers::COMMAND, Key::Y)
            });
        let undo = can_undo && !redo && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z));
        if ui
            .add_enabled(
                history_idle && !self.history.is_empty(),
                Button::new(tr("Undo")),
            )
            .clicked()
            || undo
        {
            self.step(true);
        }
        if ui
            .add_enabled(
                history_idle && !self.redo.is_empty(),
                Button::new(tr("Redo")),
            )
            .clicked()
            || redo
        {
            self.step(false);
        }
    }
    /// Preview, rewind, play position and duration stay with the timeline
    /// strip under the canvas.
    fn timeline_controls(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            let playing = self.animation.is_some();
            let label = if playing {
                tr("Pause preview")
            } else {
                tr("Play preview")
            };
            if command(ui, label).clicked() {
                self.animation = (!playing).then(|| (Instant::now(), self.position));
            }
            if command(ui, tr("Rewind")).clicked() {
                self.animation = None;
                self.position = 0;
            }
            ui.label(format!("{:.2} s", self.position as f32 / 1000.));
            let mut length = self.draft.length;
            ui.label(tr("Duration"));
            if ui
                .add(
                    DragValue::new(&mut length)
                        .range(100..=300000)
                        .speed(10)
                        .suffix(" ms"),
                )
                .changed()
            {
                self.resize(length);
            }
        });
    }
    fn tracks(&mut self, ui: &mut Ui) {
        let length = self.draft.length;
        let to_time = |fraction: f32| (fraction.clamp(0., 1.) * length as f32).round() as u32;
        let rows = self.draft.layers.len();
        let title = tr("TIMELINE");
        let label = (ui.available_width() * 0.24)
            .max(text_width(ui, title, 13.) + 8.)
            .clamp(92., 210.);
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
            title,
            FontId::proportional(13.),
            SOFT,
        );
        let span = *range.end() - *range.start();
        let width = text_width(ui, &format!("{:.2}s", length as f32 / 1000.), 12.) + 8.;
        let steps = if span >= 5. * width {
            4
        } else if span >= 3. * width {
            2
        } else {
            1
        };
        for i in 0..=steps {
            let time = i * length / steps;
            let anchor = if i == 0 {
                Align2::LEFT_CENTER
            } else if i == steps {
                Align2::RIGHT_CENTER
            } else {
                Align2::CENTER_CENTER
            };
            ui.painter().text(
                pos2(x(time), r.center().y),
                anchor,
                format!("{:.2}s", time as f32 / 1000.),
                FontId::proportional(12.),
                SOFT,
            );
        }
        let mut reorder = None;
        let mut reorder_released = false;
        let pointer = ui.input(|i| i.pointer.interact_pos());
        ScrollArea::vertical()
            .id_salt("tracks")
            .max_height(ui.available_height().clamp(35., 240.))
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
                            2,
                            if self.selected == i {
                                accent_shade(Color32::from_rgb(31, 58, 29), 0.21, 13.)
                            } else {
                                Color32::from_gray(34)
                            },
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
                        let name = input_line(ui, layer_label(l), 14., left.width() - 22., color);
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
                                Stroke::new(1., accent()),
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
                            if drag.mode == Handle::Order && drag.source == i && s.drag_stopped() {
                                reorder_released = true;
                            }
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
                                    line(ui, pos2(r.left(), y), pos2(r.right(), y), accent());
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
                            s.on_hover_text(trf!("{0} · Drag to reorder layers", layer_label(l)));
                        }
                    });
                }
            });
        if !ui.input(|i| i.pointer.primary_down()) {
            if let Some((source, dest)) = reorder
                && reorder_released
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
    /// The selected effect. Where it plays, its color and its motion come
    /// first. Everything else waits under More options.
    fn properties(
        &mut self,
        ui: &mut Ui,
        zones: &Zones,
        maps: &canvas::Maps,
        palette: &mut Palette<'_>,
    ) {
        let l = &mut self.draft.layers[self.selected];
        ui.spacing_mut().slider_width = 150.;
        ui.spacing_mut().combo_width = 80.;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(effect_label(l.kind))
                    .size(19.)
                    .color(accent()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .small_button(tr("Reset"))
                    .on_hover_text(tr("Restore this effect's defaults"))
                    .clicked()
                {
                    l.reset();
                }
            });
        });
        ui.horizontal(|ui| {
            ComboBox::from_id_salt("kind")
                .width((text_width(ui, effect_label(l.kind), 14.) + 44.).clamp(84., 224.))
                .selected_text(effect_label(l.kind))
                .show_ui(ui, |ui| {
                    for kind in Kind::ALL {
                        if (kind != Kind::Audio || crate::meter::AVAILABLE)
                            && ui
                                .selectable_label(l.kind == kind, effect_label(kind))
                                .clicked()
                        {
                            l.change(kind);
                            ui.close();
                        }
                    }
                });
        });
        ui.add_space(4.);
        look::section(ui, tr("LIGHTS"));
        self.coverage(ui, zones, maps);
        ui.add_space(6.);
        ui.separator();
        let l = &mut self.draft.layers[self.selected];
        color_section(
            ui,
            l,
            &mut self.colors,
            self.show_timeline.then_some(self.position),
            self.selected,
            self.draft.ambient,
            palette,
        );
        effect::motion(ui, l, &mut self.canvas.center);
        if effect::flows(l.kind) {
            self.flow(ui, zones, maps);
        }
        ui.add_space(4.);
        CollapsingHeader::new(RichText::new(tr("More options")).size(13.).color(SOFT))
            .id_salt("more")
            .default_open(self.more)
            .open(self.canvas.rename.then_some(true))
            .show(ui, |ui| self.more_options(ui, zones));
    }
    fn more_options(&mut self, ui: &mut Ui, zones: &Zones) {
        let l = &mut self.draft.layers[self.selected];
        let mut label = layer_label(l).to_owned();
        let name_response = title_field(ui, &mut label, "Layer name", ui.available_width() - 10.);
        if name_response.changed() {
            l.name = label;
        }
        if std::mem::take(&mut self.canvas.rename) {
            name_response.request_focus();
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(l.editor_visible_mut(), tr("Visible"));
            ComboBox::from_id_salt("blend")
                .width((text_width(ui, blend_label(l.blend), 14.) + 44.).clamp(84., 224.))
                .selected_text(blend_label(l.blend))
                .show_ui(ui, |ui| {
                    for b in Blend::ALL {
                        ui.selectable_value(&mut l.blend, b, blend_label(b));
                    }
                });
        });
        labeled_slider(
            ui,
            Slider::new(&mut l.opacity, 0..=100).suffix("%"),
            tr("Opacity"),
        );
        self.canvas.choose(ui, l, zones);
        ui.horizontal_wrapped(|ui| {
            // Zone numbers mean something else on every device.
            if !l.parts.is_empty() {
                return;
            }
            if let Some(Output::Product(model)) = l.target
                && crate::studio::layout::design::preview_only(model)
            {
                // The canvas has its own All button that preserves the
                // selected regional layout, including for Reactive.
                return;
            }
            ui.label(tr("Zones"));
            if ui
                .selectable_label(
                    !l.selection_cleared() && l.mask.is_empty() && l.pixels.is_none(),
                    tr("All zones"),
                )
                .clicked()
            {
                l.select_all();
            }
            let available: BTreeMap<_, _> = zones
                .iter()
                .filter(|(t, _)| l.target.is_none_or(|v| v == **t))
                .flat_map(|(_, items)| items.iter().copied())
                .collect();
            if l.target.is_some() && available.is_empty() && l.pixels.is_none() {
                ui.label(tr("Device unavailable"));
            }
            for (id, label) in available {
                if ui
                    .selectable_label(l.mask.contains(&id), tr(label))
                    .clicked()
                {
                    if l.mask.remove(&id) {
                        if l.mask.is_empty() {
                            l.clear_selection();
                        }
                    } else {
                        if l.selection_cleared() || l.pixels.is_some() {
                            l.select_all();
                        }
                        l.mask.insert(id);
                    }
                }
            }
        });
        look::section(ui, tr("PLAYBACK"));
        Grid::new("layer-time").num_columns(2).show(ui, |ui| {
            ui.label(tr("Start time"));
            ui.add(
                DragValue::new(&mut l.start)
                    .range(0..=l.end - 1)
                    .suffix(" ms"),
            );
            ui.end_row();
            ui.label(tr("End time"));
            ui.add(
                DragValue::new(&mut l.end)
                    .range(l.start + 1..=self.draft.length)
                    .suffix(" ms"),
            );
        });
        effect::playback(ui, l);
    }
    fn zone_preview(&self, ui: &mut Ui, target: Output, items: &[(u8, &str)], battery: Option<u8>) {
        let selected = self.draft.selected(target);
        if !items.iter().any(|(id, _)| selected.uses(*id)) {
            return;
        }
        let position = self.moments.get(&target).copied();
        let position = position.unwrap_or(self.position);
        let peak = preview_level(position, selected.length);
        ui.horizontal_wrapped(|ui| {
            ui.label(output_name(target));
            for &(id, label) in items {
                let rank = canvas::zone_rank(target, &selected, items, id);
                if selected.uses(id)
                    && let Ok(rgb) = selected.sample(position, id, rank, battery, peak)
                {
                    preview_chip(ui, rgb, selected.level, tr(label));
                }
            }
        });
    }
    #[cfg(test)]
    pub(super) fn hide_side_panels_for_test(&mut self) {
        self.hide_layers = true;
        self.hide_properties = true;
    }
    #[cfg(test)]
    fn draw(&mut self, ui: &mut Ui, zones: &Zones, maps: &canvas::Maps, battery: Option<u8>) {
        let prefs = Preferences::default();
        let (_, original) = self.shell(ui, &prefs, None);
        // Like the page, which gives the workspace what the top row leaves.
        let available = ui.available_height();
        self.draw_workspace(
            ui,
            &[],
            zones,
            maps,
            battery,
            original,
            available,
            Palette {
                swatches: &mut Vec::new(),
                studio: &mut Default::default(),
            },
        );
    }

    fn workspace_min_width(&self) -> f32 {
        let layers = if self.hide_layers {
            0.
        } else {
            look::LEFT + look::GAP
        };
        let properties = if self.hide_properties {
            0.
        } else {
            look::RIGHT + look::GAP
        };
        layers + 320. + properties
    }

    /// True when the failed devices should be read again.
    #[allow(clippy::too_many_arguments)]
    fn draw_workspace(
        &mut self,
        ui: &mut Ui,
        devices: &[(Output, crate::ui::studio::DeviceState)],
        zones: &Zones,
        maps: &canvas::Maps,
        battery: Option<u8>,
        original: Edit,
        available: f32,
        mut palette: Palette<'_>,
    ) -> bool {
        if self
            .draft
            .layers
            .iter()
            .any(|l| l.enabled() && l.kind == Kind::Audio)
        {
            caption(ui, tr("Audio Meter previews use simulated levels."));
            if !crate::meter::AVAILABLE {
                caption(ui, tr("Audio Meter requires Windows audio output metering"));
            }
        }
        let width = ui.available_width();
        let height = workspace_height(available);
        let (all, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let mut middle = all;
        let side = if self.hide_properties {
            0.
        } else {
            self.properties_width
                .unwrap_or(look::RIGHT)
                .clamp(look::RIGHT, (width - 600.).clamp(look::RIGHT, 410.))
        };
        let mut picked = look::Picked::default();
        if !self.hide_layers {
            let most = (width - side - 438.).clamp(look::LEFT, 450.);
            let left = self.rack.width.clamp(look::LEFT, most);
            let line = all.left() + left;
            middle.min.x = line + look::GAP;
            let grip = Rect::from_x_y_ranges(line..=middle.left(), all.y_range());
            let handle = ui
                .interact(grip, ui.id().with("layers-grip"), Sense::click_and_drag())
                .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
            grip_line(ui, grip, &handle);
            if handle.double_clicked() {
                self.rack.width = 0.;
            } else if handle.dragged() {
                self.rack.width = left + ui.input(|i| i.pointer.delta().x);
            }
            let chosen = self.canvas.picked_devices().collect::<Vec<_>>();
            look::side(ui, all.with_max_x(line), "layers-panel", |ui| {
                let height = ui.available_height() + 20.;
                self.layer_panel(ui, height, |ui| {
                    picked = look::device_list(ui, devices, &chosen);
                    ui.add_space(8.);
                });
            });
        }
        if !self.hide_properties {
            let line = all.right() - side;
            middle.max.x = line - look::GAP;
            let grip = Rect::from_x_y_ranges(middle.right()..=line, all.y_range());
            let handle = ui
                .interact(
                    grip,
                    ui.id().with("properties-grip"),
                    Sense::click_and_drag(),
                )
                .on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
            grip_line(ui, grip, &handle);
            if handle.double_clicked() {
                self.properties_width = None;
            } else if handle.dragged() {
                self.properties_width =
                    Some((side - ui.input(|i| i.pointer.delta().x)).clamp(look::RIGHT, 410.));
            }
        }
        if let Some((target, modifiers)) = picked.device {
            self.aim_device(target, modifiers, zones, maps);
        }
        if let Some((kind, target)) = picked.effect {
            self.place_on(kind, target, zones, maps);
        }
        self.center(&mut child(ui, middle, "canvas-panel"), zones, maps, battery);
        if !self.hide_properties {
            let r = all.with_min_x(all.right() - side);
            look::side(ui, r, "properties-panel", |ui| {
                ScrollArea::vertical()
                    .id_salt("panel-scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let scope = ui.id().with(("timeline", &self.loaded, self.origin));
                        ui.push_id(scope, |ui| {
                            self.properties(ui, zones, maps, &mut palette);
                        });
                    });
            });
        }
        // Keep disconnected zones separate from connected outputs and from
        // one another. Their IDs are scoped to the model in the saved layer.
        let mut offline = Zones::new();
        for target in self.draft.layers.iter().flat_map(Layer::targets) {
            if !zones.contains_key(&target)
                && !offline.contains_key(&target)
                && let Some(items) = canvas::offline_zones(target)
            {
                offline.insert(target, items);
            }
        }
        let peak = preview_level(self.position, self.draft.length);
        if zones.is_empty()
            && offline.is_empty()
            && self
                .draft
                .layers
                .iter()
                .all(|l| l.targets().next().is_none())
            && let Ok(rgb) = self.draft.sample(self.position, 0, 0, battery, peak)
        {
            preview_chip(ui, rgb, self.draft.level, tr("Preview"));
        }
        for (&target, items) in zones.iter().chain(&offline) {
            // One color per zone says nothing about single lights.
            if !self.canvas.per_light(target, &self.draft, zones, maps) {
                self.zone_preview(ui, target, items, battery);
            }
        }

        let held = ui.input(|i| i.pointer.primary_down()) || self.canvas.nudging;
        self.record_edit(original, held);
        picked.again
    }
    /// The canvas gets all the space unless the timeline is shown.
    fn center(&mut self, ui: &mut Ui, zones: &Zones, maps: &canvas::Maps, battery: Option<u8>) {
        let targets: Vec<_> = self.draft.layers[self.selected].targets().collect();
        self.canvas.tools(ui, &targets, zones);
        if let Some(target) = self.canvas.added.take() {
            self.design_for(target, zones);
        }
        self.canvas.fill = !self.show_timeline;
        if !self.show_timeline {
            self.canvas(ui, zones, maps, battery);
            return;
        }
        let height = ui.available_height();
        // Allow scrolling if a translated control wraps, even when the
        // timeline and preview already use all the space.
        ScrollArea::vertical()
            .id_salt("center-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_height(height.max(1.));
                self.canvas(ui, zones, maps, battery);
                // Drag the line to resize the preview without editing the timeline.
                let (r, handle) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 8.), Sense::click_and_drag());
                let handle = handle.on_hover_and_drag_cursor(CursorIcon::ResizeVertical);
                ui.painter().rect_filled(
                    r.shrink2(vec2(0., 3.)),
                    1,
                    if handle.hovered() || handle.dragged() {
                        accent()
                    } else {
                        EDGE
                    },
                );
                if handle.double_clicked() {
                    self.canvas.preview_height = None;
                } else if handle.dragged()
                    && let Some(drawn) = self.canvas.drawn_preview_height
                {
                    self.canvas.preview_height =
                        Some((drawn + ui.input(|i| i.pointer.delta().y)).clamp(80., 640.));
                }
                ui.add_space(5.);
                self.timeline_controls(ui);
                self.tracks(ui);
            });
    }

    fn record_edit(&mut self, original: Edit, dragging: bool) {
        if dragging {
            if original != self.now() {
                self.edit_start.get_or_insert(original);
            }
        } else {
            let old = self.edit_start.take().unwrap_or(original);
            self.remember(old);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_translated_title_clears_the_first_timestamp_on_narrow_timelines() {
        let ctx = Context::default();
        let old = crate::i18n::Language::current();
        let mut editor = Editor::default();
        editor.draft.length = 300_000;
        for &lang in crate::i18n::Language::ALL {
            lang.activate();
            crate::ui::style::configure_fonts(&ctx);
            let frame = crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
                ui.set_width(280.);
                editor.tracks(ui);
            });
            let bounds = |label: &str| {
                frame
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        Shape::Text(text) if text.galley.text() == label => {
                            Some(text.visual_bounding_rect())
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing {lang:?} {label}"))
            };
            assert!(
                bounds(tr("TIMELINE")).right() < bounds("0.00s").left(),
                "{lang:?}"
            );
        }
        old.activate();
    }

    #[test]
    fn a_layer_shows_its_effect_until_it_has_its_own_name_and_respects_custom_names() {
        let mut layer = Layer::new(Kind::Spectrum, 4000);
        assert_eq!(layer.name, "Spectrum");
        assert_eq!(layer_label(&layer), tr("Spectrum"));
        layer.name = "Spectrum Cycling".into();
        layer.change(Kind::Wave);
        assert_eq!(layer.name, "Spectrum Cycling");
    }

    #[test]
    fn gamer_room_workspace_height_tracks_available_viewport() {
        assert_eq!(workspace_height(200.), 344.);
        assert_eq!(workspace_height(600.), 600.);
        assert_eq!(workspace_height(1400.), 1000.);
    }

    #[test]
    fn gamer_room_studio_layout_is_not_a_timeline_edit() {
        let mut editor = Editor::default();
        let original = editor.draft.clone();
        editor.hide_layers = true;
        editor.hide_properties = true;
        editor.canvas.preview_height = Some(430.);
        editor.properties_width = Some(320.);
        assert!(editor.draft == original);
        editor.load("Scene", original.clone());
        assert!(editor.hide_layers && editor.hide_properties);
        assert_eq!(editor.canvas.preview_height, Some(430.));
        assert_eq!(editor.properties_width, Some(320.));
        assert!(editor.draft == original);
    }

    #[test]
    fn gamer_room_all_devices_preview_does_not_retarget_the_draft() {
        let mut editor = Editor::default();
        let original = editor.draft.clone();
        let zones: Zones = [
            (Output::Product(0x0c08), vec![(5, "Backlight")]),
            (Output::Product(0x0f1d), vec![(5, "Backlight")]),
        ]
        .into();
        let maps = canvas::Maps::new();
        let ctx = Context::default();
        crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
            ui.set_width(700.);
            editor.canvas(ui, &zones, &maps, None);
        });
        assert!(editor.draft == original);
        assert!(editor.draft.layers[0].target.is_none());
    }

    #[test]
    fn gamer_room_disconnected_preview_focus_does_not_shift_other_devices() {
        let mut e = Editor::default();
        e.canvas.focus_target(Output::Product(0x0f1d));
        let target = Output::Product(0x0c08);
        let zones: Zones = [(target, vec![(5, "Backlight")])].into();
        let origins = e.canvas.origins(&e.draft, &zones);
        assert_eq!(origins, BTreeMap::from([(target, [0, 0])]));
    }

    #[test]
    fn gamer_room_shortening_timeline_clamps_playhead() {
        let mut e = Editor::default();
        e.position = e.draft.length - 1;
        e.resize(100);
        assert_eq!(e.position, 99);
        e.draft.validate().unwrap();
    }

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
    fn picked_color_applies_to_the_selected_layer_and_is_undoable() {
        let mut s = Editor::default();
        s.draft.layers[0].kind = Kind::Static;
        let before = s.now();
        assert!(
            s.colors
                .apply_picked(&mut s.draft.layers[s.selected], [12, 34, 56])
        );
        s.record_edit(before.clone(), false);
        assert_eq!(s.draft.layers[0].gradient(0), [12, 34, 56]);
        assert_eq!(s.history, vec![before]);
        assert!(s.draft.validate().is_ok());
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
    const COMMON: &[&str] = &[
        "PLAYBACK",
        "Visible",
        "Reset",
        "Opacity",
        "Zones",
        "All zones",
        "Start time",
        "End time",
    ];
    const COLOR_GRADIENT: &[&str] = &[
        "COLOR",
        "Color",
        "Shade",
        "Swatches",
        "Eyedropper",
        "Remove",
        "Add color",
    ];
    const COLOR_SOLID: &[&str] = &["COLOR", "Color", "Shade", "Swatches", "Eyedropper"];
    const COLOR_PAIR: &[&str] = &[
        "COLOR",
        "Color 1",
        "Color 2",
        "Shade",
        "Swatches",
        "Eyedropper",
    ];
    const RAINBOW: &[&str] = &["COLOR", "Rainbow", "My colors"];
    const PLAYBACK_ROWS: &[&str] = &["MOTION", "Fit clip", "Playback", "Loop"];
    /// Effects with a speed also take an exact duration.
    const SPEED: &[&str] = &["Speed", "Duration"];
    const TRACKED: &[&str] = &[
        "COLOR",
        "MOTION",
        "PLAYBACK",
        "Visible",
        "Reset",
        "Opacity",
        "Reverse",
        "Counterclockwise",
        "Direction",
        "Rainbow",
        "My colors",
        "Zones",
        "All zones",
        "Start time",
        "End time",
        "Color",
        "Color 1",
        "Color 2",
        "Shade",
        "Swatches",
        "Eyedropper",
        "Remove",
        "Add color",
        "Add color at playhead",
        "Fade",
        "Fast",
        "Medium",
        "Slow",
        "Random color",
        "Speed",
        "Width",
        "Start from the middle",
        "Pause",
        "Sensitivity",
        "One cycle takes",
        "Density",
        "More than two colors",
        "Duration",
        "Fit clip",
        "Playback",
        "Loop",
        "Region",
        "Presets",
        "Edit region",
        "Blend",
        "Advanced",
        "Preview",
        "Map colors to LEDs",
        "One color",
        "Start Ambient",
        "Left edge",
        "Top edge",
        "Right edge",
        "Bottom edge",
        "Refresh Rate",
        "Brightness",
        "Saturation",
        "Gamma",
        "Smoothing",
        "Ambient colors",
        "Blend Ambient over this timeline",
        "Include Ambient settings when saving the timeline",
        "Screen region",
    ];

    fn panel_labels(target: Option<Kind>) -> std::collections::BTreeSet<String> {
        let ctx = Context::default();
        let out = crate::ui::offscreen_frame(
            &ctx,
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320., 1800.))),
                ..Default::default()
            },
            |ui| {
                ui.set_width(300.);
                if let Some(kind) = target {
                    let mut e = Editor {
                        more: true,
                        ..Default::default()
                    };
                    let length = e.draft.length;
                    e.draft.layers[0] = Layer::new(kind, length);
                    let mut swatches = Vec::new();
                    let mut studio = crate::ui::studio::State::default();
                    e.properties(
                        ui,
                        &Zones::new(),
                        &canvas::Maps::new(),
                        &mut Palette {
                            swatches: &mut swatches,
                            studio: &mut studio,
                        },
                    );
                } else {
                    crate::ui::studio::ambient_panel_for_test(ui);
                }
            },
        );
        out.shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) if TRACKED.contains(&t.galley.text()) => {
                    Some(t.galley.text().to_owned())
                }
                _ => None,
            })
            .collect()
    }

    const AMBIENT: &[&str] = &[
        "Region",
        "Presets",
        "Edit region",
        "Blend",
        "Advanced",
        "Map colors to LEDs",
        "One color",
        "Start Ambient",
        "Left edge",
        "Top edge",
        "Right edge",
        "Bottom edge",
    ];

    #[test]
    fn right_column_dispatches_one_label_set_per_kind_and_the_ambient_tile() {
        use Kind::*;
        let expected: [(Option<Kind>, &[&[&str]]); 14] = [
            (
                Some(Gradient),
                &[
                    COMMON,
                    COLOR_GRADIENT,
                    &["Reverse", "One cycle takes"],
                    PLAYBACK_ROWS,
                ],
            ),
            (Some(Static), &[COMMON, COLOR_SOLID]),
            (
                Some(Breathing),
                &[
                    COMMON,
                    COLOR_GRADIENT,
                    &["Reverse", "One cycle takes"],
                    PLAYBACK_ROWS,
                ],
            ),
            (
                Some(Spectrum),
                &[
                    COMMON,
                    RAINBOW,
                    &["Reverse", "One cycle takes"],
                    PLAYBACK_ROWS,
                ],
            ),
            (
                Some(Wave),
                &[
                    COMMON,
                    RAINBOW,
                    SPEED,
                    &[
                        "Reverse",
                        "Direction",
                        "Width",
                        "Start from the middle",
                        "Pause",
                    ],
                    PLAYBACK_ROWS,
                ],
            ),
            (
                Some(Wheel),
                &[COMMON, RAINBOW, SPEED, &["Counterclockwise"], PLAYBACK_ROWS],
            ),
            (
                Some(Reactive),
                &[
                    COMMON,
                    COLOR_SOLID,
                    &["MOTION", "Fade", "Fast", "Medium", "Slow", "Random color"],
                ],
            ),
            (
                Some(Ripple),
                &[
                    COMMON,
                    COLOR_GRADIENT,
                    SPEED,
                    &["Reverse", "Width"],
                    PLAYBACK_ROWS,
                ],
            ),
            (
                Some(Starlight),
                &[
                    COMMON,
                    COLOR_GRADIENT,
                    &["Reverse", "Density", "One cycle takes"],
                    PLAYBACK_ROWS,
                ],
            ),
            (
                Some(Fire),
                &[
                    COMMON,
                    COLOR_PAIR,
                    &[
                        "Reverse",
                        "Direction",
                        "One cycle takes",
                        "More than two colors",
                    ],
                    PLAYBACK_ROWS,
                ],
            ),
            (
                Some(Tidal),
                &[
                    COMMON,
                    COLOR_PAIR,
                    SPEED,
                    &[
                        "Reverse",
                        "Direction",
                        "Start from the middle",
                        "More than two colors",
                    ],
                    PLAYBACK_ROWS,
                ],
            ),
            (Some(Battery), &[COMMON]),
            (
                Some(Audio),
                &[
                    COMMON,
                    COLOR_PAIR,
                    &["MOTION", "Sensitivity", "More than two colors"],
                ],
            ),
            (None, &[AMBIENT]),
        ];
        for kind in Kind::ALL {
            assert_eq!(
                expected.iter().filter(|(k, _)| *k == Some(kind)).count(),
                1,
                "{kind:?} must have exactly one dispatch row"
            );
        }
        for (target, groups) in expected {
            let want: std::collections::BTreeSet<String> = groups
                .iter()
                .flat_map(|group| group.iter())
                .map(|s| (*s).to_owned())
                .collect();
            let got = panel_labels(target);
            let missing: Vec<_> = want.difference(&got).collect();
            let extra: Vec<_> = got.difference(&want).collect();
            assert!(
                missing.is_empty() && extra.is_empty(),
                "{target:?}: missing {missing:?} extra {extra:?}"
            );
        }
    }
}
