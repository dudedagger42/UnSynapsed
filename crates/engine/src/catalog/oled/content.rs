//! OLED artwork uses two four-bit samples per byte, left pixel first.
//! The keyboard and desktop receiver use different luminance weights.
use super::{RECEIVER, supported};
use crate::catalog::pictures;
use anyhow::{Result, bail, ensure};
use image::{
    RgbaImage,
    imageops::{self, FilterType},
};
use ring::digest::{self, SHA256};
use std::{path::Path, sync::Arc};

pub const WIDTH: usize = 232;
pub const HEIGHT: usize = 64;
const MAX_FRAMES: usize = 150;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default)]
pub enum Kind {
    #[default]
    Animation,
    Image,
    Emote,
    Banner,
}
impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Animation => "Animation",
            Self::Image => "Image",
            Self::Emote => "Emote",
            Self::Banner => "Banner",
        }
    }
    pub fn count(self) -> u8 {
        match self {
            Self::Animation => 6,
            Self::Image => 10,
            _ => 1,
        }
    }
    pub fn active(self) -> u8 {
        match self {
            Self::Animation => 0,
            Self::Image => 1,
            Self::Emote => 4,
            Self::Banner => 2,
        }
    }
    pub(super) fn resource(self) -> u8 {
        match self {
            Self::Animation => 2,
            Self::Image => 9,
            Self::Emote => 1,
            Self::Banner => 6,
        }
    }
    pub fn animated(self) -> bool {
        matches!(self, Self::Animation | Self::Emote)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub kind: Kind,
    pub index: u8,
}
impl Slot {
    pub(super) fn check(self) -> Result<()> {
        ensure!(
            self.index < self.kind.count(),
            "Unknown {} slot",
            self.kind.label()
        );
        Ok(())
    }
    pub(super) fn key(self) -> [u8; 2] {
        [self.kind.resource(), self.index]
    }
    pub fn label(self) -> String {
        let name = self.kind.label();
        if self.kind.count() > 1 {
            format!("{name} {}", u16::from(self.index) + 1)
        } else {
            name.to_owned()
        }
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Banner {
    pub direction: u8,
    pub image: Option<u8>,
    pub bottom: bool,
}
impl Banner {
    pub fn rows(self) -> usize {
        if self.image.is_some() {
            HEIGHT - 20
        } else {
            HEIGHT
        }
    }
    pub fn valid(self, width: usize, height: usize) -> bool {
        let rows = self.rows();
        self.direction < 4
            && self.image.is_none_or(|n| n < 8)
            && if self.direction < 2 {
                height == rows
                    && (WIDTH..=4 * WIDTH).contains(&width)
                    && width.is_multiple_of(WIDTH)
            } else {
                width == WIDTH && (rows..=4 * rows).contains(&height) && height.is_multiple_of(rows)
            }
    }
}
fn banner_size(width: usize, height: usize) -> bool {
    [None, Some(0)].into_iter().any(|image| {
        [0, 2].into_iter().any(|direction| {
            Banner {
                direction,
                image,
                bottom: false,
            }
            .valid(width, height)
        })
    })
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    family: u16,
    pub interval: u16,
    pub width: usize,
    pub height: usize,
    pub(super) pixels: Arc<[u8]>,
}
fn device(pid: u16) -> u16 {
    if pid == RECEIVER { RECEIVER } else { 0x2b3 }
}

fn level([r, g, b, a]: [u8; 4], receiver: bool) -> u8 {
    let weights = if receiver {
        [2126, 7152, 722]
    } else {
        [2990, 5870, 1140]
    };
    let value = [r, g, b]
        .into_iter()
        .zip(weights)
        .map(|(v, w)| u32::from(v) * w)
        .sum::<u32>();
    ((value * u32::from(a)) / (255 * 10000 * 16)) as u8
}

impl Picture {
    pub fn open(pid: u16, kind: Kind, path: &Path) -> Result<Self> {
        Self::decode(pid, kind, &pictures::open(path)?)
    }
    pub(super) fn decode(pid: u16, kind: Kind, bytes: &[u8]) -> Result<Self> {
        let mut pixels = vec![];
        let mut total = 0u64;
        let mut frames = 0;
        let max = if kind.animated() { MAX_FRAMES } else { 1 };
        pictures::decode(bytes, max, 48 * 1024 * 1024, |source: &RgbaImage, delay| {
            total += u64::from(delay.unwrap_or(100));
            frames += 1;
            let exact;
            let pic = if source.dimensions() == (WIDTH as u32, HEIGHT as u32) {
                source
            } else {
                exact = imageops::resize(source, WIDTH as u32, HEIGHT as u32, FilterType::Triangle);
                &exact
            };
            let receiver = pid == RECEIVER;
            pixels.extend(pic.as_raw().chunks_exact(8).map(|p| {
                let left = level([p[0], p[1], p[2], p[3]], receiver);
                let right = level([p[4], p[5], p[6], p[7]], receiver);
                left | right << 4
            }));
        })?;
        ensure!(frames > 0, "No usable frames");
        let result = Self {
            family: device(pid),
            width: WIDTH,
            height: HEIGHT,
            interval: (total / frames).clamp(33, 1000) as u16,
            pixels: pixels.into(),
        };
        result.check(pid, kind)?;
        Ok(result)
    }
    pub fn banner(pid: u16, width: usize, levels: &[u8]) -> Result<Self> {
        let result = Self::line(pid, width, HEIGHT, levels)?;
        result.check(pid, Kind::Banner)?;
        Ok(result)
    }
    pub fn line(pid: u16, width: usize, height: usize, levels: &[u8]) -> Result<Self> {
        ensure!(
            supported(pid)
                && (banner_size(width, height)
                    || height == 20
                        && (WIDTH..=4 * WIDTH).contains(&width)
                        && width.is_multiple_of(WIDTH))
                && levels.len() == width * height,
            "Invalid banner size"
        );
        let pixels = levels
            .chunks_exact(2)
            .map(|p| p[0] >> 4 | (p[1] & 0xf0))
            .collect();
        let result = Self {
            family: device(pid),
            width,
            height,
            interval: 100,
            pixels,
        };
        Ok(result)
    }
    pub(super) fn check_title(&self, pid: u16, height: usize) -> Result<()> {
        ensure!(
            supported(pid)
                && self.family == device(pid)
                && matches!(height, 20 | HEIGHT)
                && self.height == height
                && (WIDTH..=4 * WIDTH).contains(&self.width)
                && self.width.is_multiple_of(WIDTH)
                && self.pixels.len() == height * self.width / 2,
            "Invalid track image"
        );
        Ok(())
    }
    pub fn frames(&self) -> usize {
        self.pixels.len() / (self.width * self.height / 2)
    }
    pub fn frame(&self, index: usize) -> impl Iterator<Item = u8> + '_ {
        let len = self.width * self.height / 2;
        let start = (index % self.frames()) * len;
        self.pixels[start..start + len]
            .iter()
            .flat_map(|b| [(b & 15) * 17, (b >> 4) * 17])
    }
    pub(super) fn check(&self, pid: u16, kind: Kind) -> Result<()> {
        ensure!(
            supported(pid) && self.family == device(pid),
            "Different OLED display"
        );
        ensure!(
            (self.width == WIDTH && self.height == HEIGHT)
                || (kind == Kind::Banner && banner_size(self.width, self.height)),
            "Incorrect screen dimensions"
        );
        ensure!(
            self.pixels
                .len()
                .is_multiple_of(self.width * self.height / 2)
                && (1..=MAX_FRAMES).contains(&self.frames()),
            "Invalid artwork length"
        );
        if kind.animated() {
            ensure!(
                (33..=1000).contains(&self.interval),
                "Set a frame interval between 33 and 1,000 ms"
            );
        } else if self.frames() != 1 {
            bail!("Choose a still picture");
        }
        Ok(())
    }
    pub(super) fn identifier(&self) -> [u8; 20] {
        // The device stores an opaque 20-byte printable resource identifier.
        let mut id = digest::Context::new(&SHA256);
        for n in [
            self.family,
            self.width as u16,
            self.height as u16,
            self.interval,
        ] {
            id.update(&n.to_be_bytes());
        }
        id.update(&self.pixels);
        let mut out = [0; 20];
        const HEX: &[u8] = b"0123456789abcdef";
        for (pair, b) in out.chunks_exact_mut(2).zip(id.finish().as_ref()) {
            pair[0] = HEX[(b >> 4) as usize];
            pair[1] = HEX[(b & 15) as usize];
        }
        out
    }
    pub(super) fn sum(&self) -> [u8; 4] {
        self.pixels
            .iter()
            .map(|&n| u32::from(n))
            .sum::<u32>()
            .to_be_bytes()
    }
}
