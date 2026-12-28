use super::*;
use serde_json::json;

// One layer exactly as test-blackwidow-11 wrote it.
fn layer(target: &str, pixels: Value) -> Value {
    json!({
        "name": "Static",
        "kind": "Static",
        "visible": true,
        "opacity": 100,
        "blend": "Normal",
        "mask": [],
        "target": target,
        "pixels": pixels,
        "angle": 0,
        "start": 0,
        "end": 4000,
        "reverse": false,
        "stops": {"0": [0, 255, 0], "1000": [0, 0, 255]}
    })
}

fn scene(layers: Vec<Value>) -> Value {
    json!({"length": 4000, "level": 35, "layers": layers})
}

fn playable() -> Value {
    let mut layer = layer("Mouse", Value::Null);
    layer.as_object_mut().unwrap().remove("pixels");
    scene(vec![layer])
}

// The whole file of that build, without the changelog options of 0.5.
fn saved() -> Value {
    json!({
        "schema_version": 1,
        "welcome_complete": true,
        "manage_lighting": true,
        "game_lighting": false,
        "tab_order": ["devices", "studio"],
        "tab_memory": {"last": "studio", "spots": {}},
        "desk": {"Product-029F": [120, -40]},
        "accent": [0, 200, 90],
        "start_in_tray": false,
        "hide_notices": false,
        "shortcuts": true,
        "key_navigation": true,
        "pages": [0, 19, 2, 10, 11, 12, 7, 1, 5],
        "scenes": {},
        "pause_linked_inputs": false,
        "timelines": {
            // Single keys on a keyboard that this version lights by zone.
            "Keys": scene(vec![layer(
                "Product-029F",
                json!({"layout": 1, "cells": [257, 258, 259]}),
            )]),
            // All fifteen lights of the mat, numbered 0 to 14.
            "Mat": scene(vec![layer(
                "Product-0C00",
                json!({"layout": 0, "cells": (0..15).collect::<Vec<_>>()}),
            )]),
            "Mouse": playable()
        }
    })
}

fn decode(file: &Value) -> Result<Preferences> {
    Preferences::decode(Some(&serde_json::to_vec(file)?))
}

#[test]
fn scenes_for_lights_this_version_lacks_wait_without_taking_the_rest_down() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("desktop.json");
    let original = saved();
    std::fs::write(&path, serde_json::to_vec_pretty(&original)?)?;
    let ctx = Context::default();
    let mut app = App::workspace(&ctx);
    app.test_desktop(&dir);
    assert!(!app.devices.desktop_unavailable);
    assert!(app.desk.prefs.data.manage_lighting && app.desk.prefs.data.welcome_complete);
    // Everything that plays, links or exports a scene reads this list.
    assert_eq!(app.timelines().keys().collect::<Vec<_>>(), ["Mouse"]);
    for name in ["Keys", "Mat"] {
        assert!(app.desk.prefs.data.scene_name_taken(name));
    }
    // Every later save works, and leaves the scenes as they were.
    for hidden in [true, false] {
        let mut next = app.desk.prefs.data.clone();
        next.hide_notices = hidden;
        assert!(app.store_preferences(next));
        let file: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        assert_eq!(file["hide_notices"], hidden);
        for key in ["timelines", "tab_order", "tab_memory", "desk", "accent"] {
            assert_eq!(file[key], original[key], "{key}");
        }
    }
    let prefs = &app.desk.prefs.data;
    let frame = crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
        prefs.kept.rows(ui, &prefs.timelines);
    });
    for (name, shown) in [("Keys", true), ("Mat", true), ("Mouse", false)] {
        let found = frame
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == name));
        assert_eq!(found, shown, "{name}");
    }
    for (name, model) in [("Keys", 0x29f), ("Mat", 0xc00)] {
        let reason = reason(&original["timelines"][name]);
        assert!(reason.contains(PRODUCTS[&model].name), "{reason}");
    }
    Ok(())
}

#[test]
fn effects_on_several_devices_never_lose_a_device() -> Result<()> {
    let mut keys = layer("Mouse", Value::Null);
    let l = keys.as_object_mut().unwrap();
    l.remove("pixels");
    l.insert("mask".into(), json!([4]));
    let mut zones = keys.clone();
    keys["parts"] = json!({
        "Mouse": {"Zones": [4]},
        "Product-029F": {"Lights": {"layout": 1, "cells": [257]}}
    });
    zones["parts"] = json!({"Mouse": {"Zones": [4]}, "Dock": {"Zones": [1]}});
    let mut file = saved();
    file["timelines"] = json!({"Keys": scene(vec![keys]), "Zones": scene(vec![zones])});
    let prefs = decode(&file)?;
    assert!(!prefs.timelines.contains_key("Keys"));
    // Playable only in a version that keeps both devices.
    assert_eq!(prefs.file()?["timelines"], file["timelines"]);
    assert!(decode(&prefs.file()?)? == prefs);
    Ok(())
}

#[test]
fn approvals_and_games_of_a_waiting_scene_stay_saved_but_never_start_it() -> Result<()> {
    let mut file = saved();
    file["startup_lighting"] = json!({
        "Product-029F": {
            "name": "Keys", "endpoint": "unit", "profile": null, "local": false,
            "content": vec![7; 32]
        }
    });
    let prefs = decode(&file)?;
    assert!(prefs.startup_lighting.is_empty());
    let written = prefs.file()?;
    assert_eq!(written["startup_lighting"], file["startup_lighting"]);
    assert_eq!(written["timelines"], file["timelines"]);
    Ok(())
}

#[test]
fn one_unusable_shortcut_scene_or_playback_entry_is_set_aside_alone() -> Result<()> {
    let link = |action: Value| json!({"chord": {"usage": 4, "mods": 1}, "action": action, "enabled": true});
    let mut file = saved();
    file["scenes"] = json!({
        "Day": serde_json::to_value(Light::default())?,
        "Odd": {"effect": 250, "rgb": [1, 2, 3], "alt": [0, 0, 0],
                "level": 50, "speed": 1, "reverse": false}
    });
    let playback = json!({"buttons": {}, "paused": true});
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
    let written = prefs.file()?;
    for key in ["scenes", "local_playback", "games", "global", "timelines"] {
        assert_eq!(written[key], file[key], "{key}");
    }
    // Removing the first link leaves room for its twin. The editor then holds
    // exactly what the next start reads.
    let mut next = prefs.clone();
    next.global.clear();
    let next = next.settled()?;
    assert_eq!(next.global.len(), 1);
    assert!(next.global != prefs.global);
    assert!(decode(&next.file()?)? == next);
    Ok(())
}

#[test]
fn an_unreadable_permission_or_schema_still_rejects_the_file() {
    let mut file = saved();
    file["lighting_excluded"] = json!(["029f"]);
    assert!(decode(&file).is_err());
    let mut file = saved();
    file["schema_version"] = json!(2);
    assert!(decode(&file).is_err());
}

#[test]
fn the_modules_shortcut_of_test_builds_never_opens_device_lighting() -> Result<()> {
    let mut file = saved();
    assert_eq!(decode(&file)?.pages[1], MODULES);
    // Only 0.5 and later write this option, where 19 is Device lighting.
    file["show_changelog_after_updates"] = json!(true);
    file["pages"][2] = json!(36);
    let prefs = decode(&file)?;
    assert_eq!(prefs.pages[1], Screen::LightingSettings as usize);
    assert_eq!(prefs.file()?["pages"], file["pages"]);
    Ok(())
}
