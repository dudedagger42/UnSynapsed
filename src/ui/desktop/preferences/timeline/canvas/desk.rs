//! All devices together in their real relative sizes. This only draws the
//! saved positions. They also steer waves and Ambient, so nothing here
//! changes them. That's what Move is for.
use super::arrange::{Drawing, label_rect};
use super::*;
use crate::studio::Orientation;
use crate::ui::style::input_line;

/// Size of a device without a drawing at 100%.
const PLAIN: Vec2 = vec2(150., 70.);
/// Space between neighbors at 100%.
const GAP: f32 = 26.;
/// The smallest area to click or drop on, however small the device is.
const REACH: f32 = 22.;
/// Devices closer than this on the saved canvas lie on top of each other on
/// purpose, like a mouse on its mat. Default positions are further apart.
const CLOSE: f32 = 200.;

/// Selecting lights, from the press to the release.
pub(super) struct Sweep {
    origin: Pos2,
    from: Option<Drawing>,
    initial: Option<Picks>,
    op: Op,
}

struct Model<'a> {
    board: Board<'a>,
    art: art::Drawing<'static>,
    bounds: Rect,
    /// Its lights can be chosen here.
    editable: bool,
}
struct Item<'a> {
    drawing: Drawing,
    /// None for a device that reports only zones.
    shape: Option<Model<'a>>,
    turn: Orientation,
    size: Vec2,
    center: Pos2,
}
impl Item<'_> {
    fn body(&self, origin: Pos2, zoom: f32) -> Rect {
        Rect::from_center_size(origin + self.center.to_vec2() * zoom, self.size * zoom)
    }
    fn view(&self, shape: &Model<'_>, body: Rect, zoom: f32) -> art::View {
        let scale = unit(shape.board.layout) * zoom;
        art::View::centered(body.center(), shape.bounds, scale, self.turn)
    }
    fn holds(&self, picks: &Picks) -> bool {
        Drawing::of(&picks.cover) == Some(self.drawing)
            && self
                .shape
                .as_ref()
                .is_some_and(|s| s.editable && s.board.id == picks.layout)
    }
    /// A layer for this whole drawing.
    fn whole(&self, t: &Timeline) -> Layer {
        let mut l = whole_device(Some(self.drawing.target));
        l.instance = self.drawing.extra(t);
        l
    }
    fn pick(&self, t: &Timeline, cells: Set) -> Option<Picks> {
        let shape = self.shape.as_ref().filter(|s| s.editable)?;
        shape.board.pick(&self.whole(t), cells)
    }
}

/// Points at 100% for one unit of a layout. Every layout has its own unit.
pub(super) fn unit(layout: &Layout) -> f32 {
    f32::from(layout.design_size.max(1)) / 4096.
}

/// How far to spread the saved positions, so that neighbors just fit beside
/// each other in their real sizes.
fn spread(devices: &[(Pos2, Vec2)]) -> Vec2 {
    let mut by = Vec2::ZERO;
    for (i, (a, size)) in devices.iter().enumerate() {
        for (b, other) in &devices[..i] {
            let apart = (*a - *b).abs();
            let axis = usize::from(apart.y > apart.x);
            if apart[axis] >= CLOSE {
                let room = (size[axis] + other[axis]) * 0.5 + GAP;
                by[axis] = by[axis].max(room / apart[axis]);
            }
        }
    }
    let largest = devices.iter().map(|d| d.1.max_elem()).fold(0., f32::max);
    match (by.x > 0., by.y > 0.) {
        (true, true) => by,
        (true, false) => Vec2::splat(by.x),
        (false, true) => Vec2::splat(by.y),
        (false, false) => Vec2::splat((largest + GAP) / 1000.),
    }
}

