//! Razer Audio Mixer (053E). Its brightness API uses a separate feature
//! report on interface 6. DSP switches use output and input reports on
//! the same handle. Neither path calls the vendor audio driver.
mod effects;
pub mod surface;
use super::{Control, Link, Value};
use crate::link::Transport;
use anyhow::{Result, bail, ensure};
pub use effects::Effect;
use std::{thread, time::Duration};

pub(super) const PID: u16 = 0x53e;
const REPORT_ID: u8 = 7;
const SIZE: usize = 64;
const ZONES: [u8; 6] = [4, 5, 10, 16, 32, 33];

pub(super) fn controls() -> impl Iterator<Item = Control> {
    ZONES
        .into_iter()
        .map(Control::Mixer)
        .chain(Effect::ALL.map(Control::MixerEffect))
}

pub fn group(zone: u8) -> &'static str {
    match zone {
        4 => "Razer Wordmark",
        5 => "Fader Base",
        10 => "Channel Number",
        16 => "Channel Mute",
        32 => "Microphone Mute",
        33 => "Bleep Button",
        _ => "Mixer lighting",
    }
}

pub(super) fn label(zone: u8) -> &'static str {
    match zone {
        4 => "Wordmark light",
        5 => "Fader base brightness",
        10 => "Channel number lights",
        16 => "Channel mute lights",
        32 => "Microphone mute light",
        33 => "Bleep button brightness when inactive",
        _ => "Mixer lighting",
    }
}

struct Feature {
    #[cfg(target_os = "macos")]
    device: crate::mac::Audio,
    #[cfg(not(target_os = "macos"))]
    device: hidapi::HidDevice,
}

pub(super) fn open(pid: u16, interface: i32) -> Result<Box<dyn Transport>> {
    ensure!(pid == PID && interface == 6, "Wrong mixer route");
    #[cfg(target_os = "macos")]
    let device = crate::mac::Audio::open(pid, interface)?;
    #[cfg(not(target_os = "macos"))]
    let device = super::audio::open_usb(pid, interface)?;
    Ok(Box::new(Feature { device }))
}

fn valid_level(zone: u8, level: u8) -> bool {
    match zone {
        5 | 33 => level <= 100,
        4 | 10 | 16 | 32 => matches!(level, 0 | 100),
        _ => false,
    }
}

// AudioMixer.createDataSend pads the header to 64 bytes including
// the report ID. There is no protocol-2.5 XOR byte on this transport.
// Product 1342, getExtendedFirmwareVersion. The mixer uses a zero
// transaction ID for device information, unlike the lighting commands.
const FIRMWARE: [u8; 8] = [0, 0, 0, 0, 0, 4, 0, 0x87];

pub(super) fn firmware(link: &mut Link) -> Result<[u8; 4]> {
    ensure!(link.pid == PID, "Wrong mixer device");
    let mut packet = [0; 90];
    packet[..8].copy_from_slice(&FIRMWARE);
    link.io.send(&packet)?;
    let reply = link.io.recv()?;
    ensure!(
        reply[0] == 2 && reply[1..8] == FIRMWARE[1..],
        "Unexpected mixer firmware response"
    );
    Ok(reply[8..12].try_into()?)
}

fn encode(packet: &[u8; 90]) -> Result<[u8; SIZE]> {
    let firmware = packet[..8] == FIRMWARE && packet[8..].iter().all(|&v| v == 0);
    ensure!(
        firmware
            || packet[..7] == [0, 31, 0, 0, 0, 3, 15]
                && matches!(packet[7], 4 | 0x84)
                && packet[8] == 0
                && valid_level(packet[9], packet[10])
                && (packet[7] == 4 || packet[10] == 0)
                && packet[11..].iter().all(|&v| v == 0),
        "Invalid mixer feature command"
    );
    let mut report = [0; SIZE];
    report[0] = REPORT_ID;
    report[1..12].copy_from_slice(&packet[..11]);
    Ok(report)
}

fn decode(report: &[u8]) -> Result<[u8; 90]> {
    ensure!(
        report.len() == SIZE && report[0] == REPORT_ID,
        "Wrong mixer feature report"
    );
    let mut packet = [0; 90];
    packet[..SIZE - 1].copy_from_slice(&report[1..]);
    Ok(packet)
}

