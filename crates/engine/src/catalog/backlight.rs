//! Desktop backlight commands are distinct from HID display-brightness keys.
//! Reuse only registered controls and re-check the active slot for each press.
use super::{Control, PRODUCTS, Product, Value, onboard, regions};
use crate::{link::Link, pairing::radio};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Up,
    Down,
    Toggle,
}
impl Action {
    pub const ALL: [Self; 3] = [Self::Up, Self::Down, Self::Toggle];
    pub fn name(self) -> &'static str {
        match self {
            Self::Up => "Brightness up",
            Self::Down => "Brightness down",
            Self::Toggle => "Toggle brightness",
        }
    }

    fn target(self, steps: u16, before: u8, previous: Option<u8>) -> u8 {
        if self == Self::Toggle {
            return if before > 0 {
                0
            } else {
                previous.filter(|v| *v != 0).unwrap_or(255)
            };
        }
        // The 6.25 percent model has sixteen stops. Preserve arbitrary whole
        // percent settings on models which change by five points at a time.
        let scale = if steps == 16 { 16u16 } else { 100 };
        let current = (u16::from(before) * scale + 127) / 255;
        let inc = scale / steps;
        let next = if self == Self::Up {
            (current + inc).min(scale)
        } else {
            current.saturating_sub(inc)
        };
        ((next * 255 + scale / 2) / scale) as u8
    }
}
#[derive(Debug, Clone, Copy)]
enum Route {
    Level(Control),
    Reported(u8),
}
fn route(p: &Product) -> Option<Route> {
    if p.bluetooth || p.interface.is_none() || !matches!(p.family, "Keyboard" | "Laptop") {
        return None;
    }
    // A global shortcut can target a keyboard even if none of its own
    // keys can be assigned Device Brightness (notably Blade laptops).
    for c in &p.controls {
        if matches!(
            c,
            Control::Brightness { zone: 0 | 5, .. } | Control::BladeBrightness
        ) {
            return Some(Route::Level(*c));
        }
    }
    // Only probe dynamically reported zones on known backlight models.
    if !crate::product::defaults::has_category(p.model, "DEVICE_BRIGHTNESS") {
        return None;
    }
    p.controls.iter().find_map(|c| match c {
        Control::Chroma(tx) => Some(Route::Reported(*tx)),
        _ => None,
    })
}
pub fn supported(pid: u16) -> bool {
    PRODUCTS.get(&pid).and_then(route).is_some()
}
pub fn models() -> &'static std::collections::BTreeSet<u16> {
    static IDS: std::sync::LazyLock<std::collections::BTreeSet<u16>> =
        std::sync::LazyLock::new(|| {
            PRODUCTS
                .values()
                .filter(|p| route(p).is_some())
                .map(|p| p.model)
                .collect()
        });
    &IDS
}
fn zone(controls: &[Control]) -> Result<Control> {
    let mut matches = controls
        .iter()
        .copied()
        .filter(|c| matches!(c, Control::Zone { zone: 5, .. }));
    if let Some(main) = matches.next()
        && matches.next().is_none()
    {
        return Ok(main);
    }
    if let [single @ Control::Zone { .. }] = controls {
        return Ok(*single);
    }
    bail!("The device did not identify a single keyboard lighting zone.")
}

#[derive(Clone, Copy)]
pub struct Request {
    pub pid: u16,
    pub action: Action,
    pub expected: Option<u8>,
}
#[derive(Default)]
pub struct Memory(BTreeMap<(u16, Option<u8>), (Control, u8)>);
impl Memory {
    pub fn retain(&mut self, ids: &[u16]) {
        self.0.retain(|(pid, _), _| ids.contains(pid));
    }
    pub fn apply(&mut self, r: Request, routes: &radio::Routes) -> Result<u8> {
        let p = PRODUCTS.get(&r.pid).context("Unknown keyboard")?;
        let route = route(p).context("No backlight on this connection")?;
        let mut l = radio::controls(p.pid, routes)?;
        ensure!(l.pid == r.pid, "Keyboard connection changed");
        self.adjust(&mut l, r, route)
    }
    fn adjust(&mut self, l: &mut Link, r: Request, route: Route) -> Result<u8> {
        let slot = onboard::baseline(l)?;
        if let (Some(active), Some(expected)) = (slot, r.expected) {
            ensure!(expected == active, "Profile changed. Refresh the keyboard.");
        }
        let c = match route {
            Route::Level(c) => c,
            Route::Reported(tx) => zone(&regions(l, tx)?)?,
        };
        let Value::Brightness(before) = c.read(l)? else {
            bail!("No readable keyboard brightness")
        };
        let key = (r.pid, slot);
        let old = self
            .0
            .get(&key)
            .filter(|(control, _)| *control == c)
            .map(|&(_, v)| v);
        let steps = if PRODUCTS.get(&r.pid).is_some_and(|p| p.model == 0x02c6) {
            16
        } else {
            20
        };
        let next = r.action.target(steps, before, old);
        onboard::guard(l, slot)?;
        if before != next {
            c.change(l, Value::Brightness(before), Value::Brightness(next))?;
            onboard::guard(l, slot)?;
            if next == 0 {
                self.0.insert(key, (c, before));
            }
        }
        Ok(((u16::from(next) * 100 + 127) / 255) as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn brightness_limits_and_rounding_are_reversible_on_both_scales() {
        for steps in [16, 20] {
            let mut raw = 0;
            for tick in 1..=steps {
                let up = Action::Up.target(steps, raw, None);
                assert_eq!(u16::from(up), (tick * 255 + steps / 2) / steps);
                assert_eq!(Action::Down.target(steps, up, None), raw);
                raw = up;
            }
            assert_eq!(Action::Up.target(steps, 255, None), 255);
            assert_eq!(Action::Down.target(steps, 0, None), 0);
        }
        assert_eq!(Action::Up.target(20, 31, None), 43);
        assert_eq!(Action::Toggle.target(20, 90, None), 0);
        assert_eq!(Action::Toggle.target(20, 0, Some(90)), 90);
    }
    #[test]
    fn desktop_shortcuts_can_target_laptops_without_remappable_brightness_keys() {
        let mut external_only = 0;
        for p in PRODUCTS.values().filter(|p| {
            p.family == "Laptop"
                && !p.bluetooth
                && p.interface.is_some()
                && p.controls.contains(&Control::BladeBrightness)
        }) {
            assert!(matches!(route(p), Some(Route::Level(_))), "{:04X}", p.pid);
            assert!(models().contains(&p.model));
            if !crate::product::defaults::has_category(p.model, "DEVICE_BRIGHTNESS") {
                external_only += 1;
            }
        }
        assert!(external_only > 0);
    }
    #[test]
    fn ambiguous_zones_block_a_device_brightness_command() {
        let z = |zone| Control::Zone { tx: 31, zone };
        assert_eq!(zone(&[z(1), z(5)]).unwrap(), z(5));
        assert!(zone(&[z(1), z(10)]).is_err());
        assert!(zone(&[]).is_err());
        assert!(models().len() >= 70);
        assert!(!supported(0x0248));
    }
}
