//! Shared choices for device macros and explicitly approved desktop links.
//! Queue has no onboard encoding. Queue order belongs to the local player.
use super::{ActionKind, Binding};
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Playback {
    #[default]
    Once,
    Multiple(u8),
    Toggle,
    Held,
    Queue,
}

impl Playback {
    pub fn from_binding(b: &Binding) -> Self {
        match b.kind {
            ActionKind::MacroRepeat if b.count > 1 => Self::Multiple(b.count),
            ActionKind::MacroToggle => Self::Toggle,
            ActionKind::MacroHeld => Self::Held,
            ActionKind::MacroQueue => Self::Queue,
            _ => Self::Once,
        }
    }
    pub fn valid(self) -> bool {
        !matches!(self, Self::Multiple(0 | 1))
    }
    pub fn pair(self) -> (ActionKind, u8) {
        match self {
            Self::Once => (ActionKind::MacroRepeat, 1),
            Self::Multiple(n) => (ActionKind::MacroRepeat, n),
            Self::Toggle => (ActionKind::MacroToggle, 1),
            Self::Held => (ActionKind::MacroHeld, 1),
            Self::Queue => (ActionKind::MacroQueue, 1),
        }
    }
    pub fn apply(self, b: &mut Binding) {
        (b.kind, b.count) = self.pair();
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Once => "Play once",
            Self::Multiple(_) => "Play multiple times",
            Self::Toggle => "Toggle continuous playback",
            Self::Held => "Play while assigned key is pressed",
            Self::Queue => "Queue",
        }
    }
    pub fn detail(self) -> String {
        match self {
            Self::Multiple(n) => format!("Play {n} times"),
            _ => self.label().to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn playback_preserves_macro_slot_and_separates_desktop_queue() {
        for mode in [
            Playback::Once,
            Playback::Multiple(2),
            Playback::Multiple(255),
            Playback::Toggle,
            Playback::Held,
            Playback::Queue,
        ] {
            let mut b = Binding::new(ActionKind::MacroRepeat);
            b.value = 93;
            mode.apply(&mut b);
            assert_eq!(b.value, 93);
            assert_eq!(Playback::from_binding(&b), mode);
            assert_eq!(b.encode().is_err(), mode == Playback::Queue);
        }
        assert!(!Playback::Multiple(1).valid());
        assert!(!Playback::Multiple(0).valid());
    }
}
