//! Performance presets are per source. A click edits only its own
//! property. Applying the two complete banks is always a reviewed action.
//! Filled controls show the laptop, outlined ones a saved choice that is not
//! in use. One line under them says what is left to do.
use super::*;
use crate::catalog::{
    Change, Control, Value,
    system::{
        banks::Source,
        cooling::{
            self, Limits, Mode, Setting, hyperboost,
            profile::{self, Control as Fan, Plan, Tuning},
            session::{Policy, Request, Status},
        },
    },
};
pub(super) mod graph;

pub(super) fn panel(pid: u16, title: &str) -> bool {
    title == "Performance Modes" && !cooling::modes(pid).is_empty()
        || title == "Fan Control" && profile::graph(pid)
}
/// The two levels are saved as a pair. Fill a pair that was never saved from
/// the laptop, so an edit to one side cannot save a made-up value for the
/// other. Boost cannot be saved, and High is the closest level that can.
fn starting_levels(saved: Option<[u8; 2]>, live: Option<[u8; 2]>) -> [u8; 2] {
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
/// Why this mode or power source has no manual fan speed.
fn automatic_only(pid: u16, m: &Mode, battery: bool) -> Option<String> {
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
enum Reading {
    Offline,
    Busy,
    Stale,
    Failed(String),
    Unread,
    Ready(Setting),
}
/// Everything the card shows, so that the wording can be tested on its own.
struct View<'a> {
    pid: u16,
    /// Performance Modes. Otherwise the separate Fan Control card.
    full: bool,
    battery: bool,
    profile: &'a str,
    plan: &'a Plan,
    reading: Reading,
    following: Option<&'a Status>,
}
impl View<'_> {
    fn fans(&self) -> bool {
        !self.full || !profile::graph(self.pid)
    }
}
enum Action {
    Review(Setting),
    Stop,
}
struct Note {
    text: String,
    action: Option<(&'static str, Action)>,
}
impl From<String> for Note {
    fn from(text: String) -> Self {
        Self { text, action: None }
    }
}
impl From<&str> for Note {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

/// The one line under the controls. The first state that applies wins.
fn note(view: &View) -> Option<Note> {
    let View {
        pid, full, battery, ..
    } = *view;
    if let Some(s) = view.following {
        if !full {
            return Some(
                tr("Stop following power changes in Performance Modes to change the fans.").into(),
            );
        }
        let text = if s.profile != view.profile || s.plan != *view.plan {
            trf!(
                "Following power changes with “{0}”. Stop, then start again to use your changes.",
                s.profile
            )
        } else {
            trf!("Following power changes with “{0}”.", s.profile)
        };
        return Some(Note {
            text,
            action: Some((tr("Stop following"), Action::Stop)),
        });
    }
    let live = match &view.reading {
        Reading::Ready(v) => *v,
        Reading::Offline => return Some(tr("Changes are saved for next time.").into()),
        Reading::Busy => return Some(tr("Reading the laptop…").into()),
        Reading::Stale => return Some(tr("Power source changed. Reading again.").into()),
        Reading::Failed(e) => return Some(trf!("Couldn’t read the laptop. {0}", notice(e)).into()),
        Reading::Unread => return Some(tr("Not read yet. Select Refresh.").into()),
    };
    if live.battery != battery {
        let mut text = if battery {
            tr("Saved for when you’re on battery.")
        } else {
            tr("Saved for when you’re plugged in.")
        }
        .to_owned();
        if live.max_fan_on() {
            text.push(' ');
            text.push_str(tr("Max fan is on."));
        }
        return Some(text.into());
    }
    if live.name() == "HyperBoost" {
        return Some(tr("HyperBoost is controlled by the cooling pad.").into());
    }
    let bank = view.plan.bank(battery);
    let tune = bank.tuning();
    let mode = bank.definition(pid, battery).ok()?;
    let active = mode.code(battery) == live.code;
    let next = view.plan.next_change(live);
    let review = match &next {
        Ok(Some(next)) => {
            let speed = next.fixed() != live.fixed() || next.target() != live.target();
            let (label, text) = if next.code != live.code {
                let mut text = trf!("{0} is saved but not on yet.", tr(mode.name));
                if tune.control == Fan::Fixed {
                    text.push(' ');
                    text.push_str(tr("Review the fan speed after that."));
                }
                ("Review performance mode", text)
            } else if speed {
                (
                    "Review fan speed",
                    next.target().map_or_else(
                        || tr("Automatic fans are saved but not on yet.").into(),
                        |n| trf!("{0} RPM is saved but not on yet.", u16::from(n) * 100),
                    ),
                )
            } else {
                let changed = next.levels.zip(live.levels).and_then(|(new, old)| {
                    let i = (0..2).find(|&i| new[i] != old[i])?;
                    Some(format!(
                        "{} {}",
                        ["CPU", "GPU"][i],
                        tr(cooling::level_name(new[i]))
                    ))
                });
                (
                    "Review CPU or GPU preset",
                    trf!("{0} is saved but not on yet.", changed.unwrap_or_default()),
                )
            };
            // A laptop with a separate fan card reviews speeds there.
            let elsewhere = profile::graph(pid) && speed && active;
            (full != elsewhere).then_some(Note {
                text,
                action: Some((label, Action::Review(*next))),
            })
        }
        _ => None,
    };
    // Max fan blocks the mode and speed. A level can still be reviewed.
    if live.fan_warning().is_some() {
        let text = if live.stop_max_fan().is_some() {
            tr("Max fan is on. Choose Auto to turn it off.")
        } else if live.max_fan_on() {
            tr("Max fan is on. To turn it off, use Custom mode with the recommended power adapter.")
        } else {
            tr(
                "Couldn’t check Max fan, so mode and fan changes are blocked. Select Refresh to try again.",
            )
        };
        return Some(Note {
            text: text.into(),
            action: review.and_then(|n| n.action),
        });
    }
    if let Some(reason) = live.adapter_warning() {
        return Some(Note {
            text: format!(
                "{}. {}",
                notice(reason),
                tr("Only Balanced with automatic fans is available.")
            ),
            action: review.and_then(|n| n.action),
        });
    }
    if review.is_some() {
        return review;
    }
    if !full && !active {
        return Some(trf!("Turn on {0} in Performance Modes first.", tr(mode.name)).into());
    }
    if let Err(e) = next {
        let speed = tune.fixed.map(|n| (n / 100) as u8);
        let fan = tune.control == Fan::Fixed && live.target() != speed;
        if fan && view.fans() {
            return Some(if live.limits.is_none() {
                tr("Couldn’t read fan limits. Only Auto is available.").into()
            } else {
                notice(e.to_string()).into()
            });
        }
        if !fan && full {
            let boost = live
                .levels
                .into_iter()
                .flatten()
                .zip(["CPU", "GPU"])
                .filter(|(n, _)| *n == 3)
                .map(|(_, kind)| kind)
                .collect::<Vec<_>>();
            return Some(match (boost.as_slice(), live.levels) {
                ([], None) => tr("Couldn’t read CPU and GPU levels.").into(),
                ([], _) => notice(e.to_string()).into(),
                ([kind], _) => trf!(
                    "{0} is in Boost. Levels can’t be changed here while Boost is on.",
                    kind
                )
                .into(),
                _ => {
                    tr("CPU and GPU are in Boost. Levels can’t be changed here while Boost is on.")
                        .into()
                }
            });
        }
    }
    if active && !battery {
        if full && mode.levels && live.levels.is_none() {
            return Some(tr("Couldn’t read CPU and GPU levels.").into());
        }
        if view.fans() && mode.fixed && live.limits.is_none() {
            return Some(tr("Couldn’t read fan limits. Only Auto is available.").into());
        }
    }
    if !view.fans() {
        return None;
    }
    if tune.control == Fan::Curve {
        return Some(tr("Use Follow power changes in Performance Modes to run this curve.").into());
    }
    automatic_only(pid, mode, battery).map(Into::into)
}

fn presets(ui: &mut Ui, pid: u16, battery: bool, live: Option<Setting>, bank: &mut profile::Bank) {
    let choices = cooling::modes(pid)
        .iter()
        .filter(|m| m.shown(battery) && !m.pad)
        .collect::<Vec<_>>();
    let items = choices
        .iter()
        .map(|m| Segment::new(tr(m.name)))
        .collect::<Vec<_>>();
    let filled = live.and_then(|v| choices.iter().position(|m| v.code == m.code(battery)));
    let outlined = choices.iter().position(|m| bank.mode == m.code(false));
    if let Some(i) = state_strip(ui, &items, filled, outlined) {
        bank.mode = choices[i].code(false);
    }
    let Ok(m) = bank.definition(pid, battery) else {
        return;
    };
    if m.levels {
        let mut tune = bank.tuning();
        let reported = live
            .filter(|v| v.code == m.code(battery))
            .and_then(|v| v.levels);
        let mut pair = starting_levels(tune.levels, reported);
        for (idx, kind) in ["CPU", "GPU"].into_iter().enumerate() {
            ui.push_id(kind, |ui| {
                ui.label(kind);
                let mut items = [tr("Low"), tr("Medium"), tr("High")]
                    .map(Segment::new)
                    .to_vec();
                // Boost is set elsewhere. Show it, but never offer it.
                if let Some(level) = reported.map(|v| v[idx]).filter(|n| *n > 2) {
                    items.push(Segment {
                        enabled: false,
                        ..Segment::new(tr(cooling::level_name(level)))
                    });
                }
                let filled = reported.map(|v| usize::from(v[idx].min(3)));
                let outlined = tune.levels.map(|v| usize::from(v[idx]));
                if let Some(i) = state_strip(ui, &items, filled, outlined) {
                    pair[idx] = i as u8;
                    // The level in use is not an edit if nothing was saved.
                    if tune.levels.is_some() || filled != Some(i) {
                        tune.levels = Some(pair);
                    }
                }
            });
        }
        if tune != bank.tuning() {
            bank.settings.insert(bank.mode, tune);
        }
    }
}

/// What the fans do now, for the filled segment.
#[derive(Clone, Copy, PartialEq)]
enum Running {
    Unknown,
    Fan(Fan),
    Max { can_stop: bool },
}
impl Running {
    fn new(live: Option<Setting>, following: Option<&Status>) -> Self {
        let Some(v) = live else {
            return Self::Unknown;
        };
        if v.max_fan_on() {
            Self::Max {
                can_stop: following.is_none() && v.stop_max_fan().is_some(),
            }
        } else if v.fan_warning().is_some() {
            Self::Unknown
        } else if following.is_some_and(|s| s.curve) {
            Self::Fan(Fan::Curve)
        } else if v.fixed() {
            Self::Fan(Fan::Fixed)
        } else {
            Self::Fan(Fan::Auto)
        }
    }
}
fn readout(rpm: [u16; 4], temps: [Option<u16>; 2]) -> String {
    rpm.into_iter()
        .enumerate()
        .filter(|(_, n)| *n != u16::MAX)
        .map(|(i, n)| {
            let heat = temps
                .get(i)
                .copied()
                .flatten()
                .map_or_else(String::new, |t| {
                    format!(" {}", trf!("at {0}°C", (t + 5) / 10))
                });
            format!("{} {n} RPM{heat}", tr(cooling::fan_name(i as u8 + 1)))
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Returns true when the user asks to turn off Max fan. That is an action on
/// the laptop, so it leaves the saved choice alone.
#[expect(
    clippy::too_many_arguments,
    reason = "The fan row combines the saved choice with separate live readings."
)]
fn fans(
    ui: &mut Ui,
    pid: u16,
    m: &Mode,
    battery: bool,
    limits: Option<Limits>,
    running: Running,
    speeds: &str,
    tune: &mut Tuning,
) -> bool {
    let reason = automatic_only(pid, m, battery);
    let factory = profile::factory(pid, m.code(false)).filter(|_| reason.is_none());
    let mut kinds = vec![Some(Fan::Auto), Some(Fan::Fixed)];
    let mut items = vec![
        Segment::new(tr("Auto")),
        Segment {
            enabled: reason.is_none(),
            tip: reason.as_deref(),
            ..Segment::new(tr("Fixed"))
        },
    ];
    if factory.is_some() || running == Running::Fan(Fan::Curve) {
        kinds.push(Some(Fan::Curve));
        items.push(Segment {
            enabled: factory.is_some(),
            ..Segment::new(tr("Curve"))
        });
    }
    // Turning Max fan on has its own button and review below.
    let max = matches!(running, Running::Max { .. });
    if max {
        kinds.push(None);
        items.push(Segment {
            enabled: false,
            ..Segment::new(tr("Max"))
        });
    }
    let find = |kind| kinds.iter().position(|k| *k == kind);
    let saved = find(Some(tune.control));
    let (filled, outlined) = match running {
        Running::Unknown => (None, saved),
        Running::Fan(kind) => (find(Some(kind)), saved),
        // Auto turns Max fan off, so it is not also a pending choice.
        Running::Max { can_stop } => (find(None), saved.filter(|i| !can_stop || *i != 0)),
    };
    let mut stop = false;
    let bounds = limits.unwrap_or(m.reference);
    if let Some(i) = state_strip(ui, &items, filled, outlined) {
        match kinds[i] {
            Some(Fan::Auto) if running == (Running::Max { can_stop: true }) => stop = true,
            Some(kind) => {
                tune.control = kind;
                if kind == Fan::Fixed {
                    tune.fixed.get_or_insert(u16::from(bounds.default) * 100);
                }
                if kind == Fan::Curve && tune.curve.is_none() {
                    tune.curve = factory.cloned();
                }
            }
            None => (),
        }
    }
    if !speeds.is_empty() {
        caption(ui, speeds);
    }
    if reason.is_some() {
        return stop;
    }
    match tune.control {
        Fan::Auto => (),
        Fan::Fixed => {
            let rpm = tune.fixed.get_or_insert(u16::from(bounds.default) * 100);
            let mut display =
                (*rpm).clamp(u16::from(bounds.min) * 100, u16::from(bounds.max) * 100);
            if amount(
                ui,
                "fixed-fans",
                &mut display,
                u16::from(bounds.min) * 100..=u16::from(bounds.max) * 100,
                100,
                " RPM",
                true,
            ) {
                *rpm = display
            }
            if *rpm != display {
                ui.label(trf!("{0} RPM is outside this mode’s range.", *rpm));
                if small(ui, tr("Use recommended speed")).clicked() {
                    *rpm = u16::from(bounds.default) * 100;
                }
            }
            caption(
                ui,
                if limits.is_some() {
                    tr("Lower speeds can run hotter.")
                } else {
                    tr(
                        "Lower speeds can run hotter. The laptop checks its own limits before a change.",
                    )
                },
            );
        }
        Fan::Curve => {
            if let Some(c) = &mut tune.curve {
                graph::edit(ui, pid, m.code(false), limits, c);
                #[cfg(windows)]
                if c.source.cpu() {
                    caption(
                        ui,
                        tr(
                            "CPU temperature needs a running LibreHardwareMonitor with its WMI sensors enabled. GPU temperature uses Windows.",
                        ),
                    );
                }
                #[cfg(target_os = "linux")]
                caption(
                    ui,
                    tr("Requires local hardware temperature readings from hwmon."),
                );
                #[cfg(not(any(windows, target_os = "linux")))]
                caption(
                    ui,
                    tr(
                        "Curve editing is available offline. Live monitoring requires Windows or Linux.",
                    ),
                );
            }
        }
    }
    stop
}

fn one(pid: u16, previous: Setting, battery: bool, before: &Plan, after: &Plan) -> Option<Change> {
    if previous.battery != battery {
        return None;
    }
    let prior = before.bank(battery);
    let now = after.bank(battery);
    let t = now.tuning();
    let old = prior.tuning();
    let target = now.definition(pid, battery).ok()?;
    let mut next = previous;
    let code = target.code(battery);
    if prior.mode != now.mode {
        next.select(code);
    } else if previous.code != code {
        return None;
    } else if old.levels != t.levels {
        let mut pair = previous.levels?;
        for (a, (was, edit)) in pair.iter_mut().zip(
            starting_levels(old.levels, previous.levels)
                .into_iter()
                .zip(t.levels?),
        ) {
            if was != edit {
                *a = edit;
            }
        }
        next.levels = Some(pair);
    } else if t.control == Fan::Auto && t.control != old.control {
        next.set_rpm(0);
    } else if t.control == Fan::Fixed && (old.control != t.control || old.fixed != t.fixed) {
        let target = (t.fixed? / 100) as u8;
        if !previous.limits?.allows(target) {
            return None;
        }
        next.set_rpm(target);
    }
    previous.validate_change(next).ok()?;
    Some(change(pid, previous, next))
}
fn change(pid: u16, previous: Setting, next: Setting) -> Change {
    Change {
        pid,
        control: Control::PerformanceMode,
        previous: Value::PerformanceMode(previous),
        next: Value::PerformanceMode(next),
    }
}
fn compatible_plan(pid: u16, form: &Form, live: Option<Setting>) -> Plan {
    match form.get(&profile::key()) {
        Some(Preference::Cooling(plan)) if plan.validate(pid).is_ok() => (**plan).clone(),
        _ => {
            let mut p = Plan::new(pid, live);
            if let Some(Preference::Choice(s)) =
                form.get(&key("Performance", "Performance Modes", "Performance Mode"))
                && let Some(mode) = cooling::modes(pid)
                    .iter()
                    .find(|m| m.name.eq_ignore_ascii_case(s) && m.shown(false) && !m.pad)
            {
                p.plugged.mode = mode.code(false);
                if mode.fixed
                    && let Some(Preference::Number(n)) =
                        form.get(&key("Performance", "Performance Modes", "Fan Speed"))
                    && (100..=25400).contains(n)
                    && n % 100 == 0
                {
                    let tune = p.plugged.settings.entry(p.plugged.mode).or_default();
                    tune.fixed = Some(*n as u16);
                    if matches!(form.get(&key("Performance","Performance Modes","Fan Control")),Some(Preference::Choice(s)) if matches!(s.as_str(),"Manual"|"Fixed Fan Speed"))
                    {
                        tune.control = Fan::Fixed;
                    }
                }
            }
            p
        }
    }
}

fn source_changed(battery: bool, source: Option<Source>) -> bool {
    matches!(
        (battery, source),
        (true, Some(Source::Plugged)) | (false, Some(Source::Battery))
    )
}

impl App {
    pub(super) fn cooling_card(&mut self, ui: &mut Ui, p: &Product, g: &Group, form: &mut Form) {
        let pid = p.pid;
        let profile_name = self
            .library
            .products
            .get(&p.model)
            .map_or("Default", |s| s.selected.as_str())
            .to_owned();
        let full = g.name == "Performance Modes";
        let connected = self.hardware.selected == Some(pid)
            && self.hardware.connected.contains(&pid)
            && !self.product.preview
            && !self.catalog_preview(pid);
        let controller = self.hardware.fan_rules.get(&pid).cloned();
        let live = connected
            .then(|| {
                self.hardware.readings.iter().find_map(|(_, v, _)| {
                    if let Ok(Value::PerformanceMode(s)) = v {
                        Some(*s)
                    } else {
                        None
                    }
                })
            })
            .flatten();
        let id = Id::new(("cooling-source", pid, &profile_name));
        let supply = connected
            .then(|| super::power_sources::supply(ui).source)
            .flatten();
        let stale = live.is_some_and(|v| source_changed(v.battery, supply));
        if connected && controller.is_none() && full {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
            // Poll only the OS here. Request one fresh controller snapshot
            // on a power transition and never replay the other bank's edits.
            let refresh = id.with("refresh");
            if !stale {
                ui.data_mut(|d| d.remove::<bool>(refresh));
            } else if self.pending.is_none()
                && !self.hardware.pending_read(pid)
                && !ui.data(|d| d.get_temp::<bool>(refresh).unwrap_or_default())
            {
                self.hardware.queue_read(pid);
                ui.data_mut(|d| d.insert_temp(refresh, true));
            }
        }
        let live = live.filter(|_| !stale);
        let value = controller.as_ref().map(|s| s.setting).or(live);
        let reading = connected && self.hardware.pending_read(pid);
        let mut plan = compatible_plan(pid, form, value);
        let actual = supply.or_else(|| {
            value.map(|v| {
                if v.battery {
                    Source::Battery
                } else {
                    Source::Plugged
                }
            })
        });
        let battery = if full {
            super::power_sources::choose(ui, id, actual) == Source::Battery
        } else {
            ui.data(|d| d.get_temp::<(Source, Option<Source>)>(id))
                .map(|(v, _)| v)
                .or(actual)
                == Some(Source::Battery)
        };
        if let Some(rpm) = controller.as_ref().and_then(|s| s.pad_rpm) {
            ui.label(trf!("HyperBoost · Cooling pad target {0} RPM", rpm));
            if command(ui, tr("Stop HyperBoost")).clicked() && self.pending.is_none() {
                self.send(Job::Cooling(Box::new(Request {
                    pid,
                    profile: profile_name,
                    plan: None,
                })));
            }
            return;
        }
        if full && !battery && hyperboost::host_supported(pid) && controller.is_none() {
            use crate::catalog::vent::PAD;
            let blade = self
                .hardware
                .arrival(pid)
                .filter(|unit| unit.pid == pid && !unit.bluetooth);
            let pad = self
                .hardware
                .arrival(PAD)
                .filter(|unit| unit.pid == PAD && !unit.bluetooth);
            let blocked = if !connected {
                Some(
                    "HyperBoost needs a powered Razer Laptop Cooling Pad, the recommended adapter and automatic laptop fans. Stop other fan rules first.",
                )
            } else if pad.is_none() {
                Some("Connect one Razer Laptop Cooling Pad directly by USB.")
            } else if self.hardware.fan_sessions.contains_key(&PAD) {
                Some("Stop the current fan rule before changing the performance mode.")
            } else if blade.is_none() || live.is_none() {
                Some("Read the current fan settings.")
            } else {
                live.and_then(|v| hyperboost::blocker(pid, v))
            };
            let start = blade.zip(pad).zip(live).filter(|_| {
                blocked.is_none()
                    && !self.hardware.pending_read(pid)
                    && self.pending.is_none()
                    && self.confirmation.is_none()
            });
            ui.add_enabled_ui(start.is_some(), |ui| {
                if command(ui, tr("Start HyperBoost…")).clicked()
                    && let Some(((blade, pad), v)) = start
                {
                    self.confirmation = Some(Job::Cooling(Box::new(Request {
                        pid,
                        profile: profile_name.clone(),
                        plan: Some((Policy::HyperBoost { blade, pad }, v)),
                    })));
                }
            });
            // The note below explains Max fan and a missing reading.
            if let Some(reason) = blocked
                && (live.is_some() || !connected || pad.is_none())
                && Some(reason) != live.and_then(Setting::fan_warning)
                && !stale
            {
                caption(ui, tr(reason));
            }
        }
        // Readings describe one power source. The other is only ever a plan.
        let now = value.filter(|v| v.battery == battery);
        let before = plan.clone();
        let bank = plan.at(battery);
        if full {
            ui.add_space(6.);
            presets(ui, pid, battery, now, bank);
        }
        let mut stop_max = false;
        if (!full || !profile::graph(pid))
            && let Ok(m) = bank.definition(pid, battery)
        {
            if full {
                ui.add_space(12.);
                ui.label(tr("FAN CONTROL"));
            }
            let limits = now
                .filter(|v| v.code == m.code(battery))
                .and_then(|v| v.limits);
            let rpm = controller.as_ref().and_then(|s| s.readings).or_else(|| {
                connected
                    .then(|| {
                        self.hardware.readings.iter().find_map(|(_, v, _)| {
                            if let Ok(Value::SystemFans(s)) = v {
                                Some(*s)
                            } else {
                                None
                            }
                        })
                    })
                    .flatten()
            });
            let temps = controller
                .as_ref()
                .filter(|s| s.curve)
                .map_or([None; 2], |s| [s.temps.cpu, s.temps.gpu]);
            let speeds = rpm
                .filter(|_| value.is_none_or(|v| v.battery == battery))
                .map_or_else(String::new, |rpm| readout(rpm, temps));
            let running = Running::new(now, controller.as_ref());
            let mut tune = bank.tuning();
            ui.push_id(("tuning", m.code(false), battery), |ui| {
                stop_max = fans(ui, pid, m, battery, limits, running, &speeds, &mut tune);
            });
            if tune != bank.tuning() {
                bank.settings.insert(bank.mode, tune);
            }
        }
        let key = profile::key();
        if before != plan {
            if let Err(e) = plan.validate(pid) {
                caption(ui, notice(e.to_string()));
                return;
            }
            form.set(key.clone(), Preference::Cooling(Box::new(plan.clone())));
        }
        if let Some(old) =
            hardware::completed_edit(ui, ui.id().with(("thermal", id)), before, plan.clone())
            && old != plan
            && self.save_completed_preferences(p, form, std::slice::from_ref(&key))
            && controller.is_none()
            && let Some(v) = live
            && self.pending.is_none()
            && let Some(change) = one(pid, v, battery, &old, &plan)
        {
            self.confirmation = Some(Job::Change(change));
        }
        if stop_max
            && controller.is_none()
            && let Some(v) = live
            && let Some(next) = v.stop_max_fan()
            && self.pending.is_none()
            && !reading
            && self.confirmation.is_none()
        {
            self.confirmation = Some(Job::Change(change(pid, v, next)));
        }
        let failure = || {
            self.hardware
                .readings
                .iter()
                .find_map(|(c, r, _)| {
                    (*c == Control::PerformanceMode)
                        .then(|| r.as_ref().err())
                        .flatten()
                })
                .map(|e| Reading::Failed(format!("USB {pid:04X} · {e}")))
        };
        let state = if !connected {
            Reading::Offline
        } else if reading {
            Reading::Busy
        } else if stale {
            Reading::Stale
        } else if let Some(v) = live {
            Reading::Ready(v)
        } else {
            failure().unwrap_or(Reading::Unread)
        };
        let note = note(&View {
            pid,
            full,
            battery,
            profile: &profile_name,
            plan: &plan,
            reading: state,
            following: controller.as_ref(),
        });
        if let Some(Note { text, action }) = note {
            ui.add_space(4.);
            caption(ui, text);
            if let Some((label, action)) = action
                && ui
                    .add_enabled_ui(self.pending.is_none(), |ui| command(ui, tr(label)))
                    .inner
                    .clicked()
            {
                match action {
                    Action::Review(next) => {
                        if let Some(v) = live {
                            self.confirmation = Some(Job::Change(change(pid, v, next)));
                        }
                    }
                    Action::Stop => self.send(Job::Cooling(Box::new(Request {
                        pid,
                        profile: profile_name.clone(),
                        plan: None,
                    }))),
                }
            }
        }
        if let Some(v) = live.filter(|_| full && controller.is_none()) {
            let ready = self.pending.is_none() && !reading && self.confirmation.is_none();
            if v.fan_warning().is_some() {
                if (!battery || cooling::can_start_max_fan(pid))
                    && let Some(next) = v.stop_max_fan()
                    && ready
                    && command(ui, tr("Turn off Max fan…")).clicked()
                {
                    self.confirmation = Some(Job::Change(change(pid, v, next)));
                }
            } else {
                if !battery && cooling::can_start_max_fan(pid) {
                    let next = v
                        .start_max_fan()
                        .filter(|_| ready && !self.hardware.fan_sessions.contains_key(&pid));
                    let mut button = ui
                        .add_enabled_ui(next.is_some(), |ui| command(ui, tr("Turn on Max fan…")))
                        .inner;
                    if v.start_max_fan().is_none() {
                        button = button.on_disabled_hover_text(tr(
                            "Max fan needs Custom mode, automatic fans and the recommended power adapter.",
                        ));
                    }
                    if button.clicked()
                        && let Some(next) = next
                    {
                        self.confirmation = Some(Job::Change(change(pid, v, next)));
                    }
                }
                if command(ui, tr("Follow power changes")).clicked() && self.pending.is_none() {
                    self.confirmation = Some(Job::Cooling(Box::new(Request {
                        pid,
                        profile: profile_name,
                        plan: Some((Policy::Follow(plan), v)),
                    })));
                }
            }
        }
        if connected && controller.is_none() {
            let mut button = ui
                .add_enabled_ui(self.pending.is_none() && !reading, |ui| {
                    small(ui, tr("Refresh fan settings"))
                })
                .inner;
            if let Some(v) = value {
                button = button.on_hover_text(trf!(
                    "On device  ·  {0}",
                    hardware::control_value(Value::PerformanceMode(v))
                ));
            }
            if button.clicked() {
                self.hardware.queue_read(pid);
            }
        }
        if full
            && screens::laptop_rate(pid) == Some(screens::DISPLAY)
            && let Some(idx) = p.tabs().iter().position(|name| *name == "Display")
            && ui.link(tr("Screen refresh rate · Display")).clicked()
        {
            self.open_section(idx);
        }
    }
}

#[test]
fn performance_reading_expires_only_after_a_known_power_transition() {
    for battery in [false, true] {
        assert!(!source_changed(battery, None));
        assert!(!source_changed(battery, Some(Source::Shared)));
        assert_eq!(source_changed(battery, Some(Source::Plugged)), battery);
        assert_eq!(source_changed(battery, Some(Source::Battery)), !battery);
    }
}

#[test]
fn max_fan_can_be_turned_on_for_the_verified_blade_in_custom_mode() {
    use crate::catalog::system::banks::Supply;
    use std::time::Instant;
    for (pid, code, offered, ready) in [
        (0x029f_u16, 4, true, true),
        (0x029f, 0, true, false),
        (0x02b7, 4, false, false),
    ] {
        let ctx = Context::default();
        let mut app = App::workspace(&ctx);
        let p = &PRODUCTS[&pid];
        app.hardware.selected = Some(pid);
        app.hardware.connected = vec![pid];
        let cards = groups(&app, p, "Performance");
        let group = cards
            .iter()
            .find(|g| g.name == "Performance Modes")
            .unwrap();
        let live: Setting = serde_json::from_value(serde_json::json!({
            "pid": pid, "battery": false, "adapter": [17, 17], "code": code, "max_fan": false,
            "fans": [{"id":1,"target":0},{"id":2,"target":0},{"id":0,"target":0},{"id":0,"target":0}],
            "limits": {"min":33,"default":43,"max":54}, "levels": null
        }))
        .unwrap();
        app.hardware.readings = vec![(
            Control::PerformanceMode,
            Ok(Value::PerformanceMode(live)),
            None,
        )];
        let mut form = Form::default();
        let mut draw = |app: &mut App, events| {
            crate::ui::offscreen_frame(
                &ctx,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500., 2000.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.data_mut(|d| {
                        d.insert_temp(
                            Id::new("current system supply"),
                            (
                                Instant::now(),
                                Supply {
                                    source: Some(Source::Plugged),
                                    percent: None,
                                },
                            ),
                        )
                    });
                    ui.set_width(360.);
                    app.cooling_card(ui, p, group, &mut form);
                },
            )
        };
        let find = |frame: &FullOutput, label: &str| {
            frame.shapes.iter().find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        let frame = draw(&mut app, vec![]);
        let at = find(&frame, tr("Turn on Max fan…"));
        assert_eq!(at.is_some(), offered, "{pid:04x}");
        let Some(pos) = at else { continue };
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(&mut app, vec![Event::PointerMoved(pos), press(true)]);
        draw(&mut app, vec![press(false)]);
        assert!(app.pending.is_none());
        match app.confirmation {
            Some(Job::Change(edit)) if ready => {
                let next = live.start_max_fan().unwrap();
                assert_eq!(edit.next, Value::PerformanceMode(next));
            }
            None if !ready => {}
            _ => panic!("unexpected review for {pid:04x} in mode {code}"),
        }
    }
}

#[test]
fn blade_cooling_cards_explain_blocked_edits_and_review_each_live_change() {
    use crate::catalog::system::banks::Supply;
    use std::time::Instant;
    const PID: u16 = 0x02e0;
    let ctx = Context::default();
    let mut app = App::workspace(&ctx);
    let p = &PRODUCTS[&PID];
    app.hardware.selected = Some(PID);
    app.hardware.connected = vec![PID];
    let cards = groups(&app, p, "Performance");
    let reading = |rating| -> Setting {
        serde_json::from_value(serde_json::json!({
            "pid": PID, "battery": false, "adapter": [rating, 17], "code": 0,
            "fans": [{"id":1,"target":0},{"id":2,"target":0},{"id":0,"target":0},{"id":0,"target":0}],
            "limits": {"min":33,"default":43,"max":54}, "levels": null
        })).unwrap()
    };
    let low = reading(7);
    let ac = reading(17);
    for (card, review) in [
        ("Performance Modes", "Review performance mode"),
        ("Fan Control", "Review fan speed"),
    ] {
        let group = cards.iter().find(|g| g.name == card).unwrap();
        let before = Plan::new(PID, Some(ac));
        let mut plan = before.clone();
        if card == "Performance Modes" {
            plan.plugged.mode = 2;
        } else {
            let tune = plan.plugged.settings.entry(0).or_default();
            tune.control = Fan::Fixed;
            tune.fixed = Some(4200);
        }
        assert!(one(PID, low, false, &before, &plan).is_none());
        assert!(one(PID, ac, true, &before, &plan).is_none());
        let expected = plan.next_change(ac).unwrap().unwrap();
        let edit = one(PID, ac, false, &before, &plan).unwrap();
        assert_eq!(edit.next, Value::PerformanceMode(expected));
        let mut form = Form::default();
        form.saved
            .insert(profile::key(), Preference::Cooling(Box::new(plan)));
        for (snapshot, message) in [
            (None, "Not read yet"),
            (Some(Err("No reply".into())), "USB 02E0 · No reply"),
            (
                Some(Ok(Value::PerformanceMode(low))),
                "100 W, 280 W recommended",
            ),
            (Some(Ok(Value::PerformanceMode(ac))), review),
        ] {
            app.hardware.readings = snapshot
                .into_iter()
                .map(|v| (Control::PerformanceMode, v, None))
                .collect();
            let frame = crate::ui::offscreen_frame(&ctx, RawInput::default(), |ui| {
                ui.data_mut(|d| {
                    d.insert_temp(
                        Id::new("current system supply"),
                        (
                            Instant::now(),
                            Supply {
                                source: Some(Source::Plugged),
                                percent: None,
                            },
                        ),
                    )
                });
                ui.set_width(360.);
                ui.push_id(card, |ui| app.cooling_card(ui, p, group, &mut form));
            });
            let has = |text: &str| {
                frame
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().contains(text)))
            };
            assert!(has(message), "{card} missing {message}");
            assert!(has("Refresh fan settings"));
            assert_eq!(has(review), message == review);
            assert!(app.pending.is_none() && app.confirmation.is_none());
            assert!(!app.hardware.pending_read(PID));
        }
    }
}

#[cfg(test)]
fn blade_16(levels: [u8; 2], max_fan: Option<bool>) -> Setting {
    serde_json::from_value(serde_json::json!({
        "pid": 0x29f, "battery": false, "adapter": [18, 14], "code": 4,
        "fans": [{"id":1,"target":0},{"id":2,"target":0},{"id":0,"target":0},{"id":0,"target":0}],
        "limits": null, "levels": levels, "max_fan": max_fan
    }))
    .unwrap()
}

#[test]
fn manual_speed_hint_names_the_reason_that_applies() {
    for pid in [0x29f, 0x2c5] {
        for m in cooling::modes(pid).iter().filter(|m| !m.pad) {
            let plugged = automatic_only(pid, m, false);
            assert_eq!(plugged.is_none(), m.fixed, "{pid:04X} {}", m.name);
            if let Some(text) = plugged.filter(|_| m.shown(false)) {
                assert_eq!(text, "Fixed fan speed works in Balanced, Silent.");
            }
            assert_eq!(
                automatic_only(pid, m, true).unwrap(),
                "Fans are automatic on battery."
            );
        }
    }
}

#[test]
fn editing_one_level_keeps_the_level_the_laptop_reports_for_the_other() {
    assert_eq!(starting_levels(Some([0, 1]), Some([2, 2])), [0, 1]);
    assert_eq!(starting_levels(None, Some([0, 2])), [0, 2]);
    assert_eq!(starting_levels(None, Some([3, 2])), [2, 2]);
    assert_eq!(starting_levels(None, None), [1, 1]);
    // The saved plan has no pair for Custom, but the laptop reports Low / High.
    const PID: u16 = 0x29f;
    let live = blade_16([0, 2], Some(false));
    let mut before = Plan::default();
    before.plugged.mode = 4;
    let mut after = before.clone();
    let mut pair = starting_levels(None, live.levels);
    pair[0] = 1;
    after.plugged.settings.entry(4).or_default().levels = Some(pair);
    let edit = one(PID, live, false, &before, &after).unwrap();
    let Value::PerformanceMode(next) = edit.next else {
        panic!("Not a performance change")
    };
    assert_eq!(next.levels, Some([1, 2]));
    assert_eq!(after.next_change(next).unwrap(), None);
}

#[cfg(test)]
fn view(plan: &Plan, reading: Reading) -> View<'_> {
    View {
        pid: 0x29f,
        full: true,
        battery: false,
        profile: "Default",
        plan,
        reading,
        following: None,
    }
}
#[cfg(test)]
fn says(view: &View) -> (String, Option<&'static str>) {
    note(view).map_or_else(Default::default, |n| {
        (n.text, n.action.map(|(label, _)| label))
    })
}
#[cfg(test)]
fn setting(pid: u16, edit: impl FnOnce(&mut serde_json::Value)) -> Setting {
    let mut v = serde_json::to_value(blade_16([1, 1], Some(false))).unwrap();
    v["pid"] = pid.into();
    edit(&mut v);
    serde_json::from_value(v).unwrap()
}

