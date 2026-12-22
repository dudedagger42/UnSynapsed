//! Wi-Fi lights use catalog product IDs without a USB endpoint.

/// The Aether Light Strip, the only light with a configurable LED chain.
pub(crate) const STRIP: u16 = 0x310;

pub(crate) fn supported(pid: u16) -> bool {
    matches!(pid, 0x30c..=0x310 | 0x316 | 0x317)
}
