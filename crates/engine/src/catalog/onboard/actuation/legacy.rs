//! First-generation analog keyboards carry press and release distances
//! in the assignment itself. Keep the entire function payload and both
//! layers when adjusting the switch. This protocol has no Rapid Trigger table.
use super::*;
pub(super) const ASSIGNMENT: u8 = 0x12;

fn travel(raw: u8) -> u8 {
    ((u16::from(raw) * 21 + 127) / 255) as u8 + 15
}
fn raw(distance: u8) -> u8 {
    ((u16::from(distance - 15) * 255 + 10) / 21) as u8
}
fn thresholds(data: &[u8], point: u8) -> [u8; 2] {
    let (press, release) = (data[3], data[4]);
    if travel(press) == point {
        return [press, release];
    }
    let next = raw(point);
    // Retain a separately calibrated break distance when present and
    // preserve a linked pair at either endpoint.
    [next, next.saturating_sub(press.saturating_sub(release))]
}
pub(super) fn read_key(l: &mut Link, slot: u8, id: u8, layer: u8) -> Result<Vec<u8>> {
    let tx = tx(l, slot)?;
    ensure!(
        legacy(l.pid) && layer < 2 && (1..255).contains(&id),
        "Invalid analog key address"
    );
    let query = [slot, id, layer];
    let once = |l: &mut Link| -> Result<Vec<u8>> {
        let r = l.request(tx, 2, ASSIGNMENT | 0x80, 10, &query)?;
        ensure!(
            r.len() == 10 && r.starts_with(&query) && r[6] <= 3,
            "Invalid analog key or assignment length"
        );
        Ok(r)
    };
    let original = once(l)?;
    ensure!(once(l)? == original, "Inconsistent analog key replies");
    Ok(original)
}

impl Snapshot {
    pub(super) fn load_legacy(&mut self, l: &mut Link, ids: &BTreeMap<u8, &str>) -> Result<()> {
        for (&id, &name) in ids {
            for layer in [0, 1] {
                let data = read_key(l, self.slot.id, id, layer)?;
                if layer == 0 {
                    self.values.keys.insert(
                        name.into(),
                        Key {
                            release: None,
                            point: Some(travel(data[3])),
                            rapid: None,
                        },
                    );
                }
                self.raw.insert((ASSIGNMENT, id, layer), data);
            }
        }
        self.check(l)
    }
}
impl Plan {
    pub(super) fn legacy_records(&mut self, l: &mut Link, ids: &BTreeMap<u8, &str>) -> Result<()> {
        for (&id, &key) in ids {
            let Some(point) = self.requested.keys.get(key).and_then(|k| k.point) else {
                continue;
            };
            for layer in [0, 1] {
                let prior = read_key(l, self.slot, id, layer)?;
                ensure!(
                    prior[4] <= prior[3],
                    "The second stage for {key} needs an independent actuation point"
                );
                let mut next = prior.clone();
                next[3..5].copy_from_slice(&thresholds(&prior, point));
                self.packets.push(Packet {
                    op: ASSIGNMENT,
                    prior,
                    next,
                });
            }
        }
        self.summary.push(format!(
            "Actuation · {} keys · both layers",
            self.requested.keys.len()
        ));
        Ok(())
    }
    // A reviewed remap can target the same key. Update its compare-before-
    // write expectation to the exact thresholds this plan will leave there.
    pub(in crate::catalog::onboard) fn expect_press(
        &self,
        keys: &mut buttons::StoredKeys,
    ) -> Result<()> {
        for packet in self.packets.iter().filter(|p| p.op == ASSIGNMENT) {
            keys.expect_thresholds(packet.prior[..5].try_into()?, packet.next[3..5].try_into()?)?;
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_generation_range_preserves_separate_or_linked_release() {
        for point in 15..=36 {
            assert_eq!(travel(raw(point)), point);
        }
        assert_eq!((raw(15), raw(36)), (0, 255));
        assert_eq!(thresholds(&[1, 3, 0, 120, 120], 36), [255, 255]);
        assert_eq!(thresholds(&[1, 3, 0, 120, 108], 36), [255, 243]);
        assert_eq!(thresholds(&[1, 3, 0, 120, 108], 15), [0, 0]);
    }
}
