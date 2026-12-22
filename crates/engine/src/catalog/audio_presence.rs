//! A USB receiver may stay enumerated while its headset is asleep.
//! Only a validated link-status reply can declare a headset offline.
//! A timeout or malformed response must not rearm a saved setting.
use super::{PRODUCTS, audio, nxp, sound};
use anyhow::{Context, Result, bail};

type Probe = fn(u16) -> Result<bool>;

fn probe(pid: u16) -> Option<Probe> {
    if sound::has_receiver(pid) {
        Some(sound::online)
    } else if nxp::known(pid) {
        Some(nxp::online)
    } else if audio::modern_receiver(pid) {
        Some(audio::receiver_online)
    } else if audio::headset_receiver(pid) {
        Some(valkyrie)
    } else {
        None
    }
}

pub fn supported(pid: u16) -> bool {
    probe(pid).is_some()
}

pub fn online(pid: u16) -> Result<bool> {
    let check = probe(pid).context("No wireless headset status on this connection")?;
    check(pid)
}

fn valkyrie(pid: u16) -> Result<bool> {
    let mut link = PRODUCTS
        .get(&pid)
        .context("Unknown audio device")?
        .open_controls()?;
    match link.request(0x1f, 0, 0xb8, 1, &[])?.as_slice() {
        [0] => Ok(false),
        [1] => Ok(true),
        _ => bail!("Invalid headset connection status"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_probes_follow_the_transport_including_wireless_only_models() {
        for p in PRODUCTS.values() {
            if supported(p.pid) {
                assert!(matches!(p.family, "Audio" | "Earbuds"));
                assert!(!p.bluetooth && !p.controls.is_empty());
            }
            if p.family == "Audio" && p.variant == "Receiver" && !p.controls.is_empty() {
                assert!(supported(p.pid), "{:04X}", p.pid);
            }
        }
        for pid in [
            0x51a, 0x52c, 0x539, 0x555, 0x568, 0x574, 0x5b2, 0x101e, 0xa61,
        ] {
            assert!(supported(pid), "{pid:04X}");
        }
        for pid in [0x533, 0x53a, 0x567, 0x572, 0x5b3, 0xa4d, 0xd03, 0xffff] {
            assert!(!supported(pid), "{pid:04X}");
        }
    }
}
