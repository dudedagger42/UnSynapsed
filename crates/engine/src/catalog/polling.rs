//! Product-specific 1 kHz polling, profile polling and high-speed switching.
//! All updates use the same verified handle and, where applicable, onboard slot.
use super::{Control, Link, PRODUCTS, Product, Session, Value, onboard};
use crate::model::{DOCK, MOUSE};
use anyhow::{Context, Result, bail, ensure};

// Synapse's highSpeedPollingRate feature is conditional on the *master*
// receiver. Its UMA, ZIA and ZIA_REFRESH routes use 00:C0/40. HyperFlux
// is a dual-link master but uses the ordinary mouse polling commands.
// Keys here are the dongle IDs in the pairing inventory. Values come from
// each mouse's POLLING_RATE_8K_FW_VERSION and HYPER_POLLING_RATE tables.
fn mouse_rates(pid: u16) -> Option<(u16, [u8; 4])> {
    Some(match pid {
        0xa6 | 0xab | 0xb0 | 0xb7 => (4000, [2, 0, 2, 0]),
        0xb8 => (4000, [2, 0, 1, 0]),
        0xc1 => (4000, [1, 10, 5, 0]),
        0xcd | 0xd7 => (4000, [1, 0, 4, 0]),
        0xc5 | 0xdb | 0xb00b => (4000, [1, 0, 0, 0]),
        0xdf => (1000, [0, 0, 0, 0]),
        0xbf | 0xe3 | 0xea | 0xb005 | 0xb007 => (8000, [0; 4]),
        _ => return None,
    })
}

pub fn mouse_firmware(link: &mut Link) -> Option<[u8; 4]> {
    let version: [u8; 4] = link.request(MOUSE, 0, 0x87, 4, &[]).ok()?.try_into().ok()?;
    (version != [0; 4] && version != [255; 4]).then_some(version)
}

pub fn paired_mouse(
    pid: u16,
    receiver: u16,
    shared: bool,
    firmware: Option<[u8; 4]>,
) -> Option<Control> {
    if !matches!(
        receiver,
        crate::pairing::DOCK_PRO | crate::pairing::HYPERPOLLING | DOCK
    ) || !crate::pairing::supports(receiver, pid)
    {
        return None;
    }
    let (base, required) = mouse_rates(pid)?;
    let max = if shared {
        1000
    } else if firmware.is_some_and(|v| v != [255; 4] && v != [0; 4] && v >= required) {
        8000
    } else {
        base
    };
    Some(Control::FastPolling {
        tx: MOUSE,
        max,
        store_tx: Some(MOUSE),
    })
}

// Resolve on the already verified link, never by the child PID alone. The
// catalog entry still describes what the bundled receiver can do.
pub(super) fn for_link(link: &mut Link, control: Control) -> Control {
    if !matches!(
        control,
        Control::Polling(_) | Control::ProfilePolling(_) | Control::FastPolling { .. }
    ) {
        return control;
    }
    let Some((receiver, shared)) = link.io.paired_receiver() else {
        return control;
    };
    let pid = link.pid;
    if let Some(fast) = paired_mouse(pid, receiver, shared, None) {
        let candidate = if shared || fast.rates_for(pid).contains(&8000) {
            fast
        } else {
            paired_mouse(pid, receiver, shared, mouse_firmware(link)).unwrap_or(fast)
        };
        // Some firmware only answers the ordinary query (see the 45066
        // middleware). Resolve that before showing the choices. Never try a
        // second protocol after a write, even if its response was missing.
        if !matches!(control, Control::FastPolling { .. }) && candidate.read_at(link, 0).is_err() {
            return control;
        }
        return candidate;
    }
    // Models whose own receiver already supports high-speed polling use
    // isObm.yes.pollingRate when paired to a non-HyperPolling master.
    if receiver == 0xcf && matches!(pid, 0xbf | 0xc1 | 0xe3 | 0xb005 | 0xb007) {
        return Control::ProfilePolling(Profile {
            tx: MOUSE,
            fixed: pid != 0xe3,
            slot: None,
        });
    }
    control
}

/// A saved profile may have been created with a different receiver. This
/// check permits keeping its rate offline, never applying it to a live link.
pub fn saved_rate(pid: u16, hz: u16) -> bool {
    mouse_rates(pid).is_some() && matches!(hz, 2000 | 4000 | 8000)
}

