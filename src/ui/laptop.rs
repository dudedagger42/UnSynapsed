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
/// A session reports its state shortly after it starts.
const STARTING: Duration = Duration::from_secs(2);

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
                let mut pair = starting_levels(tune.levels, live.levels);
                if let Some(now) = live.levels.filter(|v| v.iter().all(|n| *n <= 2)) {
                    pair = now;
                }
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
/// other. Boost cannot be saved, and High is the closest level that can.
pub(super) fn starting_levels(saved: Option<[u8; 2]>, live: Option<[u8; 2]>) -> [u8; 2] {
    saved.unwrap_or_else(|| {
        live.map_or([1, 1], |pair| {
            pair.map(|n| match n {
                0..=2 => n,
                3 => 2,
                _ => 1,
            })
        })
    })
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

/// Boost is set outside UnSynapsed. There is no verified way back from it.
pub(super) fn boost(live: Setting) -> Option<String> {
    let kinds = live
        .levels
        .into_iter()
        .flatten()
        .zip(["CPU", "GPU"])
        .filter(|(n, _)| *n > 2)
        .map(|(_, kind)| kind)
        .collect::<Vec<_>>();
    match kinds.as_slice() {
        [] => None,
        [kind] => Some(trf!(
            "{0} is in Boost. Levels can’t be changed here while Boost is on.",
            kind
        )),
        _ => Some(
            tr("CPU and GPU are in Boost. Levels can’t be changed here while Boost is on.").into(),
        ),
    }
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
            "Couldn’t check Max fan, so mode and fan changes are blocked. Select Refresh to try again.",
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
            if let Some(reason) = boost(live) {
                return Some(reason);
            }
            let Some(pair) = next.levels.as_mut() else {
                return Some(tr("Couldn’t read CPU and GPU levels.").into());
            };
            pair[*i] = *level;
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
                    Err(_) if boost(live).is_some() => Step::Done,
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

/// The saved plan, or one made from older settings and the laptop.
pub(super) fn saved_plan<'a>(
    pid: u16,
    live: Option<Setting>,
    get: impl Fn(&str) -> Option<&'a Preference>,
) -> Plan {
    if let Some(Preference::Cooling(plan)) = get(&profile::key())
        && plan.validate(pid).is_ok()
    {
        return (**plan).clone();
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
        tune.levels = live.levels.filter(|pair| pair.iter().all(|n| *n <= 2));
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
    /// The choice behind the operation in flight.
    flying: Option<(RequestId, Choice)>,
    /// Never send the same value twice for one click.
    sent: Option<Setting>,
    /// The session stopped for this choice, to be started again with it.
    session: Option<Plan>,
    /// The worker's session list can still show a session that has stopped.
    stopped: bool,
    started: Option<(Plan, Choice, Instant)>,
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

#[derive(Default)]
pub(super) struct State {
    edits: Option<Edits>,
    notice: Option<(u16, String)>,
    /// A session that a click on Curve started. Another choice ends it.
    curve: Option<u16>,
    watches: BTreeMap<(u16, &'static str), Watch>,
    /// A screen choice made while the page was being read.
    pub screen: Option<(u16, screen::Action, Instant)>,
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
    /// Why the last choice did not take effect.
    pub fn notice(&self, pid: u16) -> Option<&str> {
        self.notice
            .as_ref()
            .filter(|(id, _)| *id == pid)
            .map(|(_, text)| text.as_str())
    }
    /// Another device was opened.
    pub fn leave(&mut self) {
        self.edits = None;
        self.notice = None;
        self.screen = None;
    }
    pub fn follow_requested(&mut self) {
        self.curve = None;
        self.notice = None;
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
    /// Nothing is in the way of a new request, or only a background read.
    pub(super) fn laptop_free(&self, pid: u16) -> bool {
        self.hardware.quiet
            || self.pending.is_none()
                && (self.hardware.quiet_next || !self.hardware.pending_read(pid))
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
        let read = self.hardware.read_at;
        let watches = &mut self.hardware.laptop.watches;
        let opened = !watches.contains_key(&(pid, page));
        let watch = watches.entry((pid, page)).or_insert(Watch {
            seen: now,
            checked: None,
            misses: 0,
            source,
        });
        let due = watch.due(now, opened, read, ok, source);
        if !due {
            watch.source = source.or(watch.source);
            return;
        }
        if self.pending.is_some()
            || self.hardware.pending_read(pid)
            || self.hardware.laptop.edits.is_some()
            || self.playback.get(&pid).is_some_and(|s| s.blocks_inspect())
        {
            return;
        }
        if let Some(watch) = self.hardware.laptop.watches.get_mut(&(pid, page)) {
            watch.source = source.or(watch.source);
        }
        self.hardware.queue_quiet_read(pid);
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
            });
        edits.push(choice, live.code);
        state.edits = Some(edits);
        self.drive_laptop();
    }

    /// Send the next change of a waiting choice. Runs every frame, so that a
    /// choice is finished even when the user opens another tab of the laptop.
    pub(super) fn drive_laptop(&mut self) {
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
            return;
        }
        if self.pending.is_some() || self.confirmation.is_some() || self.hardware.recalled() {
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
            if !running && at.elapsed() < STARTING {
                edits.started = Some((plan, choice, at));
                self.hardware.laptop.edits = Some(edits);
                return;
            }
            edits.stopped = false;
            if edits.queue.first().is_some_and(|w| w.choice == choice) {
                if running {
                    if let Some(live) = self.performance_reading() {
                        self.save_performance(live, &edits, &choice);
                    }
                } else {
                    self.performance_refused(pid, tr("The laptop still reports the old setting."));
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
                let stop = Job::Cooling(Box::new(Request {
                    pid,
                    profile: edits.profile.clone(),
                    plan: None,
                }));
                self.fly(edits, choice, stop);
                return;
            }
            let Some(live) = self.performance_reading() else {
                // A failed change is followed by a fresh read. Wait for it.
                if self.hardware.pending_read(pid) {
                    self.hardware.laptop.edits = Some(edits);
                }
                return;
            };
            if live.battery != edits.battery {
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
                            tr("The laptop still reports the old setting."),
                        );
                        edits.pop();
                        continue;
                    }
                    edits.sent = Some(off);
                    self.fly(edits, choice, change(live, off));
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
                    .validate(pid)
                    .err()
                    .map(|e| notice(e.to_string()))
                    .or_else(|| refusal(live, &choice))
                {
                    self.performance_refused(pid, reason);
                    edits.pop();
                    continue;
                }
                if edits.session.is_none() {
                    self.hardware.laptop.curve = Some(pid);
                }
                edits.started = Some((plan.clone(), choice.clone(), Instant::now()));
                let start = Job::Cooling(Box::new(Request {
                    pid,
                    profile: edits.profile.clone(),
                    plan: Some((Policy::Follow(plan), live)),
                }));
                self.fly(edits, choice, start);
                return;
            }
            match next {
                Step::Change(next) if edits.sent == Some(next) => {
                    self.performance_refused(pid, tr("The laptop still reports the old setting."));
                    edits.pop();
                }
                Step::Change(next) => {
                    edits.sent = Some(next);
                    self.fly(edits, choice, change(live, next));
                    return;
                }
                Step::Done => {
                    self.save_performance(live, &edits, &choice);
                    edits.pop();
                }
                Step::Partly(reason) => {
                    self.save_performance(live, &edits, &choice);
                    self.hardware.laptop.notice = Some((pid, reason));
                    edits.pop();
                }
                Step::Refused(reason) => {
                    self.performance_refused(pid, reason);
                    edits.pop();
                }
            }
        }
    }

    fn fly(&mut self, mut edits: Edits, choice: Choice, job: Job) {
        self.send(job);
        // `send` explains a request that it did not accept.
        if let Some(id) = self.pending {
            edits.flying = Some((id, choice));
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
    fn performance_refused(&mut self, pid: u16, reason: impl AsRef<str>) {
        let text = trf!("That change didn’t go through. {0}", reason.as_ref());
        self.hardware.laptop.notice = Some((pid, text));
    }

    /// The worker refused or could not confirm a change. Its reply already
    /// carries a fresh reading, unless the laptop did not answer at all.
    pub(super) fn performance_failed(&mut self, id: Option<RequestId>, message: &str) {
        let Some(edits) = self.hardware.laptop.edits.as_mut() else {
            return;
        };
        let Some((_, choice)) = edits.flying.take_if(|(sent, _)| Some(*sent) == id) else {
            return;
        };
        let pid = edits.pid;
        if edits.started.take().is_some() {
            edits.stopped = false;
        }
        edits.session = None;
        edits.sent = None;
        // A newer choice for the same row still has its turn.
        if edits.queue.first().is_some_and(|w| w.choice == choice) {
            edits.pop();
            self.performance_refused(pid, notice(cause(message)));
            self.hardware.message.clear();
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
