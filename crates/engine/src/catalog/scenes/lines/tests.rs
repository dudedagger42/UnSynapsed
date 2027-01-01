//! Devices that really play on their own threads. The limits are generous,
//! because these tests also run on slow shared machines.
use super::*;
use crate::{
    link::Transport,
    studio::{Layer, Timeline},
};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering::SeqCst};

const KEYBOARD: u16 = super::unread::BLADE;
const MAT: u16 = super::unread::MAT;
const RECEIVER: u16 = 0x00ab;

/// What happened on one USB port.
#[derive(Default)]
struct Wire {
    /// A report that still waits for its reply.
    asked: Mutex<Option<u16>>,
    sent: Mutex<Vec<u16>>,
    mixed: AtomicUsize,
}
#[derive(Default)]
pub(in crate::catalog::scenes) struct Fake {
    wire: Arc<Wire>,
    wait: Mutex<Duration>,
    silent: AtomicBool,
    panics: AtomicBool,
    receiver: AtomicU16,
    shown: AtomicUsize,
}
struct Io(u16, Arc<Fake>, [u8; 90]);
impl Transport for Io {
    fn paired_receiver(&self) -> Option<(u16, bool)> {
        let id = self.1.receiver.load(SeqCst);
        (id != 0).then_some((id, false))
    }
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        assert!(!self.1.panics.load(SeqCst), "Simulated panic");
        self.2 = *b;
        let wire = &self.1.wire;
        if wire.asked.lock().unwrap().replace(self.0).is_some() {
            wire.mixed.fetch_add(1, SeqCst);
        }
        wire.sent.lock().unwrap().push(self.0);
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        thread::sleep(*self.1.wait.lock().unwrap());
        if self.1.wire.asked.lock().unwrap().take() != Some(self.0) {
            self.1.wire.mixed.fetch_add(1, SeqCst);
        }
        ensure!(!self.1.silent.load(SeqCst), "No response");
        let mut b = self.2;
        b[0] = 2;
        let data: &[u8] = match b[5..8] {
            [80, 15, 0x80] => &[5, 0x19, 3, 6, 16, 4, 0x19, 5, 1, 1],
            [3, 0, 0x86] => &[1, 0, 0],
            [3, 15, 0x84] => &[0, 5, 200],
            [3, 3, 0x83] => &[1, 5, 200],
            [2, 3, 10] => {
                self.1.shown.fetch_add(1, SeqCst);
                &[5, 0]
            }
            _ => &[],
        };
        if !data.is_empty() {
            b[5] = data.len() as u8;
            b[8..88].fill(0);
            b[8..8 + data.len()].copy_from_slice(data);
        }
        b[88] = b[2..88].iter().fold(0, |x, y| x ^ y);
        Ok(b)
    }
}
fn link(pid: u16, fake: &Arc<Fake>) -> Link {
    Link {
        pid,
        io: Box::new(Io(pid, fake.clone(), [0; 90])),
    }
}
/// A Wave, so every frame has another picture.
fn playing(pid: u16, fake: &Arc<Fake>) -> Result<(Output, Player)> {
    let target = Output::Product(pid);
    let program = Program::Layers(Timeline {
        level: 100,
        layers: vec![Layer::new(Kind::Wave, 4000)],
        ..Default::default()
    });
    let routes = radio::Routes::new();
    let mut l = link(pid, fake);
    let panel = super::unread::probe(&mut l, &routes)?;
    let group = Group {
        pid: 0,
        slot: 0,
        token: 7,
        targets: [(target, program.clone())].into(),
        panels: [(pid, panel.clone())].into(),
        replacing: BTreeMap::new(),
        start: Instant::now(),
    };
    let player = Player::prepare(l, &routes, &panel, &group, program, None)?;
    Ok((target, player))
}
pub(in crate::catalog::scenes) fn fake() -> Arc<Fake> {
    Arc::default()
}
pub(in crate::catalog::scenes) fn slow(fake: &Fake, wait: Duration) {
    *fake.wait.lock().unwrap() = wait;
}
pub(in crate::catalog::scenes) fn bank(devices: &[(u16, &Arc<Fake>)]) -> Result<Bank> {
    let mut bank = Bank::with_lines();
    for (pid, fake) in devices {
        let (target, mut player) = playing(*pid, fake)?;
        // The first frame of a scene is drawn by the worker.
        player.frame()?;
        bank.0.insert(target, player);
    }
    turn_over();
    Ok(bank)
}
fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let start = Instant::now();
    while !done() {
        if start.elapsed() > limit {
            return false;
        }
        thread::sleep(Duration::from_millis(5));
    }
    true
}
const LONG: Duration = Duration::from_secs(60);

