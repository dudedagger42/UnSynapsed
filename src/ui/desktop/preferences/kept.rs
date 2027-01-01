//! Saved items this version can't use. They stay out of every list a device,
//! game or shortcut reads from, and go back into the file exactly as they were.
//! A version that understands them again picks them up on its own.
use super::scene_options::{EXTENSION, PARTS, PREVIEWS, SHARED_PREVIEWS, scene_identity};
use super::*;
use crate::studio::{Output, Timeline, layout};
use crate::ui::studio::output_name;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

// Scenes come before everything that names one.
const MAPS: &[&str] = &[
    "scenes",
    "timelines",
    PREVIEWS,
    SHARED_PREVIEWS,
    PARTS,
    EXTENSION,
    "startup_lighting",
    "games",
    "stand",
    "hue",
    "local_playback",
    "media_rows",
    "active_profiles",
    "device_restore",
    "headset_restore",
    "room",
    "tested_switches",
];
const LISTS: &[&str] = &["global", "speaker_pairs", "mouse_settings"];
// These only make sense as a whole. Shortcuts name a mixer preset.
const WHOLE: &[&str] = &[
    "mixer",
    "calibrations",
    "game_lighting_rules",
    "system_audio",
    "desk",
];

/// Where a kept item goes once something newer is saved in its place. No
/// version reads this key, and every version writes it back.
const REPLACED: &str = "set_aside_v1";

/// The Firefly Hard Edition. Test builds before 0.5 numbered its lights 0 to
/// 14. Two of those numbers now belong to other lights.
pub(super) const MAT: u16 = 0x0c00;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Kept {
    maps: BTreeMap<String, BTreeMap<String, Value>>,
    lists: BTreeMap<String, Vec<Value>>,
    whole: BTreeMap<String, Value>,
    /// The playable scenes that kept options belong to, as they were read.
    scenes: BTreeMap<String, [u8; 32]>,
}

impl Kept {
    pub(super) fn is_empty(&self) -> bool {
        self.maps.is_empty() && self.lists.is_empty() && self.whole.is_empty()
    }

    pub(super) fn names_scene(&self, name: &str) -> bool {
        ["scenes", "timelines", PREVIEWS, SHARED_PREVIEWS]
            .iter()
            .any(|section| {
                self.maps
                    .get(*section)
                    .is_some_and(|m| m.contains_key(name))
            })
    }

    /// Does a waiting game, shortcut or approval start a scene of this name?
    /// It must not attach to another scene once it works again.
    pub(super) fn links_scene(&self, name: &str) -> bool {
        let items = |section: &str| self.maps.get(section).into_iter().flat_map(|m| m.values());
        items("games").any(|game| mentions(&game["scenes"], name))
            || items("startup_lighting").any(|item| item["name"] == name)
            || items("stand")
                .chain(items("hue"))
                .any(|item| mentions(item, name))
            || self
                .lists
                .get("global")
                .is_some_and(|links| links.iter().any(|link| mentions(&link["action"], name)))
    }

    /// Waiting Studio scenes that aren't partly playable under their name.
    pub(super) fn studio_count(&self, playable: &BTreeMap<String, Timeline>) -> usize {
        self.studio()
            .map(|(name, _)| name)
            .filter(|name| !playable.contains_key(*name))
            .collect::<BTreeSet<_>>()
            .len()
    }

    pub(super) fn scene_count(&self, playable: &BTreeMap<String, Timeline>) -> usize {
        self.studio_count(playable) + self.maps.get("scenes").map_or(0, BTreeMap::len)
    }

    /// Studio scenes by name, as they were saved.
    fn studio(&self) -> impl Iterator<Item = (&String, &Value)> {
        let section = move |name: &str| self.maps.get(name).into_iter().flatten();
        section("timelines").chain(
            section(PREVIEWS)
                .chain(section(SHARED_PREVIEWS))
                .map(|(name, v)| (name, &v["timeline"])),
        )
    }

