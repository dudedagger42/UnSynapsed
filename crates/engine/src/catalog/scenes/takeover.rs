//! A keyboard that another app left in its custom mode, by cable and receiver.
use super::mode_tests::{State, device};
use super::*;
use crate::{
    link::Transport,
    studio::{Layer, Timeline},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

const MODE: [u8; 8] = [15, 2, 0, 0, 8, 0, 0, 0];
const STORED: [u8; 9] = [1, 5, 1, 0, 0, 1, 9, 8, 7];

/// Reads as custom mode until something is written, and refuses a mode.
struct Theirs {
    io: Box<dyn Transport>,
    untouched: Cell<bool>,
    stored: Option<Vec<u8>>,
    refuses: Rc<Cell<bool>>,
    asked: [u8; 90],
}
impl Theirs {
    fn answers(&self) -> bool {
        self.asked[6..8] == [15, 0x82] && (self.asked[8] != 0 || self.untouched.get())
    }
}
impl Transport for Theirs {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        self.asked = *b;
        if self.answers() {
            return Ok(());
        }
        if b[6..8] == [15, 2] {
            ensure!(!self.refuses.get(), "No response");
            self.untouched.set(false);
        }
        self.io.send(b)
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        if !self.answers() {
            return self.io.recv();
        }
        let mut b = self.asked;
        let data = if b[8] == 0 {
            Some(vec![0, b[9], 8, 0, 0, 0])
        } else {
            self.stored.clone()
        };
        b[0] = if data.is_some() { 2 } else { 5 };
        let data = data.unwrap_or_default();
        b[5] = data.len() as u8;
        b[8..88].fill(0);
        b[8..8 + data.len()].copy_from_slice(&data);
        b[88] = b[2..88].iter().fold(0, |x, y| x ^ y);
        Ok(b)
    }
}
type Keyboard = (Link, Rc<RefCell<State>>, Rc<Cell<bool>>);
fn keyboard(pid: u16, stored: Option<&[u8]>) -> Keyboard {
    let (mut link, state) = device(pid, &[3]);
    state.borrow_mut().regions = vec![5, 1, 3, 6, 22];
    let refuses = Rc::new(Cell::new(false));
    link.io = Box::new(Theirs {
        io: link.io,
        untouched: Cell::new(true),
        stored: stored.map(<[u8]>::to_vec),
        refuses: refuses.clone(),
        asked: [0; 90],
    });
    (link, state, refuses)
}
fn note(link: &mut Link) -> Result<Panel> {
    Ok(Panel::capture_playing(link, &Default::default(), None, false, Custom::Note)?.0)
}
fn player(link: Link, panel: &Panel, token: u64) -> Result<Player> {
    let program = Program::Layers(Timeline {
        level: 10,
        layers: vec![Layer::new(Kind::Wave, 4000)],
        ..Default::default()
    });
    let group = Group {
        pid: 0,
        slot: 0,
        token,
        targets: BTreeMap::new(),
        panels: BTreeMap::new(),
        replacing: BTreeMap::new(),
        start: Instant::now(),
    };
    Player::prepare(link, &Default::default(), panel, &group, program, None)
}

#[test]
fn another_apps_lighting_needs_a_press_and_stop_shows_the_saved_effect() -> Result<()> {
    for pid in [0x02d7, 0x02d5] {
        let (mut link, state, _) = keyboard(pid, Some(&STORED));
        assert!(Panel::capture(&mut link, &Default::default()).is_err());
        let mut panel = note(&mut link)?;
        assert!(panel.foreign());
        let error = player(link, &panel, 9).err().unwrap().to_string();
        assert!(error.contains("Press Apply"), "{error}");

        // Not even a press lets a game in.
        panel.allow_takeover();
        let (link, _, _) = keyboard(pid, Some(&STORED));
        assert!(player(link, &panel, 0).is_err());
        assert!(state.borrow().writes.is_empty());

        let (link, state, _) = keyboard(pid, Some(&STORED));
        let mut player = player(link, &panel, 9)?;
        assert!(state.borrow().writes.is_empty());
        player.frame()?;
        assert_eq!(state.borrow().writes[0], MODE);
        let sent = state.borrow().writes.len();
        player.restore()?;
        let writes = &state.borrow().writes[sent..];
        assert_eq!(writes[0], [15, 2, 0, 5, 1, 0, 0, 1, 9, 8, 7]);
        assert_eq!(writes[1..], [vec![15, 4, 0, 5, 127]]);
    }
    Ok(())
}

#[test]
fn without_a_readable_saved_effect_the_last_picture_stays() -> Result<()> {
    for stored in [None, Some(&[1, 5, 8, 0, 0, 0][..])] {
        let (mut link, state, _) = keyboard(0x02d7, stored);
        let mut panel = note(&mut link)?;
        panel.allow_takeover();
        let mut player = player(link, &panel, 9)?;
        player.frame()?;
        let sent = state.borrow().writes.len();
        player.restore()?;
        assert_eq!(state.borrow().writes[sent..], [vec![15, 4, 0, 5, 127]]);
    }
    Ok(())
}

#[test]
fn a_takeover_that_never_happened_writes_nothing() -> Result<()> {
    for refused in [false, true] {
        let (mut link, state, refuses) = keyboard(0x02d7, Some(&STORED));
        let mut panel = note(&mut link)?;
        panel.allow_takeover();
        let mut player = player(link, &panel, 9)?;
        refuses.set(refused);
        if refused {
            assert!(player.frame().is_err());
            assert!(player.zones[&5].foreign);
        }
        player.restore()?;
        assert!(state.borrow().writes.is_empty());
    }
    Ok(())
}