impl Canvas {
    /// Every drawing in its place, from the back to the front.
    fn desk_items<'a>(&self, t: &Timeline, zones: &'a Zones, maps: &'a Maps) -> Vec<Item<'a>> {
        let origins = self.origins(t, zones);
        let mut items = Drawing::all(t, &origins)
            .into_iter()
            .map(|drawing| {
                let target = drawing.target;
                let turn = drawing.orientation(t);
                let shape = self.overview_map(target, maps, t).map(|layout| {
                    let art = art::for_layout(layout);
                    let [w, h] = layout.size.map(f32::from);
                    let logical = Rect::from_min_size(Pos2::ZERO, vec2(w, h));
                    let bounds = art.bounds().map_or(logical, |r| r.union(logical));
                    let board = snapshot(self, t, zones, maps, target)
                        .and_then(|s| s.board(s.id, self.offline_keys))
                        .filter(|b| std::ptr::eq(b.layout, layout));
                    let editable = board.as_ref().is_some_and(Board::editable);
                    Model {
                        board: board.unwrap_or_else(|| Board {
                            target,
                            id: saved_layout(t, target).unwrap_or(0),
                            layout,
                            pixels: layout.individual_lights(),
                            guessed: false,
                            zones: device_zones(target, zones),
                        }),
                        art,
                        bounds,
                        editable,
                    }
                });
                let size = shape.as_ref().map_or(PLAIN, |s| {
                    let size = s.bounds.size() * unit(s.board.layout);
                    let [w, h] = turn.size([size.x, size.y]);
                    vec2(w, h)
                });
                let [x, y] = drawing.center(t, &origins).map(f32::from);
                Item {
                    drawing,
                    shape,
                    turn,
                    size,
                    center: pos2(x, y),
                }
            })
            .collect::<Vec<_>>();
        let by = spread(&items.iter().map(|i| (i.center, i.size)).collect::<Vec<_>>());
        for item in &mut items {
            item.center = (item.center.to_vec2() * by).to_pos2();
        }
        // Small devices lie on large ones.
        items.sort_by(|a, b| (b.size.x * b.size.y).total_cmp(&(a.size.x * a.size.y)));
        items
    }

