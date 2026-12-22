//! The 02EB uses two entries in the analog snapshot. The 022B and 0244
//! instead report four independent switches on the keypad itself.

const REPORT: u8 = 0x0b;
const THRESHOLD: u16 = 20_000;

/// The digital direction table supplies keyboard navigation when there is
/// no explicit assignment. These are HID output usages, never button IDs.
pub(super) fn navigation(id: &str) -> Option<u8> {
    Some(match id {
        "KEY_UP_ARROW" | "KEY_UP_DPAD" => 0x52,
        "KEY_DOWN_ARROW" | "KEY_DOWN_DPAD" => 0x51,
        "KEY_RIGHT_ARROW" | "KEY_RIGHT_DPAD" => 0x4f,
        "KEY_LEFT_ARROW" | "KEY_LEFT_DPAD" => 0x50,
        "KEY_UP_LEFT_ARROW" => 0x4a,    // Home
        "KEY_UP_RIGHT_ARROW" => 0x4b,   // Page Up
        "KEY_DOWN_LEFT_ARROW" => 0x4d,  // End
        "KEY_DOWN_RIGHT_ARROW" => 0x4e, // Page Down
        _ => return None,
    })
}

fn payload_len(bytes: u32) -> bool {
    // The reader uses a byte offset and needs one complete key/value tuple.
    (3..=255).contains(&bytes)
}

pub(crate) fn accepts_descriptor(desc: &[u8]) -> bool {
    super::reports::accepts_snapshot(desc, REPORT.into(), payload_len)
}

/// Each valid report replaces both axes. A missing axis is released even
/// when the packet still contains other keys. Never retain those keys.
pub(crate) fn decode_all(report: &[u8], eight_way: bool) -> Option<[Option<&'static str>; 2]> {
    let (&REPORT, mut data) = report.split_first()? else {
        return None;
    };
    if !payload_len(data.len().try_into().ok()?) {
        return None;
    }
    let (mut x, mut y) = (None, None);
    while let Some(&id) = data.first() {
        if id == 0 {
            if data.iter().any(|&b| b != 0) {
                return None;
            }
            break;
        }
        let [_, hi, lo, rest @ ..] = data else {
            return None;
        };
        data = rest;
        let axis = match id {
            0xfb => &mut x,
            0xfc => &mut y,
            _ => continue,
        };
        let value = i16::from_be_bytes([*hi, *lo]);
        if axis.replace(value).is_some() {
            return None;
        }
    }
    let direction = |v: i16| {
        if v.unsigned_abs() >= THRESHOLD {
            v.signum()
        } else {
            0
        }
    };
    Some(directions(
        direction(x.unwrap_or_default()),
        direction(y.unwrap_or_default()),
        eight_way,
    ))
}

pub(super) fn directions(x: i16, y: i16, eight_way: bool) -> [Option<&'static str>; 2] {
    if eight_way {
        let id = match (x, y) {
            (0, 1) => Some("KEY_UP_DPAD"),
            (1, 1) => Some("KEY_UP_RIGHT_ARROW"),
            (1, 0) => Some("KEY_RIGHT_DPAD"),
            (1, -1) => Some("KEY_DOWN_RIGHT_ARROW"),
            (0, -1) => Some("KEY_DOWN_DPAD"),
            (-1, -1) => Some("KEY_DOWN_LEFT_ARROW"),
            (-1, 0) => Some("KEY_LEFT_DPAD"),
            (-1, 1) => Some("KEY_UP_LEFT_ARROW"),
            _ => None,
        };
        return [id, None];
    }
    // In 4-way mode the two cardinal bindings fire independently.
    [
        match x {
            -1 => Some("KEY_LEFT_ARROW"),
            1 => Some("KEY_RIGHT_ARROW"),
            _ => None,
        },
        match y {
            -1 => Some("KEY_DOWN_ARROW"),
            1 => Some("KEY_UP_ARROW"),
            _ => None,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accept_analog_input_snapshots() {
        let mut desc = [
            5, 1, 9, 0, 0xa1, 1, 0x85, REPORT, 9, 3, 0x75, 8, 0x95, 63, 0x81, 0, 0xc0,
        ];
        assert!(accepts_descriptor(&desc));
        for (pos, replacement) in [(7, 4), (11, 1), (13, 2), (14, 0xb1)] {
            let original = desc[pos];
            desc[pos] = replacement;
            assert!(!accepts_descriptor(&desc));
            desc[pos] = original;
        }
    }

    #[test]
    fn analog_snapshot_combines_diagonals_only_in_eight_way_mode() {
        for (x, y, expected) in [
            (0_i16, 20000_i16, "KEY_UP_DPAD"),
            (20000, 20000, "KEY_UP_RIGHT_ARROW"),
            (32767, 19999, "KEY_RIGHT_DPAD"),
            (20000, -20000, "KEY_DOWN_RIGHT_ARROW"),
            (-19999, -32768, "KEY_DOWN_DPAD"),
            (-32768, -20000, "KEY_DOWN_LEFT_ARROW"),
            (-20000, 0, "KEY_LEFT_DPAD"),
            (-20000, 32767, "KEY_UP_LEFT_ARROW"),
        ] {
            let [a, b] = x.to_be_bytes();
            let [c, d] = y.to_be_bytes();
            let data = [REPORT, 0xfc, c, d, 0x14, 1, 0, 0xfb, a, b, 0, 0, 0];
            assert_eq!(decode_all(&data, true), Some([Some(expected), None]));
        }
        let data = [REPORT, 0xfb, 0x80, 0, 0xfc, 0x4e, 0x20];
        assert_eq!(
            decode_all(&data, false),
            Some([Some("KEY_LEFT_ARROW"), Some("KEY_UP_ARROW")])
        );
        assert_eq!(
            decode_all(&data[..4], false),
            Some([Some("KEY_LEFT_ARROW"), None])
        );
        assert_eq!(decode_all(&[REPORT, 0x14, 1, 0], false), Some([None, None]));
        assert_eq!(
            decode_all(&[REPORT, 0xfb, 0x4e, 0x1f], true),
            Some([None, None])
        );
        assert_eq!(decode_all(&[REPORT, 0, 0, 0], true), Some([None, None]));
    }

    #[test]
    fn invalid_packets_do_not_change_the_stick_state() {
        for data in [
            &[4, 0xfb, 0x80, 0][..],
            &[REPORT, 0xfb, 1],
            &[REPORT, 0xfb, 0, 0, 0xfc, 0x80],
            &[REPORT, 0, 0, 0, 0xfc, 0x80, 0],
            &[REPORT, 0xfb, 0, 0, 0xfb, 0x80, 0],
        ] {
            assert_eq!(decode_all(data, true), None);
        }
    }
}
