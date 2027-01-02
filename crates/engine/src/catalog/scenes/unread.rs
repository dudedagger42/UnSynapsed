//! Devices that take whole volatile frames but can't report the color they
//! show. Every byte was confirmed on the real devices.
//!
//! The 2023 Blade 16 keyboard (029F) acknowledges every Chroma effect and
//! ignores it. It shows standard matrix rows instead:
//! - `0F/80` lists the regions as `05 19 03 06 10 04 19 05 01 01`, the
//!   keyboard and the logo on the lid. The logo is never touched.
//! - `03/0B` with length 34h takes `[FF, row, 0, 0F]` and 16 colors.
//! - `03/0A` with `[5, 0]` shows the rows without storing them.
//!
//! The first Firefly (0C00) takes a single row, as OpenRazer documents:
//! - `03/0C` with length 32h takes `[0, 0E]` and 15 colors.
//! - `03/0A` with `[5, 0]` shows them, like on the keyboard.
//! - `03/83` with `[1, 5]` reads the brightness. Its effects stay available.
//!
//! There is no earlier color to return to, so stopping writes nothing and the
//! device keeps the last frame. Brightness is only read. A scene dims its own
//! colors instead.
use super::*;
use crate::link::{Pace, Undelivered};
use crate::studio::layout::{self, Layout};

pub(super) const BLADE: u16 = 0x029f;
pub(super) const MAT: u16 = 0x0c00;
/// The confirmed pace. The usual ten frames per second look choppy here.
const FRAME: Duration = Duration::from_millis(33);
/// A device can miss a report in passing. This many failed frames in a row end
/// a scene that already worked.
const FAILURES: u8 = 5;
/// A picture that doesn't change is sent again after this long, in case the
/// device lost it. All seven reports of a keyboard hold up the other devices.
const REPEAT: Duration = Duration::from_secs(10);

struct Format {
    tx: u8,
    zone: u8,
    rows: u8,
    cols: u8,
    /// The effects it advertises. Frames replace all of them.
    mask: u16,
}
fn format(pid: u16) -> Option<Format> {
    match pid {
        BLADE => Some(Format {
            tx: 0x1f,
            zone: 5,
            rows: 6,
            cols: 16,
            mask: 0x10f,
        }),
        MAT => Some(Format {
            tx: 0xff,
            zone: 5,
            rows: 1,
            cols: 15,
            mask: 0xf,
        }),
        _ => None,
    }
}
/// It plays whole frames only and keeps the last colors when it stops.
pub fn keeps_colors(pid: u16) -> bool {
    format(pid).is_some()
}
/// It acknowledges its built-in effects without showing them.
pub fn frames_only(pid: u16) -> bool {
    pid == BLADE
}
#[cfg(feature = "test-support")]
pub(super) fn transaction(pid: u16) -> Option<u8> {
    format(pid).map(|f| f.tx)
}
fn known(pid: u16) -> Result<Format> {
    format(pid).context("No compatible lighting zones")
}

/// Send one frame. The last report shows it, so a failed row shows nothing.
/// It only counts once the device is known to be done with it.
fn send(
    l: &mut Link,
    load: &mut load::Load,
    image: &[u8],
    moving: bool,
    unread: bool,
) -> Result<()> {
    let f = known(l.pid)?;
    let width = usize::from(f.cols) * 3;
    ensure!(
        image.len() == usize::from(f.rows) * width,
        "Check the lighting layout and live frame support"
    );
    let (pace, last) = if unread {
        (Pace::Sent, Pace::Sent)
    } else if moving {
        (Pace::Row, Pace::Commit)
    } else {
        (Pace::Still, Pace::Still)
    };
    for (row, colors) in (0u8..).zip(image.chunks_exact(width)) {
        // A single row has a shorter report without a row number.
        let (op, mut args) = if f.rows == 1 {
            (12, vec![0, f.cols - 1])
        } else {
            (11, vec![0xff, row, 0, f.cols - 1])
        };
        args.extend_from_slice(colors);
        // Its length covers three more bytes than the 15 colors need.
        let len = if f.rows == 1 { 0x32 } else { args.len() as u8 };
        // The last row is always read, as for the other models.
        let pace = if moving && bus::slow() && row + 1 < f.rows {
            Pace::Sent
        } else {
            pace
        };
        let mut report = || l.lighting_report(f.tx, (3, op), len, &args, pace);
        if moving {
            load.time(report)?;
        } else {
            report()?;
        }
    }
    let mut commit = || l.lighting_report(f.tx, (3, 10), 2, &[5, 0], last);
    let shown = if moving {
        load.time(commit)?
    } else {
        commit()?
    };
    if !unread && (!shown || bus::slow()) {
        // Any answer to a later question shows that it is done. After pictures
        // without replies, an old one could confirm this picture.
        load.time(|| crate::link::tries(1, || brightness(l, &f)))
            .map_err(|e| Undelivered(format!("{e:#}")))?;
    }
    Ok(())
}

