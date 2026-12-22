//! Snapshot a single saved profile without activating or claiming its slot.
use super::*;
use crate::device::flash::assignment_location;
use std::collections::BTreeSet;

impl Link {
    /// Called after verifying the source device. A missing or unsupported
    /// macro can be omitted with a warning. An unstable inventory cannot.
    pub fn export_macros(
        &mut self,
        ids: &BTreeSet<u16>,
        library: &mut Library,
    ) -> Result<BTreeMap<u16, Result<String>>> {
        let mut names = BTreeMap::new();
        if ids.is_empty() {
            return Ok(names);
        }
        let available = self.macro_ids()?;
        for &id in ids {
            let result = (|| {
                ensure!(available.contains(&id), "Missing macro {id}");
                let mut seq = self.read_macro_body(id)?;
                seq.validate_structure()?;
                if seq.name.len() > 99 {
                    seq.name = format!("Onboard macro {id}");
                }
                let index = library.merge_one(seq);
                Ok(library.macros[index].name.clone())
            })();
            names.insert(id, result);
        }
        ensure!(
            available == self.macro_ids()?,
            "Macro inventory changed during export. Try again."
        );
        Ok(names)
    }

    pub fn export_onboard(&mut self, slot: u8) -> Result<(Library, Vec<String>)> {
        ensure!(
            matches!(self.pid, WIRED | DONGLE | DOCK) && (1..=5).contains(&slot),
            "Invalid mouse profile source"
        );
        self.verify()?;
        ensure!(self.onboard_ids()?.contains(&slot), "Slot {slot} is empty");
        let key = self.mouse_key(slot)?;
        let mut warnings = vec![];
        let mut profile = self.stored_profile(&key, &mut warnings)?;
        let model = route(self.pid).model;
        let buttons = self.keys()?;
        ensure!(!buttons.is_empty(), "Missing button inventory");
        for &id in &buttons {
            if !model.has_key(id) {
                warnings.push(format!("Skipped unrecognized button {id}."));
                continue;
            }
            for button in [u16::from(id), 256 + u16::from(id)] {
                // The primary click cannot be replaced in imported profiles.
                if button == 1 {
                    continue;
                }
                let raw = self
                    .key(slot, button)
                    .with_context(|| assignment_location(model, slot, button))?;
                if let Some(binding) = Binding::from_report(&raw).filter(|a| {
                    !matches!(
                        a.kind,
                        ActionKind::Controller | ActionKind::NativeDefault | ActionKind::Perfect180
                    ) && (a.kind != ActionKind::ScrollStage || matches!(a.value, 4 | 5))
                }) {
                    profile.maps.insert(button, binding);
                } else {
                    warnings.push(format!(
                        "Skipped unsupported action on {}.",
                        assignment_location(model, slot, button)
                    ));
                }
            }
        }

        // Hardware IDs are mutable. Bring over the actual referenced events
        // once per ID and keep only portable names in the exported profile.
        let mut library = Library::default();
        let ids = profile
            .maps
            .values()
            .filter(|a| a.kind.is_macro())
            .map(|a| a.value)
            .collect();
        let names = self.export_macros(&ids, &mut library)?;
        profile.maps.retain(|&button, action| {
            if !action.kind.is_macro() {
                return true;
            }
            match &names[&action.value] {
                Ok(name) => {
                    profile.macro_names.insert(button, name.clone());
                    action.value = 0;
                    true
                }
                Err(error) => {
                    warnings.push(format!(
                        "Skipped {} · {error:#}",
                        assignment_location(model, slot, button)
                    ));
                    false
                }
            }
        });
        self.verify()?;
        ensure!(
            self.onboard_ids()?.contains(&slot)
                && self.mouse_key(slot)? == key
                && self.keys()? == buttons,
            "The onboard profile changed during export. Try again."
        );
        profile.validate(&self.polling_route())?;
        library.profiles.push(profile);
        Ok((library, warnings))
    }
}

#[cfg(any(test, feature = "test-support"))]
pub use tests::mouse;
#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
mod tests {
    use super::*;
    use crate::link::Transport;

