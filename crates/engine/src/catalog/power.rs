//! Synapse profile timeouts are minutes unless the product uses the short
//! discrete timer. The 07:03 hardware payload is always a big-endian second count.
use super::PRODUCTS;

/// Discharge compensation for a replaceable AA cell. The displayed
/// order is different from the firmware's curve indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[repr(u8)]
pub enum Chemistry {
    Alkaline = 0,
    NickelMetalHydride = 1,
    Lithium = 2,
}
impl Chemistry {
    pub const OPTIONS: [Self; 3] = [Self::Alkaline, Self::Lithium, Self::NickelMetalHydride];
    pub fn from_curve(n: u8) -> Option<Self> {
        Self::OPTIONS.into_iter().find(|kind| *kind as u8 == n)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Alkaline => "Alkaline",
            Self::Lithium => "Lithium",
            Self::NickelMetalHydride => "Rechargeable NiMH",
        }
    }
}

pub const SHORT_TIMEOUTS: [u16; 6] = [15, 30, 60, 120, 300, 600];
pub const CLIO_X_TIMEOUTS: [u16; 5] = [1200, 1800, 2400, 3000, 3600];

pub fn clio(pid: u16) -> bool {
    matches!(pid, 0x570 | 0x5a2)
}

/// protocolAudio and MXIC store zero instead of a separate enable bit.
pub fn zero_disables(pid: u16) -> bool {
    matches!(
        pid,
        0x539
            | 0x53b
            | 0x555
            | 0x583
            | 0x584
            | 0x565
            | 0x567
            | 0x568
            | 0x56b
            | 0x56c
            | 0x56e
            | 0x574
            | 0x576
            | 0x577
            | 0x579
            | 0x57a
            | 0x587
            | 0x588
            | 0xa4e
            | 0xa51
            | 0xa55
            | 0xa58
            | 0x101b
            | 0x101c
            | 0x101e
    )
}
/// None means a continuous 15–60 minute slider.
pub fn silence_presets(pid: u16) -> Option<&'static [u16]> {
    Some(match pid {
        0x539 | 0x53b | 0x555 | 0x583 | 0x584 | 0x565 | 0x56b | 0x56c | 0x56e | 0x570 => {
            return None;
        }
        0x548 | 0x54a | 0x55a | 0x55c | 0x55e | 0x5ab => &[900, 1800, 2700],
        0x567 | 0x568 => &[900, 1200, 1500, 1800, 2700, 3600],
        0x574 | 0xa61 | 0xa64 | 0xa68 | 0xa6c | 0xa81 => &[300, 900, 1800, 2700, 3600],
        0x5a2 | 0xf64 | 0xf66 | 0xf6d => &CLIO_X_TIMEOUTS,
        _ => &super::HEADSET_TIMEOUTS,
    })
}
pub fn valid_silence_timeout(pid: u16, seconds: u16) -> bool {
    if seconds == 0 {
        return zero_disables(pid);
    }
    if let Some(presets) = silence_presets(pid) {
        presets.contains(&seconds)
    } else {
        (900..=3600).contains(&seconds) && seconds.is_multiple_of(60)
    }
}

pub fn short_timeouts(pid: u16) -> bool {
    // Pro Click V2 Vertical and Pro Click V2, wired and receiver.
    matches!(pid, 0xc7 | 0xc8 | 0xd0 | 0xd1)
}

pub fn valid_timeout(pid: u16, seconds: u16) -> bool {
    if short_timeouts(pid) {
        SHORT_TIMEOUTS.contains(&seconds)
    } else {
        (60..=900).contains(&seconds) && seconds.is_multiple_of(60)
    }
}

pub fn sleep_seconds(pid: u16, n: u16) -> Option<u16> {
    let seconds = if short_timeouts(pid) {
        n
    } else {
        n.checked_mul(60)?
    };
    valid_timeout(pid, seconds).then_some(seconds)
}

