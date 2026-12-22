//! The cooling pad implements two independent short-press overrides.
//! Its ordinary driver mode also manages cooling. Never enter it or send
//! fan, power or lighting commands as part of a button assignment.
use crate::link::Link;
use anyhow::{Result, ensure};
use std::time::Instant;

pub const PID: u16 = 0x0f43;
const TX: u8 = 0;

pub fn supported(pid: u16) -> bool {
    pid == PID
        && super::PRODUCTS
            .get(&pid)
            .is_some_and(|p| p.model == PID && p.interface == Some(0) && !p.bluetooth)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Lighting,
    Fan,
}
impl Button {
    fn address(self) -> u8 {
        match self {
            Self::Lighting => 0x5c,
            Self::Fan => 0xd1,
        }
    }

    fn mapped(self, link: &mut Link) -> Result<bool> {
        ensure!(link.pid == PID, "Wrong cooling pad");
        let data = link.request(TX, 2, 0xa5, 2, &[self.address()])?;
        ensure!(
            matches!(data.as_slice(), [button, 0 | 1] if *button == self.address()),
            "Unexpected button mode for {self:?}"
        );
        Ok(data[1] != 0)
    }

    fn set(self, link: &mut Link, enabled: bool) -> Result<()> {
        ensure!(link.pid == PID, "Wrong cooling pad");
        link.request(TX, 2, 0x25, 2, &[self.address(), enabled.into()])?;
        link.confirm(|l| Ok(self.mapped(l)? == enabled), "Button mode")
    }
}

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Buttons {
    lighting: bool,
    fan: bool,
}
impl Buttons {
    pub fn add(&mut self, button: Button) {
        match button {
            Button::Lighting => self.lighting = true,
            Button::Fan => self.fan = true,
        }
    }
    pub fn iter(self) -> impl DoubleEndedIterator<Item = Button> {
        [
            self.lighting.then_some(Button::Lighting),
            self.fan.then_some(Button::Fan),
        ]
        .into_iter()
        .flatten()
    }
    pub fn verify(self, link: &mut Link) -> Result<()> {
        for button in self.iter() {
            ensure!(
                button.mapped(link)?,
                "The {button:?} button left software mode"
            );
        }
        Ok(())
    }

    /// Inspect all requested addresses before writing any of them. Record
    /// ownership before each SET, since even a timeout can change a button.
    pub fn enter(self, link: &mut Link, deadline: Instant, changed: &mut Self) -> Result<()> {
        ensure!(self.iter().next().is_some(), "Choose a button first");
        let mut missing = Self::default();
        for button in self.iter() {
            if !button.mapped(link)? {
                missing.add(button);
            }
        }
        for button in missing.iter() {
            ensure!(Instant::now() < deadline, "Button setup timed out");
            changed.add(button);
            button.set(link, true)?;
        }
        self.verify(link)
    }
    pub fn restore(&mut self, link: &mut Link) -> Result<()> {
        let mut errors = Vec::new();
        for button in std::mem::take(self).iter().rev() {
            if let Err(e) = button.mapped(link).and_then(|current| {
                if current {
                    button.set(link, false)
                } else {
                    Ok(())
                }
            }) {
                errors.push(format!("{button:?} button · {e:#}"));
            }
        }
        ensure!(errors.is_empty(), "{}", errors.join(". "));
        Ok(())
    }
}

pub(super) fn accepts_descriptor(desc: &[u8]) -> bool {
    super::reports::accepts_snapshot(desc, 5, |n| n == 15)
}

/// Report 5 also carries long holds, power-source changes and fan status.
/// Only the cycle event (03) has a short-press mapping. It has no break.
pub(super) fn decode(data: &[u8]) -> Option<Button> {
    if data.len() != 16 {
        return None;
    }
    match data {
        [5, 0x46, 1, 3, ..] => Some(Button::Fan),
        [5, 0x46, 2, 3, ..] => Some(Button::Lighting),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_short_presses_are_controls() {
        let mut desc = [
            5, 1, 9, 0, 0xa1, 1, 0x85, 5, 9, 3, 0x15, 0, 0x26, 255, 0, 0x75, 8, 0x95, 15, 0x81, 0,
            0xc0,
        ];
        assert!(accepts_descriptor(&desc));
        desc[7] = 4;
        assert!(!accepts_descriptor(&desc));
        let mut event = [0u8; 16];
        for (number, button) in [(1, Button::Fan), (2, Button::Lighting)] {
            event[..4].copy_from_slice(&[5, 0x46, number, 3]);
            assert_eq!(decode(&event), Some(button));
            assert_eq!(decode(&event[..4]), None);
            for hold in [0, 1, 2, 4] {
                event[3] = hold;
                assert_eq!(decode(&event), None);
            }
        }
        for status in [
            [5, 9, 2, 8],
            [5, 9, 3, 8],
            [5, 12, 1, 0],
            [5, 12, 0, 0],
            [4, 0x46, 1, 3],
            [5, 0x46, 3, 3],
        ] {
            event[..4].copy_from_slice(&status);
            assert_eq!(decode(&event), None);
        }
    }
}
