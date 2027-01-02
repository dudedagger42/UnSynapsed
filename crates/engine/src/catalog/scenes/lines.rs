//! Play every device at its own pace. A device that answers slowly, or not at
//! all, must not hold back the others or the worker.
//!
//! Each USB port has one line: a thread that draws the players lent to it, one
//! after another. Devices behind the same receiver share its port and so its
//! line. The worker lends its players before it waits for the next message,
//! and fetches one back before it does anything else with it.
//!
//! A port carries one conversation at a time. When the worker talks to a port
//! with a line, its first report claims the port: the frame in progress ends
//! first, and the line then waits until the worker's turn is over. A line only
//! ever holds its own port and never waits for the worker, so the two can't
//! block each other.
use super::*;
use crate::{chroma::Paint, model::ROUTES};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, atomic::AtomicBool},
    thread,
};

/// Tests use transports that stay on one thread, and macOS keeps an open
/// device on the thread that opened it. Both play on the worker, in order.
const ALONE: bool = cfg!(any(test, feature = "test-support", target_os = "macos"));
/// Longer than any frame that still ends by itself, so the worker never waits
/// forever for a driver that doesn't return.
const PATIENCE: Duration = Duration::from_secs(10);
/// The pause after a frame on models without a confirmed faster pace.
const QUIET: Duration = Duration::from_millis(80);
/// The mat waits for a keyboard up to this slow, so both move together.
const ROUND: Duration = Duration::from_millis(120);
/// A wait on Windows ends up to one timer tick late, which shows as uneven
/// motion. The last part is slept in steps that end on time.
const LATE: Duration = Duration::from_millis(16);
const STEP: Duration = Duration::from_millis(1);
/// How often a scene without any motion is checked.
const IDLE: Duration = Duration::from_secs(1);
const BUSY: &str = "The device is still busy with its lighting. Try again in a moment.";

thread_local! {
    /// The lines of this worker, by port. Empty on the lines themselves.
    static PORTS: RefCell<BTreeMap<u16, Arc<Line>>> = const { RefCell::new(BTreeMap::new()) };
    /// Only set on a line. An audio meter can't change its thread.
    static METER: RefCell<Option<Option<meter::Meter>>> = const { RefCell::new(None) };
}

fn port(pid: u16, receiver: Option<u16>) -> u16 {
    receiver.unwrap_or_else(|| {
        ROUTES
            .iter()
            .find(|r| r.id == pid)
            .map_or(pid, |route| route.pid)
    })
}

/// Called before every report. Keeps the port until [`turn_over`].
pub(crate) fn claim(link: &Link) -> Result<()> {
    PORTS.with_borrow(|ports| {
        if ports.is_empty() {
            return Ok(());
        }
        let id = port(link.pid, link.io.paired_receiver().map(|r| r.0));
        ensure!(ports.get(&id).is_none_or(|line| line.hold()), BUSY);
        Ok(())
    })
}
/// The worker finished a step. Until its next report the devices play on.
pub fn turn_over() {
    PORTS.with_borrow(|ports| {
        for line in ports.values() {
            let mut state = line.lock();
            if std::mem::take(&mut state.held) {
                line.moved.notify_all();
            }
        }
    });
}

/// The level of the playing sound. A line opens its meter when it first needs
/// one, and closes it before it ends.
pub(super) fn peak() -> Result<f32> {
    METER.with_borrow_mut(|slot| {
        let Some(meter) = slot else { return Ok(0.) };
        if meter.is_none() {
            *meter = Some(meter::open()?);
        }
        meter.as_mut().map_or(Ok(0.), meter::Meter::peak)
    })
}

