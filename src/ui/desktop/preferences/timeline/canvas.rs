//! Editing is local to the draft. The device canvas never opens a transport.
use super::*;
use crate::catalog::scenes;
#[cfg(test)]
use crate::catalog::scenes::FrameIssue;
use crate::studio::Detail;
use crate::studio::layout::{self, Cell, GROUPS, Layout, Part, Selection};
use crate::ui::studio::{StudioMap, frame_issue};
use std::collections::BTreeSet;

pub(super) type Maps = BTreeMap<Output, StudioMap>;
type Set = BTreeSet<u16>;

mod arrange;
#[cfg(test)]
mod tests;
/// The canvas behind the devices.
const FLOOR: Color32 = Color32::from_rgb(13, 14, 16);
/// Canvas shortcut rows, listed in the lighting menu.
const SHORTCUTS: [&str; 10] = [
    "Undo — Ctrl+Z · Redo — Ctrl+Shift+Z or Ctrl+Y",
    "Copy — Ctrl+C · Copy all layers — Ctrl+Shift+C",
    "Paste — Ctrl+V · Paste all layers — Ctrl+Shift+V",
    "Duplicate layer — Ctrl+D · Delete layer — Delete",
    "Save — Ctrl+S or Enter · Rename layer — Ctrl+E",
    "Select S · Paint P · Fill B · Arrange M · Clear Selection C",
    "Fit — Ctrl+Shift+F · Actual size — Ctrl+F",
    "Device names — Ctrl+L · Pan — Space + drag · Zoom — Ctrl + wheel",
    "Select lights — drag or Ctrl-click · Shift-drag adds · Alt-drag removes",
    "Move device — drag the handle",
];
// These shortcuts are handled by egui's COMMAND modifier. Keep the
// physical Ctrl legends on the keyboard drawings unchanged.
pub(super) fn shortcut_label(text: &str) -> String {
    if cfg!(target_os = "macos") {
        text.replace("Ctrl", "Cmd")
            .replace("Strg", "Cmd")
            .replace("Alt", "Option")
    } else {
        text.to_owned()
    }
}