    pub(super) fn desk(
        &mut self,
        ui: &mut Ui,
        t: &Timeline,
        zones: &Zones,
        maps: &Maps,
        preview: (u32, Option<u8>),
    ) {
        let (position, battery) = preview;
        // Turning an effect off on a part of one device would end it on all
        // the others, so Delete does nothing here.
        self.clear = false;
        let items = self.desk_items(t, zones, maps);
        self.picks.take_if(|p| !items.iter().any(|i| i.holds(p)));
        if items.is_empty() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let mut show = !self.no_names;
            if ui.checkbox(&mut show, tr("Device names")).changed() {
                self.no_names = !show;
            }
            ui.weak(tr("All devices"));
        });
        let size = vec2(ui.available_width(), self.display_height(ui));
        self.drawn_preview_height = Some(size.y);
        let (frame, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let p = ui.painter_at(frame);
        p.rect_filled(frame, 5, Color32::from_gray(11));
        let all = items
            .iter()
            .fold(Rect::NOTHING, |r, i| r.union(i.body(Pos2::ZERO, 1.)));
        // Leave room for the names below the devices.
        let room = (size - vec2(28., 52.)).max(Vec2::splat(20.));
        self.fit = (room.x / all.width())
            .min(room.y / all.height())
            .clamp(0.1, 1.5);
        let panning = self.hand
            || ui.input(|i| i.key_down(Key::Space)) && ui.ctx().memory(|m| m.focused().is_none());
        let zoom = self.navigate(ui, &response, all.size(), panning);
        let origin = frame.center() + self.pan - all.center().to_vec2() * zoom;
        let bodies = items
            .iter()
            .map(|i| i.body(origin, zoom))
            .collect::<Vec<_>>();
        // A name counts as its device. Without room for it there's the tooltip.
        let mut names = vec![None; items.len()];
        if !self.no_names {
            let mut taken = bodies.clone();
            for (i, item) in items.iter().enumerate().rev() {
                let width = bodies[i].width().clamp(90., 220.);
                let text = input_line(ui, &item.drawing.name(), 12., width, INK);
                if let Some(rect) = label_rect(frame, bodies[i], text.size(), &taken) {
                    taken.push(rect);
                    names[i] = Some((rect, text));
                }
            }
        }
        let under = |at: Pos2| {
            let front = || (0..items.len()).rev();
            front()
                .find(|&i| bodies[i].contains(at))
                .or_else(|| {
                    front().find(|&i| {
                        let least = bodies[i].size().max(Vec2::splat(REACH));
                        Rect::from_center_size(bodies[i].center(), least).contains(at)
                    })
                })
                .or_else(|| {
                    front().find(|&i| names[i].as_ref().is_some_and(|(r, _)| r.contains(at)))
                })
        };
        let views = items
            .iter()
            .zip(&bodies)
            .map(|(i, &body)| i.shape.as_ref().map(|s| i.view(s, body, zoom)))
            .collect::<Vec<_>>();
        let rects = items
            .iter()
            .zip(&views)
            .map(|(i, view)| match (&i.shape, view) {
                (Some(s), Some(view)) => display_cells(s.board.layout, *view),
                _ => Vec::new(),
            })
            .collect::<Vec<_>>();
        let light = |i: usize, at: Pos2| {
            let (shape, view) = items[i].shape.as_ref().zip(views[i])?;
            hit_cell(&rects[i], &shape.art, at, view)
        };

        let pointer = edit_position(&response);
        let primary = primary_pointer(&response);
        let enabled = ui.is_enabled() && !panning;
        if enabled
            && primary
            && (response.drag_started() || response.clicked())
            && let Some(at) = ui.input(|i| i.pointer.press_origin()).or(pointer)
        {
            self.sweep = Some(Sweep {
                origin: at,
                from: under(at).map(|i| items[i].drawing),
                initial: self.picks.clone(),
                op: Op::from(ui.input(|i| i.modifiers), false),
            });
        }
        if panning {
            self.sweep = None;
        }
        let mut marquee = None;
        if enabled
            && primary
            && let Some(sweep) = &self.sweep
            && let Some(at) = pointer
        {
            let area = Rect::from_two_pos(sweep.origin, at);
            let hit = if area.size().length() < 3. {
                // A click beside the lights selects all of them.
                under(at).map(|i| {
                    let all = || rects[i].iter().map(|(c, _)| c.id).collect::<Set>();
                    let cells = light(i, at).map(|c| Set::from([c.id]));
                    (i, cells.unwrap_or_else(all))
                })
            } else {
                marquee = Some(area);
                // A layer covers lights of one device. Stay on the one where
                // the drag began, or take the one with the most lights.
                let hits = |i: usize| match (&items[i].shape, views[i]) {
                    (Some(s), Some(view)) => marquee_hits(&rects[i], &s.art, area, view),
                    _ => Set::new(),
                };
                (0..items.len())
                    .filter(|&i| sweep.from.is_none_or(|d| d == items[i].drawing))
                    .map(|i| (i, hits(i)))
                    .filter(|(_, cells)| !cells.is_empty())
                    .max_by_key(|(_, cells)| cells.len())
            };
            self.picks = match hit {
                Some((i, cells)) => {
                    let prior = sweep.initial.as_ref().filter(|p| items[i].holds(p));
                    let prior = prior.map_or_else(Set::new, |p| p.cells.clone());
                    items[i].pick(t, sweep.op.apply(&prior, &cells))
                }
                None if sweep.op == Op::Set => None,
                None => sweep.initial.clone(),
            };
        }
        if !primary || !ui.input(|i| i.pointer.primary_down()) {
            self.sweep = None;
        }
        self.picks_shown = self.picks.is_some();

        let hot = response.hover_pos().filter(|_| !panning).and_then(under);
        let mut landing = None;
        let mut onto_picks = false;
        if let Some(kind) = response.dnd_hover_payload::<Kind>() {
            let at = ui.input(|i| i.pointer.interact_pos());
            let device = at.and_then(under);
            let chosen = device
                .zip(at)
                .and_then(|(i, at)| {
                    let cell = light(i, at)?.id;
                    let picks = self.picks.as_ref().filter(|p| items[i].holds(p))?;
                    picks.cells.contains(&cell).then_some(picks)
                })
                .map(|picks| picks.cover(*kind));
            onto_picks = chosen.is_some();
            landing = device.filter(|_| !onto_picks);
            if device.is_none() {
                p.rect_stroke(frame, 5, Stroke::new(2., GREEN), StrokeKind::Inside);
            }
            if primary_drop(ui)
                && let Some(kind) = response.dnd_release_payload::<Kind>()
            {
                let whole = |i: usize| {
                    // Name its single lights, as All does on the open device.
                    let cells = rects[i].iter().map(|(c, _)| c.id).collect();
                    let picks = items[i].pick(t, cells);
                    picks.map_or_else(|| items[i].whole(t), |p| p.cover(*kind))
                };
                let cover = chosen.or_else(|| device.map(whole));
                let cover = cover.unwrap_or_else(|| whole_device(None));
                self.dropped = Some((*kind, cover));
            }
        }

        for (i, item) in items.iter().enumerate() {
            let body = bodies[i];
            if !body.expand(4.).intersects(frame) {
                continue;
            }
            let target = item.drawing.target;
            let on = landing == Some(i) || landing.is_none() && hot == Some(i);
            let edge = if on { GREEN } else { EDGE };
            p.rect_filled(
                body.expand(3.),
                4,
                Color32::from_gray(if on { 34 } else { 24 }),
            );
            let width = if landing == Some(i) { 2. } else { 1. };
            p.rect_stroke(
                body.expand(3.),
                4,
                Stroke::new(width, edge),
                StrokeKind::Outside,
            );
            let selected = self.preview(ui, t.selected(target));
            let (Some(shape), Some(view)) = (&item.shape, views[i]) else {
                if selected.matrix_layout().is_none() {
                    let list = device_zones(target, zones);
                    self.zone_overview(&p, body, &selected, &list, preview);
                }
                continue;
            };
            shape.art.outline(&p, view);
            let board = &shape.board;
            let picks = self.picks.as_ref().filter(|p| item.holds(p));
            let per_cell = selected.matrix_layout().is_some()
                || board.layout.preview_only()
                || selected.reactive();
            let mut zone_colors = BTreeMap::new();
            for (c, r) in &rects[i] {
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
                let stroke = if picks.is_some_and(|p| p.cells.contains(&c.id)) {
                    Stroke::new(if onto_picks { 2.5 } else { 1.5 }, Color32::WHITE)
                } else {
                    Stroke::NONE
                };
                if !shape.art.draw(&p, c.id, view, color, stroke) {
                    p.rect_filled(*r, 1, color);
                    p.rect_stroke(*r, 1, stroke, StrokeKind::Inside);
                }
            }
        }
        if let Some(area) = marquee {
            p.rect_filled(area, 0, Color32::from_rgba_unmultiplied(68, 215, 44, 40));
            p.rect_stroke(area, 0, Stroke::new(1., GREEN), StrokeKind::Inside);
        }
        for (rect, text) in names.iter().flatten() {
            p.rect_filled(*rect, 2, Color32::from_black_alpha(224));
            p.galley(rect.min + Vec2::splat(1.), text.clone(), INK);
        }
        if response.hovered() || response.dragged() {
            ui.ctx()
                .set_cursor_icon(match (panning, response.dragged()) {
                    (true, true) => CursorIcon::Grabbing,
                    (true, false) => CursorIcon::Grab,
                    _ => CursorIcon::Crosshair,
                });
        }
        if enabled && let Some(i) = hot {
            // Two quick clicks on different devices are not a double click. After
            // one elsewhere, egui counts the second click here as the third.
            let again = self.tapped == Some(items[i].drawing);
            let open = again
                && items[i].shape.is_some()
                && (response.double_clicked_by(PointerButton::Primary)
                    || response.triple_clicked_by(PointerButton::Primary));
            if response.clicked() {
                self.tapped = Some(items[i].drawing);
            }
            let (target, name) = (items[i].drawing.target, items[i].drawing.name());
            // A layer for all devices opens only what is connected.
            let open = open && zones.contains_key(&target);
            response.on_hover_text(name);
            if open {
                self.focus_target(target);
            }
        }
    }
}

