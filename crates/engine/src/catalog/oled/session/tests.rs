use super::*;
use crate::catalog::oled::{HEIGHT, WIDTH};

struct Fake {
    state: View,
    checksum: [u8; 4],
    count: usize,
    fail: Option<usize>,
    setters: Vec<(u8, Vec<u8>)>,
    fail_sum: bool,
    transferred: Vec<u8>,
    header: u8,
}
impl Fake {
    fn new(pid: u16, kind: Kind) -> Self {
        Self {
            state: View {
                pid,
                active: 3,
                slides: None,
                audio: None,
                language: 0,
                item: Some(Item {
                    slot: Slot { kind, index: 0 },
                    id: [0; 20],
                    enabled: if kind.count() > 1 {
                        vec![1; kind.count() as usize]
                    } else {
                        vec![]
                    },
                }),
            },
            checksum: [0; 4],
            count: 0,
            fail: None,
            setters: vec![],
            fail_sum: false,
            transferred: vec![],
            header: 0,
        }
    }
    fn item(&self) -> &Item {
        self.state.item.as_ref().unwrap()
    }
    fn test(&mut self, change: Edit) -> Result<View> {
        Request::change(self.state.clone(), change).execute(self)
    }
}
impl Port for Fake {
    fn control(&mut self, op: u8, len: u8, data: &[u8]) -> Result<Vec<u8>> {
        if op < 128 {
            self.setters.push((op, data.into()));
            match op {
                2 => {}
                5 => self.state.language = data[0],
                13 => self.state.active = data[0],
                20 | 21 => self.state.item.as_mut().unwrap().enabled = data.into(),
                _ => panic!("Unexpected setting {op}"),
            }
            return Ok(vec![]);
        }
        Ok(match op {
            133 => vec![self.state.language],
            141 => vec![self.state.active; usize::from(len)],
            130 if data == [5] => vec![5, 1, 0, 0, 0, 0, 0],
            143 if data == [7, 0] => [data, &self.item().id].concat(),
            143 => [&self.item().slot.key()[..], &self.item().id].concat(),
            144 => [
                &self.item().slot.key()[..],
                &[u8::from(!self.fail_sum)],
                &self.checksum,
            ]
            .concat(),
            148 | 149 => self.item().enabled.clone(),
            _ => panic!("Unexpected read"),
        })
    }
    fn packet(&mut self, p: &[u8; 64]) -> Result<()> {
        self.count += 1;
        ensure!(self.fail != Some(self.count), "Disconnected");
        if p[0].is_multiple_of(2) {
            self.header = p[0];
            self.transferred.clear();
            return Ok(());
        }
        assert_eq!(self.header + 1, p[0]);
        self.transferred
            .extend_from_slice(&p[4..4 + usize::from(p[1])]);
        let offset = if self.header == 4 { 512 } else { 64 };
        if self.header != 2 && self.transferred.len() >= offset {
            self.state.item.as_mut().unwrap().id = self.transferred[4..24].try_into()?;
            self.checksum = self.transferred[offset..]
                .iter()
                .map(|&n| u32::from(n))
                .sum::<u32>()
                .to_be_bytes();
        }
        Ok(())
    }
}
fn show(pid: u16) -> Edit {
    Edit::Use {
        banner: Default::default(),
        picture: Some(Picture::banner(pid, WIDTH, &vec![77; WIDTH * HEIGHT]).unwrap()),
    }
}

#[test]
fn inspect_select_and_reselect_do_not_erase_display_memory() -> Result<()> {
    for pid in [0x2b3, 0x2b4, RECEIVER] {
        for kind in [Kind::Animation, Kind::Image, Kind::Emote, Kind::Banner] {
            let mut fake = Fake::new(pid, kind);
            let slot = fake.item().slot;
            let snapshot = Request::read(pid, Some(slot)).execute(&mut fake)?;
            assert_eq!(snapshot, fake.state);
            assert_eq!(fake.count, 0);
            assert!(fake.setters.is_empty());
            let v = fake.test(Edit::Use {
                picture: None,
                banner: Default::default(),
            })?;
            assert_eq!(v.active, kind.active());
            assert_eq!(fake.count, 0);
            if matches!(kind, Kind::Animation | Kind::Image) {
                assert_eq!(fake.setters[0].1[1], u8::from(pid != RECEIVER));
                fake.test(Edit::Enable(false))?;
                assert!(!fake.item().enabled());
            }
            let sent = fake.test(show(pid))?;
            assert!(sent.item.unwrap().custom());
            assert!(fake.item().enabled());
            let before = fake.count;
            assert!(before > 10);
            fake.test(show(pid))?;
            assert_eq!(fake.count, before);
        }
    }
    Ok(())
}
#[test]
fn interrupted_transfers_and_changed_slots_do_not_activate_or_retry() {
    for pid in [0x2b3, RECEIVER] {
        let mut fake = Fake::new(pid, Kind::Image);
        let stale = Request::change(fake.state.clone(), show(pid));
        fake.state.item.as_mut().unwrap().id[0] = 17;
        assert!(stale.execute(&mut fake).is_err());
        assert_eq!(fake.count, 0);
        fake.fail = Some(8);
        assert!(fake.test(show(pid)).is_err());
        assert_eq!(fake.count, 8);
        fake.fail_sum = true;
        assert!(fake.test(show(pid)).is_err());
        assert!(fake.setters.is_empty());
        assert_eq!(fake.state.active, 3);
        fake.state.item.as_mut().unwrap().enabled[1..].fill(0);
        assert!(fake.test(Edit::Enable(false)).is_err());
        assert!(fake.setters.is_empty());
    }
}
#[test]
fn menu_switch_requires_the_last_ack_and_a_read_back() -> Result<()> {
    for pid in [0x2b3, RECEIVER] {
        let mut fake = Fake::new(pid, Kind::Image);
        fake.fail = Some(8);
        assert!(fake.test(Edit::Language(1)).is_err());
        assert_ne!(fake.state.language, 1);
        assert_eq!(fake.state.language, if pid == RECEIVER { 0 } else { 255 });
        let view = fake.test(Edit::Language(1))?;
        assert_eq!(view.language, 1);
        assert!(fake.test(Edit::Language(1)).is_err());
        assert_eq!(view.active, 3);
    }
    Ok(())
}

