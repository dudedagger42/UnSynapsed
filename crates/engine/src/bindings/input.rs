//! One-byte device functions. These identifiers are output commands only.
//! An output code cannot grant access to a switch, device or profile.
pub const SCROLL: &[(u16, &str)] = &[
    (2, "Next scroll stage"),
    (3, "Previous scroll stage"),
    (4, "Cycle scroll stages up"),
    (5, "Cycle scroll stages down"),
];

pub const SPECIAL: &[(u16, &str)] = &[
    (0x0982, "Sleep"),
    (0x1103, "Gaming mode"),
    (0x1104, "On-the-fly macro recording"),
    (0x1105, "Switch display"),
    (0x1108, "Keyboard brightness up"),
    (0x1109, "Keyboard brightness down"),
    (0x110b, "Low power mode"),
    (0x1120, "Mouse DPI up"),
    (0x1121, "Mouse DPI down"),
    (0x1122, "Mouse back"),
    (0x1123, "Mouse forward"),
    (0x1124, "Macro key"),
    (0x1170, "Actuation adjustment"),
    (0x1171, "Rapid Trigger adjustment"),
    (0x1175, "Snap Tap"),
    (0x11d8, "Mute microphone"),
];

pub const CONTROLLER: &[(u16, &str)] = &[
    (32, "A"),
    (33, "B"),
    (34, "X"),
    (35, "Y"),
    (36, "Left bumper"),
    (37, "Right bumper"),
    (38, "Left trigger"),
    (39, "Right trigger"),
    (40, "Left stick click"),
    (41, "Right stick click"),
    (44, "D-pad up"),
    (45, "D-pad down"),
    (46, "D-pad left"),
    (47, "D-pad right"),
    (52, "View"),
    (53, "Menu"),
    (128, "Left stick up"),
    (129, "Left stick down"),
    (130, "Left stick left"),
    (131, "Left stick right"),
    (132, "Right stick up"),
    (133, "Right stick down"),
    (134, "Right stick left"),
    (135, "Right stick right"),
    (55, "Left sensitivity clutch"),
    (56, "Right sensitivity clutch"),
    (58, "Sensitivity clutch"),
    (59, "Touchpad"),
    (16, "M1"),
    (17, "M2"),
    (18, "M3"),
    (19, "M4"),
    (20, "M5"),
    (21, "M6"),
];
pub fn controller_name(code: u16, playstation: bool) -> Option<&'static str> {
    if playstation {
        match code {
            32 => return Some("Cross"),
            33 => return Some("Circle"),
            34 => return Some("Square"),
            35 => return Some("Triangle"),
            36 => return Some("L1"),
            37 => return Some("R1"),
            38 => return Some("L2"),
            39 => return Some("R2"),
            40 => return Some("L3"),
            41 => return Some("R3"),
            52 => return Some("Create"),
            53 => return Some("Options"),
            _ => {}
        }
    } else if code == 59 {
        return None;
    }
    CONTROLLER
        .iter()
        .find_map(|&(id, name)| (code == id).then_some(name))
}
pub fn controller_id(key: &str) -> Option<u16> {
    let normalized;
    let key = if let Some(button) = key.strip_prefix("BUTTON_") {
        normalized = format!("{button}_BUTTON");
        normalized.as_str()
    } else {
        key
    };
    Some(match key {
        "M1_BUTTON" => 16,
        "M2_BUTTON" => 17,
        "M3_BUTTON" => 18,
        "M4_BUTTON" => 19,
        "M5_BUTTON" => 20,
        "M6_BUTTON" => 21,
        "A_BUTTON" | "CROSS_BUTTON" => 32,
        "B_BUTTON" | "CIRCLE_BUTTON" => 33,
        "X_BUTTON" | "SQUARE_BUTTON" => 34,
        "Y_BUTTON" | "TRIANGLE_BUTTON" => 35,
        "LEFT_BUMPER" => 36,
        "RIGHT_BUMPER" => 37,
        "LEFT_TRIGGER" => 38,
        "RIGHT_TRIGGER" => 39,
        "LEFT_JS_BUTTON" => 40,
        "RIGHT_JS_BUTTON" => 41,
        "DPAD_UP" => 44,
        "DPAD_DOWN" => 45,
        "DPAD_LEFT" => 46,
        "DPAD_RIGHT" => 47,
        "VIEW_BUTTON" | "CREATE_BUTTON" => 52,
        "MENU_BUTTON" | "OPTIONS_BUTTON" => 53,
        "LEFT_JS_UP" => 128,
        "LEFT_JS_DOWN" => 129,
        "LEFT_JS_LEFT" => 130,
        "LEFT_JS_RIGHT" => 131,
        "RIGHT_JS_UP" => 132,
        "RIGHT_JS_DOWN" => 133,
        "RIGHT_JS_LEFT" => 134,
        "RIGHT_JS_RIGHT" => 135,
        "LEFT_SENSITIVITY_CLUTCH" => 55,
        "RIGHT_SENSITIVITY_CLUTCH" => 56,
        "GLOBAL_SENSITIVITY_CLUTCH" => 58,
        "TOUCHPAD_BUTTON" => 59,
        _ => return None,
    })
}