enum Work {
    Play(Player),
    Owed(owed::Owed),
}
struct Lent(Work);
// SAFETY: only `Bank::lend` makes one, and only when `ALONE` is false or a
// test uses transports that may move. It takes the audio meter out first, and
// that is the one field bound to a thread. `sendable` below checks the others.
// Exactly one thread has the value at any time.
unsafe impl Send for Lent {}
#[cfg(not(any(test, feature = "test-support", target_os = "macos")))]
const _: fn() = || {
    fn sendable<T: Send>() {}
    sendable::<Link>();
    sendable::<(Profile, BTreeMap<u8, Zone>, Program)>();
    sendable::<ambient::Ambient>();
    sendable::<matrix::Stream>();
    sendable::<(nommo::Stream, kraken::Stream, unread::Stream)>();
    sendable::<(elite_lighting::Game, game::Layer)>();
};

/// When the keyboard started its last picture, and how long after the one
/// before. The mat starts its pictures at the same moments. Nobody waits for
/// it: a keyboard that is late or gone is simply ignored.
#[derive(Default)]
struct Beat(Option<(Instant, Duration)>);
impl Beat {
    fn started(&mut self, at: Instant) {
        let last = self.0.map_or(at, |b| b.0);
        self.0 = Some((at, at.saturating_duration_since(last)));
    }
    fn align(&self, due: Instant) -> Instant {
        let Some((mut at, cycle)) = self.0 else {
            return due;
        };
        if !(SMOOTH_FRAME..=ROUND).contains(&cycle) || due > at + cycle * 3 {
            return due;
        }
        while at + Duration::from_millis(3) < due {
            at += cycle;
        }
        at.max(due)
    }
}

struct Seat {
    /// None while it is drawn.
    work: Option<Lent>,
    due: Instant,
    /// The newest picture of the game that plays here.
    paint: Option<Paint>,
    lease: Option<Arc<AtomicBool>>,
}
struct Ended {
    target: Output,
    player: Lent,
    error: anyhow::Error,
    restored: Result<()>,
}
#[derive(Default)]
struct State {
    seats: BTreeMap<Output, Seat>,
    drawing: bool,
    /// The worker already waited in vain for this frame. Until it ends, nobody
    /// waits for it again.
    stuck: bool,
    /// The worker has the port.
    held: bool,
    quit: bool,
    gone: bool,
    ended: Vec<Ended>,
    #[cfg(target_os = "linux")]
    warning: Option<anyhow::Error>,
}
#[derive(Default)]
struct Line {
    state: Mutex<State>,
    moved: Condvar,
}
impl Line {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Take the port once the current frame ends. `false` if it never does.
    fn pause<'a>(&'a self, mut state: MutexGuard<'a, State>) -> (MutexGuard<'a, State>, bool) {
        if state.drawing && state.stuck {
            return (state, false);
        }
        // Set first, so that no other frame starts in between.
        let held = std::mem::replace(&mut state.held, true);
        let (mut state, _) = self
            .moved
            .wait_timeout_while(state, PATIENCE, |s| s.drawing)
            .unwrap_or_else(|e| e.into_inner());
        let quiet = !state.drawing;
        state.stuck = !quiet;
        state.held = held;
        (state, quiet)
    }
    fn hold(&self) -> bool {
        let state = self.lock();
        if state.held && !state.drawing {
            return true;
        }
        let (mut state, quiet) = self.pause(state);
        state.held = quiet;
        quiet
    }
    /// A seat that is already empty belongs to a frame that failed meanwhile.
    fn take(&self, target: Output) -> Result<(Work, Instant), Missing> {
        let (mut state, quiet) = self.pause(self.lock());
        let seat = state.seats.remove(&target);
        self.moved.notify_all();
        match seat {
            Some(Seat {
                work: Some(Lent(work)),
                due,
                ..
            }) => Ok((work, due)),
            Some(_) if !quiet => Err(Missing::Stuck),
            _ => Err(Missing::Ended),
        }
    }
}
enum Missing {
    /// Its last frame failed. `collect` finds the player.
    Ended,
    /// Its frame never ended.
    Stuck,
}

