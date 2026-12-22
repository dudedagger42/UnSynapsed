//! A control row can activate an existing hardware slot or local scene.
//! Never create a slot, assign a key or upload a missing macro from playback.
use super::*;
use crate::bindings::switch::{Action, scene_revision};
use anyhow::{Context as _, Result, bail, ensure};

impl State {
    pub(in crate::ui) fn finish_device_step(&mut self, id: RequestId, r: &Reply) {
        let Some((_, request)) = self.device_step.take_if(|(expected, _)| *expected == id) else {
            return;
        };
        let result = match r {
            Reply::Switched(Ok(_)) if !request.action.lighting() => Ok(()),
            Reply::Scene(Ok(_)) if request.action.lighting() => Ok(()),
            Reply::Switched(Err(e)) | Reply::Scene(Err(e)) | Reply::Error(e) => {
                Err(anyhow::anyhow!("{e}"))
            }
            _ => Err(anyhow::anyhow!("Device did not confirm this macro action.")),
        };
        request.complete(result);
    }
}

impl App {
    pub(super) fn perform_macro_control(&mut self, r: playback::controls::Request, focused: bool) {
        if self.hardware.lighting_disabled && r.action.lighting() {
            r.complete(Ok(()));
            return;
        }
        match self.issue_macro_control(&r.action, focused) {
            Ok(id) => self.shortcuts.device_step = Some((id, r)),
            Err(e) => r.complete(Err(e)),
        }
    }
    fn checked_macro_scene(
        &self,
        target: crate::studio::Output,
        name: &str,
        revision: [u8; 32],
    ) -> Result<crate::studio::Program> {
        let scene = self
            .room_scenes()
            .remove(name)
            .context("The selected lighting scene was removed.")?;
        ensure!(
            self.can_play_target(target) && self.scene_supported(&scene, target),
            "Connect the selected lighting device first."
        );
        ensure!(
            scene_revision(&scene)? == revision,
            "The lighting scene changed. Select it again in Macro."
        );
        Ok(scene)
    }
    fn issue_macro_control(&mut self, action: &Action, focused: bool) -> Result<RequestId> {
        ensure!(
            focused && !self.closing && !self.stopped,
            "The target application changed."
        );
        ensure!(
            self.scene_ready()
                && self.shortcuts.device_step.is_none()
                && !self.assignment_pending()
                && self.recorder.is_none()
                && !self.macro_update_open()
                && !self.import_modal()
                && self.profile_removal.is_none()
                && self.profile_name.is_none()
                && !self.updates.modal(),
            "Finish the current device change before running this macro."
        );
        action.validate()?;
        let choice = match action {
            Action::Choose { .. } => bail!("Choose a local target first."),
            Action::Lighting {
                target,
                name,
                revision,
            } => {
                let scene = self.checked_macro_scene(*target, name, *revision)?;
                self.start_scene(name.clone(), [(*target, scene)].into(), false);
                return self.pending.context("Cannot start this scene right now.");
            }
            Action::Profile {
                model,
                slot,
                name,
                scene,
            } => {
                // Check the scene before issuing the first request as well as
                // when the player comes back with the confirmed profile.
                if !self.hardware.lighting_disabled
                    && let Some(s) = scene
                {
                    self.checked_macro_scene(s.target, &s.name, s.revision)?;
                }
                let mut choices = self
                    .stored_choices()
                    .into_iter()
                    .filter(|p| p.model == *model && p.slot == *slot && p.name == *name);
                let found = choices
                    .next()
                    .context("The selected onboard profile changed or the device is offline.")?;
                ensure!(
                    choices.next().is_none(),
                    "The onboard profile is ambiguous."
                );
                found
            }
            Action::Navigate {
                model,
                backward,
                wrap,
            } => {
                let choices = self
                    .stored_choices()
                    .into_iter()
                    .filter(|s| s.model == *model)
                    .collect::<Vec<_>>();
                let first = choices
                    .first()
                    .context("Store profiles on the connected device first.")?;
                let active = if *model == WIRED {
                    self.current_mouse_slot()
                } else {
                    self.switching.identities.get(&first.pid).cloned()
                }
                .context("Refresh the active onboard profile first.")?;
                navigate(&choices, active, *backward, *wrap)?
            }
        };
        self.games.manual(choice.model);
        self.begin_switch(choice);
        self.pending.context("The profile could not be switched.")
    }
}
fn navigate(
    choices: &[switching::Selection],
    active: Slot,
    backward: bool,
    wrap: bool,
) -> Result<switching::Selection> {
    let id = active.id;
    let selection = switching::relative(choices, active, backward)
        .context("Select a linked profile and store at least two profiles first.")?;
    ensure!(
        wrap || (selection.slot.id < id) == backward,
        "No more profiles in this direction. Choose Cycle for wraparound."
    );
    Ok(selection)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn macro_navigation_respects_boundaries_and_identity() -> Result<()> {
        let choices = [1, 3].map(|id| switching::Selection {
            pid: 7,
            model: 7,
            name: id.to_string(),
            slot: Slot::named(id, "linked"),
            origin: switching::Origin::Manual,
            from: None,
        });
        let a = choices[0].slot.clone();
        let b = choices[1].slot.clone();
        assert_eq!(navigate(&choices, a.clone(), false, false)?.slot, b);
        assert_eq!(navigate(&choices, b.clone(), false, true)?.slot, a);
        assert_eq!(navigate(&choices, a.clone(), true, true)?.slot, b);
        assert!(navigate(&choices, b, false, false).is_err());
        assert!(navigate(&choices, a, true, false).is_err());
        assert!(navigate(&choices, Slot::named(1, "other"), true, true).is_err());
        Ok(())
    }
}
