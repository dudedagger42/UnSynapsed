use super::*;
use crate::{
    bindings::{ActionKind, Binding, Sequence, Step},
    model::{DOCK, NAGA_V2, Profile, Slot, Target, WIRED, route},
    product::{Profiles, StageOptions},
};
use serde_json::{Value, json};

fn sample() -> Library {
    let mut p = Profile {
        name: "Tournament".into(),
        ..Profile::default()
    };
    p.maps.insert(
        2,
        Binding {
            kind: ActionKind::MacroRepeat,
            value: 503,
            ..Binding::default()
        },
    );
    p.macro_names.insert(2, "Intro".into());
    p.maps.insert(3, Binding::default());
    let mut lib = Library {
        profiles: vec![p, Profile::default()],
        macros: vec![
            Sequence {
                name: "Intro".into(),
                steps: vec![Step::Macro("Tap".into())],
            },
            Sequence {
                name: "Tap".into(),
                steps: vec![Step::Down(4), Step::Up(4)],
            },
            Sequence {
                name: "Private".into(),
                steps: vec![Step::Text("Not shared".into())],
            },
        ],
        onboard: [(1, "Tournament".into())].into(),
        stored_slots: [(1, Slot::named(1, "Mouse name"))].into(),
        selected: [(Target::Mouse, "Tournament".into())].into(),
        ..Library::default()
    };
    let folder = lib.folders.add(&[], "Favorites").unwrap();
    lib.folders.place("Tap", &folder).unwrap();
    lib
}

#[test]
fn imported_device_profiles_cannot_shadow_live_editor_names() -> Result<()> {
    for (pid, target, name) in [
        (WIRED, Target::Mouse, "On mouse"),
        (DOCK, Target::Dock, "On dock"),
    ] {
        let dir = tempfile::tempdir()?;
        let profile = Profile {
            name: name.into(),
            target,
            ..Profile::default()
        };
        let source = Library {
            profiles: vec![profile.clone()],
            ..Library::default()
        };
        let mut before = Library::default();
        before.profiles.push(Profile {
            name: format!("{name} (imported)"),
            low: 20,
            ..profile
        });
        let path = File::library(&source, pid)?.export(dir.path())?;
        let import = |lib: &Library| File::open(&path, Some(pid))?.merge(lib, route(DOCK).model);
        let (result, _) = import(&before)?;
        assert_eq!(result.profiles.len(), 2);
        assert_eq!(result.profiles[1].name, format!("{name} (imported) (2)"));
        assert_eq!(import(&result)?.0, result);
    }
    Ok(())
}

#[test]
fn profile_selection_carries_dependencies_and_never_slot_ids_or_launch_privileges() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = sample();
    let mut file = File::library(&source, WIRED)?;
    file.options.rows[1].select(false);
    let path = file.export(dir.path())?;
    let text = fs::read_to_string(&path)?;
    for secret in [
        "Not shared",
        "Private",
        "Desktop",
        "Mouse name",
        "503",
        "stored_slots",
        "onboard",
    ] {
        assert!(!text.contains(secret), "{secret}");
    }
    assert!(File::open(&path, Some(DOCK)).is_err());
    let file = File::open(&path, Some(WIRED))?;
    let (imported, _) = file.merge(&Library::default(), route(DOCK).model)?;
    assert_eq!(imported.macros.len(), 2);
    assert_eq!(imported.profiles.len(), 1);
    let p = &imported.profiles[0];
    assert_eq!(p.maps[&2].value, 0);
    assert_eq!(p.macro_names[&2], "Intro");
    assert_eq!(imported.folders.entries["Tap"], vec!["Favorites"]);
    assert!(
        imported.stored_slots.is_empty()
            && imported.onboard.is_empty()
            && imported.selected.is_empty()
    );
    assert_eq!(
        File::open(&path, None)?
            .merge(&imported, route(DOCK).model)?
            .0,
        imported
    );
    Ok(())
}

#[test]
fn omitting_a_macro_drops_its_binding_and_unused_dependencies_on_either_side() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = sample();
    for on_export in [true, false] {
        let mut file = File::library(&source, WIRED)?;
        if on_export {
            file.options.rows[0].assignments[0].enabled = false;
        }
        let folder = dir.path().join(if on_export { "export" } else { "import" });
        let path = file.export(&folder)?;
        let mut selected = File::open(&path, None)?;
        if !on_export {
            selected.options.rows[0].assignments[0].enabled = false;
        }
        let (imported, _) = selected.merge(&Library::default(), route(DOCK).model)?;
        assert!(imported.macros.is_empty() && imported.folders.is_empty());
        assert_eq!(
            imported.profiles[0]
                .maps
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            vec![3]
        );
        assert!(imported.profiles[0].macro_names.is_empty());
    }
    Ok(())
}