#[test]
fn one_note_describes_the_connection_before_any_setting() {
    let plan = Plan::default();
    let max = blade_16([3, 2], Some(true));
    for (reading, text) in [
        (Reading::Offline, "Changes are saved for next time."),
        (Reading::Busy, "Reading the laptop…"),
        (Reading::Stale, "Power source changed. Reading again."),
        (
            Reading::Failed("USB 029F · No reply".into()),
            "Couldn’t read the laptop. USB 029F · No reply",
        ),
        (Reading::Unread, "Not read yet. Select Refresh."),
    ] {
        assert_eq!(says(&view(&plan, reading)), (text.into(), None));
    }
    let mut other = view(&plan, Reading::Ready(max));
    other.battery = true;
    assert_eq!(
        says(&other).0,
        "Saved for when you’re on battery. Max fan is on."
    );
}

#[test]
fn one_note_explains_max_fan_boost_and_the_adapter() {
    let mut plan = Plan::default();
    plan.plugged.mode = 4;
    plan.plugged.settings.entry(4).or_default().levels = Some([2, 2]);
    // The state from the bug report. It used to show seven lines at once.
    let live = blade_16([3, 2], Some(true));
    assert_eq!(
        says(&view(&plan, Reading::Ready(live))),
        ("Max fan is on. Choose Auto to turn it off.".into(), None)
    );
    // This Blade accepts off in any mode and with any adapter. Others don't.
    for edit in [
        |v: &mut serde_json::Value| v["code"] = 0.into(),
        |v: &mut serde_json::Value| v["adapter"] = serde_json::json!([7, 14]),
    ] {
        for (pid, text) in [
            (0x29f, "Choose Auto to turn it off."),
            (0x2b7, "To turn it off, use Custom mode"),
        ] {
            let live = setting(pid, |v| {
                v["max_fan"] = true.into();
                edit(v);
            });
            let mut plan = plan.clone();
            plan.plugged.mode = 0;
            let mut view = view(&plan, Reading::Ready(live));
            view.pid = pid;
            assert!(says(&view).0.contains(text), "{pid:04X}");
        }
    }
    let unknown = blade_16([2, 2], None);
    assert!(
        says(&view(&plan, Reading::Ready(unknown)))
            .0
            .starts_with("Couldn’t check Max fan")
    );
    // Max fan does not block a level, so its review stays available.
    let custom = setting(0x29f, |v| v["max_fan"] = true.into());
    for live in [custom, blade_16([1, 1], None)] {
        assert_eq!(
            says(&view(&plan, Reading::Ready(live))).1,
            Some("Review CPU or GPU preset")
        );
    }
    for (levels, text) in [
        ([3, 2], "CPU is"),
        ([2, 3], "GPU is"),
        ([3, 3], "CPU and GPU are"),
    ] {
        let live = blade_16(levels, Some(false));
        let (note, action) = says(&view(&plan, Reading::Ready(live)));
        assert_eq!(
            note,
            format!("{text} in Boost. Levels can’t be changed here while Boost is on.")
        );
        assert_eq!(action, None);
    }
    let weak = setting(0x29f, |v| v["adapter"] = serde_json::json!([7, 14]));
    assert_eq!(
        says(&view(&plan, Reading::Ready(weak))).0,
        "Adapter 100 W, 250 W recommended. Only Balanced with automatic fans is available."
    );
    plan.plugged.mode = 0;
    assert_eq!(
        says(&view(&plan, Reading::Ready(weak))).1,
        Some("Review performance mode")
    );
}

