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
                "Product-02B7",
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
    for (name, model) in [("Keys", 0x2b7), ("Mat", 0xc00)] {
        let reason = reason(&original["timelines"][name]);
        assert!(reason.contains(PRODUCTS[&model].name), "{reason}");
    }
    Ok(())
}

#[test]
fn a_desk_this_version_cannot_read_waits_without_taking_the_rest_down() -> Result<()> {
    let mut file = saved();
    assert_eq!(decode(&file)?.desk.len(), 1);
    for desk in [
        json!({"Mouse": [9000, 0]}),
        json!({"Mouse": [1, 2], "Something else": [0, 0]}),
    ] {
        file["desk"] = desk.clone();
        let mut prefs = decode(&file)?;
        assert!(prefs.desk.is_empty() && prefs.timelines.contains_key("Mouse"));
        assert_eq!(prefs.file()?["desk"], desk);
        // Arranging again replaces it.
        prefs.desk.insert(Output::Mouse, [5, 6]);
        assert_eq!(prefs.file()?["desk"], json!({"Mouse": [5, 6]}));
    }
    Ok(())
}

#[test]
fn scenes_for_single_keys_of_the_2023_blade_16_play_again() -> Result<()> {
    let mut file = saved();
    let keys = layer(
        "Product-029F",
        json!({"layout": 1, "cells": [257, 258, 259]}),
    );
    file["timelines"] = json!({"Keys": scene(vec![keys])});
    let prefs = decode(&file)?;
    assert!(prefs.kept.is_empty() && prefs.timelines.contains_key("Keys"));
    assert_eq!(prefs.file()?["timelines"], file["timelines"]);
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
        "Product-02B7": {"Lights": {"layout": 1, "cells": [257]}}
    });
    zones["parts"] = json!({"Mouse": {"Zones": [4]}, "Dock": {"Zones": [1]}});
    let mut file = saved();
    file["timelines"] = json!({"Keys": scene(vec![keys]), "Zones": scene(vec![zones])});
    file[PARTS] = json!({"Keys": {"scene": vec![0; 32], "layers": {}}});
    let prefs = decode(&file)?;
    assert!(!prefs.timelines.contains_key("Keys"));
    // Playable only in a version that keeps both devices.
    assert_eq!(prefs.file()?["timelines"], file["timelines"]);
    assert_eq!(prefs.file()?[PARTS]["Keys"], file[PARTS]["Keys"]);
    assert!(decode(&prefs.file()?)? == prefs);
    // Another scene under this name doesn't take over what belongs to it.
    let mut next = prefs.clone();
    next.timelines.insert("Keys".into(), Timeline::default());
    let next = next.settled()?;
    assert_eq!(next.timelines["Keys"], Timeline::default());
    let written = next.file()?;
    for section in ["timelines", PARTS] {
        let entry = json!({"section": section, "key": "Keys", "value": file[section]["Keys"]});
        let replaced = written[REPLACED].as_array().unwrap();
        assert!(replaced.contains(&entry), "{section}");
    }
    assert!(decode(&written)? == next);
    Ok(())
}

