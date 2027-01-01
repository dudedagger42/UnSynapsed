//! A saved item this version can't read must not take the whole file down.
//! It moves to a key of its own, out of every list a device, game or shortcut
//! reads from. Unknown keys survive every save, restore and older version, so
//! nothing is lost. Each new version tries to put the items back once.
use super::scene_options::{EXTENSION, LAYOUTS, PREVIEWS};
use super::*;
use serde_json::{Map, Value};

const KEY: &str = "set_aside_v1";

// Scenes come before everything that belongs to one. Permissions, opt-outs
// and audio settings are missing on purpose. Without them the app could do
// more than the user allowed, so they still reject the file.
const MAPS: &[&str] = &[
    "scenes",
    "timelines",
    EXTENSION,
    PREVIEWS,
    LAYOUTS,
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

#[derive(Serialize, Deserialize)]
struct Item {
    section: String,
    /// The name of a map entry. List entries have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    /// The version that could not use it.
    version: String,
    value: Value,
}

impl Item {
    fn new(section: &str, key: Option<String>, value: Value) -> Self {
        Self {
            // A save writes the current name of a renamed section.
            section: match section {
                "headset_restore" => "device_restore",
                name => name,
            }
            .into(),
            key,
            version: crate::update::CURRENT.into(),
            value,
        }
    }
    fn known(&self) -> bool {
        match self.key {
            Some(_) => MAPS.contains(&self.section.as_str()),
            None => LISTS.contains(&self.section.as_str()),
        }
    }
}

fn items(saved: Option<&Value>) -> Vec<Item> {
    saved
        .and_then(|v| Vec::deserialize(v).ok())
        .unwrap_or_default()
}

impl Preferences {
    fn set_aside(&self) -> Vec<Item> {
        items(self.extensions.get(KEY))
    }

    pub(super) fn has_items_aside(&self) -> bool {
        self.extensions.contains_key(KEY)
    }

    /// Lighting names stay taken, so a later version can put the scene back.
    pub(super) fn scenes_aside(&self) -> std::collections::BTreeSet<String> {
        self.set_aside()
            .into_iter()
            .filter(|i| {
                ["scenes", "timelines", PREVIEWS, LAYOUTS].contains(&i.section.as_str())
                    && i.key
                        .as_ref()
                        .is_some_and(|k| !self.timelines.contains_key(k))
            })
            .filter_map(|i| i.key)
            .collect()
    }
}

/// Read the file and set aside only what can't be read.
pub(super) fn read(bytes: &[u8]) -> Result<Preferences> {
    let all = Preferences::parse(bytes);
    if all.as_ref().is_ok_and(|p| {
        p.set_aside()
            .iter()
            .all(|i| i.version == crate::update::CURRENT)
    }) {
        return all;
    }
    match sort(bytes) {
        Some(rest) => Preferences::parse(&rest).or(all),
        None => all,
    }
}

fn sort(bytes: &[u8]) -> Option<Vec<u8>> {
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
    let waiting = items(file.get(KEY));
    let mut aside = Vec::new();
    for &section in MAPS {
        sort_map(&mut file, section, &mut aside);
    }
    for &section in LISTS {
        sort_list(&mut file, section, &mut aside);
    }
    for mut item in waiting {
        if item.version == crate::update::CURRENT || !put_back(&mut file, &item) {
            item.version = crate::update::CURRENT.into();
            aside.push(item);
        }
    }
    if aside.is_empty() {
        file.remove(KEY);
    } else {
        file.insert(KEY.into(), serde_json::to_value(aside).ok()?);
    }
    serde_json::to_vec(&file).ok()
}

fn sort_map(file: &mut Map<String, Value>, section: &str, aside: &mut Vec<Item>) {
    let Some(Value::Object(all)) = file.get(section).cloned() else {
        return;
    };
    // The options of a scene would be dropped if they loaded without it.
    let waits = |key: &String| {
        section == EXTENSION
            && aside
                .iter()
                .any(|i| i.section == "timelines" && i.key.as_ref() == Some(key))
    };
    if !all.keys().any(waits) && usable(file, section, Value::Object(all.clone())) {
        return;
    }
    let mut good = Map::new();
    let mut bad = Vec::new();
    for (key, value) in all {
        let alone = Map::from_iter([(key.clone(), value.clone())]);
        if !waits(&key) && usable(file, section, Value::Object(alone)) {
            good.insert(key, value);
        } else {
            bad.push(Item::new(section, Some(key), value));
        }
    }
    aside.extend(bad);
    file.insert(section.into(), Value::Object(good));
}

fn sort_list(file: &mut Map<String, Value>, section: &str, aside: &mut Vec<Item>) {
    let Some(Value::Array(all)) = file.get(section).cloned() else {
        return;
    };
    if usable(file, section, Value::Array(all.clone())) {
        return;
    }
    // Two entries can also exclude each other. The first one stays.
    let mut good = Vec::new();
    for value in all {
        good.push(value);
        if !usable(file, section, Value::Array(good.clone())) {
            aside.extend(good.pop().map(|value| Item::new(section, None, value)));
        }
    }
    file.insert(section.into(), Value::Array(good));
}

/// Anything saved since under the same name wins.
fn put_back(file: &mut Map<String, Value>, item: &Item) -> bool {
    if !item.known() {
        return false;
    }
    let section = item.section.as_str();
    let next = match &item.key {
        Some(key) => {
            if section == EXTENSION
                && file
                    .get("timelines")
                    .is_none_or(|scenes| scenes.get(key).is_none())
            {
                return false;
            }
            let Value::Object(mut all) = file
                .get(section)
                .cloned()
                .unwrap_or_else(|| Map::new().into())
            else {
                return false;
            };
            if all.contains_key(key) {
                return false;
            }
            all.insert(key.clone(), item.value.clone());
            Value::Object(all)
        }
        None => {
            let Value::Array(mut all) = file
                .get(section)
                .cloned()
                .unwrap_or_else(|| Vec::<Value>::new().into())
            else {
                return false;
            };
            all.push(item.value.clone());
            Value::Array(all)
        }
    };
    let fits = usable(file, section, next.clone());
    if fits {
        file.insert(section.into(), next);
    }
    fits
}

/// Would these items load on their own? This runs the same checks as the whole
/// file, so a new check in `Preferences::parse` applies here as well.
fn usable(file: &Map<String, Value>, section: &str, items: Value) -> bool {
    let related = match section {
        "timelines" => Some("scenes"),
        EXTENSION => Some("timelines"),
        LAYOUTS => Some(PREVIEWS),
        "global" => Some("mixer"),
        _ => None,
    };
    let mut small = Map::new();
    if let Some((name, value)) = related.and_then(|name| file.get_key_value(name)) {
        small.insert(name.clone(), value.clone());
    }
    small.insert(section.into(), items);
    serde_json::to_vec(&small).is_ok_and(|bytes| Preferences::parse(&bytes).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decode(file: &Value) -> Result<Preferences> {
        Preferences::decode(Some(&serde_json::to_vec(file)?))
    }

    // One playable scene, and one for lights that no version has.
    fn saved() -> Result<Value> {
        let mut prefs = Preferences::default();
        let mut layer = crate::studio::Layer::new(crate::studio::Kind::Static, 4000);
        layer.target = Some(crate::studio::Output::Mouse);
        let scene = crate::studio::Timeline {
            length: 4000,
            layers: vec![layer],
            ..Default::default()
        };
        prefs.timelines.insert("Mouse".into(), scene);
        prefs.welcome_complete = true;
        prefs.scenes.insert("Day".into(), Light::default());
        let mut file = serde_json::to_value(&prefs)?;
        let mut keys = file["timelines"]["Mouse"].clone();
        keys["layers"][0]["target"] = json!("Product-029F");
        keys["layers"][0]["pixels"] = json!({"layout": 200, "cells": [60000]});
        file["timelines"]["Keys"] = keys;
        Ok(file)
    }

    #[test]
    fn one_unreadable_scene_waits_and_every_save_keeps_it() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("desktop.json");
        let original = saved()?;
        assert!(Preferences::parse(&serde_json::to_vec(&original)?).is_err());
        std::fs::write(&path, serde_json::to_vec_pretty(&original)?)?;
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        app.test_desktop(&dir);
        assert!(!app.devices.desktop_unavailable);
        let prefs = &app.desk.prefs.data;
        assert!(prefs.manage_lighting && prefs.welcome_complete);
        // Everything that plays, links or exports a scene reads this list.
        assert_eq!(prefs.timelines.keys().collect::<Vec<_>>(), ["Mouse"]);
        assert!(prefs.scene_name_taken("Keys"));
        assert!(prefs.scenes_aside().contains("Keys"));
        for hidden in [true, false] {
            let mut next = app.desk.prefs.data.clone();
            next.hide_notices = hidden;
            assert!(app.store_preferences(next));
            let file: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
            assert_eq!(file["hide_notices"], hidden);
            assert_eq!(file[KEY][0]["value"], original["timelines"]["Keys"]);
            assert!(decode(&file)? == app.desk.prefs.data);
        }
        Ok(())
    }

    #[test]
    fn unreadable_shortcuts_games_and_playback_are_set_aside_alone() -> Result<()> {
        let link = |action: Value| json!({"chord": {"usage": 4, "mods": 1}, "action": action, "enabled": true});
        let playback = json!({"buttons": {}, "paused": true});
        let mut file = saved()?;
        file["scenes"]["Odd"] = json!({"effect": 250, "rgb": [1, 2, 3]});
        file["local_playback"] = json!({"555": playback.clone(), "99999": playback});
        file["games"] = json!({"broken.exe": {"title": 5}});
        // The second link repeats the keys of the first. The third is unknown.
        file["global"] = json!([
            link(json!({"Room": "Up"})),
            link(json!({"Room": "Down"})),
            link(json!({"Teleport": 1}))
        ]);
        let prefs = decode(&file)?;
        assert_eq!(prefs.scenes.keys().collect::<Vec<_>>(), ["Day"]);
        assert_eq!(prefs.local_playback.keys().collect::<Vec<_>>(), [&555]);
        assert!(prefs.games.is_empty());
        assert_eq!(prefs.global.len(), 1);
        let aside = prefs.set_aside();
        for (section, key, value) in [
            ("scenes", Some("Odd"), &file["scenes"]["Odd"]),
            ("timelines", Some("Keys"), &file["timelines"]["Keys"]),
            (
                "local_playback",
                Some("99999"),
                &file["local_playback"]["99999"],
            ),
            ("games", Some("broken.exe"), &file["games"]["broken.exe"]),
            ("global", None, &file["global"][1]),
            ("global", None, &file["global"][2]),
        ] {
            assert!(
                aside
                    .iter()
                    .any(|i| i.section == section && i.key.as_deref() == key && i.value == *value),
                "{section}"
            );
        }
        assert_eq!(aside.len(), 6);
        // Freeing the keys does not add a shortcut behind the user's back.
        let mut next = prefs;
        next.global.clear();
        assert!(decode(&serde_json::to_value(&next)?)? == next);
        Ok(())
    }

    #[test]
    fn a_new_version_puts_back_what_it_can_read_again() -> Result<()> {
        let mut file = saved()?;
        let good = file["timelines"]["Mouse"].clone();
        let bad = file["timelines"]["Keys"].take();
        file["timelines"].as_object_mut().unwrap().remove("Keys");
        let item = |key: &str, value: &Value| json!({"section": "timelines", "key": key, "version": "0.0.1", "value": value});
        file[KEY] = json!([item("Back", &good), item("Keys", &bad), item("Mouse", &bad)]);
        let prefs = decode(&file)?;
        assert_eq!(
            prefs.timelines.keys().collect::<Vec<_>>(),
            ["Back", "Mouse"]
        );
        assert!(prefs.timelines["Back"] == prefs.timelines["Mouse"]);
        let aside = prefs.set_aside();
        assert_eq!(aside.len(), 2);
        assert!(aside.iter().all(|i| i.version == crate::update::CURRENT));
        // The name of a scene saved since is not listed a second time.
        assert_eq!(
            prefs.scenes_aside().into_iter().collect::<Vec<_>>(),
            ["Keys"]
        );
        assert!(decode(&serde_json::to_value(&prefs)?)? == prefs);
        Ok(())
    }

    #[test]
    fn permissions_opt_outs_and_other_schemas_still_reject_the_file() -> Result<()> {
        for (key, value) in [
            ("lighting_excluded", json!(["029f"])),
            ("gaming_fullscreen_folders", json!(["relative"])),
            ("schema_version", json!(2)),
        ] {
            let mut file = saved()?;
            file[key] = value;
            assert!(decode(&file).is_err(), "{key}");
        }
        Ok(())
    }
}
