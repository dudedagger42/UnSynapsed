//! Host-side retriggering for the first generation of optical switches.
//! Only explicit local settings enter a reviewed game session. This table
//! is never passed to the firmware's separate analog assignment command.
use super::*;
use crate::{
    catalog::onboard::actuation::{self as table, Key, Tuning},
    product::{Input, Preferences},
};
use anyhow::Context;

pub fn supported(pid: u16) -> bool {
    matches!(pid, 0x244 | 0x266 | 0x282)
}

pub fn eligible(p: &Product, b: &Input) -> bool {
    supported(p.pid) && depth::sensor(p, b).is_some() && depth::original(p, b).is_ok()
}

#[derive(Clone, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Settings(pub BTreeMap<String, Key>);
fn field() -> String {
    preference_key("Actuation", "Rapid Trigger", "Local switches")
}

impl Settings {
    pub fn read(prefs: &Preferences) -> Self {
        if let Some(Preference::LocalSwitches(keys)) = prefs.get(&field()) {
            keys.clone()
        } else {
            Self::default()
        }
    }
    pub fn validate(&self, p: &Product) -> Result<()> {
        ensure!(
            supported(p.pid) && !self.0.is_empty() && self.0.len() <= p.layout().buttons.len(),
            "Unknown local switch table"
        );
        let mut seen = BTreeSet::new();
        for (id, key) in &self.0 {
            let b = p
                .layout()
                .buttons
                .iter()
                .find(|b| b.id == *id && eligible(p, b))
                .context("Unsupported local switch")?;
            let scan = depth::sensor(p, b).context("Unknown position")?;
            ensure!(
                seen.insert(scan)
                    && key.release.is_none()
                    && key.point.is_some_and(|n| (15..=36).contains(&n))
                    && key
                        .rapid
                        .is_none_or(|r| (1..=10).contains(&r.down) && (1..=10).contains(&r.up))
                    && (p.pid == 0x244 || key.rapid.is_some()),
                "Invalid local switch response"
            );
        }
        Ok(())
    }
    pub fn save(self, p: &Product, prefs: &mut Preferences) -> Result<()> {
        if self.0.is_empty() {
            prefs.remove(&field());
        } else {
            self.validate(p)?;
            prefs.insert(field(), Preference::LocalSwitches(self));
        }
        Ok(())
    }
    /// On keyboards, a fresh read of press depth takes precedence over
    /// the saved copy. The keypad has no onboard table to read.
    pub fn combine(&self, data: &mut Tuning) {
        for (id, v) in &self.0 {
            let k = data.keys.entry(id.clone()).or_default();
            if k.point.is_none() {
                k.point = v.point;
            }
            k.rapid = v.rapid;
        }
    }
    /// Separate a single edit into a host rule and an optional firmware
    /// change. Turning Rapid Trigger off never writes an assignment.
    pub fn split(&mut self, p: &Product, current: &Tuning, edit: &mut Tuning) {
        if !supported(p.pid) {
            return;
        }
        edit.keys.retain(|id, delta| {
            let change = delta.rapid.take();
            if let Some(b) = p.layout().buttons.iter().find(|b| b.id == *id)
                && eligible(p, b)
            {
                let point = delta
                    .point
                    .or_else(|| current.keys.get(id).and_then(|k| k.point))
                    .unwrap_or_else(|| table::standard(p.model));
                let rapid = change.or_else(|| self.0.get(id).and_then(|k| k.rapid));
                if p.pid == 0x244 || rapid.is_some() {
                    self.0.insert(
                        id.clone(),
                        Key {
                            point: Some(point),
                            release: None,
                            rapid,
                        },
                    );
                }
            }
            p.pid != 0x244 && delta.point.is_some()
        });
    }
    pub(crate) fn armed(&self, p: &Product) -> impl Iterator<Item = (&str, Key)> {
        let fixed = p.pid == 0x244;
        self.0.iter().filter_map(move |(id, k)| {
            (k.rapid.is_some_and(|r| r.enabled) || (fixed && k.point != Some(15)))
                .then_some((id.as_str(), *k))
        })
    }
}

