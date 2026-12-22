//! A Boss Key refers to the active profile's shared action. Track ownership
//! per switch so an ordinary user shortcut with identical bytes stays ordinary.
use super::{Assignment, Preference, Preferences, Profiles, preference_key};
use crate::bindings::{ActionKind, Binding};

pub const MODEL: u16 = 0xb9;
pub const TITLE: &str = "Boss Key Configuration";
pub const BUTTONS: [&str; 2] = ["Button4", "Button5"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Minimize,
    Lock,
    Switch,
    Website,
    View,
}
impl Action {
    pub const ALL: [Self; 5] = [
        Self::Minimize,
        Self::Lock,
        Self::Switch,
        Self::Website,
        Self::View,
    ];
    pub fn from_id(n: u64) -> Option<Self> {
        Some(match n {
            0 => Self::Minimize,
            1 => Self::Switch,
            2 => Self::View,
            3 => Self::Lock,
            4 => Self::Website,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Minimize => "Minimize All Windows",
            Self::Lock => "Lock Computer",
            Self::Switch => "Switch Applications",
            Self::Website => "Open Website",
            Self::View => "Open Task View",
        }
    }
    pub fn shortcut(self) -> Option<Binding> {
        // Native HID shortcuts. Website targets are always chosen locally.
        let (mods, value) = match self {
            Self::Minimize => (8, 16),
            Self::Lock => (8, 15),
            Self::Switch => (4, 43),
            Self::View => (8, 43),
            Self::Website => return None,
        };
        Some(Binding {
            mods,
            value,
            ..Default::default()
        })
    }
    pub fn key() -> String {
        preference_key("Customize", TITLE, "Action")
    }
    pub fn selected(prefs: &Preferences) -> Option<Self> {
        let Preference::Choice(name) = prefs.get(&Self::key())? else {
            return None;
        };
        Self::ALL.into_iter().find(|a| a.label() == name)
    }
}
pub fn marker(id: &str) -> String {
    preference_key("Customize", TITLE, id)
}
pub fn owned(a: &Assignment, prefs: Option<&Preferences>, id: &str) -> bool {
    a.name.is_none()
        && a.binding.kind == ActionKind::Shortcut
        && matches!(prefs.and_then(|p|p.get(&marker(id))),Some(Preference::BossKey(v))if *v==a.binding)
}
pub fn eligible(set: &Profiles, id: &str) -> bool {
    BUTTONS.contains(&id)
        && set.entries.get(&set.selected).is_some_and(|layers| {
            layers[1]
                .get(id)
                .is_none_or(|a| owned(a, set.preferences.get(&set.selected), id))
        })
}
#[derive(Clone, Debug)]
pub struct Change {
    pub next: Binding,
    pub previous: Vec<(u8, Option<Binding>)>,
}

pub fn assign(set: &mut Profiles, action: Action, next: &Binding) -> Option<Change> {
    if next.kind != ActionKind::Shortcut
        || next.encode().is_err()
        || action.shortcut().is_some_and(|expected| expected != *next)
    {
        return None;
    }
    let ids = BUTTONS
        .into_iter()
        .enumerate()
        .filter(|(_, id)| eligible(set, id))
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return None;
    }
    let layer = &mut set.entries.get_mut(&set.selected)?[1];
    let prefs = set.preferences.entry(set.selected.clone()).or_default();
    prefs.insert(Action::key(), Preference::Choice(action.label().into()));
    let mut previous = vec![];
    for (i, id) in ids {
        let old = layer.insert(
            id.into(),
            Assignment {
                binding: next.clone(),
                name: None,
            },
        );
        previous.push((4 + i as u8, old.map(|a| a.binding)));
        prefs.insert(marker(id), Preference::BossKey(next.clone()));
    }
    Some(Change {
        next: next.clone(),
        previous,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_owned_switches_follow_the_next_choice() {
        let mut set = Profiles::default();
        let key = Action::Minimize.shortcut().unwrap();
        let manual = Assignment {
            binding: key.clone(),
            name: None,
        };
        let layers = set.entries.get_mut(&set.selected).unwrap();
        layers[0].insert("Button4".into(), manual.clone());
        layers[1].insert("Button5".into(), manual.clone());
        assert_eq!(
            assign(&mut set, Action::Minimize, &key).unwrap().previous,
            [(4, None)]
        );
        let next = Action::View.shortcut().unwrap();
        assert_eq!(
            assign(&mut set, Action::View, &next).unwrap().previous,
            [(4, Some(key))]
        );
        let layers = &set.entries[&set.selected];
        assert_eq!(layers[0]["Button4"], manual);
        assert_eq!(layers[1]["Button5"], manual);
        assert_eq!(layers[1]["Button4"].binding, next);
        assert!(set.validate());
        assert!(Action::Website.shortcut().is_none());
        assert_eq!(
            Action::Lock.shortcut().unwrap().encode().unwrap(),
            [2, 2, 8, 15, 0, 0, 0]
        );
    }
}
