//! Byte-exact frames for the models with a known way to show them.
use super::*;
use crate::{
    link::Transport,
    studio::{Layer, Timeline},
};
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
pub(super) struct State {
    pub(super) regions: Vec<u8>,
    pub(super) live: BTreeMap<u8, Vec<u8>>,
    pub(super) levels: BTreeMap<u8, u8>,
    /// Reply status for frame rows and for the report that shows them.
    pub(super) row_status: u8,
    pub(super) commit_status: u8,
    pub(super) writes: Vec<[u8; 90]>,
}
pub(super) struct Device(pub(super) Rc<RefCell<State>>, pub(super) [u8; 90]);
impl Transport for Device {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        self.1 = *b;
        if b[7] >= 0x80 {
            return Ok(());
        }
        let mut s = self.0.borrow_mut();
        s.writes.push(*b);
        match (b[6], b[7]) {
            (15, 2) if b[8..11] == [0, 0, 8] => {
                for (id, effect) in &mut s.live {
                    *effect = vec![0, *id, 8, 0, 0, 0];
                }
            }
            (15, 2) => {
                s.live.insert(b[9], b[8..8 + b[5] as usize].to_vec());
            }
            (15, 4) => {
                s.levels.insert(b[9], b[10]);
            }
            (15, 3) | (3, 10 | 11) => {}
            _ => panic!("Unexpected write {:02X?}", &b[5..12]),
        }
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        let mut b = self.1;
        let s = self.0.borrow();
        let mut status = 2;
        let reply = match (b[6], b[7]) {
            (5, 0x84) => vec![1],
            (0, 0x84) => vec![0, 0],
            (0, 0x86) => vec![1, 0, 0],
            (15, 0x80) => s.regions.clone(),
            (15, 0x81) => vec![b[8], 0, 1, 2, 3, 8],
            (15, 0x82) => s.live[&b[9]].clone(),
            (15, 0x84) => vec![b[8], b[9], s.levels[&b[9]]],
            (15, 3) | (3, 11) => {
                status = s.row_status;
                b[8..8 + b[5] as usize].to_vec()
            }
            (3, 10) => {
                status = s.commit_status;
                b[8..10].to_vec()
            }
            _ => b[8..8 + b[5] as usize].to_vec(),
        };
        b[0] = status;
        b[5] = reply.len() as u8;
        b[8..].fill(0);
        b[8..8 + reply.len()].copy_from_slice(&reply);
        b[88] = b[2..88].iter().fold(0, |x, y| x ^ y);
        Ok(b)
    }
}
pub(super) fn device(regions: &[u8]) -> Rc<RefCell<State>> {
    Rc::new(RefCell::new(State {
        regions: regions.into(),
        live: regions
            .chunks_exact(5)
            .map(|r| (r[0], vec![0, r[0], 1, 0, 0, 1, 9, 8, 7]))
            .collect(),
        levels: regions.chunks_exact(5).map(|r| (r[0], 200)).collect(),
        row_status: 2,
        commit_status: 2,
        writes: vec![],
    }))
}
pub(super) fn link(pid: u16, state: &Rc<RefCell<State>>) -> Link {
    Link {
        pid,
        io: Box::new(Device(state.clone(), [0; 90])),
    }
}
pub(super) fn program(kind: Kind, color: [u8; 3]) -> Program {
    let mut layer = Layer::new(kind, 4000);
    if kind == Kind::Static {
        layer.stops.insert(0, color);
    }
    Program::Layers(Timeline {
        level: 100,
        layers: vec![layer],
        ..Default::default()
    })
}
pub(super) fn group(
    model: u16,
    panel: &Panel,
    program: &Program,
    token: u64,
    takeover: bool,
) -> Group {
    Group {
        pid: 0,
        slot: 0,
        token,
        targets: BTreeMap::from([(Output::Product(model), program.clone())]),
        panels: BTreeMap::from([(model, panel.clone())]),
        start: Instant::now(),
        replacing: BTreeMap::new(),
        takeover,
    }
}
pub(super) fn player(pid: u16, state: &Rc<RefCell<State>>, program: Program) -> Result<Player> {
    let routes = radio::Routes::new();
    let mut l = link(pid, state);
    let panel = Panel::capture(&mut l, &routes)?.0;
    let model = PRODUCTS[&pid].model;
    let group = group(model, &panel, &program, 9, true);
    Player::prepare(l, &routes, &panel, &group, program, None)
}
/// Transaction, declared length, command and arguments, padded with zeros.
pub(super) fn report(head: [u8; 4], args: &[u8]) -> [u8; 90] {
    let [tx, len, class, op] = head;
    let mut b = [0; 90];
    b[1] = tx;
    b[5..8].copy_from_slice(&[len, class, op]);
    b[8..8 + args.len()].copy_from_slice(args);
    b[88] = b[2..88].iter().fold(0, |x, y| x ^ y);
    b
}