/// On these wireless keyboards the bundled radio has a different cap
/// from a keyboard paired by itself to an 8 kHz multi-device dock.
pub fn limit(pid: u16, via: Option<u16>, shared_dock: bool) -> u16 {
    if shared_dock && (pid == DOCK || via == Some(DOCK))
        || matches!(pid, 0x2c9 | 0x2d2 | 0x2d5) && via != Some(DOCK)
        || via == Some(0xcf) && mouse_rates(pid).is_some()
    {
        1000
    } else {
        u16::MAX
    }
}
pub(super) fn fits_link(l: &Link, rate: u16) -> bool {
    let radio = l.io.paired_receiver();
    rate <= limit(l.pid, radio.map(|s| s.0), radio.is_some_and(|s| s.1))
}

pub fn request_size(pid: u16) -> u8 {
    match PRODUCTS.get(&pid).map(|p| p.family) {
        Some("Keyboard" | "Keypad") => 2,
        _ => 1,
    }
}
pub(super) fn profile_keyboard(pid: u16) -> bool {
    // The single-profile keyboard uses selector 1 without a slot directory.
    (pid == 0x2e3 || onboard::spec(pid).is_some_and(|s| s.feature("highSpeedPollingRate")))
        && PRODUCTS
            .get(&pid)
            .is_some_and(|p| matches!(p.family, "Keyboard" | "Keypad"))
}

/// Synapse checks isObm.yes.pollingRate after checking HyperPolling. It
/// addresses profile polling via 00:8e / 00:0e with a one-byte slot and
/// 1 kHz divisor. The captured mouse protocols have either one fixed profile
/// or a hardware profile switch. Bind the latter to the slot read at discovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Profile {
    tx: u8,
    fixed: bool,
    slot: Option<u8>,
}

impl Profile {
    pub(super) fn new(model: u16, tx: u8) -> Result<Self> {
        let fixed = match (model, tx) {
            (0x75, 0) | (0x2b3, 0x1f) => false,
            (0x70 | 0x73 | 0x7c | 0x84, 0x3f) => false,
            (
                0x85 | 0x8d | 0x8f | 0x99 | 0xa7 | 0xaa | 0xaf | 0xcb | 0xcc | 0xd6 | 0xda | 0xb00a,
                0x1f,
            ) => false,
            (0x9a | 0xb4 | 0xb6 | 0xb8 | 0xc0 | 0xc2 | 0xc4 | 0xeb, 0x1f) => true,
            _ => bail!("Unknown profile polling address"),
        };
        Ok(Self {
            tx,
            fixed,
            slot: fixed.then_some(1),
        })
    }

    fn active(self, link: &mut Link) -> Result<u8> {
        if self.fixed {
            return Ok(1);
        }
        match link.request(self.tx, 5, 0x84, 1, &[])?.as_slice() {
            &[slot @ 1..=5] => Ok(slot),
            _ => bail!("Invalid active profile"),
        }
    }

    pub(super) fn bind(self, link: &mut Link) -> Result<Self> {
        Ok(Self {
            slot: Some(self.active(link)?),
            ..self
        })
    }

    fn verified_slot(self, link: &mut Link) -> Result<u8> {
        let slot = self.slot.context("Read the active polling profile first")?;
        ensure!(
            slot == self.active(link)?,
            "Active profile changed. Read controls again"
        );
        Ok(slot)
    }

    pub(super) fn read(self, link: &mut Link) -> Result<Value> {
        let slot = self.verified_slot(link)?;
        self.read_slot(link, slot)
    }

    pub(super) fn read_slot(self, link: &mut Link, slot: u8) -> Result<Value> {
        ensure!(
            (1..=5).contains(&slot) && (!self.fixed || slot == 1),
            "Invalid polling profile"
        );
        let [echo, divisor] = link.request(self.tx, 0, 0x8e, 2, &[slot])?[..] else {
            bail!("Invalid profile polling response");
        };
        ensure!(echo == slot, "Unexpected polling profile");
        decode(link.pid, Control::ProfilePolling(self), divisor)
    }

