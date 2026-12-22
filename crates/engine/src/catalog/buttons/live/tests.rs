use super::*;
use crate::{link::Transport, product::Assignment};
use std::{cell::RefCell, rc::Rc};

const TWO: [u8; 7] = [2, 1, 0, 31, 0, 0, 0];
const FOUR: [u8; 7] = [2, 2, 0, 33, 0, 0, 0];
struct State {
    values: [[u8; 7]; 2],
    switches: [(u8, u8); 2],
    writes: Vec<u8>,
    slot: u8,
    plate: u8,
    lose_ack: bool,
    macro_key: u8,
}
struct Mouse(Rc<RefCell<State>>, [u8; 90]);
impl Transport for Mouse {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        let mut state = self.0.borrow_mut();
        let data = match (b[6], b[7]) {
            (0, 0x84) => vec![0, 0],
            (0, 0xb9) => vec![state.plate],
            (5, 0x84) => vec![state.slot],
            (5, 0x88) => {
                assert_eq!(b[8], state.slot);
                let mut data = vec![0; b[5] as usize];
                data[..3].copy_from_slice(&b[8..11]);
                if b[9..11] == [0, 0] {
                    data[5..21].fill(2);
                    data[21..25].copy_from_slice(b"Work");
                }
                data
            }
            (6, 0x80) => vec![0, 1],
            (6, 0x8b) => vec![0, 0, 0, 1, 0, 7],
            (6, 0x8c) => {
                let mut data = vec![0; 70];
                data[1] = 7;
                data[26..30].copy_from_slice(b"Heal");
                data
            }
            (6, 0x88) => vec![0, 7, 0, 0, 0, 4],
            (6, 0x89) => vec![0, 7, 0, 0, 0, 0, 4, 1, state.macro_key, 2, state.macro_key],
            (2, 0x84) => vec![2, state.switches[0].0, state.switches[1].0],
            (2, 0x8c | 0x0c) => {
                assert_eq!((b[5], b[8]), (10, 0));
                let i = state.switches.iter().position(|&s| s == (b[9], b[10]));
                if b[7] == 12 {
                    let i = i.unwrap();
                    state.values[i] = b[11..18].try_into()?;
                    state.writes.push(b[9]);
                    if state.lose_ack && i == 1 {
                        state.lose_ack = false;
                        bail!("Missing acknowledgment")
                    }
                    vec![]
                } else {
                    let action = i.map(|i| state.values[i]).unwrap_or_else(|| {
                        assert!(b[1] < 31 && state.switches.contains(&(b[9], b[10] ^ 1)));
                        [0; 7]
                    });
                    [b[8..11].to_vec(), action.to_vec()].concat()
                }
            }
            _ => panic!("unexpected request"),
        };
        let r = &mut self.1;
        *r = [0; 90];
        r[0] = 2;
        r[1] = b[1];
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
        switches: [(81, 0), (82, 0)],
        writes: vec![],
        slot: 1,
        plate: 4,
        lose_ack: false,
        macro_key: 4,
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
    let plan = Plan::manual(&PRODUCTS[&0xa7], &set, "Game", Some(6), Some(1), &[], false)?.unwrap();
    assert_eq!(plan.key_count(), 2);
    Ok(Request { plan, focus: None })
}
#[test]
fn manual_tilts_address_the_live_switch_and_layer_not_the_output_id() -> Result<()> {
    for pid in [0x8f, 0x90] {
        let p = &PRODUCTS[&pid];
        let mut set = Profiles::default();
        let mut layers = Layers::default();
        let outputs = [[1, 1, 104, 0, 0, 0, 0], [14, 3, 105, 0, 142, 0, 0]];
        for (index, name) in ["RepeatScrollLeft", "RepeatScrollRight"]
            .into_iter()
            .enumerate()
        {
            let input = p.layout().buttons.iter().find(|b| b.input == name).unwrap();
            layers[index].insert(
                input.id.clone(),
                Assignment {
                    binding: Binding::from_report(&outputs[index]).unwrap(),
                    name: None,
                },
            );
        }
        assert!(Plan::for_profile(p, &layers, Some(12))?.is_none());
        set.entries.insert("Browser".into(), layers);
        let plan = Plan::manual(p, &set, "Browser", Some(12), Some(1), &[], false)?.unwrap();
        assert_eq!(plan.plate, None);
        let (mut link, device) = mouse();
        link.pid = pid;
        device.borrow_mut().switches = [(52, 0), (53, 1)];
        Request { plan, focus: None }.apply_on(link, &mut BTreeMap::new())?;
        assert_eq!(device.borrow().values, outputs);
    }
    Ok(())
}
#[test]
fn live_bank_changes_even_disabled_keys_without_a_stored_write() -> Result<()> {
    let (link, device) = mouse();
    assert!(request()?.apply_on(link, &mut BTreeMap::new())?.is_none());
    assert_eq!(device.borrow().values, [FOUR, FOUR]);
    assert_eq!(device.borrow().writes.len(), 2);
    Ok(())
}
#[test]
fn switching_local_profiles_restores_the_real_prior_value_and_preserves_an_outside_edit()
-> Result<()> {
    let (link, device) = mouse();
    let mut active = BTreeMap::new();
    request()?.apply_on(link, &mut active)?;
    let again = || Link {
        pid: 0xa7,
        io: Box::new(Mouse(device.clone(), [0; 90])),
    };
    request()?.apply_on(again(), &mut active)?;
    let external = [1, 1, 105, 0, 0, 0, 0];
    device.borrow_mut().values[1] = external;
    let set = Profiles::default();
    let plan = Plan::manual(
        &PRODUCTS[&0xa7],
        &set,
        &set.selected,
        Some(6),
        Some(1),
        &[],
        true,
    )?
    .unwrap();
    Request { plan, focus: None }.apply_on(again(), &mut active)?;
    assert_eq!(device.borrow().values, [TWO, external]);
    assert_eq!(device.borrow().writes.len(), 3);
    Ok(())
}
#[test]
fn manual_edit_preserves_the_original_value_until_a_profile_switch() -> Result<()> {
    use crate::catalog::{Session, Value, buttons};
    let (link, device) = mouse();
    let mut active = BTreeMap::new();
    request()?.apply_on(link, &mut active)?;
    let changed = [1, 1, 104, 0, 0, 0, 0];
    let dpi = buttons::mouse_dpi(&PRODUCTS[&0xa7]).unwrap();
    let edit_link = Link {
        pid: 0xa7,
        io: Box::new(Mouse(device.clone(), [0; 90])),
    };
    let mut editor = Session(
        Some((edit_link, vec![(dpi, Value::Dpi(800, 800))])),
        None,
        Some(1),
    );
    for id in [81, 82] {
        let target = Target {
            pid: 0xa7,
            id,
            shift: false,
        };
        let profile = if id == 81 { "Game" } else { "Other" };
        let edit = buttons::Edit {
            old: FOUR,
            profile: profile.into(),
            binding: Binding::from_report(&changed).unwrap(),
            sequence: None,
            upload: None,
        };
        active
            .get_mut(&0xa7)
            .unwrap()
            .edit(&mut editor, target, edit)?;
    }
    let set = Profiles::default();
    let plan = Plan::manual(
        &PRODUCTS[&0xa7],
        &set,
        &set.selected,
        Some(6),
        Some(1),
        &[],
        true,
    )?
    .unwrap();
    let again = Link {
        pid: 0xa7,
        io: Box::new(Mouse(device.clone(), [0; 90])),
    };
    Request { plan, focus: None }.apply_on(again, &mut active)?;
    assert_eq!(device.borrow().values, [TWO, changed]);
    Ok(())
}
#[test]
fn reused_macro_id_with_same_name_cannot_be_restored_over_a_live_key() -> Result<()> {
    let (link, device) = mouse();
    let mut active = BTreeMap::new();
    let original = [3, 3, 0, 7, 1, 0, 0];
    device.borrow_mut().values[1] = original;
    request()?.apply_on(link, &mut active)?;
    let again = || Link {
        pid: 0xa7,
        io: Box::new(Mouse(device.clone(), [0; 90])),
    };
    let set = Profiles::default();
    let plan = Plan::manual(
        &PRODUCTS[&0xa7],
        &set,
        &set.selected,
        Some(6),
        Some(1),
        &[],
        true,
    )?
    .unwrap();
    device.borrow_mut().macro_key = 5;
    let result = Request {
        plan: plan.clone(),
        focus: None,
    }
    .apply_on(again(), &mut active);
    assert!(
        result
            .err()
            .unwrap()
            .to_string()
            .contains("missing or changed")
    );
    assert_eq!(device.borrow().values, [FOUR, FOUR]);
    assert_eq!(device.borrow().writes.len(), 2);
    device.borrow_mut().macro_key = 4;
    Request { plan, focus: None }.apply_on(again(), &mut active)?;
    assert_eq!(device.borrow().values, [TWO, original]);
    Ok(())
}
#[test]
fn matching_slot_and_name_do_not_authorize_a_replaced_profile() -> Result<()> {
    for identity in [1, 2] {
        let (link, device) = mouse();
        device.borrow_mut().slot = 2;
        let mut req = request()?;
        req.plan.manual = Some(("Game".into(), Some(2)));
        req.plan.expected_key = Some(Slot {
            id: 2,
            label: "Work".into(),
            identity: Some([identity; 16]),
        });
        let result = req.apply_on(link, &mut BTreeMap::new());
        if identity == 1 {
            assert!(result.err().unwrap().to_string().contains("replaced"));
            assert!(device.borrow().writes.is_empty());
        } else {
            result?;
            assert_eq!(device.borrow().values, [FOUR, FOUR]);
        }
    }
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
        assert!(request()?.apply_on(link, &mut BTreeMap::new()).is_err());
        assert!(device.borrow().writes.is_empty());
    }
    Ok(())
}
#[test]
fn lost_ack_restores_the_observed_changes_in_reverse_order() -> Result<()> {
    let (link, device) = mouse();
    device.borrow_mut().lose_ack = true;
    assert!(request()?.apply_on(link, &mut BTreeMap::new()).is_err());
    let state = device.borrow();
    assert_eq!(state.values, [TWO, [0; 7]]);
    assert_eq!(state.writes.len(), 4);
    assert_eq!(state.writes[0], state.writes[3]);
    assert_eq!(state.writes[1], state.writes[2]);
    Ok(())
}
#[test]
fn changed_sibling_prevents_a_second_write_when_undoing_a_paired_edit() -> Result<()> {
    let (mut link, state) = mouse();
    link.pid = 0x90;
    state.borrow_mut().switches = [(9, 0), (9, 1)];
    let target = Target {
        pid: link.pid,
        id: 9,
        shift: false,
    };
    let mut change = Change::capture(&mut link, target, TWO, FOUR)?;
    change.sibling = target.read_layers(&mut link)?.other;
    state.borrow_mut().values = [FOUR, TWO];
    let active = Active {
        link,
        slot: Some(1),
        key: None,
        plate: None,
        driver: false,
        focus: None,
        changed: vec![change],
    };
    assert!(active.restore().is_err());
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn restore_leaves_an_external_edit_intact() -> Result<()> {
    let (link, device) = mouse();
    let mut active = Active {
        link,
        slot: Some(1),
        key: None,
        plate: Some(6),
        driver: false,
        focus: None,
        changed: vec![],
    };
    active.write(request()?.plan.keys, &[])?;
    let external = [2, 2, 0, 30, 0, 0, 0];
    device.borrow_mut().values[1] = external;
    assert!(active.restore().is_err());
    assert_eq!(device.borrow().values, [TWO, external]);
    Ok(())
}