    struct Saved {
        slot: u8,
        changed: bool,
        reads: u8,
        reply: [u8; 90],
    }
    impl Transport for Saved {
        fn send(&mut self, packet: &[u8; 90]) -> Result<()> {
            let slot = self.slot;
            let [class, op] = [packet[6], packet[7]];
            assert!(op >= 128, "Unexpected write");
            let mut d = packet[8..8 + packet[5] as usize].to_vec();
            if matches!(
                (class, op),
                (0, 0x8e) | (4, 0x86) | (7, 0x93) | (15, _) | (2, 0x8c)
            ) {
                assert_eq!(d[0], slot);
            }
            match (class, op) {
                (4, 0x85) if d[0] == 0 => d = vec![0, 3, 32, 3, 32, 0, 0],
                (4, 0x85) => d = vec![slot, 6, 64, 7, 8, 0, 0],
                (5, 0x8a) => d = vec![5],
                (5, 0x80) => d = vec![2],
                (5, 0x81) => d = vec![5, 1, 3],
                (5, 0x88) => {
                    assert_eq!(d[0], 3);
                    if d[2] == 0 {
                        self.reads += 1;
                        d[5] = if self.changed { self.reads } else { 1 };
                        d[21..25].copy_from_slice(b"Work");
                    }
                }
                (4, 0x86) => d = vec![slot, 1, 1, 1, 6, 64, 7, 8, 0, 0],
                (0, 0x8e) | (2, 0xb0 | 0xa3 | 0xa2) => d[1] = 2,
                (2, 0x96 | 0x97) => d[1] = 1,
                (21, 0x8b) => d[1] = 7,
                (7, 0x93) => d[2] = 2,
                (15, 0x84) => d[2] = 255,
                (15, 0x82) => d = vec![0, d[1], 1, 0, 0, 1, 0, 255, 0],
                (2, 0x84) => d = vec![2, 1, 64],
                (2, 0x8c) if d[1] == 1 => d[3] = 0xff,
                (2, 0x8c) if slot == 3 => d[3..8].copy_from_slice(&[3, 3, 0, 9, 2]),
                (2, 0x8c) => d[3..7].copy_from_slice(&[2, 2, 0, 4]),
                (6, 0x80) => d[1] = 1,
                (6, 0x8b) => d[2..6].copy_from_slice(&[0, 1, 0, 9]),
                (6, 0x8c) => d[26..29].copy_from_slice(b"Tap"),
                (6, 0x88) => d[5] = 4,
                (6, 0x89) => d[7..11].copy_from_slice(&[1, 4, 2, 4]),
                _ => panic!("Unexpected operation {class:02X}/{op:02X}"),
            }
            self.reply = *packet;
            self.reply[0] = 2;
            self.reply[5] = d.len() as u8;
            self.reply[8..8 + d.len()].copy_from_slice(&d);
            self.reply[88] = self.reply[2..88].iter().fold(0, |a, b| a ^ b);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.reply)
        }
    }

    pub fn mouse(slot: u8, changed: bool) -> Link {
        Link {
            pid: DONGLE,
            io: Box::new(Saved {
                slot,
                changed,
                reads: 0,
                reply: [0; 90],
            }),
        }
    }

    #[test]
    fn inactive_slot_exports_both_layers_and_shared_macro_to_a_library() -> Result<()> {
        let (snapshot, warnings) = mouse(3, false).export_onboard(3)?;
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("Hypershift"));
        snapshot.validate(route(DONGLE).model)?;
        assert_eq!(snapshot.macros.len(), 1);
        assert_eq!(snapshot.macros[0].name, "Tap");
        assert_eq!(snapshot.macros[0].steps, [Step::Down(4), Step::Up(4)]);
        assert!(snapshot.onboard.is_empty() && snapshot.stored_slots.is_empty());
        assert_eq!(snapshot.profiles.len(), 1);
        let p = &snapshot.profiles[0];
        assert_eq!(p.target, Target::Mouse);
        assert_eq!(p.name, "Work");
        assert_eq!(p.hz, 500);
        assert_eq!(p.stages, [[1600, 1800]]);
        assert_eq!(p.mode, 2);
        assert!(!p.options.dim);
        assert_eq!(p.lights.len(), 3);
        assert_eq!(p.maps.len(), 2);
        for k in [64, 320] {
            assert_eq!(p.macro_names[&k], "Tap");
            assert_eq!((p.maps[&k].value, p.maps[&k].count), (0, 2));
        }
        Ok(())
    }

    #[test]
    fn default_without_macros_needs_no_library_and_empty_or_replaced_slots_are_rejected()
    -> Result<()> {
        let (snapshot, _) = mouse(1, false).export_onboard(1)?;
        assert!(snapshot.macros.is_empty());
        assert_eq!(snapshot.profiles[0].name, "Default");
        assert_eq!(snapshot.profiles[0].maps[&64].kind, ActionKind::Shortcut);
        assert!(mouse(2, false).export_onboard(2).is_err());
        assert!(mouse(3, true).export_onboard(3).is_err());
        Ok(())
    }
}
