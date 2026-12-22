//! Conventional mouse events for local profiles. These private codes
//! never go to a USB device or the OS. They occupy a range outside the
//! keyboard usages accepted by the game rules.
use crate::product::Input;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Button {
    Right = 0xc0,
    Middle,
    Back,
    Forward,
    Up,
    Down,
    LeftTilt,
    RightTilt,
}
impl Button {
    pub(crate) fn from_code(value: u16) -> Option<Self> {
        Some(match value {
            2 => Self::Right,
            3 => Self::Middle,
            4 => Self::Back,
            5 => Self::Forward,
            9 => Self::Up,
            10 => Self::Down,
            104 => Self::LeftTilt,
            105 => Self::RightTilt,
            _ => return None,
        })
    }
    pub(crate) fn from_input(b: &Input) -> Option<Self> {
        Some(match b.input.as_str() {
            "RightClick" => Self::Right,
            "ScrollButton" => Self::Middle,
            "Button4" => Self::Back,
            "Button5" => Self::Forward,
            "ScrollUp" => Self::Up,
            "ScrollDown" => Self::Down,
            "RepeatScrollLeft" | "ScrollLeft" => Self::LeftTilt,
            "RepeatScrollRight" | "ScrollRight" => Self::RightTilt,
            _ => return None,
        })
    }
    pub fn source(u: u8) -> bool {
        (Self::Right as u8..=Self::RightTilt as u8).contains(&u)
    }
    pub fn pulse(u: u8) -> bool {
        (Self::Up as u8..=Self::RightTilt as u8).contains(&u)
    }
    #[cfg(target_os = "linux")]
    pub fn x_button(u: u8) -> Option<u8> {
        [3, 2, 8, 9, 4, 5, 6, 7]
            .get(usize::from(u.checked_sub(Self::Right as u8)?))
            .copied()
    }
}