    pub(super) fn write(self, link: &mut Link, hz: u16) -> Result<()> {
        let slot = self.verified_slot(link)?;
        self.write_slot(link, slot, hz)
    }

    pub(super) fn write_slot(self, link: &mut Link, slot: u8, hz: u16) -> Result<()> {
        ensure!(
            (1..=5).contains(&slot) && (!self.fixed || slot == 1),
            "Invalid polling profile"
        );
        ensure!(
            Control::ProfilePolling(self)
                .rates_for(link.pid)
                .contains(&hz),
            "Unsupported polling rate"
        );
        link.request(self.tx, 0, 0x0e, 2, &[slot, (1000 / hz) as u8])?;
        Ok(())
    }
}

// Paired mice expose a temporary rate (selector zero) and a stored
// rate per slot. Another controller can change either independently.
pub(super) fn change_paired_mouse(
    l: &mut Link,
    control: Control,
    slot: u8,
    old: Value,
    hz: u16,
    tx: u8,
    store: u8,
) -> Result<()> {
    let new = Value::Polling(hz);
    let code = (8000 / hz) as u8;
    let saved = control
        .read_at(l, slot)
        .context("Cannot verify the saved polling rate")?;
    ensure!(
        control.edit_slot(l)? == slot,
        "Profile changed. Read controls again"
    );
    l.request(tx, 0, 0x40, 2, &[0, code])?;
    ensure!(
        control.read(l)? == new,
        "Live rate did not change. Storage was skipped"
    );
    let current = control.read_at(l, slot)?;
    ensure!(
        control.edit_slot(l)? == slot,
        "Profile changed. Polling rate was not stored"
    );
    if current == new {
        return Ok(());
    }
    ensure!(
        current == saved,
        "Live rate changed. The saved rate changed separately and was left alone"
    );
    l.request(store, 0, 0x40, 2, &[slot, code])
        .context("Live rate changed. Saving the rate failed")?;
    let confirmed = control.read_at(l, slot)?;
    ensure!(
        control.edit_slot(l)? == slot,
        "Profile changed. Read controls again"
    );
    if confirmed == new {
        return Ok(());
    }
    // Restore only our own live change on a confirmed ignored save.
    // Never retry an ambiguous write.
    if confirmed == saved
        && let Value::Polling(original) = old
        && control.rates_for(l.pid).contains(&original)
        && fits_link(l, original)
        && control.read(l)? == new
        && control.edit_slot(l)? == slot
    {
        l.request(tx, 0, 0x40, 2, &[0, (8000 / original) as u8])?;
        ensure!(
            control.read(l)? == old,
            "Could not verify the restored polling rate"
        );
        bail!("The mouse did not save the polling rate. The previous live rate was restored");
    }
    bail!("Live rate changed. The saved polling rate was not confirmed")
}

pub(super) fn decode(pid: u16, control: Control, divisor: u8) -> Result<Value> {
    ensure!(matches!(divisor, 1 | 2 | 4 | 8), "Invalid polling divisor");
    let rate = 1000 / u16::from(divisor);
    ensure!(
        control.rates_for(pid).contains(&rate),
        "Unsupported polling rate"
    );
    Ok(Value::Polling(rate))
}

impl Product {
    pub fn switching(&self) -> bool {
        self.controls
            .iter()
            .any(|c| matches!(c, Control::FastPolling { .. }))
            || (self
                .controls
                .iter()
                .any(|c| matches!(c, Control::Polling(_) | Control::ProfilePolling(_)))
                && crate::panels::for_tab(self.model, "Performance")
                    .iter()
                    .flat_map(|panel| &panel.fields)
                    .any(|f| f.label == "Smart Polling Rate Switcher"))
    }
}

