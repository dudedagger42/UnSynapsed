//! Plays a Wave on chosen devices through the normal playback and measures how
//! they keep up. It sends only what a playing scene sends, ends by itself, and
//! ends at once when a device gets slow.
use super::*;
use crate::{
    link::{Transport, final_reply},
    studio::{Layer, Timeline},
};
use std::{
    cell::{Cell, RefCell},
    fmt::Write as _,
    sync::{Arc, Mutex},
    thread,
};

pub const COMMAND: &str = "--measure-lighting";
const CONFIRM: &str = "--light-devices";
const USAGE: &str = "This lights up the devices. Use --measure-lighting PID [PID...] [--seconds N] --light-devices with hexadecimal connection IDs";
const LONGEST: u64 = 60;
/// One transfer, or one report with its reply, on a cable.
const LATE: Duration = Duration::from_millis(400);
/// Replies over a radio take longer.
const LATE_RADIO: Duration = Duration::from_millis(700);
const NO_FRAME: Duration = Duration::from_millis(1500);

#[derive(Debug, PartialEq, Eq)]
struct Request {
    pids: Vec<u16>,
    time: Duration,
}
/// Nothing starts without the chosen devices and the last flag.
fn parse(args: &[String]) -> Result<Request> {
    let mut pids = Vec::new();
    let (mut seconds, mut confirmed) = (10, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            CONFIRM => confirmed = true,
            "--seconds" => seconds = args.next().context(USAGE)?.parse().context(USAGE)?,
            pid => {
                let pid = u16::from_str_radix(pid.trim_start_matches("0x"), 16).context(USAGE)?;
                ensure!(!pids.contains(&pid), "{pid:04X} is listed twice");
                pids.push(pid);
            }
        }
    }
    ensure!(confirmed && !pids.is_empty(), USAGE);
    ensure!(
        (1..=LONGEST).contains(&seconds),
        "Measure 1 to {LONGEST} seconds"
    );
    Ok(Request {
        pids,
        time: Duration::from_secs(seconds),
    })
}

/// A report that was sent last, and what came back.
struct Open {
    at: Instant,
    command: [u8; 90],
    read: bool,
    answered: bool,
}
#[derive(Default)]
struct Stats {
    frames: Vec<Instant>,
    /// Milliseconds from a report to its reply, by command.
    answers: BTreeMap<[u8; 2], Vec<f32>>,
    status: BTreeMap<u8, usize>,
    sent: usize,
    missing: usize,
    errors: usize,
    open: Option<Open>,
    /// A transfer that has not returned yet.
    busy: Option<Instant>,
    longest: Duration,
}
impl Stats {
    fn close(&mut self) {
        if let Some(open) = self.open.take()
            && open.read
            && !open.answered
        {
            self.missing += 1;
        }
    }
    fn returned(&mut self, at: Instant) {
        self.busy = None;
        self.longest = self.longest.max(at.elapsed());
    }
}
type Log = Arc<Mutex<Stats>>;
struct Timed(Box<dyn Transport>, Log);
impl Timed {
    fn log(&self) -> std::sync::MutexGuard<'_, Stats> {
        self.1.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn sending(
        &mut self,
        b: &[u8; 90],
        send: impl FnOnce(&mut dyn Transport) -> Result<()>,
    ) -> Result<()> {
        let at = Instant::now();
        {
            let mut log = self.log();
            log.close();
            log.sent += 1;
            log.busy = Some(at);
            log.open = Some(Open {
                at,
                command: *b,
                read: false,
                answered: false,
            });
        }
        let sent = send(&mut *self.0);
        let mut log = self.log();
        log.returned(at);
        if sent.is_err() {
            log.errors += 1;
        } else if b[6..8] == [3, 10] || (b[6..8] == [15, 2] && b[8..11] == [0, 0, 8]) {
            log.frames.push(at);
        }
        sent
    }
}
impl Transport for Timed {
    fn paired_receiver(&self) -> Option<(u16, bool)> {
        self.0.paired_receiver()
    }
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        self.sending(b, |io| io.send(b))
    }
    fn send_observed(&mut self, b: &[u8; 90], written: &Cell<bool>) -> Result<()> {
        self.sending(b, |io| io.send_observed(b, written))
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        let at = Instant::now();
        self.log().busy = Some(at);
        let reply = self.0.recv();
        let mut log = self.log();
        let log = &mut *log;
        log.returned(at);
        match &reply {
            Ok(b) => {
                *log.status.entry(b[0]).or_default() += 1;
                if let Some(open) = &mut log.open {
                    open.read = true;
                    if !open.answered && final_reply(&open.command, b) {
                        open.answered = true;
                        let took = open.at.elapsed().as_secs_f32() * 1000.;
                        log.answers.entry([b[6], b[7]]).or_default().push(took);
                    }
                }
            }
            Err(_) => log.errors += 1,
        }
        reply
    }
}

