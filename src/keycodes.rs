//! Native key numbers for HID keyboard and consumer usages on each desktop.

// Consumer usage -> [Windows virtual key, Linux evdev, macOS NX_KEYTYPE].
// No application launch or arbitrary consumer usage is accepted.
pub(crate) fn media_code(usage: u16) -> Option<u16> {
    let codes = match usage {
        0xe2 => [0xad, 113, 7],            // mute
        0xe9 => [0xaf, 115, 0],            // volume up
        0xea => [0xae, 114, 1],            // volume down
        0xcd => [0xb3, 164, 16],           // play / pause
        0xb5 => [0xb0, 163, 17],           // next
        0xb6 => [0xb1, 165, 18],           // previous
        0xb7 => [0xb2, 166, UNAVAILABLE],  // stop
        0x224 => [0xa6, 158, UNAVAILABLE], // browser back
        0x225 => [0xa7, 159, UNAVAILABLE], // browser forward
        _ => return None,
    };
    let key = codes[platform()];
    (key != UNAVAILABLE).then_some(key)
}

fn platform() -> usize {
    if cfg!(windows) {
        0
    } else if cfg!(target_os = "linux") {
        1
    } else {
        2
    }
}

pub(crate) fn code(usage: u8) -> Option<u16> {
    let key = codes(usage)[platform()];
    (key != UNAVAILABLE).then_some(key)
}

