//! winit cannot hide a Wayland toplevel. Let eframe destroy it, keeping
//! the editor, its egui context, the tray and the activation socket alive.
//! A fresh toplevel gets the normal xdg-shell configure/ack handshake.
use super::WindowMode;
use crate::ui::Window;
use eframe::egui::{
    self, Context, ImageData, RawInput, TextureId, ViewportCommand, ViewportId, epaint::ImageDelta,
};
use std::{
    collections::HashMap,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

#[derive(Default, PartialEq, Eq)]
enum State {
    #[default]
    Open,
    InTray,
    Reopen,
}

#[derive(Default)]
struct Session {
    state: State,
    textures: HashMap<TextureId, ImageDelta>,
    upload: bool,
}

// The new GL painter starts empty. Keep just the current image for each
// live texture handle, including the glyph atlas and its partial updates.
// Whole images are Arc clones. Freed images and old frames are not retained.
impl egui::Plugin for Session {
    fn debug_name(&self) -> &'static str {
        "Wayland tray"
    }

    fn output_hook(&mut self, _: &Context, output: &mut egui::FullOutput) {
        let textures = &mut output.textures_delta;
        for (&id, updates) in &textures.set {
            for update in updates {
                let Some([x, y]) = update.pos else {
                    self.textures.insert(id, update.clone());
                    continue;
                };
                let Some(base) = self.textures.get_mut(&id) else {
                    continue;
                };
                let ImageData::Color(image) = &mut base.image;
                let ImageData::Color(patch) = &update.image;
                let image = Arc::make_mut(image);
                for row in 0..patch.height() {
                    let start = (y + row) * image.width() + x;
                    let from = row * patch.width();
                    image.pixels[start..start + patch.width()]
                        .copy_from_slice(&patch.pixels[from..from + patch.width()]);
                }
                base.options = update.options;
            }
        }
        if std::mem::take(&mut self.upload) {
            for (&id, image) in &self.textures {
                textures.push(id, image.clone());
            }
        }
        for id in &textures.free {
            self.textures.remove(id);
        }
    }
}

pub(super) fn install(ctx: &Context) {
    ctx.add_plugin(Session::default());
}

pub(super) fn hide(ctx: &Context) {
    let session = ctx.plugin::<Session>();
    let mut session = session.lock();
    if session.state == State::Open {
        session.state = State::InTray;
        drop(session);
        // Alt+F4 and the taskbar have already requested a native close.
        if !ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
        }
    }
}

pub(crate) fn releasing_window(ctx: &Context) -> bool {
    ctx.with_plugin::<Session, _>(|s| s.state != State::Open)
        .unwrap_or(false)
}

pub(super) fn show(ctx: &Context) {
    // Show, loss of the tray host or a second launch can arrive between
    // clicking X and eframe returning. Keep the request across that handoff.
    let open = ctx.with_plugin::<Session, _>(|s| {
        if s.state == State::Open {
            true
        } else {
            s.state = State::Reopen;
            false
        }
    });
    if open == Some(true) {
        // If the user minimized an existing window, activation is up to
        // the compositor. A tray restore instead creates a fresh window.
        ctx.send_viewport_cmd_to(
            ViewportId::ROOT,
            ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational),
        );
    }
}

