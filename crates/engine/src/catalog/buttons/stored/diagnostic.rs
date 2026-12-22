//! A read-only check of the Trinity's button layers for --read-controls.
//! Report the selector bytes only. Never include actions, profile names or IDs.
use super::{BTreeSet, PRODUCTS, Route, TRINITY, spec};
use crate::{
    catalog::{Session, firmware, onboard},
    link::ReadOnly,
};

impl Session {
    pub fn button_layer_diagnostic(self) -> Option<String> {
        let (mut link, _) = self.0?;
        if link.pid != TRINITY || link.io.paired_receiver().is_some() {
            return None;
        }
        link.io = Box::new(ReadOnly(link.io));
        let spec = *spec(link.pid)?;
        let route = Route::new(&PRODUCTS[&link.pid], spec).ok()?;
        let firmware = firmware::standard(&mut link, 0xff, 0x87)
            .ok()
            .and_then(firmware::Version::reported)
            .map_or_else(|| "unknown".into(), |v| v.to_string());
        let mode = match onboard::mode(&mut link, spec) {
            Ok(true) => "driver",
            Ok(false) => "standalone",
            Err(_) => "unknown",
        };
        let mut rows = vec![format!("0067  firmware {firmware}, mode {mode}")];
        let Some(active) = self.2.filter(|_| onboard::guard(&mut link, self.2).is_ok()) else {
            rows.push("Layer check stopped. Active profile changed or unavailable".into());
            return Some(rows.join("\n"));
        };
        rows.push(format!("Active slot  {active}"));
        let Ok(ids) = route.inventory(&mut link) else {
            rows.push("Layer check stopped. Button inventory unavailable".into());
            return Some(rows.join("\n"));
        };
        // Slot 1 is the built-in profile. Check the same stored pair
        // validation as Review save, including the two sensitivity buttons.
        for id in [11, 12, 52, 53] {
            if !ids.contains(&id) {
                rows.push(format!("Input {id} absent from button inventory"));
                continue;
            }
            for slot in BTreeSet::from([1, active]) {
                let mut replies = [vec![], vec![]];
                let result = route.observe_layers(&mut link, slot, id, |tx, layer, record| {
                    replies[layer as usize].push(format!("{tx:02X}→{}", record.reported));
                    Ok(())
                });
                let status = match result.as_deref() {
                    Ok([a, b]) if a.reported == b.reported => "verified pair (fixed mode)",
                    Ok(_) => "verified",
                    Err(_) => "unverified",
                };
                for (layer, samples) in replies.iter().enumerate() {
                    let address = [slot, id, layer as u8];
                    rows.push(format!(
                        "02/8C {address:?} {status}  TX→mode {}",
                        samples.join(", ")
                    ));
                }
                if let Err(err) = result {
                    rows.push(format!("Input {id}, slot {slot}: {err}"));
                }
            }
        }
        if route.inventory(&mut link).as_ref().ok() != Some(&ids)
            || onboard::guard(&mut link, self.2).is_err()
        {
            rows.push("Discard layer results. Button inventory or active profile changed".into());
        }
        Some(rows.join("\n"))
    }
}
