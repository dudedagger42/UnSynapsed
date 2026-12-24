//! The first Firefly (1532:0C00) takes one volatile row of 15 colors, then a
//! switch to the custom frame with no-store. It cannot report what it shows,
//! so playing needs consent and stopping leaves the last colors.
//!
//! OpenRazer documents every byte for this product ID, transaction FF:
//! - `razer_attr_write_matrix_custom_frame` sends 03/0C with length 32h
//!   (`razer_chroma_misc_one_row_set_custom_frame`).
//! - `razer_attr_write_matrix_effect_custom` sends 03/0A `[5, NOSTORE]`
//!   (`razer_chroma_standard_matrix_effect_custom_frame`).
//! - `razer_attr_read_matrix_brightness` reads 03/83 `[1, 5]`.
//! - `RazerFirefly.MATRIX_DIMS` is 1 x 15. OpenRGB lists 15 LEDs in a line too.
//!
//! <https://github.com/openrazer/openrazer/blob/d2ef6275b0a4b8accc30df10993dd0c2ed7f26dd/driver/razeraccessory_driver.c>
//! <https://github.com/openrazer/openrazer/blob/d2ef6275b0a4b8accc30df10993dd0c2ed7f26dd/driver/razerchromacommon.c>
//! <https://github.com/openrazer/openrazer/blob/d2ef6275b0a4b8accc30df10993dd0c2ed7f26dd/daemon/openrazer_daemon/hardware/mouse_mat.py>
//!
//! Neither source says where on the mat the first LED is. The layout follows
//! Razer's Chroma SDK order. `devices/leds.tsv` keeps the opposite order.
use super::*;
use crate::{link::Pace, studio::layout};

const PID: u16 = 0x0c00;
const TX: u8 = 0xff;
const ZONE: u8 = 5;
const LEDS: usize = 15;
type Row = [u8; LEDS * 3];

pub fn supported(pid: u16) -> bool {
    pid == PID
}

fn lights() -> Result<&'static layout::Layout> {
    let m = layout::find(PID, 0).context("Missing Firefly lighting map")?;
    ensure!(
        m.frames
            && m.rows == 1
            && usize::from(m.cols) == LEDS
            && m.cells.len() == LEDS
            && m.cells
                .iter()
                .enumerate()
                .all(|(i, c)| c.region == ZONE && c.leds == [i as u16]),
        "Unexpected Firefly layout"
    );
    Ok(m)
}

/// The stored level. It is only read, never written.
fn brightness(l: &mut Link) -> Result<u8> {
    let control = Control::Brightness {
        tx: TX,
        extended: false,
        zone: ZONE,
    };
    let Value::Brightness(n) = control.read(l)? else {
        bail!("Unexpected mat brightness");
    };
    Ok(n)
}

/// `owned` means that our own scene is what the mat shows now.
pub(super) fn probe(l: &mut Link, routes: &radio::Routes, owned: bool) -> Result<Panel> {
    ensure!(
        supported(l.pid) && !routes.contains_key(&l.pid) && l.io.paired_receiver().is_none(),
        "Connect a single Firefly by USB"
    );
    lights()?;
    brightness(l)?;
    let region = Region {
        tx: TX,
        id: ZONE,
        mask: 15,
    };
    Ok(Panel {
        pid: l.pid,
        receiver: None,
        zones: BTreeMap::from([(ZONE, region)]),
        map: Some(matrix::Map {
            id: 0,
            frames: true,
            blocked: None,
            ports: None,
        }),
        wiring: None,
        foreign: if owned {
            BTreeMap::new()
        } else {
            BTreeMap::from([(ZONE, None)])
        },
    })
}

pub(super) fn prepare(
    l: &mut Link,
    routes: &radio::Routes,
    prior: Option<&Player>,
) -> Result<(Panel, Stream)> {
    ensure!(
        prior.is_none_or(|p| p.firefly.is_some()),
        "The lighting target changed"
    );
    let panel = probe(l, routes, prior.is_some())?;
    ensure!(
        brightness(l)? > 0,
        "Raise the mat brightness before playing lighting"
    );
    Ok((panel, Stream::default()))
}

