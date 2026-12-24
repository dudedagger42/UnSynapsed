//! Wireless Control Pod (rzDevice30Layla), Head Cushion, mice and keyboards (rzDevice30).
//! Replies carry no product ID. The transport must verify the PnP ID
//! before dispatching here and serialize transactions on this connection.
use super::Channel;
use crate::catalog::Value;
use anyhow::{Context, Result, bail, ensure};
use std::sync::atomic::{AtomicU8, Ordering};

const POD: u16 = 0x0566;
const CUSHION: u16 = 0x0f36;

pub(super) fn transaction() -> u8 {
    // rzDevice30._getTransactionId wraps after 30. A reply echoes only this
    // byte, not the command or region, so avoid reusing it across requests.
    static NEXT: AtomicU8 = AtomicU8::new(0);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some((n + 1) % 31))
        .unwrap()
}

pub(super) fn response(chan: &dyn Channel, tx: u8) -> Result<Vec<u8>> {
    let packet = chan.receive()?;
    ensure!(
        packet.len() >= 8 && packet[0] == tx && packet[4..7] == [0; 3],
        "Unexpected Bluetooth response"
    );
    ensure!(packet[7] == 2, "Bluetooth command failed ({})", packet[7]);
    Ok(packet)
}

fn battery(chan: &dyn Channel) -> Result<Value> {
    // Layla selects battery 0. Unlike the cushion, the length is big-endian
    // and the entire answer arrives in a single notification.
    let tx = transaction();
    chan.send(&[tx, 0, 0, 0, 5, 0x81, 0, 0])?;
    let reply = response(chan, tx)?;
    ensure!(
        reply.len() == 9 && reply[1..4] == [0, 0, 1],
        "Invalid control pod battery report"
    );
    Ok(Value::ChargeLevel((u16::from(reply[8]) * 100 / 255) as u8))
}

fn chroma_read(chan: &dyn Channel, op: u8, profile: u8, region: u8) -> Result<Vec<u8>> {
    let tx = transaction();
    chan.send(&[tx, 0, 0, 0, 0x10, op, profile, region])?;
    let header = response(chan, tx)?;
    // The legacy protocol delivers an 8-byte header followed by separate
    // notifications of at most 20 bytes. Region IDs occupy six bits.
    ensure!(
        header.len() == 8 && header[2..4] == [0, 0] && (1..=63).contains(&header[1]),
        "Invalid cushion response length"
    );
    let len = usize::from(header[1]);
    let mut data = Vec::with_capacity(len);
    while data.len() < len {
        let frame = chan.receive()?;
        ensure!(
            !frame.is_empty() && frame.len() <= 20 && data.len() + frame.len() <= len,
            "Invalid cushion payload"
        );
        data.extend_from_slice(&frame);
    }
    Ok(data)
}

// The legacy service sends an eight-byte command header, then a separate
// payload write. Profile replies fit in a single data notification.
// Some firmware delivers the header and data in one notification.
fn profile_reply(chan: &dyn Channel, tx: u8) -> Result<Vec<u8>> {
    let packet = response(chan, tx)?;
    let len = usize::from(packet[1]);
    ensure!(
        packet[2..4] == [0, 0] && len <= 8,
        "Invalid profile response length"
    );
    let body = match packet.len() {
        8 if len > 0 => chan.receive()?,
        n if n == 8 + len => packet[8..].to_vec(),
        _ => bail!("Malformed Bluetooth profile response"),
    };
    ensure!(body.len() == len, "Incomplete Bluetooth profile response");
    Ok(body)
}

fn profile_read(chan: &dyn Channel, class: u8, op: u8) -> Result<Vec<u8>> {
    let tx = transaction();
    chan.send(&[tx, 0, 0, 0, class, op, 0, 0])?;
    profile_reply(chan, tx)
}

fn active_profile(chan: &dyn Channel) -> Result<u8> {
    let [slot] = profile_read(chan, 3, 0x82)?[..] else {
        bail!("Missing active Bluetooth profile")
    };
    Ok(slot)
}

