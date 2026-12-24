//! Some Blade 16 keyboards accept a normal Static preset without showing the
//! selected color. Use their volatile 6×16 standard matrix for this action.
use super::{Control, Link, Value};
use crate::link::{Delivery, Pace};
use anyhow::{Context, Result, ensure};

/// How one model takes the standard matrix. The bytes differ by model and
/// must come from a keyboard that visibly changed color.
#[derive(Debug, PartialEq, Eq)]
struct Format {
    pid: u16,
    tx: u8,
    /// Declared row length. The 2024 model needs a padded payload.
    len: u8,
    /// Require a reply to every row. Without this, only a refusal stops the
    /// frame, because the reply of this model is not documented.
    strict: bool,
    /// Studio sends its colors this way too.
    live: bool,
}
const FORMATS: [Format; 2] = [
    Format {
        pid: 0x02b7,
        tx: 0xff,
        len: 70,
        strict: true,
        live: false,
    },
    // Confirmed on hardware with one color on the whole keyboard. The key
    // columns are those of the compiled layout.
    Format {
        pid: 0x029f,
        tx: 0x1f,
        len: 52,
        strict: false,
        live: true,
    },
];
const BACKLIGHT: Control = Control::Zone { tx: 31, zone: 5 };

fn format(pid: u16) -> Option<&'static Format> {
    FORMATS.iter().find(|f| f.pid == pid)
}
pub fn supported(pid: u16) -> bool {
    format(pid).is_some()
}
/// The keyboard ignores Chroma effects and Studio must send frames instead.
pub(in crate::catalog) fn live(pid: u16, zone: Control) -> bool {
    zone == BACKLIGHT && format(pid).is_some_and(|f| f.live)
}
/// Studio plays on this keyboard with whole frames.
pub(in crate::catalog) fn playable(pid: u16) -> bool {
    live(pid, BACKLIGHT)
}
/// The question before a Static color becomes a frame. Every way to send one
/// asks it, because the current picture cannot be read or restored.
pub fn confirmation(pid: u16, control: Control, next: Value) -> Option<String> {
    let (Control::Effect { tx, zone, .. }, Value::Effect(1, color)) = (control, next) else {
        return None;
    };
    live(pid, Control::Zone { tx, zone }).then(|| {
        format!(
            "Apply lighting to {} (1532:{pid:04X})?\n{}",
            super::super::PRODUCTS[&pid].name,
            question(color)
        )
    })
}
fn question([r, g, b]: [u8; 3]) -> String {
    format!(
        "\nSend #{r:02X}{g:02X}{b:02X} to the entire keyboard? This replaces the current live effect. The color cannot be read back or restored automatically and may reset on sleep or reconnect. Brightness and onboard profiles stay unchanged."
    )
}
/// What can honestly be said after this keyboard accepted an effect.
pub fn outcome(pid: u16, control: Control, next: Value) -> Option<&'static str> {
    let Control::Effect { tx, zone, .. } = control else {
        return None;
    };
    live(pid, Control::Zone { tx, zone }).then_some(if matches!(next, Value::Effect(1, _)) {
        SENT
    } else {
        "The keyboard accepted this effect, but this model is known to ignore it. Use Static to set a color."
    })
}
const SENT: &str =
    "Keyboard color sent. This model cannot report it back. Check the keyboard for the result.";
pub(in crate::catalog) fn sent(pid: u16) -> &'static str {
    if format(pid).is_some_and(|f| !f.strict) {
        SENT
    } else {
        "Lighting command acknowledged. Check the keyboard for the result."
    }
}

pub(in crate::catalog) const ROWS: usize = 6;
pub(in crate::catalog) const COLUMNS: usize = 16;

