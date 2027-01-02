//! Laptop performance choices. A click on a live strip is a request for one
//! row. It is sent as verified single changes, one at a time, and the strip
//! returns to what the laptop reports once the last reply is in.
use super::*;
use crate::catalog::{
    Change, Control, Value,
    system::{
        banks::Source,
        cooling::{
            self, Setting,
            profile::{self, Bank, Control as Fan, Curve, Plan},
            session::{Policy, Request, Status},
        },
        screen,
    },
};
use crate::product::{Preference, preference_key};
use std::{collections::BTreeMap, time::Instant};

/// How often an open laptop page reads the laptop again.
const EVERY: Duration = Duration::from_secs(15);
/// The first pause after a failed read. It doubles up to `LONGEST`.
const RETRY: Duration = Duration::from_secs(5);
const LONGEST: Duration = Duration::from_secs(60);
/// A session reports its state shortly after the worker has started it.
const STARTING: Duration = Duration::from_secs(2);

/// A message stays at least this long, even if the page is read again.
const READABLE: Duration = Duration::from_secs(8);
/// Stop waiting for a background read that the worker never answered.
const LOST: Duration = Duration::from_secs(20);
pub(super) const PERFORMANCE: &str = "Performance";
pub(super) const DISPLAY: &str = "Display";

/// What the user picked. Each variant belongs to one row of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    /// The plugged-in code of a performance mode.
    Mode(u8),
    /// CPU (0) or GPU (1) and its level.
    Level(usize, u8),
    Auto,
    Fixed(u16),
    Curve(Curve),
    Max,
}
impl Choice {
    fn row(&self) -> usize {
        match self {
            Self::Mode(_) => 0,
            Self::Level(i, _) => 1 + i,
            _ => 3,
        }
    }
    /// Put the choice in a saved bank. Max fan is never saved.
    pub fn record(&self, bank: &mut Bank, live: Setting) {
        if let Self::Mode(code) = self {
            bank.mode = *code;
            return;
        }
        let Some(mode) = current(live).filter(|_| *self != Self::Max) else {
            return;
        };
        bank.mode = mode.code(false);
        let tune = bank.settings.entry(bank.mode).or_default();
        match self {
            Self::Level(i, level) => {
                let now = live.levels.filter(|&v| mode.standard_levels(v));
                let mut pair = starting_levels(mode, now.or(tune.levels), None);
                pair[*i] = *level;
                tune.levels = Some(pair);
            }
            Self::Auto => tune.control = Fan::Auto,
            Self::Fixed(rpm) => {
                tune.control = Fan::Fixed;
                tune.fixed = Some(*rpm);
            }
            Self::Curve(curve) => {
                tune.control = Fan::Curve;
                tune.curve = Some(curve.clone());
            }
            Self::Mode(_) | Self::Max => (),
        }
    }
}

/// The two levels are saved as a pair. Fill a pair that was never saved from
/// the laptop, so an edit to one side cannot save a made-up value for the
/// other. In particular, a GPU edit keeps CPU Boost.
pub(super) fn starting_levels(
    mode: &cooling::Mode,
    saved: Option<[u8; 2]>,
    live: Option<[u8; 2]>,
) -> [u8; 2] {
    saved
        .or(live)
        .filter(|&pair| mode.standard_levels(pair))
        .unwrap_or([1, 1])
}

/// The mode the laptop reports, if it can be chosen on its power source.
pub(super) fn current(live: Setting) -> Option<&'static cooling::Mode> {
    cooling::modes(live.pid())
        .iter()
        .find(|m| m.shown(live.battery) && m.code(live.battery) == live.code && !m.pad)
}

/// Why this mode or power source has no manual fan speed.
pub(super) fn automatic_only(pid: u16, m: &cooling::Mode, battery: bool) -> Option<String> {
    if battery {
        return Some(tr("Fans are automatic on battery.").into());
    }
    (!m.fixed).then(|| {
        let manual = cooling::modes(pid)
            .iter()
            .filter(|mode| mode.fixed && !mode.pad && mode.shown(false))
            .map(|mode| tr(mode.name))
            .collect::<Vec<_>>();
        trf!("Fixed fan speed works in {0}.", manual.join(", "))
    })
}

/// An override from outside UnSynapsed. There is no known way back from it.
pub(super) fn overridden(live: Setting) -> Option<&'static str> {
    let (mode, pair) = current(live).zip(live.levels)?;
    (!mode.standard_levels(pair)).then(|| {
        tr(
            "A custom power override is active. Return to standard CPU and GPU levels before changing individual presets.",
        )
    })
}

