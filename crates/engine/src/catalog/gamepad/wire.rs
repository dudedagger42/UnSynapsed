//! Sage and SagePC add a HID report ID to a standard 90-byte request.
//! Transaction IDs run from 0 through 30 and are outside the checksum.
use super::{Layout, layout};
use crate::link::Transport;
#[cfg(not(target_os = "macos"))]
use anyhow::Context;
use anyhow::{Result, ensure};
use std::{thread, time::Duration};

struct Feature {
    route: Layout,
    tx: u8,
    delay: Duration,
    #[cfg(target_os = "macos")]
    device: crate::mac::Audio,
    #[cfg(not(target_os = "macos"))]
    device: hidapi::HidDevice,
}

pub(in crate::catalog) fn open(pid: u16, route: Layout) -> Result<Box<dyn Transport>> {
    ensure!(layout(pid) == Some(route), "Wrong controller interface");
    #[cfg(target_os = "macos")]
    let device = crate::mac::Audio::open(pid, route.interface)?;
    #[cfg(not(target_os = "macos"))]
    let device = {
        let api = hidapi::HidApi::new()?;
        let mut found = api
            .device_list()
            .filter(|d| crate::catalog::units::hid(d))
            .filter(|d| {
                d.vendor_id() == 0x1532
                    && d.product_id() == pid
                    && d.interface_number() == route.interface
                    && matches!(d.bus_type(), hidapi::BusType::Usb)
            });
        let d = found.next().context("Missing USB controller interface")?;
        ensure!(
            found.all(|other| cfg!(target_os = "linux") && d.path() == other.path()),
            "Ambiguous USB controller interface"
        );
        crate::catalog::units::open_hid(d, &api).context("Cannot open USB controller interface")?
    };
    Ok(Box::new(Feature {
        route,
        tx: 30,
        delay: Duration::from_millis(if route.report == 10 { 30 } else { 10 }),
        device,
    }))
}

pub(super) fn encode(route: Layout, tx: u8, packet: &[u8; 90]) -> Result<[u8; 91]> {
    // Only the live profile list authorizes a preset. This wire-level
    // bound also rejects malformed reports outside the product layout.
    let spec = crate::catalog::onboard::MODELS[&route.model];
    let slot = (1..=spec.slots.max(1)).contains(&packet[8]);
    let allowed = match packet[5..8] {
        [2, 7, 0x80 | 0x84] | [22, 0, 0x82] => route.has_battery(),
        [10, 2, 0x8c | 0x0c] => {
            route.model != 0x1013 && slot && matches!(packet[9], 16..=21 | 61) && packet[10] == 0
        }
        [1, 0, op @ (0x53 | 0xd3)] => {
            route.variant != "Receiver"
                && matches!(route.model, 0xa74 | 0xa7c)
                && packet[8] <= if op == 0xd3 { 0 } else { 2 }
        }
        [4, 0, 0x87] => route.firmware_endpoint() && *packet == version_request(0x87),
        [4, 0, 0x93] => route.model == 0xa4c && *packet == version_request(0x93),
        [80, 5, 0x81] | [1, 5, 0x80 | 0x84] => spec.controller(),
        [1, 5, 4] => spec.controller() && slot,
        [69, 5, 0x88] | [21, 5, 0x88] => {
            spec.controller()
                && slot
                && packet[9] == 0
                && matches!((packet[5], packet[10]), (69, 0) | (21, 64))
        }
        [2, 7, 3 | 0x83] => route.variant != "Receiver" && route.has_battery(),
        [2, 0, 0x0e | 0x8e] => slot && matches!(route.model, 0xa45 | 0xa4c),
        [2, 0, 0x40 | 0xc0] => slot && !matches!(route.model, 0xa45 | 0xa4c),
        [3, 12, op @ (6 | 0x86)] => {
            route.has_motors()
                && slot
                && (5..=8).contains(&packet[9])
                && if op == 6 {
                    super::motors::GAINS.contains(&packet[10])
                } else {
                    packet[10] == 0
                }
        }
        [80, 12, 0x98] | [51, 12, 0x99 | 0x19] => {
            route.variant != "Receiver" && super::calibration::allowed(route, packet)
        }
        [2, 12, 0x17 | 0x97] => spec.controller() && slot,
        [3, 12, 0x12 | 0x92] => spec.controller() && slot && (1..=2).contains(&packet[9]),
        [3, 12, op @ (0x15 | 0x95)] | [4, 12, op @ (0x13 | 0x93 | 0x16 | 0x96)] => {
            route.has_triggers()
                && slot
                && (1..=2).contains(&packet[9])
                && match op {
                    0x15 => packet[10] <= 1,
                    0x13 => packet[10] < packet[11] && packet[11] <= 100,
                    0x16 => (1..=100).contains(&packet[10]) && packet[11] <= 1,
                    _ => packet[10..8 + usize::from(packet[5])]
                        .iter()
                        .all(|&n| n == 0),
                }
        }
        [9, 12, op @ (0x05 | 0x85)] | [3, 12, op @ (0x02 | 0x82)] => {
            route.model != 0x1013
                && slot
                && (1..=2).contains(&packet[9])
                && match op {
                    0x02 => super::CLUTCH.contains(&packet[10]),
                    0x05 => {
                        packet[10] == 0 && super::DEADZONES.contains(&packet[11]) && packet[16] <= 1
                    }
                    _ => packet[10..8 + usize::from(packet[5])]
                        .iter()
                        .all(|&v| v == 0),
                }
        }
        [2, 12, 0x1c | 0x9c] => route.model == 0x1013 && slot,
        [2, 12, op @ (0x1b | 0x9b)] => {
            slot && (op != 0x9b || packet[9] == 0)
                && super::socd_options(route.model)
                    .iter()
                    .any(|&m| m as u8 == packet[9])
        }
        _ => false,
    };
    ensure!(allowed && packet[1] == 0, "Unsupported controller request");
    let mut bytes = [0; 91];
    bytes[0] = route.report;
    bytes[1..].copy_from_slice(packet);
    bytes[2] = tx;
    Ok(bytes)
}

