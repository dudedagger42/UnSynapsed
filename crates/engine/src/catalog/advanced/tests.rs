use super::*;
use crate::link::Transport;
use std::{cell::RefCell, rc::Rc};

#[test]
fn sample_tables_match_reference_speed_bins() {
    let cases = [
        (
            Points::preset(0),
            "a1b615b32289337ec84ffb17147c67493dfdb734bbeb6a2a2558a83f09dbe834",
        ),
        (
            Points::preset(1),
            "ee29996ebcd85fbf8dd1a8061e1388f067c0c043e551a2b1e9edb11ea2c0912e",
        ),
        (
            Points::preset(2),
            "28305e810587c69e12ca312d18b3c67090f4641f9b1aca8cd0027e717648dce0",
        ),
        (
            Points::new([[0., 1.], [15., 0.9], [27., 2.1], [36., 1.6], [240., 0.2]]).unwrap(),
            "205df896b3e14765b36d1547ca073a89d37699d1df995c3f69807aa7c871a980",
        ),
    ];
    for (points, expected) in cases {
        let bytes = points.samples().unwrap();
        assert_eq!(
            fingerprint(&bytes).map(|n| format!("{n:02x}")).concat(),
            expected
        );
    }
}

struct Mouse {
    firmware: [u8; 4],
    mode: u8,
    enabled: u8,
    angle: i8,
    rotate: u8,
    table: Table,
    writes: Vec<[u8; 90]>,
    interrupt: Option<u8>,
    bad_echo: bool,
}
struct Bus(Rc<RefCell<Mouse>>, [u8; 90]);
impl Transport for Bus {
    fn send(&mut self, b: &[u8; 90]) -> Result<()> {
        assert_eq!(b[1], MOUSE);
        self.1 = *b;
        let mut m = self.0.borrow_mut();
        if b[7] < 128 {
            m.writes.push(*b);
        }
        if b[6] == 11 {
            assert_eq!(b[8], 1);
        }
        match (b[6], b[7]) {
            (0, 0x87) => self.1[8..12].copy_from_slice(&m.firmware),
            (11, 0x90) => self.1[9] = m.enabled,
            (11, 0x91) => self.1[9] = m.mode,
            (11, 0x94) => {
                self.1[9] = m.rotate;
                self.1[10] = m.angle as u8;
            }
            (11, 16) => m.enabled = b[9],
            (11, 17) => m.mode = b[9],
            (11, 20) => {
                m.rotate = b[9];
                m.angle = b[10] as i8;
            }
            (11, 19 | 0x93) => {
                assert_eq!(b[5], 37);
                let offset = b[11] as usize;
                assert_eq!(b[8..13], packet(offset)[..5]);
                let n = 4 * b[12] as usize;
                if b[7] == 19 {
                    m.table[4 * offset..4 * offset + n].copy_from_slice(&b[13..13 + n]);
                    if m.interrupt == Some(b[11]) {
                        m.interrupt = None;
                        bail!("Missing acknowledgement");
                    }
                } else {
                    self.1[13..13 + n].copy_from_slice(&m.table[4 * offset..4 * offset + n]);
                    if m.bad_echo {
                        self.1[11] += 1;
                    }
                }
            }
            other => panic!("Unexpected request {other:?}"),
        }
        Ok(())
    }
    fn recv(&mut self) -> Result<[u8; 90]> {
        self.1[0] = 2;
        self.1[88] = self.1[2..88].iter().fold(0, |a, b| a ^ b);
        Ok(self.1)
    }
}
fn setup() -> (Link, Rc<RefCell<Mouse>>) {
    let m = Rc::new(RefCell::new(Mouse {
        firmware: [1, 10, 1, 0],
        mode: 0,
        enabled: 0,
        angle: -2,
        rotate: 1,
        table: Points::preset(1).samples().unwrap(),
        writes: Vec::new(),
        interrupt: None,
        bad_echo: false,
    }));
    (
        Link {
            pid: 0xc4,
            io: Box::new(Bus(m.clone(), [0; 90])),
        },
        m,
    )
}
fn custom() -> Value {
    Value::Dynamic(Dynamic {
        enabled: true,
        mode: 3,
        custom: Curve::Points(Points::preset(2)),
    })
}
#[test]
fn custom_write_and_saved_handles_agree() {
    let (mut l, m) = setup();
    let c = Control::Dynamic;
    let before = c.read(&mut l).unwrap();
    c.change(&mut l, before, custom()).unwrap();
    let Value::Dynamic(live) = c.read(&mut l).unwrap() else {
        panic!()
    };
    let Value::Dynamic(local) = custom() else {
        panic!()
    };
    assert!(live.matches(local));
    assert_eq!(m.borrow().writes.len(), 34);
    let b = *m.borrow().writes.last().unwrap();
    assert_eq!(b[8..13], [1, 3, 250, 248, 2]);
    assert!(b[21..45].iter().all(|b| *b == 0));
    assert!(c.change(&mut l, before, custom()).is_err());
    assert_eq!(m.borrow().writes.len(), 34);
}
#[test]
fn protect_curve_against_bad_echo_and_midway_failure() {
    let (mut l, m) = setup();
    let c = Control::Dynamic;
    let before = c.read(&mut l).unwrap();
    let bytes = m.borrow().table;
    m.borrow_mut().bad_echo = true;
    assert!(c.change(&mut l, before, custom()).is_err());
    assert!(m.borrow().writes.is_empty());
    m.borrow_mut().bad_echo = false;
    m.borrow_mut().interrupt = Some(112);
    let err = c.change(&mut l, before, custom()).unwrap_err();
    assert!(err.to_string().contains("restored"), "{err:#}");
    assert_eq!(c.read(&mut l).unwrap(), before);
    assert_eq!(m.borrow().table, bytes);
}
#[test]
fn firmware_connection_and_signed_rotation() {
    let (mut l, m) = setup();
    let c = Control::Rotation;
    let before = c.read(&mut l).unwrap();
    assert_eq!(before, Value::Rotation(true, -2));
    m.borrow_mut().firmware = [1, 10, 0, 255];
    assert!(c.change(&mut l, before, Value::Rotation(true, 4)).is_err());
    assert!(Control::Dynamic.read(&mut l).is_ok());
    m.borrow_mut().firmware = [1, 10, 1, 0];
    assert!(
        c.change(&mut l, before, Value::Rotation(true, -45))
            .is_err()
    );
    assert!(m.borrow().writes.is_empty());
    c.change(&mut l, before, Value::Rotation(true, -44))
        .unwrap();
    assert_eq!(m.borrow().angle, -44);
    l.pid = 0xe4;
    assert!(c.read(&mut l).is_err());
}