#[test]
fn a_slow_device_keeps_neither_the_others_nor_the_worker_waiting() -> Result<()> {
    let (fast, slow) = (Arc::default(), Arc::default());
    let mut bank = bank(&[(KEYBOARD, &fast), (MAT, &slow)])?;
    *slow.wait.lock().unwrap() = Duration::from_secs(2);
    bank.tick()?;
    assert!(bank.0.is_empty() && bank.animated());
    assert_eq!(bank.tokens().count(), 2);
    assert_eq!(bank.clocks().count(), 2);
    // Two replies of the mat take four seconds.
    let (own, other) = (fast.shown.load(SeqCst), slow.shown.load(SeqCst));
    assert!(until(LONG, || fast.shown.load(SeqCst) >= own + 10));
    assert!(slow.shown.load(SeqCst) <= other + (fast.shown.load(SeqCst) - own) / 2);
    // The worker reaches the keyboard although the mat is in a transfer.
    let start = Instant::now();
    bank.fetch_pid(KEYBOARD);
    assert!(start.elapsed() < Duration::from_millis(1500));
    assert!(bank.0.contains_key(&Output::Product(KEYBOARD)));
    assert!(bank.lent(Output::Product(MAT)));
    bank.tick()?;
    assert!(bank.lent(Output::Product(KEYBOARD)));
    Ok(())
}

#[test]
fn a_silent_device_ends_alone_and_is_reported() -> Result<()> {
    let (fast, silent) = (Arc::default(), Arc::default());
    let mut bank = bank(&[(KEYBOARD, &fast), (MAT, &silent)])?;
    *silent.wait.lock().unwrap() = Duration::from_millis(100);
    silent.silent.store(true, SeqCst);
    let mut error = None;
    assert!(until(LONG, || {
        error = bank.tick().err();
        error.is_some()
    }));
    let error = format!("{:#}", error.unwrap());
    assert!(error.contains(Output::Product(MAT).name()), "{error}");
    assert_eq!(bank.take_lost(), [Output::Product(MAT)].into());
    assert!(bank.tokens().eq([(Output::Product(KEYBOARD), 7)]));
    let shown = fast.shown.load(SeqCst);
    assert!(until(LONG, || fast.shown.load(SeqCst) > shown + 3));
    Ok(())
}

#[test]
fn stopping_waits_for_the_frame_and_nothing_follows_it() -> Result<()> {
    for all in [false, true] {
        let fake = Arc::default();
        let mut bank = bank(&[(MAT, &fake)])?;
        *fake.wait.lock().unwrap() = Duration::from_millis(200);
        bank.tick()?;
        let sent = || fake.wire.sent.lock().unwrap().len();
        let before = sent();
        assert!(until(LONG, || sent() > before));
        if all {
            bank.relinquish();
        } else {
            bank.stop(Some(7), None, None)?;
        }
        assert!(bank.tokens().next().is_none() && !bank.animated());
        assert!(fake.wire.asked.lock().unwrap().is_none());
        let after = sent();
        thread::sleep(Duration::from_millis(400));
        bank.tick()?;
        assert_eq!(sent(), after);
        assert!(
            bank.5.all.is_empty(),
            "the thread ends with its last player"
        );
    }
    Ok(())
}

#[test]
fn devices_behind_one_receiver_take_turns_with_each_other_and_the_worker() -> Result<()> {
    let wire = Arc::<Wire>::default();
    let fake = || {
        Arc::new(Fake {
            wire: wire.clone(),
            ..Default::default()
        })
    };
    let (keyboard, mat, editor) = (fake(), fake(), fake());
    let mut bank = bank(&[(KEYBOARD, &keyboard), (MAT, &mat)])?;
    for fake in [&keyboard, &mat] {
        fake.receiver.store(RECEIVER, SeqCst);
        *fake.wait.lock().unwrap() = Duration::from_millis(2);
    }
    bank.tick()?;
    assert_eq!(bank.5.all.keys().collect::<Vec<_>>(), [&RECEIVER]);
    let mut own = link(RECEIVER, &editor);
    let shown = || (keyboard.shown.load(SeqCst), mat.shown.load(SeqCst));
    let first = shown();
    for _ in 0..20 {
        own.request(0x1f, 15, 0x84, 3, &[0, 5])?;
        let between = wire.sent.lock().unwrap().len();
        thread::sleep(Duration::from_millis(10));
        own.request(0x1f, 15, 0x84, 3, &[0, 5])?;
        // No frame came between the two steps of one operation.
        assert_eq!(wire.sent.lock().unwrap().len(), between + 1);
        turn_over();
        thread::sleep(Duration::from_millis(30));
    }
    assert!(until(LONG, || {
        let now = shown();
        now.0 > first.0 && now.1 > first.1
    }));
    bank.stop(None, None, None)?;
    assert_eq!(wire.mixed.load(SeqCst), 0);
    Ok(())
}

