//! Simulated protocol 2.5 mode, slot and identity replies around a live
//! Chroma zone. The parameter values are synthetic, not firmware defaults.
use super::*;
use crate::{catalog::tests::fake, link::Transport};
use std::{cell::RefCell, rc::Rc};

struct State {
    mode: Vec<u8>,
    slot: u8,
    identity: u8,
    lose_ack: bool,
    writes: Vec<Vec<u8>>,
}
struct Device {
    lights: Link,
    state: Rc<RefCell<State>>,
    request: [u8; 90],
}
impl Transport for Device {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        self.request = *b;
        let tx = match self.lights.pid {
            0x290 | 0x296 => 0x80,
            0xa7 => 0x1f,
            _ => 0,
        };
        match (b[6], b[7]) {
            (0, 0x84) => {
                assert_eq!(b[1], tx);
                assert_eq!(&b[5..10], &[2, 0, 0x84, 0, 0]);
            }
            (5, 0x84 | 0x88) => assert_eq!(b[1], tx),
            (0, 0x86) | (15, _) => {
                assert_eq!(b[1], 0x1f | tx);
                self.lights.io.send(b)?;
                if b[7] < 128 {
                    assert_eq!(b[8], 0);
                    let mut state = self.state.borrow_mut();
                    state.writes.push(b[6..8 + b[5] as usize].to_vec());
                    ensure!(!std::mem::take(&mut state.lose_ack), "Lost acknowledgment");
                }
            }
            _ => panic!("Unexpected command {:?}", &b[6..8]),
        }
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        let mut b = self.request;
        let s = self.state.borrow();
        let data = match (b[6], b[7]) {
            (0, 0x84) => s.mode.clone(),
            (5, 0x84) => vec![s.slot],
            (5, 0x88) => {
                let mut header = b[8..8 + usize::from(b[5])].to_vec();
                if header[2] == 0 {
                    header[5] = s.identity;
                }
                header
            }
            (0, 0x86) => vec![1, 0, 0],
            (15, 0x80) => vec![5, 1, 3, 22, 6],
            (15, 0x81) => vec![5, 0, 1, 3, 5, 8],
            _ => return self.lights.io.recv(),
        };
        b[0] = 2;
        b[5] = data.len() as u8;
        b[8..8 + data.len()].copy_from_slice(&data);
        b[88] = b[2..88].iter().fold(0, |a, v| a ^ v);
        Ok(b)
    }
}
fn device(pid: u16, mode: &[u8]) -> (Link, Rc<RefCell<State>>) {
    let state = Rc::new(RefCell::new(State {
        mode: mode.to_vec(),
        slot: 1,
        identity: 7,
        lose_ack: false,
        writes: Vec::new(),
    }));
    let io = Box::new(Device {
        lights: fake(pid),
        state: state.clone(),
        request: [0; 90],
    });
    (Link { pid, io }, state)
}

fn deathstalker() -> Result<(Player, Rc<RefCell<State>>)> {
    let (mut l, state) = device(0x295, &[0, 1]);
    let routes = radio::Routes::new();
    let (panel, _, _) = Panel::capture(&mut l, &routes)?;
    assert_eq!(panel.lighting_map(), Some((1, true)));
    let group = Group {
        pid: 0,
        slot: 0,
        token: 1,
        targets: Default::default(),
        panels: Default::default(),
        replacing: Default::default(),
        start: Instant::now(),
        takeover: false,
    };
    let player = Player::prepare(
        l,
        &routes,
        &panel,
        &group,
        Program::Preset(Light::default()),
        None,
    )?;
    assert!(state.borrow().writes.is_empty());
    Ok((player, state))
}

#[test]
fn deathstalker_studio_keeps_the_parameter_and_restores_only_live_lighting() -> Result<()> {
    let (mut player, state) = deathstalker()?;
    state.borrow_mut().lose_ack = true;
    player.frame()?;
    player.restore()?;
    assert_eq!(
        state.borrow().writes,
        [
            vec![15, 2, 0, 5, 3, 0, 0, 0],
            vec![15, 4, 0, 5, 84],
            vec![15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0],
            vec![15, 4, 0, 5, 127],
        ]
    );
    Ok(())
}

