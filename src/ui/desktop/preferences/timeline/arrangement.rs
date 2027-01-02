//! Where new timelines place the devices. Saved timelines keep their own
//! places, because these also steer waves, ripples and Ambient.
use super::*;
use crate::studio::{Orientation, ambient::Extents};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(in super::super) struct Arrangement {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    positions: BTreeMap<Output, [i16; 2]>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    extents: Extents,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    orientations: BTreeMap<Output, Orientation>,
}
impl Arrangement {
    pub(in super::super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
    /// Places that can't be read must not cost all the other settings.
    pub(in super::super) fn read<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> std::result::Result<Self, D::Error> {
        let saved = serde_json::Value::deserialize(d)?;
        Ok(serde_json::from_value(saved).unwrap_or_default())
    }
    pub(super) fn of(t: &Timeline) -> Self {
        Self {
            positions: t.positions.clone(),
            extents: t.extents.clone(),
            orientations: t.orientations.clone(),
        }
    }
    /// A new timeline with the devices in these places.
    pub(super) fn start(&self, target: Option<Output>) -> Timeline {
        let mut t = Timeline {
            positions: self.positions.clone(),
            extents: self.extents.clone(),
            orientations: self.orientations.clone(),
            ..Default::default()
        };
        // An edited settings file must not make every new timeline invalid.
        if t.validate().is_err() {
            t = Timeline::default();
        }
        t.layers[0].target = target;
        t
    }
}
impl Editor {
    /// A new timeline as it was opened, before any edit.
    pub(super) fn seed(&self) -> Timeline {
        self.arrangement.start(self.origin)
    }
    /// Start the empty timeline of a new session from the saved places.
    pub(in super::super) fn adopt(&mut self, saved: &Arrangement) {
        if self.loaded.is_none() && self.name.trim().is_empty() && self.draft == self.seed() {
            self.arrangement = saved.clone();
            self.draft = self.seed();
        }
    }
}
impl Preferences {
    /// Only moving, resizing or turning devices counts. Saving new lighting in
    /// an older timeline must not bring its places into the next new one.
    pub(super) fn keep_arrangement(&mut self, e: &Editor) {
        let old = e.loaded.as_ref().and_then(|name| self.timelines.get(name));
        let old = old.map_or_else(|| Arrangement::of(&e.seed()), Arrangement::of);
        let new = Arrangement::of(&e.draft);
        if new != old {
            self.studio_arrangement = new;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAT: Output = Output::Product(0xc02);

    fn app(ctx: &Context, dir: &tempfile::TempDir) -> App {
        let mut app = App::workspace(ctx);
        app.test_desktop(dir);
        app
    }
    fn save(app: &mut App, name: &str) {
        app.desk.prefs.studio.name = name.into();
        assert!(app.store_timeline());
    }
    fn draft(app: &mut App) -> &mut Timeline {
        &mut app.desk.prefs.studio.draft
    }

    #[test]
    fn new_timelines_start_from_the_last_places_and_saved_ones_keep_theirs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("desktop.json");
        let ctx = Context::default();
        let mut placed = Timeline::default();
        placed.positions.insert(Output::Mouse, [-300, 40]);
        let old = serde_json::json!({
            "schema_version": 1,
            "timelines": {"Plain": Timeline::default(), "Placed": placed},
        });
        std::fs::write(&file, old.to_string()).unwrap();
        let timelines = |names: &[&str]| -> Vec<serde_json::Value> {
            let text = std::fs::read_to_string(&file).unwrap();
            let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
            names
                .iter()
                .map(|n| saved["timelines"][n].clone())
                .collect()
        };
        let before = timelines(&["Plain", "Placed"]);

        let mut a = app(&ctx, &dir);
        assert_eq!(draft(&mut a), &Timeline::default());
        assert!(!a.studio_dirty());
        draft(&mut a).positions.insert(Output::Mouse, [200, 100]);
        draft(&mut a).positions.insert(MAT, [180, 90]);
        draft(&mut a).extents.insert(MAT, [400, 300]);
        draft(&mut a).orientations.insert(MAT, Orientation::Left);
        let moved = Arrangement::of(draft(&mut a));
        save(&mut a, "Moved");

        // Right away, for one device, and after a restart.
        a.studio_switch(controls::Intent::New(None));
        assert_eq!(Arrangement::of(draft(&mut a)), moved);
        assert!(!a.studio_dirty());
        a.studio_switch(controls::Intent::New(Some(Output::Mouse)));
        assert_eq!(draft(&mut a).layers[0].target, Some(Output::Mouse));
        assert!(!a.studio_dirty());
        let mut a = app(&ctx, &dir);
        assert_eq!(Arrangement::of(draft(&mut a)), moved);
        assert!(!a.studio_dirty());
        a.open_studio(Output::Mouse);
        assert!(!a.studio_dirty());

        // Older timelines load and stay exactly as they were.
        for (name, places) in [("Plain", Timeline::default()), ("Placed", placed)] {
            a.studio_switch(controls::Intent::Load(name.into()));
            assert_eq!(draft(&mut a), &places);
            assert!(!a.studio_dirty());
        }
        assert_eq!(timelines(&["Plain", "Placed"]), before);
    }

    #[test]
    fn only_moving_devices_changes_where_new_timelines_start() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        let mut a = app(&ctx, &dir);
        a.save_test_timeline("Plain", Timeline::default());
        draft(&mut a).positions.insert(Output::Mouse, [200, 100]);
        save(&mut a, "Moved");
        let moved = Arrangement::of(draft(&mut a));

        a.studio_switch(controls::Intent::Load("Plain".into()));
        draft(&mut a).level = 80;
        save(&mut a, "Plain");
        assert!(a.desk.prefs.data.studio_arrangement == moved);

        // A discarded move is not remembered either.
        draft(&mut a).positions.insert(Output::Mouse, [-500, 0]);
        a.studio_switch(controls::Intent::New(None));
        assert_eq!(Arrangement::of(draft(&mut a)), moved);

        // Reset positions, then saving, starts new timelines plain again.
        draft(&mut a).positions.clear();
        save(&mut a, "Reset");
        a.studio_switch(controls::Intent::New(None));
        assert_eq!(draft(&mut a), &Timeline::default());
        let text = std::fs::read_to_string(dir.path().join("desktop.json")).unwrap();
        assert!(!text.contains("studio_arrangement"));
    }