#[test]
fn a_frame_that_panics_ends_only_its_own_device() -> Result<()> {
    let (keyboard, mat) = (Arc::<Fake>::default(), Arc::<Fake>::default());
    let mut bank = bank(&[(KEYBOARD, &keyboard), (MAT, &mat)])?;
    for fake in [&keyboard, &mat] {
        fake.receiver.store(RECEIVER, SeqCst);
    }
    bank.tick()?;
    keyboard.panics.store(true, SeqCst);
    let mut error = None;
    assert!(until(LONG, || {
        error = bank.tick().err();
        error.is_some()
    }));
    let error = format!("{:#}", error.unwrap());
    assert!(
        error.contains(Output::Product(KEYBOARD).name()) && !error.contains('\n'),
        "{error}"
    );
    let shown = mat.shown.load(SeqCst);
    assert!(until(LONG, || mat.shown.load(SeqCst) > shown + 3));
    assert!(bank.lent(Output::Product(MAT)));
    Ok(())
}

#[test]
fn nobody_waits_twice_for_the_same_stuck_frame() {
    let line = Line::default();
    {
        let mut state = line.lock();
        state.drawing = true;
        state.stuck = true;
    }
    let start = Instant::now();
    for _ in 0..10 {
        assert!(!line.hold());
    }
    assert!(start.elapsed() < PATIENCE);
    assert!(!line.lock().held);
    line.lock().drawing = false;
    assert!(line.hold());
    assert!(line.lock().held && !line.lock().stuck);
}

#[test]
fn a_game_changes_its_picture_without_waiting_for_the_device() -> Result<()> {
    let fake = Arc::default();
    let mut bank = bank(&[(MAT, &fake)])?;
    let target = Output::Product(MAT);
    let paint = |color: u32| {
        crate::chroma::fixture(
            crate::chroma::Kind::Mousepad,
            serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":color}}),
        )
    };
    let first = paint(1);
    bank.game(MAT, &first, true, &Default::default())?;
    bank.tick()?;
    assert_eq!(bank.game_owner(target), Some(first.owner));
    *fake.wait.lock().unwrap() = Duration::from_secs(3);
    let sent = || fake.wire.sent.lock().unwrap().len();
    let before = sent();
    let mut next = paint(0xff);
    next.owner = first.owner;
    bank.game(MAT, &next, true, &Default::default())?;
    assert!(until(LONG, || sent() > before));
    let start = Instant::now();
    bank.game(MAT, &next, true, &Default::default())?;
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(bank.lent(target));
    Ok(())
}

#[test]
fn only_smooth_models_get_fast_frames_and_the_others_keep_their_pace() -> Result<()> {
    use super::mode_tests::keyboard_player;
    let start = Instant::now();
    let ms = Duration::from_millis;
    for (pid, size, key, smooth) in [
        (0x0226, [12, 23], 0x62, true),
        (0x00ab, [0, 0], 0, true),
        (0x0298, [6, 17], 0x61, false),
    ] {
        let (player, _) = keyboard_player(pid, size[0], size[1], key)?;
        // A keyboard rests longer after a long frame, a mouse doesn't need to.
        let pause = if pid == 0x00ab { 5 } else { 80 };
        let frame = if smooth { 33 } else { 100 };
        assert_eq!(player.due(start, start + ms(1)), start + ms(frame));
        assert_eq!(
            player.due(start, start + ms(400)),
            start + ms(400 + pause),
            "{pid:04X}"
        );
    }
    let (_, mat) = playing(MAT, &Arc::default())?;
    assert_eq!(mat.due(start, start + ms(1)), start + ms(33));
    Ok(())
}

const SLOW: Duration = Duration::from_millis(1200);
/// Reading the layout takes as long as the pause between two full checks.
struct Slow(Box<dyn Transport>, std::rc::Rc<std::cell::Cell<Instant>>);
impl Transport for Slow {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        if b[6..8] == [15, 0x80] {
            thread::sleep(SLOW);
            self.1.set(Instant::now());
        }
        self.0.send(b)
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        self.0.recv()
    }
}
#[test]
fn a_slow_full_check_does_not_turn_every_frame_into_one() -> Result<()> {
    let (mut player, _) = super::mode_tests::keyboard_player(0x0298, 6, 17, 0x61)?;
    let start = Instant::now();
    let read = std::rc::Rc::new(std::cell::Cell::new(start));
    let io = std::mem::replace(
        &mut player.link.io,
        Box::new(Io(0, Arc::default(), [0; 90])),
    );
    player.link.io = Box::new(Slow(io, read.clone()));
    player.verified -= FULL_CHECK;
    player.frame()?;
    // The pause counts from the end of the check, not from its start.
    assert!(read.get() > start);
    assert!(player.verified >= read.get());
    assert!(player.stream.as_ref().unwrap().refresh.unwrap() >= read.get());
    let (first, before) = (player.verified, read.get());
    for _ in 0..3 {
        player.frame()?;
        let other = read.get() != before;
        // Only a machine that stalls here may reach the next check.
        let stalled = first.elapsed() >= FULL_CHECK + SLOW;
        assert!(!other || stalled, "{:?}", first.elapsed());
    }
    Ok(())
}

