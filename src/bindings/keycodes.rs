//! USB HID keyboard usages for the key names and PC scan codes found in
//! the device tables and in imported profiles.
use super::key_id;
use anyhow::{Context, Result, bail};

pub(crate) fn modifier(s: &str) -> Option<u8> {
    let name = s
        .strip_prefix("KEY_")
        .unwrap_or(s)
        .to_ascii_uppercase()
        .replace('_', "");
    Some(match name.as_str() {
        "CTRL" | "CONTROL" | "LEFTCTRL" | "LEFTCONTROL" => 0,
        "SHIFT" | "LEFTSHIFT" => 1,
        "ALT" | "LEFTALT" => 2,
        "WIN" | "WINDOWS" | "LEFTWIN" | "LEFTWINDOWS" | "LEFTGUI" | "GUI" => 3,
        "RIGHTCTRL" | "RIGHTCONTROL" => 4,
        "RIGHTSHIFT" => 5,
        "RIGHTALT" => 6,
        "RIGHTWIN" | "RIGHTWINDOWS" | "RIGHTGUI" => 7,
        _ => return None,
    })
}

pub(crate) fn keyboard_usage(input: &str) -> Result<u8> {
    let key = input.strip_prefix("KEY_").context("Missing key")?;
    let usage = match key {
        "ESC" => 41,
        "SPACEBAR" => 44,
        "HYPEN" | "HYPHEN" | "MINUS" => 45,
        "EQUAL" => 46,
        "OPEN_SQUARE_BRACKET" | "OPEN_BRACKET" => 47,
        "CLOSE_SQUARE_BRACKET" | "CLOSE_BRACKET" => 48,
        "BACKSLASH" => 49,
        "NON_US_POUND" => 50,
        "SEMICOLON" => 51,
        "APOSTROPHE" | "QUOTE" => 52,
        "TILDE" => 53,
        "COMMA" => 54,
        "PERIOD" => 55,
        "SLASH" => 56,
        "RIGHT_ARROW" => 79,
        "LEFT_ARROW" => 80,
        "DOWN_ARROW" => 81,
        "UP_ARROW" => 82,
        "NUMPAD_NUM_LOCK" => 83,
        "NUMPAD_SLASH" => 84,
        "NUMPAD_ASTERISK" => 85,
        "NUMPAD_DASH" => 86,
        "NUMPAD_PLUS" => 87,
        "NUMPAD_PERIOD" => 99,
        "NON_US_BACKSLASH" => 100,
        "APPLICATION" => 101,
        _ => key_id(&key.replace("NUMPAD_", "PAD ").replace('_', " "))
            .or_else(|| modifier(key).map(|id| 224 + id))
            .context("Unknown key")?,
    };
    Ok(usage)
}

// PC set 1 scan codes to USB HID keyboard usages. Extended keys must
// remain distinct from numpad keys and left-side modifiers.
pub(crate) fn scan(code: i64, extended: bool) -> Result<u8> {
    if extended || code & 0xff00 == 0xe000 {
        return Ok(match code & 255 {
            0x1c => 88,
            0x1d => 228,
            0x35 => 84,
            0x37 => 70,
            0x38 => 230,
            0x47 => 74,
            0x48 => 82,
            0x49 => 75,
            0x4b => 80,
            0x4d => 79,
            0x4f => 77,
            0x50 => 81,
            0x51 => 78,
            0x52 => 73,
            0x53 => 76,
            0x5b => 227,
            0x5c => 231,
            0x5d => 101,
            _ => bail!("Unsupported extended scan code {code}"),
        });
    }
    const USAGES: &[u8] = &[
        0, 41, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 45, 46, 42, 43, 20, 26, 8, 21, 23, 28, 24,
        12, 18, 19, 47, 48, 40, 224, 4, 22, 7, 9, 10, 11, 13, 14, 15, 51, 52, 53, 225, 49, 29, 27,
        6, 25, 5, 17, 16, 54, 55, 56, 229, 85, 226, 44, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67,
        83, 71, 95, 96, 97, 86, 92, 93, 94, 87, 89, 90, 91, 98, 99, 0, 0, 100, 68, 69,
    ];
    USAGES
        .get(code as usize)
        .copied()
        .filter(|x| *x != 0)
        .with_context(|| format!("Unsupported scan code {code}"))
}
