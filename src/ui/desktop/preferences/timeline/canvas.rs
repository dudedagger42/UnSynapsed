//! Every device in one scene. Editing is local to the draft, and the canvas
//! never opens a transport.
use super::desk::{Guides, free_spot, snap, to_canvas, to_desk};
use super::*;
use crate::studio::layout::{self, Cell, GROUPS, Layout, Part, Selection};
use std::collections::BTreeSet;

pub(super) type Maps = BTreeMap<Output, (u8, bool, Option<Layout>)>;
type Set = BTreeSet<u16>;
/// Lights chosen on each device. Empty means the effect covers everything.
type Picks = BTreeMap<Output, Set>;

const FLOOR: Color32 = Color32::from_rgb(13, 14, 16);

#[cfg(test)]
mod tests;
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Tool {
    #[default]
    Select,
    Pen,
    Bucket,
    /// Move whole devices. Lights can't be picked or changed.
    Arrange,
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
    moved: bool,
}
#[derive(Default)]
pub(super) struct Canvas {
    // Preview only the canvas pointer. No keyboard input in the editor.
    pulse: Option<(Output, u16, Instant, Rgb)>,
    hover_key: Option<(Output, u16)>,
    tool: Tool,
    /// Devices added by hand to design for hardware that isn't connected.
    pub(super) extra: BTreeSet<Output>,
    search: String,
    variants: BTreeMap<Output, u8>,
    zoom: f32,
    pan: Vec2,
    fit: Option<(f32, Pos2)>,
    /// What the fit was made for. Moving a device must not move the view.
    framed: (Vec<(Output, u8)>, Vec2),
    pub(super) center: bool,
    drawing: Option<StrokeState>,
    carry: Option<Carry>,
    /// The device that the arrow keys move.
    focus: Option<Output>,
    /// The desk changed and needs saving.
    pub(super) moved: bool,
    /// An arrow key is still down.
    pub(super) nudging: bool,
    hinted: bool,
    /// A drag that began on the empty desk, so it moves the view.
    sweep: bool,
    pub(super) rename: bool,
    clipboard: Vec<Layer>,
    pub(super) save: bool,
    notice: String,
}
fn model(t: Output) -> u16 {
    match t {
        Output::Product(id) => id,
        Output::Mouse => crate::model::WIRED,
        Output::Dock => crate::model::DOCK,
    }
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
fn zone(c: &Cell, z: &[(u8, &str)]) -> u8 {
    if z.iter().any(|p| p.0 == c.region) {
        c.region
    } else if z.iter().any(|p| p.0 == 5) {
        5
    } else {
        z.first().map_or(0, |p| p.0)
    }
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
    /// A new draft on the same desk.
    pub(super) fn renew(&mut self) {
        *self = Self {
            extra: std::mem::take(&mut self.extra),
            hinted: self.hinted,
            ..Default::default()
        };
    }
    /// Forget a drag that the page did not see the end of.
    pub(super) fn let_go(&mut self) {
        self.carry = None;
        self.drawing = None;
        self.sweep = false;
    }
    fn pick(&mut self, tool: Tool) {
        if self.tool == Tool::Arrange && tool != Tool::Arrange {
            self.fit = None;
        }
        self.tool = tool;
        self.hinted |= tool == Tool::Arrange;
    }
    fn input(&mut self, ui: &mut Ui, t: &mut Timeline, active: &mut usize) {
        self.save = false;
        if !keys_free(ui) || ui.input(|i| i.pointer.any_down()) {
            return;
        }
        let ctrl = Modifiers::COMMAND;
        let both = ctrl | Modifiers::SHIFT;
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
        if arranging && key(Modifiers::NONE, Key::Escape) {
            self.pick(Tool::Select);
        }
        if !arranging
            && (key(Modifiers::NONE, Key::Delete) || key(Modifiers::NONE, Key::Backspace))
            && t.layers.len() > 1
        {
            t.layers.remove(*active);
            *active = (*active).min(t.layers.len() - 1);
        }
        for (k, tool) in [
            (Key::S, Tool::Select),
            (Key::P, Tool::Pen),
            (Key::B, Tool::Bucket),
            (Key::A, Tool::Arrange),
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
        if (all
            || key(ctrl, Key::V)
            || ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Paste(_)))))
            && !self.clipboard.is_empty()
        {
            let target = &t.layers[*active];
            let count = if all { self.clipboard.len() } else { 1 };
            if t.layers.len() - 1 + count <= 32 {
                let layers = self
                    .clipboard
                    .iter()
                    .take(count)
                    .cloned()
                    .map(|mut l| {
                        l.folder = target.folder.clone();
                        l.target = target.target;
                        l.mask = target.mask.clone();
                        l.pixels = target.pixels.clone();
                        l.parts = target.parts.clone();
                        l.end = l.end.min(t.length);
                        l.start = l.start.min(l.end - 1);
                        l
                    })
                    .collect::<Vec<_>>();
                t.layers.splice(*active..=*active, layers);
                self.notice = "Pasted onto selection".into();
            } else {
                self.notice = "A timeline can contain up to 32 layers.".into();
            }
        }
    }

    pub(super) fn reset_view(&mut self) {
        self.zoom = 0.;
        self.fit = None;
        self.pan = Vec2::ZERO;
        self.drawing = None;
    }
}