// HID keyboard page 0x07 -> [Windows set 1, Linux evdev, macOS virtual key].
// Do not alias Non-US # to backslash. They could otherwise release each
// other when held together. Power and non-keyboard usages are excluded.
pub(crate) const UNAVAILABLE: u16 = u16::MAX;
pub(crate) fn codes(usage: u8) -> [u16; 3] {
    match usage {
        0x04 => [0x1e, 30, 0x00],           // A
        0x05 => [0x30, 48, 0x0b],           // B
        0x06 => [0x2e, 46, 0x08],           // C
        0x07 => [0x20, 32, 0x02],           // D
        0x08 => [0x12, 18, 0x0e],           // E
        0x09 => [0x21, 33, 0x03],           // F
        0x0a => [0x22, 34, 0x05],           // G
        0x0b => [0x23, 35, 0x04],           // H
        0x0c => [0x17, 23, 0x22],           // I
        0x0d => [0x24, 36, 0x26],           // J
        0x0e => [0x25, 37, 0x28],           // K
        0x0f => [0x26, 38, 0x25],           // L
        0x10 => [0x32, 50, 0x2e],           // M
        0x11 => [0x31, 49, 0x2d],           // N
        0x12 => [0x18, 24, 0x1f],           // O
        0x13 => [0x19, 25, 0x23],           // P
        0x14 => [0x10, 16, 0x0c],           // Q
        0x15 => [0x13, 19, 0x0f],           // R
        0x16 => [0x1f, 31, 0x01],           // S
        0x17 => [0x14, 20, 0x11],           // T
        0x18 => [0x16, 22, 0x20],           // U
        0x19 => [0x2f, 47, 0x09],           // V
        0x1a => [0x11, 17, 0x0d],           // W
        0x1b => [0x2d, 45, 0x07],           // X
        0x1c => [0x15, 21, 0x10],           // Y
        0x1d => [0x2c, 44, 0x06],           // Z
        0x1e => [0x02, 2, 0x12],            // 1
        0x1f => [0x03, 3, 0x13],            // 2
        0x20 => [0x04, 4, 0x14],            // 3
        0x21 => [0x05, 5, 0x15],            // 4
        0x22 => [0x06, 6, 0x17],            // 5
        0x23 => [0x07, 7, 0x16],            // 6
        0x24 => [0x08, 8, 0x1a],            // 7
        0x25 => [0x09, 9, 0x1c],            // 8
        0x26 => [0x0a, 10, 0x19],           // 9
        0x27 => [0x0b, 11, 0x1d],           // 0
        0x28 => [0x1c, 28, 0x24],           // Enter
        0x29 => [0x01, 1, 0x35],            // Escape
        0x2a => [0x0e, 14, 0x33],           // Backspace
        0x2b => [0x0f, 15, 0x30],           // Tab
        0x2c => [0x39, 57, 0x31],           // Space
        0x2d => [0x0c, 12, 0x1b],           // -
        0x2e => [0x0d, 13, 0x18],           // =
        0x2f => [0x1a, 26, 0x21],           // [
        0x30 => [0x1b, 27, 0x1e],           // ]
        0x31 => [0x2b, 43, 0x2a],           // \\
        0x33 => [0x27, 39, 0x29],           // ;
        0x34 => [0x28, 40, 0x27],           // '
        0x35 => [0x29, 41, 0x32],           // `
        0x36 => [0x33, 51, 0x2b],           // ,
        0x37 => [0x34, 52, 0x2f],           // .
        0x38 => [0x35, 53, 0x2c],           // /
        0x39 => [0x3a, 58, 0x39],           // Caps Lock
        0x3a => [0x3b, 59, 0x7a],           // F1
        0x3b => [0x3c, 60, 0x78],           // F2
        0x3c => [0x3d, 61, 0x63],           // F3
        0x3d => [0x3e, 62, 0x76],           // F4
        0x3e => [0x3f, 63, 0x60],           // F5
        0x3f => [0x40, 64, 0x61],           // F6
        0x40 => [0x41, 65, 0x62],           // F7
        0x41 => [0x42, 66, 0x64],           // F8
        0x42 => [0x43, 67, 0x65],           // F9
        0x43 => [0x44, 68, 0x6d],           // F10
        0x44 => [0x57, 87, 0x67],           // F11
        0x45 => [0x58, 88, 0x6f],           // F12
        0x46 => [0xe037, 99, UNAVAILABLE],  // Print Screen
        0x47 => [0x46, 70, UNAVAILABLE],    // Scroll Lock
        0x48 => [0x45, 119, UNAVAILABLE],   // Pause
        0x49 => [0xe052, 110, 0x72],        // Insert
        0x4a => [0xe047, 102, 0x73],        // Home
        0x4b => [0xe049, 104, 0x74],        // Page Up
        0x4c => [0xe053, 111, 0x75],        // Delete
        0x4d => [0xe04f, 107, 0x77],        // End
        0x4e => [0xe051, 109, 0x79],        // Page Down
        0x4f => [0xe04d, 106, 0x7c],        // Right
        0x50 => [0xe04b, 105, 0x7b],        // Left
        0x51 => [0xe050, 108, 0x7d],        // Down
        0x52 => [0xe048, 103, 0x7e],        // Up
        0x53 => [0xe045, 69, 0x47],         // Num Lock
        0x54 => [0xe035, 98, 0x4b],         // Pad /
        0x55 => [0x37, 55, 0x43],           // Pad *
        0x56 => [0x4a, 74, 0x4e],           // Pad -
        0x57 => [0x4e, 78, 0x45],           // Pad +
        0x58 => [0xe01c, 96, 0x4c],         // Pad Enter
        0x59 => [0x4f, 79, 0x53],           // Pad 1
        0x5a => [0x50, 80, 0x54],           // Pad 2
        0x5b => [0x51, 81, 0x55],           // Pad 3
        0x5c => [0x4b, 75, 0x56],           // Pad 4
        0x5d => [0x4c, 76, 0x57],           // Pad 5
        0x5e => [0x4d, 77, 0x58],           // Pad 6
        0x5f => [0x47, 71, 0x59],           // Pad 7
        0x60 => [0x48, 72, 0x5b],           // Pad 8
        0x61 => [0x49, 73, 0x5c],           // Pad 9
        0x62 => [0x52, 82, 0x52],           // Pad 0
        0x63 => [0x53, 83, 0x41],           // Pad .
        0x64 => [0x56, 86, 0x0a],           // Non-US \\
        0x65 => [0xe05d, 127, UNAVAILABLE], // Menu
        0x67 => [0x59, 117, 0x51],          // Pad =
        0x68 => [0x64, 183, 0x69],          // F13
        0x69 => [0x65, 184, 0x6b],          // F14
        0x6a => [0x66, 185, 0x71],          // F15
        0x6b => [0x67, 186, 0x6a],          // F16
        0x6c => [0x68, 187, 0x40],          // F17
        0x6d => [0x69, 188, 0x4f],          // F18
        0x6e => [0x6a, 189, 0x50],          // F19
        0x6f => [0x6b, 190, 0x5a],          // F20
        0x70 => [0x6c, 191, UNAVAILABLE],   // F21
        0x71 => [0x6d, 192, UNAVAILABLE],   // F22
        0x72 => [0x6e, 193, UNAVAILABLE],   // F23
        0x73 => [0x76, 194, UNAVAILABLE],   // F24
        0xe0 => [0x1d, 29, 0x3b],           // Ctrl
        0xe1 => [0x2a, 42, 0x38],           // Shift
        0xe2 => [0x38, 56, 0x3a],           // Alt
        0xe3 => [0xe05b, 125, 0x37],        // Super
        0xe4 => [0xe01d, 97, 0x3e],         // Right Ctrl
        0xe5 => [0x36, 54, 0x3c],           // Right Shift
        0xe6 => [0xe038, 100, 0x3d],        // Right Alt
        0xe7 => [0xe05c, 126, 0x36],        // Right Super
        _ => [UNAVAILABLE; 3],
    }
}