thread_local! {
    static LOGS: RefCell<Option<BTreeMap<u16, Log>>> = const { RefCell::new(None) };
}
/// Only a running measurement looks at the reports of a link.
pub(super) fn watch(link: &mut Link) {
    LOGS.with_borrow_mut(|logs| {
        let Some(logs) = logs else { return };
        let log = logs.entry(link.pid).or_default().clone();
        let io = std::mem::replace(&mut link.io, Box::new(Nothing));
        link.io = Box::new(Timed(io, log));
    });
}
struct Nothing;
impl Transport for Nothing {
    fn send(&mut self, _: &[u8; 90]) -> Result<()> {
        bail!("No device")
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        bail!("No device")
    }
}

/// Why the measurement has to end now.
fn trouble(pid: u16, log: &Stats, now: Instant, radio: bool) -> Option<String> {
    let late = if radio { LATE_RADIO } else { LATE };
    let waiting = log.busy.map_or(Duration::ZERO, |at| now - at.min(now));
    let open = log.open.as_ref().filter(|o| o.read && !o.answered);
    let unanswered = open.map_or(Duration::ZERO, |o| now - o.at.min(now));
    let slowest = log.longest.max(waiting).max(unanswered);
    if slowest > late {
        return Some(format!(
            "{pid:04X}: one report took {} ms",
            slowest.as_millis()
        ));
    }
    let answers = log.answers.values().flatten().copied();
    let answer = answers.fold(0., f32::max);
    if answer > late.as_secs_f32() * 1000. {
        return Some(format!("{pid:04X}: one reply took {answer:.0} ms"));
    }
    let gap = log.frames.last().map(|at| now - (*at).min(now));
    gap.filter(|gap| *gap > NO_FRAME)
        .map(|gap| format!("{pid:04X}: no frame for {} ms", gap.as_millis()))
}

/// Play until the time is over or a device gets slow. Returns the reason.
fn watch_playing(
    bank: &mut Bank,
    logs: &BTreeMap<u16, Log>,
    radios: &dyn Fn(u16) -> bool,
    time: Duration,
) -> Option<String> {
    let begin = Instant::now();
    while begin.elapsed() < time {
        if let Err(e) = bank.tick() {
            return Some(format!("{e:#}"));
        }
        turn_over();
        for (&pid, log) in logs {
            let log = log.lock().unwrap_or_else(|e| e.into_inner());
            let trouble = trouble(pid, &log, Instant::now(), radios(pid));
            if trouble.is_some() {
                return trouble;
            }
        }
        thread::sleep(Duration::from_millis(10));
    }
    None
}

fn report(pid: u16, log: &Stats) -> String {
    let mut text = format!("{pid:04X} {}\n", PRODUCTS.get(&pid).map_or("", |p| p.name));
    let gaps: Vec<_> = log.frames.windows(2).map(|w| w[1] - w[0]).collect();
    let total: Duration = gaps.iter().sum();
    let rate = if total.is_zero() {
        0.
    } else {
        gaps.len() as f32 / total.as_secs_f32()
    };
    let longest = gaps.iter().max().map_or(0, Duration::as_millis);
    let _ = writeln!(
        text,
        "  {} frames, {rate:.1} per second, longest gap {longest} ms",
        log.frames.len()
    );
    let _ = writeln!(
        text,
        "  {} reports, {} without a reply, {} transfer errors, longest transfer {:.1} ms",
        log.sent,
        log.missing,
        log.errors,
        log.longest.as_secs_f32() * 1000.
    );
    let _ = writeln!(
        text,
        "  reply status (0 new, 1 busy, 2 done, 3 failed, 4 no answer, 5 unsupported): {:?}",
        log.status
    );
    for (command, took) in &log.answers {
        let mut took = took.clone();
        took.sort_by(f32::total_cmp);
        let at = |p: f32| took[((took.len() - 1) as f32 * p) as usize];
        let _ = writeln!(
            text,
            "  {:02X}/{:02X}: {} replies, median {:.1} ms, p90 {:.1} ms, longest {:.1} ms",
            command[0],
            command[1],
            took.len(),
            at(0.5),
            at(0.9),
            at(1.)
        );
    }
    text
}

