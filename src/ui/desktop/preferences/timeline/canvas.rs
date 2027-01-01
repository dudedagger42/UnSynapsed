//! Every device together on one desk, at its real size. Editing is local to the
//! draft, and the canvas never opens a transport.
use super::desk::{Guides, free_spot, snap, to_canvas, to_desk};
use super::*;
use crate::catalog::scenes;
#[cfg(test)]
use crate::catalog::scenes::FrameIssue;
use crate::studio::Detail;
use crate::studio::layout::{self, Cell, GROUPS, Layout, Part, Selection};
use crate::ui::studio::{StudioMap, frame_issue};
use std::collections::BTreeSet;
use std::sync::{LazyLock, Mutex};

pub(super) type Maps = BTreeMap<Output, StudioMap>;
type Set = BTreeSet<u16>;
/// Lights on each device.
type Picks = BTreeMap<Output, Set>;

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
    "Pan — Space + drag · Zoom — Ctrl + wheel",
    "Select lights — drag or Ctrl-click · Shift-drag adds · Alt-drag removes",
    "Move device — drag its body · Arrow keys nudge it in Arrange",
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
    /// Move whole devices. Lights can't be picked or changed.
    Arrange,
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
    fn combine(self, prior: &Picks, hits: &Picks) -> Picks {
        let none = Set::new();
        prior
            .keys()
            .chain(hits.keys())
            .map(|t| {
                let on = |p: &Picks| p.get(t).unwrap_or(&none).clone();
                (*t, self.apply(&on(prior), &on(hits)))
            })
            .filter(|(_, cells)| !cells.is_empty())
            .collect()
    }
}

