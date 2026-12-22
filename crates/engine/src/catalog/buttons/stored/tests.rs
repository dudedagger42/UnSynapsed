use super::*;
use crate::{bindings::Binding, link::Transport};
use std::{cell::RefCell, rc::Rc};

const MOUSE_PID: u16 = 0xa7;
const KEYBOARD_PID: u16 = 0x257;

#[derive(Default)]
struct State {
    actions: BTreeMap<[u8; 3], [u8; 7]>,
    writes: Vec<[u8; 10]>,
    bad_layer: bool,
}

struct Device {
    pid: u16,
    state: Rc<RefCell<State>>,
    reply: [u8; 90],
}

impl Transport for Device {
    fn send(&mut self, cmd: &[u8; 90]) -> Result<()> {
        let mut state = self.state.borrow_mut();
        assert_eq!((cmd[1], cmd[6]), (spec(self.pid).unwrap().tx, 2));
        self.reply = *cmd;
        self.reply[0] = 2;
        if cmd[7] == 0x84 {
            assert_eq!(self.pid, MOUSE_PID);
            self.reply[8..11].copy_from_slice(&[2, 1, 65]);
        } else {
            let expected = match self.pid {
                MOUSE_PID | 0xa4c => 0x0c,
                0x266 => 0x12,
                _ => 0x0d,
            };
            assert_eq!((cmd[5], cmd[7] & 0x7f), (10, expected));
            let address: [u8; 3] = cmd[8..11].try_into()?;
            if self.pid == 0xa4c {
                assert_eq!(address[2], 0);
            }
            if cmd[7] & 0x80 == 0 {
                assert_ne!(address[0], 0);
                state.writes.push(cmd[8..18].try_into()?);
                state.actions.insert(address, cmd[11..18].try_into()?);
            } else {
                let record = state.actions.get(&address).copied().unwrap_or_default();
                self.reply[11..18].copy_from_slice(&record);
                if state.bad_layer {
                    self.reply[10] ^= 1;
                }
            }
        }
        self.reply[88] = self.reply[2..88].iter().fold(0, |a, b| a ^ b);
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        Ok(self.reply)
    }
}

fn device(pid: u16) -> (Link, Rc<RefCell<State>>) {
    let state = Rc::new(RefCell::new(State::default()));
    (
        Link {
            pid,
            io: Box::new(Device {
                pid,
                state: state.clone(),
                reply: [0; 90],
            }),
        },
        state,
    )
}

fn edit(key: &str, kind: ActionKind, value: u16) -> Layers {
    let mut binding = Binding::new(kind);
    binding.value = value;
    let mut layers = Layers::default();
    layers[0].insert(
        key.to_owned(),
        Assignment {
            binding,
            name: kind.is_macro().then(|| "Example".into()),
        },
    );
    layers
}

#[test]
fn stored_inputs_have_unique_addresses_and_enforce_model_navigation() {
    for p in PRODUCTS.values() {
        let Some(&s) = spec(p.pid) else { continue };
        let mut ids = BTreeSet::new();
        let mut first = None;
        for b in p.layout().buttons.iter().filter(|b| b.editable(p)) {
            let Some(id) = physical(p, s, b) else {
                assert!(
                    matches!(p.family, "Keyboard" | "Keypad"),
                    "Missing input {} on {}",
                    b.id,
                    p.name
                );
                continue;
            };
            assert!(ids.insert(id), "Aliased input {} on {}", b.id, p.name);
            first.get_or_insert(&b.id);
        }
        let key = first.unwrap_or_else(|| panic!("No stored inputs on {}", p.name));
        for &(value, _) in crate::bindings::SLOTS {
            let layers = edit(key, ActionKind::Profile, value);
            assert_eq!(
                validate_stored(p.pid, &layers).is_ok(),
                s.permits(value),
                "Profile action {value} on {}",
                p.name
            );
        }
    }
}

