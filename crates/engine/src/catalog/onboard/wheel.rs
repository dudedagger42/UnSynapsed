//! Two input collections used by keyboard wheels. Never inspect a regular
//! keyboard report or the paired mouse's numbered report on the receiver.
const MEDIA_ID: u8 = 2;
const CONSUMER: u32 = 0x000c_0001;
const MOUSE: u32 = 0x0001_0002;
const WHEEL: u32 = 0x0001_0038;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layout {
    Consumer(usize),
    Relative,
}

impl Layout {
    pub(crate) fn decode(&self, report: &[u8]) -> Option<i8> {
        match *self {
            Self::Consumer(len) => {
                // The Windows HID API reconstructs descriptors from preparsed
                // data and loses final constant bytes for numbered reports.
                let padded = cfg!(windows) && len == 3 && matches!(report.len(), 16 | 22 | 48);
                let [MEDIA_ID, lo, hi, tail @ ..] = report else {
                    return None;
                };
                if (report.len() != len && !padded) || tail.iter().any(|&x| x != 0) {
                    return None;
                }
                match u16::from_le_bytes([*lo, *hi]) {
                    0 => Some(0),
                    0xe9 => Some(1),
                    0xea => Some(-1),
                    0xe2 => Some(2),
                    0xb5 => Some(3),
                    0xb6 => Some(4),
                    0xcd => Some(5),
                    _ => None,
                }
            }
            Self::Relative => {
                // HIDAPI strips Windows' leading zero on unnumbered reports.
                // Byte 2 may be horizontal AC Pan. Only byte 3 is Wheel.
                let [_, _, _, delta, _, _, _, _] = report else {
                    return None;
                };
                let delta = *delta as i8;
                (delta != i8::MIN).then_some(delta.signum())
            }
        }
    }
}

pub(crate) fn consumer(desc: &[u8]) -> Option<Layout> {
    match input_bits(desc, MEDIA_ID, CONSUMER, false)?.0 {
        bits @ (16 | 120 | 168 | 376) => Some(Layout::Consumer(1 + bits / 8)),
        _ => None,
    }
}

pub(crate) fn relative(desc: &[u8]) -> Option<Layout> {
    (input_bits(desc, 0, MOUSE, false)?.0 == 64).then_some(Layout::Relative)
}

/// A macOS seize covers the entire interface. Require one unnumbered
/// keyboard wheel, without any additional application collections. A
/// vendor byte at the same offset as AC Pan must never create a scroll.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn dedicated(desc: &[u8]) -> Option<bool> {
    let (bits, pan) = input_bits(desc, 0, MOUSE, true)?;
    (bits == 64).then_some(pan)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn rotation(data: &[u8], pan: bool) -> Option<(i8, i8)> {
    // Never turn pointer traffic into a shortcut or replay vendor bytes.
    let &[0, _, horizontal, vertical, 0, 0, 0, 0] = data else {
        return None;
    };
    let (v, h) = (vertical as i8, if pan { horizontal as i8 } else { 0 });
    (v != i8::MIN && h != i8::MIN).then_some((v, h))
}

#[derive(Default)]
struct Local {
    usages: Vec<u32>,
    min: Option<u32>,
    max: Option<u32>,
}

impl Local {
    fn single(&self) -> Option<u32> {
        match self.usages.as_slice() {
            [usage] if self.min.is_none() && self.max.is_none() => Some(*usage),
            _ => None,
        }
    }
}

