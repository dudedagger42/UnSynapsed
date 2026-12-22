//! Timing names shown to the user have two different wire encodings.
//! Each report contains make debounce, make mask, break debounce and break
//! mask in milliseconds. Only the optical pair has a saved timing command.
use super::{Control, Link, Value};
use anyhow::{Context, Result, bail, ensure};

#[derive(Clone, Copy)]
pub(super) struct Timings {
    tx: u8,
    saved: bool,
}
impl Timings {
    pub(super) fn for_pid(pid: u16) -> Option<Self> {
        let (tx, saved) = match pid {
            0x26b | 0x26c => (0x1f, true),
            0x2cc | 0x2d4 | 0x2d7 | 0x2e3 => (0x1f, false),
            0x2c9 | 0x2d2 | 0x2d5 => (0x9f, false),
            _ => return None,
        };
        Some(Self { tx, saved })
    }
    fn bytes(self, gaming: bool) -> [u8; 4] {
        // The mechanical keyboards label debounceMode 0 (ULTRA) Typing
        // and 1 (SAFE) Gaming. The optical pair uses keySwitchMode.
        match (self.saved, gaming) {
            (true, true) => [0; 4],
            (false, false) => [1, 20, 25, 40],
            _ => [0, 20, 0, 40],
        }
    }
    fn read(self, l: &mut Link) -> Result<Value> {
        let actual = l.request(self.tx, 2, 0x82, 4, &[])?;
        for gaming in [false, true] {
            if actual == self.bytes(gaming) {
                return Ok(Value::SwitchOptimization(gaming));
            }
        }
        bail!("Unknown switch timing. Leave this setting unchanged.")
    }
}
fn route(l: &Link) -> Result<Timings> {
    Timings::for_pid(l.pid).context("This connection does not expose switch timing")
}
pub(super) fn read(l: &mut Link) -> Result<Value> {
    route(l)?.read(l)
}
pub(super) fn write(l: &mut Link, slot: u8, gaming: bool) -> Result<()> {
    let route = route(l)?;
    let data = route.bytes(gaming);
    l.request(route.tx, 2, 2, 4, &data)?;
    if route.saved {
        ensure!(
            route.read(l)? == Value::SwitchOptimization(gaming),
            "Keyswitch timing unchanged. Storage was skipped"
        );
        ensure!(
            Control::SwitchOptimization.edit_slot(l)? == slot,
            "Profile changed. Timing was not stored"
        );
        let [a, b, c, d] = data;
        l.request(route.tx, 2, 0x15, 5, &[slot, a, b, c, d])
            .context("Live timing changed. Saving the timing failed")?;
    }
    Ok(())
}