/// Max fan blocks the mode and the speed unless it can be turned off first.
pub(super) fn override_warning(live: Setting) -> Option<&'static str> {
    if live.fan_warning().is_none() || live.stop_max_fan().is_some() {
        None
    } else if live.max_fan_on() {
        Some(tr(
            "Max fan is on. To turn it off, use Custom mode with the recommended power adapter.",
        ))
    } else {
        Some(tr(
            "Couldn’t check Max fan, so changes are blocked. UnSynapsed tries again by itself.",
        ))
    }
}

/// Why the laptop cannot take this choice in its present state. The worker
/// runs the same checks again on a fresh reading before every write.
pub(super) fn refusal(live: Setting, choice: &Choice) -> Option<String> {
    let mut base = live;
    if !matches!(choice, Choice::Level(..) | Choice::Max) {
        if let Some(reason) = override_warning(live) {
            return Some(reason.into());
        }
        base = live.stop_max_fan().unwrap_or(live);
    }
    let mut next = base;
    match choice {
        Choice::Mode(code) => match mode(live, *code) {
            Some(m) => next.select(m.code(live.battery)),
            None => return Some(tr("Power source changed").into()),
        },
        Choice::Level(i, level) => {
            if live.max_fan_on() {
                return Some(tr("Turn off Max fan before you change CPU or GPU levels.").into());
            }
            if let Some(reason) = override_warning(live).or_else(|| overridden(live)) {
                return Some(reason.into());
            }
            let Some(pair) = next.levels.as_mut() else {
                return Some(tr("Couldn’t read CPU and GPU levels.").into());
            };
            pair[*i] = *level;
            if *pair == [2, 2] && current(live).is_some_and(|m| !m.allows_levels(*pair)) {
                return Some(tr("Only one processor can use High at a time.").into());
            }
        }
        Choice::Auto => next.set_rpm(0),
        Choice::Fixed(_) | Choice::Curve(_) => {
            if let Some(reason) =
                current(live).and_then(|m| automatic_only(live.pid(), m, live.battery))
            {
                return Some(reason);
            }
            let Some(limits) = live.limits else {
                return Some(tr("Couldn’t read fan limits. Only Auto is available.").into());
            };
            next.set_rpm(match choice {
                Choice::Fixed(rpm) => (rpm / 100) as u8,
                _ => limits.default,
            });
        }
        Choice::Max => {
            return (!live.max_fan_on() && live.start_max_fan().is_none()).then(|| {
                tr("Max fan needs Custom mode, automatic fans and the recommended power adapter.")
                    .into()
            });
        }
    }
    (next != base)
        .then(|| base.validate_change(next).err())
        .flatten()
        .map(|e| notice(e.to_string()))
}
fn mode(live: Setting, code: u8) -> Option<&'static cooling::Mode> {
    cooling::modes(live.pid())
        .iter()
        .find(|m| m.shown(live.battery) && m.code(false) == code && !m.pad)
}

