//! Several devices can share one slow USB connection. On such a PC every
//! transfer takes about 8 ms, and a device that sends one after another keeps
//! all others waiting for seconds. Pictures then take turns, and each one is
//! sent with as few transfers as possible.
use super::load;
use std::{
    collections::VecDeque,
    sync::{
        Condvar, Mutex, MutexGuard,
        atomic::{AtomicU8, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

/// A transfer on an ordinary connection takes one or two milliseconds.
const SLOW: Duration = Duration::from_millis(5);
/// So many more slow than quick transfers make the connection slow.
const ENOUGH: u8 = 10;
/// Longer than one picture with its checks. A device that hangs or sleeps
/// must not stop the others.
const PATIENCE: Duration = Duration::from_millis(400);

/// Counts slow transfers up and quick ones down.
struct Pulse(AtomicU8);
impl Pulse {
    const fn new() -> Self {
        Self(AtomicU8::new(0))
    }
    fn sent(&self, took: Duration) {
        let _ = self.0.fetch_update(Relaxed, Relaxed, |n| {
            Some(if took >= SLOW {
                (n + 1).min(2 * ENOUGH)
            } else {
                n.saturating_sub(1)
            })
        });
    }
    fn slow(&self) -> bool {
        self.0.load(Relaxed) >= ENOUGH
    }
}
static PULSE: Pulse = Pulse::new();

pub(crate) fn sent(took: Duration) {
    PULSE.sent(took);
}
#[cfg(not(test))]
pub(crate) fn slow() -> bool {
    PULSE.slow()
}
/// Tests run side by side, so one with a slow device must not change the others.
#[cfg(test)]
pub(crate) fn slow() -> bool {
    SLOW_HERE.get()
}
#[cfg(test)]
thread_local! {
    static SLOW_HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// A slow connection for this test, until it ends.
#[cfg(test)]
pub(super) struct SlowHere;
#[cfg(test)]
impl SlowHere {
    pub(super) fn new() -> Self {
        SLOW_HERE.set(true);
        Self
    }
}
#[cfg(test)]
impl Drop for SlowHere {
    fn drop(&mut self) {
        SLOW_HERE.set(false);
    }
}

/// Reading a reply takes as long as sending a report. On a slow connection a
/// device that keeps up confirms one picture per second, and every one again
/// as soon as something is lost or late.
const CONFIRM: Duration = Duration::from_secs(1);
pub(super) fn unread(failed: Option<u8>, confirmed: Option<Instant>, load: &load::Load) -> bool {
    slow()
        && failed == Some(0)
        && load.rest().is_zero()
        && confirmed.is_some_and(|t| t.elapsed() < CONFIRM)
}

/// Who waits for the connection, in order. The first one has it.
struct Queue {
    waiting: Mutex<VecDeque<u64>>,
    moved: Condvar,
    next: AtomicU64,
}
impl Queue {
    const fn new() -> Self {
        Self {
            waiting: Mutex::new(VecDeque::new()),
            moved: Condvar::new(),
            next: AtomicU64::new(0),
        }
    }
    fn lock(&self) -> MutexGuard<'_, VecDeque<u64>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn turn(&self, patience: Duration) -> Turn<'_> {
        let id = self.next.fetch_add(1, Relaxed);
        let mut until = Instant::now() + patience;
        let mut waiting = self.lock();
        waiting.push_back(id);
        let mut first = waiting.front().copied();
        while waiting.contains(&id) && waiting.front() != Some(&id) {
            // Everybody who gets to the front has the full time.
            if first != waiting.front().copied() {
                first = waiting.front().copied();
                until = Instant::now() + patience;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // It hangs or sleeps. Nobody waits for it again.
                waiting.pop_front();
                self.moved.notify_all();
                continue;
            }
            waiting = self
                .moved
                .wait_timeout(waiting, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        Turn(self, id)
    }
}
static QUEUE: Queue = Queue::new();

/// Keeps the connection until it is dropped.
pub(super) struct Turn<'a>(&'a Queue, u64);
impl Drop for Turn<'_> {
    fn drop(&mut self) {
        self.0.lock().retain(|id| *id != self.1);
        self.0.moved.notify_all();
    }
}
/// Wait for this picture's turn. Nobody waits on an ordinary connection.
pub(super) fn turn() -> Option<Turn<'static>> {
    slow().then(|| QUEUE.turn(PATIENCE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Barrier, thread};

    #[test]
    fn only_lasting_slow_transfers_make_a_connection_slow() {
        let pulse = Pulse::new();
        for _ in 0..100 {
            pulse.sent(Duration::from_millis(8));
            pulse.sent(Duration::from_millis(1));
        }
        assert!(!pulse.slow());
        for _ in 0..ENOUGH {
            pulse.sent(Duration::from_millis(8));
        }
        assert!(pulse.slow());
        for _ in 0..2 * ENOUGH {
            pulse.sent(Duration::from_millis(1));
        }
        assert!(!pulse.slow());
    }

    #[test]
    fn pictures_take_turns_and_never_overlap() {
        let queue = Queue::new();
        let busy = Mutex::new(());
        let order = Mutex::new(Vec::new());
        let start = Barrier::new(3);
        thread::scope(|s| {
            for device in 0..3 {
                let (queue, busy, order, start) = (&queue, &busy, &order, &start);
                s.spawn(move || {
                    start.wait();
                    for _ in 0..5 {
                        let _turn = queue.turn(Duration::from_secs(30));
                        let _alone = busy.try_lock().expect("two pictures at once");
                        order.lock().unwrap().push(device);
                        thread::sleep(Duration::from_millis(5));
                    }
                });
            }
        });
        let order = order.into_inner().unwrap();
        for device in 0..3 {
            assert_eq!(order.iter().filter(|d| **d == device).count(), 5);
        }
        assert!(queue.lock().is_empty());
    }

    #[test]
    fn a_device_that_hangs_does_not_stop_the_others() {
        let queue = Queue::new();
        let hangs = queue.turn(Duration::ZERO);
        let start = Instant::now();
        drop(queue.turn(Duration::from_millis(20)));
        assert!(start.elapsed() >= Duration::from_millis(20));
        // It lost its place, so the next one doesn't wait at all.
        let start = Instant::now();
        drop(queue.turn(Duration::from_secs(60)));
        assert!(start.elapsed() < Duration::from_secs(30));
        drop(hangs);
        assert!(queue.lock().is_empty());
    }

    #[test]
    fn everybody_behind_a_device_that_hangs_gets_a_turn() {
        let queue = Queue::new();
        let hangs = queue.turn(Duration::ZERO);
        thread::scope(|s| {
            for _ in 0..3 {
                s.spawn(|| {
                    for _ in 0..20 {
                        let _turn = queue.turn(Duration::from_millis(5));
                        // Longer than the others wait, so places get lost.
                        thread::sleep(Duration::from_millis(6));
                    }
                });
            }
        });
        drop(hangs);
        assert!(queue.lock().is_empty());
    }
}
