//! Reuse the active stage, the current preview and the normal catalog save
//! path. Never match against a stale selection or flatten a table to one row.
use super::*;
use crate::ui::matcher::Destination;

struct Editor {
    destination: Destination,
    control: Control,
    old: Option<Value>,
    edit: Value,
    options: StageOptions,
}

impl App {
    fn calibration_editor(&self, pid: u16) -> Option<Editor> {
        let p = PRODUCTS.get(&pid)?;
        let (_, section, _) = self.product.scroll_key();
        if self.page != Screen::Product
            || !self.product.opened(pid)
            || p.tabs().get(section) != Some(&"Performance")
            || self.hardware.selected != Some(pid)
            || self.hardware.reading == Some(pid) && self.hardware.readings.is_empty()
        {
            return None;
        }
        let fallback = crate::product::Profiles::default();
        let set = self.library.products.get(&p.model).unwrap_or(&fallback);
        let profile = set.selected.clone();
        let settings = editor_settings(set, p);
        let mut options = set
            .stage_options
            .get(&profile)
            .and_then(|s| s.get(&pid))
            .cloned()
            .unwrap_or_default();
        let connected = self.hardware.connected.contains(&pid);
        let preview = self.catalog_preview(pid) || self.product.preview;
        let mut active_dpi = None;
        for (c, live, _) in &self.hardware.readings {
            if matches!(c, Control::Dpi { .. })
                && let Ok(Value::Dpi(x, _)) = live
            {
                active_dpi = Some(*x);
            }
        }
        // When scalar and table diverge, the active sensor is temporarily
        // overridden. In that state the single-DPI editor takes precedence.
        let use_table = self.hardware.integrated_stages(pid, &settings);
        for table in [use_table, !use_table] {
            let Some((control, limit)) = p.controls.iter().find_map(|&c| match c {
                Control::Stages { max, .. } if table => Some((c, max)),
                Control::Dpi { max, .. } if !table => Some((c, max)),
                _ => None,
            }) else {
                continue;
            };
            let key = setting_key(control);
            let (old, edit) = if self.hardware.readings.is_empty() {
                if connected {
                    return None;
                }
                let Some(edit) = self
                    .hardware
                    .drafts
                    .get(&key)
                    .or_else(|| settings.get(&key))
                    .copied()
                else {
                    continue;
                };
                (None, edit)
            } else {
                let Some((_, Ok(live), Some(edit))) = self
                    .hardware
                    .readings
                    .iter()
                    .find(|(c, _, _)| *c == control)
                else {
                    continue;
                };
                (Some(*live), *edit)
            };
            if !savable(pid, control, edit) {
                continue;
            }
            let Some(Value::Dpi(x, y)) = selected_dpi(edit) else {
                continue;
            };
            if let Some((v, s)) = &self.hardware.stage_draft
                && *v == edit
            {
                options.clone_from(s);
            }
            let index = match edit {
                Value::Stages { active, .. } => usize::from(active - 1),
                _ => 0,
            };
            let slot = if !options.disabled.is_empty() && options.active < options.disabled.len() {
                options.active
            } else {
                index
            };
            let split = x != y || options.split.get(slot) == Some(&true);
            let base = if connected {
                active_dpi.or_else(|| match selected_dpi(old?)? {
                    Value::Dpi(x, _) => Some(x),
                    _ => None,
                })
            } else {
                None
            };
            let physical = self.hardware.radios.get(&pid).copied().unwrap_or(pid);
            let destination = Destination {
                catalog: Some(pid),
                ruler_id: pid,
                physical,
                model: p.model,
                name: p.name,
                profile,
                stage: index,
                split,
                axis: [x, y],
                max: limit,
                base,
                preview,
                table,
                slot: self.active_catalog_slot(pid),
            };
            return Some(Editor {
                destination,
                control,
                edit,
                options,
                old,
            });
        }
        None
    }