    /// Kept options only fit the scene they were saved with. Was it edited,
    /// renamed or replaced since? Loading them beside another one drops them.
    fn outdated(&self, file: &Map<String, Value>, name: &str) -> bool {
        let now = file.get("timelines").and_then(|all| all.get(name));
        match self.scenes.get(name) {
            Some(read) => now.and_then(scene_identity) != Some(*read),
            None => now.is_some_and(|now| {
                let waiting = self.maps.get("timelines").and_then(|m| m.get(name));
                waiting != Some(now) && self.studio().any(|(waiting, _)| waiting == name)
            }),
        }
    }

    /// List the scenes that wait for another version, each with the reason.
    pub(super) fn rows(&self, ui: &mut Ui, playable: &BTreeMap<String, Timeline>) {
        for (name, scene) in self.studio() {
            if !playable.contains_key(name) {
                ui.add_enabled(false, Button::selectable(false, name.as_str()))
                    .on_disabled_hover_text(reason(scene));
            }
        }
    }

    /// Anything saved since in the same place wins. The kept item then moves
    /// to a key of its own.
    pub(super) fn put_back(&self, file: &mut Value) {
        let Some(file) = file.as_object_mut() else {
            return;
        };
        let outdated: BTreeSet<_> = [PARTS, EXTENSION]
            .into_iter()
            .filter_map(|section| self.maps.get(section))
            .flat_map(|items| items.keys())
            .filter(|name| self.outdated(file, name))
            .collect();
        let mut replaced = Vec::new();
        for (section, item) in &self.whole {
            match file.get(section) {
                None => {
                    file.insert(section.clone(), item.clone());
                }
                Some(new) if new == item => {}
                Some(_) => replaced.push((section, "", item)),
            }
        }
        for (section, items) in &self.maps {
            let slot = file
                .entry(section.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(slot) = slot.as_object_mut() {
                let options = matches!(section.as_str(), PARTS | EXTENSION);
                for (key, item) in items {
                    match slot.get(key) {
                        None if options && outdated.contains(key) => {
                            replaced.push((section, key.as_str(), item));
                        }
                        None => {
                            slot.insert(key.clone(), item.clone());
                        }
                        Some(new) if new == item => {}
                        Some(_) => replaced.push((section, key.as_str(), item)),
                    }
                }
            }
        }
        for (section, items) in &self.lists {
            let slot = file
                .entry(section.clone())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(slot) = slot.as_array_mut() {
                slot.extend(items.iter().cloned());
            }
        }
        for (section, key, item) in replaced {
            let all = file
                .entry(REPLACED)
                .or_insert_with(|| Value::Array(Vec::new()));
            let entry = serde_json::json!({"section": section, "key": key, "value": item});
            if let Some(all) = all.as_array_mut()
                && !all.contains(&entry)
            {
                all.push(entry);
            }
        }
    }
}

fn mentions(item: &Value, name: &str) -> bool {
    match item {
        Value::String(text) => text == name,
        Value::Array(items) => items.iter().any(|item| mentions(item, name)),
        Value::Object(items) => items.values().any(|item| mentions(item, name)),
        _ => false,
    }
}

/// Every selection of single lights in a saved layer, also in its parts.
fn selections(layer: &Value) -> Vec<(Output, layout::Selection)> {
    let read = |target: &Value, lights: &Value| {
        let target = Output::deserialize(target).ok()?;
        Some((target, layout::Selection::deserialize(lights).ok()?))
    };
    let mut all = Vec::from_iter(read(&layer["target"], &layer["pixels"]));
    if let Some(parts) = layer["parts"].as_object() {
        all.extend(
            parts
                .iter()
                .filter_map(|(target, part)| read(&target.as_str().into(), &part["Lights"])),
        );
    }
    all
}

fn layers(scene: &Value) -> impl Iterator<Item = &Value> {
    scene["layers"].as_array().into_iter().flatten()
}

// Since 0.5 a selection on this mat is only written to the preview section, so
// one inside a timeline with nothing but old numbers is from a test build.
fn renumbered(target: Output, saved: &layout::Selection) -> bool {
    target == Output::Product(MAT) && saved.layout == 0 && saved.cells.iter().all(|id| *id < 15)
}

fn reason(scene: &Value) -> String {
    let device = layers(scene)
        .flat_map(selections)
        .find_map(|(target, saved)| {
            let Output::Product(model) = target else {
                return None;
            };
            let fits = !renumbered(target, &saved)
                && layout::design::find(model, saved.layout).is_some_and(|map| {
                    map.individual_lights() && saved.cells.is_subset(&map.all())
                });
            (!fits).then(|| output_name(target))
        });
    match device {
        Some(device) => trf!(
            "Uses lights that this version can’t control one by one on {0}. The scene stays saved, but can’t play.",
            device
        ),
        None => tr("This version can’t play this scene. It stays saved unchanged.").into(),
    }
}

/// Read the file. One item this version can't use never takes the rest down.
pub(super) fn read(bytes: &[u8]) -> Result<Preferences> {
    let mut aside = BTreeSet::new();
    loop {
        let prefs = attempt(bytes, &aside)?;
        // A scene that can't be written would block every later save.
        let stuck: Vec<_> = prefs
            .unwritable_previews()
            .filter(|name| !aside.contains(*name))
            .cloned()
            .collect();
        if stuck.is_empty() {
            return Ok(prefs);
        }
        aside.extend(stuck);
    }
}

fn attempt(bytes: &[u8], aside: &BTreeSet<String>) -> Result<Preferences> {
    let all = Preferences::parse(bytes, Kept::default());
    // These load, but wrongly. An effect on several devices would forget the
    // others on the next save, and the lights of the mat got new numbers.
    let doubtful = [&b"\"parts\""[..], &b"\"Product-0C00\""[..]]
        .iter()
        .any(|text| bytes.windows(text.len()).any(|w| w == *text));
    if all.is_ok() && !doubtful && aside.is_empty() {
        return all;
    }
    match sift(bytes, aside) {
        Some((rest, kept)) => Preferences::parse(&rest, kept),
        None => all,
    }
}

/// Did a version without the Device lighting page write this file last? Those
/// test builds used its number for Modules. They kept the changelog option of
/// a newer version, but wrote it with the other unknown keys at the start.
pub(super) fn before_device_lighting(bytes: &[u8]) -> bool {
    struct Keys(Vec<String>);
    impl<'de> Deserialize<'de> for Keys {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
            struct Order;
            impl<'de> serde::de::Visitor<'de> for Order {
                type Value = Keys;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                    f.write_str("settings")
                }
                fn visit_map<A: serde::de::MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> std::result::Result<Keys, A::Error> {
                    let mut keys = Vec::new();
                    while let Some((key, _)) = map.next_entry::<String, serde::de::IgnoredAny>()? {
                        keys.push(key);
                    }
                    Ok(Keys(keys))
                }
            }
            d.deserialize_map(Order)
        }
    }
    let Ok(Keys(keys)) = serde_json::from_slice(bytes) else {
        return false;
    };
    let at = |name: &str| keys.iter().position(|key| key == name);
    let Some(option) = at("show_changelog_after_updates") else {
        return true;
    };
    // A file with items set aside is written in alphabetical order, where the
    // schema never comes first.
    at("schema_version") == Some(0) && at("welcome_complete").is_some_and(|own| option < own)
}

