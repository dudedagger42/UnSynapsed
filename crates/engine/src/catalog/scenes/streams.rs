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
    /// Reply status for the extended report that selects an effect.
    pub(super) mode_status: u8,
    /// Reads (command, zone) that this device does not support.
    pub(super) unsupported: Vec<(u8, u8)>,
    pub(super) asked: Vec<(u8, u8)>,
    pub(super) writes: Vec<[u8; 90]>,
}
pub(super) struct Device(pub(super) Rc<RefCell<State>>, pub(super) [u8; 90]);
impl Transport for Device {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        self.1 = *b;
        let mut s = self.0.borrow_mut();
        if b[7] >= 0x80 {
            s.asked.push((b[6], b[7]));
            return Ok(());
        }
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
            (15, 0x81) if s.unsupported.contains(&(0x81, b[8])) => {
                status = 5;
                vec![]
            }
            (15, op @ (0x82 | 0x84)) if s.unsupported.contains(&(op, b[9])) => {
                status = 5;
                vec![]
            }
            (15, 2) => {
                status = s.mode_status;
                b[8..8 + b[5] as usize].to_vec()
            }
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
        mode_status: 2,
        unsupported: vec![],
        asked: vec![],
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
fn a_failed_first_row_stops_and_a_missing_reply_is_unconfirmed() -> Result<()> {
    for (status, works) in [
        (0, true),
        (1, true),
        (2, true),
        (4, false),
        (3, false),
        (5, false),
    ] {
        let state = device(&HUNTSMAN);
        state.borrow_mut().row_status = status;
        let mut p = player(0x0226, &state, program(Kind::Wave, [0; 3]))?;
        let result = p.frame();
        assert_eq!(result.is_ok(), works, "status {status}");
        let unconfirmed = p.stream.as_ref().unwrap().unconfirmed();
        assert_eq!(unconfirmed, works && status != 2, "status {status}");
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
    assert_eq!(panel.lighting_map().map(|m| m.1), Some(true));
    assert_eq!(panel.frames_blocked(), None);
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
    let own = Panel::capture_playing(
        &mut link(0x029f, &state),
        &Default::default(),
        Some(&p.zones),
    )?
    .0;
    assert_eq!(own.takeover(), None);
    p.restore()?;
    let s = state.borrow();
    // No invented color: only the brightness is restored. The logo beside the
    // keyboard is never touched.
    assert!(s.writes[frame..].iter().all(|b| b[6] == 15));
    assert_eq!(s.levels[&5], 200);
    assert_eq!(s.live[&4], [0, 4, 1, 0, 0, 1, 9, 8, 7]);
    Ok(())
}

fn paint(color: u32) -> crate::chroma::Paint {
    crate::chroma::fixture(
        crate::chroma::Kind::Keyboard,
        serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":color}}),
    )
}
/// The colors of every frame of one color, checked byte for byte. Places
/// without a key may stay dark.
fn blade_frames(state: &Rc<RefCell<State>>) -> Vec<[u8; 3]> {
    let s = state.borrow();
    assert!(!s.writes.iter().any(|b| b[6..8] == [15, 2] && b[9] != 4));
    let rows: Vec<_> = s.writes.iter().filter(|b| b[6] == 3).collect();
    let map = crate::studio::layout::find(0x029f, 1).unwrap();
    let key = |row: usize, col: usize| {
        let at = (row * 32 + col) as u16;
        map.cells.iter().any(|c| c.leds.contains(&at))
    };
    rows.chunks(7)
        .map(|frame| {
            // Esc is the second place of the first row.
            let color: [u8; 3] = frame[0][15..18].try_into().unwrap();
            let gap = frame[0][12..15] == [0; 3];
            for (row, b) in frame[..6].iter().enumerate() {
                let mut args = vec![0xff, row as u8, 0, 15];
                for col in 0..16 {
                    let lit = !gap || key(row, col);
                    args.extend(if lit { color } else { [0; 3] });
                }
                assert_eq!(**b, report([0x1f, 52, 3, 11], &args));
            }
            assert_eq!(*frame[6], report([0x1f, 2, 3, 10], &[5, 0]));
            color
        })
        .collect()
}

#[test]
fn a_wave_gives_every_blade_key_its_own_color() -> Result<()> {
    let state = device(&BLADE);
    let mut p = player(0x029f, &state, program(Kind::Wave, [0; 3]))?;
    assert!(p.stream.is_some() && p.fast());
    p.frame()?;
    let s = state.borrow();
    let rows: Vec<_> = s.writes.iter().filter(|b| b[6] == 3).collect();
    assert_eq!(rows.len(), 7);
    let led = |row: usize, col: usize| &rows[row][12 + col * 3..15 + col * 3];
    // Esc, the key before the power button and nothing left of Esc.
    assert_ne!(led(0, 1), led(0, 14));
    assert_eq!(led(0, 0), [0; 3]);
    assert_eq!(*rows[6], report([0x1f, 2, 3, 10], &[5, 0]));
    // The keyboard never gets an effect of its own.
    assert!(!s.writes.iter().any(|b| b[6..8] == [15, 2]));
    Ok(())
}

#[test]
fn devices_draw_at_the_same_time_and_every_result_returns() {
    // Each line waits for the others, so taking turns would never end.
    let meet = std::sync::Barrier::new(3);
    let mut done = together(vec![1, 2, 3], false, |n| {
        meet.wait();
        n * 10
    });
    done.sort_unstable();
    assert_eq!(done, [10, 20, 30]);
    assert_eq!(together(vec![1, 2], true, |n| n), [1, 2]);
    assert!(together(Vec::<u8>::new(), false, |n| n).is_empty());
}

#[test]
fn a_game_waits_for_a_scene_on_the_blade_and_then_sends_frames() -> Result<()> {
    let state = device(&BLADE);
    let routes = radio::Routes::new();
    let mut l = link(0x029f, &state);
    let panel = Panel::capture(&mut l, &routes)?.0;
    let (preset, group) = game::initial(0x029f);
    let refused = Player::prepare(l, &routes, &panel, &group, preset, None);
    let error = refused.err().unwrap().to_string();
    assert!(error.contains("cannot report its color"), "{error}");
    assert!(error.contains("Play a Gamer Room scene"), "{error}");
    assert!(state.borrow().writes.is_empty());

    let mut p = player(0x029f, &state, program(Kind::Static, [0, 255, 0]))?;
    p.frame()?;
    let level = state.borrow().levels[&5];
    let mut bank = Bank::default();
    bank.0.insert(Output::Product(0x029f), p);
    bank.game(0x029f, &paint(0x0000ff), true, &routes)?;
    bank.tick_all()?;
    bank.tick_all()?;
    // The same color is not sent again before the regular refresh.
    assert_eq!(blade_frames(&state), [[0, 255, 0], [255, 0, 0]]);
    bank.game(0x029f, &paint(0xff0000), false, &routes)?;
    bank.tick_all()?;
    assert_eq!(bank.probe(0x029f, &routes)?.takeover(), None);
    bank.end_games(&Default::default())?;
    // The scene returns, and the game never changed the brightness.
    assert_eq!(
        blade_frames(&state),
        [[0, 255, 0], [255, 0, 0], [0, 0, 255], [0, 255, 0]]
    );
    assert_eq!(state.borrow().levels[&5], level);
    Ok(())
}

#[test]
fn a_still_blade_color_uses_the_confirmed_pace() -> Result<()> {
    let state = device(&BLADE);
    let mut p = player(0x029f, &state, program(Kind::Static, [0, 0, 255]))?;
    let start = Instant::now();
    p.frame()?;
    // Seven reports with 15 ms each. A moving color needs far less.
    assert!(start.elapsed() >= Duration::from_millis(105));
    assert!(p.keyboard.retry.shown);
    Ok(())
}

#[test]
fn a_passing_refusal_skips_a_frame_and_repeated_ones_stop() -> Result<()> {
    for (pid, regions) in [
        (0x00ab, &BASILISK[..]),
        (0x0226, &HUNTSMAN),
        (0x029f, &BLADE),
    ] {
        for commit in [false, true] {
            let state = device(regions);
            let refuse = |status| {
                let mut s = state.borrow_mut();
                if commit && pid == 0x029f {
                    s.commit_status = status;
                } else if commit {
                    s.mode_status = status;
                } else {
                    s.row_status = status;
                }
            };
            let mut p = player(pid, &state, program(Kind::Wave, [0; 3]))?;
            p.frame()?;
            // A full check resends everything, so every frame has a report.
            let mut next = || {
                p.verified = Instant::now() - Duration::from_secs(5);
                p.frame()
            };
            for _ in 0..2 {
                refuse(3);
                for _ in 1..matrix::failures(pid) {
                    next()?;
                }
                refuse(2);
                next()?;
            }
            refuse(3);
            for _ in 1..matrix::failures(pid) {
                next()?;
            }
            let error = format!("{:#}", next().unwrap_err());
            assert!(error.contains("frames in a row"), "{error}");
            assert!(error.contains("status 3"), "{error}");
        }
    }
    Ok(())
}

#[test]
fn another_effect_is_noticed_before_custom_mode_is_selected_again() -> Result<()> {
    let state = device(&HUNTSMAN);
    let mut p = player(0x0226, &state, program(Kind::Wave, [0; 3]))?;
    p.frame()?;
    let foreign = vec![0, 5, 3, 0, 0, 0];
    state.borrow_mut().live.insert(5, foreign.clone());
    // The next regular look at a zone finds it.
    p.stream.as_mut().unwrap().look_again();
    std::thread::sleep(Duration::from_millis(30));
    let error = p.frame().unwrap_err().to_string();
    assert!(error.contains("changed in another controller"), "{error}");
    assert_eq!(state.borrow().live[&5], foreign);
    assert_eq!(state.borrow().writes.last().unwrap()[7], 3);
    Ok(())
}

#[test]
fn the_blade_keyboard_plays_without_its_logo_or_effect_list() -> Result<()> {
    for unsupported in [
        vec![(0x81, 4)],
        vec![(0x82, 4)],
        vec![(0x84, 4)],
        vec![(0x81, 5), (0x82, 5)],
        vec![(0x81, 4), (0x81, 5), (0x82, 4), (0x82, 5)],
    ] {
        let state = device(&BLADE);
        state.borrow_mut().unsupported = unsupported;
        let mut p = player(0x029f, &state, program(Kind::Static, [0, 0, 255]))?;
        assert!(!p.zones.contains_key(&4));
        p.frame()?;
        assert_eq!(blade_frames(&state), [[0, 0, 255]]);
        p.restore()?;
    }
    // Without a readable keyboard brightness nothing is sent.
    let state = device(&BLADE);
    state.borrow_mut().unsupported = vec![(0x84, 5)];
    assert!(player(0x029f, &state, program(Kind::Static, [0, 0, 255])).is_err());
    // Other models still need every zone.
    let state = device(&BASILISK);
    state.borrow_mut().unsupported = vec![(0x81, 4)];
    assert!(player(0x00ab, &state, program(Kind::Static, [0, 0, 255])).is_err());
    assert!(state.borrow().writes.is_empty());
    Ok(())
}

#[test]
fn the_diagnostic_never_asks_a_fixed_layout_for_its_edition() {
    for (pid, regions, asks) in [
        (0x00ab, &BASILISK[..], false),
        // These two have several maps, so Studio asks as well.
        (0x029f, &BLADE, true),
        (0x0226, &HUNTSMAN, true),
    ] {
        let state = device(regions);
        let mut l = link(pid, &state);
        l.io = Box::new(crate::link::ReadOnly(l.io));
        let text = check::steps(&mut l);
        assert_eq!(state.borrow().asked.contains(&(0, 0x86)), asks, "{pid:04X}");
        assert_eq!(text.contains("fixed layout 0"), !asks, "{text}");
        assert!(state.borrow().writes.is_empty());
    }
}

#[test]
fn a_reply_to_another_row_or_with_a_wrong_length_confirms_nothing() -> Result<()> {
    use crate::link::Pace;
    struct Echo(fn(&mut [u8; 90]), [u8; 90]);
    impl Transport for Echo {
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            self.1 = *b;
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            let mut b = self.1;
            b[0] = 2;
            (self.0)(&mut b);
            b[88] = b[2..88].iter().fold(0, |x, y| x ^ y);
            ensure!(b[5] != 99, "Unplugged");
            Ok(b)
        }
    }
    let send = |edit| {
        let mut l = Link {
            pid: 0x0226,
            io: Box::new(Echo(edit, [0; 90])),
        };
        let extended = l.lighting_row(0x1f, 3, &[1, 2, 3]);
        let mut args = vec![0xff, 3, 0, 15];
        args.extend([9; 48]);
        let standard = l.lighting_report(0x1f, 3, 11, 52, &args, Pace::Row);
        [extended, standard]
    };
    for (edit, expected) in [
        ((|_| {}) as fn(&mut [u8; 90]), Delivery::Confirmed),
        (|b| b[5] = 0, Delivery::Confirmed),
        (|b| b[5] = 60, Delivery::Unconfirmed),
        (|b| b[9..11].fill(2), Delivery::Unconfirmed),
    ] {
        for result in send(edit) {
            assert_eq!(result?, expected);
        }
    }
    for edit in [(|b| b[5] = 99) as fn(&mut [u8; 90]), |b| b[0] = 4] {
        for result in send(edit) {
            assert!(result.unwrap_err().is::<Undelivered>());
        }
    }
    Ok(())
}

#[test]
fn an_unread_row_never_waits_for_a_reply() -> Result<()> {
    struct Mute(Rc<RefCell<Vec<[u8; 90]>>>);
    impl Transport for Mute {
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            self.0.borrow_mut().push(*b);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            panic!("Nommo speakers and displays are paced without replies")
        }
    }
    let sent = Rc::new(RefCell::new(vec![]));
    let mut l = Link {
        pid: 0x0517,
        io: Box::new(Mute(sent.clone())),
    };
    l.unread_row(0x1f, 0, &[1, 2, 3], Duration::ZERO)?;
    let expected = report([0x1f, 8, 15, 3], &[0, 0, 0, 0, 0, 1, 2, 3]);
    assert_eq!(*sent.borrow(), [expected]);
    Ok(())
}

