//! Read an occupied slot into a temporary library for the portable exporter.
//! Do not link this slot to the local library or change the active profile.
use super::*;
use crate::{model::Library, product::Profiles};

impl Inventory {
    pub(super) fn export(&self, l: &mut Link, slot: u8) -> Result<(Library, Vec<String>)> {
        let label = self
            .slots
            .get(&slot)
            .context("Choose an occupied profile")?;
        self.recheck(l)?;
        let p = &PRODUCTS[&l.pid];
        let name = if label.trim().is_empty() {
            format!("Profile {slot}")
        } else {
            label.clone()
        };
        let mut warnings = vec![];
        let address = keymap::Address::read(l, slot)?;
        if let Some(map) = address {
            ensure!(
                !map.temporary(),
                "Select keymap {} on the device before exporting this slot.",
                map.active
            );
            warnings.push(format!("Only keymap {} is included.", map.active));
        }
        let source = Source {
            pid: l.pid,
            name,
            dial: None,
            tuning: Default::default(),
            layers: buttons::snapshot_keys(l, slot, &mut warnings)?,
            settings: onboard_settings::snapshot(l, slot, self.receiver, &mut warnings)?,
            macros: vec![],
        };
        let bank = inputs::FunctionBank::read(l, &source)?;
        let (mut layers, skipped) = inputs::partition(p, &source.layers, bank);
        warnings.extend(skipped);
        let mut library = Library::default();
        let ids = layers
            .iter()
            .flat_map(|layer| layer.values())
            .filter(|a| a.binding.kind.is_macro())
            .map(|a| a.binding.value)
            .collect();
        let names = l.export_macros(&ids, &mut library)?;
        for layer in &mut layers {
            layer.retain(|id, a| {
                if !a.binding.kind.is_macro() {
                    return true;
                }
                match &names[&a.binding.value] {
                    Ok(name) => {
                        a.binding.value = 0;
                        a.name = Some(name.clone());
                        true
                    }
                    Err(e) => {
                        warnings.push(format!("Skipped {id} · {e:#}"));
                        false
                    }
                }
            });
        }
        ensure!(
            !source.settings.is_empty() || layers.iter().any(|v| !v.is_empty()),
            "No portable settings or assignments in slot {slot}"
        );
        buttons::validate_stored(l.pid, &layers)?;
        if let Some(bank) = bank {
            bank.check(l)?;
        }
        keymap::check(l, address)?;
        self.recheck(l)?;
        let mut profiles = Profiles {
            selected: source.name.clone(),
            entries: BTreeMap::from([(source.name.clone(), layers)]),
            ..Default::default()
        };
        if !source.settings.is_empty() {
            profiles
                .settings
                .insert(source.name, BTreeMap::from([(l.pid, source.settings)]));
        }
        library.products.insert(p.model, profiles);
        Ok((library, warnings))
    }
}
