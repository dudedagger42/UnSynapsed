use super::*;
use crate::link::Transport;
use std::{cell::RefCell, rc::Rc};

type Reports = Rc<RefCell<Vec<[u8; 90]>>>;
struct Sender(Reports, usize);
impl Transport for Sender {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        ensure!(self.0.borrow().len() < self.1, "Cable removed");
        self.0.borrow_mut().push(*b);
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        panic!("no response for direct frames")
    }
}
fn capture(n: usize) -> (Link, Reports) {
    let rows = Reports::default();
    (
        Link {
            pid: PID,
            io: Box::new(Sender(rows.clone(), n)),
        },
        rows,
    )
}
#[test]
fn adjacent_visual_rows_share_one_packet_and_commit_follows_the_last_row() -> Result<()> {
    let (mut l, r) = capture(5);
    let mut a = Animation {
        brightness: 50,
        ..Default::default()
    };
    for i in 0..64 {
        a.frames[0].pixels[i / 8][i % 8] = [(i * 2) as u8, 245, 0];
    }
    a.show(0, &mut l)?;
    let reports = r.borrow();
    assert_eq!(reports.len(), 5);
    for (i, b) in reports.iter().enumerate() {
        assert_eq!(b[1], 0x3f);
        assert_eq!(b[88], b[2..88].iter().fold(0, |x, y| x ^ y));
        assert_eq!(b[89], 0);
        if i == 4 {
            assert_eq!(b[5..11], [12, 15, 2, 0, 0, 8]);
            assert_eq!(b[11..88], [0; 77]);
        } else {
            assert_eq!(b[5..13], [53, 15, 3, 0, 0, i as u8, 0, 15]);
            for j in 0..16 {
                assert_eq!(b[13 + j * 3..16 + j * 3], [(16 * i + j) as u8, 123, 0]);
            }
        }
    }
    Ok(())
}
#[test]
fn playback_stops_on_failure_and_an_incomplete_picture_never_activates() -> Result<()> {
    let (mut link, rows) = capture(7);
    link.pid += 1;
    let mut clip = Animation::default();
    assert!(clip.show(0, &mut link).is_err());
    link.pid = PID;
    clip.frames.push(Frame::default());
    let mut screen = Display::default();
    assert!(screen.start(clip, link)?);
    let due = screen.deadline().unwrap();
    screen.tick(due - Duration::from_millis(1))?;
    assert_eq!(rows.borrow().len(), 5);
    assert!(screen.tick(due).is_err());
    assert!(screen.deadline().is_none());
    assert_eq!(rows.borrow().len(), 7);
    assert_eq!(rows.borrow().last().unwrap()[7], 3);
    screen.tick(due + Duration::from_secs(30))?;
    Ok(())
}
#[test]
fn png_gif_profile_roundtrips_and_export_is_non_destructive() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut clip = Animation::default();
    clip.frames[0].pixels[0][7] = [14, 174, 255];
    let first = clip.export(tmp.path())?;
    let copy = clip.export(tmp.path())?;
    assert_ne!(first, copy);
    assert_eq!(Animation::open(&first)?, clip);
    clip.frames.push(Frame {
        ms: 380,
        ..Default::default()
    });
    let file = clip.export(tmp.path())?;
    assert_eq!(Animation::open(&file)?, clip);
    let saved = serde_json::to_vec(&clip)?;
    assert_eq!(clip, serde_json::from_slice::<Animation>(&saved)?);
    assert!(clip.validate(0x50).is_err());
    clip.frames[1].ms = 0;
    assert!(clip.validate(PID).is_err());
    clip.frames.clear();
    assert!(clip.validate(PID).is_err());
    assert!(clip.export(tmp.path()).is_err());
    Ok(())
}
