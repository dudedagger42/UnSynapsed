//! Performance choices per power source. On the source in use, a click goes to
//! the laptop at once and the strip then shows what the laptop reports. On the
//! other source, and without a laptop, the same strips edit the saved values.
use super::*;
use crate::catalog::{
    Control, Value,
    system::{
        banks::Source,
        cooling::{
            self, Limits, Mode, Setting, hyperboost,
            profile::{self, Control as Fan, Plan, Tuning},
            session::{Policy, Request, Status},
        },
    },
};
use crate::ui::laptop::{self, Choice, automatic_only, refusal, starting_levels};
pub(super) mod graph;
#[cfg(test)]
mod tests;

pub(super) fn panel(pid: u16, title: &str) -> bool {
    title == "Performance Modes" && !cooling::modes(pid).is_empty()
        || title == "Fan Control" && profile::graph(pid)
}

/// What the strips stand for.
#[derive(Clone, Copy, PartialEq)]
enum Shown {
    /// Saved values. A click is saved and sends nothing.
    Saved,
    /// The laptop's own state. A click goes to the laptop.
    Live(Setting),
    /// Connected, but not read. Nothing is marked and nothing can be chosen.
    Unknown,
}
impl Shown {
    fn live(self) -> Option<Setting> {
        match self {
            Self::Live(v) => Some(v),
            _ => None,
        }
    }
}
enum Reading {
    Offline,
    Busy,
    Stale,
    Failed(String),
    Ready(Setting),
}
/// Everything the card shows, so that the wording can be tested on its own.
struct View<'a> {
    pid: u16,
    /// Performance Modes. Otherwise the separate Fan Control card.
    full: bool,
    battery: bool,
    profile: &'a str,
    saved: &'a Plan,
    reading: Reading,
    following: Option<&'a Status>,
    refused: Option<&'a str>,
}
impl View<'_> {
    fn fans(&self) -> bool {
        !self.full || !profile::graph(self.pid)
    }
}

fn max_stays() -> String {
    format!(
        "{} {}",
        tr("Max fan is on."),
        tr(
            "The fans run at full speed until you turn it off, even after you unplug the laptop or close UnSynapsed."
        )
    )
}

/// The one line under the controls. The first state that applies wins.
fn note(view: &View) -> Option<String> {
    let View {
        pid, full, battery, ..
    } = *view;
    if let Some(reason) = view.refused {
        return full.then(|| reason.to_owned());
    }
    if let Some(s) = view.following {
        // Only the other power source can differ. A choice for this one
        // starts the session again with it.
        let other = !s.setting.battery;
        let newer = s.profile != view.profile || s.plan.bank(other) != view.saved.bank(other);
        let text = full.then(|| {
            if newer {
                trf!(
                    "Following power changes with “{0}”. Stop, then start again to use your changes.",
                    s.profile
                )
            } else {
                trf!("Following power changes with “{0}”.", s.profile)
            }
        });
        if s.setting.max_fan_on() && s.setting.battery == battery && view.fans() {
            return Some(text.map_or_else(max_stays, |text| format!("{} {text}", max_stays())));
        }
        return text;
    }
    let live = match &view.reading {
        Reading::Ready(v) => *v,
        Reading::Offline => return Some(tr("Changes are saved for next time.").into()),
        Reading::Busy => return Some(tr("Reading the laptop…").into()),
        Reading::Stale => return Some(tr("Power source changed. Reading again.").into()),
        Reading::Failed(e) => return Some(trf!("Couldn’t read the laptop. {0}", notice(e))),
    };
    if live.battery != battery {
        let text = if battery {
            tr("Saved for when you’re on battery.")
        } else {
            tr("Saved for when you’re plugged in.")
        };
        return Some(text.into());
    }
    if live.name() == "HyperBoost" {
        return Some(tr("HyperBoost is controlled by the cooling pad.").into());
    }
    if let Some(reason) = laptop::override_warning(live) {
        return Some(reason.into());
    }
    if live.max_fan_on() && view.fans() {
        return Some(max_stays());
    }
    if let Some(reason) = live.adapter_warning() {
        return Some(format!(
            "{}. {}",
            notice(reason),
            tr("Only Balanced with automatic fans is available.")
        ));
    }
    let mode = laptop::current(live)?;
    if full && mode.levels && !battery {
        if live.levels.is_none() {
            return Some(tr("Couldn’t read CPU and GPU levels.").into());
        }
        if let Some(reason) = laptop::overridden(live) {
            return Some(reason.into());
        }
    }
    if !view.fans() {
        return None;
    }
    if mode.fixed && !battery && live.limits.is_none() {
        return Some(tr("Couldn’t read fan limits. Only Auto is available.").into());
    }
    automatic_only(pid, mode, battery)
}

