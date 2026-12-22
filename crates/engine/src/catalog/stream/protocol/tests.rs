use super::super::{Change, Control, Session, Value};
use super::*;
use std::collections::VecDeque;

struct Serial {
    incoming: VecDeque<u8>,
    sent: Vec<u8>,
}
impl Read for Serial {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        data[0] = self
            .incoming
            .pop_front()
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        Ok(1)
    }
}
impl Write for Serial {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.sent.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn serial() -> Serial {
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {ACCEPT}\r\n\r\n"
    );
    Serial {
        incoming: response.into_bytes().into(),
        sent: Vec::new(),
    }
}
const REPLY: [u8; 14] = [0x82, 12, 12, 7, 2, 0, 2, 21, 0, 0, 0, 0, 0, 0];
const ACK: [u8; 5] = [0x82, 3, 3, 9, 4];

fn serial_number() -> [u8; 33] {
    let mut reply = [0; 33];
    reply[..5].copy_from_slice(&[0x82, 31, 31, 3, 3]);
    reply[5..13].copy_from_slice(b"RSC-1001");
    reply
}
fn ready() -> Serial {
    let mut port = serial();
    port.incoming.extend(REPLY);
    port.incoming.extend(serial_number());
    port
}
fn session(pid: u16) -> Session {
    Session {
        pid,
        identity: exchange(&mut ready(), 2, None).unwrap(),
    }
}

const VERSION_REQUEST: [u8; 9] = [0x82, 0x83, 0, 0, 0, 0, 3, 7, 2];
const SERIAL_REQUEST: [u8; 9] = [0x82, 0x83, 0, 0, 0, 0, 3, 3, 3];
fn expected(request: &[u8]) -> Vec<u8> {
    [UPGRADE, &VERSION_REQUEST, &SERIAL_REQUEST, request, &CLOSE].concat()
}

#[test]
fn fragmented_reply_ignores_events_and_previous_transactions() {
    let mut port = serial();
    port.incoming.extend([0x82, 5, 5, 0, 0, 1, 1]);
    let mut old = REPLY;
    old[4] = 10;
    old[7] = 99;
    port.incoming.extend(old);
    port.incoming.extend(REPLY);
    port.incoming.extend(serial_number());
    assert_eq!(exchange(&mut port, 2, None).unwrap().firmware(), [0, 2, 21]);
    assert_eq!(port.sent, expected(&[]));
}

#[test]
fn rejects_wrong_handshake_truncation_and_unrelated_frames() {
    let mut port = serial();
    port.incoming[0] = b'X';
    assert!(exchange(&mut port, 2, None).is_err());
    assert_eq!(port.sent, UPGRADE);
    for i in 0..5 {
        let mut port = serial();
        let mut bad = REPLY;
        bad[i] ^= 1;
        port.incoming.extend(bad);
        port.incoming.extend(serial_number());
        assert!(exchange(&mut port, 2, None).is_err());
    }
    for n in 0..REPLY.len() {
        let mut port = serial();
        port.incoming.extend(&REPLY[..n]);
        assert!(exchange(&mut port, 2, None).is_err());
    }
}

#[test]
fn requires_an_explicit_new_nonzero_level_and_never_reports_a_current_level() {
    for pid in [0x0d06, 0x0d09] {
        let s = session(pid);
        assert_eq!(s.pid(), pid);
        let initial = Value::StreamLevel(None);
        assert_eq!(
            s.readings(),
            [
                (
                    Control::StreamFirmware,
                    Ok(Value::StreamFirmware([0, 2, 21]))
                ),
                (Control::StreamBrightness, Ok(initial)),
            ]
        );
        let change = Change {
            pid,
            control: Control::StreamBrightness,
            previous: initial,
            next: Value::StreamLevel(Some(1)),
        };
        for invalid in [
            Change {
                pid: pid ^ 0x0f,
                ..change
            },
            Change {
                control: Control::StreamFirmware,
                ..change
            },
            Change {
                previous: Value::StreamLevel(Some(1)),
                ..change
            },
            Change {
                next: initial,
                ..change
            },
            Change {
                next: Value::Brightness(4),
                ..change
            },
        ] {
            assert!(s.level(invalid).is_err());
        }
        for n in 0..=u8::MAX {
            let level = s.level(Change {
                next: Value::StreamLevel(Some(n)),
                ..change
            });
            assert_eq!(level.ok(), (1..=10).contains(&n).then_some(n));
        }
    }
}

#[test]
fn verifies_serial_and_version_on_the_same_port_before_each_write() {
    let s = session(0x0d09);
    for n in 1..=10 {
        let mut port = ready();
        port.incoming.extend([0x82, 5, 5, 0, 0, 1, 1]);
        port.incoming.extend(ACK);
        exchange(&mut port, 2, Some((&s.identity, n))).unwrap();
        assert_eq!(port.sent, expected(&[0x82, 0x84, 0, 0, 0, 0, 4, 9, 4, n]));
    }
    for invalid in [0, 11, 255] {
        let mut port = ready();
        assert!(exchange(&mut port, 2, Some((&s.identity, invalid))).is_err());
        assert_eq!(port.sent, expected(&[]));
    }
    for field in 0..6 {
        let mut port = serial();
        let mut serial = serial_number();
        let mut version = REPLY;
        match field {
            0 => serial[12] = b'2',
            1 => serial[5..].fill(0),
            2 => serial[5..].fill(b'0'),
            3 => serial[4] = 1,
            4 => serial[8] = 0,
            _ => version[7] += 1,
        }
        port.incoming.extend(version);
        port.incoming.extend(serial);
        port.incoming.extend(ACK);
        assert!(exchange(&mut port, 2, Some((&s.identity, 5))).is_err());
        assert_eq!(port.sent, expected(&[]));
    }
}

#[test]
fn missing_truncated_or_unrelated_acknowledgments_never_repeat_a_write() {
    let s = session(0x0d06);
    for i in 0..ACK.len() {
        let mut wrong = ACK;
        wrong[i] ^= 1;
        for reply in [&ACK[..i], &wrong[..]] {
            let mut port = ready();
            port.incoming.extend(reply);
            assert!(exchange(&mut port, 2, Some((&s.identity, 5))).is_err());
            assert_eq!(port.sent, expected(&[0x82, 0x84, 0, 0, 0, 0, 4, 9, 4, 5]));
        }
    }
}
