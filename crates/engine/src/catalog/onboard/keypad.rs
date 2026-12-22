//! Fixed gaming keypads and the isolated number pads on two legacy mice.
//! Never derive a filter code from a saved binding or apply it to a keyboard.
pub fn supported(pid: u16) -> bool {
    matches!(pid, 0x022b | 0x0244) || side(pid)
}

pub fn side(pid: u16) -> bool {
    matches!(pid, 0x50 | 0x53)
}

// The Hex V2 (HPAD_NUM_1..7) and Chroma (SPAD_NUM_1..12) use
// page 7 KeyInput. The controller's DKM list is not a key map.
pub const NUMBERS: [(&str, u8, u16); 12] = [
    ("KEY_1", 30, 2),
    ("KEY_2", 31, 3),
    ("KEY_3", 32, 4),
    ("KEY_4", 33, 5),
    ("KEY_5", 34, 6),
    ("KEY_6", 35, 7),
    ("KEY_7", 36, 8),
    ("KEY_8", 37, 9),
    ("KEY_9", 38, 10),
    ("KEY_0", 39, 11),
    ("KEY_HYPEN", 45, 12),
    ("KEY_EQUAL", 46, 13),
];

pub fn switches(pid: u16) -> &'static [(&'static str, u8, u16)] {
    match pid {
        0x50 => &NUMBERS[..7],
        0x53 => &NUMBERS,
        0x22b | 0x244 => &KEYS,
        _ => &[],
    }
}

/// Logical sources 0 (boot), 1 (extended) and 2 (wheel). On the two
/// mice, MI_00 contains the pointer. Never request that interface.
#[cfg(any(not(windows), test))]
pub fn source(pid: u16, interface: usize) -> Option<usize> {
    match (pid, interface) {
        (0x50 | 0x53, 2) => Some(0),
        (0x50 | 0x53, 1) => Some(1),
        (0x22b | 0x244, 0..=2) => Some(interface),
        _ => None,
    }
}

// Physical order, followed by the separate thumb button.
// Layout ID, default USB usage, non-extended make code.
pub(super) const KEYS: [(&str, u8, u16); 21] = [
    ("KEY_1", 30, 0x02),
    ("KEY_2", 31, 0x03),
    ("KEY_3", 32, 0x04),
    ("KEY_4", 33, 0x05),
    ("KEY_5", 34, 0x06),
    ("KEY_TAB", 43, 0x0f),
    ("KEY_Q", 20, 0x10),
    ("KEY_W", 26, 0x11),
    ("KEY_E", 8, 0x12),
    ("KEY_R", 21, 0x13),
    ("KEY_CAPS_LOCK", 57, 0x3a),
    ("KEY_A", 4, 0x1e),
    ("KEY_S", 22, 0x1f),
    ("KEY_D", 7, 0x20),
    ("KEY_F", 9, 0x21),
    ("KEY_LEFT_SHIFT", 225, 0x2a),
    ("KEY_Z", 29, 0x2c),
    ("KEY_X", 27, 0x2d),
    ("KEY_C", 6, 0x2e),
    ("KEY_SPACEBAR", 44, 0x39),
    ("KEY_LEFT_ALT", 226, 0x38),
];

pub(super) const CLICK: u8 = 21;
pub(super) const UP: u8 = 22;
pub(super) const DOWN: u8 = 23;

pub(super) fn position(pid: u16, id: &str) -> Option<u8> {
    match (pid, id) {
        (0x22b | 0x244, "ScrollButton") => Some(CLICK),
        (0x22b | 0x244, "ScrollUp") => Some(UP),
        (0x22b | 0x244, "ScrollDown") => Some(DOWN),
        _ => switches(pid)
            .iter()
            .position(|&(name, ..)| name == id)
            .map(|i| i as u8),
    }
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Default)]
pub(super) struct Plan {
    pub pid: u16,
    pub buttons: u32,
    pub stick: Option<bool>, // 4-way or 8-way, absent when only buttons were selected
}

impl Plan {
    pub fn valid_for(self, pid: u16) -> bool {
        self.pid == pid
            && supported(pid)
            && (self.keys() || self.wheel())
            && self.buttons >> (DOWN + 1) == 0
            && (!side(pid) || (self.stick.is_none() && self.buttons >> switches(pid).len() == 0))
    }
    pub fn keys(self) -> bool {
        self.stick.is_some() || self.buttons & ((1 << CLICK) - 1) != 0
    }
    pub fn wheel(self) -> bool {
        self.buttons >> CLICK != 0
    }
    pub fn takes(self, i: u8) -> bool {
        i <= DOWN && self.buttons & (1 << i) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::PRODUCTS;
    use std::collections::BTreeSet;

    #[test]
    fn only_physical_keypad_buttons_are_eligible() {
        let mut codes = BTreeSet::new();
        let mut usages = BTreeSet::new();
        for (_, usage, scan) in KEYS {
            assert!(codes.insert(scan));
            assert!(usages.insert(usage));
            assert!(super::super::output::supports(usage));
        }
        for p in PRODUCTS.values().filter(|p| supported(p.pid)) {
            assert_eq!(p.family, if side(p.pid) { "Mouse" } else { "Keypad" });
            assert_eq!(p.pid, p.model);
            assert!(!p.bluetooth);
            let positions: BTreeSet<_> = p
                .layout()
                .buttons
                .iter()
                .filter(|b| b.assignment_allowed(p))
                .filter_map(|b| position(p.pid, &b.id))
                .collect();
            let len = if side(p.pid) {
                switches(p.pid).len() as u8
            } else {
                DOWN + 1
            };
            assert_eq!(positions, (0..len).collect());
        }
        assert!(!supported(0x2eb));
        assert!(position(0x244, "KEY_UP_ARROW").is_none());
        assert!(position(0x244, "KEY_B").is_none());
        assert!(position(0x50, "KEY_8").is_none());
        assert!(position(0x53, "ScrollUp").is_none());
        assert!(position(0xe7, "KEY_1").is_none());
    }
    #[test]
    fn side_pads_never_claim_a_cursor_interface_or_stick() {
        for (pid, n) in [(0x50, 7), (0x53, 12)] {
            let plan = Plan {
                pid,
                buttons: (1 << n) - 1,
                stick: None,
            };
            assert!(plan.valid_for(pid));
            assert!(!plan.valid_for(0x244));
            assert!(
                !Plan {
                    stick: Some(true),
                    ..plan
                }
                .valid_for(pid)
            );
            assert!(
                !Plan {
                    buttons: 1 << n,
                    ..plan
                }
                .valid_for(pid)
            );
            assert!(
                !Plan {
                    buttons: 1 << CLICK,
                    ..plan
                }
                .valid_for(pid)
            );
            assert_eq!(source(pid, 0), None);
            assert_eq!(source(pid, 1), Some(1));
            assert_eq!(source(pid, 2), Some(0));
            for (i, &(_, usage, code)) in switches(pid).iter().enumerate() {
                assert_eq!(usage, [30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 45, 46][i]);
                assert_eq!(code, 2 + i as u16);
                assert!(super::super::output::supports(usage));
            }
        }
    }
}