pub fn preference(pid: u16) -> String {
    crate::product::preference_key(
        "Performance",
        "Polling Rate",
        &format!("Full-Screen Polling Rate ({pid:04X})"),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    pub pid: u16,
    pub desktop: u16,
    pub fullscreen: u16,
}

pub struct Switcher {
    pub rule: Rule,
    control: Control,
    current: u16,
    slot: Option<u8>,
}

impl Switcher {
    pub fn start(session: &mut Session, rule: Rule) -> Result<Self> {
        let (link, readings) = session.0.as_mut().context("Read controls first")?;
        let model = PRODUCTS.get(&rule.pid).context("Unknown product")?;
        let initial = Value::Polling(rule.desktop);
        ensure!(
            !model.dedicated() && link.pid == rule.pid && model.switching(),
            "Automatic polling is unavailable"
        );
        let control = readings
            .iter()
            .find_map(|&(control, value)| {
                (value == initial && control.rates_for(rule.pid).contains(&rule.desktop))
                    .then_some(control)
            })
            .context("Read this device's polling rate first")?;
        ensure!(
            model.controls.iter().any(|&c| {
                let expected = for_link(link, c);
                expected == control
                    || matches!((expected, control),
                        (Control::ProfilePolling(a), Control::ProfilePolling(b))
                        if a.tx == b.tx && a.fixed == b.fixed)
            }),
            "Read this device's polling rate first"
        );
        ensure!(
            control.rates_for(rule.pid).contains(&rule.fullscreen)
                && fits_link(link, rule.fullscreen)
                && fits_link(link, rule.desktop)
                && rule.fullscreen != rule.desktop,
            "Choose a different supported full-screen rate"
        );
        ensure!(
            control.read(link)? == initial,
            "Rate changed. Read controls again"
        );
        if matches!(control, Control::FastPolling { .. }) && profile_keyboard(link.pid) {
            ensure!(
                control.read_at(link, 0)? == initial,
                "The live polling rate differs from the selected profile"
            );
        }
        onboard::guard(link, session.2)?;
        Ok(Self {
            rule,
            control,
            current: rule.desktop,
            slot: session.2,
        })
    }

    /// Returns a rate only if we changed it. On any mismatch the caller
    /// disarms the rule instead of overwriting an outside change or retrying.
    pub fn update(
        &mut self,
        session: &mut Session,
        fullscreen: Option<bool>,
    ) -> Result<Option<u16>> {
        // Focus can briefly disappear during Alt+Tab or on the desktop.
        // Fall back to the desktop rate and keep the rule armed.
        let target = if fullscreen == Some(true) {
            self.rule.fullscreen
        } else {
            self.rule.desktop
        };
        if target == self.current {
            return Ok(None);
        }
        let (link, _) = session.0.as_mut().context("Device no longer open")?;
        ensure!(link.pid == self.rule.pid, "Device changed");
        ensure!(self.slot == session.2, "Polling profile changed");
        if let Control::FastPolling { tx, .. } = self.control {
            // Use only the live selector for HyperPolling.
            ensure!(
                self.control.read_at(link, 0)? == Value::Polling(self.current),
                "Polling rate was changed by another controller"
            );
            onboard::guard(link, self.slot)?;
            ensure!(
                fits_link(link, target),
                "The receiver no longer supports this rate"
            );
            link.request(tx, 0, 0x40, 2, &[0, (8000 / target) as u8])?;
            ensure!(
                self.control.read_at(link, 0)? == Value::Polling(target),
                "Temporary polling change was not confirmed"
            );
        } else {
            onboard::guard(link, self.slot)?;
            self.control
                .change(link, Value::Polling(self.current), Value::Polling(target))?;
        }
        onboard::guard(link, self.slot)?;
        self.current = target;
        Ok(Some(target))
    }
}

/// A rule is approved for one connection and its current physical slot.
/// Pending rules on other slots may resume only after a fresh identity and
/// rate check. A changed profile with the same number is a different rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub rule: Rule,
    pub slot: u8,
    pub rate: Option<u16>,
}
pub struct Guarded {
    policy: Switcher,
    key: Option<(crate::model::Slot, bool)>,
    paused: bool,
}
impl Guarded {
    pub fn start(session: &mut Session, rule: Rule) -> Result<Self> {
        let policy = Switcher::start(session, rule)?;
        let key = Self::identity(session, policy.slot)?;
        Ok(Self {
            policy,
            key,
            paused: false,
        })
    }
    fn identity(
        session: &mut Session,
        slot: Option<u8>,
    ) -> Result<Option<(crate::model::Slot, bool)>> {
        let Some(slot) = slot else { return Ok(None) };
        let (link, _) = session.0.as_mut().context("Read controls again")?;
        Ok(Some(onboard::active_key(link, slot)?))
    }
    pub fn status(&self) -> Status {
        Status {
            rule: self.policy.rule,
            slot: self.policy.slot.unwrap_or(0),
            rate: (!self.paused).then_some(self.policy.current),
        }
    }
    pub fn step(&mut self, session: &mut Session, full: Option<bool>) -> Result<bool> {
        let before = self.status();
        let policy = &mut self.policy;
        let (link, _) = session.0.as_mut().context("Device no longer open")?;
        ensure!(policy.rule.pid == link.pid, "Device changed");
        if session.2 != policy.slot {
            self.paused = true;
            return Ok(before != self.status());
        }
        let target = if full == Some(true) {
            policy.rule.fullscreen
        } else {
            policy.rule.desktop
        };
        if self.paused || target != policy.current {
            ensure!(
                Self::identity(session, policy.slot)? == self.key,
                "The profile in this slot has changed"
            );
            if self.paused {
                let (link, _) = session.0.as_mut().context("Device no longer open")?;
                let Value::Polling(now) = policy.control.read(link)? else {
                    bail!("Polling rate not reported")
                };
                // A device may reload its saved desktop rate on return.
                ensure!(
                    now == policy.current || now == policy.rule.desktop,
                    "Another controller changed the polling rate"
                );
                policy.current = now;
                self.paused = false;
            }
            policy.update(session, full)?;
        }
        Ok(before != self.status())
    }
    pub fn finish(mut self, session: &mut Session) -> Result<()> {
        self.step(session, Some(false))?;
        ensure!(
            self.policy.current == self.policy.rule.desktop,
            "That slot is inactive. Check its rate when you return to it."
        );
        Ok(())
    }
}

