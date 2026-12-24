//! A keyboard left in another app's custom mode, wired and on its receiver.
use super::*;
use crate::{
    link::Transport,
    studio::{Layer, Timeline},
};
use std::{cell::RefCell, rc::Rc};

const TARGET: Output = Output::Product(0x2d7);
struct State {
    grid: [u8; 2],
    mode: Vec<u8>,
    live: Vec<u8>,
    level: u8,
    stored: Option<Vec<u8>>,
    refuse: bool,
    writes: Vec<[u8; 90]>,
}
struct Keyboard(Rc<RefCell<State>>, [u8; 90]);
impl Transport for Keyboard {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        self.1 = *b;
        if b[7] >= 0x80 {
            return Ok(());
        }
        assert!(b[6] == 15 && b[8] == 0, "only live lighting may be written");
        let mut s = self.0.borrow_mut();
        s.writes.push(*b);
        match b[7] {
            _ if s.refuse => {}
            2 if b[8..11] == [0, 0, 8] => s.live = vec![0, 5, 8, 0, 0, 0],
            2 => s.live = b[8..8 + b[5] as usize].to_vec(),
            4 => s.level = b[10],
            _ => {}
        }
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        let mut b = self.1;
        let s = self.0.borrow();
        let mut status = 2;
        let reply = match (b[6], b[7]) {
            (5, 0x84) => vec![1],
            (0, 0x84) => s.mode.clone(),
            (0, 0x86) => vec![1, 0, 0],
            (15, 0x80) => vec![5, 25, 3, s.grid[0], s.grid[1]],
            (15, 0x81) => vec![b[8], 0, 1, 2, 3, 4, 5, 6, 7, 8],
            (15, 0x82) if b[8] == 0 => s.live.clone(),
            (15, 0x82) => s.stored.clone().unwrap_or_else(|| {
                status = 5;
                vec![]
            }),
            (15, 0x84) => vec![b[8], b[9], s.level],
            (15, 0x90) => vec![1],
            (15, 2 | 3) if s.refuse => {
                status = 3;
                vec![]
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
fn keyboard(stored: Option<Vec<u8>>) -> Rc<RefCell<State>> {
    Rc::new(RefCell::new(State {
        grid: [6, 18],
        mode: vec![0, 0],
        live: vec![0, 5, 8, 0, 0, 0],
        level: 0x80,
        stored,
        refuse: false,
        writes: vec![],
    }))
}
fn link(pid: u16, state: &Rc<RefCell<State>>) -> Link {
    Link {
        pid,
        io: Box::new(Keyboard(state.clone(), [0; 90])),
    }
}
fn wave() -> Program {
    Program::Layers(Timeline {
        level: 10,
        layers: vec![Layer::new(Kind::Wave, 4000)],
        ..Default::default()
    })
}
fn player(pid: u16, state: &Rc<RefCell<State>>, takeover: bool) -> Result<Player> {
    let routes = radio::Routes::new();
    let mut l = link(pid, state);
    let panel = Panel::capture(&mut l, &routes)?.0;
    let group = Group {
        pid: 0,
        slot: 0,
        token: 9,
        targets: BTreeMap::from([(TARGET, wave())]),
        panels: BTreeMap::new(),
        start: Instant::now(),
        replacing: BTreeMap::new(),
        takeover,
    };
    Player::prepare(l, &routes, &panel, &group, wave(), None)
}
const STORED: [u8; 9] = [1, 5, 1, 0, 0, 1, 9, 8, 7];

#[test]
fn custom_lighting_needs_consent_and_restores_the_stored_effect() -> Result<()> {
    for (pid, tx) in [(0x2d7, 0x1f), (0x2d5, 0x9f)] {
        let state = keyboard(Some(STORED.into()));
        let panel = Panel::capture(&mut link(pid, &state), &Default::default())?.0;
        assert_eq!(panel.takeover(), Some(Takeover::StoredEffect));
        assert!(panel.supports(&wave()));
        let error = player(pid, &state, false).err().unwrap().to_string();
        assert!(error.contains("Press Apply in Studio"), "{error}");
        assert!(state.borrow().writes.is_empty());

        let mut p = player(pid, &state, true)?;
        assert!(state.borrow().writes.is_empty());
        p.frame()?;
        {
            let s = state.borrow();
            // Custom mode, the timeline's 10% level, then all six rows.
            assert!(s.writes.iter().all(|b| b[1] == tx));
            assert_eq!(s.writes[0][5..14], [6, 15, 2, 0, 0, 8, 0, 0, 0]);
            assert_eq!(s.writes[1][5..11], [3, 15, 4, 0, 5, 26]);
            assert_eq!(s.writes.len(), 9);
            // The rows show once custom mode is selected again.
            assert_eq!(s.writes[8], s.writes[0]);
            for (row, b) in s.writes[2..8].iter().enumerate() {
                assert_eq!(b[5..13], [59, 15, 3, 0, 0, row as u8, 0, 17]);
            }
            // A wave over the whole keyboard is not one flat color.
            let colors: std::collections::BTreeSet<_> = s.writes[2][13..67].chunks(3).collect();
            assert!(colors.len() > 4);
        }
        p.restore()?;
        let s = state.borrow();
        let [.., effect, level] = s.writes.as_slice() else {
            unreachable!()
        };
        assert_eq!(effect[5..17], [9, 15, 2, 0, 5, 1, 0, 0, 1, 9, 8, 7]);
        assert_eq!(level[5..11], [3, 15, 4, 0, 5, 128]);
        assert_eq!(s.live, [0, 5, 1, 0, 0, 1, 9, 8, 7]);
    }
    Ok(())
}

#[test]
fn an_unreadable_or_custom_stored_effect_is_never_replaced_by_a_guess() -> Result<()> {
    for stored in [None, Some(vec![1, 5, 8, 0, 0, 0])] {
        let state = keyboard(stored);
        let panel = Panel::capture(&mut link(0x2d7, &state), &Default::default())?.0;
        assert_eq!(panel.takeover(), Some(Takeover::KeepsLast));
        let mut p = player(0x2d7, &state, true)?;
        p.frame()?;
        let sent = state.borrow().writes.len();
        p.restore()?;
        let s = state.borrow();
        assert!(s.writes[sent..].iter().all(|b| b[7] == 4));
        assert_eq!(s.live[2], 8);
    }
    Ok(())
}

#[test]
fn the_diagnostic_reads_only_and_names_the_takeover() {
    for (grid, expected) in [([6, 22], "Individual lights"), ([6, 17], "6 x 17")] {
        let state = keyboard(Some(STORED.into()));
        state.borrow_mut().grid = grid;
        let mut l = link(0x2d7, &state);
        l.io = Box::new(crate::link::ReadOnly(l.io));
        let text = check::steps(&mut l);
        assert!(text.contains("Zone 5"), "{text}");
        assert!(text.contains("after you confirm the takeover"), "{text}");
        assert!(
            text.contains(expected) && !text.contains("FAILED"),
            "{text}"
        );
        assert!(state.borrow().writes.is_empty());
    }
    assert!(check::run(0xffff).is_err());
}

#[test]
fn a_short_device_mode_reply_is_read_and_an_unknown_mode_still_stops() -> Result<()> {
    let read = |pid, mode: &[u8]| {
        let state = keyboard(None);
        state.borrow_mut().mode = mode.into();
        let mut l = link(pid, &state);
        let key = Panel::capture(&mut l, &Default::default())?.1;
        key.check(&mut l, true)?;
        // The parameter appearing later is a different reply.
        state.borrow_mut().mode = vec![mode[0], 0];
        assert_eq!(key.check(&mut l, false).is_ok(), mode.len() == 2);
        Ok::<_, anyhow::Error>(key.0.unwrap().1.driver())
    };
    for (mode, driver) in [(&[3][..], true), (&[0], false), (&[3, 0], true)] {
        assert_eq!(read(0x226, mode)?, driver);
    }
    for mode in [&[][..], &[2], &[2, 0]] {
        assert!(read(0x226, mode).is_err());
    }
    // The BlackWidow V4 Tenkeyless may leave it out like the V4 Pro does.
    assert!(read(0x2d7, &[3])?);
    assert!(read(0x2d7, &[2]).is_err());
    // So may other keyboards, because lighting only reads the mode.
    assert!(read(0x2d4, &[3, 0])?);
    assert!(read(0x2d4, &[3])?);
    // Code that changes the mode still needs both bytes.
    let state = keyboard(None);
    state.borrow_mut().mode = vec![3];
    for pid in [0x226, 0x2d7] {
        assert!(onboard::driver_mode(&mut link(pid, &state), 0).is_err());
    }
    Ok(())
}

#[test]
fn a_refused_takeover_leaves_the_other_picture_alone() -> Result<()> {
    let state = keyboard(Some(STORED.into()));
    let mut p = player(0x2d7, &state, true)?;
    state.borrow_mut().refuse = true;
    // The device still reports mode 8, exactly as it did before the request.
    let error = format!("{:#}", p.frame().unwrap_err());
    assert!(error.contains("Could not take over"), "{error}");
    assert!(p.zones[&5].foreign);
    p.restore()?;
    let s = state.borrow();
    // Only the refused request. No row and no stored effect followed.
    assert_eq!(s.writes.len(), 1);
    assert_eq!(s.writes[0][5..11], [6, 15, 2, 0, 0, 8]);
    assert_eq!(s.live, [0, 5, 8, 0, 0, 0]);
    Ok(())
}

#[test]
fn an_abandoned_takeover_leaves_the_other_lighting_alone() -> Result<()> {
    let state = keyboard(Some(STORED.into()));
    player(0x2d7, &state, true)?.restore()?;
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn our_own_scene_is_not_foreign_and_a_replacement_keeps_the_first_restore_value() -> Result<()> {
    let state = keyboard(Some(STORED.into()));
    let mut first = player(0x2d7, &state, true)?;
    first.frame()?;
    let routes = radio::Routes::new();
    let mut l = link(0x2d7, &state);
    let panel = Panel::capture_playing(&mut l, &routes, Some(&first.zones))?.0;
    assert_eq!(panel.takeover(), None);
    let group = Group {
        pid: 0,
        slot: 0,
        token: 10,
        targets: BTreeMap::new(),
        panels: BTreeMap::new(),
        start: Instant::now(),
        replacing: BTreeMap::new(),
        takeover: false,
    };
    let next = Player::prepare(l, &routes, &panel, &group, wave(), Some(&first))?;
    next.restore()?;
    assert_eq!(state.borrow().live, [0, 5, 1, 0, 0, 1, 9, 8, 7]);
    Ok(())
}

#[test]
fn both_grid_orders_match_and_another_grid_explains_why_frames_are_off() -> Result<()> {
    for grid in [[6, 18], [18, 6], [6, 22]] {
        let state = keyboard(None);
        state.borrow_mut().grid = grid;
        let panel = Panel::capture(&mut link(0x2d7, &state), &Default::default())?.0;
        assert_eq!(panel.lighting_map(), Some((1, true)));
        assert_eq!(panel.frames_blocked(), None);
    }
    let state = keyboard(None);
    state.borrow_mut().grid = [6, 17];
    let panel = Panel::capture(&mut link(0x2d7, &state), &Default::default())?.0;
    assert_eq!(panel.lighting_map(), Some((1, false)));
    assert!(panel.frames_blocked().unwrap().contains("6 x 17"));
    let huntsman = crate::studio::layout::variants(0x226)
        .map(|(_, m)| m)
        .find(|m| (m.rows, m.cols) == (9, 23))
        .unwrap();
    assert!(matrix::dimensions(0x226, huntsman, [12, 23]));
    assert!(!matrix::dimensions(0x227, huntsman, [12, 23]));
    let small = crate::studio::layout::find(0x2d7, 1).unwrap();
    assert!(matrix::dimensions(0x2d5, small, [6, 22]));
    assert!(!matrix::dimensions(0x2d4, small, [6, 22]));
    // Every light is inside both the sent rows and the reported grid.
    for (_, map) in crate::studio::layout::variants(0x2d7) {
        let mut leds = map.cells.iter().flat_map(|c| &c.leds);
        assert!(leds.all(|&at| at / 32 < 6 && at % 32 < 18));
    }
    Ok(())
}