#[test]
fn cycle_writes_only_reviewed_slot_and_preserves_both_thresholds() {
    for pid in [KEYBOARD_PID, 0x266] {
        let (mut link, state) = device(pid);
        if pid == 0x266 {
            state
                .borrow_mut()
                .actions
                .insert([2, 31, 0], [86, 144, 0, 0, 0, 0, 0]);
        }
        let layers = edit("KEY_A", ActionKind::Profile, 4);
        let plan = review_stored(&mut link, 0, 2, &layers).unwrap();
        assert_eq!(plan.len(), 1);
        let resolved = BTreeMap::new();
        assert!(
            plan.commit(&mut link, &resolved, |_| bail!("Slot changed"))
                .is_err()
        );
        assert!(state.borrow().writes.is_empty());
        plan.commit(&mut link, &resolved, |_| Ok(())).unwrap();
        let action = if pid == 0x266 {
            [2, 31, 0, 86, 144, 7, 1, 4, 0, 0]
        } else {
            [2, 31, 0, 7, 1, 4, 0, 0, 0, 0]
        };
        assert_eq!(state.borrow().writes, [action]);
        review_stored(&mut link, 0, 2, &layers)
            .unwrap()
            .commit(&mut link, &resolved, |_| Ok(()))
            .unwrap();
        assert_eq!(state.borrow().writes.len(), 1);
    }
}

#[test]
fn slot_six_accepts_navigation_but_not_reserved_firmware_shortcuts() {
    let (mut link, state) = device(0x2a6);
    let mut layers = edit("KEY_HOME", ActionKind::Profile, 4);
    review_stored(&mut link, 0, 6, &layers)
        .unwrap()
        .commit(&mut link, &BTreeMap::new(), |_| Ok(()))
        .unwrap();
    assert_eq!(state.borrow().writes, [[6, 80, 0, 7, 1, 4, 0, 0, 0, 0]]);
    layers.swap(0, 1);
    assert!(validate_stored(link.pid, &layers).is_err());
    assert!(validate_stored(link.pid, &edit("KEY_A", ActionKind::ProfileSlot, 2)).is_err());
    assert!(validate_stored(0x2cc, &edit("KEY_A", ActionKind::ProfileSlot, 5)).is_ok());
}

#[test]
fn controllers_have_only_one_layer_and_little_endian_media() {
    let (mut link, state) = device(0xa4c);
    let mut layers = edit("BUTTON_M1", ActionKind::Media, 0xe2);
    review_stored(&mut link, 0, 3, &layers)
        .unwrap()
        .commit(&mut link, &BTreeMap::new(), |_| Ok(()))
        .unwrap();
    assert_eq!(state.borrow().writes, [[3, 16, 0, 10, 2, 0xe2, 0, 0, 0, 0]]);
    layers.swap(0, 1);
    assert!(validate_stored(link.pid, &layers).is_err());
}

#[test]
fn rejects_stale_sibling_wrong_echo_missing_controls_and_numeric_macros() {
    let (mut link, state) = device(MOUSE_PID);
    let tx = spec(link.pid).unwrap().tx;
    let layers = edit("side-3-KEY_2", ActionKind::Profile, 4);
    assert!(review_stored(&mut link, tx, 0, &layers).is_err());
    assert!(review_stored(&mut link, tx, 6, &layers).is_err());
    assert!(review_stored(&mut link, tx ^ 1, 2, &layers).is_err());
    assert!(
        review_stored(
            &mut link,
            tx,
            2,
            &edit("side-2-KEY_2", ActionKind::Disabled, 0)
        )
        .is_err()
    );
    assert!(validate_stored(link.pid, &edit("side-3-KEY_2", ActionKind::MacroHeld, 11)).is_err());
    assert!(validate_stored(link.pid, &edit("LeftClick", ActionKind::Disabled, 0)).is_err());
    assert!(validate_stored(KEYBOARD_PID, &edit("KEY_A", ActionKind::ProfileSlot, 1)).is_err());
    state.borrow_mut().bad_layer = true;
    assert!(review_stored(&mut link, tx, 2, &layers).is_err());
    state.borrow_mut().bad_layer = false;
    let plan = review_stored(&mut link, tx, 2, &layers).unwrap();
    state
        .borrow_mut()
        .actions
        .insert([2, 65, 1], [1, 1, 3, 0, 0, 0, 0]);
    assert!(
        plan.commit(&mut link, &BTreeMap::new(), |_| Ok(()))
            .is_err()
    );
    assert!(state.borrow().writes.is_empty());
}

