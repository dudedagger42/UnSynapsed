//! USB intensity and gain controls for haptic devices, and enclosure
//! brightness. No haptic playback, device-mode or fan commands.
use super::{Link, Value, vibration};
use anyhow::{Context, Result, bail, ensure};

// Freyja represents off and six gain steps with one global 16-bit gain.
// Soma selects useFWHapticIntensity and retains a level while disabled.
pub const GAIN: [u8; 7] = [0, 17, 33, 50, 67, 83, 100];

pub(super) fn read(link: &mut Link) -> Result<Value> {
    let (enabled, level) = match link.pid {
        0xf45 => {
            // Global selector 0, body part 0000 (all regions).
            let [0, 0, 0, 0, gain] = link.request(0, 0x16, 0x88, 3, &[0, 0, 0])?[..] else {
                bail!("Invalid Freyja gain report")
            };
            let level = GAIN
                .iter()
                .position(|&v| v == gain)
                .context("Unknown Freyja gain")?;
            (level != 0, level as u8)
        }
        0x567 | 0x568 | 0x59f => match link.request(31, 22, 165, 0, &[])?[..] {
            [0, 0] => (false, 0),
            [1, n @ 1..=6] => (true, n),
            _ => bail!("Invalid headset intensity"),
        },
        0xf66 | 0xf6d => {
            let [enabled @ 0..=1, level @ 1..=6] =
                link.request(if link.pid == 0xf66 { 31 } else { 0 }, 0x16, 0xa5, 0, &[])?[..]
            else {
                bail!("Invalid Soma intensity report")
            };
            (enabled == 1, level)
        }
        _ => bail!("Unsupported haptic device"),
    };
    Ok(Value::Haptics { enabled, level })
}

pub(super) fn write(link: &mut Link, value: Value) -> Result<()> {
    let Value::Haptics { enabled, level } = value else {
        bail!("Expected haptic intensity")
    };
    match link.pid {
        0xf45 if enabled == (level != 0) => {
            let gain = *GAIN
                .get(usize::from(level))
                .context("Invalid Freyja level")?;
            link.request(0, 0x16, 8, 5, &[0, 0, 0, 0, gain])?;
        }
        0x567 | 0x568 | 0x59f if enabled == (level != 0) && level <= 6 => {
            link.request(31, 22, 37, 2, &[u8::from(enabled), level])?;
            // Synapse follows the Pro intensity command (8a) with the
            // current perception volume (8c/09). Do not copy the capture's
            // 67% over the user's independent gain. If firmware can't
            // report that control, leave it alone and verify intensity
            // through the usual caller readback. The V4 X has no gain.
            // RGBLizard/razer-kraken-v4-pro-linux, captures/C-haptics.cmds.txt
            if matches!(link.pid, 0x567 | 0x568)
                && let Ok(gain) = vibration::gain(link)
            {
                vibration::set_gain(link, gain)?;
                ensure!(vibration::gain(link)? == gain, "Haptics setting changed");
            }
        }
        0xf66 | 0xf6d if (1..=6).contains(&level) => {
            link.request(
                if link.pid == 0xf66 { 31 } else { 0 },
                0x16,
                0x25,
                2,
                &[u8::from(enabled), level],
            )?;
        }
        _ => bail!("Unsupported haptic setting"),
    }
    Ok(())
}