fn decode(report: u8, tx: u8, data: &[u8]) -> Result<[u8; 90]> {
    ensure!(
        data.len() == 91 && data[0] == report,
        "Wrong controller report"
    );
    let mut body: [u8; 90] = data[1..].try_into()?;
    ensure!(body[1] == tx, "Unrelated controller response");
    ensure!(
        body[5] <= 80 && body[88] == body[2..88].iter().fold(0, |crc, byte| crc ^ byte),
        "Corrupt controller response"
    );
    // Link checks the logical transaction, status, command and arguments.
    body[1] = 0;
    Ok(body)
}

fn version_request(op: u8) -> [u8; 90] {
    let mut packet = [0; 90];
    packet[5..8].copy_from_slice(&[4, 0, op]);
    packet[88] = 4 ^ op;
    packet
}

// 0A4C is shared with a 250 Hz receiver. Synapse identifies the receiver
// by a successful dock firmware query. Require a definite
// "unsupported" reply instead of treating any I/O failure as a cable.
// Link::request turns all negative status codes into untyped errors, so
// inspect this one read-only probe directly on the same checked transport.
pub(super) fn require_wired_v3_pro(io: &mut dyn Transport) -> Result<()> {
    let probe = version_request(0x93);
    io.send(&probe)?;
    let response = io.recv()?;
    ensure!(
        response[0] == 5 && response[1] == probe[1] && response[6..8] == probe[6..8],
        "Connect the Wolverine V3 Pro directly by USB for this operation"
    );
    Ok(())
}

impl Transport for Feature {
    fn send(&mut self, packet: &[u8; 90]) -> Result<()> {
        self.tx = (self.tx + 1) % 31;
        let bytes = encode(self.route, self.tx, packet)?;
        thread::sleep(self.delay);
        #[cfg(target_os = "macos")]
        self.device.send(&bytes)?;
        #[cfg(not(target_os = "macos"))]
        self.device.send_feature_report(&bytes)?;
        Ok(())
    }