struct StrokeState {
    origin: Pos2,
    last: Pos2,
    hits: Picks,
    initial: Picks,
    op: Op,
}
/// A device on the move. Nothing is stored until it is put down.
struct Carry {
    target: Output,
    /// From the middle of the device to the pointer, in canvas points.
    grab: Vec2,
    at: Pos2,
    /// Mice on the mat, and where they are from its middle.
    riders: Vec<(Output, Vec2)>,
    moved: bool,
}
#[derive(Default)]
pub(super) struct Canvas {
    /// The selected lights. Selecting never changes an effect.
    picks: Picks,
    /// A layer that covers exactly these lights.
    cover: Option<Layer>,
    /// The layout each selection was made on.
    editions: BTreeMap<Output, u8>,
    /// Delete or Backspace was pressed for the selection.
    clear: bool,
    /// An effect was dropped here, for these lights. Empty means all of them.
    dropped: Option<(Kind, Picks)>,
    // Preview only the canvas pointer. No keyboard input in the editor.
    pulse: Option<(Output, u16, Instant, Rgb)>,
    hover_key: Option<(Output, u16)>,
    tool: Tool,
    search: String,
    variants: BTreeMap<Output, u8>,
    zoom: f32,
    pan: Vec2,
    fit: Option<(f32, Pos2)>,
    /// What the fit was made for. Moving a device must not move the view.
    framed: (Vec<(Output, u8)>, Vec2),
    /// A double click fits the view to this device alone.
    near: Option<Output>,
    pub(super) center: bool,
    drawing: Option<StrokeState>,
    carry: Option<Carry>,
    /// The device that the arrow keys move.
    focus: Option<Output>,
    /// The desk changed and needs saving.
    pub(super) moved: bool,
    /// An arrow key is still down.
    pub(super) nudging: bool,
    /// Something else had the keyboard in the last frame. Escape leaves a text
    /// field before the canvas can see that it was in use.
    busy: bool,
    /// A drag that began on the empty desk, so it moves the view.
    sweep: bool,
    /// The device under the right-click menu.
    menu_at: Option<Output>,
    /// Add device in the toolbar chose this one.
    pub(super) added: Option<Output>,
    pub(super) rename: bool,
    clipboard: Vec<Layer>,
    pub(super) save: bool,
    pub(super) retry_lighting: Option<u16>,
    pub(super) preview_height: Option<f32>,
    pub(super) drawn_preview_height: Option<f32>,
    offline_keys: Option<Output>,
    /// The canvas has all the height, without a timeline below.
    pub(super) fill: bool,
    notice: String,
    // The Ambient areas have their own page.
    placement: Option<Output>,
    no_names: bool,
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
/// A device without a drawing gets a plain body with one light for each zone.
fn plain(zones: &[(u8, &str)]) -> &'static Layout {
    static DRAWN: LazyLock<Mutex<BTreeMap<Vec<u8>, &'static Layout>>> =
        LazyLock::new(Mutex::default);
    let mut ids = zones.iter().map(|z| z.0).collect::<Vec<_>>();
    if ids.is_empty() {
        ids.push(0);
    }
    let mut drawn = DRAWN.lock().unwrap_or_else(|e| e.into_inner());
    // There are only a few combinations of zones, so they can stay.
    *drawn.entry(ids).or_insert_with_key(|ids| {
        let n = ids.len() as u16;
        let step = 4096 / n;
        &*Box::leak(Box::new(Layout {
            frames: false,
            rows: 1,
            cols: ids.len().min(255) as u8,
            cells: (0..n)
                .zip(ids)
                .map(|(i, &region)| Cell {
                    id: i,
                    region,
                    key: None,
                    groups: 0,
                    bounds: [step / 2 + i * step, 900, (step * 3 / 4).max(1), 260],
                    leds: Vec::new(),
                })
                .collect(),
            size: [4096, 1800],
            outline: art::NONE,
            design_size: 260,
        }))
    })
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
    /// Forget a drag that the page did not see the end of.
    pub(super) fn let_go(&mut self) {
        self.carry = None;
        self.drawing = None;
        self.sweep = false;
    }
    fn select(&mut self, picks: Picks, boards: &[Board<'_>]) {
        self.cover = cover_of(&picks, boards);
        self.picks = picks;
    }
    /// A layer that covers exactly the selected lights.
    pub(super) fn cover(&self) -> Option<&Layer> {
        self.cover.as_ref()
    }
    /// The devices with selected lights.
    pub(super) fn picked_devices(&self) -> impl Iterator<Item = Output> + '_ {
        self.picks.keys().copied()
    }
    /// Lights that are gone can't stay selected.
    fn prune(&mut self, boards: &[Board<'_>]) {
        let before = self.picks.len();
        for b in boards {
            if self
                .editions
                .insert(b.target, b.id)
                .is_some_and(|id| id != b.id)
            {
                self.picks.remove(&b.target);
            }
        }
        self.picks
            .retain(|t, _| boards.iter().any(|b| b.target == *t));
        if self.picks.len() != before {
            self.cover = cover_of(&self.picks, boards);
        }
    }
    fn pick(&mut self, tool: Tool) {
        if self.tool == Tool::Arrange && tool != Tool::Arrange {
            self.fit = None;
        }
        self.tool = tool;
    }
    fn input(&mut self, ui: &mut Ui, t: &mut Timeline, active: &mut usize) {
        self.save = false;
        self.clear = false;
        let typing = std::mem::replace(&mut self.busy, !keys_free(ui));
        if !keys_free(ui) || ui.input(|i| i.pointer.any_down()) {
            return;
        }
        let ctrl = Modifiers::COMMAND;
        let both = ctrl | Modifiers::SHIFT;
        // Holding the key must not remove one layer after another.
        let fresh = ui.input(|i| {
            i.events.iter().any(|e| {
                matches!(
                    e,
                    Event::Key {
                        key: Key::Delete | Key::Backspace,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })
        });
        let key = |m, k| ui.input_mut(|i| i.consume_key(m, k));
        if key(both, Key::F) {
            self.reset_view();
        } else if key(ctrl, Key::F) {
            self.reset_view();
            self.zoom = 1.;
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
        let arranging = self.tool == Tool::Arrange;
        if arranging {
            if key(Modifiers::NONE, Key::Escape) {
                self.pick(Tool::Select);
            }
        } else {
            let delete = key(Modifiers::NONE, Key::Delete);
            let erase = key(Modifiers::NONE, Key::Backspace) || delete;
            if !self.picks.is_empty() {
                self.clear = erase;
                if !typing && !self.center && key(Modifiers::NONE, Key::Escape) {
                    self.picks.clear();
                    self.cover = None;
                }
            } else if erase && fresh && t.layers.len() > 1 {
                t.layers.remove(*active);
                *active = (*active).min(t.layers.len() - 1);
            }
        }
        for (k, tool) in [
            (Key::S, Tool::Select),
            (Key::P, Tool::Pen),
            (Key::B, Tool::Bucket),
            (Key::M, Tool::Arrange),
            (Key::C, Tool::Clear),
        ] {
            if key(Modifiers::NONE, k) {
                self.pick(tool);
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
                if let Some(cover) = &self.cover {
                    l.copy_selection(cover);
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

    /// Without a device under the menu, an action reaches the selection or
    /// nothing.
    fn apply_action(
        &mut self,
        action: CanvasAction,
        t: &mut Timeline,
        active: usize,
        at: Option<Output>,
        boards: &[Board<'_>],
    ) {
        match action {
            CanvasAction::Copy => {
                self.clipboard = vec![t.layers[active].clone()];
                self.notice = "Copied effect".into();
            }
            CanvasAction::Paste => self.paste(t, active, at, false),
            CanvasAction::Move => self.pick(Tool::Arrange),
            CanvasAction::Reset => {
                t.layers[active].reset();
                self.notice = "Reset effect".into();
            }
            CanvasAction::Clear => {
                let hits = if self.picks.is_empty() {
                    boards
                        .iter()
                        .filter(|b| Some(b.target) == at)
                        .map(|b| (b.target, b.layout.all()))
                        .collect()
                } else {
                    self.picks.clone()
                };
                relight(&mut t.layers[active], Op::Remove, &hits, boards);
            }
            CanvasAction::Refresh => self.retry_lighting = at.map(model),
        }
    }

    pub(super) fn reset_view(&mut self) {
        self.zoom = 0.;
        self.fit = None;
        self.near = None;
        self.pan = Vec2::ZERO;
        self.drawing = None;
    }

    /// The Studio was opened for this device.
    pub(super) fn focus_target(&mut self, target: Output) {
        self.focus = Some(target);
        if self.picks.keys().any(|t| *t != target) {
            self.picks.clear();
            self.cover = None;
        }
        self.reset_view();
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
                    ui.selectable_value(&mut next, Some(None), tr("All devices"));
                    for &t in zones.keys() {
                        ui.selectable_value(&mut next, Some(Some(t)), output_name(t));
                    }
                });
        });
        if let Some(target) = next.filter(|_| next != old) {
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

    pub(super) fn tools(&mut self, ui: &mut Ui, layer: &[Output], zones: &Zones) {
        let tools = [
            (
                Tool::Select,
                tr("Select"),
                tr("S · Drag a box across any devices. Shift adds, Alt removes, Ctrl toggles"),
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
                Tool::Arrange,
                tr("Arrange"),
                tr("M · Move devices to match your desk"),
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
                    self.pick(tool);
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
        let zoom = if self.zoom > 0. {
            self.zoom
        } else {
            self.fit.map_or(1., |f| f.0)
        };
        let steps = [0.1, 0.25, 0.5, 0.75, 1., 1.5, 2., 3., 4.];
        for item in order {
            match item {
                0 => self.add_device(ui, layer, zones),
                1 => {
                    if ui.button("−").clicked() {
                        let mut steps = steps.into_iter().rev();
                        self.zoom = steps.find(|&s| s < zoom - 0.001).unwrap_or(0.1);
                    }
                }
                2 => {
                    let text = RichText::new(format!("{:.0}%", zoom * 100.))
                        .size(13.)
                        .color(SOFT);
                    let actual = ui
                        .add(Label::new(text).sense(Sense::click()))
                        .on_hover_text(shortcut_label(tr("Actual size · Ctrl + F")));
                    if actual.clicked() {
                        self.reset_view();
                        self.zoom = 1.;
                    }
                }
                3 => {
                    if ui.button("+").clicked() {
                        let mut steps = steps.into_iter();
                        self.zoom = steps.find(|&s| s > zoom + 0.001).unwrap_or(4.);
                    }
                }
                _ => {
                    if ui
                        .button(tr("Fit"))
                        .on_hover_text(shortcut_label(tr("Fit to canvas · Ctrl + Shift + F")))
                        .clicked()
                    {
                        self.reset_view();
                    }
                }
            }
        }
    }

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

    /// This device as the canvas draws it, without a place on the desk yet.
    fn board<'a>(
        &self,
        t: &Timeline,
        target: Output,
        zones: &'a Zones,
        maps: &'a Maps,
    ) -> Board<'a> {
        let dedicated = matches!(target, Output::Mouse | Output::Dock);
        let pid = model(target);
        let saved = saved_layout(t, target);
        let connected = maps.get(&target);
        let away = connected.is_none() && !zones.contains_key(&target);
        let live = connected.and_then(|m| m.id.map(|id| (id, m.frames.is_ok())));
        let available = layout::design::variants(pid)
            .filter(|(_, m)| m.individual_lights())
            .map(|p| p.0)
            .collect::<Vec<_>>();
        let id = saved
            .or(live.map(|x| x.0))
            .or_else(|| self.variants.get(&target).copied())
            .or_else(|| available.first().copied())
            .or_else(|| dedicated.then_some(0))
            .or_else(|| offline_zone_layout(pid))
            .unwrap_or(0);
        let mut items = match (zones.get(&target), target) {
            (Some(items), _) => items.clone(),
            (None, Output::Mouse) => crate::model::route(pid).model.zones.to_vec(),
            (None, Output::Dock) => vec![(crate::model::DOCK_ZONE, "Dock")],
            _ => offline_zones(target)
                .filter(|_| connected.is_none())
                .unwrap_or_default(),
        };
        let map = connected
            .and_then(|m| m.ports.as_ref().filter(|_| m.id == Some(id)))
            .or_else(|| layout::design::find(pid, id));
        let per_led = map.is_some_and(Layout::individual_lights) && !dedicated;
        // Regional editions can share one map of lights.
        let playable =
            live.is_none_or(|(edition, frames)| frames && layout::same_frame_map(pid, id, edition));
        let offline = self.offline_keys == Some(target);
        let pixels = per_led && (playable || saved.is_some() || offline);
        // Some zones have no place in the drawing. Don't guess one.
        let fits = |m: &&Layout| {
            pixels
                || items.len() < 2
                || m.visible()
                    .any(|cell| items.iter().any(|p| p.0 == cell.region))
        };
        let layout = map
            .filter(fits)
            .filter(|m| m.visible().next().is_some())
            .unwrap_or_else(|| {
                if items.is_empty() {
                    // Its editions have different zones. Name all of them.
                    let regions = layout::design::variants(pid)
                        .flat_map(|(_, m)| m.visible())
                        .map(|c| c.region)
                        .collect::<BTreeSet<_>>();
                    items = regions.into_iter().map(|id| (id, "Zone")).collect();
                }
                plain(&items)
            });
        let art = art::get(layout.outline);
        let rect = Rect::from_min_size(
            Pos2::ZERO,
            vec2(f32::from(layout.size[0]), f32::from(layout.size[1])),
        );
        Board {
            target,
            id,
            layout,
            pixels,
            zones: items,
            detail: detail(target, layout, connected, away || offline),
            ready: zones.contains_key(&target) && (!pixels || playable),
            away,
            saved: saved.is_some(),
            dedicated,
            per_led,
            playable,
            live,
            issue: connected.and_then(|m| m.frames.err()),
            available,
            art,
            bounds: art.bounds.map_or(rect, |r| r.union(rect)),
            unit: f32::from(layout.design_size.max(1)) / 4096.,
            thin: if art.bounds.is_none() {
                edge_strips(layout)
            } else {
                BTreeMap::new()
            },
            center: Pos2::ZERO,
        }
    }
    /// This device shows more than one color per zone.
    pub(super) fn per_light(
        &self,
        target: Output,
        draft: &Timeline,
        zones: &Zones,
        maps: &Maps,
    ) -> bool {
        self.board(draft, target, zones, maps)
            .per_light(&draft.selected(target))
    }
}
struct Board<'a> {
    target: Output,
    id: u8,
    layout: &'a Layout,
    /// Single lights can be chosen here. Otherwise a zone is the smallest part.
    pixels: bool,
    zones: Vec<(u8, &'static str)>,
    detail: Detail,
    /// Connected, and able to show this lighting.
    ready: bool,
    away: bool,
    /// The lighting already names lights of this layout.
    saved: bool,
    dedicated: bool,
    per_led: bool,
    playable: bool,
    live: Option<(u8, bool)>,
    issue: Option<scenes::FrameIssue>,
    available: Vec<u8>,
    art: &'static art::Art,
    /// Layout units, including any outline that extends past the lights.
    bounds: Rect,
    unit: f32,
    /// Lights along the edge whose saved box is much larger than the light.
    thin: BTreeMap<u16, Vec<Rect>>,
    /// Middle of the device in canvas points at 100%.
    center: Pos2,
}
/// A mat without contours names the whole corner of its light strip as one
/// box. Follow the edge instead, as thin as the rest of the strip.
fn edge_strips(layout: &Layout) -> BTreeMap<u16, Vec<Rect>> {
    let mut strips = BTreeMap::new();
    if layout.visible().any(|c| c.key.is_some()) {
        return strips;
    }
    let sides = layout.visible().map(|c| c.bounds[2].min(c.bounds[3]));
    let thick = f32::from(sides.min().unwrap_or(0));
    let [w, h] = layout.size.map(f32::from);
    for cell in layout.visible() {
        let [x, y, cw, ch] = cell.bounds.map(f32::from);
        if cw.min(ch) <= thick * 1.5 {
            continue;
        }
        let r = Rect::from_center_size(pos2(x, y), vec2(cw, ch));
        let near = thick * 0.75;
        let mut edges = Vec::new();
        if r.top() <= near {
            edges.push(r.with_max_y(r.top() + thick));
        }
        if r.bottom() >= h - near {
            edges.push(r.with_min_y(r.bottom() - thick));
        }
        if r.left() <= near {
            edges.push(r.with_max_x(r.left() + thick));
        }
        if r.right() >= w - near {
            edges.push(r.with_min_x(r.right() - thick));
        }
        // A light that reaches most edges is a panel, not a strip.
        if matches!(edges.len(), 1 | 2) {
            strips.insert(cell.id, edges);
        }
    }
    strips
}
impl Board<'_> {
    fn size(&self) -> Vec2 {
        self.bounds.size() * self.unit
    }
    fn in_zones(&self, zones: &BTreeSet<u8>) -> Set {
        self.layout
            .visible()
            .filter(|c| zones.contains(&zone(c, &self.zones)))
            .map(|c| c.id)
            .collect()
    }
    fn zones_of(&self, cells: &Set) -> BTreeSet<u8> {
        self.layout
            .visible()
            .filter(|c| cells.contains(&c.id))
            .map(|c| zone(c, &self.zones))
            .collect()
    }
    /// A device without individual lights is painted a whole zone at a time.
    fn whole_zones(&self, cells: Set) -> Set {
        if self.pixels {
            cells
        } else {
            self.in_zones(&self.zones_of(&cells))
        }
    }
    fn fill(&self, c: &Cell) -> Set {
        if self.pixels {
            bucket(c, self.layout)
        } else {
            self.whole_zones([c.id].into())
        }
    }
    /// A preview-only drawing of a device that isn't here always names its
    /// lights, because nothing else tells which edition they belong to.
    fn is_whole(&self, cells: &Set) -> bool {
        let unnamed = self.layout.preview_only() && self.zones.is_empty();
        !unnamed && *cells == self.layout.all()
    }
    /// The lights that the layer covers here.
    fn selection(&self, l: &Layer) -> Set {
        let Some(l) = l.on(self.target) else {
            return Set::new();
        };
        if dark(&l) {
            Set::new()
        } else if let Some(p) = &l.pixels {
            p.cells.clone()
        } else if l.mask.is_empty() {
            self.layout.all()
        } else {
            self.in_zones(&l.mask)
        }
    }
    fn part(&self, cells: &Set) -> Part {
        let whole = self.is_whole(cells) && !self.zones.is_empty();
        if whole {
            Part::Zones(self.zones.iter().map(|z| z.0).collect())
        } else if self.pixels {
            Part::Lights(Selection {
                layout: self.id,
                cells: cells.clone(),
            })
        } else {
            Part::Zones(self.zones_of(cells))
        }
    }
    fn view(&self, origin: Pos2, zoom: f32) -> art::View {
        let scale = self.unit * zoom;
        art::View {
            origin: origin + self.center.to_vec2() * zoom - self.bounds.center().to_vec2() * scale,
            scale,
        }
    }
    /// Where a light shines. Usually one rectangle, or its contour's bounds.
    fn rects(&self, cell: &Cell, v: art::View) -> Vec<Rect> {
        match self.thin.get(&cell.id) {
            Some(strips) => strips.iter().map(|r| v.rect(*r)).collect(),
            None => vec![chip(cell, v)],
        }
    }
    fn light_at(&self, at: Pos2, v: art::View) -> Option<&Cell> {
        self.layout
            .visible()
            .map(|cell| (cell, chip(cell, v)))
            .filter(|(cell, r)| match self.thin.get(&cell.id) {
                Some(strips) => strips.iter().any(|s| v.rect(*s).expand(3.).contains(at)),
                None => self.art.hit(cell.id, *r, at, v),
            })
            .min_by(|x, y| x.1.area().total_cmp(&y.1.area()))
            .map(|(cell, _)| cell)
    }
    #[cfg(test)]
    fn color(
        &self,
        t: &Timeline,
        cell: &Cell,
        ms: u32,
        battery: Option<u8>,
        press: Option<crate::studio::Press>,
    ) -> Option<Rgb> {
        self.shade(t, self.per_light(t), cell, (ms, battery), press)
    }
    /// The color that the device shows here. `single` comes from `per_light`.
    fn shade(
        &self,
        t: &Timeline,
        single: bool,
        cell: &Cell,
        (ms, battery): (u32, Option<u8>),
        press: Option<crate::studio::Press>,
    ) -> Option<Rgb> {
        let z = zone(cell, &self.zones);
        let peak = preview_level(ms, t.length);
        if single {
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

/// The effect lights nothing. Test builds of December 2026 named a zone that no
/// device has instead of clearing the selection.
fn dark(l: &Layer) -> bool {
    l.selection_cleared() || l.parts.is_empty() && l.mask == [u8::MAX].into()
}
/// Store the simplest form that covers these lights. A whole device is kept as
/// the device, so it stays whole on another keyboard language.
fn assign(l: &mut Layer, picks: &Picks, boards: &[Board<'_>]) {
    let parts = boards
        .iter()
        .filter_map(|b| Some((b, picks.get(&b.target).filter(|c| !c.is_empty())?)))
        .collect::<Vec<_>>();
    if parts.is_empty() {
        l.clear_selection();
        return;
    }
    let all = parts.len() == boards.len() && parts.iter().all(|(b, cells)| b.is_whole(cells));
    if let [(b, cells)] = parts[..]
        && b.is_whole(cells)
    {
        l.select_all();
        l.target = Some(b.target);
    } else if all {
        l.select_all();
        l.target = None;
    } else {
        l.target = None;
        let parts = parts.into_iter();
        l.cover(parts.map(|(b, cells)| (b.target, b.part(cells))).collect());
    }
}
/// A layer that covers exactly these lights. None without any.
fn cover_of(picks: &Picks, boards: &[Board<'_>]) -> Option<Layer> {
    let mut l = Layer::new(Kind::Static, 1);
    assign(&mut l, picks, boards);
    (!l.selection_cleared()).then_some(l)
}
/// Every light the layer covers now.
fn covered(l: &Layer, boards: &[Board<'_>]) -> Picks {
    boards
        .iter()
        .map(|b| (b.target, b.selection(l)))
        .filter(|(_, cells)| !cells.is_empty())
        .collect()
}
/// Change which lights a layer covers. Without any it stays dark, and it keeps
/// playing everywhere else.
fn relight(l: &mut Layer, op: Op, hits: &Picks, boards: &[Board<'_>]) {
    let old = covered(l, boards);
    let next = op.combine(&old, hits);
    if next != old {
        assign(l, &next, boards);
    }
}
fn overlap(a: &Picks, b: &Picks) -> bool {
    a.iter()
        .any(|(t, cells)| b.get(t).is_some_and(|other| !cells.is_disjoint(other)))
}

fn chip(cell: &Cell, v: art::View) -> Rect {
    let [x, y, w, h] = cell.bounds.map(f32::from);
    Rect::from_center_size(
        v.origin + vec2(x, y) * v.scale,
        vec2((w * v.scale).max(3.), (h * v.scale).max(3.)),
    )
}
/// The full name of a key and a short one for small caps.
fn legend(key: u8) -> (&'static str, &'static str) {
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
    (name, short)
}

/// Largest device in front and the others in rows behind it, like a desk seen
/// from above. Laptops go to the back.
fn arrange(sizes: &[(Vec2, bool)]) -> Vec<Pos2> {
    const GAP: f32 = 46.;
    let mut order = (0..sizes.len()).collect::<Vec<_>>();
    let laptops = sizes.iter().map(|s| s.1).collect::<Vec<_>>();
    let sizes = sizes.iter().map(|s| s.0).collect::<Vec<_>>();
    order.sort_by(|&a, &b| {
        let width = sizes[b].x.total_cmp(&sizes[a].x);
        laptops[a].cmp(&laptops[b]).then(width)
    });
    let area = sizes.iter().map(|s| (s.x + GAP) * (s.y + GAP)).sum::<f32>();
    let widest = sizes.iter().map(|s| s.x).fold(0., f32::max);
    let limit = (area * 1.9).sqrt().max(widest);
    let mut rows: Vec<(f32, Vec<usize>)> = Vec::new();
    for i in order {
        let w = sizes[i].x;
        if let Some(row) = rows.iter_mut().find(|r| r.0 + GAP + w <= limit) {
            row.0 += GAP + w;
            row.1.push(i);
        } else {
            rows.push((w, vec![i]));
        }
    }
    let mut out = vec![Pos2::ZERO; sizes.len()];
    let mut bottom = 0.;
    for (width, items) in rows {
        let height = items.iter().map(|&i| sizes[i].y).fold(0., f32::max);
        let mut x = -width * 0.5;
        for i in items {
            out[i] = pos2(x + sizes[i].x * 0.5, bottom - height * 0.5);
            x += sizes[i].x + GAP;
        }
        bottom -= height + GAP;
    }
    let middle = (bottom + GAP) * 0.5;
    for p in &mut out {
        p.y -= middle;
    }
    out
}
fn body(b: &Board<'_>) -> Rect {
    Rect::from_center_size(b.center, b.size())
}
fn family(t: Output) -> &'static str {
    if t == Output::Mouse {
        return "Mouse";
    }
    let product = crate::catalog::PRODUCTS.get(&model(t));
    product.map_or("", |p| p.family)
}
/// The mice that lie on this device, if it is a mat. They move with it.
fn riders(boards: &[Board<'_>], mat: usize) -> Vec<usize> {
    if family(boards[mat].target) != "Mouse mat" {
        return Vec::new();
    }
    let area = body(&boards[mat]);
    let on = |b: &Board<'_>| family(b.target) == "Mouse" && area.contains(b.center);
    (0..boards.len()).filter(|&i| on(&boards[i])).collect()
}

/// Where the devices are on screen right now.
#[derive(Clone, Copy)]
struct Scene<'s, 'a> {
    boards: &'s [Board<'a>],
    /// From the back to the front.
    order: &'s [usize],
    origin: Pos2,
    zoom: f32,
}
impl<'s, 'a> Scene<'s, 'a> {
    fn on_screen(self, i: usize) -> Rect {
        let r = body(&self.boards[i]);
        Rect::from_min_max(
            self.origin + r.min.to_vec2() * self.zoom,
            self.origin + r.max.to_vec2() * self.zoom,
        )
    }
    /// The device in front here. The space around it counts when `near`.
    fn under(self, at: Pos2, near: f32) -> Option<usize> {
        let mut top = self.order.iter().rev().copied();
        top.find(|&i| self.on_screen(i).contains(at)).or_else(|| {
            let mut top = self.order.iter().rev().copied();
            top.find(|&i| self.on_screen(i).expand(near).contains(at))
        })
    }
    /// The light here. A device hides what lies beneath it.
    fn light(self, at: Pos2) -> Option<(&'s Board<'a>, &'s Cell)> {
        for &i in self.order.iter().rev() {
            let b = &self.boards[i];
            if let Some(cell) = b.light_at(at, b.view(self.origin, self.zoom)) {
                return Some((b, cell));
            }
            if self.on_screen(i).contains(at) {
                return None;
            }
        }
        None
    }
}

impl Editor {
    /// Everything connected and everything the draft names, each in its place.
    fn boards<'a>(&self, zones: &'a Zones, maps: &'a Maps) -> Vec<Board<'a>> {
        let mut targets = zones.keys().copied().collect::<BTreeSet<_>>();
        targets.extend(self.draft.layers.iter().flat_map(Layer::targets));
        let mut boards = targets
            .into_iter()
            .map(|t| self.canvas.board(&self.draft, t, zones, maps))
            .collect::<Vec<_>>();
        let mut placed = Vec::new();
        for b in &mut boards {
            if let Some(&at) = self.desk.get(&b.target) {
                b.center = to_canvas(at);
                placed.push(body(b));
            }
        }
        if placed.is_empty() {
            let sizes = boards
                .iter()
                .map(|b| (b.size(), family(b.target) == "Laptop"))
                .collect::<Vec<_>>();
            for (b, at) in boards.iter_mut().zip(arrange(&sizes)) {
                b.center = at;
            }
        } else {
            for b in &mut boards {
                if !self.desk.contains_key(&b.target) {
                    b.center = free_spot(b.size(), &placed);
                    placed.push(body(b));
                }
            }
        }
        boards
    }
    /// The effect flows across the saved desk, not an arrangement of its own.
    fn follows_desk(&self) -> bool {
        let t = &self.draft;
        !t.positions.is_empty() && t.positions == desk::travel(&self.desk, &t.extents)
    }
    fn follow_desk(&mut self) {
        let t = &mut self.draft;
        // An Ambient area needs a place.
        t.extents.retain(|target, _| self.desk.contains_key(target));
        t.positions = desk::travel(&self.desk, &t.extents);
    }
    /// Keep what is on screen as the desk. Unplugged devices keep their place,
    /// and lighting with its own arrangement keeps that.
    fn keep_desk(&mut self, boards: &[Board<'_>]) {
        let first = self.desk.is_empty() && self.loaded.is_none();
        let follows = self.follows_desk() || first && self.draft.positions.is_empty();
        self.desk
            .extend(boards.iter().map(|b| (b.target, to_desk(b.center))));
        if follows {
            self.follow_desk();
        }
        self.canvas.moved = true;
    }
    /// Let a moving effect travel from one device to the next.
    pub(super) fn flow(&mut self, ui: &mut Ui, zones: &Zones, maps: &Maps) {
        let boards = self.boards(zones, maps);
        if boards.len() < 2 {
            return;
        }
        let mut on = !self.draft.positions.is_empty();
        if ui
            .checkbox(&mut on, tr("Flow across devices"))
            .on_hover_text(tr(
                "The effect travels from one device to the next, using your desk layout.",
            ))
            .changed()
        {
            if on {
                self.keep_desk(&boards);
                self.follow_desk();
            } else {
                // The Ambient areas are part of the same arrangement.
                self.draft.positions.clear();
                self.draft.extents.clear();
            }
        } else if on
            && !self.desk.is_empty()
            && !self.follows_desk()
            && ui
                .button(tr("Use my desk"))
                .on_hover_text(tr(
                    "This lighting has its own arrangement. Use yours instead.",
                ))
                .clicked()
        {
            self.follow_desk();
        }
    }
    /// Select every light of a device.
    pub(super) fn aim_device(
        &mut self,
        target: Output,
        modifiers: Modifiers,
        zones: &Zones,
        maps: &Maps,
    ) {
        let boards = self.boards(zones, maps);
        if let Some(b) = boards.iter().find(|b| b.target == target) {
            let hits = [(target, b.layout.all())].into();
            let c = &mut self.canvas;
            let next = Op::from(modifiers, false).combine(&c.picks, &hits);
            c.pick(Tool::Select);
            c.select(next, &boards);
        }
    }
    /// An effect dropped on a device plays on all of its lights.
    pub(super) fn place_on(&mut self, kind: Kind, target: Output, zones: &Zones, maps: &Maps) {
        let boards = self.boards(zones, maps);
        let picks = boards
            .iter()
            .filter(|b| b.target == target)
            .map(|b| (target, b.layout.all()))
            .collect();
        let cover = cover_of(&picks, &boards);
        self.place(kind, 0, None, cover.as_ref());
    }
    /// Where the effect plays. These buttons are the only way a selection
    /// reaches it.
    pub(super) fn coverage(&mut self, ui: &mut Ui, zones: &Zones, maps: &Maps) {
        let boards = self.boards(zones, maps);
        self.canvas.prune(&boards);
        let l = &self.draft.layers[self.selected];
        let several = !l.parts.is_empty();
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
        let all = covered(l, &boards);
        let hits = self.canvas.picks.clone();
        let new = Op::Add.combine(&all, &hits) != all;
        // Preview-only drawings name every light instead of a whole device.
        let drawn = boards
            .iter()
            .find(|b| !several && l.target == Some(b.target) && b.layout.preview_only());
        let full = drawn.is_some_and(|b| b.selection(l) == b.layout.all());
        let mut change = None;
        let mut every = false;
        ui.horizontal_wrapped(|ui| {
            let mut button = |on: bool, label: &str, tip: &str| {
                ui.add_enabled(on, Button::new(label))
                    .on_hover_text(tip)
                    .clicked()
            };
            every = button(
                !whole && !full,
                tr("Everything"),
                tr("Play this effect on every light"),
            );
            for (on, label, tip, op) in [
                (
                    !hits.is_empty(),
                    tr("Only here"),
                    tr("Play this effect on the selected lights only"),
                    Op::Set,
                ),
                (
                    new,
                    tr("Add here"),
                    tr("Play this effect on the selected lights too"),
                    Op::Add,
                ),
                (
                    overlap(&all, &hits),
                    tr("Clear selection"),
                    tr("Turn this effect off on the selected lights. Delete or Backspace"),
                    Op::Remove,
                ),
            ] {
                if button(on, label, tip) {
                    change = Some(op);
                }
            }
            self.canvas.groups(ui, &boards);
        });
        let layer = &mut self.draft.layers[self.selected];
        if every {
            if let Some(b) = drawn {
                relight(
                    layer,
                    Op::Set,
                    &[(b.target, b.layout.all())].into(),
                    &boards,
                );
            } else {
                if several || zones.len() > 1 {
                    layer.target = None;
                }
                layer.select_all();
            }
        }
        match change {
            // The same lights can also be a whole device now.
            Some(Op::Set) => assign(layer, &hits, &boards),
            Some(op) => relight(layer, op, &hits, &boards),
            None => (),
        }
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
        self.canvas.picks.clear();
        self.canvas.cover = None;
        self.canvas.reset_view();
    }
    pub(super) fn canvas(&mut self, ui: &mut Ui, zones: &Zones, maps: &Maps, battery: Option<u8>) {
        self.canvas.input(ui, &mut self.draft, &mut self.selected);
        let mut boards = self.boards(zones, maps);
        self.canvas.prune(&boards);
        if std::mem::take(&mut self.canvas.clear) {
            let layer = &mut self.draft.layers[self.selected];
            relight(layer, Op::Remove, &self.canvas.picks, &boards);
        }
        self.nudge(ui, &mut boards);
        let size = vec2(ui.available_width(), self.canvas.display_height(ui));
        self.canvas.drawn_preview_height = Some(size.y);
        let (frame, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let p = ui.painter_at(frame);
        p.rect_filled(frame, 8, FLOOR);
        if boards.is_empty() {
            self.canvas.let_go();
            let text = p.layout(
                tr("Connect a device, or use Add device to design without one.").into(),
                FontId::proportional(15.),
                SOFT,
                (frame.width() - 24.).max(1.),
            );
            p.galley(frame.center() - text.size() * 0.5, text, SOFT);
            return;
        }
        if self.stage(ui, &p, response, &mut boards, battery) {
            self.keep_desk(&boards);
        }
        if let Some((kind, on)) = self.canvas.dropped.take() {
            let cover = cover_of(&on, &boards);
            self.place(kind, 0, None, cover.as_ref());
        }
        self.notes(ui, frame, &boards);
    }
    fn nudge(&mut self, ui: &mut Ui, boards: &mut [Board<'_>]) {
        let c = &mut self.canvas;
        const ARROWS: [(Key, Vec2); 4] = [
            (Key::ArrowLeft, vec2(-1., 0.)),
            (Key::ArrowRight, vec2(1., 0.)),
            (Key::ArrowUp, vec2(0., -1.)),
            (Key::ArrowDown, vec2(0., 1.)),
        ];
        let free = c.tool == Tool::Arrange && c.carry.is_none() && keys_free(ui);
        let mut by = Vec2::ZERO;
        if free {
            for (key, step) in ARROWS {
                for (m, size) in [(Modifiers::SHIFT, 10.), (Modifiers::NONE, 1.)] {
                    by += step * size * ui.input_mut(|i| i.count_and_consume_key(m, key)) as f32;
                }
            }
        }
        if by != Vec2::ZERO
            && let Some(i) = boards.iter().position(|b| Some(b.target) == c.focus)
        {
            for n in riders(boards, i).into_iter().chain([i]) {
                boards[n].center += by * desk::SPACING;
            }
            c.nudging = true;
            self.keep_desk(boards);
        }
        let down = ui.input(|i| ARROWS.iter().any(|(key, _)| i.key_down(*key)));
        if !free || !down {
            self.canvas.nudging = false;
        }
    }
    /// What to know about a device that can't show this lighting, and which
    /// layout it is drawn with.
    fn notes(&mut self, ui: &mut Ui, frame: Rect, boards: &[Board<'_>]) {
        let layer = &self.draft.layers[self.selected];
        let named = layer.targets().collect::<BTreeSet<_>>();
        let c = &mut self.canvas;
        // It concerns what is selected, or else a connected device.
        let Some(b) = [0, 1, 2].into_iter().find_map(|turn| {
            boards.iter().find(|b| match turn {
                0 => !b.quiet() && c.picks.contains_key(&b.target),
                1 => !b.quiet() && named.contains(&b.target),
                _ => !b.quiet() && !b.away,
            })
        }) else {
            return;
        };
        let space = Rect::from_min_max(frame.min + vec2(8., 8.), frame.max - vec2(8., 8.));
        let mut ui = child(ui, space, "canvas-notes");
        let plate = Frame::new()
            .fill(Color32::from_black_alpha(170))
            .corner_radius(6)
            .inner_margin(6);
        plate.show(&mut ui, |ui| {
            let mut id = b.id;
            if b.live.is_none() && !b.dedicated {
                ui.horizontal_wrapped(|ui| {
                    ui.weak(tr("Offline preview"));
                    if b.available.len() > 1 {
                        ui.add_enabled_ui(!b.saved, |ui| {
                            ComboBox::from_id_salt("layout")
                                .selected_text(layout_name(id))
                                .show_ui(ui, |ui| {
                                    for &n in &b.available {
                                        if ui.selectable_value(&mut id, n, layout_name(n)).clicked()
                                        {
                                            c.variants.insert(b.target, n);
                                        }
                                    }
                                });
                        });
                    }
                });
            }
            if b.layout.preview_only() {
                ui.weak(trf!(
                    "{0} supports offline preview only in Studio.",
                    output_name(b.target)
                ));
            }
            if b.per_led
                && let Some(issue) = b.issue
            {
                let mut offline = c.offline_keys == Some(b.target);
                ui.horizontal_wrapped(|ui| {
                    ui.weak(frame_issue(issue));
                    if small(ui, tr("Check lighting again")).clicked() {
                        c.retry_lighting = Some(model(b.target));
                    }
                    // An unverified connected keyboard can still be edited
                    // locally. Keep whole-zone selection until the user chooses
                    // preview.
                    if !b.saved
                        && b.live.is_some()
                        && ui.checkbox(&mut offline, tr("Offline preview")).changed()
                    {
                        c.offline_keys = offline.then_some(b.target);
                    }
                });
                if b.saved || offline {
                    ui.colored_label(
                        Color32::LIGHT_RED,
                        tr("Preview only. Could not verify individual LED control."),
                    );
                }
            }
            if b.saved
                && !b.playable
                && let Some((edition, true)) = b.live
            {
                let message = trf!(
                    "Preview only. This effect uses layout {0}. The device reports {1}.",
                    layout_name(b.id),
                    layout_name(edition)
                );
                ui.colored_label(Color32::LIGHT_RED, message);
            }
        });
    }

    /// True when a device was put down in a new place.
    fn stage(
        &mut self,
        ui: &Ui,
        p: &Painter,
        response: Response,
        boards: &mut [Board<'_>],
        battery: Option<u8>,
    ) -> bool {
        let frame = response.rect;
        let active = self.selected;
        let c = &mut self.canvas;
        let t = &mut self.draft;
        let arranging = c.tool == Tool::Arrange;
        // Hold the view still while devices move, and after they are put down.
        let framed = (
            boards.iter().map(|b| (b.target, b.id)).collect::<Vec<_>>(),
            frame.size(),
        );
        if c.fit.is_none() || c.framed != framed {
            c.framed = framed;
            let near = boards.iter().find(|b| Some(b.target) == c.near).map(body);
            let most = if near.is_some() { 4. } else { 1.6 };
            let all =
                near.unwrap_or_else(|| boards.iter().fold(Rect::NOTHING, |r, b| r.union(body(b))));
            let space = (frame.size() - vec2(72., 60.)).max(Vec2::splat(40.));
            let zoom = (space.x / all.width()).min(space.y / all.height());
            c.fit = Some((zoom.clamp(0.1, most), all.center()));
        }
        let (fit, middle) = c.fit.unwrap_or((1., Pos2::ZERO));
        let mut zoom = if c.zoom > 0. { c.zoom } else { fit };
        if response.hovered() && ui.is_enabled() {
            let delta = ui.input(|i| i.zoom_delta());
            if (delta - 1.).abs() > 0.00001
                && let Some(at) = response.hover_pos()
            {
                c.zoom = (zoom * delta).clamp(0.1, 4.);
                let relative = at - frame.center();
                c.pan = relative - (relative - c.pan) * (c.zoom / zoom);
                zoom = c.zoom;
            } else {
                c.pan += ui.input_mut(|i| {
                    let delta = i.smooth_scroll_delta();
                    i.smooth_scroll_delta = Vec2::ZERO;
                    delta
                });
            }
        }
        let space = ui.input(|i| i.key_down(Key::Space)) && keys_free(ui);
        let press = ui.input(|i| i.pointer.press_origin());
        let empty = arranging
            && c.carry.is_none()
            && response.dragged_by(PointerButton::Primary)
            && c.sweep;
        let panning = space || empty || response.dragged_by(PointerButton::Middle);
        if panning && response.dragged() {
            c.pan += response.drag_delta();
            c.drawing = None;
        }
        c.pan = c.pan.clamp(-frame.size(), frame.size());
        let origin = frame.center() + c.pan - middle.to_vec2() * zoom;
        let world = |at: Pos2| ((at - origin) / zoom).to_pos2();
        dots(p, frame, origin, zoom);

        // Small devices lie on top of large ones, and a mouse on everything.
        let mut order = (0..boards.len()).collect::<Vec<_>>();
        order.sort_by(|&a, &b| {
            let area = |i: usize| boards[i].size().x * boards[i].size().y;
            let mouse = |i: usize| family(boards[i].target) == "Mouse";
            let size = area(b).total_cmp(&area(a));
            mouse(a).cmp(&mouse(b)).then(size)
        });
        // Devices are easier to grab with some room around them.
        const REACH: f32 = 8.;
        if !t.layers[active].kind.has_center() || ui.input(|i| i.key_pressed(Key::Escape)) {
            c.center = false;
        }
        let centering = c.center;
        let select = c.tool == Tool::Select;
        // With Select, the body of a device moves it and its lights don't.
        let bare = ui.input(|i| !i.modifiers.any());
        let grabs = !space && !centering && ui.is_enabled() && (arranging || select && bare);
        let mut lift = None;
        let mut outline = None;
        {
            let scene = Scene {
                boards: &*boards,
                order: &order,
                origin,
                zoom,
            };
            let under = |at: Pos2| {
                scene
                    .under(at, REACH)
                    .filter(|_| arranging || scene.light(at).is_none())
            };
            if response.secondary_clicked() {
                let at = response.interact_pointer_pos();
                let i = at.and_then(|at| scene.under(at, REACH));
                c.menu_at = i.map(|i| boards[i].target);
            }
            if grabs && c.drawing.is_none() {
                outline = response.hover_pos().and_then(under);
                if arranging && response.clicked_by(PointerButton::Primary) {
                    c.focus = outline.map(|i| boards[i].target);
                }
                if response.drag_started_by(PointerButton::Primary) {
                    lift = press.and_then(under);
                    c.sweep = arranging && lift.is_none();
                    if c.sweep {
                        c.pan += response.drag_delta();
                    }
                }
            }
            if select && response.double_clicked_by(PointerButton::Primary) && !space {
                let at = response.interact_pointer_pos();
                if let Some(i) = at.and_then(|at| scene.under(at, 0.)) {
                    c.reset_view();
                    c.near = Some(boards[i].target);
                    ui.ctx().request_repaint();
                }
            }
        }
        if let Some(action) = canvas_menu(&response, !c.clipboard.is_empty()) {
            let at = c.menu_at;
            c.apply_action(action, t, active, at, boards);
        }

        if let Some((i, press)) = lift.zip(press) {
            let b = &boards[i];
            c.focus = Some(b.target);
            c.carry = Some(Carry {
                target: b.target,
                grab: world(press) - b.center,
                at: b.center,
                riders: riders(boards, i)
                    .into_iter()
                    .map(|n| (boards[n].target, boards[n].center - b.center))
                    .collect(),
                moved: false,
            });
        }
        let (guides, dropped) = c.move_device(ui, frame, boards, zoom, world);
        if let Some(carry) = &c.carry {
            // What moves is on top, and its riders are above it.
            let rank = |i: usize| {
                let t = boards[i].target;
                if t == carry.target {
                    1
                } else {
                    2 * u8::from(carry.riders.iter().any(|r| r.0 == t))
                }
            };
            order.sort_by_key(|&i| rank(i));
        }
        let boards = &*boards;
        let scene = Scene {
            boards,
            order: &order,
            origin,
            zoom,
        };
        let views = boards
            .iter()
            .map(|b| b.view(origin, zoom))
            .collect::<Vec<_>>();
        let bodies = (0..boards.len())
            .map(|i| scene.on_screen(i))
            .collect::<Vec<_>>();
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let hot = response.hover_pos().and_then(|at| scene.light(at));
        // The middle of the effect belongs to the devices it plays on.
        let plays_on = |l: &Layer, b: &Board<'_>| l.on(b.target).is_some();
        if centering
            && !panning
            && let Some(at) = response.interact_pointer_pos()
            && (response.clicked() || response.dragged())
            && let Some(i) = order.iter().rev().copied().find(|&i| {
                bodies[i].expand(12.).contains(at) && plays_on(&t.layers[active], &boards[i])
            })
        {
            let spot = (at - views[i].origin) / views[i].scale;
            let size = boards[i].layout.size;
            t.layers[active].motion.center = std::array::from_fn(|n| {
                let at = spot[n] * 1000. / f32::from(size[n].max(1));
                at.round().clamp(0., 1000.) as u16
            });
        }
        if centering && (response.clicked() || response.drag_stopped()) {
            c.center = false;
        }
        let enabled = ui.is_enabled() && !arranging && !panning && !centering && c.carry.is_none();
        if response.hovered() || response.dragged() {
            ui.ctx()
                .set_cursor_icon(if panning && !space || c.carry.is_some() {
                    CursorIcon::Grabbing
                } else if space {
                    CursorIcon::Grab
                } else if centering || enabled && !select {
                    CursorIcon::Crosshair
                } else if outline.is_some() {
                    CursorIcon::Grab
                } else {
                    CursorIcon::Default
                });
        }
        let reach = |b: &Board<'_>, cell: &Cell, fill: bool| {
            let cells = if fill {
                b.fill(cell)
            } else {
                b.whole_zones([cell.id].into())
            };
            (b.target, cells)
        };
        let next = hot
            .filter(|(b, _)| enabled && t.selected(b.target).reactive())
            .map(|(b, cell)| (b.target, cell.id));
        if c.hover_key != next {
            c.hover_key = next;
            if let Some((target, id)) = next {
                let color = crate::studio::Press::random_color();
                c.pulse = Some((target, id, Instant::now(), color));
            }
        }
        let pulse = c.pulse.and_then(|(target, id, start, color)| {
            let age_ms = start.elapsed().as_millis() as u32;
            let press = crate::studio::Press { age_ms, color };
            (age_ms < 2000).then_some((target, id, press))
        });
        if pulse.is_none() {
            c.pulse = None;
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(25));
        }
        let hover: Picks = hot
            .filter(|_| enabled)
            .map(|(b, cell)| reach(b, cell, c.tool == Tool::Bucket))
            .into_iter()
            .collect();
        let layer = &mut t.layers[active];
        let clicked = response.clicked_by(PointerButton::Primary);
        let start = response.drag_started_by(PointerButton::Primary) || clicked;
        let from = press.or(pointer).filter(|_| enabled && start);
        // A click beside the lights of a device selects all of them.
        let device = from
            .filter(|_| select && clicked)
            .filter(|&at| scene.light(at).is_none())
            .and_then(|at| scene.under(at, 0.));
        if let Some(i) = device {
            let b = &boards[i];
            let hits = [(b.target, b.layout.all())].into();
            let op = Op::from(ui.input(|i| i.modifiers), false);
            c.focus = Some(b.target);
            c.select(op.combine(&c.picks, &hits), boards);
        } else if let Some(from) = from {
            // The other tools change the effect. Select changes only what is
            // selected.
            let op = if c.tool == Tool::Clear {
                Op::Remove
            } else {
                Op::from(ui.input(|i| i.modifiers), !select)
            };
            let initial = if select {
                c.picks.clone()
            } else {
                covered(layer, boards)
            };
            c.drawing = Some(StrokeState {
                origin: from,
                last: from,
                initial,
                hits: Picks::new(),
                op,
            });
        }
        let mut marquee = None;
        let mut chosen = None;
        if enabled
            && let Some(stroke) = &mut c.drawing
            && let Some(pt) = pointer
        {
            match c.tool {
                Tool::Select => {
                    let area = Rect::from_two_pos(stroke.origin, pt);
                    stroke.hits = if area.size().length() < 3. {
                        let hit = scene.light(pt).map(|(b, cell)| reach(b, cell, false));
                        hit.into_iter().collect()
                    } else {
                        marquee = Some(area);
                        boards
                            .iter()
                            .zip(&views)
                            .map(|(b, &v)| {
                                let inside = |cell: &&Cell| {
                                    b.rects(cell, v).iter().any(|r| r.intersects(area))
                                };
                                let cells = b.layout.visible().filter(inside);
                                (b.target, b.whole_zones(cells.map(|cell| cell.id).collect()))
                            })
                            .filter(|(_, cells)| !cells.is_empty())
                            .collect()
                    };
                }
                Tool::Pen | Tool::Clear => {
                    let steps = ((pt - stroke.last).length() / 2.).ceil().clamp(1., 2048.) as usize;
                    for i in 0..=steps {
                        let at = stroke.last.lerp(pt, i as f32 / steps as f32);
                        if let Some((b, cell)) = scene.light(at) {
                            let (target, cells) = reach(b, cell, false);
                            stroke.hits.entry(target).or_default().extend(cells);
                        }
                    }
                }
                Tool::Bucket => {
                    let hit = scene.light(pt).map(|(b, cell)| reach(b, cell, true));
                    stroke.hits = hit.into_iter().collect();
                }
                Tool::Arrange => {}
            }
            stroke.last = pt;
            let mut prior = stroke.initial.clone();
            if !select && stroke.op == Op::Add {
                // Painting a device that the effect covers completely starts
                // over there. The other devices keep theirs.
                prior.retain(|t, cells| {
                    !stroke.hits.contains_key(t)
                        || boards
                            .iter()
                            .all(|b| b.target != *t || *cells != b.layout.all())
                });
            }
            let next = stroke.op.combine(&prior, &stroke.hits);
            if select {
                chosen = Some(next);
            } else if !stroke.hits.is_empty() {
                assign(layer, &next, boards);
            }
        }
        if let Some(next) = chosen {
            c.select(next, boards);
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            c.drawing = None;
            c.sweep = false;
        }

        // The other tools show what the effect covers instead.
        let explicit = layer.target.is_some()
            || layer.selection_cleared()
            || !layer.mask.is_empty()
            || !layer.parts.is_empty();
        let selected = match c.tool {
            Tool::Pen | Tool::Bucket | Tool::Clear if explicit => covered(layer, boards),
            Tool::Pen | Tool::Bucket | Tool::Clear => Picks::new(),
            _ => c.picks.clone(),
        };
        // An effect from the list lands on the selected lights, on the device
        // under the pointer, or everywhere.
        let mut landing = None;
        if let Some(kind) = response.dnd_hover_payload::<Kind>()
            && let Some(at) = pointer
        {
            let chosen = scene.light(at).is_some_and(|(b, cell)| {
                c.picks
                    .get(&b.target)
                    .is_some_and(|cells| cells.contains(&cell.id))
            });
            let device = scene.under(at, 0.).filter(|_| !chosen);
            let on = if chosen {
                c.picks.clone()
            } else {
                let b = device.map(|i| &boards[i]);
                b.map(|b| (b.target, b.layout.all())).into_iter().collect()
            };
            landing = Some((chosen, device));
            if response.dnd_release_payload::<Kind>().is_some() {
                c.dropped = Some((*kind, on));
            }
        }
        let level = 0.5 + f32::from(t.level) * 0.005;
        let live = boards.iter().any(|b| b.ready);
        for (b, v, body) in order.iter().map(|&i| (&boards[i], views[i], &bodies[i])) {
            if !body.expand(30.).intersects(frame) {
                continue;
            }
            let lighting = t.selected(b.target);
            let single = b.per_light(&lighting);
            // Every device has its own clock while it plays this lighting.
            let ms = self.moments.get(&b.target).copied();
            let ms = ms.unwrap_or(self.position);
            let color = |cell: &Cell| {
                let press = pulse
                    .filter(|p| (p.0, p.1) == (b.target, cell.id))
                    .map(|p| p.2);
                let rgb = b.shade(&lighting, single, cell, (ms, battery), press);
                swatch(
                    rgb.unwrap_or_default()
                        .map(|x| (f32::from(x) * level) as u8),
                )
            };
            let lit = b
                .layout
                .visible()
                .map(|cell| (cell, b.rects(cell, v), color(cell)))
                .collect::<Vec<_>>();
            let marks = selected.get(&b.target);
            let hovers = hover.get(&b.target);
            let fade = if b.ready || !live { 1. } else { 0.45 };
            paint(p, b, v, *body, &lit, fade, |id| {
                if hovers.is_some_and(|h| h.contains(&id)) {
                    Some(Stroke::new(2., Color32::WHITE))
                } else if marks.is_some_and(|m| m.contains(&id)) {
                    Some(if landing.is_some_and(|l| l.0) {
                        Stroke::new(2., accent())
                    } else {
                        Stroke::new(1.4, Color32::from_white_alpha(190))
                    })
                } else {
                    None
                }
            });
        }
        if let Some((chosen, device)) = landing {
            let pen = Stroke::new(2., accent());
            match device {
                Some(i) => {
                    p.rect_stroke(bodies[i].expand(7.), 9, pen, StrokeKind::Outside);
                }
                None if !chosen => {
                    p.rect_stroke(frame, 8, pen, StrokeKind::Inside);
                }
                None => (),
            }
        }
        let carried = c.carry.as_ref().map(|carry| carry.target);
        for (i, b) in boards.iter().enumerate() {
            let ink = if carried == Some(b.target) || arranging && c.focus == Some(b.target) {
                accent()
            } else if outline == Some(i) && carried.is_none() {
                Color32::from_white_alpha(if arranging { 170 } else { 60 })
            } else {
                continue;
            };
            let pen = Stroke::new(1.5, ink);
            p.rect_stroke(bodies[i].expand(7.), 9, pen, StrokeKind::Outside);
        }
        for (axis, guide) in guides.into_iter().enumerate() {
            let Some((at, span)) = guide else { continue };
            let pen = Stroke::new(1., accent());
            let a = origin[axis] + at * zoom;
            let (from, to) = (
                origin[1 - axis] + span.min * zoom - 14.,
                origin[1 - axis] + span.max * zoom + 14.,
            );
            if axis == 0 {
                p.vline(a, from..=to, pen);
            } else {
                p.hline(from..=to, a, pen);
            }
        }
        for (b, body) in boards.iter().zip(&bodies) {
            let place = ui.interact(
                body.intersect(frame),
                ui.id().with(("device", b.target)),
                Sense::hover(),
            );
            place.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Image, true, output_name(b.target))
            });
            if b.ready {
                continue;
            }
            p.text(
                body.center_bottom() + vec2(0., 9.),
                Align2::CENTER_TOP,
                if b.away {
                    tr("Not connected")
                } else {
                    tr("Preview only")
                },
                FontId::proportional(11.),
                look::AMBER,
            );
        }
        if centering {
            let [x, y] = t.layers[active].motion.center.map(f32::from);
            for (b, v) in boards.iter().zip(&views) {
                if !plays_on(&t.layers[active], b) {
                    continue;
                }
                let [w, h] = b.layout.size.map(f32::from);
                let at = v.point(pos2(x * w, y * h) / 1000.);
                for (width, color) in [(3., Color32::BLACK), (1.5, Color32::WHITE)] {
                    let pen = Stroke::new(width, color);
                    p.circle_stroke(at, 9., pen);
                    p.hline(at.x - 14. ..=at.x + 14., at.y, pen);
                    p.vline(at.x, at.y - 14. ..=at.y + 14., pen);
                }
            }
        }
        if let Some(area) = marquee {
            p.rect_filled(area, 3, Color32::from_white_alpha(14));
            p.rect_stroke(
                area,
                3,
                Stroke::new(1., Color32::from_white_alpha(150)),
                StrokeKind::Inside,
            );
        }
        if let Some((b, cell)) = hot.filter(|_| enabled) {
            let label = cell
                .key
                .map(crate::bindings::key_name)
                .filter(|s| *s != "?")
                .or_else(|| {
                    let z = zone(cell, &b.zones);
                    b.zones.iter().find(|p| p.0 == z).map(|p| tr(p.1))
                })
                .unwrap_or("LED");
            response.on_hover_text(trf!(
                "{0} · Row {1}, column {2}",
                label,
                1 + cell.id / 256,
                1 + cell.id % 256
            ));
        } else if let Some(i) = outline.filter(|_| carried.is_none()) {
            response.on_hover_text(output_name(boards[i].target));
        }
        dropped
    }
}
impl Board<'_> {
    /// Nothing to say about this device above the canvas.
    fn quiet(&self) -> bool {
        (self.live.is_some() || self.dedicated)
            && !self.layout.preview_only()
            && !(self.per_led && self.issue.is_some())
            && (!self.saved || self.playable)
    }
}

impl Canvas {
    /// Follow the pointer with the device it holds. True once it is put down
    /// somewhere new.
    fn move_device(
        &mut self,
        ui: &Ui,
        frame: Rect,
        boards: &mut [Board<'_>],
        zoom: f32,
        world: impl Fn(Pos2) -> Pos2,
    ) -> (Guides, bool) {
        const EDGE: f32 = 26.;
        let Some(carry) = &mut self.carry else {
            return Default::default();
        };
        let Some(i) = boards.iter().position(|b| b.target == carry.target) else {
            self.carry = None;
            return Default::default();
        };
        if ui.input(|i| i.key_pressed(Key::Escape)) {
            self.carry = None;
            return Default::default();
        }
        let mut guides = Guides::default();
        let down = ui.input(|i| i.pointer.primary_down());
        if let Some(pointer) = ui.input(|i| i.pointer.interact_pos()) {
            let mut at = world(pointer) - carry.grab;
            if !ui.input(|i| i.modifiers.alt) {
                let others = boards
                    .iter()
                    .filter(|b| {
                        b.target != carry.target && carry.riders.iter().all(|r| r.0 != b.target)
                    })
                    .map(body)
                    .collect::<Vec<_>>();
                let moving = Rect::from_center_size(at, boards[i].size());
                let (by, lines) = snap(moving, &others, 8. / zoom);
                at += by;
                guides = lines;
            }
            carry.moved |= at != carry.at;
            carry.at = at;
            // Near an edge, bring more of the desk into view.
            let pull = |v: f32, r: Rangef| {
                f32::from(u8::from(v < r.min + EDGE)) - f32::from(u8::from(v > r.max - EDGE))
            };
            let pull = vec2(
                pull(pointer.x, frame.x_range()),
                pull(pointer.y, frame.y_range()),
            );
            if down && pull != Vec2::ZERO {
                self.pan += pull * 5.;
                ui.ctx().request_repaint();
            }
        }
        boards[i].center = carry.at;
        for (target, from) in &carry.riders {
            if let Some(b) = boards.iter_mut().find(|b| b.target == *target) {
                b.center = carry.at + *from;
            }
        }
        if down {
            return (guides, false);
        }
        // Only a release puts it down. Losing the pointer doesn't.
        let moved = carry.moved && ui.input(|i| i.pointer.primary_released());
        self.carry = None;
        (Guides::default(), moved)
    }
    /// Select a named group of lights, all of them or the others.
    fn groups(&mut self, ui: &mut Ui, boards: &[Board<'_>]) {
        let boards_with_lights = || boards.iter().filter(|b| b.pixels);
        let bits = boards_with_lights()
            .flat_map(|b| b.layout.visible())
            .fold(0, |bits, c| bits | c.groups);
        if boards_with_lights().next().is_none() {
            return;
        }
        // All, and the others, of the devices that are selected.
        let scope = boards
            .iter()
            .filter(|b| self.picks.is_empty() || self.picks.contains_key(&b.target))
            .map(|b| (b.target, b.layout.all()))
            .collect::<Picks>();
        let count = |p: &Picks| p.values().map(Set::len).sum::<usize>();
        let mut next = None;
        ui.menu_button(tr("Select group"), |ui| {
            ui.weak(trf!("{0} / {1} lights", count(&self.picks), count(&scope)));
            if ui.button(tr("All")).clicked() {
                next = Some(scope.clone());
            }
            if ui.button(tr("Invert")).clicked() {
                next = Some(Op::Remove.combine(&scope, &self.picks));
            }
            ScrollArea::vertical().max_height(360.).show(ui, |ui| {
                for (i, &label) in GROUPS.iter().enumerate() {
                    if bits & (1 << i) == 0 {
                        continue;
                    }
                    let item = ui.button(tr(label));
                    if item.on_hover_text(tr("Shift adds, Alt removes")).clicked() {
                        let hits = boards_with_lights()
                            .map(|b| {
                                let cells = b.layout.visible();
                                let cells = cells.filter(|c| c.groups & (1 << i) != 0);
                                (b.target, cells.map(|c| c.id).collect())
                            })
                            .collect();
                        let op = Op::from(ui.input(|i| i.modifiers), false);
                        next = Some(op.combine(&self.picks, &hits));
                    }
                }
            });
            if next.is_some() {
                ui.close();
            }
        });
        if let Some(next) = next {
            self.select(next, boards);
        }
    }
}

fn dots(p: &Painter, frame: Rect, origin: Pos2, zoom: f32) {
    let mut step = 40. * zoom;
    while step < 26. {
        step *= 2.;
    }
    let first = |min: f32, at: f32| min + (at - min).rem_euclid(step);
    let mut y = first(frame.top(), origin.y);
    while y < frame.bottom() {
        let mut x = first(frame.left(), origin.x);
        while x < frame.right() {
            let dot = Rect::from_center_size(pos2(x, y), Vec2::splat(1.5));
            p.rect_filled(dot, 0, Color32::from_gray(33));
            x += step;
        }
        y += step;
    }
}

fn bright(c: Color32) -> u8 {
    c.r().max(c.g()).max(c.b())
}
fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0., 1.))
}
fn paint(
    p: &Painter,
    b: &Board<'_>,
    v: art::View,
    body: Rect,
    lit: &[(&Cell, Vec<Rect>, Color32)],
    fade: f32,
    mark: impl Fn(u16) -> Option<Stroke>,
) {
    let keyboard = lit.iter().filter(|(c, ..)| c.key.is_some()).count() > 8;
    // Some keys, such as Fn, have no scan code. Strips and logos aren't keys.
    const TRIM: u32 = 0b1100_0000_1111_0000_0000;
    let cap = |c: &Cell| c.key.is_some() || keyboard && c.groups & TRIM == 0 && !b.art.shaped(c.id);
    let scale = v.scale / b.unit;
    let corner =
        |r: f32, low: f32, high: f32| CornerRadius::same((r * scale).clamp(low, high) as u8);
    let glow = |r: Rect, color: Color32, spread: f32| {
        if bright(color) > 10 {
            let shape = epaint::RectShape::filled(
                r.expand(spread * 0.4),
                CornerRadius::same((spread * 0.8).clamp(2., 60.) as u8),
                color.gamma_multiply(0.5 * fade),
            );
            p.add(shape.with_blur_width(spread));
        }
    };
    // Lights around the edge spill onto the desk, so they go under the body.
    for (cell, rects, color) in lit.iter().filter(|(c, ..)| !cap(c)) {
        let spread = (18. * scale).clamp(6., 34.);
        if bright(*color) > 10
            && b.art
                .glow(p, cell.id, v, color.gamma_multiply(fade), spread)
        {
            continue;
        }
        for r in rects {
            glow(*r, *color, spread);
        }
    }
    if !b.art.fill(p, v, Color32::from_gray(21)) {
        p.rect(
            body.expand(if keyboard { 5. * scale } else { 0. }),
            corner(9., 3., 14.),
            Color32::from_gray(20),
            Stroke::new(1., Color32::from_gray(48)),
            StrokeKind::Inside,
        );
    }
    b.art.outline(p, v);
    for (_, rects, color) in lit.iter().filter(|(c, ..)| cap(c)) {
        for r in rects {
            glow(*r, *color, (7. * scale).clamp(3., 14.));
        }
    }
    for (cell, rects, color) in lit {
        let mark = mark(cell.id);
        let color = color.gamma_multiply(fade);
        if !cap(cell) {
            if !b
                .art
                .draw(p, cell.id, v, color, mark.unwrap_or(Stroke::NONE))
            {
                // A corner has two strips. Mark both before filling them, so
                // no line crosses the joint.
                let round = |r: &Rect| (r.width().min(r.height()) * 0.5).min(5. * scale) as u8;
                if let Some(stroke) = mark {
                    for r in rects {
                        p.rect_stroke(*r, round(r), stroke, StrokeKind::Outside);
                    }
                }
                for r in rects {
                    p.rect_filled(*r, round(r), color);
                }
            }
            continue;
        }
        let Some(r) = rects.first() else { continue };
        let cap = r.shrink((1.4 * scale).clamp(0.6, 2.5));
        let round = corner(3.5, 1., 7.);
        p.rect(
            cap,
            round,
            Color32::from_gray(15),
            Stroke::new(
                (1.3 * scale).clamp(0.8, 2.2),
                mix(Color32::from_gray(44), color, 0.85),
            ),
            StrokeKind::Inside,
        );
        // The raised top of the cap sits slightly toward the back.
        let edge = (3. * scale).clamp(1., 6.);
        let top = Rect::from_min_max(
            cap.min + vec2(edge, edge * 0.8),
            cap.max - vec2(edge, edge * 1.6),
        );
        if top.width() > 5. && top.height() > 5. {
            p.rect_filled(top, round, Color32::from_gray(25));
        }
        if let Some(stroke) = mark {
            p.rect_stroke(cap.expand(1.), round, stroke, StrokeKind::Outside);
        }
        let Some(key) = cell.key.filter(|_| cap.height() >= 11.) else {
            continue;
        };
        let ink = if bright(color) < 40 {
            Color32::from_gray(96)
        } else {
            mix(color, Color32::WHITE, 0.38)
        };
        let (name, short) = legend(key);
        let mut font = FontId::proportional((cap.height() * 0.4).clamp(7.5, 15.));
        let fits = |s: &str, f: &FontId| {
            p.layout_no_wrap(s.into(), f.clone(), ink).size().x <= cap.width() - 4.
        };
        let label = if !matches!(key, 79..=82 | 89..=98) && fits(name, &font) {
            name
        } else {
            short
        };
        if !fits(label, &font) {
            font.size = 7.5;
        }
        if label != "?" && fits(label, &font) {
            p.text(top.center(), Align2::CENTER_CENTER, label, font, ink);
        }
    }
}