// While there is no surface there are no redraws. Drive the same logic
// from egui's timer and worker wakeups without painting or polling in a loop.
pub(crate) fn wait_for_show(ctx: &Context, mut tick: impl FnMut(&Context) -> bool) -> bool {
    let (tx, rx) = mpsc::channel();
    ctx.set_request_repaint_callback(move |request| {
        if let Some(when) = Instant::now().checked_add(request.delay) {
            let _ = tx.send(when);
        }
    });
    // run_logic updates viewport information but leaves last frame's
    // interpreted input intact. Never treat this as the focused editor.
    ctx.input_mut(|i| {
        i.focused = false;
        i.keys_down.clear();
        i.events.clear();
        i.pointer = Default::default();
        i.modifiers = Default::default();
    });
    let mut input = RawInput {
        focused: false,
        ..Default::default()
    };
    let viewport = input.viewports.get_mut(&ViewportId::ROOT).unwrap();
    viewport.focused = Some(false);
    viewport.occluded = Some(true);
    let session = ctx.plugin::<Session>();
    loop {
        // An Exit callback also requests Show in case a draft needs a
        // prompt. Process that callback before deciding to create a window.
        let reopen = session.lock().state == State::Reopen;
        let mut quit = false;
        let _ = ctx.run_logic(&input, |ctx| quit = tick(ctx));
        if quit {
            return false;
        }
        if reopen {
            let mut session = session.lock();
            session.state = State::Open;
            session.upload = true;
            return true;
        }
        // Coalesce repeated immediate requests, including those made by
        // tick itself, without delaying work until a later scheduled timer.
        let earliest = Instant::now() + Duration::from_millis(10);
        let Ok(mut next) = rx.recv() else {
            return false;
        };
        while let Some(delay) = next.max(earliest).checked_duration_since(Instant::now())
            && let Ok(sooner) = rx.recv_timeout(delay)
        {
            next = next.min(sooner);
        }
    }
}

// eframe borrows the editor for one window's lifetime.
struct Attached<'a> {
    editor: &'a mut Window,
    normal: &'a mut Option<egui::Vec2>,
}

impl eframe::App for Attached<'_> {
    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.editor.logic(ctx, frame);
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        remember_dimensions(root.ctx(), self.normal);
        self.editor.ui(root, frame);
    }
}

fn remember_dimensions(ctx: &Context, normal: &mut Option<egui::Vec2>) {
    // A maximized surface has no restore bounds on Wayland. Remember the
    // last ordinary frame before maximizing, including a resize just made.
    let zoom = ctx.zoom_factor();
    ctx.input(|i| {
        let viewport = i.viewport();
        if viewport.maximized != Some(true)
            && viewport.minimized != Some(true)
            && viewport.fullscreen != Some(true)
            && i.viewport_rect().is_positive()
        {
            *normal = Some(i.viewport_rect().size() * zoom);
        }
    });
}

fn restore_dimensions(
    viewport: &mut egui::ViewportBuilder,
    minimum: Option<egui::Vec2>,
    normal: Option<egui::Vec2>,
    ctx: &Context,
) {
    // egui-winit multiplies both dimensions by the retained UI zoom when
    // creating the next native window. Keep the constraints in logical pixels.
    let zoom = ctx.zoom_factor();
    viewport.maximized = ctx.input(|i| i.viewport().maximized);
    viewport.min_inner_size = minimum.map(|size| size / zoom);
    viewport.inner_size = normal.map(|size| size / zoom);
}

