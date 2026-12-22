//! Command dial modes are paired in firmware. The two rotations have no
//! independent keyboard addresses. The slot owns both the list of enabled
//! presets (including order and indicator colors) and the current preset.
use super::{Link, PRODUCTS, spec};
use anyhow::{Context, Result, ensure};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Model {
    pub inputs: [&'static str; 2],
    pub modes: &'static [&'static str],
    id: u8,
    tx: u8,
}

pub fn model(pid: u16) -> Option<Model> {
    let s = spec(pid)?;
    let id = match PRODUCTS.get(&pid)?.model {
        0x028d => 36,
        0x02c4 => 39,
        _ => return None,
    };
    Some(Model {
        inputs: ["ScrollLeft", "ScrollRight"],
        // Indices are firmware mode IDs, independent of the order on the dial.
        modes: &[
            "Keyboard brightness",
            "Windows zoom",
            "Switch applications",
            "Track jogging",
            "Track selection",
            "Vertical scrolling",
            "Horizontal scrolling",
            "Switch browser tabs",
        ],
        id,
        tx: s.tx,
    })
}

// disabled, stage (position in the dial's cycle), mode ID, red, green, blue.
type Entry = [u8; 6];
#[derive(Clone, Debug, Eq, PartialEq)]
struct State {
    table: [Entry; 8],
    current: Entry,
}