impl Transport for Feature {
    fn mixer_effect(&mut self, effect: Effect, edit: Option<(bool, bool)>) -> Result<bool> {
        effect.apply(self, edit)
    }
    fn send(&mut self, packet: &[u8; 90]) -> Result<()> {
        let report = encode(packet)?;
        #[cfg(target_os = "macos")]
        self.device.send(&report)?;
        #[cfg(not(target_os = "macos"))]
        self.device.send_feature_report(&report)?;
        thread::sleep(Duration::from_millis(5));
        Ok(())
    }

    fn recv(&mut self) -> Result<[u8; 90]> {
        let mut bytes = [0; SIZE];
        bytes[0] = REPORT_ID;
        #[cfg(target_os = "macos")]
        let n = self.device.recv(&mut bytes)?;
        #[cfg(not(target_os = "macos"))]
        let n = self.device.get_feature_report(&mut bytes)?;
        ensure!(n == SIZE, "Incomplete mixer feature report");
        decode(&bytes)
    }
}

fn request(zone: u8, level: Option<u8>) -> [u8; 90] {
    let mut packet = [0; 90];
    packet[1] = 31;
    packet[5..11].copy_from_slice(&[
        3,
        15,
        if level.is_some() { 4 } else { 0x84 },
        0,
        zone,
        level.unwrap_or(0),
    ]);
    packet
}

// The editor stores 8-bit brightness. The mixer sends whole percentages.
fn brightness(percent: u8) -> u8 {
    ((u16::from(percent) * 255 + 50) / 100) as u8
}

pub(super) fn read(link: &mut Link, zone: u8) -> Result<Value> {
    ensure!(
        link.pid == PID && ZONES.contains(&zone),
        "Unknown mixer light"
    );
    let packet = request(zone, None);
    link.io.send(&packet)?;
    let reply = link.io.recv()?;
    ensure!(
        reply[0] == 2 && reply[1..10] == packet[1..10] && valid_level(zone, reply[10]),
        "Invalid mixer brightness reply"
    );
    Ok(match zone {
        5 | 33 => Value::Brightness(brightness(reply[10])),
        _ => Value::Toggle(reply[10] == 100),
    })
}