#[test]
fn one_note_offers_the_next_saved_change() {
    let mut plan = Plan::default();
    let live = blade_16([1, 1], Some(false));
    assert_eq!(
        says(&view(&plan, Reading::Ready(live))),
        (
            "Balanced is saved but not on yet.".into(),
            Some("Review performance mode")
        )
    );
    plan.plugged.mode = 4;
    assert_eq!(
        says(&view(&plan, Reading::Ready(live))),
        ("Fixed fan speed works in Balanced, Silent.".into(), None)
    );
    plan.plugged.settings.entry(4).or_default().levels = Some([1, 0]);
    assert_eq!(
        says(&view(&plan, Reading::Ready(live))),
        (
            "GPU Low is saved but not on yet.".into(),
            Some("Review CPU or GPU preset")
        )
    );
    // The app offers the same change that it would review.
    let Some(Note {
        action: Some((_, Action::Review(next))),
        ..
    }) = note(&view(&plan, Reading::Ready(live)))
    else {
        panic!("No review")
    };
    assert_eq!(plan.next_change(live).unwrap(), Some(next));
    let balanced = |limits: serde_json::Value| {
        setting(0x29f, |v| {
            v["code"] = 0.into();
            v["levels"] = serde_json::Value::Null;
            v["limits"] = limits;
        })
    };
    let range = serde_json::json!({"min": 34, "default": 41, "max": 52});
    plan.plugged.mode = 0;
    assert_eq!(
        says(&view(&plan, Reading::Ready(balanced(range.clone())))),
        Default::default()
    );
    let tune = plan.plugged.settings.entry(0).or_default();
    tune.control = Fan::Fixed;
    tune.fixed = Some(4500);
    assert_eq!(
        says(&view(&plan, Reading::Ready(balanced(range)))),
        (
            "4500 RPM is saved but not on yet.".into(),
            Some("Review fan speed")
        )
    );
    assert_eq!(
        says(&view(
            &plan,
            Reading::Ready(balanced(serde_json::Value::Null))
        )),
        (
            "Couldn’t read fan limits. Only Auto is available.".into(),
            None
        )
    );
}