/// What the worker may ask about a player without waiting for its frame.
pub(super) struct Note {
    port: u16,
    pub(super) pid: u16,
    receiver: Option<u16>,
    arrival: Option<Unit>,
    pub(super) token: u64,
    start: Instant,
    owed: bool,
    animated: bool,
    screen: bool,
    battery: bool,
    game: Option<u64>,
    /// The levels of a live ARGB animation that can be changed in place.
    levels: Vec<Control>,
}
impl Note {
    fn new(player: &Player, owed: bool) -> Self {
        let receiver = player.link.io.paired_receiver().map(|r| r.0);
        Self {
            port: port(player.link.pid, receiver),
            pid: player.link.pid,
            receiver,
            arrival: player.arrival,
            token: player.token,
            start: player.start,
            owed,
            animated: !owed && player.animated(),
            screen: player.program.screen(),
            battery: matches!(&player.program, Program::Catalog(p) if p.battery.is_some()),
            game: player.game.as_ref().map(|g| g.owner()),
            levels: player.argb_live_levels(),
        }
    }
}

/// The worker's side of all lines.
pub(super) struct Lines {
    on: bool,
    all: BTreeMap<u16, Arc<Line>>,
    notes: BTreeMap<Output, Note>,
    /// When a player that the worker fetched is due again.
    due: BTreeMap<Output, Instant>,
    /// Several devices that show the same screen share one capture.
    screen: Arc<Mutex<AmbientBatch>>,
    beat: Arc<Mutex<Beat>>,
    /// Scenes that failed on a line since the last tick.
    errors: Vec<(Option<u16>, anyhow::Error)>,
    /// What the last tick reported, for each device.
    pub(super) stopped: Vec<Stopped>,
}
impl Default for Lines {
    fn default() -> Self {
        Self {
            on: !ALONE,
            all: BTreeMap::new(),
            notes: BTreeMap::new(),
            due: BTreeMap::new(),
            screen: Arc::default(),
            beat: Arc::default(),
            errors: Vec::new(),
            stopped: Vec::new(),
        }
    }
}
impl Drop for Lines {
    fn drop(&mut self) {
        for line in self.all.values() {
            line.lock().quit = true;
            line.moved.notify_all();
        }
        // Nothing may still write when the worker ends or starts over.
        let until = Instant::now() + PATIENCE;
        for line in self.all.values() {
            let wait = until.saturating_duration_since(Instant::now());
            drop(
                line.moved
                    .wait_timeout_while(line.lock(), wait, |s| !s.gone && (!s.drawing || !s.stuck)),
            );
        }
        let _ = PORTS.try_with(|ports| {
            if let Ok(mut ports) = ports.try_borrow_mut() {
                ports.retain(|_, line| !self.all.values().any(|own| Arc::ptr_eq(own, line)));
            }
        });
    }
}
impl Lines {
    pub(super) fn playing(&self) -> impl Iterator<Item = (Output, &Note)> + '_ {
        let all = self.notes.iter().map(|(&t, n)| (t, n));
        all.filter(|(_, n)| !n.owed)
    }
    pub(super) fn owes(&self) -> bool {
        self.notes.values().any(|n| n.owed)
    }
    pub(super) fn animated(&self) -> bool {
        self.notes.values().any(|n| n.animated)
    }
    pub(super) fn clocks(&self) -> impl Iterator<Item = (Output, (u64, Instant))> + '_ {
        self.playing().map(|(t, n)| (t, (n.token, n.start)))
    }
    pub(super) fn game(&self, target: Output) -> Option<u64> {
        self.notes.get(&target)?.game
    }
    pub(super) fn argb_live_levels(&self, edits: &[super::super::Change]) -> bool {
        self.playing().any(|(_, n)| {
            !n.levels.is_empty() && edits.iter().all(|e| n.levels.contains(&e.control))
        })
    }
    /// An edit of a playing scene shows at once.
    pub(super) fn hurry(&mut self, target: Output) {
        self.due.insert(target, Instant::now());
    }
    /// The next player on this output keeps its own time.
    pub(super) fn forget(&mut self, target: Output) {
        self.due.remove(&target);
    }
    pub(super) fn clear_errors(&mut self) {
        self.errors.clear();
        self.stopped.clear();
    }
    pub(super) fn take_error(&mut self) -> Option<anyhow::Error> {
        let mut errors = std::mem::take(&mut self.errors);
        let all = errors.iter().map(|(pid, e)| (*pid, format!("{e:#}")));
        self.stopped = all.collect();
        if errors.len() < 2 {
            return errors.pop().map(|(_, e)| e);
        }
        let all: Vec<_> = self.stopped.iter().map(|(_, e)| e.as_str()).collect();
        Some(anyhow::anyhow!(all.join("\n")))
    }
    fn open(&mut self, id: u16) -> std::io::Result<Arc<Line>> {
        if let Some(line) = self.all.get(&id) {
            return Ok(line.clone());
        }
        let line = Arc::new(Line::default());
        let (own, screen) = (line.clone(), self.screen.clone());
        let beat = self.beat.clone();
        let context = device_management::share();
        let task = super::super::units::scoped(move || {
            let _context = context.map(device_management::join);
            run(&own, &screen, &beat);
        });
        thread::Builder::new()
            .name(format!("Lighting {id:04X}"))
            .spawn(task)?;
        PORTS.with_borrow_mut(|ports| ports.insert(id, line.clone()));
        self.all.insert(id, line.clone());
        Ok(line)
    }
    /// End the threads of ports that no longer play. One that is still stuck
    /// in a transfer keeps its port, so nothing else talks in between.
    fn close_idle(&mut self) {
        let used: BTreeSet<_> = self.notes.values().map(|n| n.port).collect();
        self.all.retain(|id, line| {
            let mut state = line.lock();
            let idle = !used.contains(id) && !state.drawing && state.ended.is_empty();
            if !idle && (!state.gone || used.contains(id)) {
                return true;
            }
            state.quit = true;
            drop(state);
            line.moved.notify_all();
            PORTS.with_borrow_mut(|ports| ports.remove(id));
            false
        });
    }
}

