//! Stored switches and local activation are separate operations. Neither
//! creates a profile slot or changes the device operating mode.
use super::*;
use crate::catalog::onboard::{Inventory as Slots, Request, Response};
use crate::link::commands;
use anyhow::{bail, ensure};

/// A user-selected local mouse profile. Never turn a live selection into
/// an Area::All write, even if the current slot is linked to another profile.
#[derive(Debug, PartialEq, Eq)]
pub struct Local {
    pub pid: u16,
    pub from: Slot,
    pub profile: Profile,
    pub macros: Vec<Sequence>,
}

impl Local {
    pub fn prepare(pid: u16, from: Slot, library: &Library, name: &str) -> Result<Self> {
        ensure!(
            !Profile::reserved_name(name) && !library.onboard.values().any(|s| s == name),
            "Select an unlinked local profile"
        );
        let profile = library
            .profiles
            .iter()
            .find(|p| p.target == Target::Mouse && p.name == name)
            .context("Local mouse profile no longer exists")?;
        profile.device_keys_ready()?;
        let mut macros = Vec::new();
        for m in &library.macros {
            if profile.local_names().any(|n| n == &m.name) {
                macros.push(
                    m.playable(&library.macros)
                        .with_context(|| format!("Cannot activate “{}”", m.name))?
                        .into_owned(),
                );
            }
        }
        Ok(Self {
            pid,
            from,
            profile: profile.clone(),
            macros,
        })
    }

    pub(super) fn apply(
        &self,
        link: &mut Link,
        upload: bool,
        active: &mut Option<LocalState>,
    ) -> Result<Option<KeyRead>> {
        ensure!(
            link.pid == self.pid && self.profile.target == Target::Mouse,
            "Mouse connection changed. Select the profile again."
        );
        let mut p = self.profile.clone();
        [p.hz, p.game_hz] = p.rates(self.pid);
        let mut check = link.prepare_apply(Area::Keys, &p)?;
        check.pin_live(link, &self.from)?;
        let dpi = p.stages[p.active];
        ensure!(
            sensitivity::Sensor::new(self.pid)
                .is_some_and(|s| s.accepts(sensitivity::Action::Clutch(dpi))),
            "Unsupported profile DPI"
        );
        if p.local_names().next().is_some()
            && let MacroResolution::UploadRequired =
                link.resolve_for_apply(&check, &mut p, &self.macros, upload)?
        {
            return Ok(None);
        }
        *active = LocalState::switch(link, &check, &self.from, &p, active.as_ref(), Some(dpi))?;
        let resolved = self
            .profile
            .maps
            .iter()
            .filter(|(_, b)| {
                b.kind == ActionKind::SavedSetting || b.kind.is_macro() && b.value == 0
            })
            .map(|(&k, _)| (k, p.maps[&k].clone()))
            .collect();
        Ok(Some(KeyRead::Applied {
            resolved,
            local: self.macros.clone(),
        }))
    }
}

#[derive(Clone, Debug)]
pub struct Switch {
    pub pid: u16,
    pub target: Slot,
    pub from: Option<Slot>,
    pub mouse: bool,
    pub resume_only: bool,
    pub rule: Option<Box<Profile>>,
}

pub enum Active {
    Mouse(Box<Snapshot>),
    Catalog(Slots),
}

pub struct Switched {
    pub previous: Slot,
    pub selected: Slot,
    pub active: Active,
}

impl Switch {
    fn check(&self, active: &Slot, destination: &Slot) -> Result<()> {
        ensure!(
            self.from.as_ref().is_none_or(|old| old.matches(active)),
            "The active profile changed. Choose the profile again."
        );
        ensure!(
            self.target.matches(destination),
            "The stored profile changed. Check Onboard profiles before switching."
        );
        ensure!(
            !self.resume_only || active == destination,
            "The mouse switched again"
        );
        Ok(())
    }
}