#[test]
fn following_outranks_every_other_note_and_can_always_be_stopped() {
    let plan = Plan::default();
    let live = blade_16([3, 2], Some(true));
    let mut status = Status {
        plan: plan.clone(),
        profile: "Default".into(),
        setting: live,
        temps: Default::default(),
        readings: None,
        curve: false,
        pad_rpm: None,
    };
    let mut newer = plan.clone();
    newer.plugged.mode = 4;
    for (plan, text) in [
        (&plan, "“Default”."),
        (&newer, "start again to use your changes."),
    ] {
        let mut v = view(plan, Reading::Ready(live));
        v.following = Some(&status);
        let (note, action) = says(&v);
        assert!(note.ends_with(text), "{note}");
        assert_eq!(action, Some("Stop following"));
        v.full = false;
        assert_eq!(says(&v).1, None);
    }
    status.curve = true;
    let now = blade_16([1, 1], Some(false));
    assert!(Running::new(Some(now), Some(&status)) == Running::Fan(Fan::Curve));
    assert!(Running::new(Some(live), Some(&status)) == Running::Max { can_stop: false });
    assert!(Running::new(Some(live), None) == Running::Max { can_stop: true });
    assert!(Running::new(Some(blade_16([1, 1], None)), None) == Running::Unknown);
    assert!(Running::new(None, None) == Running::Unknown);
}

