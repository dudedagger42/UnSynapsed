//! Audio and microphone EQs use different frequency tables, even within a
//! single device. The active curve stays in the normal profile fields.
//! Keep modified inactive presets independently so returning to one restores
//! the last edit, including across a restart.
use crate::{
    panels::{Field, Panel},
    product::{Preference, Preferences, preference_key},
};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    customize: bool,
    pub modes: Vec<Mode>,
    #[serde(default)]
    legacy: Vec<String>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Mode {
    pub name: String,
    selected: String,
    pub curves: Vec<(String, Vec<i32>)>,
}
fn normalize(label: &str) -> String {
    let s = label
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_lowercase();
    match s.as_str() {
        "boost" => "micboost".into(),
        "fornite" => "fortnite".into(),
        "counterstrike2" => "csgo".into(),
        _ => s,
    }
}
impl Mode {
    fn find(&self, name: &str) -> Option<usize> {
        let target = normalize(name);
        self.curves.iter().position(|(n, _)| normalize(n) == target)
    }
    fn default_index(&self) -> usize {
        self.find(&self.selected).unwrap_or(0)
    }
}

#[derive(Clone)]
pub struct Editor<'a> {
    pub spec: &'a Spec,
    pub bands: Vec<&'a Field>,
    section: &'a str,
    title: &'a str,
    pub mode: usize,
    selected: Vec<usize>,
    modified: BTreeMap<(usize, usize), Vec<i32>>,
    existing: std::collections::BTreeSet<(usize, usize)>,
}
impl<'a> Editor<'a> {
    pub fn open<'b>(
        section: &'a str,
        panel: &'a Panel,
        get: impl Fn(&str) -> Option<&'b Preference>,
    ) -> Option<Self> {
        let spec = panel.equalizer.as_ref()?;
        let bands = panel
            .fields
            .iter()
            .filter(|f| f.kind == "range" && f.unit == "dB")
            .collect::<Vec<_>>();
        let title = panel.title.as_str();
        let field = |s: &str| get(&preference_key(section, title, s));
        let choice = |s: &str| match field(s) {
            Some(Preference::Choice(c)) => Some(c.as_str()),
            _ => None,
        };
        let page = choice("Preset group");
        let preset = choice("Preset");
        let mode = spec
            .modes
            .iter()
            .position(|m| Some(m.name.as_str()) == page)
            .or_else(|| {
                spec.modes
                    .iter()
                    .position(|m| preset.is_some_and(|x| m.find(x).is_some()))
            })
            .unwrap_or(0);
        let mut selected = Vec::new();
        let mut modified = BTreeMap::new();
        let mut existing = std::collections::BTreeSet::new();
        for (i, m) in spec.modes.iter().enumerate() {
            let label = if i == mode {
                preset
            } else {
                choice(&format!("{} preset", m.name))
            };
            let preset = label
                .and_then(|s| m.find(s))
                .unwrap_or_else(|| m.default_index());
            selected.push(preset);
            for (n, (name, defaults)) in m.curves.iter().enumerate() {
                let mut current = defaults.clone();
                if field(&curve_key(m, name, 0)).is_some() {
                    existing.insert((i, n));
                }
                for (b, f) in bands.iter().enumerate() {
                    let stored = if (i, n) == (mode, preset) {
                        // Previous builds used a common set of labels
                        // for differing hardware frequency grids.
                        if page.is_none() && !spec.legacy.is_empty() {
                            field(&spec.legacy[b])
                        } else {
                            field(&f.label)
                        }
                    } else {
                        field(&curve_key(m, name, b))
                    };
                    if let Some(Preference::Number(v)) =
                        stored.filter(|v| matches!(v,Preference::Number(value) if (f.min..=f.max).contains(value)))
                    {
                        current[b] = *v;
                    }
                }
                if defaults != &current {
                    modified.insert((i, n), current);
                }
            }
        }
        Some(Self {
            spec,
            bands,
            section,
            title,
            mode,
            selected,
            modified,
            existing,
        })
    }
    pub fn group(&self) -> &'a Mode {
        &self.spec.modes[self.mode]
    }
    pub fn index(&self) -> usize {
        self.selected[self.mode]
    }
    pub fn title(&self) -> &'a str {
        &self.group().curves[self.index()].0
    }
    pub fn changed(&self) -> bool {
        self.modified.contains_key(&(self.mode, self.index()))
    }
    pub fn gains(&self) -> &[i32] {
        self.modified
            .get(&(self.mode, self.index()))
            .unwrap_or(&self.group().curves[self.index()].1)
    }
    pub fn choose(&mut self, index: usize) {
        if index < self.group().curves.len() {
            self.selected[self.mode] = index;
        }
    }
    pub fn select(&mut self, group: &str, name: &str) -> bool {
        let Some((mode, index)) = self.locate(group, name) else {
            return false;
        };
        self.mode = mode;
        self.choose(index);
        true
    }
    fn locate(&self, group: &str, name: &str) -> Option<(usize, usize)> {
        self.spec.modes.iter().enumerate().find_map(|(i, mode)| {
            if !group.is_empty() && !mode.name.eq_ignore_ascii_case(group) {
                return None;
            }
            mode.find(name).map(|n| (i, n))
        })
    }
    pub fn set_curve(&mut self, values: Vec<i32>) -> bool {
        if values.len() != self.bands.len()
            || self
                .bands
                .iter()
                .zip(&values)
                .any(|(f, v)| !(f.min..=f.max).contains(v))
        {
            return false;
        }
        let slot = (self.mode, self.index());
        if values == self.group().curves[self.index()].1 {
            self.modified.remove(&slot);
        } else {
            self.modified.insert(slot, values);
        }
        true
    }
    pub fn edit(&mut self, values: Vec<i32>) {
        if self.gains() == values {
            return;
        }
        if !self.spec.customize
            && self.group().name != "Esports"
            && let Some(n) = self.group().find("Custom")
        {
            self.choose(n);
        }
        self.set_curve(values);
    }
    pub fn reset(&mut self) {
        self.modified.remove(&(self.mode, self.index()));
    }
    pub fn preferences(&self) -> Preferences {
        let mut changes = Preferences::new();
        let mut add = |label: &str, v| {
            changes.insert(preference_key(self.section, self.title, label), v);
        };
        add(
            "Preset group",
            Preference::Choice(self.group().name.clone()),
        );
        add("Preset", Preference::Choice(self.title().to_owned()));
        for (f, &n) in self.bands.iter().zip(self.gains()) {
            add(&f.label, Preference::Number(n));
        }
        for (i, m) in self.spec.modes.iter().enumerate() {
            if i != self.mode {
                add(
                    &format!("{} preset", m.name),
                    Preference::Choice(m.curves[self.selected[i]].0.clone()),
                );
            }
            for (n, (name, factory)) in m.curves.iter().enumerate() {
                if let Some(gains) = self
                    .modified
                    .get(&(i, n))
                    .filter(|_| (i, n) != (self.mode, self.index()))
                    .or_else(|| self.existing.contains(&(i, n)).then_some(factory))
                {
                    for (b, &v) in gains.iter().enumerate() {
                        add(&curve_key(m, name, b), Preference::Number(v));
                    }
                }
            }
        }
        changes
    }
}
fn curve_key(m: &Mode, name: &str, b: usize) -> String {
    // Preserve the original storage key when the game label changes.
    let name = if name == "Counter-Strike 2" {
        "CS:GO"
    } else {
        name
    };
    format!("{} / {name} / {b}", m.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::PRODUCTS, panels::for_tab};
    fn load(model: u16, tab: &'static str, fields: &Preferences) -> Editor<'static> {
        let panel = for_tab(model, tab)
            .iter()
            .find(|p| p.equalizer.is_some())
            .unwrap();
        Editor::open(tab, panel, |k| fields.get(k)).unwrap()
    }
    #[test]
    fn reset_an_inactive_then_restored_preset_is_persistent() {
        let restore = |eq: &Editor<'static>| load(1306, "Sound", &eq.preferences());
        let mut eq = load(1306, "Sound", &Preferences::new());
        assert_eq!(eq.title(), "Game");
        let game = eq.gains().to_vec();
        eq.edit(vec![2; 10]);
        assert!(eq.select("standard", "Music"));
        let mut eq = restore(&eq);
        assert!(eq.select("standard", "Game"));
        assert_eq!(eq.gains(), [2; 10]);
        let mut eq = restore(&eq);
        eq.reset();
        assert!(eq.select("standard", "Music"));
        let mut eq = restore(&eq);
        assert!(eq.select("standard", "Game"));
        assert_eq!(eq.gains(), game);
    }
    #[test]
    fn locked_presets_write_a_copy_and_legacy_mic_fields_follow_their_positions() {
        let mut eq = load(1451, "EQ", &Preferences::new());
        eq.edit(vec![3; 10]);
        assert_eq!(eq.title(), "Custom");
        assert!(eq.select("Standard", "Default"));
        assert_eq!(eq.gains(), [0; 10]);
        let legacy = Preferences::from([(
            preference_key("Mic", "Mic Equalizer", "31Hz"),
            Preference::Number(4),
        )]);
        let mic = load(777, "Mic", &legacy);
        assert_eq!(mic.bands[0].label, "250Hz");
        assert_eq!(mic.gains()[0], 4);
        let mut migrated = legacy;
        migrated.extend(mic.preferences());
        assert_eq!(load(777, "Mic", &migrated).gains(), mic.gains());
    }
    #[test]
    fn all_model_curves_fit_the_correct_frequency_grid_and_round_trip() {
        let mut models = std::collections::BTreeSet::new();
        let (mut pages, mut curves) = (0, 0);
        for model in PRODUCTS
            .values()
            .map(|p| p.model)
            .collect::<std::collections::BTreeSet<_>>()
        {
            for tab in ["Mic", "Sound", "EQ"] {
                for p in for_tab(model, tab).iter().filter(|p| p.equalizer.is_some()) {
                    let mut eq = load(model, tab, &Preferences::new());
                    models.insert(model);
                    pages += 1;
                    assert!(eq.spec.legacy.is_empty() || eq.spec.legacy.len() == eq.bands.len());
                    for m in &eq.spec.modes {
                        for (name, v) in &m.curves {
                            assert!(eq.select(&m.name, name));
                            assert_eq!(v.len(), eq.bands.len());
                            assert!(eq.set_curve(v.clone()));
                            assert!(!eq.changed());
                            let restored = load(model, tab, &eq.preferences());
                            assert_eq!(eq.gains(), restored.gains(), "{} / {name}", p.title);
                            assert_eq!(name, restored.title());
                            curves += 1;
                        }
                    }
                }
            }
        }
        assert_eq!((models.len(), pages, curves), (65, 94, 592));
    }
}