#[test]
fn same_name_different_steps_relink_through_nested_call_and_keep_local_selection() -> Result<()> {
    let mut before = sample();
    before.macros[1].steps = vec![Step::Down(7), Step::Up(7)];
    let (after, _) = File::library(&sample(), WIRED)?.merge(&before, route(DOCK).model)?;
    assert_eq!(before.onboard, after.onboard);
    assert_eq!(before.selected, after.selected);
    assert_eq!(before.stored_slots, after.stored_slots);
    assert_eq!(&after.profiles[..before.profiles.len()], &before.profiles);
    let new = after.profiles.last().unwrap();
    assert_eq!(new.name, "Tournament (2)");
    assert_eq!(new.macro_names[&2], "Intro (2)");
    let seq = after.macros.iter().find(|s| s.name == "Intro (2)").unwrap();
    assert_eq!(seq.steps, vec![Step::Macro("Tap (2)".into())]);
    assert_eq!(
        File::library(&sample(), WIRED)?
            .merge(&after, route(DOCK).model)?
            .0,
        after
    );
    Ok(())
}

#[test]
fn catalog_rejects_malformed_stages_wrong_sensor_and_slot_claims() -> Result<()> {
    use crate::catalog::Value as Setting;
    let dir = tempfile::tempdir()?;
    let mut p = Profiles::default();
    let key = "Default".to_owned();
    p.settings
        .entry(key.clone())
        .or_default()
        .entry(NAGA_V2)
        .or_default()
        .insert(
            "DPI stages".into(),
            Setting::Stages {
                count: 1,
                active: 1,
                dpi: [[500; 2]; 5],
            },
        );
    p.stage_options.entry(key).or_default().insert(
        NAGA_V2,
        StageOptions {
            disabled: vec![[800; 2]],
            active: 0,
            split: vec![true],
            ..Default::default()
        },
    );
    let mut lib = Library::default();
    lib.products.insert(NAGA_V2, p);
    let path = File::library(&lib, NAGA_V2)?.export(dir.path())?;
    let content: Value = serde_json::from_slice(&fs::read(&path)?)?;
    let (back, _) = File::open(&path, None)?.merge(&lib, route(DOCK).model)?;
    assert_eq!(back, lib);
    for (pointer, v) in [
        (format!("/stages/{NAGA_V2}/active"), json!(1)),
        (
            format!("/settings/{NAGA_V2}/DPI stages/Stages/count"),
            json!(0),
        ),
        (
            format!("/settings/{NAGA_V2}/DPI stages/Stages/dpi/0/0"),
            json!(50000),
        ),
        (
            format!("/settings/{NAGA_V2}/DPI stages"),
            json!({"Rotation":[false,0]}),
        ),
    ] {
        let mut modified = content.clone();
        *modified["profiles"][0]["Controls"]
            .pointer_mut(&pointer)
            .unwrap() = v;
        fs::write(&path, serde_json::to_vec(&modified)?)?;
        assert!(File::open(&path, None).is_err(), "{pointer}");
    }
    let mut modified = content;
    modified["stored_slots"] = json!({"1":"Profile"});
    fs::write(&path, serde_json::to_vec(&modified)?)?;
    assert!(File::open(&path, None).is_err());
    Ok(())
}

#[test]
fn switchblade_profile_keeps_icons_and_bindings_together_only_on_matching_models() -> Result<()> {
    use crate::catalog::switchblade::{KEY, Screens, Target as Display};
    use crate::product::{Assignment, Preference};

    let dir = tempfile::tempdir()?;
    for pid in [0x0114, 0x0116] {
        let mut lib = Library::default();
        let set = lib.products.entry(pid).or_default();
        let mut screens = Screens::blank(Display::PANEL);
        let key = Display::keys().last().unwrap();
        screens.set(key, Screens::blank(key).get(key).cloned())?;
        set.preferences
            .entry("Default".into())
            .or_default()
            .insert(KEY.into(), Preference::Switchblade(Box::new(screens)));
        set.entries.get_mut("Default").unwrap()[0]
            .insert("SWITCHBLADE_10".into(), Assignment::default());
        let path = File::library(&lib, pid)?.export(dir.path())?;
        let (back, _) = File::open(&path, Some(pid))?.merge(&lib, route(DOCK).model)?;
        assert_eq!(back, lib);
        assert!(File::open(&path, Some(0x0210)).is_err());
        let mut data: Value = serde_json::from_slice(&fs::read(&path)?)?;
        for bad in 0..3 {
            let mut import = data.clone();
            let item = &mut import["profiles"][0]["Controls"];
            match bad {
                0 => item["buttons"].as_array_mut().unwrap().swap(0, 1),
                1 => {
                    let screens = item["preferences"]
                        .as_object_mut()
                        .unwrap()
                        .remove(KEY)
                        .unwrap();
                    item["preferences"]["typo"] = screens;
                }
                _ => item["preferences"][KEY] = json!({"Choice": "Other"}),
            }
            fs::write(&path, serde_json::to_vec(&import)?)?;
            assert!(File::open(&path, None).is_err());
        }
        data["model"] = json!(0x0210);
        data["profiles"][0]["Controls"]["buttons"] = json!([{}, {}]);
        fs::write(&path, serde_json::to_vec(&data)?)?;
        assert!(File::open(&path, None).is_err());
    }
    Ok(())
}

