//! The two Switchblade USB composites have a HID key stream and separate
//! vendor bulk displays. Neither path uses the 90-byte Chroma protocol.
use crate::product::{Input, Layout};
use anyhow::{Context, Result, ensure};
use base64::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::LazyLock;

#[cfg(test)]
mod tests;
mod usb;

pub const KEY: &str = "switchblade-screens";

/// Index 0 is the main panel. The keys are numbered as in Switchblade
/// SDK 2.0.2, left to right across the lower row, then the upper row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Target(u8);

impl Target {
    pub const PANEL: Self = Self(0);
    pub fn keys() -> impl Iterator<Item = Self> {
        (1..=10).map(Self)
    }
    pub fn index(self) -> usize {
        self.0 as usize
    }
    pub fn size(self) -> [usize; 2] {
        if self == Self::PANEL {
            [800, 480]
        } else {
            [115, 115]
        }
    }
    fn bytes(self) -> usize {
        let [w, h] = self.size();
        w * h * 2
    }
    pub fn label(self) -> String {
        if self == Self::PANEL {
            "Trackpad LCD".into()
        } else {
            format!("Key {}", self.0)
        }
    }
}

/// A profile stores the actual display raster. It never needs to reopen a
/// path from a profile, even after import on a different machine.
#[derive(Clone, PartialEq, Eq)]
pub struct Frame(Arc<[u8]>);

impl std::fmt::Debug for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RGB565 ({} bytes)", self.0.len())
    }
}
impl Serialize for Frame {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&BASE64_STANDARD.encode(&self.0))
    }
}
impl<'de> Deserialize<'de> for Frame {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let encoded = String::deserialize(d)?;
        if encoded.len() > Target::PANEL.bytes().div_ceil(3) * 4 {
            return Err(D::Error::custom("Oversized Switchblade frame"));
        }
        let data = BASE64_STANDARD.decode(encoded).map_err(D::Error::custom)?;
        Ok(Self(data.into()))
    }
}

impl Frame {
    pub fn open(target: Target, path: &std::path::Path) -> Result<Self> {
        let bytes = super::pictures::open(path)?;
        let mut image = None;
        super::pictures::decode(&bytes, 1, 1024 * 1024, |rgba, _| {
            image = Some(Self::render(target, rgba));
        })?;
        image.context("Empty image")
    }

    fn render(target: Target, rgba: &image::RgbaImage) -> Self {
        use image::imageops::{FilterType, resize};
        let [width, height] = target.size();
        let scale =
            (width as f64 / f64::from(rgba.width())).min(height as f64 / f64::from(rgba.height()));
        let w = (scale * f64::from(rgba.width())).round().max(1.) as u32;
        let h = (scale * f64::from(rgba.height())).round().max(1.) as u32;
        // Composite onto black before scaling so invisible RGB channels
        // cannot leave a fringe around transparent icons.
        let rgb = image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            let [r, g, b, a] = rgba.get_pixel(x, y).0;
            image::Rgb([r, g, b].map(|v| ((u16::from(v) * u16::from(a) + 127) / 255) as u8))
        });
        let fitted = resize(&rgb, w, h, FilterType::Triangle);
        let mut out = vec![0; target.bytes()];
        let (left, top) = ((width - w as usize) / 2, (height - h as usize) / 2);
        for (x, y, pixel) in fitted.enumerate_pixels() {
            let [r, g, b] = pixel.0.map(u16::from);
            let word = (r >> 3) << 11 | (g >> 2) << 5 | (b >> 3);
            let index = 2 * ((top + y as usize) * width + left + x as usize);
            out[index..index + 2].copy_from_slice(&word.to_le_bytes());
        }
        Self(out.into())
    }

    pub fn preview(&self) -> Vec<u8> {
        self.0
            .chunks_exact(2)
            .flat_map(|pair| {
                let rgb = u16::from_le_bytes([pair[0], pair[1]]);
                [
                    (rgb >> 11) * 255 / 31,
                    ((rgb >> 5) & 63) * 255 / 63,
                    (rgb & 31) * 255 / 31,
                ]
                .map(|v| v as u8)
            })
            .collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "[Option<Frame>; 11]")]
pub struct Screens([Option<Frame>; 11]);

impl TryFrom<[Option<Frame>; 11]> for Screens {
    type Error = anyhow::Error;
    fn try_from(frames: [Option<Frame>; 11]) -> Result<Self> {
        let screens = Self(frames);
        for (target, frame) in screens.iter() {
            ensure!(
                frame.0.len() == target.bytes(),
                "Wrong frame size for {}",
                target.label()
            );
        }
        Ok(screens)
    }
}

impl Screens {
    pub fn get(&self, target: Target) -> Option<&Frame> {
        self.0[target.index()].as_ref()
    }
    pub fn set(&mut self, target: Target, frame: Option<Frame>) -> Result<()> {
        ensure!(
            frame.as_ref().is_none_or(|f| f.0.len() == target.bytes()),
            "Image size changed"
        );
        self.0[target.index()] = frame;
        Ok(())
    }
    pub fn iter(&self) -> impl Iterator<Item = (Target, &Frame)> {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(i, frame)| Some((Target(i as u8), frame.as_ref()?)))
    }
    pub fn only(&self, target: Target) -> Self {
        let mut one = Self::default();
        one.0[target.index()] = self.get(target).cloned();
        one
    }
    pub fn blank(target: Target) -> Self {
        let mut one = Self::default();
        one.0[target.index()] = Some(Frame(vec![0; target.bytes()].into()));
        one
    }
    pub fn show(&self, unit: super::units::Unit) -> Result<usize> {
        ensure!(
            supported(unit.pid) && !unit.bluetooth && self.iter().next().is_some(),
            "Select a Switchblade image"
        );
        usb::send(unit, self)
    }
}

pub const fn supported(pid: u16) -> bool {
    matches!(pid, 0x0114 | 0x0116)
}

/// Report the two capabilities independently. Opening an OUT endpoint
/// checks access, but does not submit a transfer or change the display.
pub fn check(pid: u16) -> Result<()> {
    ensure!(supported(pid), "Unsupported Switchblade product");
    let unit = super::units::unique_usb(pid)?;
    let keys =
        super::units::Scope::Device(unit).run(|| super::onboard::local::check_switchblade(pid));
    let display = super::units::Scope::Device(unit).run(|| usb::open(unit).map(drop));
    for (path, result) in [
        ("Dynamic keys (HID 01)", &keys),
        ("Trackpad LCD and key icons (USB 03)", &display),
    ] {
        match result {
            Ok(()) => println!("{path}  Accessible"),
            Err(e) => println!("{path}  {e:#}"),
        }
    }
    ensure!(
        keys.is_ok() && display.is_ok(),
        "One or more Switchblade interfaces are unavailable"
    );
    Ok(())
}

pub(crate) static LAYOUT: LazyLock<Layout> = LazyLock::new(|| Layout {
    tabs: vec!["Customize".into()],
    buttons: (1..=10)
        .map(|key| Input {
            id: format!("SWITCHBLADE_{key}"),
            input: format!("DynamicKey{key}"),
            label: format!("Dynamic key {key}"),
            side: String::new(),
            enabled: true,
            view: "Switchblade".into(),
            x: None,
            y: None,
            w: None,
            h: None,
        })
        .collect(),
});