pub(super) fn profiles(chan: &dyn Channel, limit: u8) -> Result<(u8, u8, Vec<u8>)> {
    let [capacity] = profile_read(chan, 3, 0x89)?[..] else {
        bail!("Missing Bluetooth profile capacity")
    };
    ensure!(
        (1..=limit).contains(&capacity),
        "Unexpected Bluetooth profile capacity"
    );
    let active = active_profile(chan)?;
    // Unlike 2.5 HID, 3.0 command 03/80 returns only IDs, without a count.
    let mut slots = profile_read(chan, 3, 0x80)?;
    slots.sort_unstable();
    ensure!(
        slots.first() == Some(&1)
            && slots.contains(&active)
            && slots.iter().all(|&id| id <= capacity)
            && slots.windows(2).all(|w| w[0] != w[1]),
        "Invalid Bluetooth profile list"
    );
    ensure!(
        active == active_profile(chan)?,
        "Bluetooth profile changed during refresh"
    );
    Ok((capacity, active, slots))
}

pub(super) fn activate_profile(
    chan: &dyn Channel,
    limit: u8,
    slot: u8,
    validate: impl FnOnce(u8, u8, Vec<u8>) -> Result<()>,
) -> Result<()> {
    let (capacity, active, slots) = profiles(chan, limit)?;
    ensure!(
        capacity > 1 && slots.contains(&slot),
        "Choose an existing Bluetooth profile"
    );
    validate(capacity, active, slots)?;
    if slot == active {
        return Ok(());
    }
    ensure!(
        profile_read(chan, 1, 0x82)? == [0, 0],
        "Use standalone mode before switching Bluetooth profiles"
    );
    let tx = transaction();
    chan.send(&[tx, 1, 0, 0, 3, 2, 0, 0])?;
    chan.send(&[slot])?;
    let reply = profile_reply(chan, tx)?;
    ensure!(
        reply.is_empty() || reply == [slot],
        "Unexpected Bluetooth profile acknowledgement"
    );
    ensure!(
        active_profile(chan)? == slot,
        "Bluetooth profile switch was not confirmed"
    );
    Ok(())
}

pub(super) fn read(chan: &dyn Channel, pid: u16) -> Result<Value> {
    match pid {
        POD => battery(chan),
        CUSHION => {
            // A global write affects every region. Check each one, including
            // on the fresh read immediately before writing and on readback.
            let regions = chroma_read(chan, 0x80, 0, 1)?;
            let mut seen = 0u64;
            let mut level = None;
            for id in regions {
                let region = id & 0x3f;
                let mask = 1u64 << region;
                ensure!(region != 0 && seen & mask == 0, "Invalid cushion region");
                seen |= mask;
                let data = chroma_read(chan, 0x85, 1, region)?;
                let &[raw] = data.as_slice() else {
                    bail!("Invalid cushion brightness")
                };
                ensure!(
                    *level.get_or_insert(raw) == raw,
                    "Cushion regions have different brightness"
                );
            }
            Ok(Value::Brightness(level.context("No cushion regions")?))
        }
        _ => bail!("Unsupported BLE accessory"),
    }
}