pub(crate) fn run_native(
    name: &str,
    mut options: eframe::NativeOptions,
    create: impl FnOnce(&eframe::CreationContext<'_>) -> anyhow::Result<Window>,
) -> eframe::Result {
    let mut create = Some(create);
    let mut editor = None;
    let mut context = None;
    let minimum = options.viewport.min_inner_size;
    let mut normal = options.viewport.inner_size;
    loop {
        eframe::run_native_ext(
            name,
            options.clone(),
            context.clone(),
            Box::new(|cc| {
                if let Some(create) = create.take() {
                    if WindowMode::for_window(&crate::host::Host::from_eframe(cc))
                        != WindowMode::Wayland
                    {
                        return Ok(Box::new(create(cc)?));
                    }
                    install(&cc.egui_ctx);
                    context = Some(cc.egui_ctx.clone());
                    editor = Some(create(cc)?);
                }
                Ok(Box::new(Attached {
                    editor: editor.as_mut().unwrap(),
                    normal: &mut normal,
                }))
            }),
        )?;
        let (Some(ctx), Some(editor)) = (&context, &mut editor) else {
            return Ok(());
        };
        if !releasing_window(ctx) {
            return Ok(());
        }
        restore_dimensions(&mut options.viewport, minimum, normal, ctx);
        if !wait_for_show(ctx, |ctx| editor.tick(ctx)) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Color32, ColorImage, TextureOptions};

    #[test]
    fn narrow_window_restores_keep_the_same_native_minimum() {
        let ctx = Context::default();
        let mut viewport = egui::ViewportBuilder::default();
        let min = egui::vec2(920., 630.);
        let mut normal = None;
        for zoom in [920. / 1280., 0.8, 1.] {
            ctx.set_zoom_factor(zoom);
            ctx.run_ui(RawInput::default(), |_| {})
                .drop_without_applying_deltas();
            remember_dimensions(&ctx, &mut normal);
            restore_dimensions(&mut viewport, Some(min), normal, &ctx);
            assert!((viewport.min_inner_size.unwrap() * ctx.zoom_factor() - min).length() < 0.01);
        }
    }

    #[test]
    fn maximize_and_close_keep_the_last_resized_window_bounds() {
        let ctx = Context::default();
        let mut normal = None;
        let mut viewport = egui::ViewportBuilder::default();
        let resized = egui::vec2(1050., 730.);
        for (size, maximized) in [
            (egui::vec2(920., 630.), false),
            (resized, false),
            (egui::vec2(1560., 1040.), true),
        ] {
            let mut input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&ViewportId::ROOT)
                .unwrap()
                .maximized = Some(maximized);
            ctx.run_ui(input, |ui| remember_dimensions(ui.ctx(), &mut normal))
                .drop_without_applying_deltas();
        }
        restore_dimensions(&mut viewport, None, normal, &ctx);
        assert_eq!(viewport.inner_size, Some(resized));
        assert_eq!(viewport.maximized, Some(true));
    }

    #[test]
    fn restore_uploads_current_pixels_and_fonts_only_once() {
        let ctx = Context::default();
        install(&ctx);
        let paint = || {
            ctx.run_ui(RawInput::default(), |ui| {
                ui.label("Draft");
            })
        };
        let options = TextureOptions::NEAREST;
        let mut texture =
            ctx.load_texture("live", ColorImage::filled([3, 3], Color32::RED), options);
        let old = ctx.load_texture("old", ColorImage::filled([1, 1], Color32::BLUE), options);
        let old_id = old.id();
        paint().drop_without_applying_deltas();
        drop(old);
        texture.set_partial([1, 0], ColorImage::filled([1, 2], Color32::GREEN), options);
        paint().drop_without_applying_deltas();

        hide(&ctx);
        show(&ctx);
        assert!(wait_for_show(&ctx, |_| false));
        let out = paint();
        let uploaded = out.textures_delta.set.clone();
        out.drop_without_applying_deltas();
        assert!(!uploaded.contains_key(&old_id));
        assert!(uploaded[&TextureId::default()][0].is_whole());
        let current = &uploaded[&texture.id()];
        assert_eq!(current.len(), 1);
        assert!(current[0].is_whole());
        let ImageData::Color(image) = &current[0].image;
        assert_eq!(image[(1, 0)], Color32::GREEN);
        assert_eq!(image[(1, 1)], Color32::GREEN);
        assert_eq!(image[(1, 2)], Color32::RED);
        let out = paint();
        let uploaded_again = out.textures_delta.set.contains_key(&texture.id());
        out.drop_without_applying_deltas();
        assert!(!uploaded_again);
    }

    #[test]
    fn hidden_logic_is_unfocused_and_a_clean_exit_never_reopens() {
        let ctx = Context::default();
        install(&ctx);
        ctx.input_mut(|i| {
            i.focused = true;
            i.keys_down.insert(egui::Key::A);
        });
        hide(&ctx);
        let mut ticks = 0;
        assert!(!wait_for_show(&ctx, |ctx| {
            ticks += 1;
            ctx.input(|i| {
                assert!(!i.focused && i.keys_down.is_empty());
                assert_eq!(i.viewport().visible(), Some(false));
                assert!(!i.viewport().close_requested());
            });
            if ticks == 1 {
                ctx.request_repaint_after(Duration::from_millis(20));
                false
            } else {
                show(ctx);
                true
            }
        }));
        assert_eq!(ticks, 2);
    }
}