/// Split off every item that fails on its own, and the timelines named in
/// `aside`. None if there's no such item.
fn sift(bytes: &[u8], aside: &BTreeSet<String>) -> Option<(Vec<u8>, Kept)> {
    let Value::Object(mut file) = serde_json::from_slice(bytes).ok()? else {
        return None;
    };
    // The format of another schema is unknown. Leave that file alone.
    if file
        .get("schema_version")
        .is_some_and(|v| v.as_u64() != Some(1))
    {
        return None;
    }
    let mut kept = Kept::default();
    for &section in WHOLE {
        if let Some(item) = file.get(section).cloned()
            && !usable(&file, section, item.clone())
        {
            file.remove(section);
            kept.whole.insert(section.into(), item);
        }
    }
    for &section in MAPS {
        let items = match file.remove(section) {
            Some(Value::Object(items)) => items,
            Some(other) => {
                file.insert(section.into(), other);
                continue;
            }
            None => continue,
        };
        // Options and start-up approvals belong to a scene. Loading them
        // without it would drop them on the next save.
        let away: BTreeSet<String> = if matches!(section, PARTS | EXTENSION | "startup_lighting") {
            kept.studio()
                .map(|(name, _)| name)
                .filter(|name| {
                    file.get("timelines")
                        .is_none_or(|all| all.get(name.as_str()).is_none())
                })
                .cloned()
                .collect()
        } else {
            BTreeSet::new()
        };
        let away = if section == "timelines" { aside } else { &away };
        let waits = |key: &str, item: &Value| {
            let scene = if matches!(section, "timelines" | PARTS | EXTENSION) {
                Some(key)
            } else {
                item["name"].as_str()
            };
            !away.is_empty() && scene.is_some_and(|name| away.contains(name))
        };
        if !items.iter().any(|(key, item)| waits(key, item))
            && usable(&file, section, Value::Object(items.clone()))
        {
            file.insert(section.into(), Value::Object(items));
            continue;
        }
        let mut good = Map::new();
        for (key, item) in items {
            let alone = Map::from_iter([(key.clone(), item.clone())]);
            if !waits(&key, &item) && usable(&file, section, Value::Object(alone)) {
                good.insert(key, item);
            } else {
                // A save writes the current name of a renamed section.
                let section = match section {
                    "headset_restore" => "device_restore",
                    name => name,
                };
                kept.maps
                    .entry(section.into())
                    .or_default()
                    .insert(key, item);
            }
        }
        file.insert(section.into(), Value::Object(good));
    }
    for &section in LISTS {
        let Some(Value::Array(items)) = file.get(section).cloned() else {
            continue;
        };
        // Preset numbers of a waiting mixer mean nothing in the default one.
        let mixer = kept.whole.contains_key("mixer");
        let unmixed = |item: &Value| mixer && !item["action"]["Mixer"].is_null();
        if !items.iter().any(unmixed) && usable(&file, section, Value::Array(items.clone())) {
            continue;
        }
        // Two entries can also exclude each other. The first one stays.
        let mut good = Vec::new();
        for item in items {
            let waits = unmixed(&item);
            good.push(item);
            if waits || !usable(&file, section, Value::Array(good.clone())) {
                kept.lists
                    .entry(section.into())
                    .or_default()
                    .extend(good.pop());
            }
        }
        file.insert(section.into(), Value::Array(good));
    }
    if kept.is_empty() {
        return None;
    }
    let options = [PARTS, EXTENSION]
        .into_iter()
        .filter_map(|section| kept.maps.get(section))
        .flat_map(|items| items.keys());
    kept.scenes = options
        .filter_map(|name| {
            let scene = file.get("timelines")?.get(name)?;
            Some((name.clone(), scene_identity(scene)?))
        })
        .collect();
    Some((serde_json::to_vec(&file).ok()?, kept))
}