fn brightness(l: &mut Link, f: &Format) -> Result<u8> {
    let value = if l.pid == MAT {
        Control::Brightness {
            tx: f.tx,
            extended: false,
            zone: f.zone,
        }
        .read(l)?
    } else {
        Region::new(f.tx, f.zone, f.mask).level().read_at(l, 0)?
    };
    let Value::Brightness(n) = value else {
        bail!("Invalid keyboard brightness");
    };
    Ok(n)
}

fn inspect(l: &mut Link, routes: &radio::Routes) -> Result<(Panel, u8)> {
    const LAYOUT: &str = "Check the lighting layout and live frame support";
    let pid = l.pid;
    let f = known(pid)?;
    ensure!(
        !routes.contains_key(&pid) && l.io.paired_receiver().is_none(),
        "Lighting connection changed"
    );
    let model = PRODUCTS[&pid].model;
    // The mat has a single shape and can't list its regions.
    let id = if pid == MAT {
        0
    } else {
        let raw = l.request(f.tx, 15, 0x80, 80, &[])?;
        let mut boards = crate::catalog::region_records(&raw)?
            .chunks_exact(5)
            .filter(|r| r[0] == f.zone);
        ensure!(
            boards.next().is_some_and(|r| r[2..] == [3, f.rows, f.cols]) && boards.next().is_none(),
            LAYOUT
        );
        matrix::edition(l, model, f.tx).context(LAYOUT)?
    };
    let map = layout::find(model, id).context(LAYOUT)?;
    ensure!(
        map.frames && (map.rows, map.cols) == (f.rows, f.cols),
        LAYOUT
    );
    let panel = Panel {
        pid,
        receiver: None,
        slot: None,
        zones: [(f.zone, Region::new(f.tx, f.zone, f.mask))].into(),
        map: Some(matrix::Map {
            id,
            frames: Ok(matrix::Coverage::Full),
            ports: None,
        }),
        wiring: None,
        foreign: None,
    };
    Ok((panel, brightness(l, &f)?))
}

pub(super) fn probe(l: &mut Link, routes: &radio::Routes) -> Result<Panel> {
    Ok(inspect(l, routes)?.0)
}

/// Nothing is written here. Token zero is a game without a scene below it.
pub(super) fn prepare(
    l: &mut Link,
    routes: &radio::Routes,
    prior: Option<&Player>,
    token: u64,
) -> Result<(Panel, Stream)> {
    ensure!(
        prior.is_none_or(|p| p.unread.is_some()),
        "The lighting target changed"
    );
    ensure!(token != 0, no_scene());
    let (panel, level) = inspect(l, routes)?;
    ensure!(
        level > 0,
        if l.pid == MAT {
            "Raise the mat brightness before playing lighting"
        } else {
            "Raise the keyboard brightness before playing lighting"
        }
    );
    let stream = Stream::new(&panel)?;
    Ok((panel, stream))
}
/// A game would leave its colors behind, because there is nothing to restore.
pub(super) fn no_scene() -> &'static str {
    "This device can’t report its color, so a game can’t restore it. Play a Studio scene on it first, then restart the game."
}

pub(super) struct Stream {
    zone: u8,
    map: std::sync::Arc<Layout>,
    /// What the device shows. Unknown after a failed frame.
    last: Option<Vec<u8>>,
    /// When the device took `last`.
    pub(super) sent: Instant,
    /// Failed frames in a row. `None` until the first frame was taken.
    failed: Option<u8>,
    /// The last picture whose replies were read.
    confirmed: Option<Instant>,
    pub(super) load: load::Load,
}
impl Stream {
    pub(super) fn new(panel: &Panel) -> Result<Self> {
        let (id, _) = panel.lighting_map().context("Missing lighting layout")?;
        let model = PRODUCTS[&panel.pid].model;
        Ok(Self {
            zone: known(panel.pid)?.zone,
            map: layout::shared(model, id).context("Missing lighting layout")?,
            last: None,
            sent: Instant::now(),
            failed: None,
            confirmed: None,
            load: Default::default(),
        })
    }
    pub(super) fn interval(program: &Program) -> Duration {
        match program {
            Program::Layers(t)
                if !program.screen() && t.layers.iter().all(|l| l.quick.is_none()) =>
            {
                FRAME
            }
            _ => program.frame_interval(),
        }
    }