impl Status {
    pub fn label(&self) -> String {
        let slot = if self.slot == 0 {
            String::new()
        } else {
            format!("Slot {} · ", self.slot)
        };
        let state = if let Some(rate) = self.rate {
            format!("{rate} Hz now")
        } else {
            "Paused".into()
        };
        format!(
            "{slot}{} / {} Hz · {state}",
            self.rule.desktop, self.rule.fullscreen
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Transport;
    use std::{cell::RefCell, rc::Rc};
    #[derive(Default)]
    struct Device {
        slot: u8,
        identity: u8,
        divisor: u8,
        receiver: Option<(u16, bool)>,
        firmware: [u8; 4],
        fast: [u8; 6],
        external_rate_on_live_write: Option<u8>,
        ignore_slot_write: bool,
        writes: Vec<(u8, u8)>,
    }
    struct Wire(Rc<RefCell<Device>>, [u8; 90]);
    impl Transport for Wire {
        fn paired_receiver(&self) -> Option<(u16, bool)> {
            self.0.borrow().receiver
        }
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            let mut d = self.0.borrow_mut();
            self.1 = *b;
            let r = &mut self.1;
            r[0] = 2;
            match (r[6], r[7]) {
                (5, 0x84) => r[8] = d.slot,
                (0, 0x84) => r[8..10].fill(0),
                (5, 0x88) => {
                    assert_eq!(r[8], d.slot);
                    if r[10] == 0 {
                        r[13] = d.identity;
                        r[29] = b'A';
                    }
                }
                (0, 0x8e) => r[9] = d.divisor,
                (0, 0x87) => {
                    assert_eq!((r[1], r[5]), (MOUSE, 4));
                    r[8..12].copy_from_slice(&d.firmware);
                }
                (0, 0xc0 | 0x40) => {
                    assert_eq!((r[1], r[5]), (MOUSE, 2));
                    let slot = usize::from(r[8]);
                    if r[7] == 0xc0 {
                        assert_eq!(r[9], 0);
                        r[9] = d.fast[slot];
                    } else {
                        d.writes.push((r[8], r[9]));
                        if slot == 0 || !d.ignore_slot_write {
                            d.fast[slot] = r[9];
                        }
                        if slot == 0
                            && let Some(other) = d.external_rate_on_live_write.take()
                        {
                            let selected = usize::from(d.slot);
                            d.fast[selected] = other;
                        }
                    }
                }
                (0, 14) => {
                    assert_eq!(r[8], d.slot);
                    d.divisor = r[9];
                    d.writes.push((r[8], r[9]));
                }
                other => panic!("unexpected operation {other:?}"),
            }
            r[88] = r[2..88].iter().fold(0, |a, x| a ^ x);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.1)
        }
    }
    #[test]
    fn high_speed_requires_a_supported_mouse_receiver_and_firmware() {
        for (pid, required) in [
            (0xab, [2, 0, 2, 0]),
            (0xcd, [1, 0, 4, 0]),
            (0xd7, [1, 0, 4, 0]),
            (0xb00b, [1, 0, 0, 0]),
        ] {
            let standard = &PRODUCTS[&pid].controls;
            assert!(standard.iter().all(|c| !c.rates_for(pid).contains(&2000)));
            assert!(super::super::saved::accepts(
                pid,
                "Polling",
                Value::Polling(8000)
            ));
            for receiver in [0xa4, 0xb3, DOCK] {
                for version in [None, Some([0; 4]), Some([255; 4]), Some([0, 9, 9, 9])] {
                    let slow = paired_mouse(pid, receiver, false, version).unwrap();
                    assert_eq!(slow.rates_for(pid), [125, 500, 1000, 2000, 4000]);
                }
                let fast = paired_mouse(pid, receiver, false, Some(required)).unwrap();
                assert_eq!(fast.rates_for(pid), [125, 500, 1000, 2000, 4000, 8000]);
            }
            let shared = paired_mouse(pid, DOCK, true, Some(required)).unwrap();
            assert_eq!(shared.rates_for(pid), [125, 500, 1000]);
        }
        for (pid, receiver) in [
            (0xa8, DOCK),
            (0x9c, DOCK),
            (0xcd, 0xcf),
            (0xc1, 0xa4),
            (0xaa, 0xa4),
        ] {
            assert_eq!(paired_mouse(pid, receiver, false, Some([9; 4])), None);
        }
        assert!(!super::super::saved::accepts(
            0xa8,
            "Polling",
            Value::Polling(2000)
        ));
    }
    #[test]
    fn paired_mouse_verifies_live_and_selected_slot_separately() -> Result<()> {
        let pid = 0xcd;
        let device = Rc::new(RefCell::new(Device {
            slot: 3,
            receiver: Some((0xa4, false)),
            firmware: [1, 0, 4, 0],
            fast: [8; 6],
            ..Default::default()
        }));
        let mut link = Link {
            pid,
            io: Box::new(Wire(device.clone(), [0; 90])),
        };
        let standard = PRODUCTS[&pid]
            .controls
            .iter()
            .copied()
            .find(|c| matches!(c, Control::ProfilePolling(_)))
            .unwrap();
        let polling = for_link(&mut link, standard);
        let old = polling.read(&mut link)?;
        assert_eq!(old, Value::Polling(1000));
        device.borrow_mut().fast[0] = 0;
        assert_eq!(for_link(&mut link, standard), standard);
        device.borrow_mut().fast[0] = 8;
        assert!(device.borrow().writes.is_empty());
        polling.change(&mut link, old, Value::Polling(8000))?;
        assert_eq!(device.borrow().writes, [(0, 1), (3, 1)]);
        device.borrow_mut().ignore_slot_write = true;
        assert!(
            polling
                .change(&mut link, Value::Polling(8000), old)
                .is_err()
        );
        assert_eq!(device.borrow().fast[3], 1);
        assert_eq!(device.borrow().fast[0], 1);
        assert_eq!(device.borrow().writes.last(), Some(&(0, 1)));
        device.borrow_mut().external_rate_on_live_write = Some(4);
        assert!(
            polling
                .change(&mut link, Value::Polling(8000), old)
                .is_err()
        );
        assert_eq!(device.borrow().fast[3], 4);
        assert_eq!(device.borrow().writes.last(), Some(&(0, 8)));
        device.borrow_mut().receiver = Some((DOCK, true));
        assert!(
            polling
                .change(&mut link, old, Value::Polling(4000))
                .is_err()
        );
        assert_eq!(device.borrow().writes.len(), 6);
        device.borrow_mut().receiver = Some((0xcf, false));
        assert_eq!(for_link(&mut link, standard), standard);
        link.pid = 0xc1;
        let direct = PRODUCTS[&link.pid]
            .controls
            .iter()
            .copied()
            .find(|c| matches!(c, Control::FastPolling { .. }))
            .unwrap();
        assert!(matches!(
            for_link(&mut link, direct),
            Control::ProfilePolling(_)
        ));
        device.borrow_mut().receiver = None;
        assert_eq!(for_link(&mut link, direct), direct);
        Ok(())
    }

