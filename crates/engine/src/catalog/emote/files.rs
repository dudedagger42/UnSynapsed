use super::*;
use crate::catalog::pictures;
use anyhow::{Context, bail};
use image::{
    Delay, ImageFormat, Rgba, RgbaImage,
    codecs::gif::{GifEncoder, Repeat},
};
use std::path::{Path, PathBuf};

fn pixels(image: &RgbaImage) -> Picture {
    let (w, h) = image.dimensions();
    let mut grid = [[[0; 3]; 8]; 8];
    // Centre non-square pictures. Composite transparency against unlit LEDs.
    let size = w.max(h) as f32;
    for (y, row) in grid.iter_mut().enumerate() {
        for (x, rgb) in row.iter_mut().enumerate() {
            let sample = |i: usize, n: u32| {
                let c = (i as f32 - 3.5) * size / 8. + n as f32 / 2.;
                (c >= 0. && c < n as f32).then_some(c as u32)
            };
            if let (Some(a), Some(b)) = (sample(x, w), sample(y, h)) {
                let [r, g, b, alpha] = image.get_pixel(a, b).0;
                *rgb = [r, g, b].map(|v| ((u16::from(v) * u16::from(alpha) + 127) / 255) as u8);
            }
        }
    }
    grid
}

impl Animation {
    pub fn open(path: &Path) -> Result<Self> {
        Self::decode(&pictures::open(path)?)
    }
    fn decode(raw: &[u8]) -> Result<Self> {
        let mut frames = vec![];
        pictures::decode(raw, MAX, 8 * 1024 * 1024, |image, delay| {
            let mut frame = Frame {
                pixels: pixels(image),
                ..Default::default()
            };
            if let Some(ms) = delay {
                frame.ms = ms.clamp(50, 10_000) as u16;
            }
            frames.push(frame);
        })?;
        let clip = Self {
            frames,
            brightness: 100,
        };
        clip.validate(PID)?;
        Ok(clip)
    }
    /// Export the drawing before physical brightness is applied.
    pub fn export(&self, folder: &Path) -> Result<PathBuf> {
        self.validate(PID)?;
        ensure!(
            crate::storage::local(folder) && folder.is_dir(),
            "Choose a local folder"
        );
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        let buffer = |frame: &Frame| {
            RgbaImage::from_fn(8, 8, |x, y| {
                let [r, g, b] = frame.pixels[y as usize][x as usize];
                Rgba([r, g, b, 255])
            })
        };
        let ext = if self.frames.len() == 1 {
            buffer(&self.frames[0]).write_to(&mut file, ImageFormat::Png)?;
            "png"
        } else {
            let mut encoder = GifEncoder::new(&mut file);
            encoder.set_repeat(Repeat::Infinite)?;
            for frame in &self.frames {
                let delay = Delay::from_numer_denom_ms(frame.ms.into(), 1);
                encoder.encode_frame(image::Frame::from_parts(buffer(frame), 0, 0, delay))?;
            }
            "gif"
        };
        file.as_file().sync_all()?;
        for i in 0..1000 {
            let suffix = if i == 0 {
                String::new()
            } else {
                format!(" ({i})")
            };
            let path = folder.join(format!("Emote{suffix}.{ext}"));
            match file.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => file = e.file,
                Err(e) => return Err(e.error).context("Could not save this emote"),
            }
        }
        bail!("Choose a different folder")
    }
}
