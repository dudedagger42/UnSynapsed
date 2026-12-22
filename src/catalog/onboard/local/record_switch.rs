//! Read the keyboard's vendor function switch only for an explicitly
//! armed recording. No mode change and no access to HID typing reports.
use super::{
    Product, Trigger,
    listener::{Listener, Sample, Signal},
};
use crate::bindings::ActionKind;
use anyhow::{Context, Result};

/// DKM function selectors from the keyboard's built-in assignments.
/// Some firmwares send the Record switch, others expose Fn while the
/// foreground window receives the normal physical key.
const FN: u8 = 1;
const RECORD: u8 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Shortcut {
    pub usage: u8,
    pub name: &'static str,
}

pub(crate) fn key(p: &Product) -> Option<Shortcut> {
    if !matches!(p.family, "Keyboard" | "Laptop") || !p.can_assign() {
        return None;
    }
    let mut keys = p.layout().buttons.iter().filter_map(|b| {
        let a = crate::product::defaults::binding(p.model, &b.id, true)?;
        if a.kind != ActionKind::NativeDefault || a.value != 0x1104 {
            return None;
        }
        let usage = crate::bindings::keycodes::keyboard_usage(&b.input).ok()?;
        let name = match usage {
            66 => "Fn + F9",
            28 => "Fn + Y",
            12 => "Fn + I",
            _ => return None,
        };
        Some(Shortcut { usage, name })
    });
    let k = keys.next()?;
    keys.next().is_none().then_some(k)
}

#[derive(Default)]
struct Edges {
    function: bool,
    record: bool,
}
impl Edges {
    fn sample(&mut self, keys: &[u8]) -> bool {
        self.function = keys.contains(&FN);
        let held = keys.contains(&RECORD);
        let edge = held && !self.record;
        self.record = held;
        edge
    }
}

pub(crate) struct Switch {
    io: Listener,
    edges: Edges,
    pub pid: u16,
    pub key: Shortcut,
}
impl Switch {
    pub fn open(p: &Product) -> Result<Self> {
        let key = key(p).context("This keyboard doesn't have a recording key.")?;
        let trigger = Trigger::Special(RECORD);
        let io = Listener::open(p.pid, std::iter::once(trigger))?;
        io.require_vendor(trigger)?;
        let mut s = Self {
            io,
            edges: Edges::default(),
            pid: p.pid,
            key,
        };
        // Discard stale presses that predate the explicit arm.
        s.poll(false)?;
        Ok(s)
    }
    pub fn poll(&mut self, physical: bool) -> Result<bool> {
        let mut hit = false;
        let mut function = self.edges.function;
        self.io.drain(false, |signal, event| {
            if let (Signal::Special, Sample::Keys(keys)) = (signal, event) {
                hit |= self.edges.sample(keys);
                function |= self.edges.function;
            }
            Ok(())
        })?;
        Ok(hit || (physical && function))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn holding_a_switch_never_restarts_or_stops_the_take() {
        let mut e = Edges::default();
        assert!(!e.sample(&[1, 0]));
        assert!(e.function);
        assert!(e.sample(&[1, 4]));
        assert!(!e.sample(&[4, 1, 0x52]));
        assert!(!e.sample(&[4]));
        assert!(!e.sample(&[0; 21]));
        assert!(!e.function);
        assert!(e.sample(&[4]));
    }
    #[test]
    fn shortcuts_follow_physical_keyboard_layouts() {
        let mut codes = std::collections::BTreeSet::new();
        for p in crate::catalog::PRODUCTS.values() {
            if let Some(k) = key(p) {
                codes.insert(k.usage);
            }
        }
        assert_eq!(codes, std::collections::BTreeSet::from([12, 28, 66]));
    }
}