// Fiver V2 resolves its brightness GET via the legacy LED ID list,
// then SET targets all LEDs on profile 1. Avoid overwriting different
// per-LED values or unrelated status indicators with a global change.
pub(super) fn core_brightness(link: &mut Link) -> Result<Value> {
    ensure!(link.pid == 0xf51, "Wrong enclosure");
    let data = link.request(0, 3, 0x89, 80, &[])?;
    let (&count, ids) = data.split_first().context("Missing Core X V2 LED count")?;
    let ids = ids
        .get(..usize::from(count))
        .context("Incomplete Core X V2 LED list")?;
    ensure!(
        !ids.is_empty()
            && ids.iter().enumerate().all(|(i, &id)| {
                matches!(id, 4 | 5 | 10 | 11 | 16..=18 | 21) && !ids[..i].contains(&id)
            }),
        "Unsupported Core X V2 LED layout"
    );
    let mut common = None;
    for &id in ids {
        let [1, echo, raw] = link.request(0, 3, 0x83, 3, &[1, id])?[..] else {
            bail!("Invalid Core X V2 brightness report")
        };
        ensure!(
            echo == id && common.is_none_or(|n| n == raw),
            "Core X V2 LEDs differ"
        );
        common = Some(raw);
    }
    Ok(Value::Brightness(common.context("No Core X V2 LEDs")?))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        catalog::{Control, PRODUCTS, Product, read_controls},
        link::Transport,
    };
    use std::collections::VecDeque;

    // Each step checks the exact request length, class, command and
    // payload, followed by a separately scripted firmware response.
    type Step = (&'static [u8], &'static [u8]);
    const GAIN_4: Step = (&[3, 0x16, 0x88, 0, 0, 0], &[0, 0, 0, 0, 67]);
    const SOMA_4: Step = (&[0, 0x16, 0xa5], &[1, 4]);
    const TOP: Step = (&[3, 22, 137, 0, 1, 84], &[0, 1, 84, 0, 92]);
    const LOW: Step = (&[3, 22, 137, 0, 1, 69], &[0, 1, 69, 0, 75]);
    const LEFT: Step = (&[3, 22, 137, 0, 0, 226], &[0, 0, 226, 0, 30]);
    const RIGHT: Step = (&[3, 22, 137, 0, 0, 126], &[0, 0, 126, 0, 0]);
    const LIGHTS: Step = (&[80, 3, 0x89], &[2, 4, 5]);
    const LOGO: Step = (&[3, 3, 0x83, 1, 4, 0], &[1, 4, 128]);
    const BACKLIGHT: Step = (&[3, 3, 0x83, 1, 5, 0], &[1, 5, 128]);

    struct Script {
        steps: VecDeque<Step>,
        reply: [u8; 90],
    }
    impl Transport for Script {
        fn send(&mut self, packet: &[u8; 90]) -> Result<()> {
            let (expected, body) = self.steps.pop_front().expect("Unexpected USB request");
            assert_eq!(&packet[5..5 + expected.len()], expected);
            assert!(packet[5 + expected.len()..88].iter().all(|&b| b == 0));
            self.reply = *packet;
            self.reply[0] = 2;
            self.reply[5] = body.len() as u8;
            self.reply[8..8 + body.len()].copy_from_slice(body);
            self.reply[88] = self.reply[2..88].iter().fold(0, |crc, byte| crc ^ byte);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.reply)
        }
    }

    fn script(pid: u16, steps: &[Step]) -> Link {
        let io = Box::new(Script {
            steps: steps.iter().copied().collect(),
            reply: [0; 90],
        });
        Link { pid, io }
    }

    #[test]
    fn pro_custom_band_requires_a_matching_read_and_restores_the_two_settings() {
        use crate::catalog::vibration::{Profile::*, change};
        const SEL: Step = (&[0, 22, 164], &[4]);
        const LO: Step = (&[0, 22, 163], &[110]);
        const HI: Step = (&[0, 22, 163], &[130]);
        const GAIN: Step = (&[0, 22, 140], &[80]);
        const OTHER: Step = (&[0, 22, 140], &[60]);
        const SET: Step = (&[1, 22, 35, 130], &[]);
        const ADJUST: Step = (&[1, 22, 12, 60], &[]);
        let a = Custom {
            upper: 110,
            gain: 80,
        };
        let b = Custom {
            upper: 130,
            gain: 60,
        };
        let start = [
            SEL, LO, GAIN, SEL, LO, GAIN, SET, SEL, HI, GAIN, ADJUST, SEL, HI,
        ];
        let mut steps = start.to_vec();
        steps.push(OTHER);
        change(&mut script(0x567, &steps), a, b).unwrap();
        // Simulate an acknowledged gain write ignored by the controller.
        let mut steps = start.to_vec();
        steps.extend([
            GAIN,
            SEL,
            GAIN,
            SEL,
            HI,
            (&[1, 22, 35, 110], &[]),
            LO,
            SEL,
            LO,
            GAIN,
        ]);
        let err = change(&mut script(0x568, &steps), a, b).unwrap_err();
        assert!(err.to_string().contains("restored"));
        // No writes when someone else has switched to another profile.
        assert!(change(&mut script(0x568, &[(&[0, 22, 164], &[2])]), a, b).is_err());
        assert!(change(&mut script(0x59f, &[]), Controlled, b).is_err());
        change(
            &mut script(0x59f, &[(&[0, 22, 164], &[2]), (&[1, 22, 36, 4], &[]), SEL]),
            Balanced,
            StoredCustom,
        )
        .unwrap();
    }

    fn haptics(enabled: bool, level: u8) -> Value {
        Value::Haptics { enabled, level }
    }

    pub(in crate::catalog) fn check_route(product: &Product) {
        let mut link = match product.pid {
            0xf45 => script(product.pid, &[GAIN_4, TOP, LOW, LEFT, RIGHT]),
            0xf6d => script(
                product.pid,
                &[
                    SOMA_4,
                    (&[2, 7, 0x88, 0, 0], &[0, 1]),
                    (&[2, 7, 0x83, 0, 0], &[4, 176]),
                    TOP,
                    LOW,
                    LEFT,
                    RIGHT,
                ],
            ),
            0xf51 => script(
                product.pid,
                &[
                    LIGHTS,
                    LOGO,
                    BACKLIGHT,
                    (&[12, 13, 0x83, 6], &[6, 0, 0, 0, 0, 0, 10, 0, 0, 0, 30, 0]),
                    (&[4, 13, 0x82, 0, 6], &[0, 6, 0, 0]),
                    (&[6, 13, 0x81, 0, 6], &[0, 6, 6, 0, 0, 0]),
                ],
            ),
            _ => panic!("Unexpected accessory route"),
        };
        let rows = read_controls(product, &mut link);
        assert!(!rows.is_empty() && rows.iter().all(|(_, v)| v.is_ok()));
    }

    #[test]
    fn seat_regions_are_independent_and_an_echo_mismatch_blocks_the_write() -> Result<()> {
        use crate::catalog::freyja::Zone;
        let c = Control::HapticZone(Zone::UpperBack);
        for pid in [0xf45, 0xf66, 0xf6d] {
            let mut link = script(
                pid,
                &[
                    TOP,
                    (&[5, 22, 9, 0, 1, 84, 0, 33], &[]),
                    (TOP.0, &[0, 1, 84, 0, 33]),
                    // Link retries a mismatched selector four times in total.
                    (TOP.0, LOW.1),
                    (TOP.0, LOW.1),
                    (TOP.0, LOW.1),
                    (TOP.0, LOW.1),
                    (TOP.0, &[0, 1, 84, 0, 101]),
                ],
            );
            c.change(&mut link, Value::Monitor(92), Value::Monitor(33))?;
            assert!(
                c.change(&mut link, Value::Monitor(75), Value::Monitor(0))
                    .is_err()
            );
            assert!(c.read(&mut link).is_err());
            assert!(Zone::UpperBack.write(&mut link, 101).is_err());
        }
        for pid in [0xf46, 0xf6e, 0x567] {
            assert!(c.read(&mut script(pid, &[])).is_err());
            assert!(Zone::LowerBack.write(&mut script(pid, &[]), 0).is_err());
        }
        Ok(())
    }

    #[test]
    fn pro_intensity_reapplies_only_the_reported_gain_and_verifies_both_controls() -> Result<()> {
        const OLD: Step = (&[0, 22, 165], &[1, 4]);
        const SET: Step = (&[2, 22, 37, 1, 6], &[]);
        const NEW: Step = (&[0, 22, 165], &[1, 6]);
        const GET_GAIN: Step = (&[0, 22, 137], &[33]);
        const APPLY: Step = (&[1, 22, 9, 33], &[]);
        let change = |pid, steps: &[Step]| {
            Control::Haptics.change(&mut script(pid, steps), haptics(true, 4), haptics(true, 6))
        };
        for pid in [0x567, 0x568] {
            change(pid, &[OLD, SET, GET_GAIN, APPLY, GET_GAIN, NEW])?;
            // A failed or unknown reading must never cause a default write.
            change(pid, &[OLD, SET, (GET_GAIN.0, &[19]), NEW])?;
            assert!(change(pid, &[OLD, SET, GET_GAIN, APPLY, (GET_GAIN.0, &[50])]).is_err());
            assert!(change(pid, &[OLD, SET, GET_GAIN, APPLY, GET_GAIN, OLD]).is_err());
            assert!(change(pid, &[NEW]).is_err());
        }
        change(0x59f, &[OLD, SET, NEW])
    }

    #[test]
    fn headset_audio_gain_is_independent_of_haptic_intensity_and_preset() -> Result<()> {
        for pid in [0x567, 0x568] {
            let mut link = script(
                pid,
                &[
                    (&[0, 22, 137], &[0]),
                    (&[1, 22, 9, 67], &[]),
                    (&[0, 22, 137], &[67]),
                    (&[0, 22, 137], &[19]),
                ],
            );
            Control::HapticGain.change(&mut link, Value::Monitor(0), Value::Monitor(67))?;
            assert!(Control::HapticGain.read(&mut link).is_err());
        }
        for pid in [0x59f, 0x572, 0xf45] {
            assert!(Control::HapticGain.read(&mut script(pid, &[])).is_err());
        }
        Ok(())
    }

    #[test]
    fn freyja_applies_gain_to_all_regions_and_rejects_unknown_levels() {
        let mut link = script(
            0xf45,
            &[
                GAIN_4,
                (&[5, 0x16, 8, 0, 0, 0, 0, 83], &[]),
                (&[3, 0x16, 0x88, 0, 0, 0], &[0, 0, 0, 0, 83]),
                (&[3, 0x16, 0x88, 0, 0, 0], &[0, 0, 0, 0, 19]),
            ],
        );
        Control::Haptics
            .change(&mut link, haptics(true, 4), haptics(true, 5))
            .unwrap();
        assert!(read(&mut link).is_err());
        for bad in [haptics(true, 0), haptics(true, 7), haptics(false, 4)] {
            assert!(write(&mut link, bad).is_err());
        }
        assert!(write(&mut script(0xf46, &[]), haptics(false, 0)).is_err());
    }

    #[test]
    fn soma_stores_enable_and_level_separately_and_verifies_every_change() {
        let mut link = script(
            0xf6d,
            &[
                SOMA_4,
                (&[2, 0x16, 0x25, 0, 4], &[]),
                (&[0, 0x16, 0xa5], &[0, 4]),
                SOMA_4,
                (&[2, 0x16, 0x25, 1, 6], &[]),
                SOMA_4,
            ],
        );
        Control::Haptics
            .change(&mut link, haptics(true, 4), haptics(false, 4))
            .unwrap();
        assert!(
            Control::Haptics
                .change(&mut link, haptics(true, 4), haptics(true, 6))
                .is_err()
        );
        assert!(write(&mut link, haptics(false, 0)).is_err());
        assert!(write(&mut script(0xf6e, &[]), haptics(true, 4)).is_err());
    }

    #[test]
    fn core_x_resolves_legacy_led_ids_before_and_after_global_brightness() {
        let c = PRODUCTS[&0xf51].controls[0];
        let mut link = script(
            0xf51,
            &[
                LIGHTS,
                LOGO,
                BACKLIGHT,
                (&[3, 3, 3, 1, 0, 255], &[]),
                LIGHTS,
                (&[3, 3, 0x83, 1, 4, 0], &[1, 4, 255]),
                (&[3, 3, 0x83, 1, 5, 0], &[1, 5, 255]),
            ],
        );
        c.change(&mut link, Value::Brightness(128), Value::Brightness(255))
            .unwrap();
        let mut mixed = script(0xf51, &[LIGHTS, LOGO, (&[3, 3, 0x83, 1, 5, 0], &[1, 5, 0])]);
        assert!(
            c.change(&mut mixed, Value::Brightness(128), Value::Brightness(255))
                .is_err()
        );
        for bad in [&[0][..], &[2, 4], &[2, 4, 4], &[1, 19]] {
            let mut link = script(0xf51, &[(&[80, 3, 0x89], bad)]);
            assert!(core_brightness(&mut link).is_err());
        }
    }
}
