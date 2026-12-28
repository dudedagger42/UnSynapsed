//! Layer list and effect palette. Dragging a folder moves all of its clips.
use super::*;
use crate::studio::Folder;
use std::collections::BTreeSet;
use std::f32::consts::FRAC_PI_2;

#[derive(Default)]
pub(super) struct Rack {
    pub(super) closed: BTreeSet<String>,
    pub(super) rename: Option<(String, String)>,
    pub(super) width: f32,
    /// Height of the effects list. None fits every effect.
    pub(super) effects: Option<u16>,
    pub(super) open_ambient: bool,
}
#[derive(Clone, Copy, Default, PartialEq)]
struct Entry {
    index: usize,
    folder: bool,
}
enum Action {
    Toggle,
    Rename,
    Change(Kind),
    Duplicate,
    Delete,
    Ungroup,
    Leave,
    Drop(Entry, bool),
    Add(Kind, bool),
}
fn choices() -> impl Iterator<Item = Kind> {
    Kind::ALL
        .into_iter()
        .filter(|&k| k != Kind::Audio || crate::meter::AVAILABLE)
}
/// Every effect, then the live Ambient tile. That one opens the Ambient editor
/// and is never a persisted `Kind`.
fn tiles() -> impl Iterator<Item = Option<Kind>> {
    choices().map(Some).chain([None])
}
const TILE: f32 = 31.;
const TILE_GAP: Vec2 = vec2(7., 7.);
/// Fits every effect, their title and the margin.
fn palette_height() -> f32 {
    tiles().count().div_ceil(2) as f32 * (TILE + TILE_GAP.y) + 32.
}
/// A filled shape, as offsets from the middle of an icon. The first point sees
/// every edge, so a fan of triangles fills shapes that aren't convex.
type Fan = [(f32, f32)];
const FLAME: [(f32, f32); 17] = [
    (0., 2.5),
    (0.8, -7.2),
    (1.6, -4.4),
    (2.9, -1.9),
    (4.4, -3.2),
    (5.4, 0.),
    (5.7, 2.6),
    (4.4, 5.4),
    (2.2, 6.8),
    (0., 7.1),
    (-2.4, 6.7),
    (-4.6, 5.1),
    (-5.5, 2.4),
    (-4.9, -0.4),
    (-3.2, -2.4),
    (-1.2, -4.6),
    (0., -6.2),
];
const FLAME_CORE: [(f32, f32); 9] = [
    (0., 4.),
    (0.3, -1.2),
    (1.9, 1.4),
    (2.8, 3.6),
    (2., 5.6),
    (0., 6.4),
    (-2., 5.6),
    (-2.8, 3.6),
    (-1.7, 1.2),
];
fn star() -> [(f32, f32); 11] {
    std::array::from_fn(|i| {
        let radius = match i {
            0 => 0.,
            _ if i % 2 == 1 => 7.,
            _ => 3.1,
        };
        let v = Vec2::angled(std::f32::consts::PI * (i as f32 - 1.) / 5. - FRAC_PI_2) * radius;
        (v.x, v.y)
    })
}
fn solid(p: &Painter, center: Pos2, shape: &Fan, color: Color32) {
    let points: Vec<_> = shape.iter().map(|&(x, y)| center + vec2(x, y)).collect();
    let mut mesh = Mesh::default();
    for &point in &points {
        mesh.colored_vertex(point, color);
    }
    let edges = points.len() as u32 - 1;
    for i in 0..edges {
        mesh.add_triangle(0, i + 1, (i + 1) % edges + 1);
    }
    p.add(Shape::mesh(mesh));
    // Meshes have hard edges. A thin line smooths them.
    let outline = points[1..].to_vec();
    p.add(Shape::closed_line(outline, Stroke::new(0.7, color)));
}
/// A rainbow ring around the curve of a yin-yang.
fn color_wheel(p: &Painter, center: Pos2, ink: Color32) {
    const STEPS: u32 = 24;
    const INNER: f32 = 4.6;
    let mut ring = Mesh::default();
    for i in 0..=STEPS {
        let part = i as f32 / STEPS as f32;
        let hue = Color32::from(ecolor::Hsva::new(part, 0.9, 1., 1.));
        let way = Vec2::angled(std::f32::consts::TAU * part - FRAC_PI_2);
        // The outer rows fade out, which smooths both edges.
        for (radius, color) in [
            (INNER - 0.3, Color32::TRANSPARENT),
            (INNER + 0.3, hue),
            (6.7, hue),
            (7.3, Color32::TRANSPARENT),
        ] {
            ring.colored_vertex(center + way * radius, color);
        }
        if i > 0 {
            for row in 0..3 {
                let b = i * 4 + row;
                let a = b - 4;
                ring.add_triangle(a, a + 1, b);
                ring.add_triangle(b, a + 1, b + 1);
            }
        }
    }
    p.add(Shape::mesh(ring));
    let half = INNER / 2.;
    let curve = (0..=16)
        .map(|i| {
            // Down the right side of the upper half, then the left of the lower.
            let (y, turn) = if i <= 8 { (-half, 1.) } else { (half, -1.) };
            let step = if i <= 8 { i } else { i - 8 };
            let angle = turn * std::f32::consts::PI * step as f32 / 8. - FRAC_PI_2;
            center + vec2(0., y) + Vec2::angled(angle) * half
        })
        .collect();
    p.add(Shape::line(curve, Stroke::new(1.2, ink)));
}
fn badge(p: &Painter, center: Pos2, kind: Kind) {
    let col = match kind {
        Kind::Fire => [255, 112, 28],
        Kind::Tidal => [60, 173, 241],
        Kind::Audio => [253, 196, 61],
        Kind::Static => [74, 220, 53],
        Kind::Breathing => [159, 110, 255],
        Kind::Battery => [75, 204, 118],
        Kind::Starlight => [255, 209, 59],
        Kind::Wave => [35, 214, 206],
        Kind::Reactive => [123, 241, 112],
        Kind::Ripple => [107, 150, 238],
        Kind::Gradient => [237, 76, 158],
        Kind::Spectrum => [219, 115, 216],
        Kind::Wheel => [232, 232, 232],
    };
    if !matches!(kind, Kind::Fire | Kind::Starlight | Kind::Wheel) {
        p.circle_filled(center, 7., swatch(col).gamma_multiply(0.25));
    }
    let stroke = Stroke::new(1.4, swatch(col));
    match kind {
        Kind::Static => {
            p.circle_filled(center, 4.5, swatch(col));
        }
        Kind::Reactive => {
            p.rect_stroke(
                Rect::from_center_size(center, vec2(9., 9.)),
                2,
                stroke,
                StrokeKind::Inside,
            );
            p.circle_filled(center, 1.7, swatch(col));
        }
        Kind::Ripple | Kind::Breathing => {
            for r in [2., 6.] {
                p.circle_stroke(center, r, stroke);
            }
        }
        Kind::Audio | Kind::Gradient | Kind::Battery => {
            for i in -1..=1 {
                let h = if kind == Kind::Audio {
                    5. - (i as f32).abs() * 3.
                } else {
                    3. + i as f32 * 1.5
                };
                p.vline(
                    center.x + i as f32 * 4.,
                    center.y - h..=center.y + h,
                    stroke,
                );
            }
        }
        Kind::Wave | Kind::Tidal => {
            for n in -1..=1 {
                let pos = center + vec2(0., n as f32 * 3.8);
                p.add(Shape::line(
                    vec![
                        pos + vec2(-6., 0.),
                        pos + vec2(-3., -1.4),
                        pos + vec2(3., 1.4),
                        pos + vec2(6., 0.),
                    ],
                    stroke,
                ));
            }
        }
        Kind::Fire => {
            solid(p, center, &FLAME, swatch(col));
            solid(p, center, &FLAME_CORE, Color32::from_rgb(255, 214, 64));
        }
        Kind::Starlight => solid(p, center, &star(), swatch(col)),
        Kind::Wheel => color_wheel(p, center, swatch(col)),
        Kind::Spectrum => {
            for i in 0..6 {
                let a = std::f32::consts::TAU * i as f32 / 6.;
                p.line_segment([center, center + Vec2::angled(a) * 6.], stroke);
            }
        }
    }
}
/// The effect under the pointer while it is dragged.
fn ghost(ui: &Ui, kind: Kind, name: &str) {
    let Some(at) = ui.input(|i| i.pointer.interact_pos()) else {
        return;
    };
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    let p = ui
        .ctx()
        .layer_painter(LayerId::new(Order::Tooltip, Id::new("effect-drag")));
    let name = p.layout_no_wrap(name.to_owned(), FontId::proportional(13.), INK);
    let r = Rect::from_min_size(at + vec2(10., 6.), vec2(name.size().x + 34., 28.));
    p.rect_filled(r, 6, Color32::from_gray(52));
    badge(&p, r.left_center() + vec2(14., 0.), kind);
    p.galley(r.left_center() + vec2(26., -name.size().y / 2.), name, INK);
}
fn eye(ui: &Ui, rect: Rect, visible: bool) {
    let p = ui.painter();
    let c = rect.center();
    let color = if visible { INK } else { SOFT };
    p.add(Shape::ellipse_stroke(
        c,
        vec2(7., 4.5),
        Stroke::new(1.4, color),
    ));
    p.circle_filled(c, 2., color);
    if !visible {
        line(ui, c - vec2(7., 7.), c + vec2(7., 7.), SOFT);
    }
}
/// The options menu of one layer row. Opened both by right-clicking the row
/// and by the three dots at its end.
fn row_menu(
    ui: &mut Ui,
    item: Entry,
    t: &Timeline,
    layer: &Layer,
    count: usize,
    action: &mut Option<Action>,
) {
    if ui.button(tr("Rename")).clicked() {
        *action = Some(Action::Rename);
    }
    if !item.folder {
        ui.menu_button(tr("Change effect"), |ui| {
            for kind in choices() {
                if ui
                    .selectable_label(kind == layer.kind, effect_label(kind))
                    .clicked()
                {
                    *action = Some(Action::Change(kind));
                    ui.close();
                }
            }
        });
    }
    if ui
        .add_enabled(t.layers.len() + count <= 32, Button::new(tr("Duplicate")))
        .clicked()
    {
        *action = Some(Action::Duplicate);
    }
    if item.folder {
        if ui.button(tr("Ungroup")).clicked() {
            *action = Some(Action::Ungroup);
        }
    } else if layer.folder.is_some() && ui.button(tr("Move out of folder")).clicked() {
        *action = Some(Action::Leave);
    }
    ui.separator();
    if ui
        .add_enabled(count < t.layers.len(), Button::new(tr("Delete")))
        .clicked()
    {
        *action = Some(Action::Delete);
    }
}
fn row(
    ui: &mut Ui,
    item: Entry,
    t: &Timeline,
    selected: usize,
    rack: &mut Rack,
) -> (bool, Option<Action>) {
    let i = item.index;
    let layer = &t.layers[i];
    let group = layer.folder.as_ref();
    let count = if item.folder {
        t.folder_range(i).len()
    } else {
        1
    };
    let name: &str = if item.folder {
        &group.unwrap().name
    } else {
        layer_label(layer)
    };
    let (r, whole) = ui.allocate_exact_size(vec2(ui.available_width(), 30.), Sense::hover());
    let eye_rect = Rect::from_min_size(r.min, vec2(30., r.height()));
    let mut area = r;
    area.min.x = eye_rect.right();
    let body = ui.interact(area, ui.id().with("layer"), Sense::click_and_drag());
    let visible = ui.interact(eye_rect, ui.id().with("visible"), Sense::click());
    let mut more = area;
    more.min.x = area.right() - 22.;
    let more = ui.interact(more, ui.id().with("more"), Sense::click());
    let active = selected == i && !item.folder;
    let color = if active {
        accent()
    } else if !item.folder && !layer.enabled() {
        SOFT
    } else {
        INK
    };
    let p = ui.painter();
    p.rect_filled(
        r,
        6,
        if active {
            Color32::from_gray(46)
        } else if body.hovered() || visible.hovered() || more.hovered() {
            Color32::from_gray(38)
        } else {
            Color32::TRANSPARENT
        },
    );
    let on = if item.folder {
        group.unwrap().visible
    } else {
        layer.editor_visible()
    };
    eye(ui, eye_rect, on);
    let mut action = visible
        .on_hover_text(if on { tr("Hide") } else { tr("Show") })
        .clicked()
        .then_some(Action::Toggle);
    let mut start = area.left_center() + vec2(12., 0.);
    if item.folder {
        let v = if rack.closed.contains(name) {
            Vec2::X
        } else {
            Vec2::Y
        };
        let n = vec2(-v.y, v.x);
        p.add(Shape::convex_polygon(
            vec![
                start - v * 3. + n * 5.,
                start - v * 3. - n * 5.,
                start + v * 4.,
            ],
            color,
            Stroke::NONE,
        ));
    } else {
        if group.is_some() {
            start.x += 16.;
        }
        badge(p, start, layer.kind);
    }
    let galley = input_line(ui, name, 14., area.right() - start.x - 33., color);
    p.galley(start + vec2(15., -galley.size().y / 2.), galley, color);
    if body.hovered() || more.hovered() || active {
        let color = if more.hovered() { INK } else { SOFT };
        for n in -1..=1 {
            p.circle_filled(area.right_center() + vec2(-10., n as f32 * 4.), 1.1, color);
        }
    }
    if body.double_clicked() && !item.folder {
        action = Some(Action::Rename);
    }
    if body.clicked() && item.folder && !rack.closed.remove(name) {
        rack.closed.insert(name.to_owned());
    }
    body.dnd_set_drag_payload(item);
    let entry = whole.dnd_hover_payload::<Entry>().filter(|e| **e != item);
    let effect = whole.dnd_hover_payload::<Kind>();
    if entry.is_some() || effect.is_some() {
        let below = ui.input(|i| i.pointer.hover_pos().is_some_and(|p| p.y > r.center().y));
        let y = if below { r.bottom() - 1. } else { r.top() + 1. };
        line(ui, pos2(r.left(), y), pos2(r.right(), y), accent());
        let clip = ui.clip_rect();
        if r.top() < clip.top() + 8. || r.bottom() > clip.bottom() - 8. {
            ui.scroll_to_rect(r.expand(16.), None);
        }
        if let Some(entry) = entry
            && whole.dnd_release_payload::<Entry>().is_some()
        {
            action = Some(Action::Drop(*entry, below));
        }
        if let Some(kind) = effect
            && whole.dnd_release_payload::<Kind>().is_some()
        {
            action = Some(Action::Add(*kind, below));
        }
    }
    let select = !item.folder && (body.clicked() || body.secondary_clicked() || more.clicked());
    let mut menu = |ui: &mut Ui| {
        row_menu(ui, item, t, layer, count, &mut action);
        if action.is_some() {
            ui.close();
        }
    };
    body.context_menu(&mut menu);
    more.context_menu(&mut menu);
    eframe::egui::Popup::menu(&more)
        .id(more.id.with("menu"))
        .show(&mut menu);
    body.on_hover_text(trf!(
        "{0} · Drag to reorder or right-click for options",
        name
    ));
    (select, action)
}
/// Where something dropped on this row goes, and in which folder.
fn beside(item: Entry, below: bool, group: Option<Folder>) -> (usize, Option<Folder>) {
    match (item.folder, below) {
        (true, false) => (item.index, None),
        (true, true) => (item.index, group),
        (false, _) => (item.index + usize::from(below), group),
    }
}
impl Editor {
    /// Add an effect at this place in the list, for these lights or for all.
    pub(super) fn place(
        &mut self,
        kind: Kind,
        at: usize,
        folder: Option<Folder>,
        cover: Option<&Layer>,
    ) {
        if self.draft.layers.len() >= 32 {
            return;
        }
        if let Some(f) = &folder {
            self.rack.closed.remove(&f.name);
        }
        let mut l = Layer::new(kind, self.draft.length);
        if let Some(cover) = cover {
            l.copy_selection(cover);
        }
        l.folder = folder;
        self.draft.layers.insert(at, l);
        self.selected = at;
    }
    fn place_on_selection(&mut self, kind: Kind, at: usize, folder: Option<Folder>) {
        let cover = self.canvas.picks.as_ref().map(|p| p.cover().clone());
        self.place(kind, at, folder, cover.as_ref());
    }
    fn act(&mut self, item: Entry, action: Action) {
        let i = item.index;
        let t = &mut self.draft;
        let range = if item.folder {
            t.folder_range(i)
        } else {
            i..i + 1
        };
        let group = t.layers[i].folder.clone();
        match action {
            Action::Drop(src, below) => {
                if src.index >= t.layers.len() {
                    return;
                }
                let moved = if src.folder {
                    t.folder_range(src.index)
                } else {
                    src.index..src.index + 1
                };
                let (gap, into) = if src.folder {
                    let other = t.folder_range(i);
                    if moved == other {
                        return;
                    }
                    (
                        if below { other.end } else { other.start },
                        t.layers[src.index].folder.clone(),
                    )
                } else {
                    beside(item, below, group)
                };
                if let Some(f) = &into {
                    self.rack.closed.remove(&f.name);
                }
                self.selected = t.move_layers(moved, gap, into);
            }
            Action::Add(kind, below) => {
                let (at, into) = beside(item, below, group);
                self.place_on_selection(kind, at, into);
            }
            Action::Leave => self.selected = t.move_layers(range, t.folder_range(i).end, None),
            Action::Ungroup => t.group(range, None),
            Action::Rename => {
                if item.folder {
                    let name = group.unwrap().name;
                    self.rack.rename = Some((name.clone(), name));
                } else {
                    self.selected = i;
                    self.canvas.rename = true;
                }
            }
            Action::Toggle => {
                if item.folder {
                    let mut folder = group.unwrap();
                    folder.visible = !folder.visible;
                    t.group(range, Some(folder));
                } else {
                    let visible = t.layers[i].editor_visible_mut();
                    *visible = !*visible;
                }
            }
            Action::Change(kind) => {
                self.selected = i;
                t.layers[i].change(kind);
            }
            Action::Duplicate if range.len() + t.layers.len() <= 32 => {
                let mut layers = t.layers[range].to_vec();
                if item.folder {
                    let mut folder = group.unwrap();
                    folder.name = t.free_name(&folder.name);
                    for l in &mut layers {
                        l.folder = Some(folder.clone());
                    }
                }
                t.layers.splice(i..i, layers);
                self.selected = i;
            }
            Action::Delete if range.len() < t.layers.len() => {
                t.layers.drain(range);
                self.selected = i.min(t.layers.len() - 1);
            }
            _ => {}
        }
    }
    fn rename_group(&mut self, ui: &mut Ui) {
        let Some((name, mut value)) = self.rack.rename.take() else {
            return;
        };
        let Some(ix) = self
            .draft
            .layers
            .iter()
            .position(|l| l.folder.as_ref().is_some_and(|f| f.name == name))
        else {
            return;
        };
        ui.add(
            TextEdit::singleline(&mut value)
                .char_limit(48)
                .desired_width(ui.available_width()),
        );
        let v = value.trim();
        let unique =
            !v.is_empty() && (name.eq_ignore_ascii_case(v) || self.draft.free_name(v) == v);
        ui.horizontal(|ui| {
            if ui.add_enabled(unique, Button::new(tr("Rename"))).clicked() {
                let mut f = self.draft.layers[ix].folder.clone().unwrap();
                if self.rack.closed.remove(&name) {
                    self.rack.closed.insert(v.to_owned());
                }
                f.name = v.to_owned();
                self.draft.group(self.draft.folder_range(ix), Some(f));
            } else if !ui.button(tr("Cancel")).clicked() {
                self.rack.rename = Some((name, value.clone()));
            }
        });
        if !unique {
            ui.weak(tr("Choose a unique folder name."));
        }
    }
    /// Share this side between the layers and the effects. Drag the line
    /// between them, or double-click it to start over.
    fn divide(&mut self, ui: &Ui, all: Rect) -> (Rect, Rect) {
        const GRIP: f32 = 13.;
        const LEAST: f32 = 64.;
        let most = (all.height() - GRIP - 110.).max(LEAST);
        let fit = |height: f32| height.min(most).max(LEAST);
        let place = |height: f32| {
            let line = all.bottom() - height;
            Rect::from_x_y_ranges(all.x_range(), line - GRIP..=line)
        };
        let chosen = self.rack.effects.map(f32::from);
        let mut grip = place(fit(chosen.unwrap_or_else(palette_height)));
        let hit = ui
            .interact(grip, ui.id().with("effects-grip"), Sense::click_and_drag())
            .on_hover_and_drag_cursor(CursorIcon::ResizeVertical);
        if hit.double_clicked() {
            self.rack.effects = None;
        } else if hit.dragged()
            && let Some(at) = hit.interact_pointer_pos()
        {
            let height = fit(all.bottom() - at.y - GRIP / 2.);
            self.rack.effects = Some(height as u16);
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
    pub(super) fn layer_panel(&mut self, ui: &mut Ui, height: f32, above: impl FnOnce(&mut Ui)) {
        let all = ui.available_rect_before_wrap();
        let all = Rect::from_min_size(all.min, vec2(all.width(), (height - 20.).max(1.)));
        let (upper, lower) = self.divide(ui, all);
        ScrollArea::vertical()
            .id_salt("layers")
            .auto_shrink([false, false])
            .show(&mut child(ui, upper, "studio-layers"), |ui| {
                above(ui);
                self.layers(ui);
            });
        ScrollArea::vertical()
            .id_salt("effects")
            .auto_shrink([false, false])
            .show(&mut child(ui, lower, "studio-effects"), |ui| {
                self.effects(ui);
            });
        ui.advance_cursor_after_rect(all);
    }
    fn layers(&mut self, ui: &mut Ui) {
        let n = self.draft.layers.len();
        let active = Entry {
            index: self.selected,
            folder: false,
        };
        let mut action = None;
        ui.horizontal(|ui| {
            look::section(ui, tr("LAYERS"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().button_padding = vec2(7., 2.);
                if ui
                    .add_enabled(n > 1, Button::new(tr("Delete")).small())
                    .clicked()
                {
                    action = Some((active, Action::Delete));
                }
                if ui
                    .add_enabled(n < 32, Button::new(tr("Copy")).small())
                    .on_hover_text(canvas::shortcut_label(tr(
                        "Duplicate this layer · Ctrl + D",
                    )))
                    .clicked()
                {
                    action = Some((active, Action::Duplicate));
                }
                let can_group = self.draft.layers[self.selected].folder.is_none();
                if ui
                    .add_enabled(can_group, Button::new(tr("Group")).small())
                    .on_hover_text(tr("Put this layer in a folder"))
                    .clicked()
                {
                    let name = self.draft.free_name(tr("Folder"));
                    self.draft.layers[self.selected].folder = Some(Folder {
                        name: name.clone(),
                        visible: true,
                    });
                    self.rack.rename = Some((name.clone(), name));
                }
            });
        });
        self.rename_group(ui);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 2.;
            let mut prior = None;
            for (i, l) in self.draft.layers.iter().enumerate() {
                let new = l.folder.is_some() && l.folder.as_ref() != prior;
                prior = l.folder.as_ref();
                for folder in [true, false] {
                    if (folder && !new)
                        || (!folder && prior.is_some_and(|f| self.rack.closed.contains(&f.name)))
                    {
                        continue;
                    }
                    let item = Entry { index: i, folder };
                    let (select, what) = ui
                        .push_id((i, folder), |ui| {
                            row(ui, item, &self.draft, self.selected, &mut self.rack)
                        })
                        .inner;
                    if select {
                        self.selected = i;
                    }
                    if let Some(a) = what {
                        action = Some((item, a));
                    }
                }
            }
        });
        // Below the last layer.
        let mut last = None;
        let rest = ui.available_rect_before_wrap().intersect(ui.clip_rect());
        if rest.height() > 4. {
            let below = ui.interact(rest, ui.id().with("end"), Sense::hover());
            if below.dnd_hover_payload::<Kind>().is_some() {
                line(ui, rest.left_top(), rest.right_top(), accent());
                last = below.dnd_release_payload::<Kind>();
            }
        }
        if let Some((item, a)) = action {
            self.act(item, a);
        } else if let Some(kind) = last {
            self.place_on_selection(*kind, self.draft.layers.len(), None);
        }
    }
    fn effects(&mut self, ui: &mut Ui) {
        look::section(ui, tr("ADD EFFECT"));
        ui.spacing_mut().item_spacing = TILE_GAP;
        ui.horizontal_wrapped(|ui| {
            for kind in tiles() {
                self.effect_tile(ui, kind);
            }
        });
    }
    fn effect_tile(&mut self, ui: &mut Ui, kind: Option<Kind>) {
        // Ambient opens a separate editor and does not consume a layer.
        let enabled = kind.is_none() || self.draft.layers.len() < 32;
        let label = kind.map_or(tr("Ambient Awareness"), effect_label);
        let width = ((ui.max_rect().width() - TILE_GAP.x) * 0.5).floor() - 1.;
        let (r, response) = ui.allocate_exact_size(
            vec2(width.max(36.), TILE),
            if enabled && kind.is_some() {
                Sense::click_and_drag()
            } else if enabled {
                Sense::click()
            } else {
                Sense::hover()
            },
        );
        if let Some(kind) = kind.filter(|_| enabled) {
            response.dnd_set_drag_payload(kind);
        }
        if response.hovered() {
            ui.painter().rect_filled(r, 2, Color32::from_gray(46));
        }
        let center = r.left_center() + vec2(10., 0.);
        if let Some(kind) = kind {
            badge(ui.painter(), center, kind);
            if response.dragged() {
                ghost(ui, kind, label);
            }
        } else {
            let stroke = Stroke::new(1.4, accent());
            ui.painter().rect_stroke(
                Rect::from_center_size(center - vec2(0., 2.), vec2(14., 10.)),
                1,
                stroke,
                StrokeKind::Inside,
            );
            ui.painter()
                .line_segment([center + vec2(-4., 6.), center + vec2(4., 6.)], stroke);
        }
        fit_label(
            ui,
            r.with_min_x(r.left() + 22.),
            Align::LEFT,
            label,
            13.,
            if enabled { INK } else { SOFT },
        );
        if !enabled {
            return;
        }
        if response
            .on_hover_text(if kind.is_none() {
                tr("Blend Ambient over this timeline").to_owned()
            } else {
                trf!("Add {0}. Or drag it to a layer or device", label)
            })
            .clicked()
        {
            let Some(kind) = kind else {
                self.rack.open_ambient = true;
                return;
            };
            // A new effect lands on the selected lights.
            let current = &self.draft.layers[self.selected];
            let folder = current.folder.clone();
            let cover = match &self.canvas.picks {
                Some(picks) => picks.cover(),
                None => current,
            }
            .clone();
            self.place(kind, self.selected, folder, Some(&cover));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn row_rects(frame: &FullOutput, label: &str) -> Vec<Rect> {
        frame
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect())
                }
                _ => None,
            })
            .collect()
    }
    #[test]
    fn group_operations_keep_selected_layer_and_valid_timing() {
        let mut e = Editor::default();
        let group = Entry {
            index: 0,
            folder: true,
        };
        let layer = Entry::default();
        e.draft.layers[0].folder = Some(Folder {
            name: "Group".into(),
            visible: true,
        });
        e.act(layer, Action::Duplicate);
        e.act(group, Action::Duplicate);
        assert_eq!(e.draft.folder_range(0), 0..2);
        e.act(group, Action::Toggle);
        assert!(!e.draft.layers[1].enabled());
        assert!(e.draft.layers[2].enabled());
        e.act(group, Action::Delete);
        e.act(layer, Action::Leave);
        assert_eq!(e.selected, 1);
        assert_eq!(e.draft.layers[1].folder, None);
        e.act(group, Action::Ungroup);
        assert_eq!(e.draft.layers[0].folder, None);
        // The per-row options menu drives the same actions through act().
        e.act(layer, Action::Change(Kind::Static));
        assert_eq!(e.draft.layers[0].kind, Kind::Static);
        assert_eq!(e.draft.layers[0].name, "Static");
        e.act(layer, Action::Rename);
        assert!(e.canvas.rename);
        e.draft.validate().unwrap();
    }
    #[test]
    fn localized_effect_tiles_fit_the_narrow_studio_panel() {
        let saved = Language::current();
        for &language in Language::ALL {
            language.activate();
            let ctx = Context::default();
            crate::ui::style::configure(&ctx);
            let mut e = Editor::default();
            for width in [250., 263., 302.] {
                let frame = crate::ui::offscreen_frame(
                    &ctx,
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640., 900.))),
                        ..Default::default()
                    },
                    |ui| {
                        ui.horizontal_top(|ui| {
                            panel(ui, "layers-panel", width, 800., true, |ui| {
                                e.layer_panel(ui, 800., |_| {});
                            });
                        });
                    },
                );
                let title = row_rects(&frame, tr("ADD EFFECT"))[0].bottom();
                let names: Vec<_> = tiles()
                    .map(|k| k.map_or(tr("Ambient Awareness"), effect_label))
                    .collect();
                let mut found = 0;
                for s in &frame.shapes {
                    if let Shape::Text(t) = &s.shape
                        && t.pos.y > title
                        && names.contains(&t.galley.text())
                    {
                        found += 1;
                        let bounds = t.visual_bounding_rect();
                        assert!(
                            bounds.right() <= s.clip_rect.right() + 0.5,
                            "{language:?} at {width}: {} {bounds:?} outside {:?}",
                            t.galley.text(),
                            s.clip_rect
                        );
                    }
                }
                assert_eq!(found, names.len(), "{language:?} at {width}");
            }
        }
        saved.activate();
    }
    #[test]
    fn every_effect_is_listed_in_two_columns_and_a_full_list_adds_nothing() {
        let ctx = Context::default();
        let mut e = Editor::default();
        let draw = |e: &mut Editor, events: Vec<Event>| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(212., 700.))),
                    events,
                    ..Default::default()
                },
                |ui| e.layer_panel(ui, 700., |_| {}),
            )
        };
        let frame = draw(&mut e, vec![]);
        let spot = |name: &str| row_rects(&frame, name).pop().expect(name);
        let all: Vec<_> = tiles()
            .map(|k| spot(k.map_or("Ambient Awareness", Kind::label)))
            .collect();
        for pair in all.chunks(2) {
            assert!(
                pair.iter().all(|r| {
                    (r.center().y - pair[0].center().y).abs() < 3. && r.bottom() < 700.
                })
            );
            assert!(pair.len() == 1 || pair[0].right() < pair[1].left());
        }
        // The 32-layer ceiling disables every effect.
        e.draft.layers = (0..32)
            .map(|_| Layer::new(Kind::Static, e.draft.length))
            .collect();
        let at = spot("Wheel").center();
        for pressed in [true, false] {
            draw(
                &mut e,
                vec![
                    Event::PointerMoved(at),
                    Event::PointerButton {
                        pos: at,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(e.draft.layers.len(), 32);
    }
    #[test]
    fn dragging_the_line_resizes_the_effects_list() {
        let ctx = Context::default();
        let mut e = Editor::default();
        let draw = |e: &mut Editor, events: Vec<Event>| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300., 700.))),
                    events,
                    ..Default::default()
                },
                |ui| e.layer_panel(ui, 700., |_| {}),
            )
        };
        let pointer = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let title = |f: &FullOutput| row_rects(f, "ADD EFFECT")[0].top();
        let frame = draw(&mut e, vec![]);
        let before = title(&frame);
        let draft = e.draft.clone();
        // The line is there before the pointer finds it.
        let line = frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::LineSegment { points, .. } if points[0].y == points[1].y => Some(points[0]),
                _ => None,
            })
            .find(|p| p.y < before && p.y > before - 24.)
            .expect("A line above the effects")
            + vec2(60., 0.);
        let up = line - vec2(0., 100.);
        draw(&mut e, vec![Event::PointerMoved(line), pointer(line, true)]);
        draw(&mut e, vec![Event::PointerMoved(up)]);
        draw(&mut e, vec![pointer(up, false)]);
        let after = title(&draw(&mut e, vec![]));
        assert!((before - after - 100.).abs() < 9., "{before} {after}");
        assert!(e.rack.effects.is_some());
        assert_eq!(e.draft, draft);
        // Opening other lighting keeps it.
        let height = e.rack.effects;
        e.load("Other", Timeline::default());
        assert_eq!(e.rack.effects, height);
    }
    #[test]
    fn filled_icons_are_whole_and_fit_their_place() {
        for shape in [&FLAME[..], &FLAME_CORE[..], &star()[..]] {
            let hub = Pos2::from(shape[0]);
            let edge = &shape[1..];
            let mut turn = 0.;
            for (i, &a) in edge.iter().enumerate() {
                let a = Pos2::from(a) - hub;
                let b = Pos2::from(edge[(i + 1) % edge.len()]) - hub;
                let angle = (a.x * b.y - a.y * b.x).atan2(a.dot(b));
                assert!(angle > 0., "the fan folds at {i}");
                turn += angle;
                assert!((hub + a).to_vec2().length() < 7.5);
            }
            assert!((turn - std::f32::consts::TAU).abs() < 0.01);
        }
    }
    #[test]
    fn the_three_dots_open_the_same_menu_as_a_right_click() {
        for (button, dots) in [
            (PointerButton::Primary, true),
            (PointerButton::Secondary, true),
            (PointerButton::Secondary, false),
        ] {
            let ctx = Context::default();
            let mut e = Editor::default();
            let mut frame = |events| {
                let input = RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(212., 700.))),
                    events,
                    ..Default::default()
                };
                let shown =
                    crate::ui::offscreen_frame(&ctx, input, |ui| e.layer_panel(ui, 700., |_| {}));
                let mut circles = vec![];
                let mut words = vec![];
                for s in &shown.shapes {
                    match &s.shape {
                        Shape::Circle(c) if c.radius == 1.1 => circles.push(c.center),
                        Shape::Text(t) => words.push((
                            t.galley.text().to_owned(),
                            t.visual_bounding_rect().center(),
                        )),
                        _ => {}
                    }
                }
                (circles, words, e.draft.layers.len())
            };
            let press = |pos, button| {
                [true, false].map(|pressed| {
                    vec![
                        Event::PointerMoved(pos),
                        Event::PointerButton {
                            pos,
                            button,
                            pressed,
                            modifiers: Modifiers::NONE,
                        },
                    ]
                })
            };
            frame(vec![]);
            let (circles, words, _) = frame(vec![]);
            assert_eq!(circles.len(), 3);
            assert!(!words.iter().any(|w| w.0 == "Duplicate"));
            let away = if dots { 0. } else { 60. };
            for events in press(circles[1] - vec2(away, 0.), button) {
                frame(events);
            }
            frame(vec![]);
            let (_, words, _) = frame(vec![]);
            for name in ["Rename", "Change effect", "Delete"] {
                assert!(words.iter().any(|w| w.0 == name), "{name}");
            }
            let copy = words.iter().find(|w| w.0 == "Duplicate").unwrap().1;
            for events in press(copy, PointerButton::Primary) {
                frame(events);
            }
            let (_, words, layers) = frame(vec![]);
            assert_eq!(layers, 2);
            assert!(!words.iter().any(|w| w.0 == "Duplicate"), "the menu closes");
        }
    }
}