impl Bank {
    /// Give every player to the line of its port. A player that gets no
    /// thread stays here and plays on the worker.
    pub fn lend(&mut self) {
        if !self.5.on {
            return;
        }
        self.collect();
        let lease = frame_lease();
        let now = Instant::now();
        let owed = std::mem::take(&mut self.4)
            .into_iter()
            .map(|(t, o)| (t, o.next(), Work::Owed(o)));
        let playing = std::mem::take(&mut self.0)
            .into_iter()
            .map(|(t, p)| (t, p.due(now, now), Work::Play(p)));
        for (target, next, mut work) in playing.chain(owed).collect::<Vec<_>>() {
            let (player, owed) = match &mut work {
                Work::Play(p) => (p, false),
                Work::Owed(o) => (&mut o.player, true),
            };
            let note = Note::new(player, owed);
            let line = (!self.5.notes.contains_key(&target))
                .then(|| self.5.open(note.port).ok())
                .flatten()
                .filter(|line| !line.lock().gone);
            let Some(line) = line else {
                match work {
                    Work::Play(p) => drop(self.0.insert(target, p)),
                    Work::Owed(o) => drop(self.4.insert(target, o)),
                }
                continue;
            };
            player.meter = None;
            let due = self.5.due.remove(&target).unwrap_or(next);
            line.lock().seats.insert(
                target,
                Seat {
                    work: Some(Lent(work)),
                    due,
                    paint: None,
                    lease: lease.clone(),
                },
            );
            line.moved.notify_all();
            self.5.notes.insert(target, note);
        }
        self.5.close_idle();
    }