/// Counts reports, and answers the one that shows a picture as told.
#[derive(Default)]
struct Busy {
    status: std::cell::Cell<u8>,
    deaf: std::cell::Cell<bool>,
    sent: std::cell::RefCell<Vec<[u8; 2]>>,
}
struct Commit(Box<dyn Transport>, std::rc::Rc<Busy>, [u8; 2]);
impl Transport for Commit {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        self.2 = [b[6], b[7]];
        self.1.sent.borrow_mut().push(self.2);
        self.0.send(b)
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        let mut b = self.0.recv()?;
        let shows = matches!(self.2, [15, 2] | [3, 10]);
        if shows || (self.1.deaf.get() && self.2[1] >= 0x80) {
            b[0] = self.1.status.get();
        }
        Ok(b)
    }
}
fn with_busy(player: &mut Player) -> std::rc::Rc<Busy> {
    let busy = std::rc::Rc::new(Busy::default());
    busy.status.set(2);
    let io = std::mem::replace(
        &mut player.link.io,
        Box::new(Io(0, Arc::default(), [0; 90])),
    );
    player.link.io = Box::new(Commit(io, busy.clone(), [0; 2]));
    busy
}
fn recolor(player: &mut Player, n: u8) {
    let Program::Layers(t) = &mut player.program else {
        unreachable!()
    };
    t.layers[0].stops.insert(0, [n, 2, 3]);
}

/// Without this, frames piled up in the keyboard until typing suffered.
#[test]
fn a_keyboard_that_does_not_confirm_a_picture_is_asked_before_the_next_one() -> Result<()> {
    let (mut player, _) = super::mode_tests::keyboard_player(0x0226, 12, 23, 0x62)?;
    player.frame()?;
    let busy = with_busy(&mut player);
    for status in [0, 1] {
        busy.status.set(status);
        busy.sent.borrow_mut().clear();
        player.stream.as_mut().unwrap().looked_now();
        recolor(&mut player, 10 + status);
        player.frame()?;
        let sent = busy.sent.borrow();
        assert_eq!(sent.last(), Some(&[15, 0x82]), "{sent:02X?}");
        assert_eq!(sent.iter().filter(|c| **c == [15, 2]).count(), 1);
    }
    Ok(())
}

#[test]
fn a_keyboard_that_stays_busy_gets_rest_and_then_its_scene_ends() -> Result<()> {
    let (mut player, _) = super::mode_tests::keyboard_player(0x0226, 12, 23, 0x62)?;
    player.frame()?;
    let busy = with_busy(&mut player);
    busy.status.set(1);
    busy.deaf.set(true);
    let start = Instant::now();
    let normal = player.due(start, start) - start;
    let mut frames = 0;
    let error = loop {
        recolor(&mut player, 20 + frames);
        frames += 1;
        busy.sent.borrow_mut().clear();
        let result = player.frame();
        // At most one question each, never the usual four.
        let sent = busy.sent.borrow();
        let asked = sent.iter().filter(|c| **c == [15, 0x82]).count();
        assert!(asked <= 1, "{sent:02X?}");
        match result {
            Ok(()) => assert!(player.due(start, start) - start > normal),
            Err(e) => break e,
        }
        assert!(frames < 10);
    };
    let error = format!("{error:#}");
    assert!(error.contains("no longer takes"), "{error}");
    Ok(())
}

#[test]
fn the_mat_starts_its_pictures_together_with_the_keyboard() {
    let ms = Duration::from_millis;
    let start = Instant::now();
    let mut beat = Beat::default();
    assert_eq!(beat.align(start + ms(33)), start + ms(33));
    beat.started(start);
    beat.started(start + ms(60));
    assert_eq!(beat.align(start + ms(93)), start + ms(120));
    // One that stopped or got too slow no longer counts.
    assert_eq!(beat.align(start + ms(400)), start + ms(400));
    beat.started(start + ms(500));
    assert_eq!(beat.align(start + ms(533)), start + ms(533));
}