/// Get the profile's percentage grid. A range in the settings registry does
/// not itself enable hardware access. Devices with no documented grid retain
/// the original limited raw-byte control.
pub fn threshold_grid(pid: u16) -> Option<(u8, u8, u8)> {
    let model = PRODUCTS.get(&pid)?.model;
    let field = crate::panels::for_tab(model, "Power")
        .iter()
        .flat_map(|panel| &panel.fields)
        .find(|field| field.label == "Battery Threshold" && field.unit == "%")?;
    match (field.min, field.max, field.step) {
        (3, 10, 1) => Some((3, 10, 1)),
        (5, 100, 5) => Some((5, 100, 5)),
        _ => None,
    }
}

/// The middleware rounds up to a raw byte for SET and truncates on GET.
/// Rounding to nearest on SET turns a 25% threshold into 24% after a read.
pub fn threshold_raw(pid: u16, n: u16) -> Option<u8> {
    let (min, max, step) = threshold_grid(pid)?;
    let level = u8::try_from(n).ok()?;
    if !(min..=max).contains(&level) || !(level - min).is_multiple_of(step) {
        return None;
    }
    Some((n * 255).div_ceil(100) as u8)
}

pub fn threshold_percent(raw: u8) -> u8 {
    (u16::from(raw) * 100 / 255) as u8
}

pub fn readable_threshold(pid: u16, raw: u8) -> bool {
    match threshold_grid(pid) {
        Some((3, 10, 1)) => (7..=26).contains(&raw),
        // Accept pre-migration firmware values (5% was sometimes written as 12).
        Some(_) => raw >= 12,
        None => (12..=63).contains(&raw),
    }
}

pub fn writable_threshold(pid: u16, raw: u8) -> bool {
    if threshold_grid(pid).is_none() {
        return readable_threshold(pid, raw);
    }
    threshold_raw(pid, threshold_percent(raw).into()) == Some(raw)
}

/// Map a saved raw slider byte to the nearest supported threshold on load.
pub fn saved_threshold(pid: u16, raw: u8) -> Option<u8> {
    if writable_threshold(pid, raw) {
        return Some(raw);
    }
    if !(12..=63).contains(&raw) {
        return None;
    }
    let (min, max, step) = threshold_grid(pid)?;
    let percent = (u16::from(raw) * 100 + 127) / 255;
    if !(u16::from(min)..=u16::from(max)).contains(&percent) {
        return None;
    }
    let steps = (percent - u16::from(min) + u16::from(step) / 2) / u16::from(step);
    threshold_raw(pid, u16::from(min) + steps * u16::from(step))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::Control;

    #[test]
    fn all_registered_threshold_grids_round_trip() {
        for p in PRODUCTS.values() {
            let Some((min, max, step)) = threshold_grid(p.pid) else {
                continue;
            };
            for n in min..=max {
                let raw = threshold_raw(p.pid, n.into());
                if (n - min).is_multiple_of(step) {
                    let raw = raw.unwrap();
                    assert_eq!(threshold_percent(raw), n);
                    assert!(readable_threshold(p.pid, raw));
                    assert!(writable_threshold(p.pid, raw));
                } else {
                    assert_eq!(raw, None);
                }
            }
        }
        for pid in [0xa7, 0xa8, 0xe7, 0xe8] {
            assert_eq!(threshold_raw(pid, 25), Some(64));
            assert_eq!(threshold_raw(pid, 100), Some(255));
            assert_eq!(threshold_raw(pid, 101), None);
            assert_eq!(saved_threshold(pid, 38), Some(39));
            assert_eq!(saved_threshold(pid, 63), Some(64));
        }
        assert_eq!(threshold_raw(0x62, 3), Some(8));
        assert_eq!(threshold_raw(0x62, 11), None);
        assert!(!writable_threshold(0x80, 255));
    }

    #[test]
    fn timeout_units_follow_both_connections() {
        for pid in [0xc7, 0xc8, 0xd0, 0xd1] {
            assert!(
                PRODUCTS[&pid]
                    .controls
                    .iter()
                    .any(|c| matches!(c, Control::Sleep(_)))
            );
            for seconds in SHORT_TIMEOUTS {
                assert_eq!(sleep_seconds(pid, seconds), Some(seconds));
            }
            for seconds in [1, 5, 75, 180, 900] {
                assert_eq!(sleep_seconds(pid, seconds), None);
            }
        }
        assert_eq!(sleep_seconds(0xa8, 15), Some(900));
        assert_eq!(sleep_seconds(0xa8, u16::MAX), None);
    }
}
