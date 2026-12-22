//! Shared bounded input for pixel displays. Consume one composited frame at
//! a time so compressed GIFs cannot allocate a whole movie at source size.
use anyhow::{Result, bail, ensure};
use image::{AnimationDecoder, ImageDecoder, ImageFormat, RgbaImage, codecs::gif::GifDecoder};
use std::{
    fs,
    io::{Cursor, Read},
    path::Path,
};

const MAX_FILE: u64 = 4 * 1024 * 1024;
pub(super) fn open(path: &Path) -> Result<Vec<u8>> {
    ensure!(
        crate::storage::local(path),
        "Select a file on a local drive"
    );
    let f = fs::File::open(path)?;
    let meta = f.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_FILE,
        "Choose an image up to 4 MiB"
    );
    let mut bytes = Vec::new();
    f.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}
pub(super) fn decode(
    raw: &[u8],
    frames: usize,
    pixels: usize,
    mut accept: impl FnMut(&RgbaImage, Option<u32>),
) -> Result<()> {
    ensure!(raw.len() as u64 <= MAX_FILE, "The picture is too large");
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(16 * 1024 * 1024);
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    match image::guess_format(raw)? {
        image_type @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp) => {
            let mut reader = image::ImageReader::with_format(Cursor::new(raw), image_type);
            reader.limits(limits);
            accept(&reader.decode()?.into_rgba8(), None);
        }
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(Cursor::new(raw))?;
            decoder.set_limits(limits)?;
            let (w, h) = decoder.dimensions();
            ensure!(w > 0 && h > 0, "Empty GIF");
            let mut seen = false;
            for (i, f) in decoder.into_frames().enumerate() {
                ensure!(
                    i < frames && (i + 1) * w as usize * h as usize <= pixels,
                    "Use a smaller GIF with up to {frames} frames"
                );
                let f = f?;
                let (n, d) = f.delay().numer_denom_ms();
                accept(f.buffer(), Some(n / d));
                seen = true;
            }
            ensure!(seen, "Empty GIF");
        }
        _ => bail!("Choose a PNG, JPEG, BMP or GIF"),
    }
    Ok(())
}