    #[test]
    fn paired_mouse_switcher_only_changes_live_and_profile_review_respects_reconnection()
    -> Result<()> {
        let pid = 0xcd;
        let d = Rc::new(RefCell::new(Device {
            slot: 2,
            receiver: Some((0xb3, false)),
            firmware: [1, 0, 4, 0],
            fast: [8; 6],
            ..Default::default()
        }));
        let mut link = Link {
            pid,
            io: Box::new(Wire(d.clone(), [0; 90])),
        };
        let settings = std::collections::BTreeMap::from([("Polling".into(), Value::Polling(8000))]);
        let review = |l: &mut Link| super::super::onboard_settings::review(l, 2, &settings);
        assert_eq!(review(&mut link)?.len(), 1);
        assert!(d.borrow().writes.is_empty());
        let control = paired_mouse(pid, 0xb3, false, Some(d.borrow().firmware)).unwrap();
        let mut session = Session(
            Some((link, vec![(control, Value::Polling(1000))])),
            None,
            Some(2),
        );
        let mut switcher = Switcher::start(
            &mut session,
            Rule {
                pid,
                desktop: 1000,
                fullscreen: 8000,
            },
        )?;
        switcher.update(&mut session, Some(true))?;
        switcher.update(&mut session, Some(false))?;
        assert_eq!(d.borrow().writes, [(0, 1), (0, 8)]);
        d.borrow_mut().receiver = None;
        let plan = review(&mut session.0.as_mut().unwrap().0)?;
        assert_eq!(plan.len(), 0);
        assert_eq!(plan.skipped.len(), 1);
        Ok(())
    }
    fn setup() -> Result<(Session, Guarded, Rc<RefCell<Device>>)> {
        let pid = 0xcc;
        let device = Rc::new(RefCell::new(Device {
            slot: 2,
            identity: 1,
            divisor: 1,
            ..Default::default()
        }));
        let mut l = Link {
            pid,
            io: Box::new(Wire(device.clone(), [0; 90])),
        };
        let profile = PRODUCTS[&pid]
            .controls
            .iter()
            .find_map(|c| match c {
                Control::ProfilePolling(p) => Some(*p),
                _ => None,
            })
            .unwrap();
        let control = Control::ProfilePolling(profile.bind(&mut l)?);
        let mut s = Session(
            Some((l, vec![(control, Value::Polling(1000))])),
            None,
            Some(2),
        );
        let p = Guarded::start(
            &mut s,
            Rule {
                pid,
                desktop: 1000,
                fullscreen: 500,
            },
        )?;
        Ok((s, p, device))
    }
    #[test]
    fn profile_switch_pauses_and_resumes_an_approved_rate() -> Result<()> {
        let (mut s, mut p, d) = setup()?;
        assert!(p.step(&mut s, Some(true))?);
        d.borrow_mut().slot = 1;
        assert_eq!(s.physical_switch(), Some((0xcc, 1)));
        assert!(p.step(&mut s, Some(false))?);
        assert_eq!(p.status().rate, None);
        assert!(!p.step(&mut s, Some(true))?);
        d.borrow_mut().slot = 2;
        assert_eq!(s.physical_switch(), Some((0xcc, 2)));
        assert!(p.step(&mut s, Some(false))?);
        assert_eq!(p.status().rate, Some(1000));
        assert!(p.step(&mut s, Some(true))?);
        p.finish(&mut s)?;
        assert_eq!(d.borrow().writes, [(2, 2), (2, 1), (2, 2), (2, 1)]);
        Ok(())
    }
    #[test]
    fn replaced_profile_or_external_rate_does_not_inherit_a_rule() -> Result<()> {
        for identity in [false, true] {
            let (mut s, mut p, d) = setup()?;
            if identity {
                d.borrow_mut().identity = 2;
            } else {
                d.borrow_mut().divisor = 8;
            }
            assert!(p.step(&mut s, Some(true)).is_err());
            assert!(d.borrow().writes.is_empty());
        }
        Ok(())
    }
}