#[test]
fn reserves_live_and_stored_references_and_resolves_local_names() {
    let (mut link, state) = device(MOUSE_PID);
    let tx = spec(link.pid).unwrap().tx;
    state
        .borrow_mut()
        .actions
        .insert([0, 65, 1], [15, 2, 1, 7, 0, 0, 0]);
    state
        .borrow_mut()
        .actions
        .insert([2, 1, 0], [4, 2, 0, 9, 0, 0, 0]);
    assert_eq!(
        reserved(&mut link, tx, &[1, 2]).unwrap(),
        BTreeSet::from([263, 9])
    );
    let mut layers = edit("side-3-KEY_2", ActionKind::MacroRepeat, 0);
    layers[1] = layers[0].clone();
    let plan = review_stored(&mut link, tx, 2, &layers).unwrap();
    assert_eq!(plan.macro_names(), ["Example"]);
    assert!(
        plan.commit(&mut link, &BTreeMap::new(), |_| Ok(()))
            .is_err()
    );
    assert!(state.borrow().writes.is_empty());
    let resolved = BTreeMap::from([("Example".to_owned(), 0x102)]);
    plan.commit(&mut link, &resolved, |_| Ok(())).unwrap();
    assert_eq!(
        state.borrow().writes,
        [
            [2, 65, 0, 3, 3, 1, 2, 1, 0, 0],
            [2, 65, 1, 3, 3, 1, 2, 1, 0, 0]
        ]
    );
    state
        .borrow_mut()
        .actions
        .insert([1, 65, 0], [0xff, 0, 0, 0, 0, 0, 0]);
    assert!(reserved(&mut link, tx, &[1, 2]).is_err());
}

#[test]
fn analog_assignment_and_press_depth_share_a_profile_without_overwriting_each_other() -> Result<()>
{
    use crate::catalog::onboard::actuation::{Key, Plan, Tuning};
    let (mut link, state) = device(0x266);
    state
        .borrow_mut()
        .actions
        .insert([2, 31, 0], [105, 93, 1, 2, 0, 4, 0]);
    state
        .borrow_mut()
        .actions
        .insert([2, 31, 1], [105, 105, 1, 2, 0, 6, 0]);
    let mut keys = review_stored(&mut link, 0, 2, &edit("KEY_A", ActionKind::Profile, 4))?;
    let depth = Tuning {
        keys: BTreeMap::from([(
            "KEY_A".into(),
            Key {
                release: None,
                point: Some(36),
                rapid: None,
            },
        )]),
        ..Default::default()
    };
    let plan = Plan::review(&mut link, 2, &depth)?;
    let mut settings = crate::product::Profiles::default();
    depth.save(
        settings
            .preferences
            .entry(settings.selected.clone())
            .or_default(),
    );
    let options = crate::catalog::onboard::analog::project(&PRODUCTS[&link.pid], &settings);
    let review = options.review(&mut link, 2)?;
    review.expect_press(&mut keys)?;
    assert_eq!(plan.summary.len(), 1);
    assert!(state.borrow().writes.is_empty());
    review.commit(&mut link, |_| Ok(()))?;
    keys.commit(&mut link, &BTreeMap::new(), |_| Ok(()))?;
    assert_eq!(
        state.borrow().writes,
        [
            [2, 31, 0, 255, 243, 1, 2, 0, 4, 0],
            [2, 31, 1, 255, 255, 1, 2, 0, 6, 0],
            [2, 31, 0, 255, 243, 7, 1, 4, 0, 0]
        ]
    );
    Ok(())
}

#[test]
fn swapped_function_keys_use_the_shifted_address_without_touching_media() {
    for pid in [0x2c4, 0x2cd] {
        let (mut link, state) = device(pid);
        let mut keys = edit("KEY_F2", ActionKind::Shortcut, 5);
        keys.swap(0, 1);
        let plan = review_stored(&mut link, 0, 1, &keys).unwrap();
        plan.commit(&mut link, &BTreeMap::new(), |_| Ok(()))
            .unwrap();
        assert_eq!(state.borrow().writes.len(), 1);
        assert_eq!(&state.borrow().writes[0][..3], &[1, 113, 1]);
    }
}

#[test]
fn verifying_a_live_switch_decodes_the_assignment_after_both_depths() -> Result<()> {
    let (mut l, state) = device(0x266);
    let mut data = [0u8; 7];
    data[..2].copy_from_slice(&[160, 149]);
    let key = Binding {
        kind: ActionKind::Shortcut,
        value: 4,
        ..Default::default()
    }
    .encode()?;
    data[2..].copy_from_slice(&key[..5]);
    state.borrow_mut().actions.insert([1, 9, 0], data);
    verify_key(&mut l, 1, 9, 4)?;
    assert!(verify_key(&mut l, 1, 9, 5).is_err());
    state.borrow_mut().bad_layer = true;
    assert!(verify_key(&mut l, 1, 9, 4).is_err());
    assert!(state.borrow().writes.is_empty());
    Ok(())
}
