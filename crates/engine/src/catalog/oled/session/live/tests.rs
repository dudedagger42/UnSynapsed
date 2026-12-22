use super::*;
use crate::catalog::oled::{HEIGHT, WIDTH};

#[derive(Default)]
struct ScreenTest {
    id: Ids,
    page: usize,
    sum: [[u8; 4]; 3],
    frames: usize,
    fail: bool,
    changes: Vec<(u8, Vec<u8>)>,
}
impl Port for ScreenTest {
    fn control(&mut self, op: u8, _len: u8, data: &[u8]) -> Result<Vec<u8>> {
        Ok(match op {
            143 => [data, &self.id[data[1] as usize]].concat(),
            144 => [data, &[u8::from(!self.fail)], &self.sum[data[1] as usize]].concat(),
            9 | 2 => {
                self.changes.push((op, data.to_vec()));
                vec![]
            }
            _ => panic!("Unexpected setting {op}"),
        })
    }
    fn packet(&mut self, p: &[u8; 64]) -> Result<()> {
        match p[0] {
            16 => {
                self.page = usize::from(p[2]);
                self.frames += 1;
                assert_eq!(p[4..8], [0, 232, 0, 64]);
            }
            17 => {
                let offset = u16::from_be_bytes([p[2], p[3]]) as usize * 60;
                for (i, &b) in p[4..4 + p[1] as usize].iter().enumerate() {
                    let j = i + offset;
                    if (4..24).contains(&j) {
                        self.id[self.page][j - 4] = b;
                    }
                    if (60..64).contains(&j) {
                        self.sum[self.page][j - 60] = b;
                    }
                }
            }
            _ => panic!("Wrong image kind"),
        }
        Ok(())
    }
}

#[test]
fn changed_slide_is_preserved_and_identical_pages_are_not_flashed_again() -> Result<()> {
    let p = Picture::banner(691, WIDTH, &vec![127; WIDTH * HEIGHT])?;
    let pages = [p.clone(), p.clone(), p];
    let mut trial = ScreenTest::default();
    let start = trial.id;
    let done = Progress::default();
    let after = background(&mut trial, 691, &pages, &start, &done)?;
    assert_eq!(trial.frames, 3);
    assert_eq!(done.fraction(), 1.);
    assert_eq!(after, ids(&mut trial)?);
    background(&mut trial, 691, &pages, &after, &done)?;
    assert_eq!(trial.frames, 3);
    trial.id[0][3] ^= 1;
    assert!(background(&mut trial, 691, &pages, &start, &done).is_err());
    assert!(background(&mut trial, 691, &pages, &after, &done).is_err());
    assert_eq!(trial.frames, 3);
    Ok(())
}
#[test]
fn an_invalid_sheet_checksum_prevents_the_next_transfer() -> Result<()> {
    let p = Picture::banner(691, WIDTH, &vec![0; WIDTH * HEIGHT])?;
    let mut io = ScreenTest {
        fail: true,
        ..Default::default()
    };
    let start = io.id;
    assert!(
        background(
            &mut io,
            691,
            &[p.clone(), p.clone(), p],
            &start,
            &Progress::default()
        )
        .is_err()
    );
    assert_eq!(io.frames, 1);
    assert!(io.changes.is_empty());
    Ok(())
}
#[test]
fn normal_updates_are_volatile_and_do_not_rewrite_labels() -> Result<()> {
    let mut io = ScreenTest::default();
    let r = Readings {
        time: [0; 7],
        parameters: [0; 19],
        values: [0; 40],
    };
    update(&mut io, &r, true)?;
    update(&mut io, &r, false)?;
    assert_eq!(io.frames, 0);
    assert_eq!(
        io.changes
            .iter()
            .map(|(op, b)| (*op, b.len()))
            .collect::<Vec<_>>(),
        [(2, 19), (9, 40), (9, 40)]
    );
    Ok(())
}