    #[test]
    fn unreadable_places_leave_the_other_settings_alone() {
        let mut saved = Arrangement::default();
        saved.positions.insert(Output::Mouse, [200, 100]);
        saved.orientations.insert(Output::Mouse, Orientation::Left);
        let good = serde_json::to_value(&saved).unwrap();
        let mut far = good.clone();
        for place in far["positions"].as_object_mut().unwrap().values_mut() {
            place[0] = 40000.into();
        }
        let mut turned = good.clone();
        for turn in turned["orientations"].as_object_mut().unwrap().values_mut() {
            *turn = "Diagonal".into();
        }
        for (places, expected) in [
            (good, saved),
            (far, Arrangement::default()),
            (turned, Arrangement::default()),
            (serde_json::Value::Null, Arrangement::default()),
        ] {
            let file = serde_json::json!({
                "schema_version": 1,
                "studio_auto_apply": true,
                "studio_arrangement": places,
            });
            let p = Preferences::decode(Some(file.to_string().as_bytes())).unwrap();
            assert!(p.studio_auto_apply);
            assert_eq!(p.studio_arrangement, expected);
        }
    }

    #[test]
    fn places_outside_the_canvas_are_not_used() {
        let mut saved = Arrangement::default();
        saved.positions.insert(Output::Mouse, [5000, 0]);
        let t = saved.start(Some(Output::Mouse));
        assert!(t.validate().is_ok() && t.positions.is_empty());
        assert_eq!(t.layers[0].target, Some(Output::Mouse));
    }
}
