//! Store a bounded thumbnail, never an absolute path to the user's picture.
//! Decode only local images chosen in the game editor or saved thumbnails.
use super::*;
use anyhow::{Result, ensure};
use std::{
    fs,
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc,
    time::Instant,
};

type Digest = [u8; 32];
const MAX_INPUT: u64 = 16 * 1024 * 1024;
const W: u32 = 480;
const H: u32 = 272;
fn digest(bytes: &[u8]) -> Digest {
    let hash = ring::digest::digest(&ring::digest::SHA256, bytes);
    let mut d = [0; 32];
    d.copy_from_slice(hash.as_ref());
    d
}
fn path(dir: &Path, id: Digest) -> PathBuf {
    let key: String = id.into_iter().map(|b| format!("{b:02x}")).collect();
    dir.join("game-covers").join(format!("{key}.png"))
}
fn read(p: &Path, max: u64) -> Result<Vec<u8>> {
    ensure!(
        crate::ui::file_browser::local(p) && p.is_file(),
        "Choose a local PNG or JPEG."
    );
    let mut bytes = Vec::new();
    fs::File::open(p)?.take(max + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= max,
        "Choose a smaller image (up to 16 MB)."
    );
    Ok(bytes)
}
fn decode(bytes: &[u8]) -> Result<image::DynamicImage> {
    use image::ImageFormat;
    let format = image::guess_format(bytes)?;
    ensure!(
        matches!(format, ImageFormat::Jpeg | ImageFormat::Png),
        "Choose a PNG or JPEG."
    );
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader.decode()?)
}
fn thumbnail(p: &Path) -> Result<Vec<u8>> {
    let input = decode(&read(p, MAX_INPUT)?)?;
    ensure!(input.width() > 0 && input.height() > 0, "Empty image");
    // Crop before resizing to avoid allocating an enormous intermediate
    // surface on extreme aspect ratios.
    let (w, h) = (input.width(), input.height());
    let (cw, ch) = ((h * W / H).clamp(1, w), (w * H / W).clamp(1, h));
    let thumb = input
        .crop_imm((w - cw) / 2, (h - ch) / 2, cw, ch)
        .resize_exact(W, H, image::imageops::FilterType::Triangle)
        .into_rgba8();
    let mut data = Cursor::new(Vec::new());
    thumb.write_to(&mut data, image::ImageFormat::Png)?;
    Ok(data.into_inner())
}
fn store(dir: &Path, bytes: &[u8]) -> Result<Digest> {
    let id = digest(bytes);
    let destination = path(dir, id);
    let folder = dir.join("game-covers");
    fs::create_dir_all(&folder)?;
    let mut f = tempfile::NamedTempFile::new_in(folder)?;
    f.write_all(bytes)?;
    f.as_file().sync_all()?;
    if let Err(e) = f.persist_noclobber(&destination) {
        ensure!(
            e.error.kind() == std::io::ErrorKind::AlreadyExists
                && read(&destination, 1024 * 1024)? == bytes,
            "Could not save game cover. {}",
            e.error
        );
    }
    Ok(id)
}
fn texture(ctx: &Context, data: &[u8]) -> Result<TextureHandle> {
    let image = decode(data)?;
    ensure!(
        image.width() == W && image.height() == H,
        "Invalid game cover."
    );
    Ok(ctx.load_texture(
        "game cover",
        ColorImage::from_rgba_unmultiplied([W as usize, H as usize], image.to_rgba8().as_raw()),
        TextureOptions::LINEAR,
    ))
}
fn load(ctx: &Context, id: Digest) -> Result<TextureHandle> {
    let data = read(&path(&crate::storage::directory()?, id), 1024 * 1024)?;
    ensure!(digest(&data) == id, "Cover data changed.");
    texture(ctx, &data)
}
#[derive(Default)]
pub(in crate::ui) struct Cache(BTreeMap<Digest, (Option<TextureHandle>, Instant)>);
impl Cache {
    pub(super) fn get(&mut self, ctx: &Context, id: Digest) -> Option<TextureId> {
        if self.0.len() >= 64 && !self.0.contains_key(&id) {
            self.0.clear();
        }
        self.0
            .entry(id)
            .and_modify(|(_, drawn)| *drawn = Instant::now())
            .or_insert_with(|| (load(ctx, id).ok(), Instant::now()))
            .0
            .as_ref()
            .map(TextureHandle::id)
    }
    /// Frees covers no page needs. A cover that failed to load is remembered,
    /// so its file isn't read again on every frame.
    pub(in crate::ui) fn release(
        &mut self,
        shown_since: Option<Instant>,
        now: Instant,
        next: &mut Option<Duration>,
    ) {
        self.0.retain(|_, (cover, drawn)| {
            cover.is_none() || !photos::expired(*drawn, shown_since, now, next)
        });
    }
}
#[derive(Default)]
pub(super) struct Draft {
    pending: Option<mpsc::Receiver<Result<Vec<u8>>>>,
    ready: Option<(Vec<u8>, TextureHandle)>,
}
impl Draft {
    pub(super) fn choose(&mut self, ctx: &Context, p: PathBuf) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let _ = tx.send(thumbnail(&p));
            ctx.request_repaint();
        });
    }
    pub(super) fn poll(&mut self, ctx: &Context) -> Result<()> {
        if let Some(rx) = &self.pending {
            let bytes = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(anyhow::anyhow!("Could not load the image"))
                }
                Ok(data) => data,
            };
            self.pending = None;
            let data = bytes?;
            let tex = texture(ctx, &data)?;
            self.ready = Some((data, tex));
        }
        Ok(())
    }
    pub(super) fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub(super) fn preview(&self) -> Option<TextureId> {
        self.ready.as_ref().map(|t| t.1.id())
    }
    pub(super) fn save(&self, rule: &mut Game) -> Result<()> {
        ensure!(!self.pending(), "Wait for the cover to load.");
        if let Some((data, _)) = &self.ready {
            rule.cover = Some(store(&crate::storage::directory()?, data)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_cover_is_bounded_reusable_and_does_not_replace_changed_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path();
        let input = dir.join("art.png");
        image::RgbImage::new(517, 3).save(&input)?;
        let bytes = thumbnail(&input)?;
        let thumb = decode(&bytes)?;
        assert_eq!((thumb.width(), thumb.height()), (W, H));
        let id = store(dir, &bytes)?;
        assert_eq!(store(dir, &bytes)?, id);
        fs::write(path(dir, id), b"unrelated")?;
        assert!(store(dir, &bytes).is_err());
        assert_eq!(fs::read(path(dir, id))?, b"unrelated");
        Ok(())
    }
}
