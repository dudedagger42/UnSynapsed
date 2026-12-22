use super::*;
use crate::catalog::PRODUCTS;

fn sample() -> Stroke {
    let mut rule = Stroke::new(719);
    rule.rows[0].key = 6;
    rule.rows[0].span(0, 2);
    rule.rows[1].key = 7;
    rule.rows[1].span(1, 1);
    rule.rows[2].key = 8;
    rule.rows[2].span(2, 3);
    rule
}
fn trace(levels: &[u8]) -> Vec<(usize, Edge)> {
    let mut travel = Travel::default();
    let mut events = Vec::new();
    let rule = sample();
    for level in levels {
        travel.update(&rule, u16::from(*level) * actuation::TENTH, |id, edge| {
            events.push((id, edge))
        });
    }
    assert!(!travel.held.into_iter().any(|b| b));
    events
}
#[test]
fn fast_press_crosses_both_points_and_releases_before_next_chord() {
    use Edge::*;
    let sequence = [(0, Press), (1, Tap), (0, Release), (2, Press), (2, Release)];
    assert_eq!(trace(&[40, 0]), sequence);
    assert_eq!(
        trace(&[1, 11, 12, 12, 13, 34, 35, 36, 35, 33, 13, 12, 11, 0]),
        sequence
    );
    assert_eq!(trace(&[11, 0]), []);
    assert_eq!(trace(&[12, 13, 0]), [(0, Press), (0, Release)]);
}
#[test]
fn reversing_a_drag_toggles_the_same_hold() {
    let mut r = Row::default();
    r.span(3, 0);
    assert_eq!(
        r.points,
        [Trigger::Hold, Trigger::Hold, Trigger::Hold, Trigger::None]
    );
    r.span(0, 3);
    assert_eq!(r, Row::default());
    r.span(2, 2);
    assert_eq!(r.points[2], Trigger::Tap);
    r.span(2, 2);
    assert_eq!(r, Row::default());
}
#[test]
fn validates_catalog_address_and_each_depth_range() -> Result<()> {
    let p = &PRODUCTS[&719];
    let mut rule = sample();
    let mut map = Mappings::default();
    map.0.insert("KEY_A".into(), Action::Keys(rule.clone()));
    map.validate(p)?;
    let mut prefs = Preferences::new();
    map.clone().save(&mut prefs);
    assert_eq!(Mappings::get(&prefs), Some(&map));
    assert!(map.validate(&PRODUCTS[&742]).is_err());
    rule.levels = Stroke::new(742).levels;
    rule.validate(742)?;
    rule.levels[0] = rule.levels[1];
    assert!(rule.validate(742).is_err());
    assert!(map.validate(&PRODUCTS[&0xa7]).is_err());
    Ok(())
}
