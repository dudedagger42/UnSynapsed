//! Wireless Control Pod. HID report 1 carries a single discrete gesture,
//! separate from the paired GATT service used to change the device mode.
pub const PID: u16 = 0x0566;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    Clockwise,
    Counterclockwise,
    Mute,
    Double,
    Triple,
    Source,
    SourceDouble,
}
impl Gesture {
    pub(super) fn assignable(id: &str) -> Option<Self> {
        Some(match id {
            "ControlPodClockwise" => Self::Clockwise,
            "ControlPodAnticlockwise" => Self::Counterclockwise,
            "ControlPodDoubleClick" => Self::Double,
            "ControlPodTripleClick" => Self::Triple,
            "ControlPodSourceClick" => Self::Source,
            "ControlPodSourceDoubleClick" => Self::SourceDouble,
            _ => return None,
        })
    }

    // Index in the shared consumer decoder, followed by the output usage.
    // The source selector requires an audio policy in the host application.
    pub(super) fn media(self) -> Option<(i8, u16)> {
        Some(match self {
            Self::Clockwise => (1, 0xe9),
            Self::Counterclockwise => (-1, 0xea),
            Self::Mute => (2, 0xe2),
            Self::Double => (5, 0xcd),
            Self::Triple => (3, 0xb5),
            Self::Source | Self::SourceDouble => return None,
        })
    }
}

pub(super) fn accepts_descriptor(desc: &[u8]) -> bool {
    super::reports::private_report(desc, 1, |len| (3..=63).contains(&len), true)
}

pub(super) fn decode(data: &[u8]) -> Option<Gesture> {
    let [1, source, top, dial, pad @ ..] = data else {
        return None;
    };
    if data.len() > 64 || pad.iter().any(|&b| b != 0) {
        return None;
    }
    // Ignore releases, hold/pairing, audio mode and ambiguous packets.
    Some(match (*source, *top, *dial) {
        (0, 0, 1) => Gesture::Clockwise,
        (0, 0, 255) => Gesture::Counterclockwise,
        (0, 1, 0) => Gesture::Mute,
        (0, 2, 0) => Gesture::Double,
        (0, 3, 0) => Gesture::Triple,
        (1, 0, 0) => Gesture::Source,
        (2, 0, 0) => Gesture::SourceDouble,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_private_gesture_arrays_are_accepted() {
        let mut desc = [
            5, 1, 9, 0, 0xa1, 1, 0x85, 1, 9, 3, 0x75, 8, 0x95, 3, 0x81, 0, 0xc0,
        ];
        assert!(accepts_descriptor(&desc));
        for usage in [2, 5, 6] {
            desc[3] = usage;
            assert!(!accepts_descriptor(&desc));
        }
        let mut vendor = [
            6, 0, 255, 9, 1, 0xa1, 1, 0x85, 1, 9, 1, 0x75, 8, 0x95, 7, 0x81, 2, 0xc0,
        ];
        assert!(accepts_descriptor(&vendor));
        for (i, value) in [(2, 0), (8, 2), (12, 1), (14, 2), (16, 3)] {
            let old = vendor[i];
            vendor[i] = value;
            assert!(!accepts_descriptor(&vendor));
            vendor[i] = old;
        }
    }
    #[test]
    fn top_source_and_rotation_are_distinct_pulses() {
        for (event, gesture) in [
            ([1, 0, 0, 255], Gesture::Counterclockwise),
            ([1, 0, 0, 1], Gesture::Clockwise),
            ([1, 0, 1, 0], Gesture::Mute),
            ([1, 0, 2, 0], Gesture::Double),
            ([1, 0, 3, 0], Gesture::Triple),
            ([1, 1, 0, 0], Gesture::Source),
            ([1, 2, 0, 0], Gesture::SourceDouble),
        ] {
            assert_eq!(decode(&event), Some(gesture));
            let mut padded = [0; 16];
            padded[..4].copy_from_slice(&event);
            assert_eq!(decode(&padded), Some(gesture));
            padded[5] = 1;
            assert_eq!(decode(&padded), None);
        }
        for invalid in [
            [1, 0, 0, 0],
            [2, 1, 0, 0],
            [1, 0, 4, 0],
            [1, 3, 0, 0],
            [1, 1, 1, 0],
            [1, 0, 2, 1],
            [1, 0, 0, 2],
        ] {
            assert_eq!(decode(&invalid), None);
        }
        assert_eq!(Gesture::assignable("ControlPodClick"), None);
        assert_eq!(Gesture::assignable("ControlPodPressHold"), None);
    }
}