#[test]
fn approvals_and_games_of_a_waiting_scene_stay_saved_but_never_start_it() -> Result<()> {
    let mut file = saved();
    file["startup_lighting"] = json!({
        "Product-02B7": {
            "name": "Keys", "endpoint": "unit", "profile": null, "local": false,
            "content": vec![7; 32]
        }
    });
    let mut game = crate::games::Game::new_link();
    game.scenes.insert(Output::Product(0x2b7), "Keys".into());
    file["games"] = json!({"game.exe": game});
    let prefs = decode(&file)?;
    assert!(prefs.startup_lighting.is_empty());
    // The game stays linked, but its scene isn't there to start.
    assert!(prefs.games.contains_key("game.exe") && prefs.scene_linked("Keys"));
    assert!(!prefs.timelines.contains_key("Keys"));
    let written = prefs.file()?;
    assert_eq!(written["startup_lighting"], file["startup_lighting"]);
    assert_eq!(written["games"], file["games"]);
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
    // Versions with this option use 19 for Device lighting.
    file["show_changelog_after_updates"] = json!(true);
    file["pages"][2] = json!(36);
    let prefs = decode(&file)?;
    assert_eq!(prefs.pages[1], Screen::LightingSettings as usize);
    assert_eq!(prefs.file()?["pages"], file["pages"]);
    // A newer version writes its option after the welcome. A test build that
    // saved the same file later moved it to the start, as an unknown key.
    let pages = r#""pages":[0,19,2,10,11,12,7,1,5]"#;
    let option = r#""show_changelog_after_updates":true"#;
    for (file, page) in [
        (
            format!(r#"{{"schema_version":1,"welcome_complete":true,{option},{pages}}}"#),
            Screen::LightingSettings as usize,
        ),
        (
            format!(r#"{{"schema_version":1,{option},"welcome_complete":true,{pages}}}"#),
            MODULES,
        ),
        // Alphabetical, as this version writes a file with waiting items.
        (
            format!(r#"{{{pages},"schema_version":1,{option},"welcome_complete":true}}"#),
            Screen::LightingSettings as usize,
        ),
    ] {
        assert_eq!(Preferences::decode(Some(file.as_bytes()))?.pages[1], page);
    }
    let mut own = Preferences::default();
    own.pages[1] = Screen::LightingSettings as usize;
    assert!(Preferences::decode(Some(&serde_json::to_vec(&own)?))? == own);
    Ok(())
}

#[test]
fn old_numbers_of_the_mat_never_select_other_lights_or_block_a_save() -> Result<()> {
    let ctx = Context::default();
    let mut game = crate::games::Game::new_link();
    game.scenes.insert(Output::Product(MAT), "Mat".into());
    for cells in [vec![0], vec![6], vec![0, 6]] {
        let lights = json!({"layout": 0, "cells": cells});
        let mut shared = layer("Mouse", Value::Null);
        shared.as_object_mut().unwrap().remove("pixels");
        shared["mask"] = json!([4]);
        shared["parts"] = json!({
            "Mouse": {"Zones": [4]},
            "Product-0C00": {"Lights": lights.clone()}
        });
        for layer in [layer("Product-0C00", lights), shared] {
            for linked in [false, true] {
                let mut file = saved();
                file["timelines"] = json!({"Mat": scene(vec![layer.clone()])});
                if linked {
                    file["games"] = json!({"game.exe": game.clone()});
                }
                let dir = tempfile::tempdir()?;
                let path = dir.path().join("desktop.json");
                std::fs::write(&path, serde_json::to_vec(&file)?)?;
                let mut app = App::workspace(&ctx);
                app.test_desktop(&dir);
                assert!(app.timelines().is_empty());
                let mut next = app.desk.prefs.data.clone();
                next.hide_notices = true;
                assert!(app.store_preferences(next));
                let written: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
                assert_eq!(written["timelines"], file["timelines"]);
                assert!(written.get(PREVIEWS).is_none());
            }
        }
    }
    Ok(())
}

#[test]
fn a_linked_offline_preview_waits_until_its_link_is_gone() -> Result<()> {
    let mut game = crate::games::Game::new_link();
    game.scenes
        .insert(Output::Product(0x005c), "Preview".into());
    let mut file = saved();
    let preview = layer("Product-005C", json!({"layout": 0, "cells": [0x602]}));
    file["timelines"] = json!({"Preview": scene(vec![preview]), "Mouse": playable()});
    file["games"] = json!({"game.exe": game});
    let prefs = decode(&file)?;
    assert_eq!(prefs.timelines.keys().collect::<Vec<_>>(), ["Mouse"]);
    assert_eq!(prefs.file()?["timelines"], file["timelines"]);
    let mut next = prefs.clone();
    next.games.clear();
    let next = next.settled()?;
    assert!(next.kept.is_empty() && next.timelines.contains_key("Preview"));
    assert!(decode(&next.file()?)? == next);
    Ok(())
}

#[test]
fn scenes_for_the_first_firefly_survive_saves_with_and_without_a_link() -> Result<()> {
    // The top corners have numbers that test builds gave to other lights.
    for cells in [vec![0], vec![0, 6], vec![0x803]] {
        let mut file = saved();
        file["timelines"] = json!({});
        file[PREVIEWS] = json!({"Mat": {
            "timeline": scene(vec![layer("Product-0C00", json!({"layout": 0, "cells": cells}))]),
            "visible_in_legacy": false
        }});
        let prefs = decode(&file)?;
        assert!(prefs.kept.is_empty() && prefs.timelines.contains_key("Mat"));
        assert_eq!(prefs.file()?[PREVIEWS], file[PREVIEWS]);
        assert!(decode(&prefs.file()?)? == prefs);
    }
    let mut game = crate::games::Game::new_link();
    game.scenes.insert(Output::Product(MAT), "Mat".into());
    let mut file = saved();
    let lights = layer("Product-0C00", json!({"layout": 0, "cells": [0x803]}));
    file["timelines"] = json!({"Mat": scene(vec![lights])});
    file["games"] = json!({"game.exe": game});
    let prefs = decode(&file)?;
    assert!(prefs.kept.is_empty() && prefs.games["game.exe"].scenes.len() == 1);
    assert_eq!(prefs.file()?["timelines"], file["timelines"]);
    assert!(decode(&prefs.file()?)? == prefs);
    Ok(())
}

#[test]
fn a_replaced_item_moves_aside_in_the_file() -> Result<()> {
    let mut file = saved();
    file["games"] = json!({"game.exe": {"title": 5}});
    file["tested_switches"] = json!({"unit": "all"});
    file["mixer"] = json!("later");
    file["global"] = json!([
        {"chord": {"usage": 58, "mods": 0}, "action": {"Mixer": 1}, "enabled": true}
    ]);
    let prefs = decode(&file)?;
    assert!(prefs.mixer == MixerBank::default() && prefs.global.is_empty());
    assert_eq!(prefs.file()?["global"], file["global"]);
    let mut next = prefs.clone();
    next.games
        .insert("game.exe".into(), crate::games::Game::new_link());
    next.tested_switches.insert("unit".into(), [3].into());
    next.mixer.add(false)?;
    let next = next.settled()?;
    assert!(next.games["game.exe"].while_focused);
    assert!(next.tested_switches["unit"].contains(&3));
    assert!(next.mixer != MixerBank::default());
    let written = next.file()?;
    let replaced = written[REPLACED].as_array().unwrap();
    assert_eq!(replaced.len(), 3);
    for (section, key) in [
        ("games", "game.exe"),
        ("tested_switches", "unit"),
        ("mixer", ""),
    ] {
        let value = if key.is_empty() {
            &file[section]
        } else {
            &file[section][key]
        };
        let entry = json!({"section": section, "key": key, "value": value});
        assert!(replaced.contains(&entry), "{section}");
    }
    // Another start and save neither loses nor repeats them.
    let again = decode(&written)?;
    assert!(again == next);
    assert_eq!(again.file()?[REPLACED], written[REPLACED]);
    Ok(())
}

#[test]
fn names_in_waiting_links_stay_reserved() -> Result<()> {
    let mut file = saved();
    file["games"] = json!({"game.exe": {"title": 5, "scenes": {"Mouse": "Raid"}}});
    file["global"] = json!([
        {"chord": {"usage": 0, "mods": 0}, "action": {"Room": {"Specific": "Rain"}}, "enabled": true}
    ]);
    file["hue"] = json!({"bridge": {"areas": {"1": {"scene": {"Studio": "Party"}, "level": "x"}}}});
    let prefs = decode(&file)?;
    assert!(prefs.games.is_empty() && prefs.global.is_empty() && prefs.hue.empty());
    for name in ["Raid", "Rain", "Party"] {
        assert!(prefs.scene_name_taken(name), "{name}");
        assert!(!prefs.scene_linked(name), "{name}");
    }
    assert!(!prefs.scene_name_taken("Free"));
    assert_eq!(prefs.kept.scene_count(&prefs.timelines), 2);
    Ok(())
}
