//! Navigation follows the actual firmware list. IDs can have gaps and
//! the order need not be numeric. Releasing a held map must target the
//! same profile, same map records and same temporary selection.
use super::*;
use crate::bindings::keymaps::Action;
use crate::catalog::onboard::{Inventory, Request, Response, joystick::PID, keymap::Maps};
use anyhow::{bail, ensure};

pub(super) struct Temporary {
    inventory: Inventory,
    maps: Maps,
    before: u8,
    trigger: u8,
    start: Instant,
}

impl Temporary {
    pub fn pressed(&self) -> bool {
        self.start.elapsed() < Duration::from_secs(120)
            && crate::controls::pressed(self.trigger).unwrap_or(false)
    }
    fn restore(self, session: &mut Session) -> Result<u8> {
        ensure!(session.usb.contains(&PID), "The keypad disconnected.");
        // Request::Keymaps verifies both inventory and Maps immediately before
        // issuing the switch. Never override another change on key release.
        let Response::Keymaps(_, maps, true) = session.extra.get(PID).memory(
            &session.radios,
            Request::Keymaps(self.inventory, Some((self.maps, self.before))),
        )?
        else {
            bail!("No keymap reply")
        };
        ensure!(
            maps.active == self.before,
            "Keymap restoration was not confirmed."
        );
        Ok(maps.active)
    }
}
impl Session {
    pub(super) fn end_keymap(&mut self, send: &impl Fn(Reply)) {
        if let Some(held) = self.held_map.take() {
            match held.restore(self) {
                Ok(id) => send(Reply::MapStatus(PID, id, false)),
                Err(e) => send(Reply::Error(format!(
                    "Could not restore the previous keymap. Check Onboard profiles. {e:#}"
                ))),
            }
        }
    }
    pub(super) fn check_keymap(&self, job: &Job) -> Result<()> {
        if self.held_map.is_none() {
            return Ok(());
        }
        let edits = match job {
            Job::SelectMap(pid, ..) => *pid == PID,
            Job::Button(target, Some(_)) => target.pid == PID,
            Job::Switch(t) => t.pid == PID,
            Job::Memory(r) => r.pid() == PID && !matches!(r, Request::Inspect(_)),
            _ => false,
        };
        ensure!(!edits, "Release the keymap shortcut and try again.");
        Ok(())
    }
    pub(super) fn select_map(
        &mut self,
        pid: u16,
        slot: Slot,
        action: Action,
        trigger: u8,
    ) -> Result<Reply> {
        ensure!(
            pid == PID && self.usb.contains(&pid),
            "Connect the keypad before switching keymaps."
        );
        ensure!(
            self.held_map.is_none() && action.valid(0),
            "Invalid keymap change."
        );
        let momentary = matches!(action, Action::Hold(_));
        if momentary && !crate::controls::pressed(trigger)? {
            return Ok(Reply::Acknowledged);
        }
        let device = self.extra.get(pid);
        let Response::Inventory(inv) = device.memory(&self.radios, Request::Inspect(pid))? else {
            bail!("No slot inventory")
        };
        ensure!(
            !inv.driver && slot.matches(&inv.key(inv.active)?),
            "Activate the linked profile in standalone mode before switching keymaps."
        );
        let Response::Keymaps(inv, current, _) =
            device.memory(&self.radios, Request::Keymaps(inv, None))?
        else {
            bail!("No keymaps")
        };
        let before = current.active;
        let ids = current.entries.iter().map(|e| e.id).collect::<Vec<_>>();
        let target = action.target(before, &ids)?;
        if target == before || (momentary && !crate::controls::pressed(trigger)?) {
            return Ok(Reply::Acknowledged);
        }
        let reply = device.memory(&self.radios, Request::Keymaps(inv, Some((current, target))))?;
        if momentary {
            let Response::Keymaps(inventory, maps, true) = reply else {
                bail!("No keymap confirmation")
            };
            self.held_map = Some(Temporary {
                inventory,
                maps,
                before,
                trigger,
                start: Instant::now(),
            });
            return Ok(Reply::MapStatus(pid, target, true));
        }
        Ok(Reply::Memory(pid, Ok(reply)))
    }
}
