//! A short, foreground-only measurement of two relative mouse sensors.
//! Each backend reduces motion to a pair of totals. No coordinates, handles,
//! paths or movement history are sent to the editor or persisted.
use anyhow::{Result, ensure};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
pub mod windows;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub reference: bool,
    pub target: bool,
    pub percent: u8,
    pub dpi: Option<u16>,
}

#[derive(Default)]
struct Travel {
    source: Option<usize>,
    x: i64,
    across: u64,
    y: i64,
}

impl Travel {
    fn distance(&self) -> u64 {
        self.x.unsigned_abs()
    }
    fn moved(&self) -> bool {
        self.distance() >= 5
    }
    fn straight(&self) -> bool {
        self.y.unsigned_abs() * 3 <= self.distance() && self.across * 4 <= self.distance() * 5
    }
}

// One half inch is a useful minimum even at a low reference DPI. Wait for
// the tail of both report streams instead of ending on a high-rate packet
// while its slower counterpart still has counts buffered.
pub struct Measure {
    base: u16,
    target: Travel,
    reference: Travel,
    last: Instant,
}
impl Measure {
    pub fn new(base: u16) -> Self {
        Self {
            base,
            target: Travel::default(),
            reference: Travel::default(),
            last: Instant::now(),
        }
    }
    pub fn add(&mut self, target: bool, source: usize, dx: i32, dy: i32) -> Result<()> {
        if dx == 0 && dy == 0 {
            return Ok(());
        }
        let track = if target {
            &mut self.target
        } else {
            &mut self.reference
        };
        ensure!(
            *track.source.get_or_insert(source) == source,
            "More than two sensors moved. Leave other pointing devices still and retry."
        );
        self.last = Instant::now();
        track.x += i64::from(dx);
        track.across += u64::from(dx.unsigned_abs());
        track.y += i64::from(dy);
        ensure!(
            track.across <= 2_000_000 && track.y.unsigned_abs() <= 2_000_000,
            "Unexpected travel. Retry with a short horizontal movement."
        );
        Ok(())
    }
    pub fn poll(&self) -> Result<Progress> {
        let (a, b) = (&self.target, &self.reference);
        let mut p = Progress {
            target: a.moved(),
            reference: b.moved(),
            percent: (a.distance() * 200 / u64::from(self.base))
                .min(b.distance() * 100 / 32)
                .min(100) as u8,
            dpi: None,
        };
        if p.percent == 100 && self.last.elapsed() >= Duration::from_millis(155) {
            ensure!(
                a.straight() && b.straight() && a.x.signum() == b.x.signum(),
                "Move both mice together in one horizontal direction, then stop."
            );
            let dpi = (u64::from(self.base) * b.distance() + a.distance() / 2) / a.distance();
            ensure!(
                (50..=65535).contains(&dpi),
                "The movement ratio was outside the measurable range. Retry with both mice side by side."
            );
            p.dpi = Some(dpi as u16);
        }
        Ok(p)
    }
}

const TIMEOUT: Duration = Duration::from_secs(20);
const EXPIRED: &str =
    "Calibration timed out. Move both mice together, then stop. You can also enter a known DPI.";
type Status = std::result::Result<Progress, String>;
struct State {
    live: AtomicBool,
    view: Mutex<(Instant, Status)>,
}
impl State {
    fn publish(&self, p: Progress) -> Result<bool> {
        let mut guard = self.view.lock().unwrap_or_else(|e| e.into_inner());
        ensure!(
            self.live.load(Ordering::Acquire) && guard.0.elapsed() < Duration::from_secs(1),
            "Calibration stopped when the window became inactive."
        );
        guard.1 = Ok(p);
        Ok(p.dpi.is_some())
    }
}
pub struct Capture(Arc<State>);
impl Capture {
    pub fn start(pid: u16, base: u16) -> Result<Self> {
        ensure!(
            pid != 0 && base >= 100,
            "Read the current mouse DPI before starting calibration."
        );
        let state = Arc::new(State {
            live: AtomicBool::new(true),
            view: Mutex::new((Instant::now(), Ok(Progress::default()))),
        });
        let worker = state.clone();
        std::thread::Builder::new()
            .name("sensitivity-comparison".into())
            .spawn(move || {
                let start = Instant::now();
                let update = |p| {
                    ensure!(start.elapsed() < TIMEOUT, "{EXPIRED}");
                    worker.publish(p)
                };
                #[cfg(windows)]
                let result = windows::compare(pid, base, update);
                #[cfg(target_os = "linux")]
                let result = linux::compare(pid, base, update);
                #[cfg(target_os = "macos")]
                let result = crate::mac::comparison::compare(pid, base, update);
                if let Err(error) = result {
                    worker.view.lock().unwrap_or_else(|e| e.into_inner()).1 =
                        Err(format!("{error:#}"));
                }
            })?;
        Ok(Self(state))
    }
    pub fn progress(&self) -> Status {
        let mut guard = self.0.view.lock().unwrap_or_else(|e| e.into_inner());
        guard.0 = Instant::now();
        guard.1.clone()
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        self.0.live.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_rates_use_both_final_packets_in_either_direction() {
        for sign in [1, -1] {
            let mut m = Measure::new(2600);
            for i in 0..1300 {
                m.add(true, 2, sign, 0).unwrap();
                if i % 13 == 0 {
                    m.add(false, 1, sign * 7, 0).unwrap();
                }
            }
            assert_eq!(m.poll().unwrap().percent, 100);
            assert_eq!(m.poll().unwrap().dpi, None);
            m.add(false, 1, 100 * sign, 0).unwrap();
            m.last -= Duration::from_millis(200);
            assert_eq!(m.poll().unwrap().dpi, Some(1600));
        }
    }
    #[test]
    fn drift_reversal_partial_pass_and_extra_mouse_never_confirm() {
        for (x, y) in [(-750, 0), (750, 360), (750, 0)] {
            let mut m = Measure::new(1400);
            m.add(false, 1, 650, 0).unwrap();
            m.last -= Duration::from_millis(200);
            assert_eq!(m.poll().unwrap().dpi, None);
            if y == 0 && x > 0 {
                m.add(true, 2, -250, 0).unwrap();
                m.add(true, 2, 250, 0).unwrap();
            }
            m.add(true, 2, x, y).unwrap();
            m.last -= Duration::from_millis(200);
            assert!(m.poll().is_err());
            assert!(m.add(false, 3, 1, 0).is_err());
            assert!(m.add(true, 4, 1, 0).is_err());
        }
    }
}
