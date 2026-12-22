//! The transfer format can contain a profile, its assignments and named
//! dependencies only. It cannot carry a slot claim or desktop shortcut.
use super::*;
use crate::bindings::{Sequence, Step};
use crate::catalog::Value;
use crate::model::{DOCK, Profile, Target, WIRED, folders::Folders};
use crate::product::{Layers, Preferences, Profiles, StageOptions};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Controls {
    name: String,
    buttons: Layers,
    settings: BTreeMap<u16, BTreeMap<String, Value>>,
    preferences: Preferences,
    stages: BTreeMap<u16, StageOptions>,
}
impl Controls {
    fn from(set: &Profiles, name: &str) -> Self {
        Self {
            name: name.into(),
            buttons: set.entries[name].clone(),
            settings: set.settings.get(name).cloned().unwrap_or_default(),
            preferences: set.preferences.get(name).cloned().unwrap_or_default(),
            stages: set.stage_options.get(name).cloned().unwrap_or_default(),
        }
    }
    fn insert(mut self, set: &mut Profiles) -> Result<String> {
        let original = self.name.clone();
        let mut n = 2;
        while set.entries.contains_key(&self.name) {
            if self == Self::from(set, &self.name) {
                return Ok(self.name);
            }
            self.name = format!("{original} ({n})");
            n += 1;
        }
        let name = self.name;
        if !self.settings.is_empty() {
            set.settings.insert(name.clone(), self.settings);
        }
        for v in self.preferences.values_mut() {
            if let crate::product::Preference::Turn(game) = v {
                game.approved_for = None;
            }
        }
        if !self.preferences.is_empty() {
            set.preferences.insert(name.clone(), self.preferences);
        }
        if !self.stages.is_empty() {
            set.stage_options.insert(name.clone(), self.stages);
        }
        set.entries.insert(name.clone(), self.buttons);
        ensure!(
            set.validate(),
            "Invalid device assignment in profile “{name}”"
        );
        Ok(name)
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
enum Item {
    Device(Box<Profile>),
    Controls(Box<Controls>),
}
impl Item {
    fn name(&self) -> &str {
        match self {
            Self::Device(p) => &p.name,
            Self::Controls(p) => &p.name,
        }
    }
    fn references(&self) -> BTreeSet<&str> {
        match self {
            Self::Device(p) => p.macro_names.values().map(String::as_str).collect(),
            Self::Controls(p) => p
                .buttons
                .iter()
                .flat_map(|layer| layer.values().filter_map(|a| a.name.as_deref()))
                .collect(),
        }
    }
    fn check(&self, model: u16) -> Result<()> {
        ensure!(
            !self.name().trim().is_empty()
                && self.name().len() <= 512
                && !self.name().contains('\0'),
            "Invalid profile name"
        );
        match self {
            Self::Device(p) => {
                ensure!(
                    target(model) == Some(p.target),
                    "Wrong device for “{}”",
                    p.name
                );
                ensure!(
                    p.target != Target::Dock || p.maps.is_empty(),
                    "A dock cannot import button assignments"
                );
                ensure!(
                    p.maps.iter().all(|(key, a)| if a.kind.is_macro() {
                        a.value == 0 && p.macro_names.contains_key(key)
                    } else {
                        !p.macro_names.contains_key(key)
                    }) && p.macro_names.keys().all(|key| p.maps.contains_key(key)),
                    "“{}” has a hardware-only macro. Assign its local copy before exporting.",
                    p.name
                );
                ensure!(
                    crate::model::ROUTES.iter().any(|r| p.validate(r).is_ok()),
                    "Invalid device profile “{}”",
                    p.name
                );
            }
            Self::Controls(c) => {
                let p = PRODUCTS
                    .get(&model)
                    .filter(|p| !p.dedicated() && p.model == model)
                    .context("Unknown profile model")?;
                let switchblade = crate::catalog::switchblade::supported(p.model);
                ensure!(
                    !switchblade || c.buttons[1].is_empty(),
                    "Switchblade keys only support the standard layer"
                );
                for (shift, key, b) in c
                    .buttons
                    .iter()
                    .enumerate()
                    .flat_map(|(i, layer)| layer.iter().map(move |(key, b)| (i == 1, key, b)))
                {
                    ensure!(
                        crate::product::defaults::allows_extra(p, key, shift, &b.binding),
                        "Invalid output on {key}"
                    );
                    ensure!(
                        p.layout()
                            .buttons
                            .iter()
                            .any(|input| input.id == *key && input.editable(p)),
                        "Unknown or protected input in “{}”",
                        c.name
                    );
                    if b.binding.kind.is_macro() {
                        ensure!(
                            b.binding.value == 0 && b.binding.count > 0 && b.name.is_some(),
                            "Missing local macro"
                        );
                    } else {
                        ensure!(
                            b.name.is_none() && b.binding.encode().is_ok(),
                            "Invalid input assignment"
                        );
                    }
                }
                for &pid in c.settings.keys().chain(c.stages.keys()) {
                    ensure!(
                        PRODUCTS.get(&pid).is_some_and(|d| d.model == model),
                        "Settings belong to a different model"
                    );
                }
                for (&pid, stage) in &c.stages {
                    let limit = PRODUCTS[&pid]
                        .controls
                        .iter()
                        .find_map(|c| match c {
                            crate::catalog::Control::Dpi { max, .. }
                                if crate::catalog::local_stages(pid) =>
                            {
                                Some(*max)
                            }
                            crate::catalog::Control::Stages { max, .. } => Some(*max),
                            _ => None,
                        })
                        .context("This device has no sensitivity stages")?;
                    ensure!(
                        stage.disabled.len() <= 5
                            && stage.split.len() <= 5
                            && (stage.local.is_empty()
                                || stage.disabled.is_empty()
                                    && crate::catalog::local_stages(pid)
                                    && stage.local.len() <= 5
                                    && stage
                                        .local
                                        .iter()
                                        .all(|xy| crate::catalog::valid_stage(pid, *xy)))
                            && stage.active < stage.disabled.len().max(stage.local.len()).max(1)
                            && stage
                                .disabled
                                .iter()
                                .flatten()
                                .all(|n| (100..=limit).contains(n)),
                        "Invalid sensitivity stage"
                    );
                }
                for (&pid, settings) in &c.settings {
                    for (key, &value) in settings {
                        ensure!(
                            crate::catalog::saved::accepts(pid, key, value),
                            "Invalid or unavailable setting “{key}” in “{}”",
                            c.name
                        );
                    }
                }
                for (key, value) in &c.preferences {
                    if let crate::product::Preference::Actuation(s) = value {
                        s.validate(p)?;
                    }
                    if let crate::product::Preference::AudioMixer(config) = value {
                        ensure!(config.valid(p.model), "Invalid Audio Mixer configuration");
                    }
                    if let crate::product::Preference::Parametric(bank) = value {
                        ensure!(bank.validate(p.model), "Invalid microphone EQ presets");
                    }
                    if let crate::product::Preference::Emote(animation) = value {
                        animation.validate(p.model)?;
                    }
                    let screens = matches!(value, crate::product::Preference::Switchblade(_));
                    ensure!(
                        screens == (key == crate::catalog::switchblade::KEY)
                            && (!screens || switchblade),
                        "Invalid Switchblade image preference for this device"
                    );
                    if let crate::product::Preference::CameraViews(bank) = value {
                        ensure!(bank.validate(p.model), "Invalid camera presets");
                    }
                    if let crate::product::Preference::Surfaces(bank) = value {
                        bank.validate(p.model)?;
                    }
                    if let crate::product::Preference::Wiring(layout) = value {
                        layout.validate(p.model)?;
                    }
                    if let crate::product::Preference::Fans(plan) = value {
                        plan.validate(p.model)?;
                    }
                    if let crate::product::Preference::Cooling(plan) = value {
                        plan.validate(p.model)?;
                    }
                    if let crate::product::Preference::SystemLighting(banks) = value {
                        banks.validate(p.model)?;
                    }
                    if let crate::product::Preference::LocalSwitches(settings) = value {
                        settings.validate(p)?;
                    }
                    if let crate::product::Preference::Strokes(map) = value {
                        map.validate(p)?;
                    }
                    if let crate::product::Preference::KeyPairs(pairs) = value {
                        pairs.validate()?;
                    }
                    if let crate::product::Preference::Wheel(w) = value {
                        ensure!(w.valid(), "Invalid scroll wheel options");
                    }
                }
            }
        }
        Ok(())
    }
    fn omit(&mut self, skip: &BTreeSet<&str>) {
        match self {
            Self::Device(p) => p.macro_names.retain(|key, n| {
                if !skip.contains(n.as_str()) {
                    return true;
                }
                p.maps.remove(key);
                false
            }),
            Self::Controls(c) => {
                for layer in &mut c.buttons {
                    layer.retain(|_, a| a.name.as_deref().is_none_or(|n| !skip.contains(n)));
                }
            }
        }
    }
    fn merge(
        self,
        lib: &mut Library,
        model: u16,
        names: &BTreeMap<&str, String>,
    ) -> Result<String> {
        let relink = |s: &mut String| -> Result<()> {
            *s = names
                .get(s.as_str())
                .context("Missing macro dependency")?
                .clone();
            Ok(())
        };
        match self {
            Self::Device(mut p) => {
                for n in p.macro_names.values_mut() {
                    relink(n)?;
                }
                p.disambiguate_import();
                let base = p.name.clone();
                let mut n = 2;
                while let Some(old) = lib
                    .profiles
                    .iter()
                    .find(|x| x.target == p.target && x.name == p.name)
                {
                    if old == p.as_ref() {
                        return Ok(p.name);
                    }
                    p.name = format!("{base} ({n})");
                    n += 1;
                }
                let name = p.name.clone();
                lib.profiles.push(*p);
                Ok(name)
            }
            Self::Controls(mut c) => {
                for s in c
                    .buttons
                    .iter_mut()
                    .flat_map(|l| l.values_mut())
                    .filter_map(|a| a.name.as_mut())
                {
                    relink(s)?;
                }
                c.insert(lib.products.entry(model).or_default())
            }
        }
    }
}

fn target(model: u16) -> Option<Target> {
    match model {
        WIRED => Some(Target::Mouse),
        DOCK => Some(Target::Dock),
        _ => None,
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Portable {
    version: u8,
    model: u16,
    profiles: Vec<Item>,
    macros: Vec<Sequence>,
    #[serde(default, skip_serializing_if = "Folders::is_empty")]
    folders: Folders,
}
impl Portable {
    fn choices(&self, options: &mut Options) -> Result<()> {
        ensure!(self.version == 1, "Unsupported profile file version");
        ensure!(
            (1..=512).contains(&self.profiles.len()),
            "Choose one to 512 profiles"
        );
        options.model = self.model;
        for p in &self.profiles {
            let mut row = Choice::new(p.name());
            for name in p.references() {
                row.add(name, name);
            }
            options.rows.push(row);
        }
        Ok(())
    }
    pub(super) fn library(lib: &Library, model: u16, options: &mut Options) -> Result<Self> {
        let profiles = if let Some(t) = target(model) {
            lib.profiles
                .iter()
                .filter(|p| p.target == t)
                .map(|p| {
                    let mut profile = p.clone();
                    for (k, b) in &mut profile.maps {
                        if b.kind.is_macro() && profile.macro_names.contains_key(k) {
                            b.value = 0;
                        }
                    }
                    Item::Device(Box::new(profile))
                })
                .collect()
        } else {
            let set = lib
                .products
                .get(&model)
                .context("Save a local profile first")?;
            set.entries
                .keys()
                .map(|n| Item::Controls(Box::new(Controls::from(set, n))))
                .collect()
        };
        let this = Self {
            version: 1,
            model,
            profiles,
            macros: lib.macros.clone(),
            folders: lib.folders.clone(),
        };
        this.choices(options)?;
        Ok(this)
    }
    pub(super) fn open(data: &[u8], options: &mut Options) -> Result<Self> {
        let this: Self = serde_json::from_slice(data)?;
        this.choices(options)?;
        this.check()?;
        Ok(this)
    }
    fn check(&self) -> Result<()> {
        ensure!(self.macros.len() <= 4096, "Too many macros");
        self.folders.validate(&self.macros)?;
        for seq in &self.macros {
            seq.validate_structure()?;
            ensure!(
                !seq.name.trim().is_empty() && seq.name.len() <= 99 && !seq.name.contains('\0'),
                "Invalid macro name"
            );
            ensure!(
                !seq.steps.iter().any(|s| matches!(s, Step::LegacyMacro(_))),
                "Review unresolved nested macros before exporting."
            );
        }
        let mut seen = BTreeSet::new();
        for p in &self.profiles {
            ensure!(seen.insert(p.name()), "Duplicate profile in file");
            p.check(self.model)?;
        }
        ensure!(
            self.dependencies()?.len() == self.macros.len(),
            "Unreferenced or duplicated macros in this file"
        );
        Ok(())
    }
    fn dependencies(&self) -> Result<Vec<&Sequence>> {
        let mut index = BTreeMap::new();
        for m in &self.macros {
            ensure!(
                index.insert(m.name.as_str(), m).is_none(),
                "Ambiguous macro name"
            );
        }
        let mut roots = Vec::new();
        for name in self.profiles.iter().flat_map(Item::references) {
            roots.push(
                *index
                    .get(name)
                    .with_context(|| format!("Missing local macro “{name}”"))?,
            );
        }
        Sequence::dependency_order(roots, &self.macros)
    }
    pub(super) fn select(mut self, options: &Options) -> Result<Self> {
        self.profiles = self
            .profiles
            .into_iter()
            .zip(&options.rows)
            .filter_map(|(mut item, c)| {
                if !c.enabled {
                    return None;
                }
                item.omit(&c.omissions());
                Some(item)
            })
            .collect();
        ensure!(!self.profiles.is_empty(), "Select at least one profile");
        self.macros = self.dependencies()?.into_iter().cloned().collect();
        self.folders = self.folders.subset(&self.macros);
        self.check()?;
        Ok(self)
    }
    pub(super) fn merge(
        self,
        lib: &Library,
        choices: &crate::model::reuse::Choices,
    ) -> Result<(Library, String)> {
        let mut out = lib.clone();
        let names = out.merge_group(&self.macros, choices)?;
        let mut messages = Vec::new();
        for (old, new) in &names {
            if old != new {
                messages.push(format!("Macro · {old} → {new}"));
            }
        }
        out.folders
            .import(&self.folders, &out.macros[lib.macros.len()..], Some(&names));
        for item in self.profiles {
            let before = item.name().to_owned();
            let name = item.merge(&mut out, self.model, &names)?;
            if name != before {
                messages.push(format!("Profile · {before} → {name}"));
            }
        }
        Ok((out, messages.join("\n")))
    }
    pub(super) fn write(self, dir: &Path) -> Result<PathBuf> {
        fs::create_dir_all(dir)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis();
        let out = dir.join(format!("profiles-{:04X}-{now}.unsynapsed", self.model));
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut temp, &self)?;
        temp.as_file().sync_all()?;
        ensure!(
            temp.as_file().metadata()?.len() <= LIMIT,
            "Export exceeds 32 MiB. Choose fewer profiles."
        );
        let verified = Self::open(&fs::read(temp.path())?, &mut Options::default())?;
        ensure!(verified == self, "Profile file failed verification");
        temp.persist_noclobber(&out)?;
        Ok(out)
    }
}