struct Board<'a> {
    target: Output,
    id: u8,
    layout: &'a Layout,
    pixels: bool,
    zones: &'a [(u8, &'static str)],
    ready: bool,
    art: &'static art::Art,
    /// Layout units, including any outline that extends past the lights.
    bounds: Rect,
    unit: f32,
    /// Middle of the device in canvas points at 100%.
    center: Pos2,
}
impl Board<'_> {
    fn size(&self) -> Vec2 {
        self.bounds.size() * self.unit
    }
    fn in_zones(&self, zones: &BTreeSet<u8>) -> Set {
        self.layout
            .visible()
            .filter(|c| zones.contains(&zone(c, self.zones)))
            .map(|c| c.id)
            .collect()
    }
    fn zones_of(&self, cells: &Set) -> BTreeSet<u8> {
        self.layout
            .visible()
            .filter(|c| cells.contains(&c.id))
            .map(|c| zone(c, self.zones))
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
    fn part(&self, cells: &Set) -> Part {
        if self.pixels {
            Part::Lights(Selection {
                layout: self.id,
                cells: cells.clone(),
            })
        } else {
            Part::Zones(self.zones_of(cells))
        }
    }
    fn fill(&self, c: &Cell) -> Set {
        if self.pixels {
            bucket(c, self.layout)
        } else {
            self.whole_zones([c.id].into())
        }
    }
    fn view(&self, origin: Pos2, zoom: f32) -> art::View {
        let scale = self.unit * zoom;
        art::View {
            origin: origin + self.center.to_vec2() * zoom - self.bounds.center().to_vec2() * scale,
            scale,
        }
    }
}