/// Track a local high until a release and then a local low until the
/// next press. Units are ten-thousandths of a mm to avoid rounding across
/// the configured sensitivity. A fully released key forgets both extrema.
#[derive(Default, Clone, Copy)]
pub(crate) struct Motion {
    high: u16,
    low: Option<u16>,
    held: bool,
}
impl Motion {
    pub(crate) fn update(&mut self, key: Key, depth: u16) -> Option<depth::Edge> {
        let point = u16::from(key.point?) * 1000;
        let rapid = key.rapid.filter(|r| r.enabled);
        if depth == 0 {
            let held = self.held;
            *self = Self::default();
            return held.then_some(depth::Edge::Release);
        }
        if self.held {
            self.high = self.high.max(depth);
            let release = rapid.map_or_else(
                || depth <= point.saturating_sub(1000),
                |r| self.high.saturating_sub(depth) >= u16::from(r.up) * 1000,
            );
            if release {
                self.held = false;
                self.low = rapid.map(|_| depth);
                return Some(depth::Edge::Release);
            }
        } else {
            let press = if let (Some(low), Some(r)) = (&mut self.low, rapid) {
                *low = (*low).min(depth);
                depth.saturating_sub(*low) >= u16::from(r.down) * 1000
            } else {
                depth >= point
            };
            if press {
                self.held = true;
                self.high = depth;
                self.low = None;
                return Some(depth::Edge::Press);
            }
        }
        None
    }
    pub(crate) fn held(&self) -> bool {
        self.held
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use depth::Edge::*;
    use table::Rapid;
    #[test]
    fn reversal_uses_the_selected_direction_and_resets_on_return() {
        let mut state = Motion::default();
        let mut k = Key {
            point: Some(22),
            rapid: Some(Rapid {
                enabled: true,
                up: 2,
                down: 5,
            }),
            ..Default::default()
        };
        let visits = [
            21000, 22000, 31200, 29201, 29200, 28600, 28500, 33499, 33500, 32500, 0, 19000, 22000,
            0,
        ];
        let log: Vec<_> = visits
            .into_iter()
            .enumerate()
            .filter_map(|(i, v)| state.update(k, v).map(|e| (i, e)))
            .collect();
        assert_eq!(
            log,
            [
                (1, Press),
                (4, Release),
                (8, Press),
                (10, Release),
                (12, Press),
                (13, Release)
            ]
        );
        k.rapid = None;
        assert_eq!(state.update(k, 26000), Some(Press));
        assert_eq!(state.update(k, 21200), None);
        assert_eq!(state.update(k, 21000), Some(Release));
        assert_eq!(state.update(k, 21999), None);
        assert_eq!(state.update(k, 22000), Some(Press));
        assert_eq!(state.update(k, 0), Some(Release));
    }
    #[test]
    fn local_switches_never_enter_an_onboard_save() -> Result<()> {
        for pid in [0x244, 0x266, 0x282] {
            let p = &crate::catalog::PRODUCTS[&pid];
            let mut live = Tuning::default();
            let mut set = Settings::default();
            live.keys.insert(
                "KEY_W".into(),
                Key {
                    point: Some(25),
                    ..Default::default()
                },
            );
            let rapid = Rapid {
                enabled: true,
                up: 3,
                down: 6,
            };
            let mut edit = Tuning::default();
            edit.keys.insert(
                "KEY_W".into(),
                Key {
                    rapid: Some(rapid),
                    ..Default::default()
                },
            );
            set.split(p, &live, &mut edit);
            assert!(edit.empty());
            assert_eq!(set.0["KEY_W"].point, Some(25));
            let mut prefs = Preferences::default();
            set.clone().save(p, &mut prefs)?;
            let cfg: Preferences = serde_json::from_str(&serde_json::to_string(&prefs)?)?;
            let clean = Settings::read(&cfg);
            clean.validate(p)?;
            assert_eq!(clean, set);
            assert_eq!(Tuning::get(&cfg), None);
            assert!(clean.validate(&crate::catalog::PRODUCTS[&719]).is_err());
            edit.keys.insert(
                "KEY_W".into(),
                Key {
                    point: Some(19),
                    ..Default::default()
                },
            );
            set.split(p, &live, &mut edit);
            assert_eq!(edit.empty(), pid == 0x244);
            assert_eq!(set.0["KEY_W"].point, Some(19));
            assert_eq!(set.0["KEY_W"].rapid, Some(rapid));
            set.0.get_mut("KEY_W").unwrap().point = Some(0);
            assert!(set.validate(p).is_err());
        }
        Ok(())
    }
}