pub(super) fn shortcuts_panel(ui: &mut Ui) {
    ui.set_max_width(380.);
    for row in SHORTCUTS {
        ui.label(shortcut_label(tr(row)));
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Tool {
    #[default]
    Select,
    Pen,
    Bucket,
    Move,
    Clear,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum CanvasAction {
    Copy,
    Paste,
    Move,
    Reset,
    Clear,
    Refresh,
}
fn canvas_menu(response: &Response, can_paste: bool) -> Option<CanvasAction> {
    let mut action = None;
    response.clone().context_menu(|ui| {
        if ui.button(tr("Copy Selected Effect")).clicked() {
            action = Some(CanvasAction::Copy);
        }
        if ui
            .add_enabled(can_paste, Button::new(tr("Paste")))
            .clicked()
        {
            action = Some(CanvasAction::Paste);
        }
        if ui
            .button(tr("Arrange"))
            .on_hover_text(tr(
                "Make all devices repositionable. Press ESC to exit this mode.",
            ))
            .clicked()
        {
            action = Some(CanvasAction::Move);
        }
        if ui.button(tr("Reset to Default")).clicked() {
            action = Some(CanvasAction::Reset);
        }
        if ui.button(tr("Clear Selection")).clicked() {
            action = Some(CanvasAction::Clear);
        }
        if ui.button(tr("Refresh")).clicked() {
            action = Some(CanvasAction::Refresh);
        }
        if action.is_some() {
            ui.close();
        }
    });
    action
}
#[derive(Clone, Copy, PartialEq)]
enum Op {
    Set,
    Add,
    Remove,
    Toggle,
}
impl Op {
    fn from(m: Modifiers, pen: bool) -> Self {
        if m.alt {
            Self::Remove
        } else if m.command {
            Self::Toggle
        } else if m.shift || pen {
            Self::Add
        } else {
            Self::Set
        }
    }
    fn apply(self, prior: &Set, hits: &Set) -> Set {
        match self {
            Self::Set => hits.clone(),
            Self::Add => prior.union(hits).copied().collect(),
            Self::Remove => prior.difference(hits).copied().collect(),
            Self::Toggle => prior.symmetric_difference(hits).copied().collect(),
        }
    }
}

struct StrokeState {
    origin: Pos2,
    last: Pos2,
    hits: Set,
    initial: Set,
    op: Op,
}
/// The selected lights. Selecting never changes an effect.
#[derive(Clone)]
pub(super) struct Picks {
    target: Output,
    layout: u8,
    cells: Set,
    /// A layer that covers exactly these lights.
    cover: Layer,
}
impl Picks {
    pub(super) fn apply(&self, l: &mut Layer) {
        l.copy_selection(&self.cover);
    }
    pub(super) fn cover(&self) -> &Layer {
        &self.cover
    }
}
#[derive(Default)]
pub(super) struct Canvas {
    pub(super) picks: Option<Picks>,
    /// Delete or Backspace was pressed for the selection.
    clear: bool,
    /// An effect was dropped here, for the lights of this layer.
    dropped: Option<(Kind, Layer)>,
    // Preview only the canvas pointer. No keyboard input in the editor.
    pulse: Option<(Output, u16, Instant, Rgb)>,
    hover_key: Option<(Output, u16)>,
    tool: Tool,
    pub(super) current: Option<Output>,
    search: String,
    variants: BTreeMap<Output, u8>,
    zoom: f32,
    pan: Vec2,
    fit: f32,
    pub(super) center: bool,
    drawing: Option<StrokeState>,
    pub(super) no_names: bool,
    /// Add device in the toolbar chose this one.
    pub(super) added: Option<Output>,
    single_preview: bool,
    placement: Option<Output>,
    pub(super) rename: bool,
    clipboard: Vec<Layer>,
    pub(super) save: bool,
    pub(super) retry_lighting: Option<u16>,
    pub(super) preview_height: Option<f32>,
    pub(super) drawn_preview_height: Option<f32>,
    offline_keys: Option<Output>,
    /// The canvas has all the height, without a timeline below.
    pub(super) fill: bool,
    /// A click among all devices: one light, or the whole device.
    tapped: Option<(Output, Option<u16>, Op)>,
    notice: String,
}

fn model(t: Output) -> u16 {
    match t {
        Output::Product(id) => id,
        Output::Mouse => crate::model::WIRED,
        Output::Dock => crate::model::DOCK,
    }
}
fn saved_layout(t: &Timeline, target: Output) -> Option<u8> {
    t.layers
        .iter()
        .filter(|l| l.targets().any(|t| t == target))
        .find_map(|l| l.on(target)?.pixels.as_ref().map(|p| p.layout))
}

// A zone-only timeline has no saved regional layout ID. Offer a drawing
// only when every variant shares the same geometry. The separate swatches
// below need only the same zone IDs, even if the key shapes differ.
fn offline_zone_layout(pid: u16) -> Option<u8> {
    let mut variants = layout::design::variants(pid);
    let (id, first) = variants.next()?;
    (!first.individual_lights() && variants.all(|(_, m)| std::ptr::eq(first, m))).then_some(id)
}
pub(super) fn offline_zones(target: Output) -> Option<Vec<(u8, &'static str)>> {
    let pid = match target {
        Output::Mouse => {
            return Some(
                crate::model::route(crate::model::WIRED)
                    .model
                    .zones
                    .to_vec(),
            );
        }
        Output::Dock => return Some(vec![(crate::model::DOCK_ZONE, "Dock")]),
        Output::Product(id) => id,
    };
    let mut variants = layout::design::variants(pid);
    let (_, first) = variants.next()?;
    if first.individual_lights() {
        return None;
    }
    let regions = |layout: &Layout| layout.visible().map(|c| c.region).collect::<BTreeSet<_>>();
    let ids = regions(first);
    if variants
        .any(|(_, m)| m.individual_lights() || (!std::ptr::eq(m, first) && regions(m) != ids))
    {
        return None;
    }
    Some(
        ids.into_iter()
            .map(|id| {
                let name = match id {
                    0 => "All zones",
                    1 => "Wheel",
                    4 => "Logo",
                    5 => "Backlight",
                    10 => "Underglow",
                    16 => "Right",
                    17 => "Left",
                    _ => "Zone",
                };
                (id, name)
            })
            .collect(),
    )
}
fn locale(id: u8) -> &'static str {
    match id {
        1 => "US",
        2 => "Greek",
        3 => "German",
        4 => "French",
        5 => "Russian",
        6 => "UK",
        7 => "Nordic",
        8 => "Traditional Chinese",
        9 => "Korean",
        10 => "Turkish",
        11 => "Thai",
        12 => "Japanese",
        13 => "Brazilian",
        14 => "Latin American",
        15 => "Swiss",
        16 => "Spanish",
        17 => "Italian",
        18 => "Portuguese",
        _ => "Layout",
    }
}
pub(super) fn layout_name(id: u8) -> String {
    format!("{} ({id})", tr(locale(id)))
}
fn zone(c: &Cell, z: &[(u8, &str)]) -> u8 {
    if z.iter().any(|p| p.0 == c.region) {
        c.region
    } else if z.iter().any(|p| p.0 == 5) {
        5
    } else {
        z.first().map_or(0, |p| p.0)
    }
}
/// How finely this device takes the scene. A device that isn't here is drawn
/// with every light it can have.
fn detail(target: Output, map: &Layout, connected: Option<&StudioMap>, away: bool) -> Detail {
    let frames = if matches!(target, Output::Mouse | Output::Dock) {
        false
    } else if away {
        map.individual_lights()
    } else {
        connected.is_some_and(|m| m.id.is_some() && m.frames.is_ok())
    };
    scenes::detail(model(target), frames)
}
/// Effects that run from zone to zone count them like the player, which leaves
/// zones without an effect alone.
pub(super) fn zone_rank(target: Output, t: &Timeline, zones: &[(u8, &str)], zone: u8) -> usize {
    let all = matches!(target, Output::Mouse | Output::Dock);
    zones
        .iter()
        .filter(|(id, _)| all || t.uses(*id))
        .position(|(id, _)| *id == zone)
        .unwrap_or(0)
}
fn bucket(c: &Cell, map: &Layout) -> Set {
    let first = c.groups.trailing_zeros();
    map.visible()
        .filter(|p| {
            if first < 32 {
                p.groups & (1 << first) != 0
            } else {
                p.region == c.region
            }
        })
        .map(|p| p.id)
        .collect()
}

impl Canvas {
    fn input(&mut self, ui: &mut Ui, t: &mut Timeline, active: &mut usize) {
        self.save = false;
        self.clear = false;
        if !ui.is_enabled()
            || ui.ctx().memory(|m| m.focused().is_some())
            || ui.input(|i| i.pointer.any_down())
        {
            return;
        }
        let ctrl = Modifiers::COMMAND;
        let both = ctrl | Modifiers::SHIFT;
        let key = |m, k| ui.input_mut(|i| i.consume_key(m, k));
        if self.tool == Tool::Move && key(Modifiers::NONE, Key::Escape) {
            self.tool = Tool::Select;
        }
        if key(both, Key::F) {
            self.fit_all();
        } else if key(ctrl, Key::F) {
            self.reset_view();
            self.zoom = 1.;
        }
        if key(ctrl, Key::L) {
            self.no_names = !self.no_names
        }
        if key(ctrl, Key::E) {
            self.rename = true;
        }
        if key(ctrl, Key::S) || key(Modifiers::NONE, Key::Enter) {
            self.save = true;
        }
        if key(ctrl, Key::D) && t.layers.len() < 32 {
            t.layers.insert(*active, t.layers[*active].clone());
        }
        if self.picks.is_some() && self.tool != Tool::Move {
            self.clear = key(Modifiers::NONE, Key::Delete) || key(Modifiers::NONE, Key::Backspace);
            if !self.center && key(Modifiers::NONE, Key::Escape) {
                self.picks = None;
            }
        } else if (key(Modifiers::NONE, Key::Delete) || key(Modifiers::NONE, Key::Backspace))
            && t.layers.len() > 1
        {
            t.layers.remove(*active);
            *active = (*active).min(t.layers.len() - 1);
        }
        for (k, tool) in [
            (Key::S, Tool::Select),
            (Key::P, Tool::Pen),
            (Key::B, Tool::Bucket),
            (Key::M, Tool::Move),
            (Key::C, Tool::Clear),
        ] {
            if key(Modifiers::NONE, k) {
                self.tool = tool;
            }
        }
        if key(both, Key::C) {
            self.clipboard = t.layers.clone();
            self.notice = format!("Copied {} layers", t.layers.len());
        } else if key(ctrl, Key::C) || ui.input(|i| i.events.contains(&Event::Copy)) {
            self.clipboard = vec![t.layers[*active].clone()];
            self.notice = "Copied effect".into();
        }
        let all = key(both, Key::V);
        if all
            || key(ctrl, Key::V)
            || ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Paste(_))))
        {
            self.paste(t, *active, None, all);
        }
    }

    fn paste(&mut self, t: &mut Timeline, active: usize, target: Option<Output>, all: bool) {
        if self.clipboard.is_empty() {
            return;
        }
        let count = if all { self.clipboard.len() } else { 1 };
        if t.layers.len() - 1 + count > 32 {
            self.notice = "A timeline can contain up to 32 layers.".into();
            return;
        }
        let dst_folder = t.layers[active].folder.clone();
        let destination = &t.layers[active];
        let length = t.length;
        let layers = self
            .clipboard
            .iter()
            .take(count)
            .cloned()
            .map(|mut l| {
                l.folder.clone_from(&dst_folder);
                if let Some(picks) = &self.picks {
                    picks.apply(&mut l);
                } else if let Some(id) = target
                    && !destination.targets().any(|t| t == id)
                {
                    l.target = Some(id);
                    l.select_all();
                } else {
                    l.copy_selection(destination);
                }
                l.end = l.end.min(length);
                l.start = l.start.min(l.end - 1);
                l
            })
            .collect::<Vec<_>>();
        t.layers.splice(active..=active, layers);
        self.notice = "Pasted onto selection".into();
    }

    fn apply_action(
        &mut self,
        action: CanvasAction,
        t: &mut Timeline,
        active: usize,
        b: &Board<'_>,
        zones: &Zones,
    ) {
        match action {
            CanvasAction::Copy => {
                self.clipboard = vec![t.layers[active].clone()];
                self.notice = "Copied effect".into();
            }
            CanvasAction::Paste => self.paste(t, active, Some(b.target), false),
            CanvasAction::Move => {
                self.tool = Tool::Move;
            }
            CanvasAction::Reset => {
                t.layers[active].reset();
                self.notice = "Reset effect".into();
            }
            CanvasAction::Clear => {
                let layer = &mut t.layers[active];
                if layer.on(b.target).is_some() {
                    name_devices(layer, b.target, zones);
                    b.set(layer, Set::new());
                }
            }
            CanvasAction::Refresh => self.retry_lighting = Some(model(b.target)),
        }
    }

    pub(super) fn reset_view(&mut self) {
        self.zoom = 0.;
        self.fit = 0.;
        self.pan = Vec2::ZERO;
        self.drawing = None;
    }

    pub(super) fn focus_target(&mut self, target: Output) {
        self.current = Some(target);
        self.single_preview = true;
        self.picks.take_if(|p| p.target != target);
        self.reset_view();
    }
    pub(super) fn picked_device(&self) -> Option<Output> {
        self.picks.as_ref().map(|p| p.target)
    }
    /// Show every device again.
    fn show_all(&mut self) {
        self.single_preview = false;
    }

    /// Fit the device, or all of them, to the canvas again.
    fn fit_all(&mut self) {
        self.reset_view();
        self.show_all();
    }

    /// Limit the effect to one device. Lights has quicker buttons for that.
    pub(super) fn choose(&mut self, ui: &mut Ui, l: &mut Layer, zones: &Zones) {
        // One effect can also play on several devices.
        let old = l.parts.is_empty().then_some(l.target);
        let mut next = old;
        // A combo can expand after egui wraps only its label. Reserve the
        // whole selector so it cannot widen the workspace.
        let label = text_width(ui, tr("Device"), 14.) + ui.spacing().item_spacing.x + 6.;
        let width = (ui.available_width() - label).clamp(80., 230.);
        ui.horizontal(|ui| {
            ui.label(tr("Device"));
            ComboBox::from_id_salt("layer-output")
                .width(width)
                .truncate()
                .selected_text(match old {
                    Some(t) => t.map_or(tr("All devices"), output_name).to_owned(),
                    None => trf!("Devices: {0}", l.parts.len()),
                })
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_value(&mut next, Some(None), tr("All devices"))
                        .clicked()
                    {
                        self.show_all();
                    }
                    for &t in zones.keys() {
                        ui.selectable_value(&mut next, Some(Some(t)), output_name(t));
                    }
                });
        });
        if let Some(target) = next.filter(|_| next != old) {
            self.show_all();
            l.target = target;
            l.mask.clear();
            l.pixels = None;
            l.parts.clear();
        }
    }

    /// Design for a device that isn't connected.
    fn add_device(&mut self, ui: &mut Ui, layer: &[Output], zones: &Zones) {
        crate::ui::style::editable_menu(ui, tr("Add device"), |ui| {
            ui.set_width(270.);
            ui.add(
                TextEdit::singleline(&mut self.search)
                    .hint_text(tr("Design for a device you don't have here"))
                    .desired_width(250.),
            );
            let filter = self.search.trim().to_lowercase();
            let mut models = layout::design::models()
                .map(Output::model)
                .filter(|t| {
                    !zones.contains_key(t)
                        && !layer.contains(t)
                        && (output_name(*t).to_lowercase().contains(&filter)
                            || t.name().to_lowercase().contains(&filter))
                        && (matches!(t, Output::Mouse | Output::Dock)
                            || layout::design::variants(model(*t))
                                .any(|(_, m)| m.individual_lights()))
                })
                .collect::<Vec<_>>();
            models.sort_by_key(|t| output_name(*t));
            ScrollArea::vertical().max_height(300.).show(ui, |ui| {
                if models.is_empty() {
                    ui.weak(tr("No matching devices"));
                }
                for t in models {
                    if ui.selectable_label(false, output_name(t)).clicked() {
                        self.added = Some(t);
                        self.search.clear();
                        ui.close();
                    }
                }
            });
        });
    }

    /// Resolve which device the canvas shows without drawing anything, so the
    /// page shell can offer the same quick selections above the columns.
    fn locate(&mut self, l: &Layer, zones: &Zones) -> Option<Output> {
        // Selecting lights and choosing a layer are independent. The other
        // tools draw on the layer, so they show its own device.
        if self.drawing.is_some()
            && self.tool != Tool::Select
            && self.current.is_some_and(|t| zones.contains_key(&t))
        {
            // Erasing the last light on a device can't end the stroke.
            return self.current;
        }
        let viewed = self.current.filter(|v| {
            self.single_preview
                && self.tool == Tool::Select
                && !self.center
                && zones.len() > 1
                && zones.contains_key(v)
        });
        let target = viewed
            .or_else(|| self.current.filter(|t| l.parts.contains_key(t)))
            .or_else(|| l.targets().next())
            .or_else(|| self.current.filter(|v| zones.contains_key(v)))
            .or_else(|| {
                zones
                    .keys()
                    .find(|t| layout::variants(model(**t)).next().is_some())
                    .copied()
            });
        if self.current != target {
            self.current = target;
            if !self.overview_visible(zones.len() > 1) {
                self.picks.take_if(|p| Some(p.target) != target);
            }
            self.reset_view();
        }
        target
    }

    fn overview_visible(&self, all_devices: bool) -> bool {
        all_devices && self.tool == Tool::Select && !self.single_preview
    }

    pub(super) fn tools(&mut self, ui: &mut Ui, layer: &[Output], zones: &Zones) {
        let tools = [
            (
                Tool::Select,
                tr("Select"),
                tr("S · Drag a box or Ctrl-click individual lights"),
            ),
            (
                Tool::Pen,
                tr("Paint"),
                tr("P · Draw onto lights. Alt-drag to erase"),
            ),
            (
                Tool::Bucket,
                tr("Fill"),
                tr("B · Fill the highlighted group"),
            ),
            (
                Tool::Move,
                tr("Arrange"),
                tr("M · Arrange devices to direct traveling effects"),
            ),
            (
                Tool::Clear,
                tr("Clear Selection"),
                tr("C · Remove the applied effect from selected lights"),
            ),
        ];
        // The last one has a key and a place in the right-click menu. It only
        // shows here while it's on.
        let clearing = self.tool == Tool::Clear;
        let tools = tools
            .into_iter()
            .filter(move |t| t.0 != Tool::Clear || clearing);
        let padding = ui.spacing().button_padding.x * 2. + ui.spacing().item_spacing.x;
        let button = |ui: &Ui, name: &str| text_width(ui, name, 14.) + padding;
        let left: f32 = tools.clone().map(|t| button(ui, t.1)).sum();
        let right = [tr("Add device"), tr("Fit"), "−", "+"]
            .map(|name| button(ui, name))
            .iter()
            .sum::<f32>()
            + 52.;
        let one_row = left + right + 8. < ui.available_width();
        let row = |ui: &mut Ui| {
            for (tool, name, tip) in tools {
                if ui
                    .selectable_label(self.tool == tool, name)
                    .on_hover_text(shortcut_label(tip))
                    .clicked()
                {
                    self.tool = tool;
                }
            }
            if !self.notice.is_empty() {
                // It leaves the room the buttons need.
                let room = ui.available_width() - if one_row { right } else { 0. };
                let text = RichText::new(notice(&self.notice)).size(12.5).color(SOFT);
                if room > 60. {
                    let hint = Label::new(text).truncate().sense(Sense::click());
                    let size = vec2(room.min(220.), ui.spacing().interact_size.y);
                    if ui.add_sized(size, hint).clicked() {
                        self.notice.clear();
                    }
                }
            }
            if one_row {
                ui.with_layout(eframe::egui::Layout::right_to_left(Align::Center), |ui| {
                    self.view_bar(ui, [4, 3, 2, 1, 0], layer, zones);
                });
            } else {
                self.view_bar(ui, [0, 1, 2, 3, 4], layer, zones);
            }
        };
        if one_row {
            ui.horizontal(row);
        } else {
            ui.horizontal_wrapped(row);
        }
    }

    /// Add device, the zoom and Fit, in this order.
    fn view_bar(&mut self, ui: &mut Ui, order: [u8; 5], layer: &[Output], zones: &Zones) {
        let all_devices = zones.len() > 1;
        let overview = self.overview_visible(all_devices);
        let zoomable = self.tool != Tool::Move;
        let zoom = if overview || !zoomable {
            1.
        } else if self.zoom > 0. {
            self.zoom
        } else {
            self.fit.max(0.1)
        };
        let steps = [0.1, 0.25, 0.5, 1., 2., 3., 4.];
        for item in order {
            match item {
                0 => self.add_device(ui, layer, zones),
                1 => {
                    let less = ui.add_enabled(zoomable && !overview, Button::new("−"));
                    if less.clicked() {
                        // Out of one device, there are all of them.
                        if all_devices && self.tool == Tool::Select && zoom <= self.fit + 0.001 {
                            self.fit_all();
                        } else {
                            let mut steps = steps.into_iter().rev();
                            self.zoom = steps.find(|&s| s < zoom - 0.001).unwrap_or(0.1);
                        }
                    }
                }
                2 => {
                    let text = RichText::new(format!("{:.0}%", zoom * 100.))
                        .size(13.)
                        .color(SOFT);
                    let actual = ui
                        .add(Label::new(text).sense(Sense::click()))
                        .on_hover_text(shortcut_label(tr("Actual size · Ctrl + F")));
                    if actual.clicked() && zoomable && !overview {
                        self.reset_view();
                        self.zoom = 1.;
                    }
                }
                3 => {
                    if ui.add_enabled(zoomable, Button::new("+")).clicked() {
                        match self.current.filter(|_| overview) {
                            Some(target) => self.focus_target(target),
                            None => {
                                let mut steps = steps.into_iter();
                                self.zoom = steps.find(|&s| s > zoom + 0.001).unwrap_or(4.);
                            }
                        }
                    }
                }
                _ => {
                    if ui
                        .button(tr("Fit"))
                        .on_hover_text(shortcut_label(tr("Fit to canvas · Ctrl + Shift + F")))
                        .clicked()
                    {
                        self.fit_all();
                    }
                }
            }
        }
    }
}
pub(super) struct Board<'a> {
    pub(super) target: Output,
    pub(super) id: u8,
    pub(super) layout: &'a Layout,
    pub(super) pixels: bool,
    pub(super) zones: Vec<(u8, &'static str)>,
    pub(super) detail: Detail,
}
/// The share of a layer for one device. None for a layer that lights nothing,
/// and for a whole device whose zones are not known.
fn part(l: &Layer, zones: &[(u8, &str)]) -> Option<Part> {
    if l.selection_cleared() {
        None
    } else if let Some(s) = &l.pixels {
        Some(Part::Lights(s.clone()))
    } else if !l.mask.is_empty() {
        Some(Part::Zones(l.mask.clone()))
    } else {
        (!zones.is_empty()).then(|| Part::Zones(zones.iter().map(|z| z.0).collect()))
    }
}
impl Board<'_> {
    fn initial(&self, l: &Layer) -> Set {
        let Some(l) = l.on(self.target) else {
            return Set::new();
        };
        if self.pixels {
            l.pixels.as_ref().map_or_else(Set::new, |p| p.cells.clone())
        } else {
            self.layout
                .visible()
                .filter(|c| l.mask.contains(&zone(c, &self.zones)))
                .map(|c| c.id)
                .collect()
        }
    }
    fn selection(&self, l: &Layer) -> Set {
        let Some(l) = l.on(self.target) else {
            return Set::new();
        };
        if l.selection_cleared() {
            Set::new()
        } else if l.mask.is_empty() && l.pixels.is_none() {
            self.layout.all()
        } else if !l.mask.is_empty() {
            self.layout
                .visible()
                .filter(|c| l.mask.contains(&zone(c, &self.zones)))
                .map(|c| c.id)
                .collect()
        } else {
            self.initial(&l)
        }
    }
    /// Light exactly these on this device. The effect stays as it is on others.
    fn set(&self, l: &mut Layer, cells: Set) {
        let mut parts = std::mem::take(&mut l.parts);
        if parts.is_empty()
            && let Some(other) = l.target.filter(|t| *t != self.target)
            && let Some(rest) = part(l, &[])
        {
            parts.insert(other, rest);
        }
        self.set_alone(l, cells);
        parts.remove(&self.target);
        if parts.is_empty() {
            return;
        }
        if !l.selection_cleared() {
            let here = part(l, &self.zones).unwrap_or_else(|| {
                Part::Lights(Selection {
                    layout: self.id,
                    cells: self.layout.all(),
                })
            });
            parts.insert(self.target, here);
        }
        l.cover(parts);
    }
    fn set_alone(&self, l: &mut Layer, cells: Set) {
        l.target = Some(self.target);
        if cells.is_empty() || (!self.pixels && self.zones.is_empty()) {
            l.clear_selection();
            return;
        }
        l.select_all();
        if self.pixels {
            // Selecting All should restore the native reactive preset path.
            if self.layout.preview_only() || l.kind != Kind::Reactive || cells != self.layout.all()
            {
                l.pixels = Some(Selection {
                    layout: self.id,
                    cells,
                });
            }
        } else {
            l.mask = self
                .layout
                .visible()
                .filter(|c| cells.contains(&c.id))
                .map(|c| zone(c, &self.zones))
                .collect();
            if l.mask.is_empty() {
                l.clear_selection();
            }
        }
    }
    /// The selected lights on this device.
    fn picked(&self, picks: &Option<Picks>) -> Set {
        picks
            .as_ref()
            .filter(|p| p.target == self.target && p.layout == self.id)
            .map_or_else(Set::new, |p| p.cells.clone())
    }
    /// Select these lights. A device without single lights selects whole zones.
    fn pick(&self, mut cells: Set) -> Option<Picks> {
        let all = self.layout.all();
        if !self.pixels {
            let zones = self
                .layout
                .visible()
                .filter(|c| cells.contains(&c.id))
                .map(|c| zone(c, &self.zones))
                .collect::<BTreeSet<_>>();
            cells = self
                .layout
                .visible()
                .filter(|c| zones.contains(&zone(c, &self.zones)))
                .map(|c| c.id)
                .collect();
        }
        if cells.is_empty() {
            return None;
        }
        let mut cover = Layer::new(Kind::Static, 1);
        if cells == all && !self.layout.preview_only() {
            // A whole device keeps its own version of the effect.
            cover = whole_device(Some(self.target));
        } else {
            self.set(&mut cover, cells.clone());
        }
        Some(Picks {
            target: self.target,
            layout: self.id,
            cells,
            cover,
        })
    }
    /// Turn the effect off on the selected lights.
    fn remove(&self, l: &mut Layer, hits: &Set) {
        let covered = self.selection(l);
        if !covered.is_disjoint(hits) {
            self.set(l, covered.difference(hits).copied().collect());
        }
    }
    /// Select a named group of lights, all of them or the others.
    fn groups(&self, ui: &mut Ui, picks: &mut Option<Picks>) {
        let bits = self.layout.visible().fold(0, |bits, c| bits | c.groups);
        let hits = self.picked(picks);
        ui.menu_button(tr("Select group"), |ui| {
            let all = self.layout.all();
            ui.weak(trf!("{0} / {1} lights", hits.len(), all.len()));
            if ui.button(tr("All")).clicked() {
                *picks = self.pick(all.clone());
                ui.close();
            }
            if ui.button(tr("Invert")).clicked() {
                *picks = self.pick(all.difference(&hits).copied().collect());
                ui.close();
            }
            for (i, &label) in GROUPS.iter().enumerate() {
                if bits & (1 << i) != 0 && ui.button(tr(label)).clicked() {
                    let group = self
                        .layout
                        .visible()
                        .filter(|c| c.groups & (1 << i) != 0)
                        .map(|c| c.id)
                        .collect();
                    let op = Op::from(ui.input(|i| i.modifiers), false);
                    *picks = self.pick(op.apply(&hits, &group));
                    ui.close();
                }
            }
        });
    }
    fn color(
        &self,
        t: &Timeline,
        cell: &Cell,
        ms: u32,
        battery: Option<u8>,
        press: Option<crate::studio::Press>,
    ) -> Option<Rgb> {
        let z = zone(cell, &self.zones);
        let peak = preview_level(ms, t.length);
        if self.per_light(t) {
            t.pixel_with_press(ms, z, self.layout, cell, peak, press)
                .ok()
        } else {
            let rank = zone_rank(self.target, t, &self.zones, z);
            t.sample(ms, z, rank, battery, peak).ok()
        }
    }
    /// The lights of a zone can have different colors.
    fn per_light(&self, t: &Timeline) -> bool {
        t.reactive() || t.per_light(self.detail, self.zones.iter().map(|z| z.0))
    }
}
/// What the canvas needs to draw for the active device, resolved without
/// drawing so the page shell's quick selections see the same layout.
pub(super) struct Snapshot<'a> {
    target: Output,
    dedicated: bool,
    pid: u16,
    saved: Option<u8>,
    connected: Option<&'a StudioMap>,
    live: Option<(u8, bool)>,
    available: Vec<u8>,
    id: u8,
    items: Vec<(u8, &'static str)>,
    away: bool,
}
pub(super) struct Ready<'a> {
    pub(super) id: u8,
    pub(super) map: &'a Layout,
    pub(super) playable: bool,
    pub(super) per_led: bool,
}
impl<'a> Snapshot<'a> {
    fn map(&self, id: u8) -> Option<&'a Layout> {
        self.connected
            .and_then(|m| m.ports.as_ref().filter(|_| m.id == Some(id)))
            .or_else(|| layout::design::find(self.pid, id))
    }
    fn ready(&self, id: u8) -> Option<Ready<'a>> {
        let map = self.map(id)?;
        Some(Ready {
            id,
            map,
            playable: self.live.is_none_or(|(edition, frames)| {
                frames && layout::same_frame_map(self.pid, id, edition)
            }),
            per_led: map.individual_lights() && !self.dedicated,
        })
    }
    fn board(&self, id: u8, offline: Option<Output>) -> Option<Board<'a>> {
        let ready = self.ready(id)?;
        let pixels = ready.per_led
            && (ready.playable || self.saved.is_some() || offline == Some(self.target));
        Some(Board {
            target: self.target,
            id: ready.id,
            layout: ready.map,
            pixels,
            zones: self.items.clone(),
            detail: self.detail(ready.map, offline),
        })
    }
    /// `offline` previews single lights although they couldn't be verified.
    fn detail(&self, map: &Layout, offline: Option<Output>) -> Detail {
        let away = self.away || offline == Some(self.target);
        detail(self.target, map, self.connected, away)
    }
}
fn snapshot<'a>(
    c: &Canvas,
    t: &Timeline,
    zones: &'a Zones,
    maps: &'a Maps,
    target: Output,
) -> Option<Snapshot<'a>> {
    let dedicated = matches!(target, Output::Mouse | Output::Dock);
    let pid = model(target);
    let saved = saved_layout(t, target);
    let connected = maps.get(&target);
    let offline = if connected.is_none() && !zones.contains_key(&target) {
        offline_zones(target)
    } else {
        None
    };
    let live = connected.and_then(|m| m.id.map(|id| (id, m.frames.is_ok())));
    let available = layout::design::variants(pid)
        .filter(|(_, m)| m.individual_lights())
        .map(|p| p.0)
        .collect::<Vec<_>>();
    let id = saved
        .or(live.map(|x| x.0))
        .or_else(|| c.variants.get(&target).copied())
        .or_else(|| available.first().copied())
        .or_else(|| dedicated.then_some(0))
        .or_else(|| offline.as_ref().and_then(|_| offline_zone_layout(pid)))?;
    let items = zones
        .get(&target)
        .map(|x| x.as_slice())
        .or(offline.as_deref())
        .unwrap_or_else(|| match target {
            Output::Mouse => crate::model::route(pid).model.zones,
            Output::Dock => &[(crate::model::DOCK_ZONE, "Dock")],
            _ => &[],
        })
        .to_vec();
    Some(Snapshot {
        target,
        dedicated,
        pid,
        saved,
        connected,
        live,
        available,
        id,
        items,
        away: connected.is_none() && !zones.contains_key(&target),
    })
}
fn whole_device(target: Option<Output>) -> Layer {
    let mut l = Layer::new(Kind::Static, 1);
    l.target = target;
    l
}
fn chip(cell: &Cell, r: Rect, scale: f32) -> Rect {
    let [x, y, w, h] = cell.bounds.map(f32::from);
    Rect::from_center_size(
        r.min + vec2(x, y) * scale,
        vec2((w * scale).max(3.), (h * scale).max(3.)),
    )
}

