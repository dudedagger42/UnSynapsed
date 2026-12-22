//! USB and wireless presence are different signals. Consume one restore per
//! arrival, even if the device rejects a write or another controller edits it.
use super::*;
use crate::catalog::{
    PRODUCTS, audio_presence,
    audio_restore::{Edit, Request, Saved},
    units::Unit,
};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

struct Watch {
    unit: Unit,
    online: Option<bool>,
    check_at: Instant,
    checking: bool,
    due: bool,
    error: Option<String>,
}
impl Watch {
    fn new(unit: Unit) -> Self {
        Self {
            unit,
            online: None,
            check_at: Instant::now(),
            checking: false,
            due: true,
            error: None,
        }
    }
    fn ready(&self, probe: bool, now: Instant) -> bool {
        if self.checking {
            return false;
        }
        if probe {
            self.check_at <= now || (self.due && self.online == Some(true))
        } else {
            self.due
        }
    }
    fn observe(&mut self, online: bool) {
        if !online {
            self.due = true;
        }
        self.online = Some(online);
        self.error = None;
    }
}

#[derive(Default)]
pub(super) struct State {
    watches: BTreeMap<u16, Watch>,
    pub edit: Option<Edit>,
}
impl State {
    pub fn observe(&mut self, devices: &BTreeMap<u16, Unit>) {
        self.watches
            .retain(|pid, w| devices.get(pid) == Some(&w.unit));
        for (&pid, &u) in devices {
            if crate::catalog::audio_restore::supported(pid) {
                self.watches.entry(pid).or_insert_with(|| Watch::new(u));
            }
        }
    }
    fn get(&mut self, unit: Unit) -> Option<&mut Watch> {
        self.watches.get_mut(&unit.pid).filter(|w| w.unit == unit)
    }
    pub fn presence(&mut self, unit: Unit, result: Result<bool, String>) {
        let Some(w) = self.get(unit) else { return };
        w.checking = false;
        w.check_at = Instant::now() + Duration::from_secs(4);
        match result {
            Ok(online) => {
                if w.online != Some(online) {
                    w.observe(online);
                }
            }
            // A timeout does not rearm a restore or imply disconnection.
            Err(e) if w.due => w.error = Some(e),
            Err(_) => {}
        }
    }
}

impl App {
    fn headset_profile(&self, pid: u16) -> &str {
        self.library
            .products
            .get(&PRODUCTS[&pid].model)
            .map_or("Default", |s| s.selected.as_str())
    }
    fn saved_headset(&self, unit: Unit) -> Option<&Saved> {
        let device = self.headset_settings().get(&unit.folder())?;
        if device.pid != unit.pid {
            return None;
        }
        device.profiles.get(self.headset_profile(unit.pid))
    }
    pub(super) fn headset_edit(&self, job: &Job) -> Option<Edit> {
        let Job::Change(c) = job else { return None };
        let unit = self.headsets.watches.get(&c.pid)?.unit;
        Edit::new(unit, self.headset_profile(c.pid).into(), *c)
    }
    pub(super) fn confirm_headset_edit(&mut self, edit: Edit, reply: &Reply) {
        let Some(w) = self.headsets.get(edit.unit) else {
            return;
        };
        // A foreground edit takes precedence over a delayed wake event.
        w.due = false;
        if let Reply::Controls(pid, Ok(rows)) = reply
            && *pid == edit.unit.pid
        {
            w.observe(true);
            self.save_headset_settings(|book| edit.confirm(rows, book));
        }
    }
    pub(super) fn follow_headset_settings(&mut self, model: u16, old: &str, new: Option<&str>) {
        if self.headset_settings().is_empty() {
            return;
        }
        self.save_headset_settings(|book| {
            book.retain(|_, d| {
                if PRODUCTS.get(&d.pid).is_some_and(|p| p.model == model)
                    && let Some(s) = d.profiles.remove(old)
                    && let Some(name) = new
                {
                    d.profiles.insert(name.into(), s);
                }
                !d.profiles.is_empty()
            })
        });
    }
    pub(super) fn poll_headsets(&mut self, ctx: &Context) {
        if self.headsets.watches.is_empty()
            || self.stopped
            || self.closing
            || self.load_error.is_some()
            || self.import_modal()
            || self.welcome.is_some()
            || self.pending.is_some()
            || self.confirmation.is_some()
            || self.pair.busy()
            || self.switching_busy()
            || self.recorder.is_some()
            || self.writes.in_progress()
            || self.product.memory_busy()
            || ctx.input(|i| i.pointer.primary_down())
        {
            return;
        }
        let now = Instant::now();
        for &pid in &self.hardware.connected {
            let Some(w) = self.headsets.watches.get(&pid) else {
                continue;
            };
            let unit = w.unit;
            let probe = audio_presence::supported(pid);
            if !w.ready(probe, now) {
                continue;
            }
            let request = self.saved_headset(unit).and_then(|s| {
                let fields = self
                    .library
                    .products
                    .get(&PRODUCTS[&pid].model)
                    .and_then(|set| set.settings.get(&set.selected))
                    .and_then(|s| s.get(&pid));
                Request::new(unit, s, fields)
            });
            let request = request.filter(|_| !self.catalog_preview(pid));
            let Some(w) = self.headsets.get(unit) else {
                continue;
            };
            let Some(request) = request else {
                // Changing the selection or enabling a preference is not
                // itself a physical reconnect.
                w.due = false;
                w.check_at = now + Duration::from_secs(4);
                continue;
            };
            if probe && w.check_at <= now {
                if self.worker.submit(Job::HeadsetPresence(unit)).is_err() {
                    self.worker_stopped();
                    return;
                }
                w.checking = true;
                continue;
            }
            if !w.due || (probe && w.online != Some(true)) {
                continue;
            }
            w.due = false;
            self.send(Job::RestoreHeadset(request));
            return;
        }
    }

