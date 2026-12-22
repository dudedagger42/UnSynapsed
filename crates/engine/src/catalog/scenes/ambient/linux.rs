use super::*;
use anyhow::Context;
use x11rb::{
    connection::Connection,
    protocol::{
        randr::ConnectionExt as _,
        xproto::{ConnectionExt as _, ImageFormat, ImageOrder},
    },
};

pub(super) fn color(area: Area) -> Result<Rgb> {
    ensure!(
        std::env::var_os("WAYLAND_DISPLAY").is_none(),
        "Ambient requires access to the display. Choose an X11 session to use this effect."
    );
    let display = std::env::var("DISPLAY").unwrap_or_default();
    ensure!(
        display.starts_with(':') || display.starts_with("unix:"),
        "Ambient requires a local display."
    );
    let (c, index) = x11rb::connect(None).context("Ambient requires a local X11 desktop.")?;
    let setup = c.setup();
    let root = &setup.roots[index];
    let view = root
        .allowed_depths
        .iter()
        .flat_map(|m| m.visuals.iter())
        .find(|v| v.visual_id == root.root_visual)
        .context("Cannot read the desktop colors")?;
    let masks = [view.red_mask, view.green_mask, view.blue_mask];
    ensure!(
        masks.iter().all(|m| *m != 0)
            && setup
                .pixmap_formats
                .iter()
                .any(|f| f.depth == root.root_depth && f.bits_per_pixel == 32),
        "This screen uses an unsupported pixel format."
    );
    let info = c.randr_get_monitors(root.root, true)?.reply()?;
    let monitor = info
        .monitors
        .iter()
        .find(|m| m.primary)
        .or_else(|| info.monitors.first())
        .context("No monitor connected")?;
    let [x, y, w, h] = area.rect(monitor.width.into(), monitor.height.into())?;
    let x = i32::from(monitor.x) + x as i32;
    let y = i32::from(monitor.y) + y as i32;
    ensure!(
        x >= 0
            && y >= 0
            && x + w as i32 <= root.width_in_pixels.into()
            && y + h as i32 <= root.height_in_pixels.into(),
        "Selected region outside the desktop"
    );
    // Only read evenly spaced scan lines inside the chosen region.
    let rows = h.min(24);
    let mut requests = Vec::new();
    for i in 0..rows {
        requests.push(c.get_image(
            ImageFormat::Z_PIXMAP,
            root.root,
            x.try_into()?,
            (y + ((2 * i + 1) * h / (rows * 2)) as i32).try_into()?,
            w as u16,
            1,
            u32::MAX,
        )?);
    }
    c.flush()?;
    let mut sample = Vec::with_capacity(rows as usize);
    for req in requests {
        let r = req.reply()?;
        ensure!(
            r.depth == root.root_depth && r.data.len() == w as usize * 4,
            "Display changed while sampling"
        );
        sample.push(mean(r.data.chunks_exact(4).map(|p| {
            let b = [p[0], p[1], p[2], p[3]];
            let value = if setup.image_byte_order == ImageOrder::LSB_FIRST {
                u32::from_le_bytes(b)
            } else {
                u32::from_be_bytes(b)
            };
            masks.map(|m| ((u64::from(value & m) * 255) / u64::from(m)) as u8)
        }))?);
    }
    mean(sample.into_iter())
}