/// Lights this layer names explicitly, limited to devices on the canvas.
fn picked(l: &Layer, boards: &[Board<'_>]) -> Picks {
    let mut picks = Picks::new();
    for b in boards {
        let cells = if let Some(part) = l.parts.get(&b.target) {
            match part {
                Part::Lights(s) if s.layout == b.id => s.cells.clone(),
                Part::Lights(_) => continue,
                Part::Zones(z) => b.in_zones(z),
            }
        } else if !l.parts.is_empty() || l.target.is_some_and(|t| t != b.target) {
            continue;
        } else if let Some(s) = &l.pixels {
            if s.layout != b.id {
                continue;
            }
            s.cells.clone()
        } else if !l.mask.is_empty() {
            b.in_zones(&l.mask)
        } else if l.target.is_some() {
            b.layout.all()
        } else {
            continue;
        };
        if !cells.is_empty() {
            picks.insert(b.target, cells);
        }
    }
    picks
}
/// Store the simplest form that covers these lights. A whole device is kept as
/// the device, so it stays whole on another keyboard language.
fn assign(l: &mut Layer, picks: &Picks, boards: &[Board<'_>]) {
    let mut parts = boards
        .iter()
        .filter_map(|b| Some((b, picks.get(&b.target).filter(|c| !c.is_empty())?)))
        .collect::<Vec<_>>();
    if parts.len() == boards.len() && parts.iter().all(|(b, cells)| **cells == b.layout.all()) {
        parts.clear();
    }
    l.target = None;
    l.mask.clear();
    l.pixels = None;
    l.parts.clear();
    if let [(b, cells)] = parts[..] {
        l.target = Some(b.target);
        if *cells != b.layout.all() {
            match b.part(cells) {
                Part::Lights(s) => l.pixels = Some(s),
                Part::Zones(z) => l.mask = z,
            }
        }
    } else {
        let parts = parts.into_iter();
        l.cover(parts.map(|(b, cells)| (b.target, b.part(cells))).collect());
    }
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
    // Names sit between the rows.
    const AISLE: f32 = 92.;
    let mut order = (0..sizes.len()).collect::<Vec<_>>();
    let laptops = sizes.iter().map(|s| s.1).collect::<Vec<_>>();
    let sizes = sizes.iter().map(|s| s.0).collect::<Vec<_>>();
    order.sort_by(|&a, &b| {
        let width = sizes[b].x.total_cmp(&sizes[a].x);
        laptops[a].cmp(&laptops[b]).then(width)
    });
    let area = sizes
        .iter()
        .map(|s| (s.x + GAP) * (s.y + AISLE))
        .sum::<f32>();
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
        bottom -= height + AISLE;
    }
    let middle = (bottom + AISLE) * 0.5;
    for p in &mut out {
        p.y -= middle;
    }
    out
}
fn body(b: &Board<'_>) -> Rect {
    Rect::from_center_size(b.center, b.size())
}

impl Editor {
    /// Everything connected, plus whatever the draft or the user names.
    fn targets(&self, zones: &Zones) -> BTreeSet<Output> {
        let mut all = zones.keys().copied().collect::<BTreeSet<_>>();
        for l in &self.draft.layers {
            all.extend(l.target);
            all.extend(l.parts.keys());
        }
        all.extend(&self.canvas.extra);
        all.retain(|t| layout::variants(model(*t)).next().is_some());
        all
    }
    fn boards<'a>(&self, zones: &'a Zones, maps: &'a Maps) -> Vec<Board<'a>> {
        let mut boards = Vec::new();
        for target in self.targets(zones) {
            let pid = model(target);
            let dedicated = matches!(target, Output::Mouse | Output::Dock);
            let saved = self.draft.layers.iter().find_map(|l| {
                match l.parts.get(&target) {
                    Some(Part::Lights(s)) => Some(s),
                    _ => l.pixels.as_ref().filter(|_| l.target == Some(target)),
                }
                .map(|s| s.layout)
            });
            let live = maps.get(&target).map(|(id, live, _)| (*id, *live));
            let Some(id) = saved
                .or(live.map(|x| x.0))
                .or_else(|| self.canvas.variants.get(&target).copied())
                .or_else(|| {
                    layout::variants(pid)
                        .max_by_key(|(n, m)| (m.frames, std::cmp::Reverse(*n)))
                        .map(|p| p.0)
                })
            else {
                continue;
            };
            let Some(map) = maps
                .get(&target)
                .and_then(|(n, _, m)| m.as_ref().filter(|_| id == *n))
                .or_else(|| layout::find(pid, id))
            else {
                continue;
            };
            let pixels = map.frames
                && !dedicated
                && (live.is_none_or(|v| v == (id, true)) || saved == Some(id));
            let art = art::get(map.outline);
            let rect =
                Rect::from_min_size(Pos2::ZERO, vec2(map.size[0] as f32, map.size[1] as f32));
            boards.push(Board {
                target,
                id,
                layout: map,
                pixels,
                zones: zones
                    .get(&target)
                    .map(|x| x.as_slice())
                    .unwrap_or_else(|| match target {
                        Output::Mouse => crate::model::route(pid).model.zones,
                        Output::Dock => &[(crate::model::DOCK_ZONE, "Dock")],
                        _ => &[],
                    }),
                ready: zones.contains_key(&target) && live.is_none_or(|v| !pixels || v.1),
                art,
                bounds: art.bounds.map_or(rect, |r| r.union(rect)),
                unit: map.design_size.max(1) as f32 / 4096.,
                center: Pos2::ZERO,
            });
        }
        let sizes = boards
            .iter()
            .map(|b| {
                let product = crate::catalog::PRODUCTS.get(&model(b.target));
                (b.size(), product.is_some_and(|p| p.family == "Laptop"))
            })
            .collect::<Vec<_>>();
        // Lighting from elsewhere can bring its own arrangement.
        let own = !self.draft.positions.is_empty() && !self.follows_desk();
        let saved = if own {
            &self.draft.positions
        } else {
            &self.desk
        };
        let mut placed = Vec::new();
        for b in &mut boards {
            if let Some(&at) = saved.get(&b.target) {
                b.center = to_canvas(at);
                placed.push(body(b));
            }
        }
        if placed.is_empty() {
            for (b, at) in boards.iter_mut().zip(arrange(&sizes)) {
                b.center = at;
            }
        } else {
            for b in &mut boards {
                if !saved.contains_key(&b.target) {
                    b.center = free_spot(b.size(), &placed);
                    placed.push(body(b));
                }
            }
        }
        boards
    }
    /// The effect flows across the saved desk, not an arrangement of its own.
    fn follows_desk(&self) -> bool {
        self.draft.positions == desk::flow(&self.desk)
    }
    /// Keep what is on screen as the desk. Unplugged devices keep their place.
    fn keep_desk(&mut self, boards: &[Board<'_>]) {
        let first = self.desk.is_empty();
        self.desk
            .extend(boards.iter().map(|b| (b.target, to_desk(b.center))));
        if first || !self.draft.positions.is_empty() {
            self.draft.positions = desk::flow(&self.desk);
        }
        self.canvas.moved = true;
    }
    fn clear_desk(&mut self, room: &Room<'_>) {
        let fresh = self.loaded.is_none() && !self.changed(room.prefs);
        let flows = !std::mem::take(&mut self.draft.positions).is_empty();
        self.desk.clear();
        if flows && !fresh {
            let boards = self.boards(room.zones, room.maps);
            let places = boards.iter().map(|b| (b.target, to_desk(b.center)));
            self.draft.positions = desk::flow(&places.collect());
        }
        self.canvas.moved = true;
        self.canvas.reset_view();
    }

    /// Say which lights the selected effect covers, and offer quick changes.
    pub(super) fn coverage(&mut self, ui: &mut Ui, room: &Room<'_>) {
        let boards = self.boards(room.zones, room.maps);
        let layer = &self.draft.layers[self.selected];
        let picks = picked(layer, &boards);
        let whole = layer.target.is_none()
            && layer.parts.is_empty()
            && layer.pixels.is_none()
            && layer.mask.is_empty();
        let text = if whole {
            "Everything".to_owned()
        } else {
            let place = match picks.len() {
                0 => "A device that isn't here".to_owned(),
                1 => picks.keys().next().unwrap().name().to_owned(),
                n => format!("{n} devices"),
            };
            let full = picks.iter().all(|(t, cells)| {
                boards
                    .iter()
                    .any(|b| b.target == *t && b.layout.all() == *cells)
            });
            if full {
                place
            } else {
                let n = picks.values().map(Set::len).sum::<usize>();
                format!("{n} {} on {place}", if n == 1 { "light" } else { "lights" })
            }
        };
        ui.add(Label::new(RichText::new(text).size(14.).color(INK)).truncate());
        let mut next = None;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!whole, Button::new("Everything"))
                .on_hover_text("Or click an empty part of the canvas")
                .clicked()
            {
                next = Some(Picks::new());
            }
            if ui.add_enabled(!whole, Button::new("Invert")).clicked() {
                let all = boards.iter().map(|b| (b.target, b.layout.all())).collect();
                next = Some(Op::Remove.combine(&all, &picks)).filter(|p| !p.is_empty());
            }
            let bits = boards
                .iter()
                .filter(|b| b.pixels)
                .flat_map(|b| b.layout.visible())
                .fold(0, |bits, c| bits | c.groups);
            if bits != 0 {
                ui.menu_button("Group", |ui| {
                    ScrollArea::vertical().max_height(360.).show(ui, |ui| {
                        for (i, &label) in GROUPS.iter().enumerate() {
                            if bits & (1 << i) == 0
                                || !ui
                                    .button(label)
                                    .on_hover_text("Shift adds, Alt removes")
                                    .clicked()
                            {
                                continue;
                            }
                            let hits = boards
                                .iter()
                                .filter(|b| b.pixels)
                                .map(|b| {
                                    let cells = b.layout.visible();
                                    let cells = cells.filter(|c| c.groups & (1 << i) != 0);
                                    (b.target, cells.map(|c| c.id).collect())
                                })
                                .collect();
                            let op = Op::from(ui.input(|i| i.modifiers), false);
                            next = Some(op.combine(&picks, &hits)).filter(|p| !p.is_empty());
                            ui.close();
                        }
                    });
                });
            }
        });
        if let Some(next) = next {
            assign(&mut self.draft.layers[self.selected], &next, &boards);
        }
    }
    /// Let a moving effect travel from one device to the next.
    pub(super) fn flow(&mut self, ui: &mut Ui, room: &Room<'_>) {
        let boards = self.boards(room.zones, room.maps);
        if boards.len() < 2 {
            return;
        }
        let mut on = !self.draft.positions.is_empty();
        if ui
            .checkbox(&mut on, "Flow across devices")
            .on_hover_text(
                "The effect travels from one device to the next, using your desk layout.",
            )
            .changed()
        {
            self.draft.positions.clear();
            if on {
                self.keep_desk(&boards);
                self.draft.positions = desk::flow(&self.desk);
            }
        }
    }
    /// Point the selected effect at one device, from the device list.
    pub(super) fn aim(&mut self, target: Output, room: &Room<'_>) {
        let boards = self.boards(room.zones, room.maps);
        if let Some(b) = boards.iter().find(|b| b.target == target) {
            let hits = [(target, b.layout.all())].into();
            assign(&mut self.draft.layers[self.selected], &hits, &boards);
        }
    }

    fn canvas_bar(&mut self, ui: &mut Ui, boards: &[Board<'_>], room: &Room<'_>) {
        let c = &mut self.canvas;
        for (tool, name, tip) in [
            (
                Tool::Select,
                "Select",
                "S · Drag a box across any devices. Shift adds, Alt removes, Ctrl toggles",
            ),
            (
                Tool::Pen,
                "Paint",
                "P · Draw over lights. Hold Alt to erase",
            ),
            (Tool::Bucket, "Fill", "B · Pick a whole group, such as WASD"),
            (
                Tool::Arrange,
                "Arrange",
                "A · Move devices to match your desk",
            ),
        ] {
            if ui
                .selectable_label(c.tool == tool, name)
                .on_hover_text(tip)
                .clicked()
            {
                c.pick(tool);
            }
        }
        if !c.notice.is_empty() && ui.small_button(&c.notice).clicked() {
            c.notice.clear();
        }
        // An unplugged keyboard can't report its language, so let the user say.
        let unknown = boards.iter().find(|b| {
            !room.zones.contains_key(&b.target)
                && c.extra.contains(&b.target)
                && layout::variants(model(b.target)).count() > 1
        });
        if let Some(b) = unknown {
            let mut id = b.id;
            ComboBox::from_id_salt("layout")
                .selected_text(locale(id))
                .show_ui(ui, |ui| {
                    for (n, _) in layout::variants(model(b.target)) {
                        if ui
                            .selectable_value(&mut id, n, format!("{} ({n})", locale(n)))
                            .clicked()
                        {
                            c.variants.insert(b.target, n);
                        }
                    }
                });
        }
        ui.with_layout(eframe::egui::Layout::right_to_left(Align::Center), |ui| {
            let zoom = if c.zoom > 0. {
                c.zoom
            } else {
                c.fit.map_or(1., |f| f.0)
            };
            let roomy = ui.max_rect().width() > 190.;
            let steps = [0.1, 0.25, 0.5, 0.75, 1., 1.5, 2., 3., 4.];
            if ui.button("Fit").on_hover_text("Ctrl + Shift + F").clicked() {
                c.reset_view();
            }
            // The wheel still zooms where the tools need the room.
            if roomy {
                if ui.button("+").clicked() {
                    c.zoom = steps.into_iter().find(|&s| s > zoom + 0.001).unwrap_or(4.);
                }
                ui.label(
                    RichText::new(format!("{:.0}%", zoom * 100.))
                        .size(13.)
                        .color(SOFT),
                )
                .on_hover_text("Ctrl + wheel to zoom. Space + drag to move around");
                if ui.button("−").clicked() {
                    let mut steps = steps.into_iter().rev();
                    c.zoom = steps.find(|&s| s < zoom - 0.001).unwrap_or(0.1);
                }
            }
            ui.add_space(6.);
            crate::ui::style::editable_menu(ui, "Add device", |ui| {
                ui.set_width(270.);
                ui.add(
                    TextEdit::singleline(&mut c.search)
                        .hint_text("Design for a device you don't have here")
                        .desired_width(250.),
                );
                let filter = c.search.trim().to_lowercase();
                let mut models = layout::models()
                    .map(Output::model)
                    .filter(|t| {
                        !boards.iter().any(|b| b.target == *t)
                            && t.name().to_lowercase().contains(&filter)
                    })
                    .collect::<Vec<_>>();
                models.sort_by_key(|t| t.name());
                ScrollArea::vertical().max_height(300.).show(ui, |ui| {
                    if models.is_empty() {
                        ui.weak("No matching devices");
                    }
                    for t in models {
                        if ui.selectable_label(false, t.name()).clicked() {
                            c.extra.insert(t);
                            c.search.clear();
                            c.reset_view();
                            ui.close();
                        }
                    }
                });
                for t in c.extra.clone() {
                    if ui.button(format!("Remove {}", t.name())).clicked() {
                        c.extra.remove(&t);
                        c.reset_view();
                        ui.close();
                    }
                }
            });
        });
    }

    pub(super) fn canvas(&mut self, ui: &mut Ui, room: &Room<'_>) {
        self.canvas.input(ui, &mut self.draft, &mut self.selected);
        let mut boards = self.boards(room.zones, room.maps);
        ui.horizontal(|ui| self.canvas_bar(ui, &boards, room));
        self.nudge(ui, &mut boards);
        let (frame, response) =
            ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let p = ui.painter_at(frame);
        p.rect_filled(frame, 8, FLOOR);
        if boards.is_empty() {
            self.canvas.let_go();
            p.text(
                frame.center(),
                Align2::CENTER_CENTER,
                "Connect a device, or use Add device to design without one.",
                FontId::proportional(15.),
                SOFT,
            );
            return;
        }
        if self.stage(ui, &p, response, &mut boards, room) {
            self.keep_desk(&boards);
        }
        self.desk_bar(ui, frame, boards.len(), room);
    }
    /// Move the chosen device with the arrow keys. One press or hold is one
    /// undo step and one save.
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
            && let Some(b) = boards.iter_mut().find(|b| Some(b.target) == c.focus)
        {
            b.center += by * desk::SPACING;
            c.nudging = true;
            self.keep_desk(boards);
        }
        let down = ui.input(|i| ARROWS.iter().any(|(key, _)| i.key_down(*key)));
        if !free || !down {
            self.canvas.nudging = false;
        }
    }
    /// What Arrange offers, drawn over the top of the canvas.
    fn desk_bar(&mut self, ui: &mut Ui, frame: Rect, count: usize, room: &Room<'_>) {
        let arranging = self.canvas.tool == Tool::Arrange;
        let hint = count > 1 && self.desk.is_empty() && !self.canvas.hinted;
        if !arranging && !hint {
            return;
        }
        let row = Rect::from_min_size(
            frame.min + vec2(10., 8.),
            vec2((frame.width() - 20.).max(1.), 60.),
        );
        let ui = &mut child(ui, row, "desk-bar");
        ui.horizontal_wrapped(|ui| {
            if !arranging {
                if ui
                    .button("Arrange your desk")
                    .on_hover_text(
                        "Place your devices the way they stand, so effects flow between them",
                    )
                    .clicked()
                {
                    self.canvas.pick(Tool::Arrange);
                }
                let close = ui.button("×").on_hover_text("Not now");
                close.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, "Not now"));
                if close.clicked() {
                    self.canvas.hinted = true;
                }
                return;
            }
            caption(ui, "Drag devices to match your desk.");
            if ui
                .add_enabled(!self.desk.is_empty(), Button::new("Reset layout"))
                .on_hover_text("Go back to the automatic arrangement")
                .clicked()
            {
                self.clear_desk(room);
            }
            if !self.desk.is_empty()
                && !self.draft.positions.is_empty()
                && !self.follows_desk()
                && ui
                    .button("Use my desk")
                    .on_hover_text("This lighting has its own arrangement. Use yours instead.")
                    .clicked()
            {
                self.draft.positions = desk::flow(&self.desk);
                self.canvas.reset_view();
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
        room: &Room<'_>,
    ) -> bool {
        const NAME: f32 = 34.;
        // The Arrange bar lies over the top of the canvas.
        const BAR: f32 = 30.;
        let frame = response.rect;
        let ms = self.position;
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
            let all = boards.iter().fold(Rect::NOTHING, |r, b| r.union(body(b)));
            let space = (frame.size() - vec2(72., 60. + NAME + BAR)).max(Vec2::splat(40.));
            let zoom = (space.x / all.width()).min(space.y / all.height());
            c.fit = Some((zoom.clamp(0.1, 1.6), all.center()));
        }
        let (fit, middle) = c.fit.unwrap_or((1., Pos2::ZERO));
        let mut zoom = if c.zoom > 0. { c.zoom } else { fit };
        if response.hovered() {
            let delta = ui.input(|i| i.zoom_delta());
            if (delta - 1.).abs() > 0.00001
                && let Some(at) = response.hover_pos()
            {
                c.zoom = (zoom * delta).clamp(0.1, 4.);
                let relative = at - frame.center();
                c.pan = relative - (relative - c.pan) * (c.zoom / zoom);
                zoom = c.zoom;
            } else {
                c.pan += ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta));
            }
        }
        let space =
            ui.input(|i| i.key_down(Key::Space)) && ui.ctx().memory(|m| m.focused().is_none());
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
        let origin =
            frame.center() + c.pan - middle.to_vec2() * zoom + vec2(0., (BAR - NAME) * 0.5);
        let on_screen = |r: Rect| {
            Rect::from_min_max(
                origin + r.min.to_vec2() * zoom,
                origin + r.max.to_vec2() * zoom,
            )
        };
        let world = |at: Pos2| ((at - origin) / zoom).to_pos2();
        dots(p, frame, origin, zoom);

        // Small devices lie on top of large ones, like a mouse on its mat.
        let mut order = (0..boards.len()).collect::<Vec<_>>();
        order.sort_by(|&a, &b| {
            let area = |i: usize| boards[i].size().x * boards[i].size().y;
            area(b).total_cmp(&area(a))
        });
        let under = |at: Pos2| {
            let at = world(at);
            let mut top = order.iter().rev();
            top.find(|&&i| body(&boards[i]).contains(at)).copied()
        };
        let mut lift = None;
        let mut outline = None;
        if arranging && !space {
            outline = response.hover_pos().and_then(under);
            if response.clicked_by(PointerButton::Primary) {
                c.focus = outline.map(|i| boards[i].target);
            }
            if response.drag_started_by(PointerButton::Primary) {
                lift = press.and_then(under);
                c.sweep = lift.is_none();
                if c.sweep {
                    c.pan += response.drag_delta();
                }
            }
        }

        // Names double as handles. They are painted last, above the devices.
        const GRIP: f32 = 14.;
        let mut tags = Vec::new();
        for (i, b) in boards.iter().enumerate() {
            let body = on_screen(body(b));
            let text = p.layout_no_wrap(b.target.name().into(), FontId::proportional(13.), INK);
            let tag = Rect::from_center_size(
                pos2(body.center().x, body.bottom() + 24.),
                text.size() + vec2(20. + GRIP, 6.),
            );
            let grip = ui.interact(
                tag.intersect(frame),
                ui.id().with(("device", b.target)),
                Sense::click_and_drag(),
            );
            if grip.drag_started_by(PointerButton::Primary) {
                lift = Some(i);
            }
            let hot = grip.hovered() || grip.dragged();
            let note = (!b.ready).then(|| {
                if room.devices.iter().any(|d| d.output == b.target) {
                    "Preview only"
                } else {
                    "Not connected"
                }
            });
            tags.push((i, tag, text, hot, note));
            if grip.clicked() && arranging {
                c.focus = Some(b.target);
            } else if grip.clicked() {
                let hits = [(b.target, b.layout.all())].into();
                assign(&mut t.layers[active], &hits, boards);
            }
            grip.on_hover_and_drag_cursor(CursorIcon::Grab)
                .on_hover_text(if arranging {
                    "Drag to match your desk. Arrow keys move the device you clicked."
                } else {
                    "Click to light only this device. Drag to match your desk."
                });
        }
        if let Some((i, press)) = lift.zip(press) {
            let b = &boards[i];
            c.focus = Some(b.target);
            c.carry = Some(Carry {
                target: b.target,
                grab: world(press) - b.center,
                at: b.center,
                moved: false,
            });
        }
        let (guides, dropped) = c.move_device(ui, frame, boards, zoom, world);
        if let Some(i) = c
            .carry
            .as_ref()
            .and_then(|x| boards.iter().position(|b| b.target == x.target))
        {
            order.retain(|&n| n != i);
            order.push(i);
            let body = on_screen(body(&boards[i]));
            for (n, tag, ..) in &mut tags {
                if *n == i {
                    *tag = Rect::from_center_size(
                        pos2(body.center().x, body.bottom() + 24.),
                        tag.size(),
                    );
                }
            }
        }
        let boards = &*boards;
        let views = boards
            .iter()
            .map(|b| b.view(origin, zoom))
            .collect::<Vec<_>>();
        let bodies = boards
            .iter()
            .map(|b| on_screen(body(b)))
            .collect::<Vec<_>>();

        let hit_at = |pt: Pos2| {
            order.iter().rev().find_map(|&i| {
                let (b, v) = (&boards[i], views[i]);
                b.layout
                    .visible()
                    .map(|cell| (cell, chip(cell, v)))
                    .filter(|(cell, r)| b.art.hit(cell.id, *r, pt, v))
                    .min_by(|x, y| x.1.area().total_cmp(&y.1.area()))
                    .map(|(cell, _)| (b, cell))
            })
        };
        let pointer = ui.input(|i| i.pointer.interact_pos());
        let hot = response.hover_pos().and_then(hit_at);
        if !t.layers[active].kind.has_center() || ui.input(|i| i.key_pressed(Key::Escape)) {
            c.center = false;
        }
        let centering = c.center;
        if centering
            && !panning
            && let Some(at) = response.interact_pointer_pos()
            && (response.clicked() || response.dragged())
            && let Some(i) = bodies.iter().position(|r| r.expand(12.).contains(at))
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
            ui.ctx().set_cursor_icon(if panning || c.carry.is_some() {
                CursorIcon::Grabbing
            } else if arranging && !centering {
                match outline {
                    Some(_) => CursorIcon::Grab,
                    None => CursorIcon::Default,
                }
            } else if centering || c.tool != Tool::Select {
                CursorIcon::Crosshair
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
        let start = response.drag_started_by(PointerButton::Primary)
            || response.clicked_by(PointerButton::Primary);
        if enabled
            && start
            && let Some(from) = ui.input(|i| i.pointer.press_origin()).or(pointer)
        {
            let op = Op::from(ui.input(|i| i.modifiers), c.tool == Tool::Pen);
            let mut initial = picked(layer, boards);
            if op == Op::Remove && initial.is_empty() {
                initial = boards.iter().map(|b| (b.target, b.layout.all())).collect();
            }
            c.drawing = Some(StrokeState {
                origin: from,
                last: from,
                initial,
                hits: Picks::new(),
                op,
            });
        }
        let mut marquee = None;
        if enabled
            && let Some(stroke) = &mut c.drawing
            && let Some(pt) = pointer
        {
            match c.tool {
                Tool::Select => {
                    let area = Rect::from_two_pos(stroke.origin, pt);
                    stroke.hits = if area.size().length() < 3. {
                        let hit = hit_at(pt).map(|(b, cell)| reach(b, cell, false));
                        hit.into_iter().collect()
                    } else {
                        marquee = Some(area);
                        boards
                            .iter()
                            .zip(&views)
                            .map(|(b, &v)| {
                                let cells = b.layout.visible();
                                let cells = cells.filter(|cell| chip(cell, v).intersects(area));
                                (b.target, b.whole_zones(cells.map(|cell| cell.id).collect()))
                            })
                            .filter(|(_, cells)| !cells.is_empty())
                            .collect()
                    };
                }
                Tool::Pen => {
                    let steps = ((pt - stroke.last).length() / 2.).ceil().clamp(1., 2048.) as usize;
                    for i in 0..=steps {
                        let at = stroke.last.lerp(pt, i as f32 / steps as f32);
                        if let Some((b, cell)) = hit_at(at) {
                            let (target, cells) = reach(b, cell, false);
                            stroke.hits.entry(target).or_default().extend(cells);
                        }
                    }
                }
                Tool::Bucket => {
                    let hit = hit_at(pt).map(|(b, cell)| reach(b, cell, true));
                    stroke.hits = hit.into_iter().collect();
                }
                Tool::Arrange => {}
            }
            stroke.last = pt;
            // A plain click on the empty desk lights everything again.
            let clear = stroke.op == Op::Set && response.clicked();
            if !stroke.hits.is_empty() || clear {
                let next = stroke.op.combine(&stroke.initial, &stroke.hits);
                if !next.is_empty() || clear {
                    assign(layer, &next, boards);
                }
            }
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            c.drawing = None;
            c.sweep = false;
        }

        let selected = picked(layer, boards);
        let level = 0.5 + f32::from(t.level) * 0.005;
        let live = boards.iter().any(|b| b.ready);
        for (b, v, body) in order.iter().map(|&i| (&boards[i], views[i], &bodies[i])) {
            if !body.expand(30.).intersects(frame) {
                continue;
            }
            let mut scene = t.selected(b.target).into_owned();
            if b.pixels {
                scene.spread_over(b.target, b.id, b.layout);
            }
            let matrix = scene.matrix_layout().is_some();
            let reactive = scene.reactive();
            let color = |cell: &Cell| {
                let z = zone(cell, b.zones);
                let rgb = if reactive {
                    let press = pulse
                        .filter(|p| (p.0, p.1) == (b.target, cell.id))
                        .map(|p| p.2);
                    scene.pixel_with_press(ms, z, b.layout, cell, 0.6, press)
                } else if matrix {
                    scene.pixel(ms, z, b.layout, cell, 0.6)
                } else {
                    let rank = b.zones.iter().position(|(id, _)| *id == z).unwrap_or(0);
                    scene.sample(ms, z, rank, room.battery, 0.6)
                };
                swatch(
                    rgb.unwrap_or_default()
                        .map(|x| (f32::from(x) * level) as u8),
                )
            };
            let lit = b
                .layout
                .visible()
                .map(|cell| (cell, chip(cell, v), color(cell)))
                .collect::<Vec<_>>();
            let marks = selected.get(&b.target);
            let hovers = hover.get(&b.target);
            let fade = if b.ready || !live { 1. } else { 0.45 };
            paint(p, b, v, *body, &lit, fade, |id| {
                if hovers.is_some_and(|h| h.contains(&id)) {
                    Some(Stroke::new(2., Color32::WHITE))
                } else if marks.is_some_and(|m| m.contains(&id)) {
                    Some(Stroke::new(1.4, Color32::from_white_alpha(190)))
                } else {
                    None
                }
            });
        }
        if arranging {
            for (i, b) in boards.iter().enumerate() {
                let ink = if c.focus == Some(b.target) {
                    GREEN
                } else if outline == Some(i) {
                    Color32::from_white_alpha(170)
                } else {
                    continue;
                };
                let pen = Stroke::new(1.5, ink);
                p.rect_stroke(bodies[i].expand(7.), 9, pen, StrokeKind::Outside);
            }
            for (axis, guide) in guides.into_iter().enumerate() {
                let Some((at, span)) = guide else { continue };
                let pen = Stroke::new(1., GREEN);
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
        }
        for (_, tag, text, hot, note) in tags {
            if hot {
                p.rect_filled(tag, 12, Color32::from_gray(38));
            }
            let at = tag.center() + vec2(GRIP * 0.5, 0.) - text.size() * 0.5;
            let ink = if hot { Color32::WHITE } else { SOFT };
            for (x, y) in [0., 4.]
                .into_iter()
                .flat_map(|x| [-4., 0., 4.].map(|y| (x, y)))
            {
                p.circle_filled(pos2(at.x - GRIP + x, tag.center().y + y), 1.1, ink);
            }
            p.galley_with_override_text_color(at, text, ink);
            if let Some(note) = note {
                p.text(
                    tag.center_bottom() + vec2(0., 1.),
                    Align2::CENTER_TOP,
                    note,
                    FontId::proportional(11.),
                    AMBER,
                );
            }
        }
        if centering {
            let [x, y] = t.layers[active].motion.center.map(f32::from);
            for (b, v) in boards.iter().zip(&views) {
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
        dropped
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
                    .filter(|b| b.target != carry.target)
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
        if down {
            return (guides, false);
        }
        // Only a release puts it down. Losing the pointer doesn't.
        let moved = carry.moved && ui.input(|i| i.pointer.primary_released());
        self.carry = None;
        (Guides::default(), moved)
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
/// Dark caps with light coming from underneath, the way the hardware looks.
fn paint(
    p: &Painter,
    b: &Board<'_>,
    v: art::View,
    body: Rect,
    lit: &[(&Cell, Rect, Color32)],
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
    for (_, r, color) in lit.iter().filter(|(c, ..)| !cap(c)) {
        glow(*r, *color, (18. * scale).clamp(6., 34.));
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
    for (_, r, color) in lit.iter().filter(|(c, ..)| cap(c)) {
        glow(*r, *color, (7. * scale).clamp(3., 14.));
    }
    for (cell, r, color) in lit {
        let mark = mark(cell.id);
        let color = color.gamma_multiply(fade);
        if !cap(cell) {
            if !b
                .art
                .draw(p, cell.id, v, color, mark.unwrap_or(Stroke::NONE))
            {
                let round = (r.width().min(r.height()) * 0.5).min(5. * scale) as u8;
                p.rect_filled(*r, round, color);
                if let Some(stroke) = mark {
                    p.rect_stroke(*r, round, stroke, StrokeKind::Outside);
                }
            }
            continue;
        }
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
