//! The 0.4.0 desktop preserves unknown top-level keys but rewrites each
//! timeline. It also rejects the entire settings file for one unknown
//! pixel layout. Keep editor options and offline layouts in extensions.
use super::Preferences;
use crate::studio::{
    Layer, Output, Timeline,
    ambient::{Extents, Preset},
    layout::Part,
};
use crate::ui::studio::{offline_only, offline_output};
use anyhow::{Result, ensure};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, collections::BTreeMap};

pub(super) const EXTENSION: &str = "studio_ambient_v1";
pub(super) const PREVIEWS: &str = "studio_preview_v1";
/// Previews of effects on several devices. 0.6.0 would cut each of them down to
/// its first device, and rejects the file if that one isn't a preview.
pub(super) const SHARED_PREVIEWS: &str = "studio_preview_v2";
pub(super) const PARTS: &str = "studio_parts_v1";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    scene: [u8; 32],
    extents: Extents,
    preset: Option<Preset>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    timeline: Timeline,
    visible_in_legacy: bool,
}

/// The lights of each layer that plays on several devices. 0.6.0 keeps only
/// the first device when it saves.
#[derive(Serialize, Deserialize)]
struct Parts {
    scene: [u8; 32],
    layers: BTreeMap<usize, BTreeMap<Output, Part>>,
}
fn has_parts(t: &Timeline) -> bool {
    t.layers.iter().any(|l| !l.parts.is_empty())
}
/// The timeline as 0.6.0 writes it.
fn without_parts(t: &Timeline) -> Timeline {
    let mut plain = t.clone();
    for l in &mut plain.layers {
        l.parts.clear();
    }
    plain
}

/// A saved scene without anything the extensions store beside it.
pub(super) fn scene_identity(scene: &serde_json::Value) -> Option<[u8; 32]> {
    let mut t = without_parts(&Timeline::deserialize(scene).ok()?);
    t.extents.clear();
    t.ambient = None;
    identity(&t).ok()
}

/// 0.6.0 can only draw this mat. Its scenes stay where that version reads them.
/// Their place also tells its lights from the old numbers of test builds.
fn preview_output(target: Output) -> bool {
    offline_output(target) || target == Output::Product(super::kept::MAT)
}
fn needs_preview(t: &Timeline) -> bool {
    t.layers.iter().any(|l| {
        l.targets()
            .any(|t| preview_output(t) && l.on(t).is_some_and(|l| l.pixels.is_some()))
    })
}

// Preserve enabled and hidden layers for every supported output exactly.
// Keeping the clock and positions matters for synchronized travel effects.
// Never turn a pixel selection into a whole-device layer.
fn legacy_view(t: &Timeline) -> Timeline {
    let mut view = t.clone();
    view.layers.retain_mut(|l| {
        if l.parts.is_empty() {
            return l.target.is_none_or(|t| !preview_output(t));
        }
        let mut parts = l.parts.clone();
        parts.retain(|t, _| !preview_output(*t));
        let keep = !parts.is_empty();
        if keep && parts.len() < l.parts.len() {
            l.cover(parts);
        }
        keep
    });
    view.extents.clear();
    view.ambient = None;
    view
}

// The key alone is insufficient. An older build could have replaced the
// timeline with a new one under the same name.
fn identity(t: &Timeline) -> Result<[u8; 32]> {
    let mut id = [0; 32];
    id.copy_from_slice(digest(&SHA256, &serde_json::to_vec(t)?).as_ref());
    Ok(id)
}

impl Preferences {
    /// Does this scene go into a section of its own? A linked scene that only
    /// lights the mat can't, because its links need a scene that plays.
    fn set_apart(&self, name: &str, t: &Timeline) -> bool {
        let offline = |l: &Layer| l.targets().any(offline_output);
        needs_preview(t)
            && (!self.scene_linked(name)
                || t.layers.iter().any(offline)
                || legacy_view(t).validate().is_ok())
    }