    // Some Bluetooth variants expose the profile editor without a DPI
    // transport. Keep that value in the same local field as the slider.
    // A sibling USB model's report format is never proof of BLE support.
    fn local_destination(&self, pid: u16) -> Option<(Destination, String)> {
        let p = PRODUCTS.get(&pid)?;
        if !p.bluetooth
            || p.controls
                .iter()
                .any(|c| matches!(c, Control::Dpi { .. } | Control::Stages { .. }))
            || self.page != Screen::Product
            || !self.product.opened(pid)
            || p.tabs().get(self.product.scroll_key().1) != Some(&"Performance")
        {
            return None;
        }
        let field = crate::panels::sensitivity(p.model)?;
        let key = preference_key("Performance", "Sensitivity", &field.label);
        let fallback = crate::product::Profiles::default();
        let set = self.library.products.get(&p.model).unwrap_or(&fallback);
        let value = match set
            .preferences
            .get(&set.selected)
            .and_then(|fields| fields.get(&key))
        {
            Some(Preference::Number(x)) => *x,
            _ => field.min,
        };
        let dpi = u16::try_from(value).ok()?;
        Some((
            Destination {
                catalog: Some(pid),
                ruler_id: pid,
                physical: pid,
                model: p.model,
                name: p.name,
                profile: set.selected.clone(),
                stage: 0,
                slot: None,
                split: false,
                axis: [dpi; 2],
                max: u16::try_from(field.max).ok()?,
                base: None,
                preview: true,
                table: false,
            },
            key,
        ))
    }

    pub(in crate::ui) fn catalog_destination(&self, pid: u16) -> Option<Destination> {
        self.calibration_editor(pid)
            .map(|e| e.destination)
            .or_else(|| self.local_destination(pid).map(|(d, _)| d))
    }

    pub(in crate::ui) fn use_catalog_match(&mut self, d: &Destination, x: u16) -> bool {
        let Some(pid) = d.catalog else {
            return false;
        };
        if let Some((destination, key)) = self.local_destination(pid) {
            if &destination != d || self.pending.is_some() || self.confirmation.is_some() {
                return false;
            }
            let mut next = self.library.clone();
            let set = next.products.entry(destination.model).or_default();
            set.preferences
                .entry(destination.profile)
                .or_default()
                .insert(key, Preference::Number(i32::from(x)));
            return self.update_library(next);
        }
        let Some(Editor {
            destination,
            control,
            old,
            mut edit,
            options,
        }) = self.calibration_editor(pid)
        else {
            return false;
        };
        if &destination != d || self.pending.is_some() || self.confirmation.is_some() {
            return false;
        }
        let y = if d.split { d.axis[1] } else { x };
        match &mut edit {
            Value::Stages { dpi, .. } => dpi[d.stage] = [x, y],
            Value::Dpi(a, b) => {
                *a = x;
                *b = y;
            }
            _ => return false,
        }
        if !savable(pid, control, edit) || !compatible(pid, edit, old.unwrap_or(edit), control) {
            return false;
        }
        let key = setting_key(control);
        let mut next = self.library.clone();
        save_setting(
            next.products.entry(d.model).or_default(),
            d.profile.clone(),
            pid,
            key.clone(),
            edit,
            options.clone(),
        );
        if next != self.library && !self.update_library(next) {
            return false;
        }
        if has_stage_options(pid, edit) {
            self.hardware.stage_draft = Some((edit, options));
        }
        if let Some(previous) = old {
            if let Some((_, _, v)) = self
                .hardware
                .readings
                .iter_mut()
                .find(|(c, _, _)| *c == control)
            {
                *v = Some(edit);
            }
            if !d.preview && previous != edit && self.hardware.connected.contains(&pid) {
                self.send(Job::Change(Change {
                    pid,
                    control,
                    previous,
                    next: edit,
                }));
            }
        } else {
            self.hardware.drafts.insert(key, edit);
        }
        true
    }
}
