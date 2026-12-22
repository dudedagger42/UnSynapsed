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
    for (status, works) in [(0, true), (1, true), (2, true), (4, true), (3, false), (5, false)] {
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
