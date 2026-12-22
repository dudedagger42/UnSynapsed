//! The older analog keyboard's Fn chord lives in its depth reports.
//! Only a focused, armed game session is allowed to observe the chord.
use super::*;
use crate::catalog::onboard::actuation::travel::Selection;

pub const TITLE: &str = "Typing Mode Quick Toggle";
pub fn supported(pid: u16) -> bool {
    matches!(pid, 0x266 | 0x282)
}
pub fn field() -> String {
    preference_key("Customize", TITLE, "Mode")
}
pub fn mode(typing: bool) -> &'static str {
    if typing {
        "Typing Mode"
    } else {
        "Custom Profile"
    }
}
pub fn enabled(pref: Option<&Preference>) -> bool {
    matches!(pref,Some(Preference::Choice(s)) if s==mode(true))
}

const FN: usize = 59;
const ESC: usize = 110;
const LEFT: usize = 58;
const RIGHT: usize = 64;
#[derive(Default)]
pub(super) struct Chord {
    escape: Option<bool>,
}
impl Chord {
    pub fn observe(&mut self, mut wanted: Selection, active: bool) -> Selection {
        if active {
            for scan in [FN, ESC, LEFT, RIGHT] {
                wanted.include(scan as u8);
            }
        } else {
            self.escape = None;
        }
        wanted
    }
    pub fn take(&mut self, frame: &mut [u16; 256]) -> bool {
        let pressed = |k: usize| frame[k] != 0;
        let esc = pressed(ESC);
        let trigger = self.escape.replace(esc) == Some(false)
            && esc
            && pressed(FN)
            && (pressed(LEFT) || pressed(RIGHT));
        for id in [FN, ESC, LEFT, RIGHT] {
            frame[id] = 0;
        }
        trigger
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn either_ctrl_works_only_on_a_new_escape_press_in_focus() {
        let mut chord = Chord::default();
        for ctrl in [LEFT, RIGHT] {
            let mut f = [0; 256];
            let select = chord.observe(Selection::default(), true);
            assert!(select.selected(FN as u8));
            f[FN] = 1;
            f[ctrl] = 2;
            f[ESC] = 3;
            let mut frame = f;
            assert!(!chord.take(&mut frame)); // Do not fire on focus gain.
            frame[ctrl] = 1;
            assert!(!chord.take(&mut frame));
            frame = f;
            frame[18] = 143;
            assert!(chord.take(&mut frame));
            assert_eq!(frame.iter().copied().sum::<u16>(), 143);
            assert!(!chord.take(&mut f));
            assert_eq!(
                chord.observe(Selection::default(), false),
                Selection::default()
            );
        }
    }
}
