//! Device artwork embedded from `assets/devices`, in its own crate so that a
//! change to the interface does not compile 75 MB of pictures again. The files
//! are described in `assets/devices/README.md`. Decoding stays in the interface.
//!
//! These are statics, not constants, so that users share one copy.

/// Product images by model.
pub static PRODUCTS: &[u8] = include_bytes!("../../../assets/devices/products.art");
/// Full-size Customize illustrations and plate layers.
pub static TOP: &[u8] = include_bytes!("../../../assets/devices/top.art");
/// Keyboard and keypad images.
pub static BOARDS: &[u8] = include_bytes!("../../../assets/devices/boards.art");
/// Side views.
pub static SIDES: &[u8] = include_bytes!("../../../assets/devices/sides.art");
/// Mouse mat calibration images.
pub static SURFACES: &[u8] = include_bytes!("../../../assets/devices/surfaces.art");
/// Hardware shortcut diagrams.
pub static GUIDES: &[u8] = include_bytes!("../../../assets/devices/guides.art");
/// Device layers and thumbnails.
pub static SKIN: &[u8] = include_bytes!("../../../assets/devices/UnSynapsed.skin");
/// Keyboard and keypad outlines.
pub static KEYS: &[u8] = include_bytes!("../../../assets/devices/keys.json");
/// Image placement and callouts.
pub static DIAGRAMS: &[u8] = include_bytes!("../../../assets/devices/diagrams.json");
/// Controller paddle and shoulder button outlines.
pub static PADDLES: &[u8] = include_bytes!("../../../assets/devices/paddles.json");
/// Clickable regions of the side views.
pub static SIDE_OUTLINES: &[u8] = include_bytes!("../../../assets/devices/sides.json");
/// Controller button and stick positions.
pub static CONTROLLER: &[u8] = include_bytes!("../../../assets/devices/controller.json");
/// Display banner strips.
pub static BANNERS: &[u8] = include_bytes!("../../../assets/devices/oled/banners.art");
/// Screen saver previews.
pub static SAVER_1: &[u8] = include_bytes!("../../../assets/devices/oled/saver-1.gif");
pub static SAVER_2: &[u8] = include_bytes!("../../../assets/devices/oled/saver-2.gif");
pub static SAVER_3: &[u8] = include_bytes!("../../../assets/devices/oled/saver-3.gif");