    /// Take players back. Waits for their current frames, but for no others.
    pub(super) fn fetch(&mut self, wanted: impl Fn(Output, &Note) -> bool) {
        self.collect();
        let notes = self.5.notes.iter();
        let wanted: Vec<_> = notes
            .filter(|(t, n)| wanted(**t, n))
            .map(|(&t, n)| (t, n.port))
            .collect();
        if wanted.is_empty() {
            return;
        }
        for (target, id) in wanted {
            let Some(line) = self.5.all.get(&id) else {
                continue;
            };
            match line.take(target) {
                Ok((work, due)) => {
                    self.5.notes.remove(&target);
                    match work {
                        Work::Play(p) => {
                            self.5.due.insert(target, due);
                            self.0.insert(target, p);
                        }
                        Work::Owed(o) => drop(self.4.insert(target, o)),
                    }
                }
                Err(Missing::Stuck) => {
                    // Its thread drops the player if the transfer ever ends.
                    let pid = self.5.notes.remove(&target).map(|n| n.pid);
                    self.3.insert(target);
                    let e = anyhow::anyhow!("The device no longer answers");
                    let e = e.context(format!("Stopped lighting for {}", target.name()));
                    self.5.errors.push((pid, e));
                }
                Err(Missing::Ended) => {}
            }
        }
        self.collect();
    }
    pub(super) fn fetch_all(&mut self) {
        self.fetch(|_, _| true);
    }
    /// Nothing draws until the players are lent again.
    pub fn pause(&mut self) {
        self.fetch_all();
    }
    pub(super) fn fetch_pid(&mut self, pid: u16) {
        self.fetch(|_, n| n.pid == pid);
    }

    /// Note what ended on the lines since the last look.
    pub(super) fn collect(&mut self) {
        let lines: Vec<_> = self
            .5
            .all
            .iter()
            .map(|(&id, line)| (id, line.clone()))
            .collect();
        for (id, line) in lines {
            let mut state = line.lock();
            let ended = std::mem::take(&mut state.ended);
            let gone = state.gone;
            let seats: BTreeSet<_> = state.seats.keys().copied().collect();
            #[cfg(target_os = "linux")]
            self.5
                .errors
                .extend(state.warning.take().map(|e| (None, e)));
            drop(state);
            for ended in ended {
                self.5.notes.remove(&ended.target);
                let Lent(Work::Play(player)) = ended.player else {
                    continue;
                };
                self.failed(ended.target, ended.error, player, ended.restored);
            }
            // Owed lighting that was given back, or a thread that broke off.
            let mut broken = Vec::new();
            self.5.notes.retain(|&t, n| {
                let keep = n.port != id || (!gone && seats.contains(&t));
                if !keep && !n.owed {
                    broken.push((t, n.pid));
                }
                keep
            });
            for (target, pid) in broken {
                self.3.insert(target);
                let e = anyhow::anyhow!("Stopped lighting for {}", target.name());
                self.5.errors.push((Some(pid), e));
            }
        }
    }
    /// Bookkeeping for a scene whose frame failed on a line.
    fn failed(&mut self, target: Output, e: anyhow::Error, player: Player, back: Result<()>) {
        // Permission went away during the frame. The worker drops what is left
        // of the scene, and nobody needs to hear about it.
        if management::revoked() || !device_pid_allowed(player.link.pid) {
            return;
        }
        if !crate::live_effects::displaced(&e) {
            self.3.insert(target);
        }
        let pid = player.link.pid;
        let back = self.gave_back(target, player, back);
        let e = match back {
            Err(back) if !self.4.contains_key(&target) => {
                back.context("Check device lighting before playing again")
            }
            _ => e.context(format!("Stopped lighting for {}", target.name())),
        };
        self.5.errors.push((Some(pid), e));
    }
    /// The next picture of a game that already plays on a line. Nothing waits
    /// for the device.
    pub(super) fn paint_lent(
        &self,
        target: Output,
        pid: u16,
        (arrival, receiver): (Option<Unit>, Option<u16>),
        paint: &Paint,
    ) -> bool {
        let Some(note) = self.5.notes.get(&target).filter(|n| {
            n.game == Some(paint.owner)
                && (n.pid, n.arrival, n.receiver) == (pid, arrival, receiver)
        }) else {
            return false;
        };
        let Some(line) = self.5.all.get(&note.port) else {
            return false;
        };
        let mut state = line.lock();
        let Some(seat) = state.seats.get_mut(&target) else {
            return false;
        };
        seat.paint = Some(paint.clone());
        true
    }
    pub(super) fn fetch_battery(&mut self) {
        self.fetch(|_, n| n.battery);
    }
    pub(super) fn fetch_screen(&mut self, token: Option<u64>, only: Option<Output>) {
        self.fetch(|t, n| {
            n.screen && token.is_none_or(|id| id == n.token) && only.is_none_or(|o| o == t)
        });
    }
    /// What `stop` with the same arguments ends.
    pub(super) fn fetch_ending(
        &mut self,
        token: Option<u64>,
        target: Option<Output>,
        pid: Option<u16>,
    ) {
        self.fetch(|t, n| {
            target.is_none_or(|only| only == t)
                && pid.is_none_or(|only| only == n.pid)
                && token.is_none_or(|only| !n.owed && only == n.token)
        });
    }
    pub(super) fn fetch_games(&mut self, keep: &BTreeSet<Output>) {
        self.fetch(|t, n| n.game.is_some() && !keep.contains(&t));
    }
    #[cfg(test)]
    pub(super) fn lent(&self, target: Output) -> bool {
        self.5.notes.contains_key(&target)
    }
    /// Only for transports that may really move to another thread.
    #[cfg(test)]
    pub(super) fn with_lines() -> Self {
        let mut bank = Self::default();
        bank.5.on = true;
        bank
    }
}