/// Whether the laptop already is where a click wanted it.
fn reached(live: Setting, choice: &Choice) -> bool {
    match choice {
        Choice::Mode(code) => mode(live, *code).is_some_and(|m| m.code(live.battery) == live.code),
        Choice::Level(i, level) => live.levels.is_some_and(|v| v[*i] == *level),
        Choice::Auto => live.fan_warning().is_none() && !live.fixed(),
        Choice::Fixed(rpm) => {
            live.fan_warning().is_none() && live.target() == Some((rpm / 100) as u8)
        }
        Choice::Curve(_) => false,
        Choice::Max => live.max_fan_on(),
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Done,
    /// The mode is on, but its saved speed or levels are not.
    Partly(String),
    Change(Setting),
    Refused(String),
}
/// The next single change on the way to a choice.
fn step(choice: &Choice, code: u8, live: Setting, saved: &Plan) -> Step {
    if !matches!(choice, Choice::Mode(_)) && live.code != code {
        return Step::Refused(tr("The laptop still reports the old setting.").into());
    }
    let mut next = live;
    match choice {
        Choice::Max if live.max_fan_on() => return Step::Done,
        Choice::Max => match live.start_max_fan() {
            Some(on) => next = on,
            None => return Step::Refused(refusal(live, choice).unwrap_or_default()),
        },
        Choice::Mode(wanted) => {
            let Some(m) = mode(live, *wanted) else {
                return Step::Refused(refusal(live, choice).unwrap_or_default());
            };
            if m.code(live.battery) == live.code {
                // A mode starts in Auto. Its own saved speed and levels come
                // next, now that the laptop has reported its limits.
                let mut plan = saved.clone();
                choice.record(plan.at(live.battery), live);
                return match plan.next_change(live) {
                    Ok(Some(next)) => Step::Change(next),
                    Ok(None) => Step::Done,
                    Err(_) if overridden(live).is_some() => Step::Done,
                    Err(e) => Step::Partly(notice(e.to_string())),
                };
            }
            next.select(m.code(live.battery));
        }
        Choice::Level(i, level) => match next.levels.as_mut() {
            Some(pair) => pair[*i] = *level,
            None => return Step::Refused(refusal(live, choice).unwrap_or_default()),
        },
        Choice::Auto => next.set_rpm(0),
        Choice::Fixed(rpm) => next.set_rpm((rpm / 100) as u8),
        // A curve runs in a session. Only Max fan can be in its way.
        Choice::Curve(_) => (),
    }
    if live.max_fan_on()
        && !matches!(choice, Choice::Max | Choice::Level(..))
        && let Some(off) = live.stop_max_fan()
    {
        return Step::Change(off);
    }
    if next == live {
        return Step::Done;
    }
    if let Some(reason) = refusal(live, choice) {
        return Step::Refused(reason);
    }
    match live.validate_change(next) {
        Ok(()) => Step::Change(next),
        Err(e) => Step::Refused(notice(e.to_string())),
    }
}

/// A pair of levels that this laptop does not offer must not cost the user
/// the speeds and curves saved with it.
fn usable(pid: u16, plan: &Plan) -> Option<Plan> {
    let mut plan = plan.clone();
    if plan.validate(pid).is_err() {
        for battery in [false, true] {
            for (code, tune) in &mut plan.at(battery).settings {
                let mode = cooling::modes(pid).iter().find(|m| m.code(false) == *code);
                tune.levels = tune
                    .levels
                    .filter(|&pair| mode.is_some_and(|m| m.allows_levels(pair)));
            }
        }
    }
    plan.validate(pid).is_ok().then_some(plan)
}

/// The saved plan, or one made from older settings and the laptop.
pub(super) fn saved_plan<'a>(
    pid: u16,
    live: Option<Setting>,
    get: impl Fn(&str) -> Option<&'a Preference>,
) -> Plan {
    if let Some(Preference::Cooling(plan)) = get(&profile::key())
        && let Some(plan) = usable(pid, plan)
    {
        return plan;
    }
    let field = |label| preference_key("Performance", "Performance Modes", label);
    let mut p = Plan::new(pid, live);
    if let Some(Preference::Choice(s)) = get(&field("Performance Mode"))
        && let Some(mode) = cooling::modes(pid)
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(s) && m.shown(false) && !m.pad)
    {
        p.plugged.mode = mode.code(false);
        if mode.fixed
            && let Some(Preference::Number(n)) = get(&field("Fan Speed"))
            && (100..=25400).contains(n)
            && n % 100 == 0
        {
            let tune = p.plugged.settings.entry(p.plugged.mode).or_default();
            tune.fixed = Some(*n as u16);
            if matches!(get(&field("Fan Control")), Some(Preference::Choice(s))
                if matches!(s.as_str(), "Manual" | "Fixed Fan Speed"))
            {
                tune.control = Fan::Fixed;
            }
        }
    }
    p
}

/// The saved plan with the bank in use replaced by what the laptop reports.
/// Speeds and curves that are saved but not running stay in the plan.
pub(super) fn reported(saved: &Plan, live: Setting, curve: bool) -> Plan {
    let mut plan = saved.clone();
    let Some(mode) = current(live) else {
        return plan;
    };
    let bank = plan.at(live.battery);
    bank.mode = mode.code(false);
    let tune = bank.settings.entry(bank.mode).or_default();
    tune.control = Fan::Auto;
    if mode.fixed && !live.battery {
        if curve && tune.curve.is_some() {
            tune.control = Fan::Curve;
        } else if live.fixed() {
            tune.control = Fan::Fixed;
            let speed = live.target().or(live.limits.map(|l| l.default));
            let rpm = speed.unwrap_or(mode.reference.default);
            tune.fixed = Some(u16::from(rpm) * 100);
        }
    }
    if mode.levels {
        tune.levels = live.levels.filter(|&pair| mode.allows_levels(pair));
    }
    plan
}

struct Wanted {
    choice: Choice,
    /// The mode the user saw. Another one means another program changed it.
    code: u8,
}
struct Edits {
    pid: u16,
    battery: bool,
    profile: String,
    /// At most one choice per row. The latest one wins.
    queue: Vec<Wanted>,
    /// The choice behind the operation in flight, and whether that operation
    /// is the end of a session.
    flying: Option<(RequestId, Choice, bool)>,
    /// Never send the same value twice for one click.
    sent: Option<Setting>,
    /// The session stopped for this choice, to be started again with it.
    session: Option<Plan>,
    /// The worker's session list can still show a session that has stopped.
    stopped: bool,
    /// A restarted session, and when the worker answered the request.
    started: Option<(Plan, Choice, Option<Instant>)>,
    /// What to say if the stopped session does not run again.
    ended: Option<&'static str>,
}
impl Edits {
    fn push(&mut self, choice: Choice, code: u8) {
        let wanted = Wanted { choice, code };
        if wanted.choice.row() == 0 {
            // Speeds and levels belong to the mode they were chosen in.
            self.queue.clear();
        }
        let row = wanted.choice.row();
        if let Some(i) = self.queue.iter().position(|w| w.choice.row() == row) {
            self.queue[i] = wanted;
            if i == 0 {
                self.sent = None;
            }
        } else {
            self.queue.push(wanted);
        }
        if self.queue.len() == 1 {
            self.sent = None;
        }
    }
    fn pop(&mut self) {
        if !self.queue.is_empty() {
            self.queue.remove(0);
        }
        self.sent = None;
        self.session = None;
    }
}