#[derive(Default)]
pub(super) struct Stream {
    last: Option<Row>,
    retry: Retry,
}
impl Stream {
    pub(super) fn unconfirmed(&self) -> bool {
        self.retry.unconfirmed
    }
    pub(super) fn show(&mut self, l: &mut Link, rgb: &Row, full: bool) -> Result<()> {
        if full {
            brightness(l)?;
        }
        if full || self.last.as_ref() != Some(rgb) {
            let moving = self.last.as_ref().is_some_and(|last| last != rgb);
            let shown = self.retry.accept(send(l, rgb, moving), FAILURES)?;
            self.last = shown.then_some(*rgb);
        }
        Ok(())
    }
}

fn send(l: &mut Link, rgb: &Row, moving: bool) -> Result<Delivery> {
    let (row, commit) = if moving {
        (Pace::Row, Pace::Commit)
    } else {
        (Pace::Still, Pace::Still)
    };
    let mut data = [0; 2 + LEDS * 3];
    data[1] = LEDS as u8 - 1;
    data[2..].copy_from_slice(rgb);
    let sent = l
        .lighting_report(TX, 3, 0x0c, 0x32, &data, row)
        .context("Mat colors")?;
    let shown = l
        .lighting_report(TX, 3, 0x0a, 2, &[5, 0], commit)
        .context("Mat colors were not shown")?;
    Ok(sent.max(shown))
}

pub(super) fn render(program: &Program, now: Duration, peak: f32, scale: u8) -> Result<Row> {
    let map = lights()?;
    let mut row = [0; LEDS * 3];
    for (cell, led) in map.cells.iter().zip(row.chunks_exact_mut(3)) {
        let rgb = pixel(program, now, peak, map, cell)?;
        led.copy_from_slice(&rgb.map(|v| adaptive::scale(v, scale)));
    }
    Ok(row)
}