    pub(super) fn check_preview_link(&self, name: &str, t: &Timeline) -> Result<()> {
        // Removing the last supported layer would leave a game or shortcut
        // pointing to a free name in 0.4.0, where it could be reused.
        ensure!(
            !needs_preview(t) || !offline_only(t) || !self.scene_linked(name),
            "Use Save as copy to keep the linked timeline and save this offline preview."
        );
        Ok(())
    }

    /// Linked scenes that `portable_preferences` can't write.
    pub(super) fn unwritable_previews(&self) -> impl Iterator<Item = &String> {
        self.timelines
            .iter()
            .filter(|(name, t)| {
                self.set_apart(name, t)
                    && self.scene_linked(name)
                    && (self.check_preview_link(name, t).is_err()
                        || legacy_view(t).validate().is_err())
            })
            .map(|(name, _)| name)
    }

    pub(super) fn portable_preferences(&self) -> Result<Cow<'_, Self>> {
        if !self
            .timelines
            .values()
            .any(|t| t.has_ambient_settings() || needs_preview(t) || has_parts(t))
        {
            return Ok(Cow::Borrowed(self));
        }
        let mut disk = self.clone();
        let mut options = BTreeMap::new();
        let mut previews = BTreeMap::new();
        let mut shared = BTreeMap::new();
        let mut parts = BTreeMap::new();
        for (name, mut t) in std::mem::take(&mut disk.timelines) {
            if self.set_apart(&name, &t) {
                t.validate()?;
                let visible_in_legacy = self.scene_linked(&name);
                if visible_in_legacy {
                    self.check_preview_link(&name, &t)?;
                    let view = legacy_view(&t);
                    view.validate()?;
                    disk.timelines.insert(name.clone(), view);
                }
                let section = if has_parts(&t) {
                    &mut shared
                } else {
                    &mut previews
                };
                section.insert(
                    name,
                    Preview {
                        timeline: t,
                        visible_in_legacy,
                    },
                );
                continue;
            }
            if t.has_ambient_settings() {
                t.validate()?;
                let extents = std::mem::take(&mut t.extents);
                let preset = t.ambient.take();
                options.insert(
                    name.clone(),
                    Options {
                        scene: identity(&without_parts(&t))?,
                        extents,
                        preset,
                    },
                );
            }
            if has_parts(&t) {
                parts.insert(
                    name.clone(),
                    Parts {
                        scene: identity(&without_parts(&t))?,
                        layers: t
                            .layers
                            .iter()
                            .map(|l| l.parts.clone())
                            .enumerate()
                            .filter(|(_, parts)| !parts.is_empty())
                            .collect(),
                    },
                );
            }
            disk.timelines.insert(name, t);
        }
        if !parts.is_empty() {
            disk.extensions
                .insert(PARTS.into(), serde_json::to_value(parts)?);
        }
        if !options.is_empty() {
            disk.extensions
                .insert(EXTENSION.into(), serde_json::to_value(options)?);
        }
        if !previews.is_empty() {
            disk.extensions
                .insert(PREVIEWS.into(), serde_json::to_value(previews)?);
        }
        if !shared.is_empty() {
            disk.extensions
                .insert(SHARED_PREVIEWS.into(), serde_json::to_value(shared)?);
        }
        Ok(Cow::Owned(disk))
    }

    pub(super) fn restore_scene_options(&mut self) -> Result<()> {
        if let Some(data) = self.extensions.remove(PARTS) {
            let saved: BTreeMap<String, Parts> = serde_json::from_value(data)?;
            for (name, saved) in saved {
                // An edit in 0.6.0 wins.
                if let Some(t) = self.timelines.get_mut(&name)
                    && !has_parts(t)
                    && identity(t)? == saved.scene
                {
                    for (i, parts) in saved.layers {
                        if let Some(l) = t.layers.get_mut(i) {
                            l.parts = parts;
                        }
                    }
                }
            }
        }
        if let Some(data) = self.extensions.remove(EXTENSION) {
            let options: BTreeMap<String, Options> = serde_json::from_value(data)?;
            for (name, settings) in options {
                if let Some(t) = self.timelines.get_mut(&name) {
                    ensure!(!t.has_ambient_settings(), "Duplicate lighting name");
                    // A test build of December 2026 included the parts.
                    if [identity(&without_parts(t))?, identity(t)?].contains(&settings.scene) {
                        t.extents = settings.extents;
                        t.ambient = settings.preset;
                    }
                }
            }
        }
        let mut copies = Vec::new();
        for section in [PREVIEWS, SHARED_PREVIEWS] {
            let Some(data) = self.extensions.remove(section) else {
                continue;
            };
            let previews: BTreeMap<String, Preview> = serde_json::from_value(data)?;
            for (name, preview) in previews {
                let t = preview.timeline;
                ensure!(
                    !name.is_empty() && needs_preview(&t),
                    "Invalid lighting scene"
                );
                let restore = if preview.visible_in_legacy {
                    let view = legacy_view(&t);
                    view.validate()?;
                    self.timelines
                        .get(&name)
                        .is_some_and(|now| *now == view || *now == without_parts(&view))
                } else {
                    !self.scene_name_known(&name)
                };
                if restore {
                    self.timelines.insert(name, t);
                } else {
                    copies.push((name, t));
                }
            }
        }
        // A legacy edit, rename or replacement wins. Keep the complete
        // scene under a free name without inheriting any stale triggers.
        for (name, t) in copies {
            let stem = name.chars().take(39).collect::<String>();
            for n in 2.. {
                let copy = format!("{stem} ({n})");
                if !self.scene_name_taken(&copy) {
                    self.timelines.insert(copy, t);
                    break;
                }
            }
        }
        // Preferences::decode validates the reassembled timelines next.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio::{Kind, Program, ambient::Rate, layout};
    use crate::ui::studio::{Startup, StartupScope, saved_playback};

    fn preview(model: u16, id: u8) -> Timeline {
        let target = Output::Product(model);
        let mut t = Timeline::default();
        t.layers[0].target = Some(target);
        t.layers[0].pixels = Some(layout::Selection {
            layout: id,
            cells: layout::design::find(model, id).unwrap().all(),
        });
        t.positions.insert(target, [-200, 150]);
        t.extents.insert(target, [500, 250]);
        t.ambient = Some(Preset {
            region: [5, 8, 98, 75],
            spatial: true,
            rate: Rate::FIVE,
            tuning: Default::default(),
            overlay: None,
        });
        t
    }

    // Like v0.4.0, deserialize the desktop without restoring extensions, then
    // require a live layout for every pixel selection, including hidden ones.
    fn legacy(p: &Preferences) -> Result<Preferences> {
        let old: Preferences =
            serde_json::from_slice(&serde_json::to_vec(&p.portable_preferences()?)?)?;
        for t in old.timelines.values() {
            t.validate()?;
            assert!(!t.has_ambient_settings());
            for l in &t.layers {
                if let Some(s) = &l.pixels {
                    let Some(Output::Product(id)) = l.target else {
                        panic!()
                    };
                    let map = layout::find(id, s.layout).unwrap();
                    assert!(map.frames && !s.cells.is_empty() && s.cells.is_subset(&map.all()));
                }
            }
        }
        Ok(old)
    }

    #[test]
    fn legacy_desktop_keeps_offline_scenes_without_exposing_unknown_maps() -> Result<()> {
        let mut prefs = Preferences::default();
        prefs.timelines.insert("Day".into(), Timeline::default());
        for (model, id) in [(0x0221, 12), (0x005c, 0), (0x0c00, 0)] {
            prefs
                .timelines
                .insert(format!("{model:04X}"), preview(model, id));
        }
        prefs
            .extensions
            .insert("future".into(), serde_json::json!([1, 2]));
        // First development builds saved these maps inline.
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("desktop.json");
        std::fs::write(&path, serde_json::to_vec(&prefs)?)?;
        assert!(Preferences::read(&path)? == prefs);
        prefs.save(&path, &prefs)?;
        // The mat plays now, but its scenes stay in the same place.
        let mut old = legacy(&prefs)?;
        assert_eq!(old.timelines.len(), 1);
        assert_eq!(old.timelines["Day"], prefs.timelines["Day"]);
        assert!(!old.extensions.contains_key(EXTENSION));
        assert!(old.extensions.contains_key(PREVIEWS));
        old.start_in_tray = true;
        std::fs::write(&path, serde_json::to_vec(&old)?)?;
        prefs.start_in_tray = true;
        assert!(Preferences::read(&path)? == prefs);
        // Malformed extension data must not overwrite the old settings.
        old.extensions.get_mut(PREVIEWS).unwrap()["0221"]["timeline"]["layers"][0]["pixels"]["cells"] =
            serde_json::json!([]);
        let bytes = serde_json::to_vec(&old)?;
        std::fs::write(&path, &bytes)?;
        let read = Preferences::read(&path)?;
        assert!(!read.timelines.contains_key("0221") && read.timelines.contains_key("0C00"));
        assert_eq!(
            read.file()?[PREVIEWS],
            serde_json::to_value(&old)?[PREVIEWS]
        );
        assert!(prefs.save(&path, &prefs).is_err());
        assert_eq!(std::fs::read(&path)?, bytes);
        Ok(())
    }

    #[test]
    fn an_effect_on_connected_and_offline_devices_keeps_both() -> Result<()> {
        let mut t = preview(0x0221, 12);
        let offline = t.layers[0].pixels.clone().unwrap();
        t.layers[0].cover(BTreeMap::from([
            (Output::Mouse, layout::Part::Zones([4].into())),
            (Output::Product(0x0221), layout::Part::Lights(offline)),
        ]));
        let mut prefs = Preferences::default();
        prefs.timelines.insert("Both".into(), t);
        let mut game = crate::games::Game::new_link();
        game.scenes.insert(Output::Mouse, "Both".into());
        prefs.games.insert("game.exe".into(), game);
        let old = legacy(&prefs)?;
        let l = &old.timelines["Both"].layers[0];
        assert_eq!((l.target, l.parts.len()), (Some(Output::Mouse), 0));
        let bytes = serde_json::to_vec(&prefs.portable_preferences()?)?;
        assert!(Preferences::decode(Some(&bytes))? == prefs);
        Ok(())
    }

    /// 0.6.0 doesn't know `parts`. It rejects the whole file for a preview
    /// whose layers don't pass its own check, and keeps unknown settings.
    fn through_0_6_0(mut file: serde_json::Value) -> serde_json::Value {
        fn strip(scene: &mut serde_json::Value) {
            for l in scene["layers"].as_array_mut().unwrap() {
                l.as_object_mut().unwrap().remove("parts");
            }
        }
        if let Some(scenes) = file.get_mut("timelines") {
            scenes.as_object_mut().unwrap().values_mut().for_each(strip);
        }
        if let Some(previews) = file.get_mut(PREVIEWS) {
            for preview in previews.as_object_mut().unwrap().values_mut() {
                strip(&mut preview["timeline"]);
                let t = Timeline::deserialize(&preview["timeline"]).unwrap();
                assert!(
                    t.layers
                        .iter()
                        .any(|l| l.pixels.is_some() && l.target.is_some_and(offline_output)),
                    "0.6.0 rejects the whole file"
                );
            }
        }
        file
    }

    #[test]
    fn previews_on_several_devices_survive_a_save_in_0_6_0() -> Result<()> {
        let offline = preview(0x0221, 12);
        let hidden = (
            Output::Product(0x0221),
            Part::Lights(offline.layers[0].pixels.clone().unwrap()),
        );
        let mouse = (Output::Mouse, Part::Zones([4].into()));
        let dock = (Output::Dock, Part::Zones([15].into()));
        let keys = (
            Output::Product(0x0226),
            Part::Lights(layout::Selection {
                layout: 3,
                cells: layout::find(0x0226, 3).unwrap().all(),
            }),
        );
        for others in [vec![mouse.clone()], vec![keys], vec![mouse, dock]] {
            for linked in [false, true] {
                let mut t = offline.clone();
                t.layers[0].cover(others.iter().cloned().chain([hidden.clone()]).collect());
                let mut prefs = Preferences::default();
                prefs.timelines.insert("Both".into(), t);
                prefs.timelines.insert("Alone".into(), offline.clone());
                if linked {
                    let mut game = crate::games::Game::new_link();
                    game.scenes.insert(others[0].0, "Both".into());
                    prefs.games.insert("game.exe".into(), game);
                }
                let written = serde_json::to_value(prefs.portable_preferences()?)?;
                assert!(written[PREVIEWS].get("Alone").is_some());
                assert!(written[PREVIEWS].get("Both").is_none());
                for file in [written.clone(), through_0_6_0(written)] {
                    let read = Preferences::decode(Some(&serde_json::to_vec(&file)?))?;
                    assert!(read == prefs, "{others:?}, linked: {linked}");
                }
            }
        }
        Ok(())
    }

    #[test]
    fn preview_library_is_editable_and_exported_in_full_but_cannot_be_bound_for_playback()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let ctx = eframe::egui::Context::default();
        let mut prefs = Preferences::default();
        let mut t = preview(0x005c, 0);
        prefs.timelines.insert("Offline".into(), t.clone());
        t.layers.push(Layer::new(Kind::Static, t.length));
        prefs.timelines.insert("Mixed".into(), t);
        prefs.save(&dir.path().join("desktop.json"), &Preferences::default())?;
        assert!(legacy(&prefs)?.timelines.is_empty());
        let mut app = crate::ui::App::workspace(&ctx);
        app.test_desktop(&dir);
        assert_eq!(app.timelines(), &prefs.timelines);
        assert!(!app.room_scenes().contains_key("Offline"));
        assert!(app.room_scenes().contains_key("Mixed"));
        assert!(app.startup_lighting().is_empty());
        let path = crate::studio::exchange::export(dir.path(), app.timelines().clone())?;
        let entries = crate::studio::exchange::open(&path)?;
        assert_eq!(entries.len(), 2);
        for entry in entries {
            assert!(!entry.selected);
            assert_eq!(entry.data.as_ref(), prefs.timelines.get(&entry.title));
        }
        Ok(())
    }

    #[test]
    fn a_linked_mixed_scene_keeps_only_the_exact_supported_outputs_on_legacy() -> Result<()> {
        let mut t = preview(0x0221, 12);
        let mut wave = Layer::new(Kind::Wave, t.length);
        wave.target = Some(Output::Mouse);
        wave.mask.insert(4);
        wave.start = 245;
        wave.reverse = true;
        t.layers.push(wave);
        t.positions.insert(Output::Mouse, [340, -80]);
        t.extents.insert(Output::Mouse, [123, 145]);
        let target = Output::Product(0x0226);
        let mut keys = Layer::new(Kind::Static, t.length);
        keys.target = Some(target);
        keys.pixels = Some(layout::Selection {
            layout: 3,
            cells: layout::find(0x0226, 3)
                .unwrap()
                .all()
                .into_iter()
                .take(2)
                .collect(),
        });
        t.layers.push(keys);
        let mut prefs = Preferences::default();
        let content = Startup::fingerprint(Output::Mouse, &saved_playback(&t)).unwrap();
        prefs.startup_lighting.insert(
            Output::Mouse,
            Startup {
                name: "Night".into(),
                scope: StartupScope {
                    endpoint: "test".into(),
                    profile: None,
                    local: false,
                    slot: None,
                },
                content,
            },
        );
        prefs.timelines.insert("Night".into(), t.clone());
        let mut old = legacy(&prefs)?;
        let visible = &old.timelines["Night"];
        assert_eq!(visible.layers, t.layers[1..]);
        assert_eq!(visible.positions, t.positions);
        for output in [Output::Mouse, target] {
            assert_eq!(
                saved_playback(&t).for_output(output),
                saved_playback(visible).for_output(output)
            );
        }
        let loaded = Preferences::decode(Some(&serde_json::to_vec(&old)?))?;
        assert!(loaded == prefs);
        let mut renamed = old.clone();
        let renamed_view = renamed.timelines.remove("Night").unwrap();
        renamed.timelines.insert("Sun".into(), renamed_view.clone());
        let renamed = Preferences::decode(Some(&serde_json::to_vec(&renamed)?))?;
        assert_eq!(renamed.timelines["Sun"], renamed_view);
        assert_eq!(renamed.timelines["Night (2)"], t);
        assert!(!renamed.timelines.contains_key("Night"));
        assert!(renamed.startup_lighting.is_empty());
        old.timelines.get_mut("Night").unwrap().level = 63;
        let changed = Preferences::decode(Some(&serde_json::to_vec(&old)?))?;
        assert_eq!(changed.timelines["Night"], old.timelines["Night"]);
        assert_eq!(changed.timelines["Night (2)"], t);
        assert!(changed.startup_lighting.is_empty());
        assert!(!changed.scene_linked("Night (2)"));
        assert!(Preferences::decode(Some(&serde_json::to_vec(&legacy(&changed)?)?))? == changed);
        Ok(())
    }

    #[test]
    fn legacy_name_conflicts_and_missing_links_never_retarget_a_hidden_scene() -> Result<()> {
        let mut prefs = Preferences::default();
        let mut t = preview(0x005c, 0);
        t.extents.clear();
        t.ambient = None;
        prefs.timelines.insert("Night".into(), t.clone());
        prefs.timelines.insert("Night (2)".into(), t.clone());
        prefs.timelines.insert("Dock".into(), t.clone());
        let mut old = legacy(&prefs)?;
        assert!(old.timelines.is_empty());
        old.scenes.insert("Night".into(), Default::default());
        let mut game = crate::games::Game::new_link();
        game.scenes.insert(Output::Mouse, "Night (3)".into());
        game.scenes.insert(Output::Dock, "Dock".into());
        old.games.insert("game.exe".into(), game);
        let loaded = Preferences::decode(Some(&serde_json::to_vec(&old)?))?;
        assert!(loaded.scenes == old.scenes && loaded.games == old.games);
        assert_eq!(loaded.timelines["Night (2)"], prefs.timelines["Night (2)"]);
        assert_eq!(loaded.timelines["Night (4)"], t);
        assert!(!loaded.timelines.contains_key("Night (3)"));
        assert_eq!(loaded.timelines["Dock (2)"], t);
        assert!(!loaded.timelines.contains_key("Dock"));
        Ok(())
    }

    #[test]
    fn lights_on_several_devices_survive_a_save_in_0_6_0() -> Result<()> {
        let mut t = Timeline::default();
        t.layers.push(t.layers[0].clone());
        t.layers[1].cover(
            [
                (Output::Mouse, Part::Zones([4].into())),
                (Output::Dock, Part::Zones([15].into())),
            ]
            .into(),
        );
        t.positions.insert(Output::Mouse, [0, 0]);
        t.extents.insert(Output::Mouse, [300, 95]);
        let mut prefs = Preferences::default();
        prefs.timelines.insert("Desk".into(), t.clone());
        let written = serde_json::to_value(prefs.portable_preferences()?)?;
        let read =
            |v: &serde_json::Value| Preferences::decode(Some(&serde_json::to_vec(v).unwrap()));
        assert!(read(&written)? == prefs);
        assert!(!read(&written)?.extensions.contains_key(PARTS));

        // 0.6.0 drops the field and keeps settings it doesn't know.
        let mut old = written.clone();
        let layer = old["timelines"]["Desk"]["layers"][1]
            .as_object_mut()
            .unwrap();
        assert!(layer.remove("parts").is_some());
        assert_eq!(read(&old)?.timelines["Desk"], t);

        // An early test build kept the parts in the scene and in its checksum.
        let mut early = written.clone();
        early.as_object_mut().unwrap().remove(PARTS);
        let mut bare = t.clone();
        bare.extents.clear();
        assert_ne!(identity(&bare)?, identity(&without_parts(&bare))?);
        early[EXTENSION]["Desk"]["scene"] = serde_json::to_value(identity(&bare)?)?;
        assert_eq!(read(&early)?.timelines["Desk"], t);

        // What was edited there stays as it was edited.
        old["timelines"]["Desk"]["level"] = 80.into();
        let edited = read(&old)?;
        let edited = &edited.timelines["Desk"];
        assert_eq!((edited.level, has_parts(edited)), (80, false));
        Ok(())
    }

    #[test]
    fn ambient_survives_unrelated_legacy_edits_but_cannot_transfer_to_another_timeline()
    -> Result<()> {
        let mut t = Timeline {
            ambient: Some(Preset {
                region: [5, 8, 98, 75],
                spatial: true,
                rate: Rate::FIVE,
                tuning: Default::default(),
                overlay: None,
            }),
            ..Default::default()
        };
        t.positions.insert(Output::Product(0x226), [0, 0]);
        t.extents.insert(Output::Product(0x226), [300, 95]);
        let mut prefs = Preferences::default();
        prefs.timelines.insert("Sun".into(), t.clone());
        prefs
            .extensions
            .insert("unrelated".into(), serde_json::json!({"future":true}));
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("settings.json");
        prefs.save(&path, &Preferences::default())?;
        assert!(Preferences::read(&path)? == prefs);

        // Simulate the 0.4.0 round trip. It can only see the base scene and
        // keeps all unrecognized desktop fields in its flattened extensions.
        let mut old: Preferences = serde_json::from_slice(&std::fs::read(&path)?)?;
        assert!(!old.timelines["Sun"].has_ambient_settings());
        assert!(old.extensions.contains_key(EXTENSION));
        old.start_in_tray = true;
        let loaded = Preferences::decode(Some(&serde_json::to_vec(&old)?))?;
        assert!(loaded.start_in_tray);
        assert_eq!(loaded.timelines["Sun"], t);
        assert_eq!(loaded.extensions, prefs.extensions);
        assert!(!Program::Layers(loaded.timelines["Sun"].clone()).screen());
        old.timelines.get_mut("Sun").unwrap().level = 85;
        let changed = Preferences::decode(Some(&serde_json::to_vec(&old)?))?;
        assert!(!changed.timelines["Sun"].has_ambient_settings());
        assert_eq!(changed.timelines["Sun"].level, 85);
        assert!(
            !changed
                .portable_preferences()?
                .extensions
                .contains_key(EXTENSION)
        );

        // Invalid settings bound to a matching scene never apply, and stay saved.
        let mut invalid = serde_json::to_value(prefs.portable_preferences()?)?;
        invalid[EXTENSION]["Sun"]["preset"]["region"] = serde_json::json!([50, 0, 50, 95]);
        let read = Preferences::decode(Some(&serde_json::to_vec(&invalid)?))?;
        assert!(!read.timelines["Sun"].has_ambient_settings());
        assert_eq!(read.file()?[EXTENSION], invalid[EXTENSION]);

        // Other changes leave them where they are. Once the scene itself is
        // edited they no longer fit it, but stay in the file.
        let mut next = read.clone();
        next.start_in_tray = true;
        let mut next = next.settled()?;
        assert_eq!(next.file()?[EXTENSION], invalid[EXTENSION]);
        next.timelines.get_mut("Sun").unwrap().level = 70;
        let next = next.settled()?;
        assert_eq!(next.timelines["Sun"].level, 70);
        let file = next.file()?;
        assert_eq!(
            file["set_aside_v1"],
            serde_json::json!([
                {"section": EXTENSION, "key": "Sun", "value": invalid[EXTENSION]["Sun"]}
            ])
        );
        assert!(Preferences::decode(Some(&serde_json::to_vec(&file)?))? == next);
        Ok(())
    }
}