const HUNTSMAN: [u8; 5] = [5, 0, 3, 12, 23];
const BASILISK: [u8; 15] = [1, 0, 3, 0, 0, 4, 0, 3, 0, 0, 10, 0, 3, 0, 0];

#[test]
fn every_changed_frame_is_shown_with_the_known_report() -> Result<()> {
    for (pid, regions, rows, columns, commit) in [
        (0x0226, &HUNTSMAN[..], 9, 23, [0xff, 12, 15, 2]),
        (0x00ab, &BASILISK[..], 1, 13, [0x1f, 12, 15, 2]),
    ] {
        let state = device(regions);
        let mut p = player(pid, &state, program(Kind::Wave, [0; 3]))?;
        assert!(p.stream.is_some(), "{pid:04X} must stream frames");
        p.frame()?;
        let writes = std::mem::take(&mut state.borrow_mut().writes);
        // Custom mode is still selected once before the first row.
        assert_eq!(writes[0], report([0x1f, 6, 15, 2], &[0, 0, 8]));
        let first = writes.iter().position(|b| b[7] == 3).unwrap();
        assert_eq!(writes.len(), first + rows + 1);
        for (row, b) in writes[first..first + rows].iter().enumerate() {
            let len = 5 + 3 * columns;
            assert_eq!(b[1], 0x1f);
            assert_eq!(
                b[5..13],
                [len, 15, 3, 0, 0, row as u8, 0, columns - 1],
                "{pid:04X}"
            );
        }
        assert_eq!(writes[first + rows], report(commit, &[0, 0, 8]));
        p.restore()?;
    }
    Ok(())
}

#[test]
fn an_unchanged_picture_sends_nothing() -> Result<()> {
    let state = device(&HUNTSMAN);
    let mut p = player(0x0226, &state, program(Kind::Static, [1, 2, 3]))?;
    let Program::Layers(t) = &mut p.program else {
        unreachable!()
    };
    let id = crate::studio::layout::find(0x0226, 1).unwrap();
    t.layers[0].target = Some(Output::Product(0x0226));
    t.layers[0].pixels = Some(crate::studio::layout::Selection {
        layout: 1,
        cells: id.all(),
    });
    let panel = Panel::capture(&mut link(0x0226, &state), &Default::default())?.0;
    p.stream = matrix::Stream::create(&panel, &p.program)?;
    p.frame()?;
    let sent = state.borrow().writes.len();
    p.frame()?;
    assert_eq!(state.borrow().writes.len(), sent);
    Ok(())
}

#[test]
fn a_refused_row_stops_and_a_missing_reply_does_not() -> Result<()> {
    for (status, works) in [
        (0, true),
        (1, true),
        (2, true),
        (4, true),
        (3, false),
        (5, false),
    ] {
        let state = device(&HUNTSMAN);
        state.borrow_mut().row_status = status;
        let mut p = player(0x0226, &state, program(Kind::Wave, [0; 3]))?;
        let result = p.frame();
        assert_eq!(result.is_ok(), works, "status {status}");
        let s = state.borrow();
        let rows = s.writes.iter().filter(|b| b[7] == 3).count();
        // Never sent twice, and nothing follows a refusal.
        assert_eq!(rows, if works { 9 } else { 1 });
        if let Err(e) = result {
            assert!(format!("{e:#}").contains("Lighting row 1"), "{e:#}");
            assert_eq!(s.writes.last().unwrap()[7], 3);
        }
    }
    Ok(())
}

