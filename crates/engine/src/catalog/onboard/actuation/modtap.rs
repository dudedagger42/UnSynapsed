//! The Mini arrow layer has its own four-record table. Keep the ordinary
//! assignments intact, including the modifiers' behavior when held.
use super::*;

pub(super) const OP: u8 = 0x1b;
pub fn available(pid: u16) -> bool {
    rapid(pid) && switch_feature(pid, "modTap")
}
const ARROWS: [u8; 4] = [80, 79, 81, 82];
const DEFAULT_DOWN: u8 = 129;
const JP_DOWN: u8 = 59;

fn query(l: &mut Link, slot: u8, down: u8) -> Result<Vec<u8>> {
    let mut request = [0; 17];
    request[0] = slot;
    for (chunk, id) in request[1..].chunks_exact_mut(4).zip([62, 64, down, 57]) {
        chunk[0] = id;
    }
    let rows = l.request(tx(l, slot)?, 2, OP | 128, 17, &request)?;
    ensure!(
        rows.len() == 17
            && rows[0] == slot
            && rows[1..]
                .chunks_exact(4)
                .zip(request[1..].chunks_exact(4))
                .all(|(row, r)| row[0] == r[0] && row[1] <= 1),
        "Unexpected key order or profile for dual-purpose keys"
    );
    Ok(rows)
}
pub(super) fn read(l: &mut Link, slot: u8) -> Result<Vec<u8>> {
    ensure!(available(l.pid), "No dual-purpose modifier table");
    // Only try the JIS variant if the standard Down row is unassigned.
    // Never guess the physical layout from the host's keyboard language.
    let mut rows = query(l, slot, DEFAULT_DOWN)?;
    if rows[10..13] == [0; 3] {
        rows = query(l, slot, JP_DOWN)?;
    }
    ensure!(
        rows[1..]
            .chunks_exact(4)
            .zip(ARROWS)
            .all(|(row, code)| row[2] == code && row[3] > 0 && row[1] == rows[2]),
        "Could not verify all four tap assignments. Leaving the keyboard layout unchanged."
    );
    Ok(rows)
}
impl Snapshot {
    pub(super) fn load_modtap(&mut self, l: &mut Link) {
        if !available(l.pid) {
            return;
        }
        match read(l, self.slot.id) {
            Ok(rows) => {
                self.values.modtap = Some(rows[2] != 0);
                self.raw.insert((OP, 0, 0), rows);
            }
            Err(e) => self.modtap_error = Some(format!("{e:#}")),
        }
    }
    pub fn japanese_modtap(&self) -> bool {
        self.raw
            .get(&(OP, 0, 0))
            .is_some_and(|rows| rows.get(9) == Some(&JP_DOWN))
    }
}
impl Plan {
    pub(super) fn review_modtap(&mut self, l: &mut Link) -> Result<()> {
        if let Some(enabled) = self.requested.modtap {
            let prior = read(l, self.slot)?;
            let mut next = prior.clone();
            self.summary.push(format!(
                "Dual-purpose modifier keys · {}",
                if enabled { "On" } else { "Off" }
            ));
            for row in next[1..].chunks_exact_mut(4) {
                row[1] = u8::from(enabled);
                // Preserve the hold time (normally 250 ms) and both key IDs.
            }
            self.packets.push(Packet {
                op: OP,
                prior,
                next,
            });
        }
        Ok(())
    }
}