#[test]
fn local_stage_profile_round_trip_validates_the_sensor_and_active_row() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pid = 0x46;
    let mut lib = Library::default();
    let set = lib.products.entry(pid).or_default();
    set.stage_options
        .entry("Default".into())
        .or_default()
        .insert(
            pid,
            StageOptions {
                local: vec![[800; 2], [1600; 2]],
                active: 1,
                ..Default::default()
            },
        );
    set.settings
        .entry("Default".into())
        .or_default()
        .entry(pid)
        .or_default()
        .insert("DPI".into(), crate::catalog::Value::Dpi(1600, 1600));
    let path = File::library(&lib, pid)?.export(dir.path())?;
    let (back, _) = File::open(&path, None)?.merge(&lib, route(DOCK).model)?;
    assert_eq!(back, lib);
    let content: Value = serde_json::from_slice(&fs::read(&path)?)?;
    for (field, replacement) in [
        ("active", json!(2)),
        ("local/0/0", json!(50000)),
        ("disabled", json!([[800, 800]])),
    ] {
        let mut bad = content.clone();
        *bad["profiles"][0]["Controls"]
            .pointer_mut(&format!("/stages/{pid}/{field}"))
            .unwrap() = replacement;
        fs::write(&path, serde_json::to_vec(&bad)?)?;
        assert!(File::open(&path, None).is_err());
    }
    Ok(())
}

// The libraries below have the shape of an exported hardware slot. The
// onboard modules test the export itself.
#[test]
fn exported_mouse_slot_with_both_layers_becomes_an_importable_file() -> Result<()> {
    let tap = Binding {
        kind: ActionKind::MacroRepeat,
        value: 0,
        mods: 0,
        count: 2,
    };
    let mut p = Profile {
        name: "Work".into(),
        hz: 500,
        stages: vec![[1600, 1800]],
        active: 0,
        mode: 2,
        ..Profile::default()
    };
    for k in [64, 320] {
        p.maps.insert(k, tap.clone());
        p.macro_names.insert(k, "Tap".into());
    }
    let snapshot = Library {
        profiles: vec![p],
        macros: vec![Sequence {
            name: "Tap".into(),
            steps: vec![Step::Down(4), Step::Up(4)],
        }],
        ..Library::default()
    };
    let dir = tempfile::tempdir()?;
    let path = File::library(&snapshot, WIRED)?.export(dir.path())?;
    let (imported, _) =
        File::open(&path, Some(WIRED))?.merge(&Library::default(), route(DOCK).model)?;
    assert_eq!(imported.macros, snapshot.macros);
    assert_eq!(imported.profiles, snapshot.profiles);
    assert!(imported.onboard.is_empty() && imported.stored_slots.is_empty());
    Ok(())
}

#[test]
fn exported_catalog_slots_become_importable_files() -> Result<()> {
    use crate::{catalog::Value as Setting, product::Assignment};
    let tap = Sequence {
        name: "Example".into(),
        steps: vec![Step::Down(4), Step::Up(4)],
    };
    let media = Binding {
        value: 0xe2,
        ..Binding::new(ActionKind::Media)
    };
    for (pid, binding, macros) in [
        (
            0xa7,
            Binding {
                value: 0,
                ..Binding::new(ActionKind::MacroRepeat)
            },
            vec![tap],
        ),
        (0xa4c, media.clone(), vec![]),
        (0xa74, media.clone(), vec![]),
        (0xa79, media, vec![]),
    ] {
        let p = &PRODUCTS[&pid];
        let name = macros.first().map(|m| m.name.clone());
        let input = match pid {
            0xa7 => {
                let physical = crate::catalog::buttons::physical;
                let mut keys = p.layout().buttons.iter();
                let key = keys.find(|b| physical(p, &b.input, &b.view) == Some(64));
                key.unwrap().id.clone()
            }
            _ => "BUTTON_M1".into(),
        };
        let mut set = Profiles {
            selected: "Second".into(),
            ..Default::default()
        };
        set.entries.clear();
        let layers = set.entries.entry("Second".into()).or_default();
        layers[0].insert(input, Assignment { binding, name });
        if pid == 0xa7 {
            let settings = set.settings.entry("Second".into()).or_default();
            settings
                .entry(pid)
                .or_default()
                .insert("DPI".into(), Setting::Dpi(1600, 1600));
        }
        let snapshot = Library {
            macros,
            products: [(p.model, set.clone())].into(),
            ..Library::default()
        };
        let dir = tempfile::tempdir()?;
        let path = File::library(&snapshot, p.model)?.export(dir.path())?;
        let (back, _) =
            File::open(&path, Some(p.model))?.merge(&Library::default(), route(DOCK).model)?;
        assert_eq!(back.macros, snapshot.macros);
        let got = &back.products[&p.model];
        assert_eq!(got.entries["Second"], set.entries["Second"]);
        assert_eq!(got.settings, set.settings);
    }
    Ok(())
}