#[test]
fn receiver_visualizer_needs_neither_a_stream_nor_a_title_write() -> Result<()> {
    use crate::catalog::oled::audio::{Program, Settings};
    let mut fake = Fake::new(RECEIVER, Kind::Banner);
    let before = Request::audio(RECEIVER).execute(&mut fake)?;
    assert_eq!(before.audio(), Some(None));
    let plan = Program::new(
        RECEIVER,
        Settings {
            pattern: 2,
            ..Default::default()
        },
        |_, _, _| panic!("no title requested"),
    )?;
    let view = Request::change(before.clone(), Edit::Audio(plan.clone())).execute(&mut fake)?;
    assert_eq!(view.active, 5);
    assert_eq!(fake.count, 0);
    assert_eq!(fake.setters[0], (2, vec![5, 1, 2, 0, 0]));
    assert_eq!(fake.setters[1].0, 13);
    fake.setters.clear();
    fake.state.active = before.active;
    fake.state.item.as_mut().unwrap().id[3] = 7;
    assert!(
        Request::change(before, Edit::Audio(plan))
            .execute(&mut fake)
            .is_err()
    );
    assert!(fake.setters.is_empty());
    let mut kb = Fake::new(691, Kind::Banner);
    let view = Request::audio(691).execute(&mut kb)?;
    assert_eq!(view.audio(), Some(Some(Settings::default())));
    assert!(kb.setters.is_empty());
    Ok(())
}
#[test]
fn audio_text_header_and_body_are_specific_to_this_slot_and_screen() -> Result<()> {
    for pid in [691, 692, RECEIVER] {
        for h in [20, HEIGHT] {
            let width = 2 * WIDTH;
            let p = Picture::line(pid, width, h, &vec![151; h * width])?;
            let mut io = Fake::new(pid, Kind::Banner);
            Upload::title(pid, h, &p)?.send(|frame| io.packet(frame), |_| {})?;
            assert_eq!(io.header, 14);
            assert_eq!(&io.transferred[..4], &[1, 208, 0, h as u8]);
            assert_eq!(&io.transferred[4..24], &p.identifier());
            assert_eq!(&io.transferred[60..64], &p.sum());
            assert_eq!(io.transferred[64..], *p.pixels);
            assert!(Upload::title(if pid == RECEIVER { 691 } else { RECEIVER }, h, &p).is_err());
            assert!(Upload::title(pid, 21, &p).is_err());
        }
    }
    Ok(())
}

#[test]
fn banner_image_uses_the_remaining_rows_and_keeps_direction_on_recall() -> Result<()> {
    use crate::catalog::oled::Banner;
    let mut fake = Fake::new(RECEIVER, Kind::Banner);
    let art = Picture::line(RECEIVER, WIDTH, 88, &vec![175; WIDTH * 88])?;
    let plan = |index: u8, direction: u8| Edit::Use {
        picture: Some(art.clone()),
        banner: Banner {
            image: Some(index),
            direction,
            bottom: true,
        },
    };
    assert!(fake.test(plan(8, 2)).is_err());
    assert!(fake.test(plan(0, 1)).is_err());
    assert_eq!(fake.count, 0);
    fake.test(plan(7, 2))?;
    assert_eq!(fake.setters[0], (2, vec![2, 1, 1, 2, 7]));
    let first = fake.count;
    fake.setters.clear();
    fake.test(Edit::Use {
        banner: Default::default(),
        picture: None,
    })?;
    assert_eq!(first, fake.count);
    assert!(fake.setters.iter().all(|(op, _)| *op == 13));
    Ok(())
}