#[test]
fn fan_readout_adds_temperatures_only_when_known() {
    let rpm = [5400, 5300, u16::MAX, u16::MAX];
    assert_eq!(readout(rpm, [None; 2]), "CPU 5400 RPM · GPU 5300 RPM");
    assert_eq!(
        readout(rpm, [Some(614), None]),
        "CPU 5400 RPM at 61°C · GPU 5300 RPM"
    );
}

/// Draws the real card with a mouse click on `click`, and returns its text.
#[cfg(test)]
fn blade_card(
    app: &mut App,
    ctx: &Context,
    form: &mut Form,
    width: f32,
    click: Option<&str>,
) -> Vec<String> {
    use crate::catalog::system::banks::Supply;
    const PID: u16 = 0x29f;
    let p = &PRODUCTS[&PID];
    let group = groups(app, p, "Performance")
        .into_iter()
        .find(|g| g.name == "Performance Modes")
        .unwrap();
    let mut draw = |events: Vec<Event>| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 1000.))),
            events,
            ..Default::default()
        };
        let frame = crate::ui::offscreen_frame(ctx, input, |ui| {
            ui.data_mut(|d| {
                d.insert_temp(
                    Id::new("current system supply"),
                    (
                        std::time::Instant::now(),
                        Supply {
                            source: Some(Source::Plugged),
                            percent: None,
                        },
                    ),
                )
            });
            ui.set_width(width);
            app.cooling_card(ui, p, &group, form);
        });
        frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    draw(vec![]);
    let mut shown = draw(vec![]);
    if let Some(name) = click {
        // CPU is drawn first, so the last match is on the GPU strip.
        let label = name.trim_end_matches(" GPU");
        let at = shown.iter().rfind(|(t, _)| t == label).unwrap();
        let at = at.1.center();
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(vec![Event::PointerMoved(at)]);
        draw(vec![button(true)]);
        draw(vec![button(false)]);
        shown = draw(vec![]);
    }
    for (text, r) in &shown {
        assert!(r.right() <= width + 8., "{text} ends at {}", r.right());
    }
    shown.into_iter().map(|(t, _)| t).collect()
}

