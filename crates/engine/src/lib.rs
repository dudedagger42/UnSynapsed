//! Device protocols, profiles, lighting and the simulator used by tests.
//! Nothing here depends on the interface, the importer or the device worker.

use unsynapsed_base::{
    activity, controls, daytime, foreground, keycodes, launcher, meter, pointer, programs, storage,
    wake,
};

/// True when tests hold the engine back from this computer's hardware.
pub const TEST_SUPPORT: bool = cfg!(any(test, feature = "test-support"));

pub mod bindings;
pub mod brightness;
pub mod catalog;
pub mod chroma;
pub mod device;
pub mod equalizer;
pub mod game_keys;
pub mod games;
pub mod hotkeys;
pub mod input_mode;
pub mod lighting;
pub mod link;
pub mod live_effects;
#[cfg(target_os = "macos")]
pub mod mac;
pub mod matching;
pub mod model;
pub mod pairing;
pub mod panels;
pub mod product;
pub mod report;
pub mod routes;
#[cfg(any(test, feature = "test-support"))]
// Some helpers only serve the tests inside this module.
#[cfg_attr(not(test), allow(dead_code, unused_imports))]
pub mod simulation;
pub mod studio;
pub mod tracking;
pub mod wheel;