/// One color for the whole keyboard, then a single activation.
pub(in crate::catalog) fn send(
    link: &mut Link,
    color: [u8; 3],
    animated: bool,
) -> Result<Delivery> {
    send_keys(link, &color.repeat(ROWS * COLUMNS), animated)
}
/// A color for every key, row by row, then a single activation.
pub(in crate::catalog) fn send_keys(
    link: &mut Link,
    image: &[u8],
    animated: bool,
) -> Result<Delivery> {
    let f = format(link.pid).context("This keyboard has no known frame format")?;
    ensure!(
        image.len() == ROWS * COLUMNS * 3,
        "Unexpected keyboard frame size"
    );
    let mut data = [0u8; 4 + COLUMNS * 3];
    data[0] = 0xff;
    data[3] = COLUMNS as u8 - 1;
    let (row_pace, commit_pace) = if animated {
        (Pace::Row, Pace::Commit)
    } else {
        (Pace::Still, Pace::Still)
    };
    let mut delivery = Delivery::Confirmed;
    for (row, keys) in (0u8..).zip(image.chunks_exact(COLUMNS * 3)) {
        data[1] = row;
        data[4..].copy_from_slice(keys);
        let sent = if f.strict {
            // The firmware requires a 70-byte report payload, padded after column 15.
            link.request(f.tx, 3, 11, f.len, &data)
                .with_context(|| format!("Keyboard row {} was not acknowledged", row + 1))
                .map(|_| Delivery::Confirmed)
        } else {
            link.lighting_report(f.tx, 3, 11, f.len, &data, row_pace)
                .with_context(|| format!("Keyboard row {}", row + 1))
        };
        delivery = delivery.max(sent?);
    }
    if f.strict {
        link.request(f.tx, 3, 10, 2, &[5, 0])
            .context("Keyboard did not confirm frame activation")?;
    } else {
        let shown = link
            .lighting_report(f.tx, 3, 10, 2, &[5, 0], commit_pace)
            .context("Keyboard frame was not shown")?;
        delivery = delivery.max(shown);
    }
    Ok(delivery)
}

pub(in crate::catalog) struct Frame {
    guard: (Control, Value),
    color: [u8; 3],
}

// A readable keyboard endpoint is required even if effect discovery failed.
// A logo, stored profile or another laptop's lighting cannot unlock a frame.
fn keyboard(pid: u16, rows: &[(Control, Value)]) -> Option<(Control, Value)> {
    format(pid)?;
    [BACKLIGHT, Control::BladeBrightness]
        .into_iter()
        .find_map(|control| {
            let mut matches = rows.iter().filter(|(c, _)| *c == control);
            let &row = matches.next()?;
            (matches.next().is_none() && matches!(row.1, Value::Brightness(_))).then_some(row)
        })
}

pub fn available(pid: u16, rows: &[(Control, Value)]) -> bool {
    keyboard(pid, rows).is_some()
}

impl Frame {
    pub(in crate::catalog) fn prepare(
        pid: u16,
        rows: &[(Control, Value)],
        color: [u8; 3],
    ) -> Result<Self> {
        let guard = keyboard(pid, rows).context("Read the keyboard brightness first.")?;
        Ok(Self { guard, color })
    }

    pub(in crate::catalog) fn confirmation(&self) -> String {
        question(self.color)
    }

    pub(in crate::catalog) fn apply(
        &self,
        link: &mut Link,
        allowed: &[(Control, Value)],
    ) -> Result<()> {
        let (control, before) = self.guard;
        ensure!(
            supported(link.pid) && allowed.contains(&self.guard) && control.read(link)? == before,
            "Keyboard lighting changed. Read controls again."
        );
        // The result text already says that the color is not confirmed.
        send(link, self.color, false).map(|_| ())
    }
}

