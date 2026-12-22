//! AudioMxicDevice._parseMxicResponse can return several PI messages from
//! one report. ProtocolAudio 6555 marks notifications with direction 2.
//! Never accept an event as confirmation, even when it names the same EQ.
use super::*;

fn separate(mut packet: Vec<u8>, before_bands: bool) -> Result<Option<Vec<u8>>> {
    ensure!(
        packet.len() == 64 && packet[0] == 2 && (10..=62).contains(&packet[1]),
        "Invalid receiver interrupt report"
    );
    let end = 2 + usize::from(packet[1]);
    let mut start = 2;
    let mut reply = None;
    while start < end {
        let data = &packet[start..end];
        ensure!(
            data.len() >= 10 && data.starts_with(b"PI"),
            "Invalid receiver frame header"
        );
        let size = usize::from(u16::from_le_bytes([data[8], data[9]]));
        let body = data
            .get(10..10 + size)
            .context("Invalid receiver payload length")?;
        match (data[2], body) {
            // A physical preset switch just before a curve upload is a
            // conflict. Never put the curve into the newly selected slot.
            (8, [19 | 29, 2, 1, _]) if before_bands => bail!("Headset EQ changed. Read again."),
            (8, [19 | 24 | 29 | 30 | 32 | 33 | 39 | 42 | 85 | 229, 2, 1, _]) => (),
            _ => {
                ensure!(reply.is_none(), "Multiple pending receiver replies");
                reply = Some(start..start + 10 + size);
            }
        }
        start += 10 + size;
    }
    let Some(frame) = reply else { return Ok(None) };
    packet[1] = frame.len() as u8;
    packet.copy_within(frame, 2);
    Ok(Some(packet))
}

pub(super) fn idle(io: &mut dyn Reports, id: u8, before_bands: bool) -> Result<()> {
    if id != 2 {
        return super::idle(io);
    }
    for _ in 0..8 {
        let pending = io.input(0)?;
        if pending.is_empty() {
            return Ok(());
        }
        ensure!(
            separate(pending, before_bands)?.is_none(),
            "Unexpected pending receiver reply"
        );
    }
    bail!("Headset is busy. Read again.")
}

pub(super) fn read(io: &mut dyn Reports, id: u8) -> Result<Vec<u8>> {
    if id != 2 {
        return io.input(150);
    }
    let start = std::time::Instant::now();
    for _ in 0..8 {
        let timeout = 150u128.saturating_sub(start.elapsed().as_millis());
        if timeout == 0 {
            break;
        }
        let incoming = io.input(timeout as i32)?;
        if incoming.is_empty() {
            break;
        }
        if let Some(reply) = separate(incoming, false)? {
            return Ok(reply);
        }
    }
    bail!("No headset reply. Wake the headset and read again.")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn events_cannot_authorize_curve_edits_or_mask_truncated_and_duplicate_replies() {
        let mut event = vec![2, 14, 80, 73, 8, 0, 0, 0, 0, 0, 4, 0, 19, 2, 1, 7];
        event.resize(64, 0);
        assert!(separate(event.clone(), false).unwrap().is_none());
        assert!(separate(event.clone(), true).is_err());
        for n in 0..64 {
            assert!(separate(event[..n].to_vec(), false).is_err());
        }
        event[13] = 1;
        event.copy_within(2..16, 16);
        event[1] = 28;
        assert!(separate(event.clone(), false).is_err());
        event[1] = 27;
        event[13] = 2;
        assert!(separate(event, false).is_err());
    }
}