struct Watch {
    seen: Instant,
    checked: Option<Instant>,
    misses: u32,
    source: Option<Source>,
}
impl Watch {
    /// Whether the page should read the laptop now. `read` is the end of the
    /// last read and `ok` whether this page could use it.
    fn due(
        &mut self,
        now: Instant,
        opened: bool,
        read: Option<Instant>,
        ok: bool,
        source: Option<Source>,
    ) -> bool {
        let old = std::mem::replace(&mut self.seen, now);
        let Some(read) = read else { return true };
        if self.checked != Some(read) {
            self.checked = Some(read);
            self.misses = if ok { 0 } else { self.misses + 1 };
        }
        let age = now.saturating_duration_since(read);
        let reopened = opened || now.saturating_duration_since(old) > Duration::from_secs(3);
        let moved = self.source.is_some() && source.is_some() && self.source != source;
        let wait = if ok {
            EVERY
        } else {
            (RETRY * 2u32.pow(self.misses.saturating_sub(1).min(4))).min(LONGEST)
        };
        moved || reopened && age > Duration::from_secs(3) || age >= wait
    }
}

struct Notice {
    pid: u16,
    page: &'static str,
    text: String,
    since: Instant,
    /// The laptop was read again, or its power source changed.
    outdated: bool,
}
/// A screen choice on its way. It has an ID once it has been sent.
struct ScreenEdit {
    pid: u16,
    action: screen::Action,
    id: Option<RequestId>,
}

#[derive(Default)]
pub(super) struct State {
    edits: Option<Edits>,
    notice: Option<Notice>,
    /// A session that a click on Curve started. Another choice ends it.
    curve: Option<u16>,
    watches: BTreeMap<(u16, &'static str), Watch>,
    /// The background read in flight. It never blocks another control.
    pub glance: Option<RequestId>,
    glanced: Option<Instant>,
    /// The end of the last background read of each page.
    pub reads: BTreeMap<&'static str, Instant>,
    screen: Option<ScreenEdit>,
}
impl State {
    /// The choices that are not confirmed yet.
    pub fn waiting(&self, pid: u16, battery: bool) -> Vec<Choice> {
        self.edits
            .iter()
            .filter(|e| e.pid == pid && e.battery == battery)
            .flat_map(|e| e.queue.iter().map(|w| w.choice.clone()))
            .collect()
    }
    pub fn glancing(&self) -> bool {
        self.glance.is_some() && self.glanced.is_some_and(|at| at.elapsed() < LOST)
    }
    /// Why the last choice on this page did not take effect.
    pub fn notice(&self, pid: u16, page: &str) -> Option<&str> {
        self.notice
            .as_ref()
            .filter(|n| n.pid == pid && n.page == page)
            .filter(|n| !n.outdated || n.since.elapsed() < READABLE)
            .map(|n| n.text.as_str())
    }
    pub fn outdate_notice(&mut self) {
        if let Some(n) = &mut self.notice {
            n.outdated = true;
        }
    }
    fn say(&mut self, pid: u16, page: &'static str, text: String) {
        self.notice = Some(Notice {
            pid,
            page,
            text,
            since: Instant::now(),
            outdated: false,
        });
    }
    /// The screen choice that waits or is being applied.
    pub fn screen(&self, pid: u16) -> Option<(screen::Action, bool)> {
        self.screen
            .as_ref()
            .filter(|e| e.pid == pid)
            .map(|e| (e.action, e.id.is_some()))
    }
    pub fn choose_screen(&mut self, pid: u16, action: screen::Action) {
        self.notice = None;
        self.screen = Some(ScreenEdit {
            pid,
            action,
            id: None,
        });
    }
    /// Another device was opened.
    pub fn leave(&mut self) {
        // A session that stopped for a choice would end unnoticed. Keep that
        // for `drive_laptop` to report, unless its restart is on the way.
        let unsaid = |e: &Edits| e.ended.is_some() && e.started.is_none();
        if !self.edits.as_ref().is_some_and(unsaid) {
            self.edits = None;
        }
        self.notice = None;
        self.screen = None;
        self.glance = None;
        self.reads.clear();
    }
    pub fn follow_requested(&mut self) {
        self.curve = None;
        self.notice = None;
    }
    #[cfg(test)]
    pub fn age_notice(&mut self) {
        if let Some(n) = &mut self.notice {
            n.since = Instant::now().checked_sub(READABLE).unwrap();
        }
    }
}

/// The cause without the worker's general introduction.
fn cause(message: &str) -> &str {
    [
        "Change could not be verified. Read the device again: ",
        "Unconfirmed Performance Mode edit: ",
        "Check the current performance settings. ",
    ]
    .iter()
    .find_map(|intro| message.strip_prefix(intro))
    .unwrap_or(message)
}

impl App {
    /// Nothing is in the way of a new session.
    pub(super) fn laptop_free(&self, pid: u16) -> bool {
        self.pending.is_none() && !self.hardware.pending_read(pid)
    }

