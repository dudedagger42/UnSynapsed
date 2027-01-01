//! Where the devices stand on the desk. One arrangement serves every effect.
//! A timeline keeps its own positions only while its effect flows.
use super::*;
use crate::studio::ambient::{Extents, Placement};

pub(in crate::ui) type Desk = BTreeMap<Output, [i16; 2]>;

/// Canvas points per unit of a saved position.
pub(super) const SPACING: f32 = 0.64;
/// The desk is wider than a timeline allows, so three keyboards fit in a row.
const LIMIT: f32 = 4000.;
/// The range that every version accepts inside a timeline.
const FLOW: f32 = 1000.;
/// Clear space beside a neighbor that a moving device snaps to.
const GAP: f32 = 16.;

/// Travels with the window, and is saved by the primary device's preferences.
#[derive(Default)]
pub(in crate::ui) struct Places {
    pub(in crate::ui) desk: Desk,
    changed: bool,
    hold: bool,
}
impl Places {
    /// Hold back the save for one more frame while a key is down. Leaving
    /// the Studio ends the hold, so the change is never lost.
    pub(super) fn set(&mut self, desk: Desk, hold: bool) {
        self.changed |= self.desk != desk;
        self.desk = desk;
        self.hold = hold;
    }
    pub(in crate::ui) fn take_changes(&mut self) -> Option<Desk> {
        if std::mem::take(&mut self.hold) {
            return None;
        }
        std::mem::take(&mut self.changed).then(|| self.desk.clone())
    }
}

pub(in crate::ui) fn valid(desk: &Desk) -> bool {
    desk.len() <= 512
        && desk
            .values()
            .flatten()
            .all(|v| f32::from(v.unsigned_abs()) <= LIMIT)
}
pub(super) fn to_canvas([x, y]: [i16; 2]) -> Pos2 {
    pos2(f32::from(x), f32::from(y)) * SPACING
}
pub(super) fn to_desk(at: Pos2) -> [i16; 2] {
    [at.x, at.y].map(|v| (v / SPACING).round().clamp(-LIMIT, LIMIT) as i16)
}
/// Positions for a flowing effect. Only the distances between devices matter,
/// so move the middle of the desk to zero. Shrink a desk that is still too
/// wide instead of pushing its outer devices together.
pub(super) fn flow(desk: &Desk) -> Desk {
    let axis = |i: usize| {
        let values = || desk.values().map(|p| f32::from(p[i]));
        let low = values().fold(f32::MAX, f32::min);
        let high = values().fold(f32::MIN, f32::max);
        ((low + high) * 0.5, high - low)
    };
    let (x, y) = (axis(0), axis(1));
    let scale = (2. * FLOW / x.1.max(y.1).max(1.)).min(1.);
    let fit = |v: i16, middle: f32| {
        let at = (f32::from(v) - middle) * scale;
        at.round().clamp(-FLOW, FLOW) as i16
    };
    desk.iter()
        .map(|(&t, p)| (t, [fit(p[0], x.0), fit(p[1], y.0)]))
        .collect()
}

/// The same, for lighting that gives some devices an Ambient area of their own.
/// Such an area has to stay inside the field, whatever the desk looks like.
pub(super) fn travel(desk: &Desk, areas: &Extents) -> Desk {
    let mut at = flow(desk);
    for (target, &extent) in areas {
        if let Some(center) = at.get_mut(target) {
            let area = Placement {
                center: *center,
                extent,
            };
            *center = area.constrained().center;
        }
    }
    at
}

/// A line where two devices meet: its place on one axis and its length.
pub(super) type Guides = [Option<(f32, Rangef)>; 2];

/// The nudge that lines a moving device up with its neighbors.
pub(super) fn snap(moving: Rect, others: &[Rect], within: f32) -> (Vec2, Guides) {
    let mut shift = Vec2::ZERO;
    let mut guides = [None; 2];
    for axis in 0..2 {
        let side = |r: Rect| (r.min[axis], r.center()[axis], r.max[axis]);
        let across = |r: Rect| Rangef::new(r.min[1 - axis], r.max[1 - axis]);
        let (low, middle, high) = side(moving);
        let mut best = within;
        for &other in others {
            let (l, m, h) = side(other);
            let (own, span) = (across(moving), across(other));
            let mut pairs = vec![(low, l, l), (high, h, h), (middle, m, m)];
            // A gap only makes sense between neighbors.
            if own.expand(GAP).intersection(span).span() >= 0. {
                pairs.extend([(low, h + GAP, h), (high, l - GAP, l)]);
            }
            for (from, to, line) in pairs {
                let by = to - from;
                if by.abs() < best || by.abs() <= within && guides[axis].is_none() {
                    best = by.abs();
                    shift[axis] = by;
                    let line_span = Rangef::new(own.min.min(span.min), own.max.max(span.max));
                    guides[axis] = Some((line, line_span));
                }
            }
        }
    }
    (shift, guides)
}