impl Model {
    fn read(self, l: &mut Link, slot: u8) -> Result<State> {
        let address = [slot, self.id];
        let data = l.request(self.tx, 3, 0x92, 50, &address)?;
        ensure!(data.len() == 50, "Invalid command dial table length");
        let table: [Entry; 8] = data[2..].as_chunks::<6>().0.try_into()?;
        let mut seen = [false; 8];
        for (index, &[disabled, stage, id, ..]) in table.iter().enumerate() {
            let mode = seen
                .get_mut(usize::from(id))
                .context("Unknown command dial mode")?;
            ensure!(
                disabled <= 1 && usize::from(stage) == index && !*mode,
                "Invalid command dial table"
            );
            *mode = true;
        }
        let active = l.request(self.tx, 3, 0x93, 8, &address)?;
        let current: Entry = active[2..]
            .try_into()
            .context("Invalid command dial mode length")?;
        ensure!(
            current[0] == 0 && table.contains(&current),
            "The current command dial mode does not match the profile"
        );
        Ok(State { table, current })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Plan {
    pid: u16,
    slot: u8,
    model: Model,
    preset: u8,
    before: State,
}

pub fn review(l: &mut Link, slot: u8, preset: Option<u8>) -> Result<Option<Plan>> {
    let Some(preset) = preset else {
        return Ok(None);
    };
    let model = model(l.pid).context("No onboard command dial on this connection")?;
    ensure!(
        usize::from(preset) < model.modes.len(),
        "Unknown command dial preset"
    );
    ensure!(
        spec(l.pid).is_some_and(|s| (1..=s.slots).contains(&slot)),
        "Invalid command dial slot"
    );
    Ok(Some(Plan {
        pid: l.pid,
        slot,
        model,
        preset,
        before: model.read(l, slot)?,
    }))
}

impl Plan {
    pub fn label(&self) -> &'static str {
        self.model.modes[usize::from(self.preset)]
    }

    // A newly allocated slot can have different colors and a different cycle.
    pub(crate) fn same_scope(&self, other: &Self) -> bool {
        self.pid == other.pid && self.preset == other.preset
    }

    pub fn commit(
        &self,
        l: &mut Link,
        mut guard: impl FnMut(&mut Link) -> Result<()>,
    ) -> Result<()> {
        let m = self.model;
        let slot = self.slot;
        ensure!(
            l.pid == self.pid && m.read(l, slot)? == self.before,
            "The command dial changed after review. Refresh the profile."
        );
        let mut expected = self.before.clone();
        let entry = expected
            .table
            .iter_mut()
            .find(|row| row[2] == self.preset)
            .context("The selected command dial mode is missing")?;
        entry[0] = 0;
        let selected = *entry;
        let address = [slot, m.id];
        if expected.table != self.before.table {
            // Enable just this preset without replacing any of the user's settings.
            let data = [address.as_slice(), expected.table.as_flattened()].concat();
            guard(l)?;
            l.request(m.tx, 3, 0x12, 50, &data)?;
            l.confirm(
                |l| Ok(m.read(l, slot)? == expected),
                "Stored command dial configuration",
            )?;
        }
        if expected.current != selected {
            expected.current = selected;
            let data = [address.as_slice(), &selected].concat();
            guard(l)?;
            l.request(m.tx, 3, 0x13, 8, &data)?;
            l.confirm(
                |l| Ok(m.read(l, slot)? == expected),
                "Stored command dial mode",
            )?;
        }
        guard(l)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Transport;
    use std::{cell::RefCell, rc::Rc};

    struct Keyboard {
        state: Rc<RefCell<State>>,
        tx: u8,
        address: [u8; 2],
        response: [u8; 90],
        writes: Rc<RefCell<Vec<u8>>>,
    }
    impl Transport for Keyboard {
        fn send(&mut self, req: &[u8; 90]) -> Result<()> {
            assert_eq!(req[1], self.tx);
            assert_eq!(req[6], 3);
            assert_eq!(req[8..10], self.address);
            self.response = *req;
            let mut state = self.state.borrow_mut();
            let data = &mut self.response[10..8 + req[5] as usize];
            match req[7] {
                0x92 => data.copy_from_slice(state.table.as_flattened()),
                0x93 => data.copy_from_slice(&state.current),
                0x12 => state.table.as_flattened_mut().copy_from_slice(data),
                0x13 => state.current.copy_from_slice(data),
                op => panic!("Unexpected operation {op}"),
            }
            if req[7] < 0x80 {
                self.writes.borrow_mut().push(req[7]);
            }
            self.response[0] = 2;
            self.response[88] = self.response[2..88].iter().fold(0, |a, b| a ^ b);
            Ok(())
        }
        fn recv(&mut self) -> Result<[u8; 90]> {
            Ok(self.response)
        }
    }

    struct Fixture {
        link: Link,
        state: Rc<RefCell<State>>,
        writes: Rc<RefCell<Vec<u8>>>,
    }
    fn keyboard(pid: u16, tx: u8, address: [u8; 2]) -> Fixture {
        // Reordered presets and non-default colors make accidental resets visible.
        let table = std::array::from_fn(|i| {
            [
                u8::from(i >= 4),
                i as u8,
                (i as u8 + 1) % 8,
                42,
                79,
                130 + i as u8,
            ]
        });
        let state = Rc::new(RefCell::new(State {
            table,
            current: table[0],
        }));
        let writes = Rc::new(RefCell::new(Vec::new()));
        let io = Box::new(Keyboard {
            state: state.clone(),
            tx,
            address,
            response: [0; 90],
            writes: writes.clone(),
        });
        Fixture {
            link: Link { pid, io },
            state,
            writes,
        }
    }

    #[test]
    fn enables_only_the_requested_preset_and_preserves_order_and_color() {
        let mut f = keyboard(0x028d, 0, [5, 36]);
        let plan = review(&mut f.link, 5, Some(7)).unwrap().unwrap();
        assert_eq!(plan.label(), "Switch browser tabs");
        assert!(f.writes.borrow().is_empty());
        let mut expected = f.state.borrow().clone();
        expected.table[6][0] = 0;
        expected.current = expected.table[6];
        plan.commit(&mut f.link, |_| Ok(())).unwrap();
        assert_eq!(*f.state.borrow(), expected);
        assert_eq!(&*f.writes.borrow(), &[0x12, 0x13]);
    }

    #[test]
    fn pro_type_ergo_uses_its_own_dial_on_wired_and_receiver_routes() {
        for (pid, tx) in [(0x02c4, 0), (0x02c2, 0x80)] {
            let mut f = keyboard(pid, tx, [1, 39]);
            let plan = review(&mut f.link, 1, Some(3)).unwrap().unwrap();
            plan.commit(&mut f.link, |_| Ok(())).unwrap();
            let same = review(&mut f.link, 1, Some(3)).unwrap().unwrap();
            assert!(plan.same_scope(&same));
            same.commit(&mut f.link, |_| Ok(())).unwrap();
            assert_eq!(&*f.writes.borrow(), &[0x13]);
        }
        assert!(model(0x02c3).is_none());
    }

    #[test]
    fn refuses_stale_or_ambiguous_state_and_checks_guard_before_each_write() {
        let mut f = keyboard(0x028d, 0, [2, 36]);
        assert!(review(&mut f.link, 2, None).unwrap().is_none());
        assert!(review(&mut f.link, 2, Some(8)).is_err());
        assert!(review(&mut f.link, 0, Some(1)).is_err());
        let plan = review(&mut f.link, 2, Some(0)).unwrap().unwrap();
        f.state.borrow_mut().table[3][3] += 1;
        assert!(plan.commit(&mut f.link, |_| Ok(())).is_err());
        f.state.borrow_mut().table[3][2] = 2;
        assert!(review(&mut f.link, 2, Some(0)).is_err());
        assert!(f.writes.borrow().is_empty());

        *f.state.borrow_mut() = plan.before.clone();
        let result = plan.commit(&mut f.link, |_| {
            ensure!(f.writes.borrow().is_empty(), "Slot identity changed");
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(&*f.writes.borrow(), &[0x12]);
    }
}
