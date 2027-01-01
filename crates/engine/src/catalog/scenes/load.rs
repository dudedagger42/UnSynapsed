//! Keep the lighting from crowding out what a device is there for. A keyboard
//! or mat does its keys and its lights with the same small processor, so one
//! that answers late gets more rest, and its scene ends if that doesn't help.
use super::*;

/// A report that takes longer than this, including its reply, is late.
const LATE: Duration = Duration::from_millis(40);
/// One report that takes this long ends the scene at once.
const STALLED: Duration = Duration::from_millis(500);
const LEAST_REST: Duration = Duration::from_millis(50);
const MOST_REST: Duration = Duration::from_secs(1);
/// Late frames count two, and every one in time takes one off again.
const LIMIT: u8 = 10;
/// Every keyboard rests at least this long after a frame, and longer after a
/// long one.
const KEYBOARD_REST: Duration = Duration::from_millis(10);

/// A keyboard or mat on its own cable. Radios are late for other reasons.
pub(crate) fn wired(l: &Link) -> bool {
    l.io.paired_receiver().is_none() && (keeps_colors(l.pid) || keyboard(l.pid))
}
pub(super) fn keyboard(pid: u16) -> bool {
    pid == unread::BLADE || PRODUCTS.get(&pid).is_some_and(|p| p.family == "Keyboard")
}
/// The shortest pause after a smooth frame.
pub(super) fn quiet(pid: u16, took: Duration) -> Duration {
    if keyboard(pid) {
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
}
impl Load {
    pub(super) fn time<T>(&mut self, report: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = report();
        self.longest = self.longest.max(start.elapsed());
        result
    }
    pub(super) fn slow_down(&mut self) {
        self.rest = (self.rest * 2).clamp(LEAST_REST, MOST_REST);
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
        if longest > LATE {
            self.slow_down();
            self.strain = self.strain.saturating_add(2);
        } else {
            self.rest = self.rest * 3 / 4;
            if self.rest < Duration::from_millis(5) {
                self.rest = Duration::ZERO;
            }
            self.strain = self.strain.saturating_sub(1);
        }
        if wired(l) && (self.strain >= LIMIT || longest >= STALLED) {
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
        assert_eq!(load.rest(), MOST_REST);
        for _ in 0..30 {
            load.longest = Duration::from_millis(3);
            load.finish(&mouse).unwrap();
        }
        assert_eq!(load.rest(), Duration::ZERO);
        load.longest = STALLED;
        assert!(load.finish(&keyboard).is_err());
    }
}
