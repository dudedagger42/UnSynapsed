//! Physical side buttons may emit arbitrary actions, including nothing. Address
//! the switch in the live bank instead of filtering a guessed keyboard usage.
use super::{Target, mouse_inventory, physical};
use crate::{
    bindings::{ActionKind, Binding},
    catalog::{PRODUCTS, Product, onboard},
    link::Link,
    model::MOUSE,
    pairing::radio,
    product::{Input, Layers, Profiles, defaults},
};
use anyhow::{Context, Result, bail, ensure};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
struct Key {
    id: u8,
    input: String,
    label: String,
    action: [u8; 7],
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Plan {
    pub pid: u16,
    plate: Option<u8>,
    keys: Vec<Key>,
    manual: Option<(String, Option<u8>)>,
}

impl Plan {
    pub fn covers(p: &Product, b: &Input) -> bool {
        !p.dedicated()
            && p.family == "Mouse"
            && matches!(
                super::mouse_id(p, &b.input, &b.view),
                Some(64..=75 | 80..=86)
            )
    }
    pub fn handles(&self, b: &Input) -> bool {
        self.keys.iter().any(|k| k.input == b.id)
    }
    pub fn len(&self) -> usize {
        self.keys.len()
    }
    pub fn labels(&self) -> Vec<String> {
        self.keys.iter().map(|k| k.label.clone()).collect()
    }
    pub fn selection(&self) -> Option<&str> {
        self.manual.as_ref().map(|(s, _)| s.as_str())
    }
    pub fn for_profile(p: &Product, layers: &Layers, plate: Option<u8>) -> Result<Option<Self>> {
        Self::build(p, layers, plate, None)
    }
    pub fn manual(
        p: &Product,
        profiles: &Profiles,
        name: &str,
        plate: Option<u8>,
        slot: Option<u8>,
    ) -> Result<Option<Self>> {
        let layers = profiles
            .entries
            .get(name)
            .context("This profile no longer exists")?;
        let mut plan = Self::build(p, layers, plate, profiles.entries.get(&profiles.selected))?;
        if let Some(plan) = &mut plan {
            plan.manual = Some((name.into(), slot));
        }
        Ok(plan)
    }
    fn build(
        p: &Product,
        layers: &Layers,
        plate: Option<u8>,
        previous: Option<&Layers>,
    ) -> Result<Option<Self>> {
        if super::mouse_dpi(p).is_none() || !p.layout().buttons.iter().any(|b| Self::covers(p, b)) {
            return Ok(None);
        }
        let removable = matches!(p.pid, 0x67 | 0x8f | 0x90 | 0xa7 | 0xa8);
        let mut keys = Vec::new();
        for b in &p.layout().buttons {
            if !Self::covers(p, b) || !b.layer_editable(p, false) {
                continue;
            }
            let Some(id) = physical(p, &b.input, &b.view) else {
                continue;
            };
            if removable
                && !matches!(
                    (id, plate),
                    (64..=75, Some(12)) | (80..=85, Some(6)) | (80..=86, Some(7))
                )
            {
                continue;
            }
            let previous_key = previous.and_then(|old| old[0].get(&b.id));
            let default = defaults::binding(p.model, &b.id, false);
            let Some(binding) = layers[0]
                .get(&b.id)
                .map(|a| &a.binding)
                .or_else(|| default.as_ref().filter(|_| previous_key.is_some()))
            else {
                continue;
            };
            // Software-only actions and local macro IDs cannot be copied to
            // the device. Macro uploads have their own review and verification.
            if !matches!(
                binding.kind,
                ActionKind::Shortcut
                    | ActionKind::Mouse
                    | ActionKind::Media
                    | ActionKind::Disabled
                    | ActionKind::DoubleClick
                    | ActionKind::TurboKey
                    | ActionKind::TurboMouse
            ) || !defaults::allows_extra(p, &b.id, false, binding)
            {
                continue;
            }
            let action = binding.encode()?;
            ensure!(
                !keys.iter().any(|k: &Key| k.id == id),
                "Duplicate side button"
            );
            let output = crate::bindings::describe(&action, |_| unreachable!());
            keys.push(Key {
                id,
                input: b.id.clone(),
                label: format!("{} → {output}", b.label),
                action,
            });
        }
        Ok((!keys.is_empty()).then_some(Self {
            pid: p.pid,
            plate: plate.filter(|_| removable),
            keys,
            manual: None,
        }))
    }
}

type Focus = (
    crate::foreground::Target,
    std::sync::Weak<std::sync::atomic::AtomicBool>,
);
pub struct Request {
    pub plan: Plan,
    pub focus: Option<Focus>,
}
struct Change {
    target: Target,
    old: [u8; 7],
    new: [u8; 7],
}
fn matches_action(a: [u8; 7], b: [u8; 7]) -> bool {
    a[0] == b[0] && a[2..] == b[2..]
}
impl Change {
    fn put(&self, link: &mut Link, value: [u8; 7]) -> Result<()> {
        let mut args = [0; 10];
        args[..3].copy_from_slice(&self.target.address());
        args[3..].copy_from_slice(&value);
        link.set(2, 12, 80, &args)?;
        ensure!(
            matches_action(self.target.read(link)?, value),
            "The mouse did not confirm side button {}",
            self.target.id
        );
        Ok(())
    }
}

pub struct Active {
    link: Link,
    slot: Option<u8>,
    plate: Option<u8>,
    driver: bool,
    focus: Option<Focus>,
    changed: Vec<Change>,
}
impl Active {
    pub fn pid(&self) -> u16 {
        self.link.pid
    }
    // The worker can observe a short focus change between two UI polls.
    // Permit a new activation only after the old one was cleanly restored.
    pub fn release_focus(mut self) -> Result<()> {
        let focus = self.focus.take();
        self.restore()?;
        if let Some((_, lease)) = focus
            && let Some(active) = lease.upgrade()
        {
            active.store(false, std::sync::atomic::Ordering::Release);
        }
        Ok(())
    }
    pub fn current(&self) -> bool {
        self.focus
            .as_ref()
            .is_none_or(|(target, lease)| lease.upgrade().is_some() && target.focused())
    }
    fn guard(&mut self) -> Result<()> {
        onboard::guard(&mut self.link, self.slot)?;
        ensure!(
            onboard::driver_mode(&mut self.link, MOUSE)? == self.driver,
            "Device mode changed"
        );
        if let Some(count) = self.plate {
            ensure!(
                crate::wheel::plate(&mut self.link)? == count,
                "The side plate changed"
            );
        }
        Ok(())
    }
    fn undo(&mut self, change: &Change) -> Result<()> {
        self.guard()?;
        let now = change.target.read(&mut self.link)?;
        if now == change.old {
            return Ok(());
        }
        ensure!(
            matches_action(now, change.new),
            "The assignment changed outside UnSynapsed"
        );
        change.put(&mut self.link, change.old)
    }
    pub fn restore(mut self) -> Result<()> {
        let mut failures = vec![];
        while let Some(change) = self.changed.pop() {
            if let Err(e) = self.undo(&change) {
                failures.push(format!("{} ({e:#})", change.target.id));
            }
        }
        ensure!(
            failures.is_empty(),
            "Could not verify restoration of side buttons {}",
            failures.join(", ")
        );
        Ok(())
    }
    fn write(&mut self, keys: Vec<Key>) -> Result<()> {
        self.guard()?;
        let ids = mouse_inventory(&mut self.link, MOUSE)?;
        let mut changes = vec![];
        for key in keys {
            ensure!(
                ids.contains(&key.id),
                "Side button {} is unavailable",
                key.id
            );
            let target = Target {
                pid: self.link.pid,
                id: key.id,
                shift: false,
            };
            let old = target.read(&mut self.link)?;
            if !matches_action(old, key.action) {
                ensure!(
                    Binding::from_report(&old).is_some() && old[0] != 22,
                    "Cannot safely restore {}",
                    key.label
                );
                changes.push(Change {
                    target,
                    old,
                    new: key.action,
                });
            }
        }
        for change in changes {
            ensure!(
                change.target.read(&mut self.link)? == change.old,
                "The side button changed"
            );
            self.guard()?;
            if !self.current() {
                return Ok(());
            }
            // Keep the original even on a lost acknowledgement. Restoration
            // is allowed only after reading back the exact attempted action.
            self.changed.push(change);
            let c = self.changed.last().unwrap();
            c.put(&mut self.link, c.new)?;
        }
        self.guard()
    }
}
impl Request {
    pub fn apply(self, routes: &radio::Routes) -> Result<Option<Active>> {
        let link = radio::controls(self.plan.pid, routes)?;
        self.apply_on(link)
    }
    fn apply_on(self, mut link: Link) -> Result<Option<Active>> {
        let Self { plan, focus } = self;
        let p = PRODUCTS.get(&link.pid).context("Unknown mouse")?;
        ensure!(
            link.pid == plan.pid
                && super::mouse_dpi(p).is_some()
                && plan.manual.is_some() != focus.is_some(),
            "Wrong mouse or request"
        );
        let slot = onboard::baseline(&mut link)?;
        if let Some((_, Some(expected))) = plan.manual {
            ensure!(slot == Some(expected), "The active mouse profile changed");
        }
        let driver = onboard::driver_mode(&mut link, MOUSE)?;
        let mut live = Active {
            link,
            slot,
            plate: plan.plate,
            driver,
            focus,
            changed: vec![],
        };
        if !live.current() {
            live.release_focus()?;
            return Ok(None);
        }
        if let Err(error) = live.write(plan.keys) {
            if let Err(restore) = live.restore() {
                bail!("{error:#}. {restore:#}")
            }
            return Err(error);
        }
        if !live.current() {
            live.release_focus()?;
            return Ok(None);
        }
        Ok(live.focus.is_some().then_some(live))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{link::Transport, product::Assignment};
    use std::{cell::RefCell, rc::Rc};

    const TWO: [u8; 7] = [2, 1, 0, 31, 0, 0, 0];
    const FOUR: [u8; 7] = [2, 2, 0, 33, 0, 0, 0];
    struct State {
        values: [[u8; 7]; 2],
        writes: Vec<u8>,
        slot: u8,
        plate: u8,
        lose_ack: bool,
    }
    struct Mouse(Rc<RefCell<State>>, [u8; 90]);
    impl Transport for Mouse {
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            let mut state = self.0.borrow_mut();
            let data = match (b[6], b[7]) {
                (0, 0x84) => vec![0, 0],
                (0, 0xb9) => vec![state.plate],
                (5, 0x84) => vec![state.slot],
                (2, 0x84) => vec![2, 81, 82],
                (2, 0x8c | 0x0c) => {
                    assert_eq!((b[5], b[8], b[10]), (80, 0, 0));
                    let i = usize::from(b[9] - 81);
                    if b[7] == 12 {
                        state.values[i] = b[11..18].try_into()?;
                        state.writes.push(b[9]);
                        if state.lose_ack && i == 1 {
                            state.lose_ack = false;
                            bail!("Missing acknowledgment")
                        }
                        vec![]
                    } else {
                        [b[8..11].to_vec(), state.values[i].to_vec()].concat()
                    }
                }
                _ => panic!("unexpected request"),
            };
            let r = &mut self.1;
            *r = [0; 90];
            r[0] = 2;
            r[1] = MOUSE;
            r[5] = data.len() as u8;
            r[6..8].copy_from_slice(&b[6..8]);
            r[8..8 + data.len()].copy_from_slice(&data);
            r[88] = r[2..88].iter().fold(0, |a, b| a ^ b);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.1)
        }
    }
    fn mouse() -> (Link, Rc<RefCell<State>>) {
        let state = Rc::new(RefCell::new(State {
            values: [TWO, [0; 7]],
            writes: vec![],
            slot: 1,
            plate: 4,
            lose_ack: false,
        }));
        (
            Link {
                pid: 0xa7,
                io: Box::new(Mouse(state.clone(), [0; 90])),
            },
            state,
        )
    }
    fn request() -> Result<Request> {
        let mut set = Profiles::default();
        let mut keys = Layers::default();
        for id in ["side-2-KEY_2", "side-2-KEY_3"] {
            keys[0].insert(
                id.into(),
                Assignment {
                    binding: Binding::from_report(&FOUR).unwrap(),
                    name: None,
                },
            );
        }
        set.entries.insert("Game".into(), keys);
        let plan = Plan::manual(&PRODUCTS[&0xa7], &set, "Game", Some(6), Some(1))?.unwrap();
        assert_eq!(plan.len(), 2);
        Ok(Request { plan, focus: None })
    }
    #[test]
    fn live_bank_changes_even_disabled_keys_without_a_stored_write() -> Result<()> {
        let (link, device) = mouse();
        assert!(request()?.apply_on(link)?.is_none());
        assert_eq!(device.borrow().values, [FOUR, FOUR]);
        assert_eq!(device.borrow().writes.len(), 2);
        Ok(())
    }
    #[test]
    fn wrong_slot_plate_or_unknown_assignment_abort_before_writing() -> Result<()> {
        for test in 0..3 {
            let (link, device) = mouse();
            match test {
                0 => device.borrow_mut().slot = 2,
                1 => device.borrow_mut().plate = 3,
                _ => device.borrow_mut().values[1] = [255, 0, 0, 0, 0, 0, 0],
            }
            assert!(request()?.apply_on(link).is_err());
            assert!(device.borrow().writes.is_empty());
        }
        Ok(())
    }
    #[test]
    fn lost_ack_restores_the_observed_changes_in_reverse_order() -> Result<()> {
        let (link, device) = mouse();
        device.borrow_mut().lose_ack = true;
        assert!(request()?.apply_on(link).is_err());
        let state = device.borrow();
        assert_eq!(state.values, [TWO, [0; 7]]);
        assert_eq!(state.writes.len(), 4);
        assert_eq!(state.writes[0], state.writes[3]);
        assert_eq!(state.writes[1], state.writes[2]);
        Ok(())
    }
    #[test]
    fn restore_leaves_an_external_edit_intact() -> Result<()> {
        let (link, device) = mouse();
        let mut active = Active {
            link,
            slot: Some(1),
            plate: Some(6),
            driver: false,
            focus: None,
            changed: vec![],
        };
        active.write(request()?.plan.keys)?;
        let external = [2, 2, 0, 30, 0, 0, 0];
        device.borrow_mut().values[1] = external;
        assert!(active.restore().is_err());
        assert_eq!(device.borrow().values, [TWO, external]);
        Ok(())
    }
}