/// The buttons above the desk. A selection is on one device, so the effect
/// can only move there as a whole or play everywhere.
pub(in super::super) fn quick(ui: &mut Ui, l: &mut Layer, picks: &Option<Picks>) {
    let whole = !l.selection_cleared() && l.mask.is_empty() && l.pixels.is_none();
    if ui
        .add_enabled(!whole, Button::new(tr("Everything")).small())
        .on_hover_text(tr("Play this effect on every light"))
        .clicked()
    {
        l.select_all();
    }
    if ui
        .add_enabled(picks.is_some(), Button::new(tr("Only here")).small())
        .on_hover_text(tr("Play this effect on the selected lights only"))
        .clicked()
        && let Some(picks) = picks
    {
        picks.apply(l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_keep_their_real_relative_size_and_rotation() {
        let (keys, mouse) = (Output::Product(0x226), Output::Product(0xaa));
        let zones = Zones::from([(keys, vec![(5, "Backlight")]), (mouse, vec![(1, "Logo")])]);
        let maps = Maps::new();
        let mut t = Timeline::default();
        let size = |t: &Timeline, target| {
            let items = Canvas::default().desk_items(t, &zones, &maps);
            let item = items.iter().find(|i| i.drawing.target == target).unwrap();
            let shape = item.shape.as_ref().expect("a drawing");
            let real = shape.bounds.size() * unit(shape.board.layout);
            (item.size, real)
        };
        let (large, real) = size(&t, keys);
        assert_eq!(large, real);
        let (small, real) = size(&t, mouse);
        assert_eq!(small, real);
        assert!(large.x > small.x * 2., "{large:?} {small:?}");
        t.rotate(keys, Orientation::Right);
        assert_eq!(size(&t, keys).0, vec2(large.y, large.x));
        assert_eq!(size(&t, mouse).0, small);
    }

    #[test]
    fn neighbors_fit_beside_each_other_and_a_mouse_stays_on_its_mat() {
        let sizes = [vec2(900., 300.), vec2(120., 200.), vec2(700., 560.), PLAIN];
        for count in 1..=12 {
            let ids = (0..count).map(Output::Product).collect();
            let at = crate::studio::ambient::origins(&ids, &BTreeMap::new());
            let devices = at
                .values()
                .enumerate()
                .map(|(i, p)| (pos2(p[0].into(), p[1].into()), sizes[i % 4]))
                .collect::<Vec<_>>();
            let by = spread(&devices);
            let rects = devices
                .iter()
                .map(|(at, size)| Rect::from_center_size((at.to_vec2() * by).to_pos2(), *size))
                .collect::<Vec<_>>();
            for (i, a) in rects.iter().enumerate() {
                assert!(rects[..i].iter().all(|b| !a.intersects(*b)), "{count}");
            }
        }
        let desk = [
            (pos2(-700., 0.), sizes[0]),
            (pos2(600., 0.), sizes[2]),
            (pos2(640., 30.), sizes[1]),
        ];
        let by = spread(&desk);
        let rect =
            |i: usize| Rect::from_center_size((desk[i].0.to_vec2() * by).to_pos2(), desk[i].1);
        assert!(rect(1).contains_rect(rect(2)));
        assert!(!rect(0).intersects(rect(1)));
    }
}
