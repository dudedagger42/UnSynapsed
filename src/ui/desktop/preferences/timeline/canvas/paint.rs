//! How devices and their lights look. Selecting lights uses the plain cells,
//! so nothing here decides what a click hits.
use super::desk::unit;
use super::*;

const BODY: Color32 = Color32::from_gray(20);
/// Keys smaller than this are filled with their color, as a rim would be all
/// there is to see.
const SMALL: f32 = 7.;

/// Fill the device behind its lights.
pub(super) fn body(p: &Painter, art: &art::Drawing<'_>, view: art::View, bounds: Rect) {
    if !art.fill(p, view, BODY) {
        p.rect_filled(on_screen(view, bounds).expand(3.), 5, BODY);
    }
    art.outline(p, view);
}

fn on_screen(view: art::View, r: Rect) -> Rect {
    Rect::from_two_pos(view.point(r.min), view.point(r.max))
}

/// The color of the letters on a dark key.
pub(super) fn ink(color: Color32) -> Color32 {
    if color.r().max(color.g()).max(color.b()) < 40 {
        Color32::from_gray(110)
    } else {
        color.lerp_to_gamma(Color32::WHITE, 0.38)
    }
}

pub(super) struct Lights {
    keyboard: bool,
    strips: BTreeMap<u16, Vec<Rect>>,
    unit: f32,
}
impl Lights {
    pub(super) fn new(layout: &Layout) -> Self {
        Self {
            keyboard: layout.rows > 1 && layout.visible().filter(|c| c.key.is_some()).count() > 8,
            strips: edge_strips(layout),
            unit: unit(layout),
        }
    }
    /// A dark key with a colored rim, instead of a plain lit area.
    pub(super) fn is_cap(&self, cell: &Cell, r: Rect) -> bool {
        self.keyboard && cell.key.is_some() && r.width().min(r.height()) >= SMALL
    }
    pub(super) fn draw(
        &self,
        p: &Painter,
        art: &art::Drawing<'_>,
        view: art::View,
        (cell, r): (&Cell, Rect),
        color: Color32,
        mark: Stroke,
    ) {
        if self.is_cap(cell, r) {
            let scale = view.scale / self.unit;
            let rim = Stroke::new(
                (1.3 * scale).clamp(0.8, 2.2),
                Color32::from_gray(44).lerp_to_gamma(color, 0.85),
            );
            let dark = Color32::from_gray(15);
            if art.draw(p, cell.id, view, dark, rim) {
                // A tall Enter key has its own contour.
                if mark != Stroke::NONE {
                    art.draw(p, cell.id, view, Color32::TRANSPARENT, mark);
                }
                return;
            }
            let round = (3.5 * scale).clamp(1., 7.) as u8;
            let cap = r.shrink((1.4 * scale).clamp(0.6, 2.5));
            p.rect(cap, round, dark, rim, StrokeKind::Inside);
            // The raised top of a key sits slightly toward the back.
            let edge = (3. * scale).clamp(1., 6.);
            let top = Rect::from_min_max(
                cap.min + vec2(edge, edge * 0.8),
                cap.max - vec2(edge, edge * 1.6),
            );
            if top.width() > 5. && top.height() > 5. {
                p.rect_filled(top, round, Color32::from_gray(25));
            }
            if mark != Stroke::NONE {
                p.rect_stroke(r, round, mark, StrokeKind::Inside);
            }
            return;
        }
        if let Some(strips) = self.strips.get(&cell.id) {
            let strips = || strips.iter().map(|&s| on_screen(view, s));
            // Mark both strips of a corner before filling them, so no line
            // crosses the joint.
            if mark != Stroke::NONE {
                for s in strips() {
                    p.rect_stroke(s, 1, mark, StrokeKind::Outside);
                }
            }
            for s in strips() {
                p.rect_filled(s, 1, color);
            }
            return;
        }
        if !art.draw(p, cell.id, view, color, mark) {
            p.rect_filled(r, 2, color);
            if mark != Stroke::NONE {
                p.rect_stroke(r, 2, mark, StrokeKind::Inside);
            }
        }
    }
}

/// A mat without contours names the whole corner of its light strip as one
/// box. Follow the edge instead, as thin as the rest of the strip.
fn edge_strips(layout: &Layout) -> BTreeMap<u16, Vec<Rect>> {
    let mut strips = BTreeMap::new();
    if layout.visible().any(|c| c.key.is_some()) || art::for_layout(layout).bounds().is_some() {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::Orientation;

    fn drawn(map: &Layout, turn: Orientation, color: Color32, mark: Stroke) -> FullOutput {
        crate::ui::offscreen_frame(&Context::default(), RawInput::default(), |ui| {
            let art = art::for_layout(map);
            let [w, h] = map.size.map(f32::from);
            let bounds = Rect::from_min_size(Pos2::ZERO, vec2(w, h));
            let view = art::View::centered(pos2(400., 300.), bounds, unit(map), turn);
            let lights = Lights::new(map);
            body(ui.painter(), &art, view, bounds);
            for (cell, r) in display_cells(map, view) {
                lights.draw(ui.painter(), &art, view, (cell, r), color, mark);
            }
        })
    }
    fn rects(frame: &FullOutput) -> Vec<&epaint::RectShape> {
        let shapes = frame.shapes.iter();
        let rects = shapes.filter_map(|s| match &s.shape {
            Shape::Rect(r) => Some(r),
            _ => None,
        });
        rects.collect()
    }

    #[test]
    fn keys_are_dark_with_a_rim_in_their_color() {
        let map = layout::find(619, 1).unwrap();
        let color = Color32::from_rgb(200, 30, 60);
        let mark = Stroke::new(2., Color32::WHITE);
        let frame = drawn(map, Orientation::Upright, color, mark);
        let rects = rects(&frame);
        let rim = Color32::from_gray(44).lerp_to_gamma(color, 0.85);
        let keys = map.visible().filter(|c| c.key.is_some()).count();
        let caps = rects.iter().filter(|r| r.stroke.color == rim).count();
        assert!(caps > 60 && caps <= keys, "{caps} of {keys}");
        let marks = rects.iter().filter(|r| r.stroke == mark).count();
        assert!(marks >= caps, "every selected key keeps its mark");
    }

    #[test]
    fn the_corners_of_a_mat_follow_its_edge_in_every_rotation() {
        let map = layout::design::find(0x0c00, 0).unwrap();
        let corners = edge_strips(map);
        assert!(!corners.is_empty());
        assert!(corners.values().any(|edges| edges.len() == 2));
        let color = Color32::from_rgb(200, 30, 60);
        for turn in Orientation::ALL {
            let frame = drawn(map, turn, color, Stroke::NONE);
            let lit = rects(&frame).into_iter().filter(|r| r.fill == color);
            let mut count = 0;
            for r in lit {
                let thin = r.rect.width().min(r.rect.height());
                assert!(thin < 14., "{turn:?} {:?}", r.rect);
                count += 1;
            }
            assert!(count >= map.visible().count());
        }
    }
}