enum Drawn {
    Again(Lent, Instant),
    Ended(Lent, anyhow::Error, Result<()>),
    Done,
}

/// Marks the thread as ended, also when a frame panics.
struct Exit<'a>(&'a Line);
impl Drop for Exit<'_> {
    fn drop(&mut self) {
        let _ = METER.try_with(|m| m.take());
        let mut state = self.0.lock();
        let seats = std::mem::take(&mut state.seats);
        state.gone = true;
        state.drawing = false;
        state.stuck = false;
        self.0.moved.notify_all();
        drop(state);
        drop(seats);
    }
}

fn run(line: &Line, screen: &Arc<Mutex<AmbientBatch>>, beat: &Mutex<Beat>) {
    let _exit = Exit(line);
    METER.set(Some(None));
    let mut state = line.lock();
    while !state.quit {
        let now = Instant::now();
        let mut next = None::<(Output, Instant)>;
        let mut wake = None::<Instant>;
        for (&target, seat) in &mut state.seats {
            let Some(Lent(work)) = &mut seat.work else {
                continue;
            };
            // Keys are read between frames, so that no short tap is missed.
            if let Work::Play(player) = work {
                wake = wake.into_iter().chain(player.sample_keys()).min();
            }
            if next.is_none_or(|(_, due)| seat.due < due) {
                next = Some((target, seat.due));
            }
        }
        let next = next.filter(|_| !state.held);
        let Some((target, _)) = next.filter(|(_, due)| *due <= now) else {
            let wake = wake.into_iter().chain(next.map(|n| n.1)).min();
            state = match wake {
                Some(at) => {
                    let left = at.saturating_duration_since(now);
                    if left > LATE {
                        line.moved
                            .wait_timeout(state, left - LATE)
                            .unwrap_or_else(|e| e.into_inner())
                            .0
                    } else {
                        // Without the lock, so the worker gets the port at once.
                        drop(state);
                        thread::sleep(if left.is_zero() { STEP } else { left.min(STEP) });
                        line.lock()
                    }
                }
                None => line.moved.wait(state).unwrap_or_else(|e| e.into_inner()),
            };
            continue;
        };
        let Some(seat) = state.seats.get_mut(&target) else {
            continue;
        };
        let (Some(lent), paint, lease) = (seat.work.take(), seat.paint.take(), seat.lease.clone())
        else {
            continue;
        };
        state.drawing = true;
        drop(state);
        let mut batch = AmbientBatch::shared(screen.clone());
        let frame = || draw(lent, paint, &mut batch, beat);
        let drawn = catch_unwind(AssertUnwindSafe(|| match &lease {
            // An outdated permission ends the scene like any other failure.
            Some(lease) => with_management(lease, frame),
            None => frame(),
        }))
        // Only this player is lost. `collect` reports that its seat is gone.
        .unwrap_or(Drawn::Done);
        state = line.lock();
        state.drawing = false;
        state.stuck = false;
        #[cfg(target_os = "linux")]
        let drawn = match drawn {
            Drawn::Again(Lent(Work::Play(mut player)), due) => {
                state.warning = state.warning.take().or(player.ambient.take_warning());
                Drawn::Again(Lent(Work::Play(player)), due)
            }
            other => other,
        };
        let mut rest = None;
        // Without a seat the worker gave up on this player.
        match drawn {
            Drawn::Again(lent, due) => match state.seats.get_mut(&target) {
                Some(seat) => {
                    seat.work = Some(lent);
                    seat.due = due;
                }
                None => rest = Some(lent),
            },
            Drawn::Ended(player, error, restored) => {
                if state.seats.remove(&target).is_some() {
                    state.ended.push(Ended {
                        target,
                        player,
                        error,
                        restored,
                    });
                } else {
                    rest = Some(player);
                }
            }
            Drawn::Done => drop(state.seats.remove(&target)),
        }
        line.moved.notify_all();
        if rest.is_some() {
            drop(state);
            drop(rest);
            state = line.lock();
        }
    }
}