pub(super) fn write(chan: &dyn Channel, pid: u16, value: Value) -> Result<()> {
    let (CUSHION, Value::Brightness(raw)) = (pid, value) else {
        bail!("Unsupported BLE accessory write");
    };
    // Profile 1, AllRegion. The one-byte payload is its own GATT write.
    let tx = transaction();
    chan.send(&[tx, 1, 0, 0, 0x10, 5, 1, 0])?;
    chan.send(&[raw])?;
    let ack = response(chan, tx)?;
    ensure!(
        ack.len() == 8 && ack[1..4] == [0; 3],
        "Invalid cushion brightness acknowledgement"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    #[derive(Default)]
    struct Script {
        tx: Cell<u8>,
        sends: RefCell<Vec<Vec<u8>>>,
        replies: RefCell<VecDeque<Vec<u8>>>,
    }

    impl Channel for Script {
        fn send(&self, data: &[u8]) -> Result<()> {
            if data.len() == 8 {
                assert!(data[0] < 31);
                self.tx.set(data[0]);
            }
            self.sends.borrow_mut().push(data.to_vec());
            Ok(())
        }

        fn receive(&self) -> Result<Vec<u8>> {
            let mut frame = self.replies.borrow_mut().pop_front().unwrap();
            if frame.len() >= 8 && frame[0] == 0xff {
                frame[0] = self.tx.get();
            }
            Ok(frame)
        }
    }

    impl Script {
        fn reply(&self, data: &[u8]) {
            let mut replies = self.replies.borrow_mut();
            replies.push_back(vec![0xff, data.len() as u8, 0, 0, 0, 0, 0, 2]);
            if !data.is_empty() {
                replies.push_back(data.to_vec());
            }
        }

        fn inventory(&self, slots: &[u8], final_active: u8) {
            self.reply(&[5]);
            self.reply(&[1]);
            self.reply(slots);
            self.reply(&[final_active]);
        }
    }

    #[test]
    fn bluetooth_mouse_switches_only_after_matching_inventory_and_mode() {
        let io = Script::default();
        io.inventory(&[3, 1], 1);
        io.reply(&[0, 0]);
        io.reply(&[]);
        io.replies
            .borrow_mut()
            .push_back(vec![0xff, 1, 0, 0, 0, 0, 0, 2, 3]);
        activate_profile(&io, 5, 3, |capacity, active, slots| {
            assert_eq!((capacity, active, slots), (5, 1, vec![1, 3]));
            Ok(())
        })
        .unwrap();
        let sent = io.sends.borrow();
        assert_eq!(sent.len(), 8);
        assert_eq!(sent[0][1..], [0, 0, 0, 3, 0x89, 0, 0]);
        assert_eq!(sent[1][1..], [0, 0, 0, 3, 0x82, 0, 0]);
        assert_eq!(sent[2][1..], [0, 0, 0, 3, 0x80, 0, 0]);
        assert_eq!(sent[4][1..], [0, 0, 0, 1, 0x82, 0, 0]);
        assert_eq!(sent[5][1..], [1, 0, 0, 3, 2, 0, 0]);
        assert_eq!(sent[6], [3]);
        assert_eq!(sent[7][1..], sent[1][1..]);
        assert!(io.replies.borrow().is_empty());
    }

    #[test]
    fn stale_bluetooth_inventory_stops_before_mode_check_or_write() {
        let io = Script::default();
        io.inventory(&[1, 2, 3], 1);
        let result = activate_profile(&io, 5, 2, |_, _, slots| {
            ensure!(slots == [1, 2], "Inventory changed");
            Ok(())
        });
        assert_eq!(result.unwrap_err().to_string(), "Inventory changed");
        assert_eq!(io.sends.borrow().len(), 4);
        assert!(io.sends.borrow().iter().all(|p| p[5] >= 0x80));
    }

    #[test]
    fn invalid_or_changing_bluetooth_slots_never_write() {
        for (slots, active) in [
            ([0, 1], 1),
            ([1, 1], 1),
            ([1, 6], 1),
            ([1, 2], 2),
            ([1, 3], 1),
            ([1, 2], 1),
        ] {
            let io = Script::default();
            io.inventory(&slots, active);
            io.reply(&[3, 0]);
            assert!(activate_profile(&io, 5, 2, |_, _, _| Ok(())).is_err());
            assert!(
                io.sends
                    .borrow()
                    .iter()
                    .all(|p| p.len() == 8 && p[5] >= 0x80)
            );
        }
    }

    #[test]
    fn bluetooth_profile_ack_cannot_replace_readback_or_trigger_retry() {
        let io = Script::default();
        io.inventory(&[1, 2], 1);
        io.reply(&[0, 0]);
        io.reply(&[2]);
        io.reply(&[1]);
        assert!(activate_profile(&io, 5, 2, |_, _, _| Ok(())).is_err());
        assert_eq!(io.sends.borrow().len(), 8);
    }

    #[test]
    fn pod_reads_one_big_endian_frame_and_never_writes() {
        let io = Script::default();
        io.replies
            .borrow_mut()
            .push_back(vec![0xff, 0, 0, 1, 0, 0, 0, 2, 128]);
        assert_eq!(read(&io, POD).unwrap(), Value::ChargeLevel(50));
        assert!(write(&io, POD, Value::Brightness(1)).is_err());
        assert!(write(&io, CUSHION, Value::ChargeLevel(1)).is_err());
        assert!(read(&io, 0).is_err());
        assert_eq!(io.sends.borrow().len(), 1);
        assert_eq!(io.sends.borrow()[0][1..], [0, 0, 0, 5, 0x81, 0, 0]);
    }

    #[test]
    fn cushion_uses_discovered_region_and_split_global_write() {
        let io = Script::default();
        io.replies.borrow_mut().extend([
            vec![0xff, 1, 0, 0, 0, 0, 0, 2],
            vec![0xc4],
            vec![0xff, 1, 0, 0, 0, 0, 0, 2],
            vec![95],
            vec![0xff, 0, 0, 0, 0, 0, 0, 2],
        ]);
        assert_eq!(read(&io, CUSHION).unwrap(), Value::Brightness(95));
        write(&io, CUSHION, Value::Brightness(207)).unwrap();
        let sent = io.sends.borrow();
        assert_eq!(sent.len(), 4);
        assert_eq!(sent[0][1..], [0, 0, 0, 16, 128, 0, 1]);
        assert_eq!(sent[1][1..], [0, 0, 0, 16, 133, 1, 4]);
        assert_eq!(sent[2][1..], [1, 0, 0, 16, 5, 1, 0]);
        assert_eq!(sent[3], [207]);
    }

    #[test]
    fn global_brightness_needs_uniform_distinct_regions() {
        for (region, raw, expected) in [
            (5, 95, Some(Value::Brightness(95))),
            (5, 90, None),
            (4, 95, None),
        ] {
            let io = Script::default();
            io.replies.borrow_mut().extend([
                vec![0xff, 2, 0, 0, 0, 0, 0, 2],
                vec![0xc4, region],
                vec![0xff, 1, 0, 0, 0, 0, 0, 2],
                vec![95],
                vec![0xff, 1, 0, 0, 0, 0, 0, 2],
                vec![raw],
            ]);
            assert_eq!(read(&io, CUSHION).ok(), expected);
            assert_eq!(io.sends.borrow().len(), if region == 4 { 2 } else { 3 });
        }
    }

    #[test]
    fn rejects_stale_malformed_and_failed_replies() {
        let io = Script::default();
        for packet in [
            vec![0xfe, 0, 0, 1, 0, 0, 0, 2, 128],
            vec![0xff, 0, 0, 1, 0, 0, 0, 3, 128],
            vec![0xff, 1, 0, 0, 0, 0, 0, 2, 128],
            vec![0xff, 0, 0, 1, 0, 0, 0, 2],
            vec![],
        ] {
            io.replies.borrow_mut().push_back(packet);
            assert!(read(&io, POD).is_err());
        }
        io.replies.borrow_mut().extend([
            vec![0xff, 1, 0, 0, 0, 0, 0, 2],
            vec![0x80],
            vec![0xff, 1, 0, 0, 0, 0, 0, 2],
            vec![1, 2],
            vec![0xff, 0, 0, 0, 0, 0, 0, 1],
        ]);
        assert!(read(&io, CUSHION).is_err());
        assert!(read(&io, CUSHION).is_err());
        assert!(write(&io, CUSHION, Value::Brightness(42)).is_err());
    }
}