// Default positions span a normalized 2000-point field. Leave enough room
// for both its edge insets and a gap between adjacent default cards.
fn overview_half_extent(extent: f32, count: usize, cap: f32) -> f32 {
    let n = count.max(1) as f32;
    ((extent - 12. - n * 6.) / (2. * (n + 1.))).clamp(1., cap)
}

impl Canvas {
    pub(super) fn display_height(&self, ui: &Ui) -> f32 {
        // Reserve room for the divider, timeline ruler and at least one clip
        // inside the actual center panel, not the entire window.
        // Leave room for the transport controls, ruler and first track.
        if self.fill {
            return ui.available_height().max(80.);
        }
        let reserve = if ui.available_width() >= 625. {
            144.
        } else {
            184.
        };
        let limit = (ui.available_height() - reserve).clamp(80., 640.);
        self.preview_height
            .unwrap_or(limit.min(520.))
            .clamp(80., limit)
    }

    pub(super) fn origins(&self, t: &Timeline, zones: &Zones) -> BTreeMap<Output, [i16; 2]> {
        let ids = zones
            .keys()
            .copied()
            .chain(t.layers.iter().flat_map(Layer::targets))
            .collect::<BTreeSet<_>>();
        // A previous preview focus is not a physical or offline draft target.
        // Disconnected devices must not skew the default Ambient arrangement.
        crate::studio::ambient::origins(&ids, &t.positions)
    }
    fn arrangement_map<'a>(
        &self,
        target: Output,
        maps: &'a Maps,
        t: &Timeline,
    ) -> Option<&'a Layout> {
        let pid = model(target);
        if let Some(live) = maps.get(&target) {
            return live.ports.as_ref().or_else(|| layout::find(pid, live.id?));
        }
        saved_layout(t, target)
            .or_else(|| self.variants.get(&target).copied())
            .or_else(|| {
                layout::design::variants(pid)
                    .find(|(_, map)| map.individual_lights())
                    .map(|(id, _)| id)
            })
            .or_else(|| offline_zone_layout(pid))
            .and_then(|id| layout::design::find(pid, id))
    }
    // The layout in an imported key selection belongs to the timeline.
    // Move uses live geometry for Ambient. Preview never transfers that
    // selection to different physical keys just because a device arrived.
    fn overview_map<'a>(&self, target: Output, maps: &'a Maps, t: &Timeline) -> Option<&'a Layout> {
        if let Some(id) = saved_layout(t, target) {
            return layout::design::find(model(target), id);
        }
        self.arrangement_map(target, maps, t)
    }
    /// This device shows more than one color per zone.
    pub(super) fn per_light(
        &self,
        target: Output,
        draft: &Timeline,
        zones: &Zones,
        maps: &Maps,
    ) -> bool {
        let selected = draft.selected(target);
        let ids = zones.get(&target).into_iter().flatten().map(|z| z.0);
        let detail = self
            .overview_map(target, maps, draft)
            .map_or(Detail::Zones, |map| {
                let away = !maps.contains_key(&target) && !zones.contains_key(&target);
                detail(target, map, maps.get(&target), away)
            });
        selected.per_light(detail, ids)
    }
    // Zone-only connections have colors to preview but no key geometry.
    fn zone_overview(
        &self,
        painter: &Painter,
        rect: Rect,
        (target, selected): (Output, &Timeline),
        items: &[(u8, &'static str)],
        (position, battery): (u32, Option<u8>),
    ) {
        let peak = preview_level(position, selected.length);
        let colors = items
            .iter()
            .filter(|(zone, _)| selected.uses(*zone))
            .filter_map(|&(zone, _)| {
                let rank = zone_rank(target, selected, items, zone);
                selected.sample(position, zone, rank, battery, peak).ok()
            })
            .collect::<Vec<_>>();
        let space = rect.height() - if self.no_names { 8. } else { 26. };
        let step = ((rect.width() - 8.) / colors.len().max(1) as f32).min(32.);
        if step < 2. || space < 2. {
            return;
        }
        let center = rect.center() - vec2(0., if self.no_names { 0. } else { 9. });
        let start = center.x - (colors.len() as f32 - 1.) * step / 2.;
        for (i, rgb) in colors.into_iter().enumerate() {
            let tile = Rect::from_center_size(
                pos2(start + step * i as f32, center.y),
                vec2(step * 0.9, space.min(24.)),
            );
            painter.rect_filled(
                tile,
                3.,
                swatch(rgb).gamma_multiply(selected.level as f32 / 100.),
            );
        }
    }
    fn overview(
        &mut self,
        ui: &mut Ui,
        t: &Timeline,
        zones: &Zones,
        maps: &Maps,
        (position, battery): (u32, Option<u8>),
        moments: &BTreeMap<Output, u32>,
    ) {
        let origins = self.origins(t, zones);
        if origins.is_empty() {
            return;
        }
        let n = origins.len();
        let h = self.display_height(ui);
        self.drawn_preview_height = Some(h);
        let (r, room) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        ui.painter().rect_filled(r, 8, FLOOR);
        let mut landing = None;
        let cols = n.min(4);
        let rows = n.div_ceil(cols);
        let half = vec2(
            overview_half_extent(r.width(), cols, 145.),
            overview_half_extent(r.height(), rows, 90.),
        );
        let area = r.shrink2(half + vec2(6., 6.));
        let unit = area.size().max(Vec2::splat(1.)) / 2000.;
        for (&id, &xy) in &origins {
            let position = moments.get(&id).copied().unwrap_or(position);
            let at = area.center() + vec2(xy[0] as f32, xy[1] as f32) * unit;
            let rect = Rect::from_center_size(at, half * 2.);
            let handle = ui.interact(rect, ui.id().with(("overview", id)), Sense::click());
            let effect = handle.dnd_hover_payload::<Kind>();
            if effect.is_some() {
                landing = Some(id);
            }
            let on = handle.hovered() || effect.is_some();
            ui.painter()
                .rect_filled(rect, 4, Color32::from_gray(if on { 42 } else { 30 }));
            ui.painter().rect_stroke(
                rect,
                4,
                Stroke::new(1., if on { accent() } else { SOFT }),
                StrokeKind::Inside,
            );
            let painter = ui.painter_at(rect);
            let selected = t.selected(id);
            let mut light = None;
            let picks = self.picks.clone().filter(|p| p.target == id);
            let away = !maps.contains_key(&id) && !zones.contains_key(&id);
            let offline = (!zones.contains_key(&id))
                .then(|| offline_zones(id))
                .flatten();
            let items = zones
                .get(&id)
                .map(Vec::as_slice)
                .or(offline.as_deref())
                .unwrap_or_default();
            if let Some(layout) = self.overview_map(id, maps, t) {
                let art = art::get(layout.outline);
                let logical = Rect::from_min_size(
                    Pos2::ZERO,
                    vec2(layout.size[0] as f32, layout.size[1] as f32),
                );
                let bounds = art.bounds.map_or(logical, |r| r.union(logical));
                let size = bounds.size();
                let k = ((rect.height() - if self.no_names { 10. } else { 27. }) / size.y)
                    .min((rect.width() - 10.) / size.x)
                    .max(0.);
                if k > 0. {
                    let b = Rect::from_center_size(
                        at - vec2(0., if self.no_names { 0. } else { 9. }),
                        size * k,
                    )
                    .translate(-bounds.min.to_vec2() * k);
                    let view = art::View {
                        origin: b.min,
                        scale: k,
                    };
                    art.outline(&painter, view);
                    let board = Board {
                        target: id,
                        id: saved_layout(t, id).unwrap_or(0),
                        layout,
                        pixels: layout.individual_lights(),
                        zones: items.to_vec(),
                        detail: detail(id, layout, maps.get(&id), away),
                    };
                    light = handle.hover_pos().and_then(|at| {
                        layout
                            .visible()
                            .map(|c| (c, chip(c, b, k)))
                            .filter(|(c, r)| art.hit(c.id, *r, at, view))
                            .min_by(|a, b| a.1.area().total_cmp(&b.1.area()))
                            .map(|(c, _)| c.id)
                    });
                    let per_cell = board.per_light(&selected);
                    let mut zone_colors = BTreeMap::new();
                    for c in layout.visible() {
                        let evaluate = || {
                            board
                                .color(&selected, c, position, battery, None)
                                .map(|rgb| swatch(rgb).gamma_multiply(selected.level as f32 / 100.))
                                .unwrap_or(SOFT.gamma_multiply(0.4))
                        };
                        let color = if per_cell {
                            evaluate()
                        } else {
                            *zone_colors
                                .entry(zone(c, &board.zones))
                                .or_insert_with(evaluate)
                        };
                        let picked = picks.as_ref().is_some_and(|p| p.cells.contains(&c.id));
                        let border = if light == Some(c.id) {
                            Stroke::new(1.5, Color32::WHITE)
                        } else if picked {
                            Stroke::new(1., accent())
                        } else {
                            Stroke::NONE
                        };
                        if !art.draw(&painter, c.id, view, color, border) {
                            let r = chip(c, b, k);
                            painter.rect_filled(r, 1, color);
                            painter.rect_stroke(r, 1, border, StrokeKind::Inside);
                        }
                    }
                }
            } else if selected.matrix_layout().is_none() {
                let preview = (position, battery);
                self.zone_overview(&painter, rect, (id, &selected), items, preview);
            }
            if !self.no_names {
                let label = input_line(ui, output_name(id), 12., (rect.width() - 8.).max(1.), INK);
                painter.galley(
                    rect.center_bottom() - vec2(label.size().x * 0.5, label.size().y + 5.),
                    label,
                    INK,
                );
            }
            if picks.is_some() {
                ui.painter()
                    .rect_stroke(rect, 4, Stroke::new(1., accent()), StrokeKind::Inside);
            }
            if handle.double_clicked() {
                self.focus_target(id);
            } else if handle.clicked() {
                let op = Op::from(ui.input(|i| i.modifiers), false);
                self.tapped = Some((id, light, op));
            }
            handle.on_hover_text(output_name(id));
        }
        // An effect lands on the device under the pointer, or on all of them.
        if room.dnd_hover_payload::<Kind>().is_some() {
            if landing.is_none() {
                ui.painter()
                    .rect_stroke(r, 5, Stroke::new(2., accent()), StrokeKind::Inside);
            }
            if let Some(kind) = room.dnd_release_payload::<Kind>() {
                self.dropped = Some((*kind, whole_device(landing)));
            }
        }
    }

    fn view(
        &mut self,
        ui: &mut Ui,
        b: &Board<'_>,
        t: &mut Timeline,
        active: usize,
        (ms, battery): (u32, Option<u8>),
        zones: &Zones,
    ) {
        let art = art::get(b.layout.outline);
        let rect = Rect::from_min_size(
            Pos2::ZERO,
            vec2(b.layout.size[0] as f32, b.layout.size[1] as f32),
        );
        let bounds = art.bounds.map_or(rect, |r| r.union(rect));
        let size = bounds.size();
        let w = ui.available_width();
        let h = self.display_height(ui);
        self.drawn_preview_height = Some(h);
        let (frame, response) = ui.allocate_exact_size(vec2(w, h), Sense::click_and_drag());
        let menu_action = canvas_menu(&response, !self.clipboard.is_empty());
        let p = ui.painter_at(frame);
        p.rect_filled(frame, 8, FLOOR);
        let panning =
            ui.input(|i| i.key_down(Key::Space)) && ui.ctx().memory(|m| m.focused().is_none());
        let base = b.layout.design_size.max(1) as f32 / 4096.;
        self.fit = (((w - 34.) / size.x).min((h - 30.) / size.y) / base).clamp(0.1, 4.);
        let mut zoom = if self.zoom > 0. { self.zoom } else { self.fit };
        if response.hovered() {
            let delta = ui.input(|i| i.zoom_delta());
            if (delta - 1.).abs() > 0.00001
                && let Some(p) = response.hover_pos()
            {
                self.zoom = (zoom * delta).clamp(0.1, 4.);
                let relative = p - frame.center();
                self.pan = relative - (relative - self.pan) * (self.zoom / zoom);
                zoom = self.zoom;
            }
        }
        if panning && response.dragged() {
            self.pan += response.drag_delta();
            self.drawing = None;
        }
        let k = base * zoom;
        let limit = ((size * k - frame.size()) * 0.5 + Vec2::splat(16.)).max(Vec2::ZERO);
        if response.hovered() && ui.is_enabled() {
            ui.input_mut(|i| {
                if i.modifiers.command {
                    return;
                }
                let mut delta = i.smooth_scroll_delta();
                if i.modifiers.shift || (limit.y == 0. && limit.x > 0.) {
                    delta = vec2(delta.x + delta.y, 0.);
                }
                let next = (self.pan + delta).clamp(-limit, limit);
                if next != self.pan {
                    self.pan = next;
                    i.smooth_scroll_delta = Vec2::ZERO;
                }
            });
        }
        self.pan = self.pan.clamp(-limit, limit);
        let map = Rect::from_center_size(frame.center() + self.pan, size * k)
            .translate(-bounds.min.to_vec2() * k);
        let view = art::View {
            origin: map.min,
            scale: k,
        };
        art.outline(&p, view);
        let rects = b
            .layout
            .visible()
            .map(|cell| (cell, chip(cell, map, k)))
            .collect::<Vec<_>>();
        let hit_at = |pt: Pos2| {
            rects
                .iter()
                .filter(|(c, r)| art.hit(c.id, *r, pt, view))
                .min_by(|a, b| a.1.area().total_cmp(&b.1.area()))
                .map(|(c, _)| *c)
        };
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let hot = response.hover_pos().and_then(hit_at);
        let centering =
            self.center && t.layers[active].kind.has_center() && t.layers[active].pixels.is_some();
        if !centering || ui.input(|i| i.key_pressed(Key::Escape)) {
            self.center = false;
        }
        if centering && !panning {
            if let Some(point) = response.interact_pointer_pos()
                && (response.clicked() || response.dragged())
            {
                let offset = (point - map.min) / k;
                t.layers[active].motion.center = std::array::from_fn(|i| {
                    (offset[i] * 1000. / rect.size()[i])
                        .round()
                        .clamp(0., 1000.) as u16
                });
            }
            if response.clicked() || response.drag_stopped() {
                self.center = false;
            }
        }
        let enabled = ui.is_enabled() && !panning && !centering;
        let fill = |c: &Cell| {
            if b.pixels {
                bucket(c, b.layout)
            } else {
                b.layout
                    .visible()
                    .filter(|p| zone(c, &b.zones) == zone(p, &b.zones))
                    .map(|v| v.id)
                    .collect()
            }
        };
        let mut hover = Set::new();
        if enabled && let Some(c) = hot {
            if self.tool == Tool::Bucket || !b.pixels {
                hover = fill(c)
            } else {
                hover.insert(c.id);
            }
        }
        if response.hovered() || response.dragged() {
            ui.ctx().set_cursor_icon(if panning {
                if response.dragged() {
                    CursorIcon::Grabbing
                } else {
                    CursorIcon::Grab
                }
            } else {
                CursorIcon::Crosshair
            });
        }
        let start = response.drag_started_by(PointerButton::Primary)
            || response.clicked_by(PointerButton::Primary);
        let layer = &mut t.layers[active];
        // Select changes only what is selected. The other tools change the
        // effect.
        let select = self.tool == Tool::Select;
        if enabled
            && start
            && let Some(origin) = ui.input(|i| i.pointer.press_origin()).or(pointer)
        {
            let op = if self.tool == Tool::Clear {
                Op::Remove
            } else {
                Op::from(ui.input(|i| i.modifiers), self.tool == Tool::Pen)
            };
            let initial = if select {
                b.picked(&self.picks)
            } else if op == Op::Remove {
                b.selection(layer)
            } else {
                b.initial(layer)
            };
            self.drawing = Some(StrokeState {
                origin,
                last: origin,
                initial,
                hits: Set::new(),
                op,
            });
        }
        if enabled
            && let Some(stroke) = &mut self.drawing
            && let Some(pt) = pointer
        {
            match self.tool {
                Tool::Select => {
                    let marquee = Rect::from_two_pos(stroke.origin, pt);
                    stroke.hits = if marquee.size().length() < 3. {
                        hit_at(pt).map(|c| Set::from([c.id])).unwrap_or_default()
                    } else {
                        p.rect_filled(marquee, 0, Color32::from_rgba_unmultiplied(68, 215, 44, 40));
                        p.rect_stroke(marquee, 0, Stroke::new(1., accent()), StrokeKind::Inside);
                        rects
                            .iter()
                            .filter(|(_, r)| r.intersects(marquee))
                            .map(|(c, _)| c.id)
                            .collect()
                    };
                }
                Tool::Pen | Tool::Clear => {
                    let steps = ((pt - stroke.last).length() / 2.).ceil().clamp(1., 2048.) as usize;
                    for i in 0..=steps {
                        if let Some(cell) = hit_at(stroke.last.lerp(pt, i as f32 / steps as f32)) {
                            stroke.hits.insert(cell.id);
                        }
                    }
                }
                Tool::Bucket => {
                    if let Some(c) = hit_at(pt) {
                        stroke.hits = fill(c);
                    }
                }
                Tool::Move => {}
            }
            stroke.last = pt;
            if select {
                self.picks = b.pick(stroke.op.apply(&stroke.initial, &stroke.hits));
            } else if !stroke.hits.is_empty() {
                name_devices(layer, b.target, zones);
                b.set(layer, stroke.op.apply(&stroke.initial, &stroke.hits));
            }
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.drawing = None;
        }
        // The other tools show what the effect covers instead.
        let (selected, explicit) = if select {
            (b.picked(&self.picks), true)
        } else {
            (
                b.selection(layer),
                layer.selection_cleared()
                    || layer.pixels.is_some()
                    || !layer.mask.is_empty()
                    || !layer.parts.is_empty(),
            )
        };
        // An effect from the list lands on the selected lights, or on the whole
        // device.
        let mut onto_picks = false;
        if response.dnd_hover_payload::<Kind>().is_some() {
            onto_picks = pointer
                .and_then(hit_at)
                .is_some_and(|c| b.picked(&self.picks).contains(&c.id));
            if !onto_picks {
                p.rect_stroke(frame, 2, Stroke::new(2., accent()), StrokeKind::Inside);
            }
            if let Some(kind) = response.dnd_release_payload::<Kind>() {
                let cover = match &self.picks {
                    Some(picks) if onto_picks => picks.cover().clone(),
                    _ => b
                        .pick(b.layout.all())
                        .map_or_else(|| whole_device(Some(b.target)), |all| all.cover),
                };
                self.dropped = Some((*kind, cover));
            }
        }
        let scene = t.selected(b.target);
        let next = hot
            .filter(|_| enabled && scene.reactive())
            .map(|c| (b.target, c.id));
        if self.hover_key != next {
            self.hover_key = next;
            if let Some((target, id)) = next {
                self.pulse = Some((
                    target,
                    id,
                    Instant::now(),
                    crate::studio::Press::random_color(),
                ));
            }
        }
        let pulse = self.pulse.and_then(|(target, id, start, color)| {
            let age = start.elapsed().as_millis();
            if target != b.target || age >= 2000 || !scene.reactive() {
                return None;
            }
            ui.ctx().request_repaint_after(Duration::from_millis(25));
            Some((
                id,
                crate::studio::Press {
                    age_ms: age as u32,
                    color,
                },
            ))
        });
        for (c, r) in rects {
            if !r.intersects(frame) {
                continue;
            }
            let press = pulse.filter(|(id, _)| *id == c.id).map(|(_, p)| p);
            let color = swatch(b.color(&scene, c, ms, battery, press).unwrap_or_default())
                .gamma_multiply(0.4 + scene.level as f32 * 0.006);
            let active = hover.contains(&c.id);
            let border = if active {
                Stroke::new(2., Color32::WHITE)
            } else if onto_picks && selected.contains(&c.id) {
                Stroke::new(2.5, accent())
            } else if explicit && selected.contains(&c.id) {
                Stroke::new(1., accent())
            } else {
                Stroke::NONE
            };
            if !art.draw(&p, c.id, view, color, border) {
                p.rect_filled(r, 2, color);
                if border != Stroke::NONE {
                    p.rect_stroke(r, 2, border, StrokeKind::Inside);
                }
            }
            if r.height() > 12.
                && let Some(key) = c.key
            {
                let name = crate::bindings::key_name(key);
                let short = match key {
                    41 => "Esc",
                    42 => "Bk",
                    43 => "Tab",
                    40 | 88 => "Ent",
                    44 => "—",
                    57 => "Caps",
                    70 => "Prt",
                    71 => "Scr",
                    72 => "Pau",
                    73 => "Ins",
                    74 => "Hm",
                    75 => "Pg↑",
                    76 => "Del",
                    77 => "End",
                    78 => "Pg↓",
                    79 => "→",
                    80 => "←",
                    81 => "↓",
                    82 => "↑",
                    83 => "Num",
                    84..=99 => name.strip_prefix("Pad ").unwrap_or(name),
                    224 | 228 => "Ctrl",
                    225 | 229 => "Sh",
                    226 | 230 => "Alt",
                    227 | 231 => "OS",
                    101 => "App",
                    _ => name,
                };
                let mut font = FontId::proportional((r.height() * 0.43).clamp(9., 14.));
                let fits = |s: &str, f: &FontId| {
                    p.layout_no_wrap(s.into(), f.clone(), Color32::WHITE)
                        .size()
                        .x
                        <= r.width() - 3.
                };
                let label = if fits(name, &font) && !matches!(key,79..=82|89..=98) {
                    name
                } else {
                    short
                };
                if !fits(label, &font) {
                    font.size = 9.;
                }
                if label != "?" && fits(label, &font) {
                    let lum =
                        color.r() as u32 * 299 + color.g() as u32 * 587 + color.b() as u32 * 114;
                    p.text(
                        r.center(),
                        Align2::CENTER_CENTER,
                        label,
                        font,
                        if lum >= 118000 {
                            Color32::BLACK
                        } else {
                            Color32::WHITE
                        },
                    );
                }
            }
        }
        if centering {
            let [x, y] = t.layers[active].motion.center;
            let center =
                map.min + vec2(x as f32 * rect.width(), y as f32 * rect.height()) * (k / 1000.);
            for (width, color) in [(3., Color32::BLACK), (1.5, Color32::WHITE)] {
                let pen = Stroke::new(width, color);
                p.circle_stroke(center, 9., pen);
                p.hline(center.x - 14. ..=center.x + 14., center.y, pen);
                p.vline(center.x, center.y - 14. ..=center.y + 14., pen);
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
            }
        }
        if let Some(c) = hot
            && !centering
        {
            let label = c
                .key
                .map(crate::bindings::key_name)
                .filter(|s| *s != "?")
                .or_else(|| {
                    b.zones
                        .iter()
                        .find(|p| p.0 == zone(c, &b.zones))
                        .map(|p| tr(p.1))
                })
                .unwrap_or("LED");
            response.on_hover_text(trf!(
                "{0} · Row {1}, column {2}",
                label,
                1 + c.id / 256,
                1 + c.id % 256
            ));
        }
        if menu_action == Some(CanvasAction::Clear) && self.picks.is_some() {
            self.clear = true;
        } else if let Some(action) = menu_action {
            self.apply_action(action, t, active, b, zones);
        }
    }
}
/// The effect lights nothing. Test builds of December 2026 named a zone that no
/// device has instead of clearing the selection.
fn dark(l: &Layer) -> bool {
    l.selection_cleared() || l.parts.is_empty() && l.mask == [u8::MAX].into()
}
/// Name the devices of an effect that plays everywhere, so that a change can
/// stay on this one.
fn name_devices(l: &mut Layer, target: Output, zones: &Zones) {
    if l.target.is_some() || !l.parts.is_empty() || l.pixels.is_some() || dark(l) {
        return;
    }
    let parts: BTreeMap<_, _> = zones
        .iter()
        .filter_map(|(&t, zones)| {
            let here: BTreeSet<_> = zones
                .iter()
                .map(|z| z.0)
                .filter(|z| l.mask.is_empty() || l.mask.contains(z))
                .collect();
            (!here.is_empty()).then_some((t, Part::Zones(here)))
        })
        .collect();
    if parts.keys().any(|t| *t != target) {
        l.cover(parts);
    }
}
/// The effect on every device but this one, as one layer for each.
fn elsewhere(l: &Layer, target: Output, zones: &Zones) -> Vec<Layer> {
    if dark(l) {
        return Vec::new();
    }
    let mut targets: Vec<_> = l.targets().collect();
    if targets.is_empty() {
        targets.extend(zones.keys());
    }
    targets
        .into_iter()
        .filter(|t| *t != target)
        .filter_map(|t| {
            let mut l = l.on(t)?.into_owned();
            l.target = Some(t);
            Some(l)
        })
        .collect()
}
impl Editor {
    /// The board the page shell's quick selections act on; `None` when the
    /// active device has no resolvable layout.
    pub(super) fn quick_board<'a>(
        &mut self,
        zones: &'a Zones,
        maps: &'a Maps,
    ) -> Option<Board<'a>> {
        let layer = &self.draft.layers[self.selected];
        let located = self.canvas.locate(layer, zones);
        let target = self.canvas.picked_device().or(located)?;
        if self.canvas.tool == Tool::Move {
            return None;
        }
        self.board_at(target, zones, maps)
    }
    fn board_at<'a>(&self, target: Output, zones: &'a Zones, maps: &'a Maps) -> Option<Board<'a>> {
        let snap = snapshot(&self.canvas, &self.draft, zones, maps, target)?;
        snap.board(snap.id, self.canvas.offline_keys)
    }
    /// Select every light of a device.
    pub(super) fn aim_device(
        &mut self,
        target: Output,
        modifiers: Modifiers,
        zones: &Zones,
        maps: &Maps,
    ) {
        if self.canvas.single_preview && zones.contains_key(&target) {
            self.canvas.focus_target(target);
        }
        self.aim(target, None, Op::from(modifiers, false), zones, maps);
    }
    fn aim(&mut self, target: Output, light: Option<u16>, op: Op, zones: &Zones, maps: &Maps) {
        let picks = &self.canvas.picks;
        let next = match self.board_at(target, zones, maps) {
            Some(b) => {
                let all = b.layout.all();
                let hits = match light.filter(|c| all.contains(c)) {
                    Some(c) => Set::from([c]),
                    None => all,
                };
                b.pick(op.apply(&b.picked(picks), &hits))
            }
            // Without a drawing, the whole device is the only choice.
            None => {
                let on = picks.as_ref().is_some_and(|p| p.target == target);
                (op != Op::Remove && !(on && op == Op::Toggle)).then(|| Picks {
                    target,
                    layout: 0,
                    cells: Set::new(),
                    cover: whole_device(Some(target)),
                })
            }
        };
        self.canvas.tool = Tool::Select;
        self.canvas.picks = next;
    }
    /// An effect dropped on a device plays on all of its lights.
    pub(super) fn place_on(&mut self, kind: Kind, target: Output, zones: &Zones, maps: &Maps) {
        let cover = self
            .board_at(target, zones, maps)
            .and_then(|b| b.pick(b.layout.all()))
            .map_or_else(|| whole_device(Some(target)), |all| all.cover);
        self.place(kind, 0, None, Some(&cover));
    }
    /// Turn the effect off on the selected lights. It keeps playing everywhere
    /// else.
    fn turn_off_here(&mut self, zones: &Zones, maps: &Maps) {
        let Some(picks) = self.canvas.picks.clone() else {
            return;
        };
        let at = self.selected;
        let old = &self.draft.layers[at];
        let Some(here) = old.on(picks.target).filter(|l| !l.selection_cleared()) else {
            return;
        };
        let mut here = here.into_owned();
        match self.board_at(picks.target, zones, maps) {
            Some(b) => {
                if b.selection(&here).is_disjoint(&picks.cells) {
                    return;
                }
                b.remove(&mut here, &picks.cells);
            }
            None => {
                here.target = Some(picks.target);
                here.clear_selection();
            }
        }
        let mut covers = elsewhere(old, picks.target, zones);
        if !here.selection_cleared() || covers.is_empty() {
            covers.insert(0, here);
        }
        self.spread(at, covers, zones);
    }
    /// Play the effect on the selected lights too.
    fn add_here(&mut self, zones: &Zones, maps: &Maps) {
        let Some(picks) = self.canvas.picks.clone() else {
            return;
        };
        let at = self.selected;
        let old = &self.draft.layers[at];
        let mut covers = elsewhere(old, picks.target, zones);
        let lit = old.on(picks.target).filter(|l| !l.selection_cleared());
        let here = match (lit, self.board_at(picks.target, zones, maps)) {
            (Some(l), Some(b)) => {
                let mut l = l.into_owned();
                let cells = b.selection(&l).union(&picks.cells).copied().collect();
                b.set(&mut l, cells);
                l
            }
            _ => {
                let mut l = old.clone();
                picks.apply(&mut l);
                l
            }
        };
        covers.insert(0, here);
        self.spread(at, covers, zones);
    }
    /// Play one layer on exactly these devices, each with its own lights. Every
    /// cover names one device.
    fn spread(&mut self, at: usize, mut covers: Vec<Layer>, zones: &Zones) {
        let parts: Option<BTreeMap<_, _>> = covers
            .iter()
            .map(|l| {
                let target = l.target?;
                let offline = offline_zones(target).unwrap_or_default();
                let zones = zones.get(&target).unwrap_or(&offline);
                Some((target, part(l, zones)?))
            })
            .collect();
        if covers.len() == 1 {
            self.draft.layers[at] = covers.remove(0);
        } else if let Some(parts) = parts {
            self.draft.layers[at].cover(parts);
        } else if self.draft.layers.len() + covers.len() <= 33 {
            // The zones of a device that isn't here may be unknown. Keep it
            // whole on a layer of its own.
            self.draft.layers.splice(at..=at, covers);
        }
    }
    /// Where the effect plays. These buttons are the only way a selection
    /// reaches it.
    pub(super) fn coverage(&mut self, ui: &mut Ui, zones: &Zones, maps: &Maps) {
        self.canvas.locate(&self.draft.layers[self.selected], zones);
        let l = &self.draft.layers[self.selected];
        let several = !l.parts.is_empty();
        let own = l
            .target
            .filter(|_| !several)
            .and_then(|t| self.board_at(t, zones, maps));
        let plain = !several && !l.selection_cleared() && l.mask.is_empty() && l.pixels.is_none();
        let whole = plain && (l.target.is_none() || zones.len() < 2);
        let place = l.target.map_or(tr("Everything"), output_name);
        let text = match &l.pixels {
            _ if dark(l) => tr("Nothing").to_owned(),
            _ if several => l.targets().map(output_name).collect::<Vec<_>>().join(" + "),
            Some(p) if p.cells.len() == 1 => trf!("1 light on {0}", place),
            Some(p) => trf!("{0} lights on {1}", p.cells.len(), place),
            None => place.to_owned(),
        };
        ui.add(Label::new(RichText::new(text).size(14.).color(INK)).truncate());
        let picks = self.canvas.picks.clone();
        let board = picks
            .as_ref()
            .and_then(|p| self.board_at(p.target, zones, maps));
        let (any, every) = match (&picks, &board) {
            (Some(p), Some(b)) => {
                let covered = b.selection(l);
                (!covered.is_disjoint(&p.cells), p.cells.is_subset(&covered))
            }
            (Some(p), None) => {
                let on = l.on(p.target).is_some_and(|l| !l.selection_cleared());
                (on, on)
            }
            _ => (false, false),
        };
        // Preview-only drawings name every light instead of a whole device.
        let drawn = own.filter(|b| b.layout.preview_only());
        let full = drawn
            .as_ref()
            .is_some_and(|b| b.selection(l) == b.layout.all());
        let groups = self.quick_board(zones, maps);
        ui.horizontal_wrapped(|ui| {
            let mut button = |on: bool, label: &str, tip: &str| {
                ui.add_enabled(on, Button::new(label))
                    .on_hover_text(tip)
                    .clicked()
            };
            if button(
                !whole && !full,
                tr("Everything"),
                tr("Play this effect on every light"),
            ) {
                let l = &mut self.draft.layers[self.selected];
                if let Some(b) = &drawn {
                    b.set(l, b.layout.all());
                } else {
                    if several || zones.len() > 1 {
                        l.target = None;
                    }
                    l.select_all();
                }
            }
            if button(
                picks.is_some(),
                tr("Only here"),
                tr("Play this effect on the selected lights only"),
            ) && let Some(picks) = &picks
            {
                picks.apply(&mut self.draft.layers[self.selected]);
            }
            if button(
                picks.is_some() && !every,
                tr("Add here"),
                tr("Play this effect on the selected lights too"),
            ) {
                self.add_here(zones, maps);
            }
            if button(
                any,
                tr("Clear selection"),
                tr("Turn this effect off on the selected lights. Delete or Backspace"),
            ) {
                self.turn_off_here(zones, maps);
            }
            if let Some(b) = groups.filter(|b| b.pixels) {
                b.groups(ui, &mut self.canvas.picks);
            }
        });
    }
    /// Try the selected effect on a device that isn't connected. Connected
    /// devices keep theirs.
    pub(super) fn design_for(&mut self, target: Output, zones: &Zones) {
        let l = &mut self.draft.layers[self.selected];
        let free = zones.is_empty() && l.targets().next().is_none();
        let mut copy = l.clone();
        copy.select_all();
        copy.target = Some(target);
        if free {
            *l = copy;
        } else if self.draft.layers.len() < 32 {
            self.draft.layers.insert(self.selected, copy);
        } else {
            return;
        }
        self.canvas.picks = None;
        self.canvas.fit_all();
    }
    pub(super) fn canvas(&mut self, ui: &mut Ui, zones: &Zones, maps: &Maps, battery: Option<u8>) {
        self.stage(ui, zones, maps, battery);
        if let Some((target, light, op)) = self.canvas.tapped.take() {
            self.aim(target, light, op, zones, maps);
        }
        if std::mem::take(&mut self.canvas.clear) {
            self.turn_off_here(zones, maps);
        }
        if let Some((kind, cover)) = self.canvas.dropped.take() {
            self.place(kind, 0, None, Some(&cover));
        }
    }
    fn stage(&mut self, ui: &mut Ui, zones: &Zones, maps: &Maps, battery: Option<u8>) {
        let c = &mut self.canvas;
        c.input(ui, &mut self.draft, &mut self.selected);
        let target = c.locate(&self.draft.layers[self.selected], zones);
        c.drawn_preview_height = None;
        if target.is_none() && zones.is_empty() {
            let size = vec2(ui.available_width(), c.display_height(ui));
            c.drawn_preview_height = Some(size.y);
            let (frame, _) = ui.allocate_exact_size(size, Sense::hover());
            let p = ui.painter_at(frame);
            p.rect_filled(frame, 8, FLOOR);
            let text = p.layout(
                tr("Connect a device, or use Add device to design without one.").into(),
                FontId::proportional(15.),
                SOFT,
                (frame.width() - 24.).max(1.),
            );
            p.galley(frame.center() - text.size() * 0.5, text, SOFT);
            return;
        }
        let overview = c.overview_visible(zones.len() > 1);
        if c.tool == Tool::Move {
            c.arrange(ui, &mut self.draft, zones, maps);
            return;
        }
        if overview {
            let preview = (self.position, battery);
            c.overview(ui, &self.draft, zones, maps, preview, &self.moments);
            return;
        }
        let Some(target) = target else { return };
        let Some(snap) = snapshot(c, &self.draft, zones, maps, target) else {
            if maps.get(&target).is_none()
                && !zones.contains_key(&target)
                && offline_zones(target).is_some()
            {
                ui.weak(tr("Offline preview"));
            }
            return;
        };
        let mut id = snap.id;
        if snap.live.is_none() && !snap.dedicated {
            ui.horizontal_wrapped(|ui| {
                ui.weak(tr("Offline preview"));
                if snap.available.len() > 1 {
                    ui.add_enabled_ui(snap.saved.is_none(), |ui| {
                        ComboBox::from_id_salt("layout")
                            .selected_text(layout_name(id))
                            .show_ui(ui, |ui| {
                                for &n in &snap.available {
                                    if ui.selectable_value(&mut id, n, layout_name(n)).clicked() {
                                        c.variants.insert(target, n);
                                        c.reset_view();
                                    }
                                }
                            });
                    });
                }
            });
        }
        let Some(ready) = snap.ready(id) else {
            return;
        };
        if ready.map.preview_only() {
            ui.weak(trf!(
                "{0} supports offline preview only in Studio.",
                output_name(target)
            ));
        }
        if ready.per_led
            && let Some(issue) = snap.connected.and_then(|m| m.frames.err())
        {
            ui.horizontal_wrapped(|ui| {
                ui.weak(frame_issue(issue));
                if small(ui, tr("Check lighting again")).clicked() {
                    c.retry_lighting = Some(snap.pid);
                }
                // An unverified connected keyboard can still be edited locally.
                // Keep whole-zone selection until the user chooses preview.
                if snap.saved.is_none() && snap.live.is_some() {
                    let mut offline = c.offline_keys == Some(target);
                    if ui.checkbox(&mut offline, tr("Offline preview")).changed() {
                        c.offline_keys = offline.then_some(target);
                        c.reset_view();
                    }
                }
            });
            if snap.saved.is_some() || c.offline_keys == Some(target) {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    tr("Preview only. Could not verify individual LED control."),
                );
            }
        }
        let pixels = ready.per_led
            && (ready.playable || snap.saved.is_some() || c.offline_keys == Some(target));
        let items = &snap.items;
        if !pixels && items.is_empty() {
            return;
        }
        if snap.saved.is_some()
            && !ready.playable
            && let Some((edition, true)) = snap.live
        {
            let message = trf!(
                "Preview only. This effect uses layout {0}. The device reports {1}.",
                layout_name(id),
                layout_name(edition)
            );
            ui.colored_label(Color32::LIGHT_RED, message);
        }
        if !pixels
            && items.len() > 1
            && !ready
                .map
                .visible()
                .any(|cell| items.iter().any(|p| p.0 == cell.region))
        {
            return;
        }
        let board = Board {
            target,
            id,
            layout: ready.map,
            pixels,
            zones: items.clone(),
            detail: snap.detail(ready.map, c.offline_keys),
        };
        c.view(
            ui,
            &board,
            &mut self.draft,
            self.selected,
            (
                self.moments.get(&target).copied().unwrap_or(self.position),
                battery,
            ),
            zones,
        );
    }
}
