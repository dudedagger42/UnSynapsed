//! Stored shortcuts and local keypads share the same four navigation choices.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Next,
    Previous,
    CycleUp,
    CycleDown,
    Hold(u8),
    // Keep reading the original numeric "id" field in saved shortcuts.
    #[serde(untagged)]
    Select(u8),
}

impl Action {
    /// These tags are only for the local profile file. Hardware encoders
    /// reject LocalKeymap even if its saved action tag looks like a HID code.
    pub fn binding(self) -> super::Binding {
        let value = match self {
            Self::Next => 1,
            Self::Previous => 2,
            Self::CycleUp => 3,
            Self::CycleDown => 4,
            Self::Select(id) => 0x100 | u16::from(id),
            Self::Hold(id) => 0x200 | u16::from(id),
        };
        super::Binding {
            value,
            ..super::Binding::new(super::ActionKind::LocalKeymap)
        }
    }
    pub fn from_binding(b: &super::Binding) -> Option<Self> {
        if b.kind != super::ActionKind::LocalKeymap || b.mods != 0 || b.count != 1 {
            return None;
        }
        Some(match b.value {
            1 => Self::Next,
            2 => Self::Previous,
            3 => Self::CycleUp,
            4 => Self::CycleDown,
            0x101..=0x108 => Self::Select(b.value as u8),
            0x201..=0x208 => Self::Hold(b.value as u8),
            _ => return None,
        })
    }

    pub const STEPS: [Self; 4] = [Self::Next, Self::Previous, Self::CycleUp, Self::CycleDown];
    pub fn label(self) -> String {
        match self {
            Self::Next => "Next keymap".into(),
            Self::Previous => "Previous keymap".into(),
            Self::CycleUp => "Cycle up keymaps".into(),
            Self::CycleDown => "Cycle down keymaps".into(),
            Self::Select(id) => format!("Keymap {id}"),
            Self::Hold(id) => format!("Keymap {id} while held"),
        }
    }
    pub fn valid(self, mods: u8) -> bool {
        match self {
            Self::Select(id) => (1..=254).contains(&id),
            Self::Hold(id) => mods == 0 && (1..=254).contains(&id),
            _ => true,
        }
    }
    pub fn target(self, active: u8, ids: &[u8]) -> Result<u8> {
        let i = ids
            .iter()
            .position(|id| *id == active)
            .context("Active keymap is missing.")?;
        let n = ids.len();
        Ok(match self {
            Self::Next => ids[(i + 1).min(n - 1)],
            Self::Previous => ids[i.saturating_sub(1)],
            Self::CycleUp => ids[(i + 1) % n],
            Self::CycleDown => ids[(i + n - 1) % n],
            Self::Select(id) | Self::Hold(id) => {
                ensure!(ids.contains(&id), "Keymap is missing.");
                id
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn order_and_edges_are_taken_from_the_device() -> Result<()> {
        let ids = [4, 1, 7];
        for (i, expected) in [[1, 4, 1, 7], [7, 4, 7, 4], [7, 1, 4, 1]]
            .iter()
            .enumerate()
        {
            for (a, want) in Action::STEPS.iter().zip(expected) {
                assert_eq!(a.target(ids[i], &ids)?, *want);
            }
        }
        for a in Action::STEPS {
            assert_eq!(a.target(3, &[3])?, 3);
            assert!(a.target(4, &[]).is_err());
        }
        assert!(Action::Select(5).target(1, &ids).is_err());
        assert_eq!(Action::Hold(7).target(1, &ids)?, 7);
        Ok(())
    }
    #[test]
    fn saved_numeric_keymaps_keep_their_meaning() -> Result<()> {
        assert_eq!(serde_json::to_string(&Action::Select(7))?, "7");
        for action in Action::STEPS
            .into_iter()
            .chain([Action::Hold(3), Action::Select(1)])
        {
            assert_eq!(
                action,
                serde_json::from_str::<Action>(&serde_json::to_string(&action)?)?
            );
        }
        assert!(!Action::Hold(7).valid(1));
        assert!(!Action::Select(255).valid(0));
        Ok(())
    }
}
