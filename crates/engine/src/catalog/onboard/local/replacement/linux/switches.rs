use super::super::{
    Sample, Signal, keypad,
    pad::{FIRST_DIRECTION, Native, Snapshot},
};
use super::{Event, KEY, MSC, REL, WHEEL, WHEEL_HI, device, read_events};
use anyhow::{Context, Result};
use std::{fs::File, os::fd::AsRawFd};

struct Source {
    interface: usize,
    file: File,
    frame: Snapshot,
}

fn position(pid: u16, code: u16) -> Option<u8> {
    let arrows = [105, 106, 103, 108];
    keypad::switches(pid)
        .iter()
        .position(|&(_, _, scan)| code == scan)
        .map(|i| i as u8)
        .or_else(|| {
            if keypad::side(pid) {
                return None;
            }
            arrows
                .iter()
                .position(|&k| k == code)
                .map(|i| FIRST_DIRECTION + i as u8)
        })
}

// Commit a frame at SYN_REPORT so that a diagonal is never emitted as
// two successive cardinals. The kernel sends repeats for held switches.
fn update(pid: u16, interface: usize, frame: &mut Snapshot, event: Event) -> Result<bool> {
    match (event.type_, event.code, event.value) {
        (0, 0, _) => return Ok(true),
        (0, 3, _) => anyhow::bail!("Linux dropped a keypad report. Start a fresh test."),
        (MSC, 4, _) | (17, _, _) | (20, _, _) => (),
        (KEY, code, 0..=2) => {
            let pos = match interface {
                0 | 1 => position(pid, code).context("Unexpected keypad switch")?,
                2 if code == 0x112 => keypad::CLICK,
                _ => anyhow::bail!("Unexpected keypad source"),
            };
            if event.value != 2 {
                frame.held &= !(1 << pos);
                frame.held |= (event.value as u32) << pos;
            }
        }
        (REL, WHEEL, delta) if interface == 2 => {
            frame.steps = frame
                .steps
                .checked_add(delta.try_into()?)
                .context("Oversized keypad scroll")?;
        }
        // Matching REL_WHEEL already contains the complete detent.
        (REL, WHEEL_HI, _) if interface == 2 => (),
        _ => anyhow::bail!("Unrecognized keypad report. Replacement stopped."),
    }
    Ok(false)
}

pub(in crate::catalog::onboard::local::replacement) struct Pad {
    pid: u16,
    board: Native,
    sources: Vec<Source>,
}
impl Pad {
    pub(in crate::catalog::onboard::local::replacement) fn open(
        pid: u16,
        plan: keypad::Plan,
    ) -> Result<Self> {
        let board = Native::open(plan)?;
        let sources = device::keypad_sources(pid, plan)?
            .into_iter()
            .map(|(interface, file)| Source {
                interface,
                file,
                frame: Snapshot::default(),
            })
            .collect();
        Ok(Self {
            pid,
            board,
            sources,
        })
    }

    pub(in crate::catalog::onboard::local::replacement) fn drain(
        &mut self,
        mut send: impl FnMut(Signal, Sample<'static>) -> Result<()>,
    ) -> Result<()> {
        for source in &mut self.sources {
            read_events(source.file.as_raw_fd(), |e| {
                if update(self.pid, source.interface, &mut source.frame, e)? {
                    self.board
                        .update(source.interface, source.frame, &mut send)?;
                    source.frame.steps = 0;
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_mouse_buttons_are_limited_to_the_number_pad() {
        for pid in [0x50, 0x53] {
            for code in 0..=110 {
                let len = if pid == 0x50 { 7 } else { 12 };
                let expected = (2..2 + len).contains(&code).then(|| (code - 2) as u8);
                assert_eq!(position(pid, code), expected);
            }
        }
    }

    #[test]
    fn keypad_axes_are_atomic_and_repeats_do_not_change_state() -> Result<()> {
        let mut frame = Snapshot::default();
        let event = |type_, code, value| Event {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_,
            code,
            value,
        };
        assert!(!update(0x22b, 0, &mut frame, event(KEY, 105, 1))?);
        assert!(!update(0x22b, 0, &mut frame, event(KEY, 103, 1))?);
        assert!(!update(0x22b, 0, &mut frame, event(KEY, 106, 2))?);
        assert!(update(0x22b, 0, &mut frame, event(0, 0, 0))?);
        assert_eq!(frame.held, 5 << FIRST_DIRECTION);
        assert!(update(0x22b, 1, &mut frame, event(KEY, 0x112, 1)).is_err());
        assert!(update(0x22b, 2, &mut frame, event(KEY, 105, 1)).is_err());
        assert!(update(0x22b, 0, &mut frame, event(KEY, 28, 1)).is_err());
        assert!(update(0x22b, 0, &mut frame, event(0, 3, 0)).is_err());
        assert!(!update(0x22b, 2, &mut frame, event(REL, WHEEL, -1))?);
        assert!(!update(0x22b, 2, &mut frame, event(REL, WHEEL_HI, -120))?);
        assert_eq!(frame.steps, -1);
        for (i, &(_, _, code)) in keypad::KEYS.iter().enumerate() {
            assert_eq!(position(0x22b, code), Some(i as u8));
        }
        Ok(())
    }
}
