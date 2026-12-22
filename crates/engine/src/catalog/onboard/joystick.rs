//! Tartarus V2 Pro. The report switch is global, while the digital mapping
//! mode uses the fixed runtime profile 1. Neither stores individual directions.
use super::Link;
use anyhow::{Result, bail, ensure};

pub const PID: u16 = 0x02eb;
const TX: u8 = 0;
const PROFILE: u8 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct State {
    report: u8,
    mapping: u8,
}

pub fn read(l: &mut Link) -> Result<State> {
    ensure!(l.pid == PID, "Unsupported thumbstick interface");
    let report = l.request(TX, 2, 0xb8, 1, &[])?;
    let &[report @ 0..=1] = report.as_slice() else {
        bail!("Invalid thumbstick report mode");
    };
    let mapping = l.request(TX, 2, 0xb9, 2, &[PROFILE])?;
    let &[PROFILE, mapping @ 0..=2] = mapping.as_slice() else {
        bail!("Invalid thumbstick mapping mode or profile");
    };
    Ok(State { report, mapping })
}

impl State {
    pub fn mode(self) -> Option<u8> {
        (self.report == u8::from(self.mapping != 0)).then_some(self.mapping)
    }

    pub fn label(&self) -> &'static str {
        match (self.report, self.mapping) {
            (0, 0) => "Analog",
            (1, 1) => "4-way",
            (1, 2) => "8-way",
            _ => "Mixed",
        }
    }

    pub fn apply(&self, l: &mut Link, mode: u8) -> Result<Self> {
        ensure!(mode <= 2, "Unknown thumbstick mode");
        let target = Self {
            report: u8::from(mode != 0),
            mapping: mode,
        };
        ensure!(
            read(l)? == *self,
            "Thumbstick mode changed since review. Refresh and try again."
        );
        if let Err(error) = self.write(l, target) {
            // A timeout can happen after a successful SET. Only undo values
            // attributable to this change. Never blindly replay a write.
            let restored = read(l).and_then(|now| {
                ensure!(
                    (now.report == self.report || now.report == target.report)
                        && (now.mapping == self.mapping || now.mapping == target.mapping),
                    "Another controller changed the thumbstick mode"
                );
                now.write(l, *self)
            });
            match restored {
                Ok(()) => bail!("{error:#}. Previous thumbstick mode restored."),
                Err(reason) => bail!(
                    "{error:#}. Could not verify restoration of the previous thumbstick mode. {reason:#}"
                ),
            }
        }
        Ok(target)
    }

    fn write(&self, l: &mut Link, target: Self) -> Result<()> {
        let mut now = *self;
        if now.report != target.report {
            l.request(TX, 2, 0x38, 1, &[target.report])?;
            now = read(l)?;
            ensure!(
                now.report == target.report,
                "Thumbstick report mode did not change"
            );
            ensure!(
                now.mapping == self.mapping || now.mapping == target.mapping,
                "Thumbstick mapping changed during the write"
            );
        }
        if now.mapping != target.mapping {
            l.request(TX, 2, 0x39, 2, &[PROFILE, target.mapping])?;
            now = read(l)?;
        }
        ensure!(
            now == target,
            "Thumbstick mode did not match the requested setting"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Transport;
    use std::{cell::RefCell, rc::Rc};

    struct Keypad {
        state: State,
        writes: Rc<RefCell<Vec<u8>>>,
        fail_once: u8,
        reply: [u8; 90],
    }

    impl Transport for Keypad {
        fn send(&mut self, req: &[u8; 90]) -> Result<()> {
            assert_eq!((req[1], req[6]), (0, 2));
            self.reply = *req;
            match (req[7], &req[8..8 + usize::from(req[5])]) {
                (0xb8, [0]) => self.reply[8] = self.state.report,
                (0xb9, [1, 0]) => self.reply[9] = self.state.mapping,
                (0x38, [value]) => self.state.report = *value,
                (0x39, [1, value]) => self.state.mapping = *value,
                _ => panic!("Unexpected thumbstick command"),
            }
            if req[7] < 0x80 {
                self.writes.borrow_mut().push(req[7]);
            }
            self.reply[0] = 2;
            self.reply[88] = self.reply[2..88].iter().fold(0, |a, b| a ^ b);
            Ok(())
        }

        fn recv(&mut self) -> Result<[u8; 90]> {
            if self.fail_once == self.reply[7] {
                self.fail_once = 0;
                bail!("Lost reply");
            }
            Ok(self.reply)
        }
    }

    fn keypad(report: u8, mapping: u8, fail_once: u8) -> (Link, Rc<RefCell<Vec<u8>>>) {
        let writes = Rc::new(RefCell::new(Vec::new()));
        let io = Box::new(Keypad {
            state: State { report, mapping },
            writes: writes.clone(),
            fail_once,
            reply: [0; 90],
        });
        (Link { pid: PID, io }, writes)
    }

    #[test]
    fn switching_checks_the_snapshot_and_writes_only_changes() -> Result<()> {
        let (mut l, writes) = keypad(0, 0, 0);
        let analog = read(&mut l)?;
        assert_eq!(analog.label(), "Analog");
        assert!(analog.apply(&mut l, 3).is_err());
        let four = analog.apply(&mut l, 1)?;
        assert_eq!(four.label(), "4-way");
        assert!(analog.apply(&mut l, 2).is_err());
        let eight = four.apply(&mut l, 2)?;
        assert_eq!(eight.label(), "8-way");
        assert_eq!(eight.apply(&mut l, 2)?, eight);
        assert_eq!(eight.apply(&mut l, 0)?, analog);
        l.pid = 0x0244;
        assert!(analog.apply(&mut l, 1).is_err());
        assert_eq!(&*writes.borrow(), &[0x38, 0x39, 0x39, 0x38, 0x39]);
        Ok(())
    }

    #[test]
    fn both_commands_recover_from_a_lost_acknowledgment() -> Result<()> {
        for op in [0x38, 0x39] {
            let (mut l, writes) = keypad(0, 0, op);
            let before = read(&mut l)?;
            assert!(before.apply(&mut l, 2).is_err());
            assert_eq!(read(&mut l)?, before);
            assert_eq!(writes.borrow().len(), if op == 0x38 { 2 } else { 4 });
        }
        Ok(())
    }

    #[test]
    fn unrecognized_mode_bytes_never_trigger_a_repair() {
        for (report, mapping) in [(2, 0), (1, 3)] {
            let (mut link, writes) = keypad(report, mapping, 0);
            assert!(read(&mut link).is_err());
            assert!(writes.borrow().is_empty());
        }
    }
}