fn draw(
    Lent(work): Lent,
    paint: Option<Paint>,
    batch: &mut AmbientBatch,
    beat: &Mutex<Beat>,
) -> Drawn {
    let beat = || beat.lock().unwrap_or_else(|e| e.into_inner());
    match work {
        Work::Play(mut player) => {
            if let (Some(paint), Some(game)) = (paint, &mut player.game) {
                game.show(paint);
            }
            let turn = bus::turn();
            let start = Instant::now();
            if load::keyboard(player.link.pid) && player.load().is_some() {
                beat().started(start);
            }
            let drawn = player.frame_in(batch);
            drop(turn);
            match drawn {
                Ok(()) => {
                    let mut due = player.due(start, Instant::now());
                    if player.link.pid == unread::MAT && player.animated() {
                        due = beat().align(due);
                    }
                    Drawn::Again(Lent(Work::Play(player)), due)
                }
                Err(e) => {
                    if frame_debug(player.link.pid) && player.stream.is_some() {
                        eprintln!(
                            "[FRAME {:04X}] token={} elapsed_ms={} FIRST FAILURE: {e:#}",
                            player.link.pid,
                            player.token,
                            player.start.elapsed().as_millis()
                        );
                    }
                    // Here, because a device that sleeps takes a while to fail.
                    let restored = player.restore();
                    Drawn::Ended(Lent(Work::Play(player)), e, restored)
                }
            }
        }
        Work::Owed(mut owed) => {
            if owed.retry(Instant::now()) {
                // One that is not due for another try can wait, but never spin.
                let due = owed.next().max(Instant::now() + IDLE);
                Drawn::Again(Lent(Work::Owed(owed)), due)
            } else {
                Drawn::Done
            }
        }
    }
}

impl Player {
    /// When this player is due after a frame.
    fn due(&self, start: Instant, end: Instant) -> Instant {
        if !self.animated() {
            return end + IDLE;
        }
        let interval = self.interval().unwrap_or(crate::live_effects::FRAME);
        let smooth = interval <= SMOOTH_FRAME && (self.smooth() || self.unread.is_some());
        let quiet = if smooth {
            let rest = self.load().map_or(Duration::ZERO, load::Load::rest);
            load::quiet(self.link.pid, end.saturating_duration_since(start)) + rest
        } else {
            QUIET.min(interval * 4 / 5)
        };
        let next = crate::live_effects::next_frame(start, end, interval, quiet);
        if self.game.is_some()
            || self.nommo.is_some()
            || self.kraken.is_some()
            || self.unread.is_some()
        {
            return next;
        }
        // Waking a full interval after a tick's start can be just too early
        // for the next screen sample and lose a whole frame.
        self.ambient
            .native_deadline(&self.program)
            .map_or(next, |sample| sample.max(next))
    }
}

#[cfg(test)]
pub(super) mod tests;
