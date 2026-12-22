//! Native output for explicitly enabled local controls. Never subscribes to input.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::Output;
#[cfg(target_os = "linux")]
pub(super) mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::Output;
#[cfg(target_os = "macos")]
pub(super) mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::Output;

use crate::keycodes::{code, media_code};

pub(crate) fn supports(usage: u8) -> bool {
    code(usage).is_some()
}

pub(crate) fn supports_media(usage: u16) -> bool {
    media_code(usage).is_some()
}

// Mouse Button 6 is desktop output only. Its number is not a firmware action.
#[cfg(any(target_os = "macos", test))]
fn quartz_button(button: u8) -> Option<u32> {
    match button {
        1..=6 => Some(u32::from(button - 1)),
        _ => None,
    }
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn x11_button6(mapping: &[u8]) -> Option<u8> {
    // X11 reserves 4–7 for wheel motion. BTN_FORWARD is logical button 10.
    // XTEST takes a physical number, which may have been remapped.
    mapping
        .iter()
        .position(|&logical| logical == 10)
        .and_then(|index| u8::try_from(index + 1).ok())
}

#[cfg(any(target_os = "macos", test))]
fn quartz_flags(physical: u64, held: u8) -> u64 {
    // Quartz groups left and right modifiers into four independent masks.
    let [ctrl, shift, alt, cmd] = [0x11, 0x22, 0x44, 0x88].map(|mask| u64::from(held & mask != 0));
    physical | ctrl << 18 | shift << 17 | alt << 19 | cmd << 20
}

#[cfg(any(target_os = "macos", test))]
fn quartz_click_flags(current: u64, button: u8, pressed: bool, initial: &mut u8) -> u64 {
    // A very short modifier tap can have ended by the time the click reaches
    // Quartz. Carry the registered chord on the first down edge only. Never
    // synthesize keyboard events or pin those modifiers across the release.
    if button == 6 && pressed {
        quartz_flags(current, std::mem::take(initial))
    } else {
        current
    }
}

// Positive vertical deltas scroll up. Positive horizontal deltas go right.
fn scroll_step(button: u8) -> Option<(i8, i8)> {
    match button {
        9 => Some((1, 0)),
        10 => Some((-1, 0)),
        104 => Some((0, -1)),
        105 => Some((0, 1)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keycodes::{UNAVAILABLE, codes};
    use std::collections::BTreeSet;

    #[test]
    fn x11_button6_respects_pointer_mapping_and_fails_on_short_maps() {
        assert_eq!(x11_button6(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]), Some(10));
        assert_eq!(x11_button6(&[1, 2, 3, 4, 5, 6, 7, 10, 9, 8]), Some(8));
        assert_eq!(x11_button6(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 0]), None);
        assert_eq!(x11_button6(&[1, 2, 3]), None);
    }

    #[test]
    fn quick_button6_keeps_the_trigger_chord_on_down_only() {
        let mut trigger = 0b0011; // Ctrl + Shift, released before the worker starts.
        assert_eq!(quartz_click_flags(0, 4, true, &mut trigger), 0);
        assert_eq!(
            quartz_click_flags(0, 6, true, &mut trigger),
            (1 << 18) | (1 << 17)
        );
        assert_eq!(trigger, 0);
        let physical = 1 << 19; // Option pressed while Button 6 was held.
        assert_eq!(
            quartz_click_flags(physical, 6, false, &mut trigger),
            physical
        );
        assert_eq!(quartz_click_flags(0, 6, true, &mut trigger), 0);
    }

    #[test]
    fn quartz_mouse_numbers_are_zero_based_and_keep_live_modifiers() {
        assert_eq!(quartz_button(1), Some(0));
        assert_eq!(quartz_button(3), Some(2));
        assert_eq!(quartz_button(6), Some(5));
        assert_eq!(quartz_button(0), None);
        assert_eq!(quartz_button(9), None);
        assert_eq!(quartz_flags(0, 0x11), quartz_flags(0, 0x10));
        assert_eq!(quartz_flags(0, 0x11), quartz_flags(0, 0x01));
        assert_eq!(quartz_flags(0, 0x82), (1 << 20) | (1 << 17));
        let physical = (1 << 18) | (1 << 19);
        assert_eq!(quartz_flags(physical, 0x02), physical | (1 << 17));
        assert_eq!(quartz_flags(physical, 0), physical);
        assert_eq!(quartz_flags(0, 0), 0);
    }
    #[test]
    fn every_native_key_has_a_unique_release_and_a_known_usage() {
        for platform in 0..3 {
            let mut native = BTreeSet::new();
            for usage in 0..=u8::MAX {
                let id = codes(usage)[platform];
                if id != UNAVAILABLE {
                    assert_ne!(crate::bindings::key_name(usage), "?");
                    assert!(
                        native.insert(id),
                        "Duplicate key {id} on backend {platform}"
                    );
                }
            }
        }
        assert!((4..=49).chain(0xe0..=0xe7).all(supports));
        assert!(!supports(0x66));
        assert!(!supports(0));
        assert!(!supports(0xff));
        assert_eq!(codes(4), [0x1e, 30, 0]);
        assert_eq!(codes(0xe4), [0xe01d, 97, 62]);
    }
}