// Captured from a Blade 16 (029F): the keyboard and its lid logo.
const BLADE: [u8; 10] = [5, 0x19, 3, 6, 16, 4, 0x19, 5, 1, 1];
#[test]
fn the_blade_16_keyboard_streams_whole_board_frames() -> Result<()> {
    let state = device(&BLADE);
    let panel = Panel::capture(&mut link(0x029f, &state), &Default::default())?.0;
    assert_eq!(panel.takeover(), Some(Takeover::Unreadable));
    assert_eq!(panel.lighting_map().map(|m| m.1), Some(false));
    assert!(panel.frames_blocked().unwrap().contains("untested"));
    for (effect, works) in [(0, true), (1, true), (2, false), (3, false)] {
        let preset = Program::Preset(Light {
            effect,
            ..Default::default()
        });
        assert_eq!(panel.supports(&preset), works, "effect {effect}");
    }
    let blue = [0, 0, 255];
    let mut p = player(0x029f, &state, program(Kind::Static, blue))?;
    assert!(p.stream.is_none());
    p.frame()?;
    let frame = {
        let s = state.borrow();
        assert!(s.writes.iter().all(|b| b[1] == 0x1f));
        // The keyboard never gets the Chroma effect that it ignores.
        assert!(!s.writes.iter().any(|b| b[6..8] == [15, 2] && b[9] != 4));
        let frame: Vec<_> = s.writes.iter().filter(|b| b[6] == 3).copied().collect();
        assert_eq!(frame.len(), 7);
        for (row, b) in frame[..6].iter().enumerate() {
            let mut args = vec![0xff, row as u8, 0, 15];
            args.extend(blue.repeat(16));
            assert_eq!(*b, report([0x1f, 52, 3, 11], &args));
        }
        assert_eq!(frame[6], report([0x1f, 2, 3, 10], &[5, 0]));
        s.writes.len()
    };
    p.frame()?;
    assert_eq!(state.borrow().writes.len(), frame);
    // Our own scene needs no second consent and still reads as ours.
    let own = Panel::capture_playing(&mut link(0x029f, &state), &Default::default(), Some(&p))?.0;
    assert_eq!(own.takeover(), None);
    p.restore()?;
    let s = state.borrow();
    // No invented color: only the brightness and the logo are restored.
    assert!(s.writes[frame..].iter().all(|b| b[6] == 15));
    assert_eq!(s.levels[&5], 200);
    assert_eq!(s.live[&4], [0, 4, 1, 0, 0, 1, 9, 8, 7]);
    Ok(())
}

#[test]
fn a_blade_row_or_activation_that_is_refused_stops_the_scene() -> Result<()> {
    for (row, commit, sent) in [(3, 2, 1), (2, 3, 7)] {
        let state = device(&BLADE);
        {
            let mut s = state.borrow_mut();
            s.row_status = row;
            s.commit_status = commit;
        }
        let mut p = player(0x029f, &state, program(Kind::Static, [0, 0, 255]))?;
        assert!(p.frame().is_err());
        let s = state.borrow();
        assert_eq!(s.writes.iter().filter(|b| b[6] == 3).count(), sent);
    }
    Ok(())
}

#[test]
fn one_device_that_cannot_start_does_not_stop_the_others() -> Result<()> {
    let routes = radio::Routes::new();
    let program = program(Kind::Wave, [0; 3]);
    let outputs = [0x00aa, 0x0226, 0x029f].map(Output::Product);
    let devices = BTreeMap::from([
        (0x00ab, device(&BASILISK)),
        (0x0226, device(&HUNTSMAN)),
        (0x029f, device(&BLADE)),
    ]);
    let mut group = Group {
        targets: outputs.map(|t| (t, program.clone())).into(),
        ..group(
            0x0226,
            &Panel::capture(&mut link(0x0226, &devices[&0x0226]), &routes)?.0,
            &program,
            9,
            true,
        )
    };
    for (&pid, state) in &devices {
        let panel = Panel::capture(&mut link(pid, state), &routes)?.0;
        group.panels.insert(PRODUCTS[&pid].model, panel);
    }
    let open = |missing: u16| {
        let devices = &devices;
        move |pid: u16| {
            ensure!(pid != missing, "Device is asleep");
            Ok(link(pid, &devices[&pid]))
        }
    };
    // The mouse does not open and the keyboard refuses its first row.
    devices[&0x0226].borrow_mut().row_status = 3;
    let mut bank = Bank::default();
    let failed = bank.start_with(&group, &routes, open(0x00ab))?;
    assert_eq!(failed.keys().copied().collect::<Vec<_>>(), outputs[..2]);
    assert_eq!(failed[&outputs[0]], "Device is asleep");
    assert!(failed[&outputs[1]].contains("refused lighting"));
    assert_eq!(bank.tokens().collect::<Vec<_>>(), [(outputs[2], 9)]);
    let text = describe(&failed);
    assert_eq!(text.lines().count(), 2, "{text}");
    // The keyboard is back on its original effect.
    assert_eq!(devices[&0x0226].borrow().live[&5][2], 1);

    // A device that fails later also stops alone and is named.
    devices[&0x0226].borrow_mut().row_status = 2;
    let mut bank = Bank::default();
    for state in devices.values() {
        assert_eq!(state.borrow().commit_status, 2);
    }
    group.replacing.clear();
    assert!(bank.start_with(&group, &routes, open(0))?.is_empty());
    devices[&0x0226].borrow_mut().row_status = 3;
    std::thread::sleep(Duration::from_millis(30));
    let error = bank.tick().unwrap_err().to_string();
    assert!(error.contains(PRODUCTS[&0x0226].name), "{error}");
    assert_eq!(bank.tokens().count(), 2);
    Ok(())
}
