use super::*;
use crate::link::Transport;
use std::collections::BTreeMap;

#[test]
fn active_stage_is_index_within_enabled_stages() {
    let wheel = Wheel {
        enabled: [true, false, false, false, false, true],
        active: CUSTOM,
        ..Default::default()
    };
    assert_eq!(stages(&wheel), [1, 2, 2, 0x81, 0x86, 0, 0, 0, 0]);
    let loaded = decode_stages(&stages(&wheel)).unwrap();
    assert_eq!(loaded.active, CUSTOM);
    assert_eq!(loaded.enabled, wheel.enabled);
    assert!(decode_stages(&[1, 1, 2, 129, 129]).is_err());
    assert!(decode_stages(&[1, 2, 1, 130]).is_err());
    assert!(decode_stages(&[1, 2, 2, 129, 134]).is_ok());
    assert!(decode_stages(&[1, 2, 2, 129, 135]).is_err());
}
#[test]
fn generator_matches_both_reference_directions() {
    // Reference values calculated from the captured middleware with the
    // factory control points, then an asymmetric synthetic pair.
    let mut w = Wheel::default();
    let g = Generator::new(&w);
    assert_eq!(&g.settings[20..], &[0, 48, 0, 48, 0, 3]);
    assert_eq!(g.settings[8..12], 11.0592f32.to_le_bytes());
    assert_eq!(g.chunks[0][15..19], 0.0048f32.to_le_bytes());
    assert_eq!(g.chunks[0][19..23], 0.0008712f32.to_le_bytes());
    assert_eq!(g.chunks.len(), 13);
    assert_eq!(g.chunks[1][..7], [1, 6, 1, 0, 8, 0, 8]);
    assert_eq!(g.chunks[12][7..11], (-720.0f32).to_le_bytes());
    let up = Curve {
        steps: 41,
        tension: 35,
        points: [(0., 0.), (8., 58.), (31., 77.), (55., 5.), (100., 0.)]
            .map(|(x, y)| Point::new(x * 5.2, (100. - y) * 3.3)),
    };
    w.curves = [up, up.reflected()];
    let g = Generator::new(&w);
    assert_eq!(&g.settings[20..], &[0, 24, 0, 24, 0, 3]);
    assert_eq!(
        g.settings[8..12],
        (2.7219512195121953_f64 as f32).to_le_bytes()
    );
    assert_eq!(
        g.settings[16..20],
        (6.058536585365854_f64 as f32).to_le_bytes()
    );
    assert_eq!(g.chunks[0][19..23], 0.00477372f32.to_le_bytes());
    assert_eq!(g.chunks[3][19..23], 0.001169f32.to_le_bytes());
    let data = metadata(&w);
    assert_eq!(data[..9], [1, 40, 6, 1, 1, 41, 35, 41, 35]);
    assert_eq!(data[9..21], [0, 0, 8, 58, 31, 77, 55, 5, 100, 0, 255, 255]);
    let mut after = Wheel::default();
    decode_metadata(&data, &mut after).unwrap();
    assert_eq!(after, w);
}

