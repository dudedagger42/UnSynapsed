//! What playback shows, without a device. Tests compare the previews with it.
use super::*;
use crate::studio::{Timeline, layout};

/// The color of every visible light, by cell. Use a timeline filtered to one
/// output. Its brightness is left out.
pub fn colors(
    pid: u16,
    (edition, frames): (u8, bool),
    zones: &[u8],
    t: &Timeline,
    ms: u32,
) -> Result<BTreeMap<u16, [u8; 3]>> {
    let panel = Panel {
        pid,
        receiver: None,
        slot: None,
        wiring: None,
        foreign: None,
        map: Some(matrix::Map {
            id: edition,
            frames: if frames {
                Ok(matrix::Coverage::Full)
            } else {
                Err(FrameIssue::NoCustomFrame)
            },
            ports: None,
        }),
        zones: zones
            .iter()
            .map(|&id| (id, Region::new(0x1f, id, 0x12f)))
            .collect(),
    };
    let map = layout::find(PRODUCTS[&pid].model, edition).context("Missing lighting layout")?;
    let mut bright = t.clone();
    bright.level = 100;
    let program = Program::Layers(bright);
    ensure!(panel.supports(&program), "Unsupported scene");
    let now = Duration::from_millis(ms.into());
    let image = if pid == hanbo::PID {
        Some(cooler::render(&program, now, 0.)?.to_vec())
    } else if nommo::supported(pid) {
        Some(nommo::render(pid, &program, now, 0., 100)?.to_vec())
    } else if keeps_colors(pid) {
        Some(unread::Stream::new(&panel)?.render(&program, now, 0., 100)?)
    } else {
        matrix::Stream::create(&panel, &program)?
            .map(|mut stream| stream.render(t, ms, 0.))
            .transpose()?
    };
    let used: Vec<_> = zones.iter().copied().filter(|&id| t.uses(id)).collect();
    let mut shown = BTreeMap::new();
    for cell in map.visible() {
        let rgb = if let Some(image) = &image {
            let led = usize::from(cell.leds[0]);
            let at = (led / 32 * usize::from(map.cols) + led % 32) * 3;
            [image[at], image[at + 1], image[at + 2]]
        } else {
            let id = matrix::zone(cell, zones);
            let Some(rank) = used.iter().position(|&z| z == id) else {
                continue;
            };
            t.sample(ms, id, rank, None, 0.)?
        };
        shown.insert(cell.id, rgb);
    }
    Ok(shown)
}