#[test]
fn max_fan_is_shown_on_the_strip_and_auto_reviews_turning_it_off() {
    const PID: u16 = 0x29f;
    let ctx = Context::default();
    let mut app = App::workspace(&ctx);
    app.hardware.selected = Some(PID);
    app.hardware.connected = vec![PID];
    let live = blade_16([3, 2], Some(true));
    app.hardware.readings = vec![(
        Control::PerformanceMode,
        Ok(Value::PerformanceMode(live)),
        None,
    )];
    let mut plan = Plan::default();
    plan.plugged.mode = 4;
    plan.plugged.settings.entry(4).or_default().levels = Some([2, 2]);
    let saved = Preference::Cooling(Box::new(plan));
    let mut form = Form::default();
    form.saved.insert(profile::key(), saved.clone());
    for width in [360., 600.] {
        let text = blade_card(&mut app, &ctx, &mut form, width, None);
        for name in ["Boost", "Max", "Auto", "Fixed"] {
            assert_eq!(text.iter().filter(|t| *t == name).count(), 1, "{name}");
        }
        let all = text.join("\n");
        assert_eq!(all.matches("Max fan is on.").count(), 1);
        assert_eq!(all.matches("Turn off Max fan…").count(), 1);
        for old in ["Select Plugged In", "On device", "Turn on Max fan"] {
            assert!(!all.contains(old), "{old}");
        }
    }
    // Max and Boost can be shown, but not chosen.
    for name in ["Max", "Boost"] {
        blade_card(&mut app, &ctx, &mut form, 600., Some(name));
        assert!(app.confirmation.is_none() && app.pending.is_none());
    }
    blade_card(&mut app, &ctx, &mut form, 600., Some("Auto"));
    let Some(Job::Change(edit)) = app.confirmation.take() else {
        panic!("Auto did not open the review")
    };
    assert_eq!(edit.previous, Value::PerformanceMode(live));
    assert_eq!(
        edit.next,
        Value::PerformanceMode(live.stop_max_fan().unwrap())
    );
    assert!(app.pending.is_none());
    assert_eq!(form.get(&profile::key()), Some(&saved));
    // The level in use is not an edit while nothing is saved. The other side
    // is in Boost, so saving the pair would add a CPU choice nobody made.
    let mut unsaved = Form::default();
    blade_card(&mut app, &ctx, &mut unsaved, 600., Some("High GPU"));
    assert!(unsaved.get(&profile::key()).is_none());
    // This Blade accepts off on any adapter, so the fans never get stuck.
    let weak = setting(PID, |v| {
        v["max_fan"] = true.into();
        v["adapter"] = serde_json::json!([7, 14]);
    });
    app.hardware.readings[0].1 = Ok(Value::PerformanceMode(weak));
    blade_card(&mut app, &ctx, &mut form, 600., Some("Turn off Max fan…"));
    assert!(matches!(&app.confirmation, Some(Job::Change(edit))
            if edit.next == Value::PerformanceMode(weak.stop_max_fan().unwrap())));
    assert_eq!(form.get(&profile::key()), Some(&saved));
}