    /// Read the laptop again while its page is open. Call once per frame.
    pub(super) fn keep_fresh(
        &mut self,
        ui: &Ui,
        pid: u16,
        page: &'static str,
        source: Option<Source>,
        ok: bool,
    ) {
        let now = Instant::now();
        ui.ctx().request_repaint_after(Duration::from_secs(1));
        if ok && self.hardware.read_at.is_none() {
            self.hardware.read_at = Some(now);
        }
        let state = &mut self.hardware.laptop;
        let read = self.hardware.read_at.max(state.reads.get(page).copied());
        let opened = !state.watches.contains_key(&(pid, page));
        let watch = state.watches.entry((pid, page)).or_insert(Watch {
            seen: now,
            checked: None,
            misses: 0,
            source,
        });
        let due = watch.due(now, opened, read, ok, source);
        let moved = source.is_some() && watch.source.is_some() && watch.source != source;
        if !due {
            watch.source = source.or(watch.source);
            return;
        }
        if moved {
            state.outdate_notice();
        }
        if self.pending.is_some()
            || self.hardware.pending_read(pid)
            || self.hardware.laptop.glancing()
            || self.hardware.laptop.edits.is_some()
            || self.hardware.laptop.screen.is_some()
            || self.playback.get(&pid).is_some_and(|s| s.blocks_inspect())
        {
            return;
        }
        if let Some(watch) = self.hardware.laptop.watches.get_mut(&(pid, page)) {
            watch.source = source.or(watch.source);
        }
        self.glance(pid, page);
    }

    /// A short read for an open page. It is not a pending operation, so a
    /// click on another control is sent as usual and waits in the worker.
    fn glance(&mut self, pid: u16, page: &'static str) {
        let job = if page == DISPLAY {
            Job::GlanceScreen(pid)
        } else {
            Job::Glance(pid)
        };
        if let Ok(id) = self.submit(job) {
            self.hardware.laptop.glance = Some(id);
            self.hardware.laptop.glanced = Some(Instant::now());
        }
    }
    pub(super) fn laptop_glanced(
        &mut self,
        pid: u16,
        full: bool,
        result: Result<crate::catalog::Readings, String>,
    ) {
        if self.hardware.selected != Some(pid) {
            return;
        }
        let state = &mut self.hardware.laptop;
        state.reads.insert(PERFORMANCE, Instant::now());
        state.outdate_notice();
        match result {
            // A failed full read has emptied the page in the meantime.
            Ok(_) if !full && self.hardware.readings.is_empty() => {
                self.hardware.queue_read(pid);
            }
            Ok(rows) => {
                if full {
                    // Leave the outcome of the last action in place.
                    let message = std::mem::take(&mut self.hardware.message);
                    let known = !self.hardware.readings.is_empty();
                    self.hardware.received(pid, Ok(rows));
                    if known {
                        self.hardware.message = message;
                    }
                } else {
                    self.hardware.refreshed(rows);
                }
            }
            Err(e) if self.hardware.readings.is_empty() => self.hardware.message = e,
            Err(e) => {
                let rows = [Control::PerformanceMode, Control::SystemFans];
                self.hardware
                    .refreshed(rows.map(|c| (c, Err(e.clone()))).into());
            }
        }
    }