fn select_existing(
    link: &mut Link,
    ticket: &Switch,
    live: &mut crate::live_effects::LiveEffects,
) -> Result<(Slot, Slot)> {
    ensure!(
        ticket.pid == link.pid && matches!(link.pid, DOCK | DONGLE | WIRED),
        "Mouse connection changed"
    );
    link.verify()?;
    ensure!(
        link.onboard_mode()? == 0,
        "The mouse is in driver mode. Activate standalone operation in Onboard profiles first."
    );
    let old = link.slot()?;
    let id = ticket.target.id;
    let slots = link.onboard_ids()?;
    ensure!(
        slots.contains(&old) && slots.contains(&id),
        "One of these profiles is no longer on the mouse."
    );
    let before = link.mouse_key(old)?;
    let dest = if id == old {
        before.clone()
    } else {
        link.mouse_key(id)?
    };
    ticket.check(&before, &dest)?;
    if old != id {
        live.end_games(link, &Default::default())?;
        live.stop_preview(link, None)?;
    }
    link.verify()?;
    ensure!(
        link.slot()? == old && link.onboard_mode()? == 0,
        "Profile or mode changed during selection"
    );
    if old != id {
        // A lost write acknowledgement must never issue a second switch.
        let sent = commands::ACTIVE_SLOT.write(link, 1, &[id]);
        if let Err(reason) = link.confirm(|l| Ok(l.slot()? == id), "Profile switch") {
            return Err(sent.err().unwrap_or(reason))
                .context("The device did not confirm the profile switch");
        }
    }
    link.verify()?;
    ensure!(
        link.slot()? == id && link.mouse_key(id)? == dest,
        "Profile identity changed during selection"
    );
    Ok((before, dest))
}

impl Session {
    pub(super) fn switch_profile(&mut self, mut ticket: Switch) -> Result<Switched> {
        if !ticket.mouse {
            let pid = ticket.pid;
            let Response::Inventory(inv) = self
                .extra
                .get(pid)
                .memory(&self.radios, Request::Inspect(pid))?
            else {
                bail!("No profile inventory")
            };
            ensure!(
                !inv.driver,
                "Open Onboard profiles and choose Activate standalone before switching."
            );
            let previous = inv.key(inv.active)?;
            let selected = inv.key(ticket.target.id)?;
            ticket.check(&previous, &selected)?;
            let next = if previous == selected {
                if !ticket.resume_only
                    && let Some(local) = self.extra.local.get(&pid)
                {
                    local.release(pid, &self.radios, selected.id)?;
                }
                inv
            } else {
                let Response::Switched(now) = self
                    .extra
                    .get(pid)
                    .memory(&self.radios, Request::Activate(inv, selected.id))?
                else {
                    bail!("Profile switch was not confirmed")
                };
                now
            };
            ensure!(
                next.key(next.active)? == selected,
                "Unexpected profile after switching"
            );
            self.extra.local.remove(&pid);
            return Ok(Switched {
                previous,
                selected,
                active: Active::Catalog(next),
            });
        }
        let l = self.link.as_mut().context("Connect the mouse first")?;
        ensure!(
            l.pid == ticket.pid && self.observed_slot == Some(l.slot()?),
            "The connected mouse or profile changed."
        );
        let rules = ticket.rule.take().map(|p| {
            let mut r = *p;
            [r.hz, r.game_hz] = r.rates(ticket.pid);
            r.eco_hz = r.eco_hz.min(r.hz);
            r
        });
        if let Some(p) = &rules {
            let supported = l.polling_route().rates;
            ensure!(
                supported.contains(&p.hz)
                    && (!p.smart || supported.contains(&p.game_hz))
                    && (!p.eco || supported.contains(&p.eco_hz)),
                "The saved polling rule is unavailable on this connection."
            );
        }
        let (previous, selected) = select_existing(l, &ticket, &mut self.live)?;
        let changed = previous != selected;
        if changed {
            self.forget_slot();
        } else if !ticket.resume_only
            && let Some(active) = &self.local_profile
        {
            active.release(l, &selected)?;
            self.local_profile = None;
        }
        let l = self.link.as_mut().unwrap();
        let mut snap = l.snapshot(true)?;
        l.verify()?;
        ensure!(
            snap.slot == selected.id
                && l.slot()? == selected.id
                && l.mouse_key(selected.id)? == selected,
            "The profile changed before the device read finished."
        );
        let polling_route = l.polling_route();
        self.remember_snapshot(polling_route, &snap);
        if let Some(p) = rules {
            let current = self.rate.context(
                "Profile active. Check the polling rate before resuming automatic rules.",
            )?;
            // The dock's selector is shared. Returning from a high-rate profile
            // must also restore a second profile that has no automatic rules.
            self.policy = (p.smart || p.eco || current.hz != p.hz).then_some(p);
        }
        snap.rules = self.lighting.options();
        self.live.overlay(&mut snap.profile);
        self.overlay_policy(&mut snap);
        Ok(Switched {
            previous,
            selected,
            active: Active::Mouse(Box::new(snap)),
        })
    }

    pub(super) fn overlay_policy(&self, s: &mut Snapshot) {
        if let Some(policy) = &self.policy {
            s.cap_threshold = policy.eco.then_some(policy.low);
            s.profile.eco = policy.eco;
            s.profile.eco_hz = policy.eco_hz;
            s.profile.smart = policy.smart;
            s.profile.game_hz = policy.game_hz;
            s.profile.games.clone_from(&policy.games);
            s.profile.hz = policy.hz;
        }
    }
}