#[test]
fn chroma_studio_probe_rejects_a_replaced_profile_without_writes() -> Result<()> {
    let (player, state) = deathstalker()?;
    let pid = player.link.pid;
    let mut bank = Bank::default();
    bank.0.insert(Output::Product(pid), player);
    let routes = radio::Routes::new();
    assert_eq!(bank.probe(pid, &routes)?.lighting_map(), Some((1, true)));
    state.borrow_mut().identity += 1;
    assert!(bank.probe(pid, &routes).is_err());
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn changing_only_the_parameter_blocks_further_frames_and_restore() -> Result<()> {
    let (mut player, state) = deathstalker()?;
    player.frame()?;
    assert_eq!(state.borrow().writes.len(), 2);
    state.borrow_mut().mode = vec![0, 0];
    assert!(player.frame().is_err());
    assert!(player.restore().is_err());
    assert_eq!(state.borrow().writes.len(), 2);
    Ok(())
}

#[test]
fn deathstalker_reactive_uses_the_advertised_preset_and_restores_both_values() -> Result<()> {
    use crate::studio::{Layer, Timeline};
    let (mut l, state) = device(0x295, &[0, 1]);
    let routes = radio::Routes::new();
    let (panel, _, _) = Panel::capture(&mut l, &routes)?;
    let group = Group {
        pid: 0,
        slot: 0,
        token: 2,
        targets: Default::default(),
        panels: Default::default(),
        replacing: Default::default(),
        start: Instant::now(),
        takeover: false,
    };
    let program = Program::Layers(Timeline {
        layers: vec![Layer::new(Kind::Reactive, 4000)],
        level: 10,
        ..Default::default()
    });
    let p = Player::prepare(l, &routes, &panel, &group, program, None)?;
    assert!(p.stream.is_none());
    let mut bank = Bank::default();
    bank.0.insert(Output::Product(0x295), p);
    assert!(!bank.animated());
    assert_eq!(bank.sample_keys(), None);
    assert!(state.borrow().writes.is_empty());
    bank.tick()?;
    bank.tick()?;
    bank.stop(Some(group.token), None, None)?;
    assert_eq!(
        state.borrow().writes,
        [
            vec![15, 2, 0, 5, 5, 0, 2, 1, 0, 255, 0],
            vec![15, 4, 0, 5, 26],
            vec![15, 2, 0, 5, 1, 0, 0, 1, 0, 255, 0],
            vec![15, 4, 0, 5, 127],
        ]
    );
    Ok(())
}

#[test]
fn lighting_checks_the_whole_mode_without_authorizing_mode_changes() -> Result<()> {
    for pid in [0x295, 0x290, 0x292, 0x296, 0x298, 0x2b4, 0x2eb, 0xa7] {
        let (mut l, state) = device(pid, &[3, 7]);
        let key = Profile::current(&mut l)?;
        key.check(&mut l, false)?;
        assert!(onboard::active_key(&mut l, 1).is_err());
        assert!(onboard::inspect(&mut l).is_err());
        for mode in [[3, 0], [3, 8], [0, 7]] {
            state.borrow_mut().mode = mode.to_vec();
            assert!(key.check(&mut l, false).is_err());
            assert!(key.check(&mut l, true).is_err());
        }
        assert!(state.borrow().writes.is_empty());
    }
    Ok(())
}

#[test]
fn invalid_mode_and_stale_slot_or_identity_block_live_writes() -> Result<()> {
    let (mut l, state) = device(0x295, &[0, 0]);
    let (panel, key, frames) = Panel::capture(&mut l, &Default::default())?;
    let mut zone = Zone {
        region: panel.zones[&5],
        saved: frames[&5],
        last: frames[&5],
        foreign: false,
    };
    for invalid in [
        &[][..],
        &[0],
        &[0, 0, 0],
        &[1, 0],
        &[2, 0],
        &[5, 1],
        &[255, 0],
    ] {
        state.borrow_mut().mode = invalid.to_vec();
        assert!(Panel::capture(&mut l, &Default::default()).is_err());
        assert!(
            zone.put(&mut l, &key, Frame::from_light(Light::default()))
                .is_err()
        );
    }
    state.borrow_mut().mode = vec![0, 0];
    state.borrow_mut().identity += 1;
    assert!(key.check(&mut l, true).is_err());
    state.borrow_mut().slot = 2;
    assert!(key.check(&mut l, false).is_err());
    assert!(state.borrow().writes.is_empty());
    Ok(())
}