/// The command line entry. The caller holds the lock that keeps the desktop
/// app away from the devices.
pub fn run(args: &[String]) -> Result<()> {
    let request = parse(args)?;
    ensure!(!crate::TEST_SUPPORT, "Not available in a test build");
    let found = Scope::primary().run(super::super::units::discover)?;
    for &pid in &request.pids {
        ensure!(
            found.usb.contains(&pid) && candidate(pid) && PRODUCTS.contains_key(&pid),
            "{pid:04X} is not connected or has no lighting"
        );
    }
    let routes = radio::Routes::new();
    let mut bank = Bank::default();
    let mut group = Group {
        pid: request.pids[0],
        slot: 0,
        token: 1,
        targets: BTreeMap::new(),
        replacing: BTreeMap::new(),
        panels: BTreeMap::new(),
        start: Instant::now(),
    };
    for &pid in &request.pids {
        let panel = bank.probe(pid, &routes)?;
        ensure!(
            !panel.foreign(),
            "{pid:04X} shows the lighting of another app. Close that app first."
        );
        let model = PRODUCTS[&pid].model;
        group
            .targets
            .insert(Output::Product(model), Program::Layers(wave()));
        group.panels.insert(model, panel);
    }
    ensure!(
        group.panels.len() == request.pids.len(),
        "Choose one connection of each device"
    );
    println!(
        "Playing a Wave for {} seconds on {:04X?}",
        request.time.as_secs(),
        request.pids
    );
    LOGS.set(Some(BTreeMap::new()));
    let started = bank.start(&group, &routes, &found.arrivals);
    let logs = LOGS.take().unwrap_or_default();
    turn_over();
    let radios = |pid| PRODUCTS.get(&pid).is_some_and(|p| p.family == "Mouse");
    let ended = match started {
        Ok(()) => watch_playing(&mut bank, &logs, &radios, request.time),
        Err(e) => Some(format!("Could not start: {e:#}")),
    };
    // The same end as in the app. Measured reports are complete by now.
    let restored = bank.stop(None, None, None);
    match &ended {
        Some(reason) => println!("STOPPED EARLY. {reason}"),
        None => println!("Finished."),
    }
    for (&pid, log) in &logs {
        print!(
            "{}",
            report(pid, &log.lock().unwrap_or_else(|e| e.into_inner()))
        );
    }
    restored.context("The earlier lighting was not restored")?;
    println!("The earlier lighting is back. A Firefly or Blade keeps its last picture.");
    ensure!(ended.is_none(), "A device did not keep up");
    Ok(())
}
fn wave() -> Timeline {
    Timeline {
        length: 4000,
        level: 80,
        layers: vec![Layer::new(Kind::Wave, 4000)],
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(all: &[&str]) -> Vec<String> {
        all.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn measuring_needs_devices_and_an_explicit_confirmation() {
        for refused in [
            &[][..],
            &["--light-devices"],
            &["0226"],
            &["0226", "--seconds", "5"],
            &["0226", "--seconds", "0", "--light-devices"],
            &["0226", "--seconds", "61", "--light-devices"],
            &["0226", "0226", "--light-devices"],
            &["all", "--light-devices"],
        ] {
            assert!(parse(&args(refused)).is_err(), "{refused:?}");
        }
        let request = parse(&args(&["0226", "0x0C00", "--light-devices"])).unwrap();
        assert_eq!(request.pids, [0x0226, 0x0c00]);
        assert_eq!(request.time, Duration::from_secs(10));
        // A complete request still never reaches a device in tests.
        let error = run(&args(&["0226", "--light-devices"])).unwrap_err();
        assert!(error.to_string().contains("test build"), "{error:#}");
    }
    #[test]
    fn a_measurement_counts_frames_and_ends_when_a_device_gets_slow() -> Result<()> {
        let fake = lines::tests::fake();
        let mut bank = lines::tests::bank(&[(unread::MAT, &fake)])?;
        let log = Log::default();
        let player = bank.0.get_mut(&Output::Product(unread::MAT)).unwrap();
        let io = std::mem::replace(&mut player.link.io, Box::new(Nothing));
        player.link.io = Box::new(Timed(io, log.clone()));
        let logs = [(unread::MAT, log.clone())].into();
        let wired = |_| false;
        let ended = watch_playing(&mut bank, &logs, &wired, Duration::from_secs(1));
        // A stalled test machine may end it, but never without a reason.
        let frames = log.lock().unwrap().frames.len();
        assert!(frames > 2 || ended.is_some(), "{frames}");
        assert!(report(unread::MAT, &log.lock().unwrap()).contains("03/0A"));
        lines::tests::slow(&fake, Duration::from_millis(300));
        let begin = Instant::now();
        let ended = watch_playing(&mut bank, &logs, &wired, Duration::from_secs(30));
        assert!(ended.unwrap().contains("0C00"));
        assert!(begin.elapsed() < Duration::from_secs(10));
        bank.stop(None, None, None)
    }
}