/// One strip. `blocked` explains a segment that cannot be chosen now.
struct Cell<'a> {
    name: &'a str,
    blocked: Option<String>,
}
fn strip(
    ui: &mut Ui,
    cells: &[Cell<'_>],
    marked: Option<usize>,
    pending: bool,
    enabled: bool,
) -> Option<usize> {
    let items = cells
        .iter()
        .map(|cell| Segment {
            name: cell.name,
            enabled: enabled && cell.blocked.is_none(),
            tip: cell.blocked.as_deref().filter(|text| !text.is_empty()),
        })
        .collect::<Vec<_>>();
    state_strip(ui, &items, marked, pending).filter(|i| marked != Some(*i))
}

/// The mode, CPU and GPU rows. Returns a choice for the laptop.
fn presets(
    ui: &mut Ui,
    pid: u16,
    battery: bool,
    shown: Shown,
    waiting: &[Choice],
    bank: &mut profile::Bank,
) -> Option<Choice> {
    let modes = cooling::modes(pid)
        .iter()
        .filter(|m| m.shown(battery) && !m.pad)
        .collect::<Vec<_>>();
    let live = shown.live();
    let mut chosen = None;
    let next = waiting.iter().find_map(|c| match c {
        Choice::Mode(code) => Some(*code),
        _ => None,
    });
    let cells = modes
        .iter()
        .map(|m| Cell {
            name: tr(m.name),
            blocked: match live {
                Some(v) => refusal(v, &Choice::Mode(m.code(false))),
                None => cooling::unavailable(pid, m.code(false)).map(|text| tr(text).into()),
            },
        })
        .collect::<Vec<_>>();
    let marked = match (shown, next) {
        (Shown::Live(_), Some(code)) => modes.iter().position(|m| m.code(false) == code),
        (Shown::Live(v), None) => modes.iter().position(|m| m.code(battery) == v.code),
        (Shown::Saved, _) => modes.iter().position(|m| m.code(false) == bank.mode),
        (Shown::Unknown, _) => None,
    };
    if let Some(i) = strip(ui, &cells, marked, next.is_some(), shown != Shown::Unknown) {
        let code = modes[i].code(false);
        match shown {
            Shown::Live(_) => chosen = Some(Choice::Mode(code)),
            _ => bank.mode = code,
        }
    }
    let Ok(m) = bank.definition(pid, battery) else {
        return chosen;
    };
    if !m.levels || live.is_some() && marked.is_none() {
        return chosen;
    }
    let mut tune = bank.tuning();
    let reported = live.filter(|_| next.is_none()).and_then(|v| v.levels);
    for (idx, kind) in ["CPU", "GPU"].into_iter().enumerate() {
        ui.push_id(kind, |ui| {
            ui.label(kind);
            let wanted = waiting.iter().find_map(|c| match c {
                Choice::Level(i, level) if *i == idx => Some(*level),
                _ => None,
            });
            let names = m.level_names(idx);
            let single_high = |level: u8| {
                let mut pair = starting_levels(m, tune.levels, None);
                pair[idx] = level;
                (live.is_none() && !m.allows_levels(pair))
                    .then(|| tr("Only one processor can use High at a time.").to_owned())
            };
            let mut cells = names
                .iter()
                .zip(0..)
                .map(|(name, level)| Cell {
                    name: tr(name),
                    blocked: live
                        .filter(|_| next.is_none())
                        .and_then(|v| refusal(v, &Choice::Level(idx, level)))
                        .or_else(|| single_high(level)),
                })
                .collect::<Vec<_>>();
            // Another program can set a level that this laptop does not offer.
            let last = names.len() as u8;
            if reported.is_some_and(|v| v[idx] >= last) {
                cells.push(Cell {
                    name: tr("Other"),
                    blocked: Some(String::new()),
                });
            }
            let marked = match shown {
                Shown::Unknown => None,
                Shown::Live(_) if next.is_none() => {
                    wanted.or_else(|| reported.map(|v| v[idx].min(last)))
                }
                _ => tune.levels.map(|v| v[idx]),
            }
            .map(usize::from);
            let enabled = shown != Shown::Unknown && next.is_none();
            let pending = wanted.is_some() || next.is_some();
            if let Some(i) = strip(ui, &cells, marked, pending, enabled) {
                if live.is_some() {
                    chosen = Some(Choice::Level(idx, i as u8));
                } else {
                    let mut pair = starting_levels(m, tune.levels, None);
                    pair[idx] = i as u8;
                    tune.levels = Some(pair);
                }
            }
        });
    }
    if live.is_none() && tune != bank.tuning() {
        bank.settings.insert(bank.mode, tune);
    }
    chosen
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum FanRow {
    Auto,
    Fixed,
    Curve,
    Max,
}
impl From<Fan> for FanRow {
    fn from(fan: Fan) -> Self {
        match fan {
            Fan::Auto => Self::Auto,
            Fan::Fixed => Self::Fixed,
            Fan::Curve => Self::Curve,
        }
    }
}
/// What the fans do now. Nothing if the laptop did not report Max fan.
fn running(live: Setting, following: Option<&Status>) -> Option<FanRow> {
    if live.max_fan_on() {
        Some(FanRow::Max)
    } else if live.fan_warning().is_some() {
        None
    } else if following.is_some_and(|s| s.curve) {
        Some(FanRow::Curve)
    } else if live.fixed() {
        Some(FanRow::Fixed)
    } else {
        Some(FanRow::Auto)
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

struct FanView<'a> {
    pid: u16,
    mode: &'a Mode,
    battery: bool,
    shown: Shown,
    waiting: &'a [Choice],
    following: Option<&'a Status>,
    speeds: &'a str,
}
/// The fan row and the editor of the marked control. Returns a choice for the
/// laptop. Edits in the slider and the curve go to `tune` in every view.
fn fans(ui: &mut Ui, view: &FanView, tune: &mut Tuning) -> Option<Choice> {
    let FanView {
        pid,
        mode: m,
        battery,
        shown,
        waiting,
        ..
    } = *view;
    let live = shown.live();
    let reason = automatic_only(pid, m, battery);
    let factory = profile::factory(pid, m.code(false)).filter(|_| reason.is_none());
    let limits = live.and_then(|v| v.limits);
    let bounds = limits.unwrap_or(m.reference);
    let new_mode = waiting.iter().any(|c| matches!(c, Choice::Mode(_)));
    let wanted = waiting.iter().find_map(|c| match c {
        Choice::Auto => Some(FanRow::Auto),
        Choice::Fixed(_) => Some(FanRow::Fixed),
        Choice::Curve(_) => Some(FanRow::Curve),
        Choice::Max => Some(FanRow::Max),
        _ => None,
    });
    let marked = match shown {
        Shown::Unknown => None,
        Shown::Saved => Some(tune.control.into()),
        // A curve does not start by itself with its mode.
        Shown::Live(_) if new_mode => Some(match tune.control {
            Fan::Curve => FanRow::Auto,
            fan => fan.into(),
        }),
        Shown::Live(v) => wanted.or_else(|| running(v, view.following)),
    };
    let mut rows = vec![FanRow::Auto, FanRow::Fixed];
    if factory.is_some() || marked == Some(FanRow::Curve) {
        rows.push(FanRow::Curve);
    }
    // Max fan belongs to the laptop. There is nothing to save.
    if live.is_some() && (cooling::can_start_max_fan(pid) || marked == Some(FanRow::Max)) {
        rows.push(FanRow::Max);
    }
    let choice = |row| match row {
        FanRow::Auto => Some(Choice::Auto),
        FanRow::Fixed => {
            let saved = tune.fixed.filter(|n| bounds.allows((n / 100) as u8));
            Some(Choice::Fixed(
                saved.unwrap_or(u16::from(bounds.default) * 100),
            ))
        }
        FanRow::Curve => tune
            .curve
            .clone()
            .or_else(|| factory.cloned())
            .map(Choice::Curve),
        FanRow::Max => Some(Choice::Max),
    };
    let cells = rows
        .iter()
        .map(|&row| Cell {
            name: match row {
                FanRow::Auto => tr("Auto"),
                FanRow::Fixed => tr("Fixed"),
                FanRow::Curve => tr("Curve"),
                FanRow::Max => tr("Max"),
            },
            blocked: match live {
                Some(_) if new_mode => None,
                Some(v) => choice(row).map_or(Some(String::new()), |c| refusal(v, &c)),
                None => reason.clone().filter(|_| row != FanRow::Auto),
            },
        })
        .collect::<Vec<_>>();
    let at = marked.and_then(|row| rows.iter().position(|r| *r == row));
    let enabled = shown != Shown::Unknown && !new_mode;
    let pending = wanted.is_some() || new_mode;
    let mut chosen = None;
    if let Some(i) = strip(ui, &cells, at, pending, enabled) {
        if live.is_some() {
            chosen = choice(rows[i]);
        } else {
            match choice(rows[i]) {
                Some(Choice::Fixed(rpm)) => {
                    tune.control = Fan::Fixed;
                    tune.fixed.get_or_insert(rpm);
                }
                Some(Choice::Curve(curve)) => {
                    tune.control = Fan::Curve;
                    tune.curve = Some(curve);
                }
                _ => tune.control = Fan::Auto,
            }
        }
    }
    if !view.speeds.is_empty() {
        caption(ui, view.speeds);
    }
    if reason.is_some() || new_mode {
        return chosen;
    }
    match marked {
        Some(FanRow::Fixed) => {
            let rpm = tune.fixed.get_or_insert(u16::from(bounds.default) * 100);
            let range = u16::from(bounds.min) * 100..=u16::from(bounds.max) * 100;
            let mut display = (*rpm).clamp(*range.start(), *range.end());
            let enabled = live.is_none() || limits.is_some();
            if amount(ui, "fixed-fans", &mut display, range, 100, " RPM", enabled) {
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
        Some(FanRow::Curve) => {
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
        _ => (),
    }
    chosen
}

/// A finished drag in the speed slider or the curve.
fn adjusted(old: &Tuning, new: &Tuning) -> Option<Choice> {
    if old.curve != new.curve {
        new.curve.clone().map(Choice::Curve)
    } else if old.fixed != new.fixed {
        new.fixed.map(Choice::Fixed)
    } else {
        None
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
        let controller = self
            .hardware
            .fan_rules
            .get(&pid)
            .filter(|_| connected)
            .cloned();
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
        let live = live.filter(|_| !stale);
        // A running session reports by itself.
        if connected && controller.is_none() && full {
            self.keep_fresh(ui, pid, laptop::PERFORMANCE, supply, live.is_some());
        } else if controller.is_some() {
            self.hardware.laptop.outdate_notice();
        }
        let value = controller.as_ref().map(|s| s.setting).or(live);
        let key = profile::key();
        let saved = laptop::saved_plan(pid, value, |k| form.get(k));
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
        let free = self.laptop_free(pid) && self.confirmation.is_none();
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
            let start = blade
                .zip(pad)
                .zip(live)
                .filter(|_| blocked.is_none() && free);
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
        let in_use = connected && actual.is_none_or(|s| (s == Source::Battery) == battery);
        let shown = match value.filter(|v| v.battery == battery) {
            _ if !in_use => Shown::Saved,
            Some(v) => Shown::Live(v),
            None => Shown::Unknown,
        };
        // During a drag the draft holds the plan. Otherwise start from what
        // the laptop reports, so a saved value can never look like a live one.
        let dragging = form.draft.contains_key(&key);
        let waiting = if shown.live().is_some() {
            self.hardware.laptop.waiting(pid, battery)
        } else {
            vec![]
        };
        let mut plan = saved.clone();
        if let Shown::Live(v) = shown
            && !dragging
        {
            if let Some(s) = &controller {
                *plan.at(battery) = s.plan.bank(battery).clone();
            }
            plan = laptop::reported(&plan, v, controller.as_ref().is_some_and(|s| s.curve));
            for choice in &waiting {
                choice.record(plan.at(battery), v);
            }
        }
        let before = plan.clone();
        let bank = plan.at(battery);
        let mut chosen = None;
        if full {
            ui.add_space(6.);
            chosen = presets(ui, pid, battery, shown, &waiting, bank);
        }
        // Without a known mode there is no telling what its fans can do.
        let known =
            shown.live().is_none_or(|v| laptop::current(v).is_some()) || !waiting.is_empty();
        if (!full || !profile::graph(pid))
            && known
            && let Ok(m) = bank.definition(pid, battery)
        {
            if full {
                ui.add_space(12.);
                ui.label(tr("FAN CONTROL"));
            }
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
                .filter(|_| shown.live().is_some())
                .map_or_else(String::new, |rpm| readout(rpm, temps));
            let mut tune = bank.tuning();
            let view = FanView {
                pid,
                mode: m,
                battery,
                shown,
                waiting: &waiting,
                following: controller.as_ref(),
                speeds: &speeds,
            };
            let row = ui
                .push_id(("tuning", m.code(false), battery), |ui| {
                    fans(ui, &view, &mut tune)
                })
                .inner;
            chosen = chosen.or(row);
            if tune != bank.tuning() {
                bank.settings.insert(bank.mode, tune);
            }
        }
        if before != plan {
            if let Err(e) = plan.validate(pid) {
                caption(ui, notice(e.to_string()));
                return;
            }
            let edit = Preference::Cooling(Box::new(plan.clone()));
            if shown == Shown::Saved {
                form.set(key.clone(), edit);
            } else {
                form.draft.insert(key.clone(), edit);
            }
        }
        let done =
            hardware::completed_edit(ui, ui.id().with(("thermal", id)), before, plan.clone())
                .filter(|old| *old != plan);
        if let Shown::Live(v) = shown {
            if let Some(old) = done {
                chosen = chosen.or_else(|| {
                    adjusted(&old.bank(battery).tuning(), &plan.bank(battery).tuning())
                });
            }
            // The draft only carries a drag from frame to frame.
            if !ui.input(|i| i.pointer.primary_down()) {
                form.draft.remove(&key);
            }
            if let Some(choice) = chosen.filter(|_| ui.is_enabled()) {
                self.choose_performance(v, choice);
                ui.ctx().request_repaint();
            }
        } else if done.is_some() {
            self.save_completed_preferences(p, form, std::slice::from_ref(&key));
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
        } else if let Some(v) = live {
            Reading::Ready(v)
        } else if stale {
            Reading::Stale
        } else if let Some(failed) = failure() {
            failed
        } else if self.hardware.message.is_empty()
            || self.hardware.pending_read(pid)
            || self.hardware.laptop.glancing()
        {
            Reading::Busy
        } else {
            Reading::Failed(self.hardware.message.clone())
        };
        let note = note(&View {
            pid,
            full,
            battery,
            profile: &profile_name,
            saved: &saved,
            reading: state,
            following: controller.as_ref(),
            refused: self
                .hardware
                .laptop
                .notice(pid, laptop::PERFORMANCE)
                .filter(|_| connected && shown != Shown::Saved),
        });
        if let Some(text) = note {
            ui.add_space(4.);
            caption(ui, text);
        }
        if !full {
            return;
        }
        if controller.is_some() {
            if ui
                .add_enabled_ui(self.pending.is_none(), |ui| {
                    command(ui, tr("Stop following"))
                })
                .inner
                .clicked()
            {
                self.hardware.laptop.follow_requested();
                self.send(Job::Cooling(Box::new(Request {
                    pid,
                    profile: profile_name,
                    plan: None,
                })));
            }
        } else if let Some(v) = live
            && v.fan_warning().is_none()
            && waiting.is_empty()
        {
            // Start from the state the strips show for the source in use.
            let plan = laptop::reported(&saved, v, false);
            let refused = plan.validate_follow(pid).err();
            let clicked = ui
                .add_enabled_ui(free && refused.is_none(), |ui| {
                    command(ui, tr("Follow power changes"))
                })
                .inner
                .clicked();
            if let Some(e) = refused {
                caption(ui, notice(e.to_string()));
            } else if clicked {
                self.hardware.laptop.follow_requested();
                self.confirmation = Some(Job::Cooling(Box::new(Request {
                    pid,
                    profile: profile_name,
                    plan: Some((Policy::Follow(plan), v)),
                })));
            }
        }
    }
}