struct Mouse {
    records: BTreeMap<(u8, u8, Vec<u8>), Vec<u8>>,
    next: [u8; 90],
    writes: bool,
}
fn mouse(plate: u8, writes: bool) -> Link {
    mock(plate, writes, |_| {})
}
fn mock(plate: u8, writes: bool, mut edit: impl FnMut(&mut Mouse)) -> Link {
    let w = Wheel::default();
    let g = Generator::new(&w);
    let mut m = Mouse {
        records: BTreeMap::from([
            ((5, 4, vec![]), vec![1]),
            ((CLASS, 3, vec![]), g.settings.to_vec()),
            ((CLASS, 7, vec![]), stages(&w).to_vec()),
            ((CLASS, 9, vec![]), metadata(&w).to_vec()),
            ((CLASS, 6, vec![]), vec![0, 80, 0, 80, 0, 8]),
            ((2, 0x16, vec![]), vec![1, 0]),
            ((0, 0x39, vec![]), vec![plate]),
        ]),
        next: [0; 90],
        writes,
    };
    for chunk in g.chunks {
        m.records.insert((CLASS, 4, chunk[..7].to_vec()), chunk);
    }
    edit(&mut m);
    Link {
        pid: 0xa8,
        io: Box::new(m),
    }
}
impl Transport for Mouse {
    fn send(&mut self, d: &[u8; 90]) -> Result<()> {
        assert_eq!(d[1], 0x1f);
        let class = d[6];
        let op = d[7] & 0x7f;
        let expected = match (class, op) {
            (0, 0x39) | (5, 4) => 1,
            (CLASS, 7) => 9,
            (CLASS, 6) => 6,
            (CLASS, 3 | 4 | 9) => 80,
            (2, 0x16) => 2,
            _ => panic!("Unexpected operation"),
        };
        assert_eq!(d[5], expected);
        let payload = &d[8..8 + d[5] as usize];
        let table = if (class, op) == (CLASS, 4) {
            payload[..7].to_vec()
        } else {
            vec![]
        };
        let id = (class, op, table);
        if d[7] < 128 {
            assert!(self.writes, "Stale edit attempted to write");
            assert!(matches!((class, op), (CLASS, 3 | 4 | 7 | 9) | (2, 0x16)));
            self.records.insert(id.clone(), payload.to_vec());
        }
        let reply = &self.records[&id];
        self.next = [0; 90];
        self.next[0] = 2;
        self.next[1] = d[1];
        self.next[5] = reply.len() as u8;
        self.next[6] = class;
        self.next[7] = d[7];
        self.next[8..8 + reply.len()].copy_from_slice(reply);
        self.next[88] = self.next[2..88].iter().fold(0, |a, b| a ^ b);
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        Ok(self.next)
    }
}
#[test]
fn v2_wheel_rejects_stale_edit_and_verifies_custom_tables() {
    let mut link = mouse(4, false);
    let mut before = read(&mut link).unwrap();
    let mut wanted = before.wheel.clone();
    wanted.enabled[5] = true;
    wanted.active = 5;
    wanted.curves[0].steps = 39;
    wanted.linked = false;
    before.wheel.active = 1;
    let mut change = Change {
        before,
        wanted,
        accel: true,
        browser: false,
        high_resolution: false,
    };
    assert!(apply(&mut link, &change).is_err());
    change.before.wheel.active = 0;
    let result = apply(&mut mouse(4, true), &change).unwrap();
    assert_eq!(result.wheel, change.wanted);
    assert_eq!(result.accel, Some(true));
}
#[test]
fn side_pad_status_codes_are_not_thumbnail_indices() {
    for (raw, expected) in [(0, 0), (1, 2), (4, 6), (3, 12)] {
        let mut l = mouse(raw, false);
        assert_eq!(plate(&mut l).unwrap(), expected);
        l.pid = DOCK;
        assert_eq!(plate(&mut l).unwrap(), expected);
    }
    assert!(plate(&mut mouse(2, false)).is_err());
    let mut trinity = mouse(2, false);
    trinity.pid = 0x67;
    assert_eq!(plate(&mut trinity).unwrap(), 7);
}
#[test]
fn refuses_truncated_metadata_and_unrecognized_motor_program() {
    for register in [9, 3] {
        let mut link = mock(1, false, |m| {
            m.records
                .get_mut(&(CLASS, register, vec![]))
                .unwrap()
                .truncate(15)
        });
        let before = read(&mut link).unwrap();
        let mut wanted = before.wheel.clone();
        wanted.enabled[5] = true;
        wanted.curves[0].steps = 42;
        let edit = Change {
            before,
            wanted,
            accel: true,
            browser: false,
            high_resolution: false,
        };
        assert!(apply(&mut link, &edit).is_err());
    }
}