    fn recv(&mut self) -> Result<[u8; 90]> {
        let mut bytes = [0; 91];
        bytes[0] = self.route.report;
        thread::sleep(self.delay);
        #[cfg(target_os = "macos")]
        let n = self.device.recv(&mut bytes)?;
        #[cfg(not(target_os = "macos"))]
        let n = self.device.get_feature_report(&mut bytes)?;
        ensure!(n == bytes.len(), "Incomplete controller report");
        decode(self.route.report, self.tx, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_gets_only_accept_the_exact_read_packet_and_matching_endpoint() {
        for (pid, report, op) in [(0xa4c, 4, 0x93), (0x1013, 4, 0x87), (0xa75, 10, 0x87)] {
            let route = layout(pid).unwrap();
            let request = version_request(op);
            let wire = encode(route, 17, &request).unwrap();
            assert_eq!(&wire[..9], &[report, 0, 17, 0, 0, 0, 4, 0, op]);
            assert_eq!(wire[89], 4 ^ op);
            for index in [0, 1, 2, 3, 4, 5, 6, 8, 87, 88, 89] {
                let mut wrong = request;
                wrong[index] ^= 1;
                assert!(encode(route, 17, &wrong).is_err());
            }
            assert!(encode(route, 17, &version_request(op & 0x7f)).is_err());
        }
        for pid in [0xa59, 0xa78, 0xa79, 0x1027, 0x1032] {
            let route = layout(pid).unwrap();
            for op in [0x87, 0x93] {
                assert!(encode(route, 0, &version_request(op)).is_err());
            }
        }
        assert!(encode(layout(0xa57).unwrap(), 0, &version_request(0x93)).is_err());
    }

    #[test]
    fn preset_reports_use_the_controller_layout_on_usb_and_receiver() {
        let test = |pid, cmd: &[u8]| {
            let mut packet = [0; 90];
            packet[5..5 + cmd.len()].copy_from_slice(cmd);
            encode(layout(pid).unwrap(), 0, &packet).is_ok()
        };
        for pid in [
            0xa45, 0xa4c, 0xa57, 0xa59, 0xa5a, 0xa74, 0xa75, 0xa78, 0xa79, 0xa7c, 0xa7d, 0x1025,
            0x1027, 0x1030, 0x1032,
        ] {
            for op in [[1, 5, 0x80], [80, 5, 0x81], [1, 5, 0x84]] {
                assert!(test(pid, &op));
            }
            for slot in [0, 1, 4, 5, 255] {
                let valid = (1..=4).contains(&slot);
                for cmd in [
                    &[1, 5, 4, slot][..],
                    &[69, 5, 0x88, slot, 0, 0],
                    &[21, 5, 0x88, slot, 0, 64],
                    &[10, 2, 0x0c, slot, 16, 0],
                    &[2, 12, 0x17, slot, 1],
                ] {
                    assert_eq!(test(pid, cmd), valid);
                }
                assert!(!test(pid, &[1, 5, 2, slot]));
                assert!(!test(pid, &[1, 5, 3, slot]));
            }
            if layout(pid).unwrap().variant == "Receiver" {
                assert!(!test(pid, &[1, 0, 0x53, 1]));
                assert!(!test(pid, &[51, 12, 0x19, 1]));
            }
        }
        assert!(!test(0x1013, &[1, 5, 4, 1]));
    }

    #[test]
    fn trigger_wire_rejects_other_slots_invalid_banks_and_unsupported_connections() {
        let test = |pid, cmd: &[u8]| {
            let mut packet = [0; 90];
            packet[5..5 + cmd.len()].copy_from_slice(cmd);
            encode(layout(pid).unwrap(), 0, &packet).is_ok()
        };
        for pid in [
            0xa45, 0xa4c, 0xa57, 0xa59, 0xa74, 0xa75, 0xa78, 0xa79, 0xa7c, 0xa7d, 0x1025, 0x1027,
            0x1030, 0x1032,
        ] {
            for id in [1, 2] {
                for good in [
                    &[3, 12, 0x95, 1, id, 0][..],
                    &[3, 12, 0x15, 1, id, 1],
                    &[4, 12, 0x96, 1, id, 0, 0],
                    &[4, 12, 0x16, 1, id, 100, 0],
                    &[4, 12, 0x93, 1, id, 0, 0],
                    &[4, 12, 0x13, 1, id, 99, 100],
                ] {
                    assert!(test(pid, good));
                }
                for bad in [
                    &[3, 12, 0x95, 1, id, 1][..],
                    &[3, 12, 0x15, 1, id, 2],
                    &[4, 12, 0x96, 0, id, 0, 0],
                    &[4, 12, 0x16, 1, id, 0, 1],
                    &[4, 12, 0x16, 1, id, 45, 2],
                    &[4, 12, 0x13, 1, id, 15, 14],
                    &[4, 12, 0x13, 1, id, 40, 101],
                    &[4, 12, 0x93, 1, id, 1, 0],
                    &[4, 12, 0x13, 1, 3, 40, 91],
                ] {
                    assert!(!test(pid, bad));
                }
            }
            assert!(test(pid, &[3, 12, 0x15, 4, 2, 1]));
            assert!(!test(pid, &[3, 12, 0x15, 5, 2, 1]));
        }
        for pid in [0xa5a, 0x1013] {
            assert!(!test(pid, &[3, 12, 0x15, 1, 2, 1]));
        }
    }

    #[test]
    fn reports_preserve_checksum_and_validate_wire_id_and_counter_before_normalizing() {
        let mut packet = [0; 90];
        packet[5..10].copy_from_slice(&[2, 0, 0xc0, 1, 0]);
        packet[88] = 0xc3;
        for (pid, report) in [(0xa57, 10), (0x1013, 4), (0xa5a, 4), (0x1025, 4)] {
            let mut bytes = encode(layout(pid).unwrap(), 17, &packet).unwrap();
            assert_eq!(&bytes[..11], &[report, 0, 17, 0, 0, 0, 2, 0, 0xc0, 1, 0]);
            bytes[1] = 2;
            bytes[10] = 8;
            bytes[89] = 0xcb;
            let body = decode(report, 17, &bytes).unwrap();
            assert_eq!(&body[..10], &[2, 0, 0, 0, 0, 2, 0, 0xc0, 1, 8]);
            assert!(decode(report, 16, &bytes).is_err());
            assert!(decode(report + 1, 17, &bytes).is_err());
            assert!(decode(report, 17, &bytes[..90]).is_err());
            bytes[10] ^= 1;
            assert!(decode(report, 17, &bytes).is_err());
        }
    }

    #[test]
    fn opposite_directions_only_use_the_documented_slots_and_options() {
        let mut packet = [0; 90];
        for (pid, slot, value, allowed) in [
            (0x1013, 1, 4, true),
            (0x1025, 1, 4, false),
            (0x1025, 1, 3, true),
            (0xa74, 1, 3, false),
            (0xa74, 1, 2, true),
            (0xa78, 1, 2, true),
            (0xa79, 4, 2, true),
            (0x1027, 2, 3, true),
            (0x1032, 5, 3, false),
            (0x1013, 0, 0, false),
            (0x1013, 2, 1, false),
            (0xa4c, 1, 1, false),
        ] {
            packet[5..10].copy_from_slice(&[2, 12, 0x1b, slot, value]);
            assert_eq!(encode(layout(pid).unwrap(), 0, &packet).is_ok(), allowed);
        }
    }

    #[test]
    fn exclude_console_ids_and_unrelated_commands() {
        for pid in [
            0xa43, 0xa3f, 0xa72, 0xa76, 0xa7a, 0x1012, 0x1024, 0x1026, 0x1028, 0x102f, 0x1031,
            0x1033,
        ] {
            assert!(layout(pid).is_none());
        }
        let mut packet = [0; 90];
        packet[5..10].copy_from_slice(&[2, 12, 0x17, 1, 1]);
        assert!(encode(layout(0xa57).unwrap(), 0, &packet).is_ok());
        assert!(encode(layout(0x1013).unwrap(), 0, &packet).is_err());
        assert!(encode(layout(0xa59).unwrap(), 0, &packet).is_ok());
        packet[5..8].copy_from_slice(&[1, 0, 0x56]);
        assert!(encode(layout(0xa57).unwrap(), 0, &packet).is_err());
    }
}
