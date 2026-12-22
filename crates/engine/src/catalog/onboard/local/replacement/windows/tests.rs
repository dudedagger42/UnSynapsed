use super::*;
use std::{
    cell::{Cell, RefCell},
    io::{Error, Result as IoResult},
};

#[derive(Default)]
struct Fake {
    rows: RefCell<Vec<Entry>>,
    enabled: Cell<bool>,
    fail_add: Cell<usize>,
    fail_on: Cell<bool>,
    vanished: Cell<bool>,
    writes: Cell<usize>,
}

impl FilterPort for &Fake {
    fn entry(&self, index: usize) -> IoResult<Option<Entry>> {
        if self.vanished.get() {
            return Err(Error::other("unplugged"));
        }
        Ok(self.rows.borrow().get(index).copied())
    }
    fn add(&self, entry: &Entry) -> IoResult<()> {
        self.writes.set(self.writes.get() + 1);
        self.rows.borrow_mut().push(*entry);
        if self.rows.borrow().len() == self.fail_add.get() {
            return Err(Error::other("acknowledgement lost"));
        }
        Ok(())
    }
    fn remove(&self, entry: &Entry) -> IoResult<()> {
        self.writes.set(self.writes.get() + 1);
        assert_eq!(self.rows.borrow_mut().pop().as_ref(), Some(entry));
        Ok(())
    }
    fn enable(&self, on: bool) -> IoResult<()> {
        self.writes.set(self.writes.get() + 1);
        self.enabled.set(on);
        if self.fail_on.get() && on {
            return Err(Error::other("enable timeout"));
        }
        Ok(())
    }
}

const UP: Plan = Plan {
    directions: 1,
    reversed: false,
    media: false,
};

#[test]
fn wheel_claim_is_exact_and_does_not_borrow_an_existing_table() -> Result<()> {
    let port = Fake::default();
    port.rows.borrow_mut().push([7; 0x124]);
    assert!(Table::claim(&port, UP).is_err());
    assert_eq!(port.writes.get(), 0);
    assert_eq!(port.rows.borrow()[0], [7; 0x124]);
    port.rows.borrow_mut().clear();
    {
        let _active = Table::claim(&port, UP)?;
        assert!(port.enabled.get());
        assert_eq!(port.rows.borrow().len(), 10);
        for (i, row) in port.rows.borrow().iter().enumerate() {
            let mut expected = [0; 0x124];
            expected[4] = 2;
            expected[13] = 4;
            expected[14..16].copy_from_slice(&((i + 1) as i16 * 120).to_le_bytes());
            assert_eq!(row, &expected);
        }
    }
    assert!(port.rows.borrow().is_empty());
    assert!(!port.enabled.get());
    Ok(())
}

#[test]
fn losing_any_registration_or_enable_ack_restores_the_original_route() {
    for n in 0..=20 {
        let port = Fake::default();
        port.fail_add.set(n);
        port.fail_on.set(n == 0);
        assert!(Table::claim(&port, Plan { media: true, ..UP }).is_err());
        assert!(!port.enabled.get());
        assert!(port.rows.borrow().is_empty());
    }
}

#[test]
fn cleanup_never_erases_another_controllers_rows_or_reopens_after_unplug() -> Result<()> {
    for unplug in [false, true] {
        let port = Fake::default();
        let mut claim = Table::claim(&port, UP)?;
        port.vanished.set(unplug);
        if !unplug {
            port.rows.borrow_mut()[4][0] = 5;
        }
        assert!(claim.release().is_err());
        drop(claim);
        assert!(!port.enabled.get());
        assert_eq!(port.rows.borrow().len(), 10);
    }
    Ok(())
}

#[test]
fn only_exact_signed_vertical_deltas_can_enter_the_timeline() {
    for direction in [1, 2, 3] {
        let plan = Plan {
            directions: direction,
            ..UP
        };
        for entry in registrations(plan) {
            let mut packet = [0; 0x130];
            packet[8] = 2;
            packet[12..].copy_from_slice(&entry);
            let sign = turn(&packet).unwrap();
            assert!(plan.takes(sign));
            assert_eq!(sign > 0, entry[15] & 128 == 0);
            for (offset, value) in [
                (8, 1u16),
                (8, 4),
                (16, 1),
                (20, 0xabcd),
                (24, 0x800),
                (24, 0x401),
                (26, 0),
                (26, 1),
                (26, 1320),
                (26, 0x8000),
            ] {
                let mut invalid = packet;
                invalid[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
                assert!(turn(&invalid).is_err());
            }
        }
    }
}
