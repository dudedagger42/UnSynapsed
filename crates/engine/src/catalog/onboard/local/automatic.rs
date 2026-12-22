//! Only a deliberate Save can authorize a physical source. Keep this record
//! in desktop preferences, separate from profiles and imported macro data.
use super::*;
use crate::product::{Profiles, keymaps};
use ring::digest::{SHA256, digest};

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Automatic {
    // Profile -> physical input ID -> compiled output, including nested macros.
    buttons: BTreeMap<String, BTreeMap<String, [u8; 32]>>,
    pub paused: bool,
}

fn stamp(p: &Product, id: &str, program: &Program) -> Result<[u8; 32]> {
    let bytes = serde_json::to_vec(&(
        "local-input-v1",
        std::env::consts::OS,
        p.pid,
        p.model,
        id,
        program,
    ))?;
    Ok(digest(&SHA256, &bytes).as_ref().try_into()?)
}

impl Automatic {
    pub fn empty(&self) -> bool {
        self.buttons.is_empty()
    }
    pub fn follow(&mut self, old: &str, new: Option<&str>) {
        let previous = self.buttons.remove(old);
        if let Some(name) = new {
            self.buttons.remove(name);
            if let Some(saved) = previous {
                self.buttons.insert(name.into(), saved);
            }
        }
    }
    pub fn forget(&mut self, name: &str, ids: &[&str]) {
        if let Some(saved) = self.buttons.get_mut(name) {
            for &id in ids {
                saved.remove(id);
            }
            if saved.is_empty() {
                self.buttons.remove(name);
            }
        }
    }
    pub fn requested(&self, set: &Profiles) -> bool {
        if self.buttons.contains_key(&set.selected) {
            return true;
        }
        let Some(active) = keymaps::member(set, &set.selected) else {
            return false;
        };
        self.buttons
            .keys()
            .any(|n| keymaps::member(set, n).is_some_and(|m| m.bank == active.bank))
    }
    pub(super) fn contains(&self, name: &str, id: &str) -> bool {
        self.buttons.get(name).is_some_and(|b| b.contains_key(id))
    }
    pub(super) fn matches(&self, p: &Product, name: &str, id: &str, program: &Program) -> bool {
        self.buttons
            .get(name)
            .and_then(|b| b.get(id))
            .is_some_and(|expected| stamp(p, id, program).is_ok_and(|actual| actual == *expected))
    }
    /// Called after the local save has succeeded. An empty or cleared source
    /// must lose its approval even if a future import uses the same ID.
    pub fn record(&mut self, p: &Product, lib: &Library, eight: bool, ids: &[&str]) -> Result<()> {
        let set = lib
            .products
            .get(&p.model)
            .context("Choose a local profile first.")?;
        let name = &set.selected;
        let (raw, _) = rules_for(p, set, name, &lib.macros, eight, None);
        let saved = self.buttons.entry(name.clone()).or_default();
        for &id in ids {
            saved.remove(id);
            if let Some(input) = p
                .layout()
                .buttons
                .iter()
                .find(|b| b.id == id && b.assignment_allowed(p))
                && let Some((_, source)) = trigger(p, input, eight)
                && let Some(rule) = raw.iter().find(|r| r.trigger == source)
            {
                saved.insert(id.to_owned(), stamp(p, id, &rule.program)?);
                self.paused = false;
            }
        }
        self.buttons.retain(|_, rows| !rows.is_empty());
        Ok(())
    }
}

impl Control {
    pub(super) fn automatic(mask: u32) -> Self {
        Self {
            automatic: mask,
            ..Default::default()
        }
    }
    // An isolated source can start immediately. For keyboards exposing
    // both volume and scroll reports, learn the route from a real detent.
    pub(super) fn select_auto(&self, wheels: u32, media: Option<bool>) {
        if self.automatic == 0 {
            return;
        }
        if wheels != 0 {
            let Some(media) = media else {
                self.identifying.store(true, Ordering::Release);
                return;
            };
            let source = if media { &self.media } else { &self.pulses };
            source.store(wheels, Ordering::Release);
        }
        self.identifying.store(false, Ordering::Release);
        self.replace.store(self.automatic, Ordering::Release);
    }
    pub(super) fn activate_auto(&self) {
        if self.automatic != 0
            && self.isolated.load(Ordering::Acquire)
            && self.replace.load(Ordering::Acquire) == self.automatic
            && !self.cancel.load(Ordering::Acquire)
        {
            self.armed.store(self.automatic, Ordering::Release);
        }
    }
}
