//! What the desktop keeps in memory after use, measured without a window.
//! Pages go through the CPU renderer like real frames. Run it on its own:
//! `cargo test -p unsynapsed --bin UnSynapsed memory_after_use -- --ignored --nocapture`
use super::*;
use crate::catalog::{PRODUCTS, onboard::MODELS};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use windows_sys::Win32::System::Memory::{GetProcessHeaps, HeapCompact};

const SIZE: [usize; 2] = [1920, 1365];
const SCALE: f32 = 1.5;

/// Private bytes of this process, after its heaps gave back what they can.
fn private() -> usize {
    use windows_sys::Win32::System::{
        ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
        Threading::GetCurrentProcess,
    };
    let mut heaps = [std::ptr::null_mut(); 64];
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&counters) as u32;
    // SAFETY: the buffers outlive the calls and their sizes are passed along.
    unsafe {
        let n = GetProcessHeaps(heaps.len() as u32, heaps.as_mut_ptr()) as usize;
        for &heap in &heaps[..n.min(heaps.len())] {
            HeapCompact(heap, 0);
        }
        assert_ne!(
            GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), size),
            0
        );
    }
    counters.PrivateUsage
}

struct Desktop {
    ctx: Context,
    app: App,
    renderer: EguiSoftwareRender,
    pixels: Vec<[u8; 4]>,
    last: usize,
    time: f64,
}

impl Desktop {
    fn frame(&mut self) {
        self.time += 0.1;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                vec2(SIZE[0] as f32, SIZE[1] as f32) / SCALE,
            )),
            max_texture_side: Some(crate::soft::MAX_TEXTURE_SIDE),
            time: Some(self.time),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(SCALE);
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| app.frame_ui(ui));
        let shapes = std::mem::take(&mut out.shapes);
        let primitives = self.ctx.tessellate(shapes, out.pixels_per_point);
        self.renderer.render_regions(
            &mut BufferMutRef::new(&mut self.pixels, SIZE[0], SIZE[1]),
            &primitives,
            &out.textures_delta,
            out.pixels_per_point,
            None,
        );
        out.textures_delta.clear();
    }

    /// What the runner does for a hidden window.
    fn frame_logic(&mut self) {
        let mut textures = self.ctx.tex_manager().write().take_delta();
        self.renderer.set_textures(&textures);
        self.renderer.free_textures(&textures);
        textures.clear();
        self.pixels = Vec::new();
    }

    fn report(&mut self, step: &str) {
        let now = private();
        let textures = self.ctx.tex_manager();
        let textures = textures.read();
        let mut art = 0;
        let mut font = String::new();
        for (id, meta) in textures.allocated() {
            if *id == TextureId::default() {
                font = format!("{:?}", meta.size);
            } else {
                art += meta.bytes_used();
            }
        }
        println!(
            "{step:<34} {:>7.2} MB private ({:>+6.2}), images {:>6.2} MB, glyph atlas {font}",
            now as f64 / 1e6,
            (now as f64 - self.last as f64) / 1e6,
            art as f64 / 1e6,
        );
        self.last = now;
    }
}

#[test]
#[ignore = "memory benchmark; run it alone"]
fn memory_after_use() {
    let mut last = private();
    println!(
        "{:<34} {:>7.2} MB private",
        "test process",
        last as f64 / 1e6
    );
    let mut table = |name: &str, load: &dyn Fn() -> usize| {
        let entries = load();
        let now = private();
        println!(
            "table {name:<28} {:>7.2} MB private ({:>+6.2}), {entries} entries",
            now as f64 / 1e6,
            (now as f64 - last as f64) / 1e6
        );
        last = now;
    };
    table("PRODUCTS", &|| PRODUCTS.len());
    table("LAYOUTS", &|| crate::product::LAYOUTS.len());
    table("PANELS", &|| crate::panels::for_tab(614, "Actuation").len());
    table("panel CARDS", &|| crate::panels::layout::CARDS.len());
    table("onboard MODELS", &|| MODELS.len());
    table("keyboard KEYS", &|| {
        usize::from(boards::group(614, "").is_some())
    });
    table("DIAGRAMS", &|| plates::DIAGRAMS.len());
    table("setting search index", &|| {
        usize::from(PRODUCTS[&0x271].matches_setting("rate"))
    });

    let ctx = Context::default();
    style::configure(&ctx);
    let app = App::workspace(&ctx);
    let mut desk = Desktop {
        ctx,
        app,
        renderer: EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false),
        pixels: vec![[0; 4]; SIZE[0] * SIZE[1]],
        last,
        time: 0.,
    };
    // A keyboard, a mouse, a headset and a mat, then other keyboards.
    let mut devices = Vec::new();
    for family in [
        "Keyboard", "Mouse", "Headset", "Mousemat", "Keyboard", "Keyboard",
    ] {
        if let Some(p) = PRODUCTS.values().rev().find(|p| {
            p.family == family
                && p.variant == "Main"
                && Screen::dedicated(p.pid).is_none()
                && !devices.contains(&p.pid)
        }) {
            devices.push(p.pid);
        }
    }
    desk.app.hardware.refresh(
        Ok(crate::worker::Inventory {
            usb: devices.clone(),
            ..Default::default()
        }),
        true,
    );
    for _ in 0..3 {
        desk.frame();
    }
    desk.report("dashboard");
    for _ in 0..2 {
        for &pid in &devices {
            let p = &PRODUCTS[&pid];
            desk.app.open_product(pid);
            for section in 0..p.tabs().len() {
                desk.app.open_section(section);
                desk.frame();
                desk.frame();
            }
            desk.report(p.name);
        }
        for (name, screen) in [
            ("macros", Screen::Macro),
            ("linked games", Screen::Games),
            ("studio", Screen::GamerRoom),
            ("all devices", Screen::Devices),
            ("profiles", Screen::Profiles),
            ("settings", Screen::General),
        ] {
            desk.app.go(screen);
            desk.frame();
            desk.frame();
            desk.report(name);
        }
    }
    desk.app.go(Screen::Dashboard);
    desk.frame();
    desk.report("dashboard again");
    // Each page's last frame is far in the past now, except this one.
    let shown = Instant::now();
    desk.frame();
    desk.app
        .release_pictures(Some(shown), shown + Duration::from_secs(60));
    desk.frame();
    desk.report("pictures released");
    desk.app
        .release_pictures(None, shown + Duration::from_secs(60));
    desk.frame_logic();
    desk.report("hidden");
}