    /// Settle a screen choice. Returns the state the page should show, or
    /// nothing if the last one still stands.
    pub(super) fn screen_reported(
        &mut self,
        pid: u16,
        value: Result<Box<screen::View>, String>,
        completed: bool,
        glanced: bool,
    ) -> Option<Result<Box<screen::View>, String>> {
        let state = &mut self.hardware.laptop;
        if glanced {
            state.reads.insert(DISPLAY, Instant::now());
            state.outdate_notice();
        }
        let edit = completed
            .then(|| state.screen.take_if(|e| e.pid == pid && e.id.is_some()))
            .flatten();
        let Some(edit) = edit else {
            return Some(value);
        };
        let reason = match &value {
            Err(e) => notice(e),
            Ok(v) if matches!(edit.action, screen::Action::Try(n) if n != v.panel.rate) => {
                tr("The laptop still reports the old setting.").into()
            }
            Ok(_) => return Some(value),
        };
        let text = trf!("That change didn’t go through. {0}", reason);
        state.say(pid, DISPLAY, text);
        if value.is_err() && self.hardware.selected == Some(pid) {
            // Show the last known state again and check it at once.
            self.hardware.message.clear();
            self.glance(pid, DISPLAY);
            return None;
        }
        Some(value)
    }
    /// Send a waiting screen choice as soon as nothing else is in flight.
    fn drive_screen(&mut self) {
        let Some(edit) = self.hardware.laptop.screen.as_ref() else {
            return;
        };
        let (pid, action) = (edit.pid, edit.action);
        if self.hardware.selected != Some(pid) || !self.hardware.connected.contains(&pid) {
            self.hardware.laptop.screen = None;
            return;
        }
        if self.pending.is_some()
            || self.confirmation.is_some()
            || self.hardware.laptop.glancing()
            || self.hardware.recalled()
        {
            return;
        }
        let before = match &self.hardware.screen {
            Some(Ok(v)) if v.pid == pid && edit.id.is_none() => (**v).clone(),
            other => {
                let reason = match other {
                    Some(Err(e)) => notice(e),
                    _ => tr("The laptop still reports the old setting.").into(),
                };
                let text = trf!("That change didn’t go through. {0}", reason);
                self.hardware.laptop.screen = None;
                self.hardware.laptop.say(pid, DISPLAY, text);
                return;
            }
        };
        if matches!(action, screen::Action::Try(n) if n == before.panel.rate) {
            self.hardware.laptop.screen = None;
            return;
        }
        self.send(Job::Screen(Box::new(screen::Request { before, action })));
        self.hardware.laptop.screen = self.pending.map(|id| ScreenEdit {
            pid,
            action,
            id: Some(id),
        });
    }

    fn laptop_profile(&self, pid: u16) -> String {
        crate::catalog::PRODUCTS
            .get(&pid)
            .and_then(|p| self.library.products.get(&p.model))
            .map_or("Default", |s| s.selected.as_str())
            .to_owned()
    }

    /// A click on a live strip. `live` is what the strip showed.
    pub(super) fn choose_performance(&mut self, live: Setting, choice: Choice) {
        let pid = live.pid();
        let profile = self.laptop_profile(pid);
        let state = &mut self.hardware.laptop;
        state.notice = None;
        let mut edits = state
            .edits
            .take()
            .filter(|e| e.pid == pid && e.battery == live.battery && e.profile == profile)
            .unwrap_or(Edits {
                pid,
                battery: live.battery,
                profile,
                queue: vec![],
                flying: None,
                sent: None,
                session: None,
                stopped: false,
                started: None,
                ended: None,
            });
        edits.push(choice, live.code);
        state.edits = Some(edits);
        self.drive_laptop();
    }