    /// The first frame must be taken. A later one that fails is skipped, and
    /// the next is sent completely.
    pub(super) fn show(&mut self, l: &mut Link, image: Vec<u8>, full: bool) -> Result<()> {
        if self.last.as_ref() == Some(&image) && !(full && self.sent.elapsed() >= REPEAT) {
            return Ok(());
        }
        // Only a picture that keeps changing needs the fast pace.
        let moving = self.last.as_ref().is_some_and(|last| *last != image);
        let unread = moving && bus::unread(self.failed, self.confirmed, &self.load);
        let sent = send(l, &mut self.load, &image, moving, unread);
        self.load.finish(l)?;
        match sent {
            Ok(()) => {
                self.failed = Some(0);
                if !unread {
                    self.confirmed = Some(Instant::now());
                }
                self.last = Some(image);
                self.sent = Instant::now();
                Ok(())
            }
            Err(e) => {
                self.last = None;
                match &mut self.failed {
                    Some(n) if e.is::<Undelivered>() => {
                        *n += 1;
                        if *n >= FAILURES {
                            return Err(e.context("The device no longer takes lighting frames"));
                        }
                        self.load.slow_down(l);
                        Ok(())
                    }
                    _ => Err(e),
                }
            }
        }
    }

    pub(super) fn render(
        &self,
        program: &Program,
        now: Duration,
        peak: f32,
        scale: u8,
    ) -> Result<Vec<u8>> {
        let (level, ms) = match program {
            Program::Preset(l) => (l.brightness(), 0),
            Program::Layers(t) => (t.level, (now.as_millis() % u128::from(t.length)) as u32),
            Program::Catalog(_) | Program::Zones(_) => bail!("Use a supported pixel effect"),
        };
        self.image(|_, cell| {
            let rgb = match program {
                Program::Layers(t) => {
                    t.pixel(ms, matrix::zone(cell, &[self.zone]), &self.map, cell, peak)?
                }
                Program::Preset(l) => preset_rgb(*l, now)?,
                _ => [0; 3],
            };
            Ok(rgb.map(|v| adaptive::scale(adaptive::scale(v, level), scale)))
        })
    }
    pub(super) fn game_image(&self, frame: &crate::chroma::Frame) -> Result<Vec<u8>> {
        self.image(|i, cell| Ok(frame.cell(&self.map, cell, i)))
    }
    /// Row by row. Places without a key stay dark, unless one color fills the
    /// whole device.
    fn image(
        &self,
        mut color: impl FnMut(usize, &layout::Cell) -> Result<[u8; 3]>,
    ) -> Result<Vec<u8>> {
        let width = usize::from(self.map.cols);
        let mut image = vec![0; usize::from(self.map.rows) * width * 3];
        let mut colors = Vec::with_capacity(self.map.cells.len());
        for (i, cell) in self.map.cells.iter().enumerate() {
            let rgb = color(i, cell)?;
            for &led in &cell.leds {
                let led = usize::from(led);
                let at = (led / 32 * width + led % 32) * 3;
                image
                    .get_mut(at..at + 3)
                    .context("Check the lighting layout and live frame support")?
                    .copy_from_slice(&rgb);
            }
            colors.push(rgb);
        }
        if let Some(first) = colors.first()
            && colors.iter().all(|c| c == first)
        {
            image = first.repeat(usize::from(self.map.rows) * width);
        }
        Ok(image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        link::Transport,
        studio::{Layer, Timeline},
    };
    use std::{cell::RefCell, rc::Rc};

    // Captured from a Blade 16 (029F): the keyboard and its lid logo.
    const REGIONS: [u8; 11] = [5, 0x19, 3, 6, 16, 4, 0x19, 5, 1, 1, 0];
    const TARGET: Output = Output::Product(BLADE);

    struct State {
        regions: Vec<u8>,
        level: u8,
        row_status: u8,
        commit_status: u8,
        writes: Vec<[u8; 90]>,
    }
    /// Panics on every report that isn't known from the real keyboard.
    struct Keyboard(Rc<RefCell<State>>, [u8; 90]);
    impl Transport for Keyboard {
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            let mut s = self.0.borrow_mut();
            assert_eq!(b[..5], [0, 0x1f, 0, 0, 0]);
            let mut reply = *b;
            reply[0] = 2;
            let data = match b[5..8] {
                [80, 15, 0x80] => s.regions.clone(),
                [3, 0, 0x86] => vec![1, 0, 0],
                [3, 15, 0x84] => {
                    assert_eq!(b[8..10], [0, 5]);
                    vec![0, 5, s.level]
                }
                [52, 3, 11] => {
                    assert!(b[8] == 0xff && b[9] < 6 && b[10..12] == [0, 15]);
                    s.writes.push(*b);
                    reply[0] = s.row_status;
                    b[8..60].to_vec()
                }
                [2, 3, 10] => {
                    assert_eq!(b[8..10], [5, 0]);
                    s.writes.push(*b);
                    reply[0] = s.commit_status;
                    vec![5, 0]
                }
                _ => panic!("Unexpected report {:02X?}", &b[5..12]),
            };
            reply[5] = data.len() as u8;
            reply[8..88].fill(0);
            reply[8..8 + data.len()].copy_from_slice(&data);
            reply[88] = reply[2..88].iter().fold(0, |x, y| x ^ y);
            self.1 = reply;
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.1)
        }
    }
    fn keyboard() -> Rc<RefCell<State>> {
        Rc::new(RefCell::new(State {
            regions: REGIONS.into(),
            level: 200,
            row_status: 2,
            commit_status: 2,
            writes: vec![],
        }))
    }
    fn link(s: &Rc<RefCell<State>>) -> Link {
        Link {
            pid: BLADE,
            io: Box::new(Keyboard(s.clone(), [0; 90])),
        }
    }
    fn map() -> &'static Layout {
        layout::find(BLADE, 1).unwrap()
    }
    fn program(kind: Kind, color: [u8; 3], cells: Option<&[u16]>) -> Program {
        let mut layer = Layer::new(kind, 4000);
        layer.target = Some(TARGET);
        if kind == Kind::Static {
            layer.stops = [(0, color), (1000, color)].into();
        }
        layer.pixels = cells.map(|cells| layout::Selection {
            layout: 1,
            cells: cells.iter().copied().collect(),
        });
        Program::Layers(Timeline {
            length: 4000,
            level: 100,
            layers: vec![layer],
            ..Default::default()
        })
    }
    fn player(s: &Rc<RefCell<State>>, program: Program, prior: Option<&Player>) -> Result<Player> {
        let routes = radio::Routes::new();
        let mut l = link(s);
        let panel = probe(&mut l, &routes)?;
        let group = Group {
            pid: BLADE,
            slot: 0,
            token: if prior.is_none() { 1 } else { 2 },
            targets: [(TARGET, program.clone())].into(),
            panels: [(BLADE, panel.clone())].into(),
            replacing: prior.map(|p| (TARGET, p.token)).into_iter().collect(),
            start: Instant::now(),
        };
        Player::prepare(l, &routes, &panel, &group, program, prior)
    }
    /// The whole reports of one frame.
    fn reports(image: &[u8]) -> Vec<[u8; 90]> {
        let mut list = Vec::new();
        for (row, colors) in image.chunks_exact(48).enumerate() {
            let mut b = [0; 90];
            b[1] = 0x1f;
            b[5..12].copy_from_slice(&[52, 3, 11, 0xff, row as u8, 0, 15]);
            b[12..60].copy_from_slice(colors);
            list.push(b);
        }
        let mut b = [0; 90];
        b[1] = 0x1f;
        b[5..10].copy_from_slice(&[2, 3, 10, 5, 0]);
        list.push(b);
        for b in &mut list {
            b[88] = b[2..88].iter().fold(0, |x, y| x ^ y);
        }
        list
    }
    fn sent(s: &Rc<RefCell<State>>) -> Vec<[u8; 90]> {
        std::mem::take(&mut s.borrow_mut().writes)
    }

    #[test]
    fn the_blade_16_is_listed_with_its_keys_and_probing_writes_nothing() -> Result<()> {
        assert!(candidate(BLADE) && ambient_candidate(BLADE) && !reset_candidate(BLADE));
        let s = keyboard();
        let panel = probe(&mut link(&s), &radio::Routes::new())?;
        assert_eq!(panel.lighting_map(), Some((1, true)));
        // The logo on the lid isn't part of the keyboard's frames.
        assert_eq!(panel.labels().map(|l| l.0).collect::<Vec<_>>(), [5]);
        assert_eq!(panel.ambient_lights(), Some(map().visible().count()));
        for kind in [Kind::Static, Kind::Wave, Kind::Spectrum, Kind::Breathing] {
            assert!(panel.supports(&program(kind, [9; 3], None)));
            assert!(panel.supports(&program(kind, [9; 3], Some(&[0, 0x100]))));
        }
        // The keyboard only acknowledges its built-in Reactive effect.
        assert!(!panel.supports(&program(Kind::Reactive, [9; 3], None)));
        assert!(sent(&s).is_empty());
        for regions in [
            vec![4, 0x19, 5, 1, 1],
            vec![5, 0x19, 3, 6, 22],
            vec![5, 0x19, 1, 6, 16],
        ] {
            s.borrow_mut().regions = regions;
            assert!(probe(&mut link(&s), &radio::Routes::new()).is_err());
        }
        Ok(())
    }

    #[test]
    fn other_blades_keep_their_own_route() {
        for pid in [0x029e, 0x02b7, 0x02c6, 0x02e0] {
            assert!(!keeps_colors(pid), "{pid:04X}");
        }
        // The 2024 Blade 16 shares the drawing, but not the rows.
        assert_eq!(layout::variants(BLADE).count(), 9);
        assert!(layout::variants(BLADE).all(|(_, m)| m.frames));
        assert!(layout::variants(0x02b7).count() > 0);
        assert!(layout::variants(0x02b7).all(|(_, m)| !m.frames));
    }

    #[test]
    fn one_color_fills_the_whole_keyboard_and_stop_writes_nothing() -> Result<()> {
        let blue = [0, 0, 255];
        let preset = Program::Preset(Light {
            effect: 1,
            rgb: blue,
            level: 100,
            ..Default::default()
        });
        let every: Vec<_> = map().all().into_iter().collect();
        for program in [
            preset,
            program(Kind::Static, blue, None),
            program(Kind::Static, blue, Some(&every)),
        ] {
            let s = keyboard();
            let mut p = player(&s, program, None)?;
            assert!(sent(&s).is_empty());
            let start = Instant::now();
            p.frame()?;
            // Seven reports with the confirmed pause of 15 ms.
            assert!(start.elapsed() >= Duration::from_millis(105));
            let frame = reports(&blue.repeat(96));
            assert_eq!(sent(&s), frame);
            p.frame()?;
            assert!(sent(&s).is_empty());
            // The check every second doesn't send the same picture again.
            p.verified -= Duration::from_secs(1);
            p.frame()?;
            assert!(sent(&s).is_empty());
            p.verified -= Duration::from_secs(1);
            p.unread.as_mut().unwrap().sent -= REPEAT;
            p.frame()?;
            assert_eq!(sent(&s), frame);
            p.restore()?;
            assert!(sent(&s).is_empty());
        }
        Ok(())
    }

    #[test]
    fn a_single_key_lights_alone_and_dimming_stays_in_software() -> Result<()> {
        // Esc is the second place of the first row, A the third of the fourth.
        for (key, at) in [(0u16, 1), (0x301, 3 * 16 + 2)] {
            let cell = map().cells.iter().find(|c| c.id == key).unwrap();
            assert_eq!(cell.leds, [(at / 16 * 32 + at % 16) as u16]);
            let s = keyboard();
            let mut p = player(&s, program(Kind::Static, [200, 100, 0], Some(&[key])), None)?;
            p.scale = 50;
            p.frame()?;
            let mut image = [0; 288];
            image[at * 3..at * 3 + 3]
                .copy_from_slice(&[200, 100, 0].map(|v| adaptive::scale(v, 50)));
            assert_eq!(sent(&s), reports(&image));
        }
        Ok(())
    }

    /// Every key of the US keyboard and its light, from the build whose lights
    /// were right on the real keyboard.
    #[rustfmt::skip]
    const US: [(u16, u16); 80] = [
        (0x000, 0x01), (0x001, 0x02), (0x002, 0x03), (0x003, 0x04), (0x004, 0x05), (0x005, 0x06),
        (0x006, 0x07), (0x007, 0x08), (0x008, 0x09), (0x009, 0x0a), (0x00a, 0x0b), (0x00b, 0x0c),
        (0x00c, 0x0d), (0x00d, 0x0e), (0x00e, 0x0f), (0x100, 0x21), (0x101, 0x22), (0x102, 0x23),
        (0x103, 0x24), (0x104, 0x25), (0x105, 0x26), (0x106, 0x27), (0x107, 0x28), (0x108, 0x29),
        (0x109, 0x2a), (0x10a, 0x2b), (0x10b, 0x2c), (0x10c, 0x2d), (0x10e, 0x2f), (0x200, 0x41),
        (0x201, 0x42), (0x202, 0x43), (0x203, 0x44), (0x204, 0x45), (0x205, 0x46), (0x206, 0x47),
        (0x207, 0x48), (0x208, 0x49), (0x209, 0x4a), (0x20a, 0x4b), (0x20b, 0x4c), (0x20c, 0x4d),
        (0x20e, 0x4f), (0x300, 0x61), (0x301, 0x62), (0x302, 0x63), (0x303, 0x64), (0x304, 0x65),
        (0x305, 0x66), (0x306, 0x67), (0x307, 0x68), (0x308, 0x69), (0x309, 0x6a), (0x30a, 0x6b),
        (0x30b, 0x6c), (0x30e, 0x6f), (0x400, 0x81), (0x402, 0x83), (0x403, 0x84), (0x404, 0x85),
        (0x405, 0x86), (0x406, 0x87), (0x407, 0x88), (0x408, 0x89), (0x409, 0x8a), (0x40a, 0x8b),
        (0x40b, 0x8c), (0x40e, 0x8f), (0x500, 0xa1), (0x501, 0xa2), (0x502, 0xa3), (0x503, 0xa5),
        (0x506, 0xa6), (0x509, 0xa9), (0x50a, 0xaa), (0x50b, 0xab), (0x50c, 0xac), (0x50d, 0xad),
        (0x50e, 0xae), (0x60d, 0xaf),
    ];
    #[test]
    fn every_key_of_the_us_keyboard_keeps_its_light() -> Result<()> {
        assert_eq!(map().all(), US.iter().map(|key| key.0).collect());
        // Seven pictures number all keys. Each shows one binary digit.
        let mut numbers = [0; 6 * 16];
        for digit in 0..7 {
            let lit = (1..).zip(US).filter(|(n, _)| (n >> digit) & 1 == 1);
            let lit: Vec<u16> = lit.map(|(_, (key, _))| key).collect();
            let s = keyboard();
            let red = program(Kind::Static, [255, 0, 0], Some(&lit));
            player(&s, red, None)?.frame()?;
            let rows = sent(&s);
            for (at, number) in numbers.iter_mut().enumerate() {
                if rows[at / 16][12 + at % 16 * 3] == 255 {
                    *number |= 1 << digit;
                }
            }
        }
        let mut expected = [0; 6 * 16];
        for (n, (_, light)) in (1..).zip(US) {
            expected[usize::from(light / 32 * 16 + light % 32)] = n;
        }
        assert_eq!(numbers, expected);
        Ok(())
    }

    #[test]
    fn a_wave_moves_and_every_key_has_its_own_color() -> Result<()> {
        let s = keyboard();
        let mut bank = Bank::default();
        let wave = program(Kind::Wave, [0; 3], None);
        bank.0.insert(TARGET, player(&s, wave, None)?);
        assert!(bank.animated());
        assert_eq!(bank.frame_interval(), FRAME);
        bank.tick()?;
        let first = sent(&s);
        std::thread::sleep(Duration::from_millis(300));
        bank.tick()?;
        let second = sent(&s);
        assert_eq!((first.len(), second.len()), (7, 7));
        assert_ne!(first, second);
        // Esc and the key before the power button differ, and nothing is left
        // of Esc.
        let led = |col: usize| &first[0][12 + col * 3..15 + col * 3];
        assert_ne!(led(1), led(14));
        assert_eq!(led(0), [0; 3]);
        bank.stop(Some(1), None, None)?;
        assert!(bank.0.is_empty() && sent(&s).is_empty());
        Ok(())
    }

    #[test]
    fn frames_carry_the_colors_that_previews_compare_with() -> Result<()> {
        for (pid, angle) in [
            (BLADE, 0),
            (BLADE, 90),
            (BLADE, 180),
            (BLADE, 270),
            (BLADE, 330),
            (MAT, 330),
        ] {
            let s = keyboard();
            let mut p = if pid == BLADE {
                player(&s, program(Kind::Wave, [0; 3], None), None)?
            } else {
                mat_player(&s, mat_program(Kind::Wave, [0; 3], None), None)?
            };
            let Program::Layers(t) = &mut p.program else {
                unreachable!()
            };
            t.layers[0].angle = angle;
            let t = t.clone();
            p.start -= Duration::from_millis(700);
            let from = p.start.elapsed().as_millis() as u32;
            p.frame()?;
            let to = p.start.elapsed().as_millis() as u32;
            let id = u8::from(pid == BLADE);
            let first = if pid == BLADE { 12 } else { 10 };
            let rows = sent(&s);
            let shown: BTreeMap<_, _> = layout::find(pid, id)
                .unwrap()
                .visible()
                .map(|c| {
                    let led = usize::from(c.leds[0]);
                    let at = first + led % 32 * 3;
                    let row = &rows[led / 32];
                    (c.id, [row[at], row[at + 1], row[at + 2]])
                })
                .collect();
            let mut moments =
                (from..=to).map(|ms| simulated_colors(pid, (id, true), &[5], &t, ms).unwrap());
            assert!(moments.any(|colors| colors == shown), "{pid:04X} {angle}");
        }
        Ok(())
    }

    #[test]
    fn a_new_scene_replaces_a_running_one_in_a_single_frame() -> Result<()> {
        let s = keyboard();
        let mut old = player(&s, program(Kind::Static, [1, 2, 3], None), None)?;
        old.frame()?;
        sent(&s);
        let mut new = player(&s, program(Kind::Static, [3, 2, 1], None), Some(&old))?;
        old.restore()?;
        assert!(sent(&s).is_empty());
        new.frame()?;
        assert_eq!(sent(&s), reports(&[3, 2, 1].repeat(96)));
        Ok(())
    }

    #[test]
    fn a_refused_first_frame_ends_the_start_and_shows_nothing() -> Result<()> {
        for (row, commit, count) in [(3, 2, 1), (2, 5, 7)] {
            let s = keyboard();
            s.borrow_mut().row_status = row;
            s.borrow_mut().commit_status = commit;
            let mut p = player(&s, program(Kind::Static, [9; 3], None), None)?;
            assert!(p.frame().is_err());
            assert_eq!(sent(&s).len(), count);
            p.restore()?;
            assert!(sent(&s).is_empty());
        }
        // Without light nothing would be visible, and brightness is only read.
        let s = keyboard();
        s.borrow_mut().level = 0;
        assert!(player(&s, program(Kind::Static, [9; 3], None), None).is_err());
        assert!(sent(&s).is_empty());
        Ok(())
    }

    #[test]
    fn a_passing_error_skips_a_frame_and_repeated_ones_end_the_scene() -> Result<()> {
        for commit in [false, true] {
            let s = keyboard();
            let status = |code| {
                let mut s = s.borrow_mut();
                if commit {
                    s.commit_status = code;
                } else {
                    s.row_status = code;
                }
            };
            let mut p = player(&s, program(Kind::Wave, [0; 3], None), None)?;
            p.frame()?;
            let mut next = || {
                p.verified -= Duration::from_secs(1);
                p.frame()
            };
            for _ in 0..2 {
                status(3);
                for _ in 1..FAILURES {
                    next()?;
                }
                status(2);
                sent(&s);
                next()?;
                assert_eq!(sent(&s).len(), 7);
            }
            status(3);
            for _ in 1..FAILURES {
                next()?;
            }
            let error = format!("{:#}", next().unwrap_err());
            assert!(error.contains("no longer takes"), "{error}");
            assert!(error.contains("device status 3"), "{error}");
        }
        Ok(())
    }

    #[test]
    fn a_missing_reply_is_no_error() -> Result<()> {
        for status in [0, 1] {
            let s = keyboard();
            s.borrow_mut().row_status = status;
            s.borrow_mut().commit_status = status;
            let mut p = player(&s, program(Kind::Static, [9; 3], None), None)?;
            p.frame()?;
            // Never sent twice.
            assert_eq!(sent(&s).len(), 7);
        }
        Ok(())
    }

    #[test]
    fn a_game_needs_a_scene_to_return_to() -> Result<()> {
        let paint = crate::chroma::fixture(
            crate::chroma::Kind::Keyboard,
            serde_json::json!({"effect":"CHROMA_STATIC","param":{"color":0xff}}),
        );
        let routes = radio::Routes::new();
        let mut bank = Bank::default();
        let refused = bank.game(BLADE, &paint, true, &routes).unwrap_err();
        assert!(refused.to_string().contains("Play a Studio scene"));
        let s = keyboard();
        let green = program(Kind::Static, [0, 255, 0], None);
        bank.0.insert(TARGET, player(&s, green, None)?);
        bank.tick()?;
        sent(&s);
        bank.game(BLADE, &paint, true, &routes)?;
        bank.tick()?;
        assert_eq!(sent(&s), reports(&[255, 0, 0].repeat(96)));
        assert_eq!(bank.probe(BLADE, &routes)?.lighting_map(), Some((1, true)));
        bank.end_games(&Default::default())?;
        assert_eq!(sent(&s), reports(&[0, 255, 0].repeat(96)));
        assert_eq!(bank.tokens().collect::<Vec<_>>(), [(TARGET, 1)]);
        Ok(())
    }

    #[test]
    fn linked_quick_effects_use_frames_instead_of_ignored_presets() -> Result<()> {
        use crate::product::Preference;
        let panel = probe(&mut link(&keyboard()), &radio::Routes::new())?;
        for name in [
            "Static",
            "Breathing",
            "Spectrum Cycling",
            "Wave",
            "Starlight",
        ] {
            let effect = Preference::Choice(name.into());
            let color = Preference::Color([1, 2, 3]);
            let program = panel.quick_frame(|key| match key {
                "Quick Effect" => Some(&effect),
                "Color" => Some(&color),
                _ => None,
            });
            assert!(program.is_some_and(|p| panel.supports(&p)), "{name}");
        }
        Ok(())
    }

    /// The first Firefly. Panics on every other report.
    struct Mat(Rc<RefCell<State>>, [u8; 90]);
    impl Transport for Mat {
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            let mut s = self.0.borrow_mut();
            assert_eq!(b[..5], [0, 0xff, 0, 0, 0]);
            self.1 = *b;
            self.1[0] = 2;
            match b[5..8] {
                [3, 3, 0x83] => {
                    assert_eq!(b[8..11], [1, 5, 0]);
                    self.1[10] = s.level;
                }
                [0x32, 3, 12] | [2, 3, 10] => {
                    s.writes.push(*b);
                    self.1[0] = s.row_status;
                }
                _ => panic!("Unexpected report {:02X?}", &b[5..12]),
            }
            self.1[88] = self.1[2..88].iter().fold(0, |x, y| x ^ y);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.1)
        }
    }
    const MAT_TARGET: Output = Output::Product(MAT);
    fn mat(s: &Rc<RefCell<State>>) -> Link {
        Link {
            pid: MAT,
            io: Box::new(Mat(s.clone(), [0; 90])),
        }
    }
    fn mat_program(kind: Kind, color: [u8; 3], cells: Option<&[u16]>) -> Program {
        let Program::Layers(mut t) = program(kind, color, cells) else {
            unreachable!()
        };
        t.layers[0].target = Some(MAT_TARGET);
        if let Some(saved) = &mut t.layers[0].pixels {
            saved.layout = 0;
        }
        Program::Layers(t)
    }
    fn mat_player(
        s: &Rc<RefCell<State>>,
        program: Program,
        prior: Option<&Player>,
    ) -> Result<Player> {
        let routes = radio::Routes::new();
        let mut l = mat(s);
        let panel = probe(&mut l, &routes)?;
        assert!(panel.supports(&program));
        let group = Group {
            pid: MAT,
            slot: 0,
            token: if prior.is_none() { 1 } else { 2 },
            targets: [(MAT_TARGET, program.clone())].into(),
            panels: [(MAT, panel.clone())].into(),
            replacing: prior.map(|p| (MAT_TARGET, p.token)).into_iter().collect(),
            start: Instant::now(),
        };
        Player::prepare(l, &routes, &panel, &group, program, prior)
    }
    /// The two whole reports of one frame.
    fn mat_reports(colors: &[u8]) -> Vec<[u8; 90]> {
        let mut row = [0; 90];
        row[1] = 0xff;
        row[5..10].copy_from_slice(&[0x32, 3, 12, 0, 14]);
        row[10..55].copy_from_slice(colors);
        row[88] = row[2..88].iter().fold(0, |x, y| x ^ y);
        let mut commit = [0; 90];
        commit[1] = 0xff;
        commit[5..10].copy_from_slice(&[2, 3, 10, 5, 0]);
        commit[88] = 2 ^ 3 ^ 10 ^ 5;
        vec![row, commit]
    }

    #[test]
    fn the_first_firefly_is_listed_and_other_mats_keep_their_route() -> Result<()> {
        assert!(candidate(MAT) && ambient_candidate(MAT) && !reset_candidate(MAT));
        assert!(!adaptive::candidate(MAT) && !frames_only(MAT));
        for pid in [0x0c01, 0x0c02, 0x0c04, 0x0068] {
            assert!(!keeps_colors(pid), "{pid:04X}");
        }
        let s = keyboard();
        let panel = probe(&mut mat(&s), &radio::Routes::new())?;
        assert_eq!(panel.lighting_map(), Some((0, true)));
        assert!(probe(&mut mat(&s), &[(MAT, 123)].into()).is_err());
        s.borrow_mut().level = 0;
        let red = mat_program(Kind::Static, [255, 0, 0], None);
        let error = mat_player(&s, red, None).err().unwrap();
        assert!(error.to_string().contains("mat brightness"));
        assert!(sent(&s).is_empty());
        Ok(())
    }

    #[test]
    fn the_first_firefly_gets_its_exact_row_and_stop_writes_nothing() -> Result<()> {
        let red = mat_program(Kind::Static, [255, 0, 0], None);
        let s = keyboard();
        let mut p = mat_player(&s, red.clone(), None)?;
        assert!(sent(&s).is_empty());
        p.frame()?;
        assert_eq!(sent(&s), mat_reports(&[255, 0, 0].repeat(15)));
        p.frame()?;
        assert!(sent(&s).is_empty());
        // The row starts in the top right corner and ends in the top left.
        for (cell, led) in [(0x6, 0), (0x806, 4), (0x803, 7), (0x800, 10), (0, 14)] {
            let one = mat_program(Kind::Static, [255, 0, 0], Some(&[cell]));
            let mut next = mat_player(&s, one, Some(&p))?;
            p.restore()?;
            assert!(sent(&s).is_empty());
            next.frame()?;
            let mut colors = [0; 45];
            colors[led * 3] = 255;
            assert_eq!(sent(&s), mat_reports(&colors));
            p = next;
        }
        s.borrow_mut().row_status = 3;
        assert!(mat_player(&s, red, None)?.frame().is_err());
        assert_eq!(sent(&s).len(), 1);
        Ok(())
    }

    #[test]
    fn a_wave_moves_along_the_mat_and_games_reach_every_light() -> Result<()> {
        let s = keyboard();
        let mut p = mat_player(&s, mat_program(Kind::Wave, [0; 3], None), None)?;
        p.frame()?;
        let first = sent(&s);
        assert_ne!(first[0][10..13], first[0][31..34]);
        p.start -= Duration::from_millis(1000);
        p.frame()?;
        assert_ne!(sent(&s)[0], first[0]);
        let colors: Vec<u32> = (1..=15).collect();
        let paint = crate::chroma::fixture(
            crate::chroma::Kind::Mousepad,
            serde_json::json!({"effect": "CHROMA_CUSTOM", "param": colors}),
        );
        let image = p.unread.as_ref().unwrap().game_image(&paint.frame)?;
        // Clockwise from the top right, every light has its own color.
        let red = image.iter().step_by(3).copied();
        assert!(red.eq(1..=15), "{image:?}");
        Ok(())
    }
}