/// Would these items load on their own? This runs the same checks as the whole
/// file, so a new check in `Preferences::parse` applies here as well.
fn usable(file: &Map<String, Value>, section: &str, items: Value) -> bool {
    let misread = |item: &Value| match section {
        "timelines" => {
            loses_parts(item)
                || layers(item)
                    .flat_map(selections)
                    .any(|(target, saved)| renumbered(target, &saved))
        }
        PREVIEWS | SHARED_PREVIEWS => loses_parts(&item["timeline"]),
        _ => false,
    };
    if items.as_object().is_some_and(|m| m.values().any(misread)) {
        return false;
    }
    let mut small = Map::new();
    let related = match section {
        "timelines" => Some("scenes"),
        PARTS | EXTENSION => Some("timelines"),
        "global" => Some("mixer"),
        _ => None,
    };
    if let Some((name, value)) = related.and_then(|name| file.get_key_value(name)) {
        small.insert(name.clone(), value.clone());
    }
    small.insert(section.into(), items);
    serde_json::to_vec(&small)
        .is_ok_and(|bytes| Preferences::parse(&bytes, Kept::default()).is_ok())
}

/// An effect saved for several devices that this version would cut down to one.
fn loses_parts(scene: &Value) -> bool {
    let Ok(read) = Timeline::deserialize(scene) else {
        return false;
    };
    let Ok(written) = serde_json::to_value(read) else {
        return false;
    };
    layers(scene).enumerate().any(|(n, layer)| {
        layer["parts"].as_object().is_some_and(|p| !p.is_empty())
            && written["layers"][n]["parts"].is_null()
    })
}

#[cfg(test)]
mod tests;