pub(super) fn game(frame: &crate::chroma::Frame) -> Row {
    let mut row = [0; LEDS * 3];
    for (i, led) in row.chunks_exact_mut(3).enumerate() {
        led.copy_from_slice(&frame.zone(ZONE, i, LEDS));
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        link::Transport,
        studio::{Layer, Timeline},
    };
    use std::{cell::RefCell, rc::Rc};

    const TARGET: Output = Output::Product(PID);
    #[derive(Default)]
    struct State {
        level: u8,
        status: u8,
        writes: Vec<[u8; 90]>,
    }
    /// Accepts only the three documented reports.
    struct Mat(Rc<RefCell<State>>, [u8; 90]);
    impl Transport for Mat {
        fn send(&mut self, b: &[u8; 90]) -> Result<()> {
            let mut s = self.0.borrow_mut();
            self.1 = *b;
            assert_eq!(b[..5], [0, 0xff, 0, 0, 0]);
            match b[5..8] {
                [3, 3, 0x83] => {
                    assert_eq!(b[8..11], [1, 5, 0]);
                    self.1[0] = 2;
                    self.1[10] = s.level;
                }
                [0x32, 3, 0x0c] | [2, 3, 0x0a] => {
                    s.writes.push(*b);
                    self.1[0] = s.status;
                }
                _ => panic!("undocumented report {:02X?}", &b[5..12]),
            }
            self.1[88] = self.1[2..88].iter().fold(0, |v, x| v ^ x);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.1)
        }
    }
    fn state() -> Rc<RefCell<State>> {
        Rc::new(RefCell::new(State {
            level: 200,
            status: 2,
            ..Default::default()
        }))
    }
    fn link(s: &Rc<RefCell<State>>) -> Link {
        Link {
            pid: PID,
            io: Box::new(Mat(s.clone(), [0; 90])),
        }
    }
    fn red() -> Program {
        Program::Preset(Light {
            effect: 1,
            rgb: [255, 0, 0],
            level: 100,
            ..Default::default()
        })
    }
    fn wave() -> Program {
        let mut layer = Layer::new(Kind::Wave, 4000);
        layer.target = Some(TARGET);
        Program::Layers(Timeline {
            length: 4000,
            level: 100,
            layers: vec![layer],
            ..Default::default()
        })
    }
    fn player(
        s: &Rc<RefCell<State>>,
        panel: &Panel,
        program: Program,
        takeover: bool,
        prior: Option<&Player>,
    ) -> Result<Player> {
        let group = Group {
            pid: PID,
            slot: 0,
            token: if prior.is_none() { 1 } else { 2 },
            targets: BTreeMap::from([(TARGET, program.clone())]),
            panels: BTreeMap::from([(PID, panel.clone())]),
            replacing: prior.map(|p| (TARGET, p.token)).into_iter().collect(),
            start: Instant::now(),
            takeover,
        };
        Player::prepare(link(s), &Default::default(), panel, &group, program, prior)
    }
    /// The two whole reports of one frame.
    fn expected(rgb: &Row) -> [[u8; 90]; 2] {
        let mut row = [0; 90];
        row[1] = 0xff;
        row[5..10].copy_from_slice(&[0x32, 3, 0x0c, 0, 14]);
        row[10..55].copy_from_slice(rgb);
        row[88] = row[2..88].iter().fold(0, |v, x| v ^ x);
        let mut commit = [0; 90];
        commit[1] = 0xff;
        commit[5..10].copy_from_slice(&[2, 3, 0x0a, 5, 0]);
        commit[88] = 2 ^ 3 ^ 0x0a ^ 5;
        [row, commit]
    }

    #[test]
    fn a_static_frame_has_the_exact_documented_bytes_and_stop_writes_nothing() -> Result<()> {
        let s = state();
        let panel = probe(&mut link(&s), &Default::default(), false)?;
        let mut p = player(&s, &panel, red(), true, None)?;
        assert!(s.borrow().writes.is_empty());
        p.frame()?;
        let frame = expected(&[255u8, 0, 0].repeat(15).try_into().unwrap());
        assert_eq!(s.borrow().writes, frame);
        p.frame()?;
        assert_eq!(s.borrow().writes.len(), 2);
        p.verified -= matrix::full_check(PID);
        p.frame()?;
        assert_eq!(s.borrow().writes[2..], frame);
        p.restore()?;
        assert_eq!(s.borrow().writes.len(), 4);
        Ok(())
    }

    #[test]
    fn nothing_is_written_without_consent_brightness_or_the_right_model() -> Result<()> {
        assert!(candidate(PID) && !adaptive::candidate(PID));
        for pid in [0x0c01, 0x0c04, 0x0068] {
            assert!(!supported(pid));
        }
        let s = state();
        let panel = probe(&mut link(&s), &Default::default(), false)?;
        assert_eq!(panel.takeover(), Some(Takeover::Mat));
        assert_eq!(panel.lighting_map(), Some((0, true)));
        assert!(player(&s, &panel, red(), false, None).is_err());
        s.borrow_mut().level = 0;
        assert!(player(&s, &panel, red(), true, None).is_err());
        assert!(probe(&mut link(&s), &[(PID, 123)].into(), false).is_err());
        assert!(s.borrow().writes.is_empty());
        Ok(())
    }

    #[test]
    fn a_running_scene_can_be_replaced_without_asking_again() -> Result<()> {
        let s = state();
        let panel = probe(&mut link(&s), &Default::default(), false)?;
        let mut old = player(&s, &panel, red(), true, None)?;
        old.frame()?;
        let own = probe(&mut link(&s), &Default::default(), true)?;
        assert_eq!(own.takeover(), None);
        let mut new = player(&s, &own, wave(), false, Some(&old))?;
        old.restore()?;
        assert_eq!(s.borrow().writes.len(), 2);
        new.frame()?;
        assert_eq!(s.borrow().writes.len(), 4);
        Ok(())
    }

    #[test]
    fn a_refused_first_frame_fails_and_silence_is_unconfirmed() -> Result<()> {
        let s = state();
        let panel = probe(&mut link(&s), &Default::default(), false)?;
        s.borrow_mut().status = 3;
        assert!(player(&s, &panel, red(), true, None)?.frame().is_err());
        assert_eq!(s.borrow().writes.len(), 1);
        s.borrow_mut().status = 0;
        let mut p = player(&s, &panel, red(), true, None)?;
        p.frame()?;
        assert!(p.firefly.as_ref().unwrap().unconfirmed());
        Ok(())
    }

    #[test]
    fn a_wave_moves_along_separate_lights() -> Result<()> {
        let panel = probe(&mut link(&state()), &Default::default(), false)?;
        let wave = wave();
        assert!(panel.supports(&wave));
        let at = |ms| render(&wave, Duration::from_millis(ms), 0., 100);
        let row = at(0)?;
        assert_ne!(row[..3], row[21..24]);
        assert_ne!(row, at(1000)?);
        Ok(())
    }
}
