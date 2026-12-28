//! Saved items this version can't use. They stay out of every list a device,
//! game or shortcut reads from, and go back into the file exactly as they were.
//! A version that understands them again picks them up on its own.
use super::scene_options::{EXTENSION, PREVIEWS};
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
    EXTENSION,
    "startup_lighting",
    "games",
    "local_playback",
    "media_rows",
    "active_profiles",
    "device_restore",
    "headset_restore",
    "room",
    "tested_switches",
];
const LISTS: &[&str] = &["global", "speaker_pairs", "mouse_settings"];

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Kept {
    maps: BTreeMap<String, BTreeMap<String, Value>>,
    lists: BTreeMap<String, Vec<Value>>,
}

impl Kept {
    pub(super) fn is_empty(&self) -> bool {
        self.maps.is_empty() && self.lists.is_empty()
    }

    pub(super) fn names_scene(&self, name: &str) -> bool {
        ["scenes", "timelines", PREVIEWS].iter().any(|section| {
            self.maps
                .get(*section)
                .is_some_and(|m| m.contains_key(name))
        })
    }

    /// Studio scenes by name, as they were saved.
    fn studio(&self) -> impl Iterator<Item = (&String, &Value)> {
        let section = move |name: &str| self.maps.get(name).into_iter().flatten();
        section("timelines").chain(section(PREVIEWS).map(|(name, v)| (name, &v["timeline"])))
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

    /// Anything the user saved since under the same name wins.
    pub(super) fn put_back(&self, file: &mut Value) {
        let Some(file) = file.as_object_mut() else {
            return;
        };
        for (section, items) in &self.maps {
            let slot = file
                .entry(section.clone())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Some(slot) = slot.as_object_mut() {
                for (key, item) in items {
                    slot.entry(key.clone()).or_insert_with(|| item.clone());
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
    }
}

fn reason(scene: &Value) -> String {
    let device = scene["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|layer| {
            let target = Output::deserialize(&layer["target"]).ok()?;
            let Output::Product(model) = target else {
                return None;
            };
            let saved = layout::Selection::deserialize(&layer["pixels"]).ok()?;
            let fits = layout::design::find(model, saved.layout)
                .is_some_and(|map| map.individual_lights() && saved.cells.is_subset(&map.all()));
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
    let all = Preferences::parse(bytes, Kept::default());
    // An effect on several devices still loads where only one is supported,
    // but the next save would forget the others.
    let parts = bytes.windows(7).any(|w| w == b"\"parts\"");
    if all.is_ok() && !parts {
        return all;
    }
    match sift(bytes) {
        Some((rest, kept)) => Preferences::parse(&rest, kept),
        None => all,
    }
}

pub(super) fn has_key(bytes: &[u8], key: &str) -> bool {
    serde_json::from_slice::<BTreeMap<String, serde::de::IgnoredAny>>(bytes)
        .is_ok_and(|file| file.contains_key(key))
}

/// Split off every item that fails on its own. None if there's no such item.
fn sift(bytes: &[u8]) -> Option<(Vec<u8>, Kept)> {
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
        let away: BTreeSet<String> = if matches!(section, EXTENSION | "startup_lighting") {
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
        let waits = |key: &str, item: &Value| {
            let scene = if section == EXTENSION {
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
        if usable(&file, section, Value::Array(items.clone())) {
            continue;
        }
        // Two entries can also exclude each other. The first one stays.
        let mut good = Vec::new();
        for item in items {
            good.push(item);
            if !usable(&file, section, Value::Array(good.clone())) {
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
    Some((serde_json::to_vec(&file).ok()?, kept))
}

/// Would these items load on their own? This runs the same checks as the whole
/// file, so a new check in `Preferences::parse` applies here as well.
fn usable(file: &Map<String, Value>, section: &str, items: Value) -> bool {
    if matches!(section, "timelines" | PREVIEWS)
        && items.as_object().is_some_and(|items| {
            items.values().any(|item| {
                loses_parts(if section == PREVIEWS {
                    &item["timeline"]
                } else {
                    item
                })
            })
        })
    {
        return false;
    }
    let mut small = Map::new();
    let related = match section {
        "timelines" => Some("scenes"),
        EXTENSION => Some("timelines"),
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
    scene["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .any(|(n, layer)| {
            layer["parts"].as_object().is_some_and(|p| !p.is_empty())
                && written["layers"][n]["parts"].is_null()
        })
}

#[cfg(test)]
mod tests;