// Only these volatile, idempotent packets may be resent on an explicit BUSY.
pub(crate) fn retry_busy(pid: u16, cmd: &[u8; 90]) -> bool {
    pid == 0x02b7
        && cmd[1] == 0xff
        && matches!(
            &cmd[5..],
            [70, 3, 11, 0xff, 0..=5, 0, 15, ..] | [2, 3, 10, 5, 0, ..]
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        catalog::{Session, quick_lighting::Plan},
        link::Transport,
    };
    use std::{cell::RefCell, rc::Rc};

    const PID: u16 = 0x02b7;
    const COLOR: [u8; 3] = [5, 91, 213];
    struct Keyboard {
        writes: Rc<RefCell<Vec<[u8; 90]>>>,
        reply: [u8; 90],
        level: u8,
        fail: Option<u8>,
    }
    impl Transport for Keyboard {
        fn send(&mut self, data: &[u8; 90]) -> Result<()> {
            let mut reply = *data;
            reply[0] = 2;
            match &data[1..] {
                [31, _, _, _, 3, 3, 0x83, 1, 5, ..] | [31, _, _, _, 3, 15, 0x84, 0, 5, ..] => {
                    reply[10] = self.level
                }
                [0xff, _, _, _, 70, 3, 11, 0xff, row, 0, 15, ..] => {
                    let mut writes = self.writes.borrow_mut();
                    if *row == 1 {
                        reply[0] = self.fail.unwrap_or(if writes.len() == 1 { 1 } else { 2 });
                    }
                    writes.push(*data);
                }
                [0xff, _, _, _, 2, 3, 10, 5, 0, ..] => self.writes.borrow_mut().push(*data),
                _ => panic!("Unexpected keyboard command"),
            }
            reply[88] = reply[2..88].iter().fold(0, |v, x| v ^ x);
            self.reply = reply;
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.reply)
        }
    }

    fn send(guard: Control, level: u8, fail: Option<u8>, success: bool) -> Vec<[u8; 90]> {
        let rows = vec![(guard, Value::Brightness(120))];
        let plan = Plan::build(PID, &rows, None, Some(Value::Effect(1, COLOR))).unwrap();
        assert!(plan.external());
        assert!(plan.confirmation().contains("#055BD5"));
        let writes = Rc::new(RefCell::new(Vec::new()));
        let link = Link {
            pid: PID,
            io: Box::new(Keyboard {
                writes: writes.clone(),
                reply: [0; 90],
                level,
                fail,
            }),
        };
        let mut session = Session(Some((link, rows)), None, None);
        assert_eq!(session.apply_quick_lighting(plan).is_ok(), success);
        writes.take()
    }

    #[test]
    fn static_frame_is_padded_and_activated_only_after_six_acknowledged_rows() {
        for guard in [Control::BladeBrightness, BACKLIGHT] {
            let writes = send(guard, 120, None, true);
            assert_eq!(writes.len(), 8);
            assert_eq!(writes[1], writes[2]); // row 1 was busy once
            for (packet, row) in writes.iter().zip([0, 1, 1, 2, 3, 4, 5]) {
                assert_eq!(packet[9], row);
                assert!(packet[12..60].chunks_exact(3).all(|v| v == COLOR));
                assert!(packet[60..88].iter().all(|v| *v == 0));
            }
            assert_eq!(&writes[7][5..10], &[2, 3, 10, 5, 0]);
            assert!(!retry_busy(0x29f, &writes[0]));
        }
    }

    #[test]
    fn stale_brightness_or_partial_frames_do_not_activate() {
        assert!(!available(0x29e, &[(BACKLIGHT, Value::Brightness(120))]));
        assert!(!available(
            PID,
            &[(Control::Zone { tx: 31, zone: 4 }, Value::Brightness(120))]
        ));
        assert!(send(BACKLIGHT, 50, None, false).is_empty());
        for (fail, count) in [(5, 2), (1, 4), (0, 2)] {
            let writes = send(BACKLIGHT, 120, Some(fail), false);
            assert_eq!(writes.len(), count);
            assert!(writes.iter().all(|packet| packet[7] == 11));
        }
    }

    /// Accepts only the reports known to light the 2023 Blade 16.
    struct Blade {
        writes: Rc<RefCell<Vec<[u8; 90]>>>,
        reply: [u8; 90],
        status: u8,
    }
    impl Transport for Blade {
        fn send(&mut self, data: &[u8; 90]) -> Result<()> {
            self.reply = *data;
            self.reply[0] = 2;
            if data[7] >= 0x80 {
                assert_eq!(data[5..10], [3, 15, 0x84, 0, 5]);
                self.reply[10] = 120;
            } else {
                self.writes.borrow_mut().push(*data);
                self.reply[0] = self.status;
            }
            self.reply[88] = self.reply[2..88].iter().fold(0, |v, x| v ^ x);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.reply)
        }
    }
    fn blade(status: u8, single_zone: bool) -> (Result<()>, Vec<[u8; 90]>) {
        let effect = Control::Effect {
            tx: 31,
            zone: 5,
            mask: 0x10f,
        };
        let old = Value::Effect(3, [0; 3]);
        let rows = vec![(BACKLIGHT, Value::Brightness(120)), (effect, old)];
        let writes = Rc::new(RefCell::new(Vec::new()));
        let link = Link {
            pid: 0x029f,
            io: Box::new(Blade {
                writes: writes.clone(),
                reply: [0; 90],
                status,
            }),
        };
        let next = Value::Effect(1, COLOR);
        let plan = Plan::build(0x029f, &rows, None, Some(next)).unwrap();
        assert!(plan.external());
        assert_eq!(plan.outcome(), SENT);
        let mut session = Session(Some((link, rows)), None, None);
        let result = if single_zone {
            session.apply(crate::catalog::Change {
                pid: 0x029f,
                control: effect,
                previous: old,
                next,
            })
        } else {
            session.apply_quick_lighting(plan)
        };
        (result, writes.take())
    }

    #[test]
    fn the_2023_model_gets_its_own_exact_bytes() {
        for single_zone in [false, true] {
            for status in [0, 2] {
                let (result, writes) = blade(status, single_zone);
                result.unwrap();
                assert_eq!(writes.len(), 7);
                for (row, packet) in writes[..6].iter().enumerate() {
                    let mut expected = [0; 90];
                    expected[1] = 0x1f;
                    expected[5..12].copy_from_slice(&[0x34, 3, 0x0b, 0xff, row as u8, 0, 15]);
                    for key in expected[12..60].chunks_exact_mut(3) {
                        key.copy_from_slice(&COLOR);
                    }
                    expected[88] = expected[2..88].iter().fold(0, |v, x| v ^ x);
                    assert_eq!(*packet, expected);
                    assert!(!retry_busy(0x029f, packet));
                }
                let mut commit = [0; 90];
                commit[1] = 0x1f;
                commit[5..9].copy_from_slice(&[2, 3, 0x0a, 5]);
                commit[88] = 2 ^ 3 ^ 0x0a ^ 5;
                assert_eq!(writes[6], commit);
            }
            let (result, writes) = blade(3, single_zone);
            assert!(result.is_err());
            assert_eq!(writes.len(), 1);
        }
    }

    #[test]
    fn every_static_edit_of_the_keyboard_asks_the_same_question() {
        let effect = |zone| Control::Effect {
            tx: 31,
            zone,
            mask: 0x10f,
        };
        let color = Value::Effect(1, COLOR);
        let rows = [(BACKLIGHT, Value::Brightness(120)), (effect(5), color)];
        let quick = Plan::build(0x029f, &rows, None, Some(color)).unwrap();
        assert_eq!(
            confirmation(0x029f, effect(5), color),
            Some(quick.confirmation())
        );
        assert_eq!(confirmation(0x029f, effect(4), color), None);
        assert_eq!(
            confirmation(0x029f, effect(5), Value::Effect(3, [0; 3])),
            None
        );
        assert_eq!(confirmation(0x0226, effect(5), color), None);
    }

    #[test]
    fn an_ignored_effect_is_never_called_verified() {
        let effect = |zone| Control::Effect {
            tx: 31,
            zone,
            mask: 0x10f,
        };
        let spectrum = Value::Effect(3, [0; 3]);
        assert!(
            outcome(0x029f, effect(5), spectrum)
                .unwrap()
                .contains("ignore")
        );
        assert_eq!(outcome(0x029f, effect(4), spectrum), None);
        assert_eq!(outcome(0x0226, effect(5), spectrum), None);
        let rows = [
            (BACKLIGHT, Value::Brightness(120)),
            (effect(5), Value::Effect(1, COLOR)),
        ];
        let plan = |pid, level, effect| Plan::build(pid, &rows, level, effect).unwrap();
        assert!(
            plan(0x029f, None, Some(spectrum))
                .outcome()
                .contains("ignore")
        );
        assert!(plan(0x029f, Some(9), None).outcome().contains("verified"));
        assert!(
            plan(PID, None, Some(Value::Effect(1, COLOR)))
                .outcome()
                .contains("acknowledged")
        );
    }
}
