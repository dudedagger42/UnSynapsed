//! Volatile, opt-in screen color sampling. Only the live effect picker can
//! construct an Area. No screen images are saved, sent or returned to the UI.
use crate::studio::{Program, Rgb, quick::Area};
use anyhow::{Result, ensure};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
use linux::color as sample;
#[cfg(target_os = "macos")]
use mac::color as sample;
#[cfg(windows)]
use windows::color as sample;

#[derive(Default)]
pub(super) struct Ambient {
    sampled: Option<Instant>,
}
impl Ambient {
    pub(super) fn refresh(&mut self, p: &mut Program) -> Result<()> {
        let Program::Layers(t) = p else { return Ok(()) };
        if self
            .sampled
            .is_some_and(|s| s.elapsed() < Duration::from_millis(150))
        {
            return Ok(());
        }
        let mut colors = BTreeMap::new();
        for l in t.layers.iter_mut().filter(|l| l.enabled()) {
            if let Some(a) = l.quick.and_then(|q| q.screen) {
                if let std::collections::btree_map::Entry::Vacant(e) = colors.entry(a) {
                    e.insert(sample(a)?);
                }
                for value in l.stops.values_mut() {
                    *value = colors[&a];
                }
            }
        }
        self.sampled = Some(Instant::now());
        Ok(())
    }
}
fn mean(it: impl Iterator<Item = Rgb>) -> Result<Rgb> {
    let mut sums = [0u64; 3];
    let mut n = 0;
    for pixel in it {
        for (i, v) in pixel.into_iter().enumerate() {
            sums[i] += u64::from(v)
        }
        n += 1;
    }
    ensure!(n > 0, "Could not read the selected screen region.");
    Ok(sums.map(|v| ((v + n / 2) / n) as u8))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn three_channels_are_averaged_separately() {
        assert!(mean(std::iter::empty()).is_err());
        assert_eq!(
            mean([[10, 20, 30], [20, 40, 50]].into_iter()).unwrap(),
            [15, 30, 40]
        );
    }
}