    /// Send the next change of a waiting choice. Runs every frame, so that a
    /// choice is finished even when the user opens another tab of the laptop.
    pub(super) fn drive_laptop(&mut self) {
        self.drive_screen();
        let Some(mut edits) = self.hardware.laptop.edits.take() else {
            return;
        };
        let pid = edits.pid;
        if self.stopped
            || self.hardware.selected != Some(pid)
            || !self.hardware.connected.contains(&pid)
            || self.catalog_preview(pid)
            || self.laptop_profile(pid) != edits.profile
        {
            if self.hardware.selected != Some(pid)
                && let Some(ended) = edits.ended
                && let Some(p) = crate::catalog::PRODUCTS.get(&pid)
            {
                self.msg = format!("{} · {ended}", p.name);
                return;
            }
            self.session_ended(pid, edits.ended);
            return;
        }
        if self.pending.is_some()
            || self.confirmation.is_some()
            || self.hardware.laptop.glancing()
            || self.hardware.recalled()
        {
            self.hardware.laptop.edits = Some(edits);
            return;
        }
        edits.flying = None;
        if let Some((plan, choice, at)) = edits.started.take() {
            let running = self
                .hardware
                .fan_rules
                .get(&pid)
                .is_some_and(|s| s.plan == plan);
            // A slow start can take longer than this. Count from its reply.
            let at = at.unwrap_or_else(Instant::now);
            if !running && at.elapsed() < STARTING {
                edits.started = Some((plan, choice, Some(at)));
                self.hardware.laptop.edits = Some(edits);
                return;
            }
            edits.stopped = false;
            if running {
                edits.ended = None;
            }
            if edits.queue.first().is_some_and(|w| w.choice == choice) {
                if running {
                    if let Some(live) = self.performance_reading() {
                        self.save_performance(live, &edits, &choice);
                    }
                } else {
                    self.performance_refused(
                        pid,
                        edits.ended.take(),
                        tr("The laptop still reports the old setting."),
                    );
                }
                edits.pop();
            }
        }
        while let Some(front) = edits.queue.first() {
            let (choice, code) = (front.choice.clone(), front.code);
            let session = self
                .hardware
                .fan_rules
                .get(&pid)
                .filter(|_| !edits.stopped)
                .cloned();
            if let Some(Status { plan, .. }) = session {
                // A fan session owns the controller. It restores automatic
                // fans before anything else may change them.
                let own = self.hardware.laptop.curve == Some(pid);
                let again = match choice {
                    Choice::Max => false,
                    Choice::Level(..) | Choice::Curve(_) => true,
                    _ => !own,
                };
                edits.session = again.then_some(plan);
                edits.stopped = true;
                edits.ended = match (own, again) {
                    (true, false) => None,
                    (true, true) => Some(tr("The fan curve has stopped.")),
                    _ => Some(tr("Following power changes has stopped.")),
                };
                let stop = Job::Cooling(Box::new(Request {
                    pid,
                    profile: edits.profile.clone(),
                    plan: None,
                }));
                self.fly(edits, choice, true, stop);
                return;
            }
            let Some(live) = self.performance_reading() else {
                // A failed change is followed by a fresh read. Wait for it.
                if self.hardware.pending_read(pid) {
                    self.hardware.laptop.edits = Some(edits);
                } else {
                    self.session_ended(pid, edits.ended);
                }
                return;
            };
            if live.battery != edits.battery {
                self.session_ended(pid, edits.ended);
                return;
            }
            let saved = self.saved_performance(pid, Some(live));
            let next = step(&choice, code, live, &saved);
            let sessions = matches!(choice, Choice::Curve(_)) || edits.session.is_some();
            if sessions && !matches!(next, Step::Refused(_)) {
                let max_off = Some(live).filter(|v| v.max_fan_on());
                if let Some(off) = max_off.and_then(Setting::stop_max_fan) {
                    if edits.sent == Some(off) {
                        self.performance_refused(
                            pid,
                            edits.ended.take(),
                            tr("The laptop still reports the old setting."),
                        );
                        edits.pop();
                        continue;
                    }
                    edits.sent = Some(off);
                    self.fly(edits, choice, false, change(live, off));
                    return;
                }
                let mut plan = saved.clone();
                let base = edits
                    .session
                    .clone()
                    .unwrap_or_else(|| reported(&saved, live, false));
                plan.at(live.battery).clone_from(base.bank(live.battery));
                choice.record(plan.at(live.battery), live);
                if let Some(reason) = plan
                    .validate_follow(pid)
                    .err()
                    .map(|e| notice(e.to_string()))
                    .or_else(|| refusal(live, &choice))
                {
                    self.performance_refused(pid, edits.ended.take(), reason);
                    edits.pop();
                    continue;
                }
                if edits.session.is_none() {
                    self.hardware.laptop.curve = Some(pid);
                }
                edits.started = Some((plan.clone(), choice.clone(), None));
                let start = Job::Cooling(Box::new(Request {
                    pid,
                    profile: edits.profile.clone(),
                    plan: Some((Policy::Follow(plan), live)),
                }));
                self.fly(edits, choice, false, start);
                return;
            }
            match next {
                Step::Change(next) if edits.sent == Some(next) => {
                    self.performance_refused(
                        pid,
                        edits.ended.take(),
                        tr("The laptop still reports the old setting."),
                    );
                    edits.pop();
                }
                Step::Change(next) => {
                    edits.sent = Some(next);
                    self.fly(edits, choice, false, change(live, next));
                    return;
                }
                Step::Done => {
                    self.save_performance(live, &edits, &choice);
                    // Max fan cannot run together with a session.
                    self.session_ended(pid, edits.ended.take());
                    edits.pop();
                }
                Step::Partly(reason) => {
                    self.save_performance(live, &edits, &choice);
                    self.hardware.laptop.say(pid, PERFORMANCE, reason);
                    edits.pop();
                }
                Step::Refused(reason) => {
                    self.performance_refused(pid, edits.ended.take(), reason);
                    edits.pop();
                }
            }
        }
    }

    fn session_ended(&mut self, pid: u16, ended: Option<&'static str>) {
        if let Some(text) = ended {
            self.hardware.laptop.say(pid, PERFORMANCE, text.into());
        }
    }

    fn fly(&mut self, mut edits: Edits, choice: Choice, stop: bool, job: Job) {
        self.send(job);
        // `send` explains a request that it did not accept.
        if let Some(id) = self.pending {
            edits.flying = Some((id, choice, stop));
            self.hardware.laptop.edits = Some(edits);
        }
    }

