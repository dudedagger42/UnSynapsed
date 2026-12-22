//! Settings for local game key rules. A saved pair table never starts
//! playback. The `game_input` module turns these settings into a session.
use crate::{
    catalog::{
        Product,
        onboard::actuation::priority::{Feature, Row, Rule},
    },
    product::{Preference, Profiles, preference_key},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) mod assignments;
pub(crate) mod depth;
pub(crate) mod pad;
pub(crate) mod pointer;
pub(crate) mod response;

pub(crate) const PANEL: &str = "Snap Tap";
pub fn section(p: &Product) -> Option<&'static str> {
    if Feature::Tap.available(p.pid) {
        return None;
    }
    ["Customize", "Actuation"].into_iter().find(|tab| {
        crate::panels::for_tab(p.model, tab)
            .iter()
            .any(|f| f.title == PANEL)
    })
}
pub fn field(section: &str) -> String {
    preference_key(section, PANEL, "Key pairs")
}
pub(crate) fn pair_key(id: u8) -> bool {
    // Physical letters, the number row, Space, punctuation, arrows and
    // numpad digits. No modifiers, Escape, locks or system shortcuts.
    matches!(id,4..=39|44..=49|51..=56|79..=82|89..=99)
}
pub fn names() -> BTreeMap<u8, &'static str> {
    (4..=99)
        .filter(|&n| pair_key(n))
        .map(|usage| (usage, crate::bindings::key_name(usage)))
        .collect()
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pairs(pub Vec<[u8; 2]>);
impl Pairs {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.0.len() <= 4, "Choose up to four key pairs");
        let mut seen = BTreeSet::new();
        for &n in self.0.iter().flatten() {
            ensure!(pair_key(n), "Unsupported local pair key");
            ensure!(seen.insert(n), "Use each key in only one pair");
        }
        Ok(())
    }
    pub fn rule(&self, enabled: bool) -> Rule {
        Rule {
            enabled,
            rows: self
                .0
                .iter()
                .map(|&[first, second]| Row {
                    first,
                    second,
                    mode: 0,
                })
                .collect(),
        }
    }
    pub fn from_rule(r: &Rule) -> Self {
        Self(
            r.rows
                .iter()
                .map(|pair| [pair.first, pair.second])
                .collect(),
        )
    }
    pub fn from_fields(pairs: Option<&Preference>, enabled: Option<&Preference>) -> Rule {
        if let Some(Preference::KeyPairs(pairs)) = pairs {
            pairs.rule(matches!(enabled, Some(Preference::Toggle(true))))
        } else {
            Self(vec![[4, 7]]).rule(matches!(enabled, Some(Preference::Toggle(true))))
        }
    }
}