// Accept the actual USB layouts, including descriptors containing several
// applications. A usage belongs only to its next main item. Only inputs
// in the selected report advance its bit offset, including constant padding.
fn input_bits(
    mut desc: &[u8],
    target: u8,
    application: u32,
    dedicated: bool,
) -> Option<(usize, bool)> {
    let (mut depth, mut root) = (0usize, None);
    let (mut id, mut page) = (0u8, 0u32);
    let (mut width, mut count) = (0usize, 0usize);
    let (mut min, mut max) = (None, None);
    let mut local = Local::default();
    let mut bits = 0usize;
    let mut found = false;
    let mut pan = false;
    while let Some((&tag, rest)) = desc.split_first() {
        let size = [0, 1, 2, 4][usize::from(tag & 3)];
        let (data, next) = rest.split_at_checked(size)?;
        desc = next;
        let mut buf = [0u8; 4];
        buf[..size].copy_from_slice(data);
        let value = u32::from_le_bytes(buf);
        let usage = if size == 4 { value } else { page << 16 | value };
        match tag {
            0x05..=0x07 if value <= 0xffff => page = value,
            0x09..=0x0b => local.usages.push(usage),
            0x19..=0x1b if local.min.is_none() => local.min = Some(usage),
            0x29..=0x2b if local.max.is_none() => local.max = Some(usage),
            0x15..=0x17 => {
                let shift = 32 - size * 8;
                min = Some(((value << shift) as i32) >> shift);
            }
            0x25..=0x27 => max = Some(value),
            0x75..=0x77 => width = value as usize,
            0x85 if value != 0 && target != 0 => id = value as u8,
            0x95..=0x97 => count = value as usize,
            0xa1 => {
                if depth == 0 {
                    if dedicated && root.is_some() {
                        return None;
                    }
                    root = if value == 1 { local.single() } else { None };
                    if dedicated && root != Some(application) {
                        return None;
                    }
                } else if value == 1 {
                    return None;
                }
                depth += 1;
            }
            0xc0 => depth = depth.checked_sub(1)?,
            0x81..=0x83 => {
                if depth == 0 || width == 0 || count == 0 || (target != 0 && id == 0) {
                    return None;
                }
                if id == target {
                    if root != Some(application) {
                        return None;
                    }
                    if value & 1 == 0 {
                        if target == MEDIA_ID {
                            // A single absolute, 16-bit Consumer Control array.
                            // Require an identity mapping from index to usage.
                            let range = max?;
                            if found
                                || bits != 0
                                || value != 0
                                || width != 16
                                || count != 1
                                || !local.usages.is_empty()
                                || min != Some(0)
                                || !(0xea..=0xffff).contains(&range)
                                || local.min != Some(0x000c_0000)
                                || local.max != Some(0x000c_0000 | range)
                            {
                                return None;
                            }
                            found = true;
                        } else if local.usages.contains(&WHEEL) {
                            if found
                                || local.single() != Some(WHEEL)
                                || bits != 24
                                || value != 6
                                || width != 8
                                || count != 1
                                || min != Some(-127)
                                || max != Some(127)
                            {
                                return None;
                            }
                            found = true;
                        } else if dedicated {
                            match (bits, width, count) {
                                (0, 1, 1..=8)
                                    if value == 2
                                        && local.min == Some(0x0009_0001)
                                        && local.max == Some(0x0009_0000 + count as u32) => {}
                                (8, 8, 1..=2) | (16, 8, 1) if page >= 0xff00 => {}
                                (16, 8, 1)
                                    if local.single() == Some(0x000c_0238)
                                        && value == 6
                                        && min == Some(-127)
                                        && max == Some(127) =>
                                {
                                    pan = true
                                }
                                (32, 16, 2)
                                    if value == 6 && local.usages == [0x0001_0030, 0x0001_0031] => {
                                }
                                _ => return None,
                            }
                        } else if local.min.is_some_and(|m| m <= WHEEL)
                            && local.max.is_some_and(|m| WHEEL <= m)
                        {
                            // The observed wheel is always its own signed axis.
                            return None;
                        }
                    }
                    bits = bits.checked_add(width.checked_mul(count)?)?;
                }
            }
            // Physical limits, unit, exponent, Output and Feature do not
            // contribute to these input reports. Reject unsupported items.
            0x35..=0x37 | 0x45..=0x47 | 0x55..=0x57 | 0x65..=0x67 | 0x91..=0x93 | 0xb1..=0xb3 => (),
            _ => return None,
        }
        if tag & 0x0c == 0 {
            local = Local::default();
        }
    }
    (depth == 0 && found).then_some((bits, pan))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ID 2, Consumer page 0..=0x23c and a single 16-bit usage.
    const ARRAY: &[u8] = &[
        5, 12, 9, 1, 0xa1, 1, 0x85, 2, 0x19, 0, 0x2a, 0x3c, 2, 0x15, 0, 0x26, 0x3c, 2, 0x95, 1,
        0x75, 16, 0x81, 0,
    ];

    #[test]
    fn consumer_array_uses_both_usage_bytes_and_all_declared_padding() {
        for padding in [13u8, 19, 45] {
            let desc = [ARRAY, &[0x75, 8, 0x95, padding, 0x81, 1, 0xc0]].concat();
            let layout = consumer(&desc).unwrap();
            let mut report = vec![0; 3 + usize::from(padding)];
            report[0] = 2;
            for (key, expected) in [
                (0xe9, Some(1)),
                (0xea, Some(-1)),
                (0xe2, Some(2)),
                (0, Some(0)),
                (0xb5, Some(3)),
                (0xb6, Some(4)),
                (0xcd, Some(5)),
                (0xb7, None),
            ] {
                report[1] = key;
                assert_eq!(layout.decode(&report), expected);
            }
            report[1] = 0xe9;
            assert_eq!(layout.decode(&report[..3]), None);
            report[2] = 1;
            assert_eq!(layout.decode(&report), None);
            report[2] = 0;
            report[4] = 1;
            assert_eq!(layout.decode(&report), None);
            report[4] = 0;
            report[0] = 4;
            assert_eq!(layout.decode(&report), None);
        }
    }

    #[test]
    fn consumer_needs_the_correct_application_id_and_index_range() {
        let desc = [ARRAY, &[0xc0]].concat();
        assert_eq!(consumer(&desc).unwrap().decode(&[2, 0xe9, 0]), Some(1));
        for (index, value) in [
            (1, 1),
            (3, 6),
            (7, 10),
            (9, 1),
            (12, 0),
            (19, 2),
            (21, 8),
            (23, 2),
        ] {
            let mut bad = desc.clone();
            bad[index] = value;
            assert!(consumer(&bad).is_none());
        }
        assert!(consumer(ARRAY).is_none());
        assert!(consumer(&[ARRAY, ARRAY, &[0xc0, 0xc0]].concat()).is_none());
    }

    const MOUSE_HEAD: &[u8] = &[5, 1, 9, 2, 0xa1, 1];
    const BUTTONS: &[u8] = &[
        9, 1, 0xa1, 0, 5, 9, 0x19, 1, 0x29, 5, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 5, 0x81, 2, 0x95,
        3, 0x81, 3,
    ];
    const PAN: &[u8] = &[
        6, 0, 0xff, 0x75, 8, 0x95, 1, 0x81, 3, 5, 12, 0x0a, 0x38, 2, 0x15, 0x81, 0x25, 127, 0x81, 6,
    ];
    const AXES: &[u8] = &[
        5, 1, 9, 0x38, 0x15, 0x81, 0x25, 127, 0x75, 8, 0x95, 1, 0x81, 6, 9, 0x30, 9, 0x31, 0x16, 0,
        0x80, 0x26, 0xff, 127, 0x75, 16, 0x95, 2, 0x81, 6, 0xc0, 0xc0,
    ];

    #[test]
    fn vertical_wheel_is_distinct_from_ac_pan_and_the_receivers_mouse() {
        let vendor = &[
            6, 0, 0xff, 9, 0x40, 0x75, 8, 0x95, 2, 0x15, 0x81, 0x25, 127, 0x81, 2,
        ];
        for middle in [PAN, vendor] {
            let desc = [MOUSE_HEAD, BUTTONS, middle, AXES].concat();
            let wheel = relative(&desc).unwrap();
            assert_eq!(dedicated(&desc), Some(middle == PAN));
            assert!(dedicated(&[desc.as_slice(), &[5, 1, 9, 6, 0xa1, 1, 0xc0]].concat()).is_none());
            let mut unknown = desc.clone();
            unknown[11] = 7; // keyboard page in a mouse collection
            assert!(dedicated(&unknown).is_none());
            for (delta, expected) in [(0, Some(0)), (5, Some(1)), (0xff, Some(-1)), (128, None)] {
                assert_eq!(wheel.decode(&[0, 0, 1, delta, 5, 0, 0, 0]), expected);
            }
            assert_eq!(wheel.decode(&[0; 7]), None);
            assert_eq!(wheel.decode(&[0; 9]), None);
        }
        let sibling = [MOUSE_HEAD, &[0x85, 10], BUTTONS, PAN, AXES].concat();
        assert!(relative(&sibling).is_none());
        assert!(consumer(&[sibling.as_slice(), ARRAY, &[0xc0]].concat()).is_some());
    }

    #[test]
    fn isolated_wheel_never_turns_vendor_bytes_or_pointer_actions_into_scroll() {
        let data = [0, 0, 0xfe, 1, 0, 0, 0, 0];
        assert_eq!(rotation(&data, true), Some((1, -2)));
        assert_eq!(rotation(&data, false), Some((1, 0)));
        for offset in [0, 3, 4, 5, 6, 7] {
            let mut other = data;
            other[offset] = 128;
            assert_eq!(rotation(&other, false), None);
        }
        assert_eq!(rotation(&data[..7], true), None);
    }

    #[test]
    fn reject_unsigned_absolute_missing_or_displaced_wheels() {
        for (index, value) in [(1, 12), (3, 0x30), (5, 0), (9, 16), (13, 2)] {
            let mut axes = AXES.to_vec();
            axes[index] = value;
            assert!(relative(&[MOUSE_HEAD, BUTTONS, PAN, &axes].concat()).is_none());
        }
        assert!(relative(&[MOUSE_HEAD, BUTTONS, AXES].concat()).is_none());
    }
}