    fn performance_reading(&self) -> Option<Setting> {
        self.hardware.readings.iter().find_map(|(_, v, _)| match v {
            Ok(Value::PerformanceMode(s)) => Some(*s),
            _ => None,
        })
    }
    fn saved_performance(&self, pid: u16, live: Option<Setting>) -> Plan {
        let prefs = crate::catalog::PRODUCTS
            .get(&pid)
            .and_then(|p| self.library.products.get(&p.model))
            .and_then(|set| set.preferences.get(&set.selected));
        saved_plan(pid, live, |k| prefs.and_then(|p| p.get(k)))
    }
    /// Remember a confirmed choice for this mode and power source.
    fn save_performance(&mut self, live: Setting, edits: &Edits, choice: &Choice) {
        let Some(p) = crate::catalog::PRODUCTS.get(&edits.pid) else {
            return;
        };
        let mut plan = self.saved_performance(edits.pid, Some(live));
        choice.record(plan.at(edits.battery), live);
        if *choice == Choice::Max || plan.validate(edits.pid).is_err() {
            return;
        }
        let mut next = self.library.clone();
        let set = next.products.entry(p.model).or_default();
        let name = set.selected.clone();
        set.preferences
            .entry(name)
            .or_default()
            .insert(profile::key(), Preference::Cooling(Box::new(plan)));
        if next != self.library {
            self.update_library(next);
        }
    }
    fn performance_refused(
        &mut self,
        pid: u16,
        ended: Option<&'static str>,
        reason: impl AsRef<str>,
    ) {
        let mut text = trf!("That change didn’t go through. {0}", reason.as_ref());
        if let Some(ended) = ended {
            if !text.ends_with(['.', '。']) {
                text.push('.');
            }
            text.push(' ');
            text.push_str(ended);
        }
        self.hardware.laptop.say(pid, PERFORMANCE, text);
    }

    /// The worker refused or could not confirm a change. Its reply already
    /// carries a fresh reading, unless the laptop did not answer at all.
    pub(super) fn performance_failed(&mut self, id: Option<RequestId>, message: &str) {
        let live = self.performance_reading();
        let Some(edits) = self.hardware.laptop.edits.as_mut() else {
            return;
        };
        let Some((_, choice, stop)) = edits.flying.take_if(|(sent, ..)| Some(*sent) == id) else {
            return;
        };
        let pid = edits.pid;
        if edits.started.take().is_some() || stop {
            edits.stopped = false;
        }
        if stop && self.hardware.fan_rules.contains_key(&pid) {
            // The session did not stop, so there is nothing to report.
            edits.ended = None;
        }
        edits.session = None;
        edits.sent = None;
        self.hardware.message.clear();
        // A newer choice for the same row still has its turn.
        if edits.queue.first().is_some_and(|w| w.choice == choice) {
            edits.pop();
            let ended = edits.ended.take();
            let battery = edits.battery;
            if live.is_some_and(|v| v.battery == battery && reached(v, &choice)) {
                // Only the confirmation was lost. The marker is right, but
                // this read does not count as one, so nothing is saved.
                self.session_ended(pid, ended);
            } else {
                self.performance_refused(pid, ended, notice(cause(message)));
            }
        }
        if self.performance_reading().is_none() {
            self.hardware.queue_read(pid);
        }
    }
}

fn change(previous: Setting, next: Setting) -> Job {
    Job::Change(Change {
        pid: previous.pid(),
        control: Control::PerformanceMode,
        previous: Value::PerformanceMode(previous),
        next: Value::PerformanceMode(next),
    })
}

#[test]
fn an_open_page_reads_again_at_a_modest_pace() {
    let start = Instant::now() + Duration::from_secs(600);
    let at = |s| start + Duration::from_secs(s);
    let plugged = Some(Source::Plugged);
    let mut w = Watch {
        seen: start,
        checked: None,
        misses: 0,
        source: plugged,
    };
    // Never read, and then read before the page was opened.
    assert!(w.due(start, true, None, false, plugged));
    assert!(w.due(at(5), true, Some(start), true, plugged));
    for s in 11..25 {
        assert!(!w.due(at(s), false, Some(at(10)), true, plugged), "{s}");
    }
    assert!(w.due(at(25), false, Some(at(10)), true, plugged));
    // The page was hidden for a while.
    assert!(w.due(at(32), false, Some(at(25)), true, plugged));
    assert!(w.due(at(33), false, Some(at(33)), true, Some(Source::Battery)));
    assert!(!w.due(at(34), false, Some(at(33)), true, None));
    // Failures slow down instead of adding traffic.
    let mut read = 35;
    for wait in [5, 10, 20, 40, 60, 60] {
        // The page stays open, so keep it seen.
        for s in 0..wait {
            assert!(!w.due(at(read + s), false, Some(at(read)), false, None));
        }
        assert!(w.due(at(read + wait), false, Some(at(read)), false, None));
        read += wait;
    }
}