#[test]
fn an_unexpected_effect_reply_is_quoted() -> Result<()> {
    let state = device(&HUNTSMAN);
    let mut p = player(0x0226, &state, program(Kind::Wave, [0; 3]))?;
    p.frame()?;
    // Custom mode with a trailing color count is not a known reply.
    state
        .borrow_mut()
        .live
        .insert(5, vec![0, 5, 8, 0, 0, 1, 7, 7, 7]);
    p.verified = Instant::now() - matrix::full_check(0x0226);
    let error = format!("{:#}", p.frame().unwrap_err());
    assert!(error.contains("Zone 5 changed"), "{error}");
    assert!(error.contains("00 05 08 00 00 01 07 07 07"), "{error}");
    Ok(())
}

#[test]
fn the_basilisk_v3_pro_wheel_comes_before_its_logo() {
    let first = |model| {
        let map = crate::studio::layout::find(model, 0).unwrap();
        let led = |region| map.cells.iter().find(|c| c.region == region).unwrap().leds[0];
        [led(1), led(4)]
    };
    // OpenRGB and uncoil list the wheel first on this mouse only.
    assert_eq!(first(0x00aa), [0, 1]);
    assert_eq!(first(0x00cc), [1, 0]);
}

#[test]
fn the_blade_keyboard_never_plays_built_in_reactive() -> Result<()> {
    let state = device(&BLADE);
    let mut panel = Panel::capture(&mut link(0x029f, &state), &Default::default())?.0;
    let mut layer = Layer::new(Kind::Reactive, 4000);
    layer.mask = [5].into();
    let reactive = Program::Layers(Timeline {
        layers: vec![layer],
        ..Default::default()
    });
    for zone in panel.zones.values_mut() {
        zone.mask |= 1 << 5;
    }
    assert!(!panel.supports(&reactive));
    // The same request works on a keyboard that shows its effects.
    panel.pid = 0x0295;
    assert!(panel.supports(&reactive));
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
    let arrivals = devices
        .keys()
        .map(|&pid| (pid, Unit::new(pid, b"unit", 1)))
        .collect();
    let failed = bank.start_with(&group, &routes, &arrivals, open(0x00ab))?;
    assert_eq!(failed.keys().copied().collect::<Vec<_>>(), outputs[..2]);
    assert_eq!(failed[&outputs[0]], "Device is asleep");
    assert!(failed[&outputs[1]].contains("refused it (status 3)"));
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
    // Without a known arrival a device is left out, and the others play.
    let mut fewer = arrivals.clone();
    fewer.remove(&0x0226);
    let failed = bank.start_with(&group, &routes, &fewer, open(0))?;
    assert_eq!(failed.keys().copied().collect::<Vec<_>>(), [outputs[1]]);
    bank.stop(None, None, None)?;
    let mut bank = Bank::default();
    assert!(
        bank.start_with(&group, &routes, &arrivals, open(0))?
            .is_empty()
    );
    devices[&0x0226].borrow_mut().row_status = 3;
    let error = (0..matrix::failures(0x0226))
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(30));
            bank.tick_all().err()
        })
        .expect("Repeated refusals must stop the keyboard")
        .to_string();
    assert!(error.contains(PRODUCTS[&0x0226].name), "{error}");
    assert_eq!(bank.tokens().count(), 2);
    Ok(())
}

#[test]
fn only_smooth_models_get_fast_frames_and_the_others_keep_their_pace() -> Result<()> {
    for (pid, setup, fast) in [(0x0226, &HUNTSMAN[..], true), (0x029f, &BLADE[..], true)] {
        let state = device(setup);
        let mut p = player(pid, &state, program(Kind::Wave, [0; 3]))?;
        assert_eq!(p.fast(), fast);
        p.frame()?;
        let mut bank = Bank::default();
        bank.0.insert(Output::Product(PRODUCTS[&pid].model), p);
        let start = Instant::now();
        bank.tick()?;
        let due = bank.0.values().next().unwrap().due.unwrap();
        assert!(due >= start + Duration::from_millis(if fast { 33 } else { 100 }));
        // Not due yet, so nothing is sent.
        let reports = state.borrow().writes.len();
        bank.tick()?;
        assert_eq!(state.borrow().writes.len(), reports);
    }
    Ok(())
}