pub(super) fn write(link: &mut Link, zone: u8, value: Value) -> Result<()> {
    ensure!(
        link.pid == PID && ZONES.contains(&zone),
        "Unknown mixer light"
    );
    let level = match (zone, value) {
        (5 | 33, Value::Brightness(raw)) => {
            let percent = ((u16::from(raw) * 100 + 127) / 255) as u8;
            ensure!(
                brightness(percent) == raw,
                "Mixer requires a whole percentage"
            );
            percent
        }
        (4 | 10 | 16 | 32, Value::Toggle(on)) => {
            if on {
                100
            } else {
                0
            }
        }
        _ => bail!("Unsupported mixer brightness"),
    };
    link.io.send(&request(zone, Some(level)))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::catalog::{Product, read_controls};
    use std::{cell::RefCell, rc::Rc};

    #[derive(Default)]
    struct State {
        writes: Vec<[u8; SIZE]>,
        stale: bool,
        wrong_zone: bool,
    }
    struct Device {
        state: Rc<RefCell<State>>,
        get: Option<u8>,
    }
    impl Transport for Device {
        fn mixer_effect(&mut self, _: Effect, edit: Option<(bool, bool)>) -> Result<bool> {
            ensure!(edit.is_none(), "Unexpected DSP write");
            Ok(false)
        }
        fn send(&mut self, packet: &[u8; 90]) -> Result<()> {
            let report = encode(packet)?;
            if report[8] == 4 {
                self.state.borrow_mut().writes.push(report);
            } else {
                self.get = Some(report[10]);
            }
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            let zone = self.get.take().expect("Only GET can receive a reply");
            let state = self.state.borrow();
            let mut report = [0; 64];
            report[..12].copy_from_slice(&[7, 2, 31, 0, 0, 0, 3, 15, 132, 0, zone, 100]);
            if !state.stale
                && let Some(w) = state.writes.last()
            {
                assert_eq!(w[10], zone);
                report[11] = w[11];
            }
            if state.wrong_zone {
                report[10] = 4;
            }
            decode(&report)
        }
    }
    fn device() -> (Link, Rc<RefCell<State>>) {
        let state = Rc::new(RefCell::new(State::default()));
        let io = Box::new(Device {
            state: state.clone(),
            get: None,
        });
        (Link { pid: PID, io }, state)
    }

    pub(in crate::catalog) fn check_route(product: &Product) {
        let (mut link, state) = device();
        let rows = read_controls(product, &mut link);
        assert_eq!(rows.len(), 11);
        for (c, result) in rows {
            let expected = match c {
                Control::Mixer(5 | 33) => Value::Brightness(255),
                Control::Mixer(4 | 10 | 16 | 32) => Value::Toggle(true),
                Control::MixerEffect(_) => Value::Toggle(false),
                _ => panic!("Unexpected mixer control"),
            };
            assert_eq!(result.unwrap(), expected);
        }
        assert!(state.borrow().writes.is_empty());
    }

    #[test]
    fn firmware_only_allows_the_zero_payload_info_request() {
        struct VersionReport(u8);
        impl Transport for VersionReport {
            fn send(&mut self, data: &[u8; 90]) -> Result<()> {
                let request = encode(data)?;
                assert_eq!(&request[..9], &[7, 0, 0, 0, 0, 0, 4, 0, 135]);
                assert!(request[9..].iter().all(|b| *b == 0));
                for pos in [1, 5, 7, 8, 89] {
                    let mut other = *data;
                    other[pos] ^= 1;
                    assert!(encode(&other).is_err());
                }
                Ok(())
            }
            fn recv(&mut self) -> Result<[u8; 90]> {
                let mut wire = [0; 64];
                wire[..13].copy_from_slice(&[7, 2, 0, 0, 0, 0, 4, 0, self.0, 1, 2, 0, 106]);
                decode(&wire)
            }
        }
        let test = |cmd| {
            firmware(&mut Link {
                pid: PID,
                io: Box::new(crate::link::ReadOnly(Box::new(VersionReport(cmd)))),
            })
        };
        assert_eq!(test(0x87).unwrap(), [1, 2, 0, 106]);
        assert!(test(0x81).is_err());
    }

    #[test]
    fn mixer_percentages_and_discrete_light_commands_round_trip() {
        let get = encode(&request(5, None)).unwrap();
        assert_eq!(get[..12], [7, 0, 31, 0, 0, 0, 3, 15, 132, 0, 5, 0]);
        for level in 0..=100 {
            assert_eq!(
                (u16::from(brightness(level)) * 100 + 127) / 255,
                u16::from(level)
            );
        }
        for (zone, old, new, percent) in [
            (5, Value::Brightness(255), Value::Brightness(252), 99),
            (33, Value::Brightness(255), Value::Brightness(128), 50),
            (32, Value::Toggle(true), Value::Toggle(false), 0),
        ] {
            let (mut link, state) = device();
            Control::Mixer(zone).change(&mut link, old, new).unwrap();
            let mut expected = [0; 64];
            expected[..12].copy_from_slice(&[7, 0, 31, 0, 0, 0, 3, 15, 4, 0, zone, percent]);
            assert_eq!(state.borrow().writes, [expected]);
        }
    }

    #[test]
    fn mixer_rejects_invalid_reports_broadcasts_and_unverified_writes() {
        assert!(decode(&[18; 16]).is_err());
        assert!(decode(&[0; 64]).is_err());
        assert!(encode(&request(0, Some(100))).is_err());
        assert!(encode(&request(5, Some(101))).is_err());
        assert!(encode(&request(16, Some(75))).is_err());
        let (mut link, state) = device();
        assert!(write(&mut link, 5, Value::Brightness(1)).is_err());
        assert!(write(&mut link, 32, Value::Brightness(128)).is_err());
        state.borrow_mut().wrong_zone = true;
        let c = Control::Mixer(5);
        assert!(
            c.change(&mut link, Value::Brightness(255), Value::Brightness(0))
                .is_err()
        );
        assert!(state.borrow().writes.is_empty());
        state.borrow_mut().wrong_zone = false;
        state.borrow_mut().stale = true;
        assert!(
            c.change(&mut link, Value::Brightness(255), Value::Brightness(0))
                .is_err()
        );
        assert_eq!(state.borrow().writes.len(), 1);
    }
}