    pub(super) fn headset_restored(&mut self, unit: Unit, result: Result<usize, String>) {
        let Some(w) = self.headsets.get(unit) else {
            return;
        };
        if let Err(e) = &result {
            w.error = Some(e.clone());
            self.info(format!(
                "{} · Check the headset settings. {e}",
                PRODUCTS[&unit.pid].name
            ));
        }
        if self.hardware.selected == Some(unit.pid) && self.page == Screen::Product {
            self.hardware.queue_read(unit.pid);
        }
    }

    pub(super) fn headset_restore_overview(&mut self, ui: &mut Ui, pid: u16) {
        let Some(w) = self.headsets.watches.get(&pid) else {
            return;
        };
        let unit = w.unit;
        let Some(saved) = self.saved_headset(unit) else {
            caption(
                ui,
                "Changes confirmed by this headset can be restored when it reconnects.",
            );
            return;
        };
        let mut enabled = !saved.paused;
        let changed = ui
            .checkbox(&mut enabled, "Restore headset settings on reconnect")
            .changed();
        caption(
            ui,
            saved.values.keys().cloned().collect::<Vec<_>>().join(" · "),
        );
        if enabled && let Some(e) = &w.error {
            ui.colored_label(Color32::LIGHT_RED, e);
        }
        if changed {
            let name = self.headset_profile(pid).to_owned();
            self.save_headset_settings(|book| {
                if let Some(s) = book
                    .get_mut(&unit.folder())
                    .and_then(|d| d.profiles.get_mut(&name))
                {
                    s.paused = !enabled;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_on_the_same_receiver_rearms_once_and_ignores_timeouts() {
        let u = Unit::new(0x51a, b"receiver", 1);
        let mut state = State::default();
        let receivers = BTreeMap::from([(u.pid, u)]);
        state.observe(&receivers);
        assert!(state.get(u).unwrap().ready(true, Instant::now()));
        state.presence(u, Ok(true));
        let w = state.get(u).unwrap();
        assert!(w.ready(true, Instant::now()));
        w.due = false;
        state.presence(u, Err("busy".into()));
        state.presence(u, Ok(true));
        state.observe(&receivers);
        assert!(!state.get(u).unwrap().due);
        state.presence(u, Ok(false));
        assert!(!state.get(u).unwrap().ready(true, Instant::now()));
        state.presence(u, Ok(true));
        assert!(state.get(u).unwrap().ready(true, Instant::now()));
        let new = Unit::new(u.pid, b"receiver", 2);
        state.observe(&BTreeMap::from([(u.pid, new)]));
        state.presence(u, Ok(true));
        assert_eq!(state.get(new).unwrap().online, None);
        assert!(state.get(new).unwrap().due);
    }
    #[test]
    fn routine_inventory_never_reapplies_wired_settings() {
        let unit = Unit::new(0x533, b"headset", 1);
        let devices = BTreeMap::from([(unit.pid, unit)]);
        let mut state = State::default();
        state.observe(&devices);
        state.get(unit).unwrap().due = false;
        state.observe(&devices);
        assert!(!state.get(unit).unwrap().ready(false, Instant::now()));
        state.observe(&BTreeMap::new());
        state.observe(&devices);
        assert!(state.get(unit).unwrap().ready(false, Instant::now()));
    }
}
