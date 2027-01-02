//! Keep the lighting from crowding out what a device is there for. A keyboard
//! or mat does its keys and its lights with the same small processor, so one
//! that answers late gets more rest, and its scene ends if that doesn't help.
use super::*;

/// A report that takes longer than this, including its reply, is late. On a
/// USB connection that several devices share, even a healthy one can wait.
const LATE: Duration = Duration::from_millis(250);
/// Two frames in a row with a report that takes this long end the scene. One
/// alone may only mean that the PC slept.
const STALLED: Duration = Duration::from_millis(500);
const LEAST_REST: Duration = Duration::from_millis(50);
const MOST_REST: Duration = Duration::from_millis(400);
/// Resting doesn't make a radio answer sooner. It only makes the motion stop.
const RADIO_REST: Duration = Duration::from_millis(100);
/// Late frames count two, and every one in time takes one off again.
const LIMIT: u8 = 10;
/// Every keyboard rests at least this long after a frame, and longer after a
/// long one.
const KEYBOARD_REST: Duration = Duration::from_millis(10);

/// A keyboard or mat on its own cable. Radios are late for other reasons.
pub(crate) fn wired(l: &Link) -> bool {
    l.io.paired_receiver().is_none()
        && PRODUCTS.get(&l.pid).is_none_or(|p| p.variant != "Receiver")
        && (keeps_colors(l.pid) || keyboard(l.pid))
}
pub(super) fn keyboard(pid: u16) -> bool {
    pid == unread::BLADE || PRODUCTS.get(&pid).is_some_and(|p| p.family == "Keyboard")
}
/// The shortest pause after a smooth frame.
pub(super) fn quiet(pid: u16, took: Duration) -> Duration {
    // Slow reports say nothing about the keyboard then.
    if keyboard(pid) && bus::slow() {
        KEYBOARD_REST
    } else if keyboard(pid) {
        (took / 3).clamp(KEYBOARD_REST, Duration::from_millis(80))
    } else {
        Duration::from_millis(5)
    }
}

#[derive(Default)]
pub(super) struct Load {
    /// The longest report of this frame.
    longest: Duration,
    /// Additional rest after a frame.
    rest: Duration,
    strain: u8,
    /// The last frame had a report that took far too long.
    stalled: bool,
    /// Pictures since then, for the diagnostic log.
    counted: Option<(Instant, u32)>,
}
impl Load {
    pub(super) fn time<T>(&mut self, report: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = report();
        self.longest = self.longest.max(start.elapsed());
        result
    }
    /// Also after a lost picture.
    pub(super) fn slow_down(&mut self, l: &Link) {
        let most = if wired(l) { MOST_REST } else { RADIO_REST };
        self.rest = (self.rest * 2).clamp(LEAST_REST, most);
    }
    fn count(&mut self, pid: u16) {
        let (since, pictures) = self.counted.get_or_insert((Instant::now(), 0));
        *pictures += 1;
        let passed = since.elapsed();
        if passed >= Duration::from_secs(10) {
            let rate = f64::from(*pictures) / passed.as_secs_f64();
            eprintln!("[FRAME {pid:04X}] {rate:.1} pictures per second");
            self.counted = None;
        }
    }
    pub(super) fn rest(&self) -> Duration {
        self.rest
    }
    /// A frame ended. An error ends the scene.
    pub(super) fn finish(&mut self, l: &Link) -> Result<()> {
        let longest = std::mem::take(&mut self.longest);
        if longest.is_zero() {
            return Ok(());
        }
        if frame_debug(l.pid) {
            self.count(l.pid);
        }
        if longest > LATE {
            self.slow_down(l);
            self.strain = self.strain.saturating_add(2);
        } else {
            self.rest = self.rest * 3 / 4;
            if self.rest < Duration::from_millis(5) {
                self.rest = Duration::ZERO;
            }
            self.strain = self.strain.saturating_sub(1);
        }
        let stalled = longest >= STALLED;
        let again = std::mem::replace(&mut self.stalled, stalled) && stalled;
        // A picture in time never ends a scene.
        if wired(l) && ((longest > LATE && self.strain >= LIMIT) || again) {
            let ms = longest.as_millis();
            let e = anyhow::anyhow!("One report took {ms} ms");
            return Err(e.context("The device no longer takes lighting frames"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_reports_add_rest_and_then_end_only_a_wired_scene() {
        let (keyboard, _) = mode_tests::device(0x0226, &[3]);
        let (mouse, _) = mode_tests::device(0x00ab, &[3]);
        let late = LATE + Duration::from_millis(1);
        let mut load = Load::default();
        let mut rest = Duration::ZERO;
        for _ in 0..4 {
            load.longest = late;
            load.finish(&keyboard).unwrap();
            assert!(load.rest() > rest);
            rest = load.rest();
        }
        load.longest = late;
        assert!(load.finish(&keyboard).is_err());
        for _ in 0..20 {
            load.longest = late;
            load.finish(&mouse).unwrap();
        }
        assert_eq!(load.rest(), RADIO_REST);
        for _ in 0..30 {
            load.longest = Duration::from_millis(3);
            load.finish(&mouse).unwrap();
        }
        assert_eq!(load.rest(), Duration::ZERO);
        let mut load = Load {
            longest: STALLED,
            ..Default::default()
        };
        load.finish(&keyboard).unwrap();
        load.longest = STALLED;
        assert!(load.finish(&keyboard).is_err());
    }

    #[test]
    fn a_device_that_needs_a_while_for_each_picture_keeps_its_pace() {
        for pid in [0x0226, 0x0c00, 0x00ab] {
            let (device, _) = mode_tests::device(pid, &[3]);
            let mut load = Load::default();
            for ms in [45, 90, 120].repeat(50) {
                load.longest = Duration::from_millis(ms);
                load.finish(&device).unwrap();
                assert_eq!(load.rest(), Duration::ZERO, "{pid:04x}");
            }
        }
    }

    #[test]
    fn one_very_long_report_after_sleep_does_not_end_a_scene() {
        let (keyboard, _) = mode_tests::device(0x0226, &[3]);
        let mut load = Load::default();
        for longest in [Duration::from_secs(3600), Duration::from_millis(3)].repeat(3) {
            load.longest = longest;
            load.finish(&keyboard).unwrap();
        }
    }

    #[test]
    fn a_keyboard_on_its_own_receiver_is_a_radio() {
        for (pid, cable) in [(0x02d5, false), (0x02d7, true), (0x0226, true)] {
            assert_eq!(wired(&mode_tests::device(pid, &[3]).0), cable, "{pid:04x}");
        }
    }
}