/// Room for a new device beside the ones that already have a place.
pub(super) fn free_spot(size: Vec2, placed: &[Rect]) -> Pos2 {
    const AISLE: f32 = 46.;
    let all = placed.iter().fold(Rect::NOTHING, |r, p| r.union(*p));
    if !all.is_finite() {
        return Pos2::ZERO;
    }
    pos2(
        all.right() + AISLE + size.x * 0.5,
        all.bottom() - size.y * 0.5,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_change_is_saved_once_the_hold_ends() {
        let mut places = Places::default();
        let desk: Desk = [(Output::Mouse, [1, 2])].into();
        places.set(desk.clone(), true);
        assert!(places.take_changes().is_none());
        assert_eq!(places.take_changes(), Some(desk));
        assert!(places.take_changes().is_none());
    }

    fn at(x: f32, y: f32) -> Rect {
        Rect::from_center_size(pos2(x, y), vec2(100., 40.))
    }
    #[test]
    fn snapping_finds_edges_centers_and_gaps_only_when_close() {
        let fixed = [at(0., 0.)];
        // Right of the fixed device: its edge is at 50, plus the gap.
        let (by, guides) = snap(at(121., 3.), &fixed, 8.);
        assert_eq!(by, vec2(-5., -3.));
        assert_eq!(guides[0].unwrap().0, 50.);
        assert_eq!(guides[1].unwrap().0, -20.);
        // Above, a little to the left: the edges line up.
        let tall = Rect::from_center_size(pos2(-24., -60.), vec2(60., 40.));
        let (by, guides) = snap(tall, &fixed, 8.);
        assert_eq!(by, vec2(4., 4.));
        assert_eq!(guides[0].unwrap().0, -50.);
        assert_eq!(snap(at(300., 90.), &fixed, 8.), (Vec2::ZERO, [None, None]));
        // Lined up already: no nudge, but the guide still shows it.
        let (by, guides) = snap(at(0., 200.), &fixed, 8.);
        assert_eq!(by, Vec2::ZERO);
        assert!(guides[0].is_some() && guides[1].is_none());
    }

    #[test]
    fn flow_positions_keep_the_distances_within_the_saved_range() {
        let t = Output::Product;
        let desk: Desk = [(t(1), [1500, 0]), (t(2), [2500, 40]), (t(3), [2000, 0])].into();
        let positions = flow(&desk);
        assert_eq!(positions[&t(1)], [-500, -20]);
        assert_eq!(positions[&t(2)], [500, 20]);
        let wide: Desk = [(t(1), [-4000, 0]), (t(2), [4000, 0]), (t(3), [0, 400])].into();
        let positions = flow(&wide);
        assert_eq!(positions[&t(1)], [-1000, -50]);
        assert_eq!(positions[&t(3)], [0, 50]);
        assert!(flow(&Desk::new()).is_empty());
        assert!(valid(&wide));
        assert!(!valid(&[(t(1), [4001, 0])].into()));
        assert!(!valid(&[(t(1), [i16::MIN, 0])].into()));
        let timeline = Timeline {
            positions,
            ..Default::default()
        };
        timeline.validate().unwrap();
    }

    #[test]
    fn an_ambient_area_stays_valid_wherever_its_device_goes() {
        let (a, b) = (Output::Product(1), Output::Product(2));
        let desk: Desk = [(a, [-3000, 0]), (b, [3000, 200])].into();
        let extents: Extents = [(b, [900, 500])].into();
        let positions = travel(&desk, &extents);
        assert_eq!(positions[&a], flow(&desk)[&a]);
        assert_eq!(positions[&b][0], 550);
        let timeline = Timeline {
            positions,
            extents,
            ..Default::default()
        };
        timeline.validate().unwrap();
        assert_eq!(travel(&desk, &Extents::new()), flow(&desk));
    }

    #[test]
    fn a_new_device_gets_a_free_place() {
        let placed = [at(0., 0.), at(200., 30.)];
        let size = vec2(300., 200.);
        let new = Rect::from_center_size(free_spot(size, &placed), size);
        assert!(placed.iter().all(|r| !r.intersects(new)));
        assert_eq!(free_spot(size, &[]), Pos2::ZERO);
    }
}
