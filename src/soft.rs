//! Desktop window drawn on the CPU.
//!
//! eframe draws with OpenGL, and the graphics driver it loads costs about
//! 90 MB of private memory before UnSynapsed shows anything. This runner keeps
//! winit and egui-winit for the window and input, rasterizes egui's meshes on
//! the CPU and presents them with softbuffer. It follows eframe's frame order
//! (logic, then ui; logic only while hidden; first paint before showing the
//! window; `CancelClose`) so the desktop behaves the same with either one.
//! Windows uses it unless `UNSYNAPSED_RENDERER=gl` is set. macOS and X11 use
//! eframe unless it is `cpu`, because this runner hasn't been tested there.
//! Wayland always uses eframe: hiding in the tray recreates its window.

use std::{
    cell::RefCell,
    collections::HashMap,
    num::NonZeroU32,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow};
use eframe::egui::{
    self, Context, ImmediateViewport, Ui, ViewportBuilder, ViewportCommand, ViewportId,
    ViewportIdMap, ViewportInfo,
};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use raw_window_handle::HasWindowHandle as _;
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    window::{Window, WindowId},
};

/// The part of the desktop app the runner drives each frame.
pub trait Shell {
    fn logic(&mut self, ctx: &Context);
    fn ui(&mut self, root: &mut Ui);
}

/// A hidden or minimized window still runs app logic (tray, devices, updates),
/// but no faster than this.
const HIDDEN_REPAINT_INTERVAL: Duration = Duration::from_millis(100);
/// egui makes its glyph atlas this wide and keeps a second copy of it here, so
/// a graphics card's usual 16384 wastes memory. Bundled pictures are at most
/// 3200 pixels wide.
pub const MAX_TEXTURE_SIDE: usize = 4096;

pub fn renderer_is_software() -> bool {
    #[cfg(target_os = "linux")]
    if ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
    {
        return false;
    }
    software_choice(std::env::var("UNSYNAPSED_RENDERER").ok().as_deref())
}

fn software_choice(renderer: Option<&str>) -> bool {
    match renderer {
        Some("gl" | "glow" | "opengl") => false,
        Some("cpu" | "software") => true,
        _ => cfg!(windows),
    }
}

/// The rasterizer and its textures, shared by every window: egui reports each
/// texture change once, to whichever window finishes its frame first.
struct Canvas {
    renderer: EguiSoftwareRender,
    /// Counts texture uploads, so each window knows when to repaint fully.
    uploads: u64,
}

impl Canvas {
    fn new() -> Self {
        Self {
            // The primitive cache keeps a pixel buffer per primitive, about
            // 45 MB on the dashboard; damage tracking gives the same savings.
            renderer: EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false),
            uploads: 0,
        }
    }

    fn upload(&mut self, textures: &egui::TexturesDelta) {
        if !textures.set.is_empty() {
            self.renderer.set_textures(textures);
            self.uploads += 1;
        }
    }

    /// Applies texture changes made while no frame is drawn. Without this a
    /// hidden window would keep every picture the app has let go of.
    fn sync(&mut self, ctx: &Context) {
        let mut textures = ctx.tex_manager().write().take_delta();
        self.upload(&textures);
        self.renderer.free_textures(&textures);
        textures.clear();
    }
}

type SharedCanvas = Rc<RefCell<Canvas>>;

enum UserEvent {
    Repaint {
        viewport: ViewportId,
        when: Instant,
        pass: u64,
    },
}

/// One native window with its own input state and frame buffer.
struct Surface {
    window: Arc<Window>,
    // Keep the context alive as long as its surface.
    _context: softbuffer::Context<Arc<Window>>,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    input: egui_winit::State,
    canvas: SharedCanvas,
    /// `Canvas::uploads` when this window was last drawn.
    uploads: u64,
    info: ViewportInfo,
    actions: Vec<egui_winit::ActionRequested>,
    builder: ViewportBuilder,
    painted: bool,
    in_tray: bool,
    damage: Damage,
    /// The window may not show the last frame (shown again, uncovered,
    /// resized): repaint all of it next time.
    stale: bool,
}

impl Surface {
    fn open(
        ctx: &Context,
        event_loop: &ActiveEventLoop,
        viewport: ViewportId,
        builder: ViewportBuilder,
        canvas: &SharedCanvas,
    ) -> Result<Self> {
        // Stay hidden until the first frame is presented: no blank flash.
        let hidden = builder.clone().with_visible(false);
        let window = Arc::new(
            egui_winit::create_window(ctx, event_loop, &hidden)
                .context("Could not open the window")?,
        );
        let context = softbuffer::Context::new(window.clone())
            .map_err(|e| anyhow!("Could not start the software renderer: {e}"))?;
        let surface = softbuffer::Surface::new(&context, window.clone())
            .map_err(|e| anyhow!("Could not create the window surface: {e}"))?;
        let input = egui_winit::State::new(
            ctx.clone(),
            viewport,
            event_loop,
            Some(window.scale_factor() as f32),
            event_loop.system_theme(),
            Some(MAX_TEXTURE_SIDE),
        );
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, ctx, &window, true);
        Ok(Self {
            window,
            _context: context,
            surface,
            input,
            canvas: canvas.clone(),
            uploads: 0,
            info,
            actions: Vec::new(),
            builder,
            painted: false,
            in_tray: false,
            damage: Damage::default(),
            stale: true,
        })
    }

    fn hidden(&self) -> bool {
        self.window.is_visible() == Some(false) || self.window.is_minimized() == Some(true)
    }

    /// egui doesn't know a window hidden in the tray shows nothing, and would
    /// lay out its page on every tick. Report it like a covered window.
    fn update_tray(&mut self) {
        let in_tray = self.painted && self.window.is_visible() == Some(false);
        if in_tray != self.in_tray {
            self.in_tray = in_tray;
            self.info.occluded = Some(in_tray);
        }
    }

    /// Frees the frame buffer while the window shows nothing.
    fn release(&mut self) {
        self.stale = true;
        let _ = self.surface.resize(NonZeroU32::MIN, NonZeroU32::MIN);
    }

    fn paint(&mut self, ctx: &Context, output: &mut egui::FullOutput) -> Result<()> {
        let mut textures = std::mem::take(&mut output.textures_delta);
        let canvas = self.canvas.clone();
        let mut canvas = canvas.borrow_mut();
        canvas.upload(&textures);
        let painted = self.draw(ctx, output, &mut canvas);
        canvas.renderer.free_textures(&textures);
        textures.clear();
        painted
    }

    fn draw(
        &mut self,
        ctx: &Context,
        output: &mut egui::FullOutput,
        canvas: &mut Canvas,
    ) -> Result<()> {
        if self.painted && self.window.is_visible() == Some(false) {
            // In the tray: nothing to show.
            self.stale = true;
            return Ok(());
        }
        let size = self.window.inner_size();
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        let shapes = std::mem::take(&mut output.shapes);
        let (primitives, prints) = tessellate(ctx, shapes, output.pixels_per_point);
        self.surface
            .resize(width, height)
            .map_err(|e| anyhow!("Could not resize the window surface: {e}"))?;
        let mut buffer = self
            .surface
            .buffer_mut()
            .map_err(|e| anyhow!("Could not draw the window: {e}"))?;
        let size = [width.get() as usize, height.get() as usize];
        let uploaded = std::mem::replace(&mut self.uploads, canvas.uploads) != canvas.uploads;
        let fresh = buffer.age() == 0 || uploaded || std::mem::take(&mut self.stale);
        let regions = self
            .damage
            .update(prints, output.pixels_per_point, size, fresh);
        if regions.as_ref().is_some_and(Vec::is_empty) {
            // Nothing moved: the window already shows this frame.
            return Ok(());
        }
        // softbuffer pixels are 0RGB words, which are BGRA bytes in memory.
        let pixels: &mut [[u8; 4]] = bytemuck::cast_slice_mut(&mut buffer);
        let mut target = BufferMutRef::new(pixels, size[0], size[1]);
        // The textures were uploaded before drawing.
        let textures = Default::default();
        match &regions {
            None => {
                fill(&mut target, [0, 0, size[0], size[1]]);
                canvas.renderer.render_regions(
                    &mut target,
                    &primitives,
                    &textures,
                    output.pixels_per_point,
                    None,
                );
            }
            Some(regions) => {
                for &region in regions {
                    fill(&mut target, region);
                }
                canvas.renderer.render_regions(
                    &mut target,
                    &primitives,
                    &textures,
                    output.pixels_per_point,
                    Some(regions),
                );
            }
        }
        let presented = match regions {
            None => buffer.present(),
            Some(regions) => buffer.present_with_damage(
                &regions
                    .iter()
                    .filter_map(|&[x0, y0, x1, y1]| {
                        Some(softbuffer::Rect {
                            x: x0 as u32,
                            y: y0 as u32,
                            width: NonZeroU32::new((x1 - x0) as u32)?,
                            height: NonZeroU32::new((y1 - y0) as u32)?,
                        })
                    })
                    .collect::<Vec<_>>(),
            ),
        };
        presented.map_err(|e| anyhow!("Could not present the window: {e}"))?;
        if !self.painted {
            self.painted = true;
            if self.builder.visible != Some(false) {
                self.window.set_visible(true);
            }
        }
        Ok(())
    }

    fn apply(&mut self, ctx: &Context, commands: Vec<ViewportCommand>) {
        egui_winit::process_viewport_commands(
            ctx,
            &mut self.info,
            commands,
            &self.window,
            &mut self.actions,
        );
    }

    /// Clipboard actions requested by the last frame become input for the next.
    fn take_actions(&mut self) {
        for action in std::mem::take(&mut self.actions) {
            match action {
                egui_winit::ActionRequested::Cut => {
                    self.input.egui_input_mut().events.push(egui::Event::Cut)
                }
                egui_winit::ActionRequested::Copy => {
                    self.input.egui_input_mut().events.push(egui::Event::Copy)
                }
                egui_winit::ActionRequested::Paste => {
                    if let Some(text) = self.input.clipboard_text() {
                        let text = text.replace("\r\n", "\n");
                        if !text.is_empty() {
                            self.input
                                .egui_input_mut()
                                .events
                                .push(egui::Event::Paste(text));
                        }
                    }
                }
                // Nothing in UnSynapsed takes screenshots of its own window.
                egui_winit::ActionRequested::Screenshot(_) => {}
            }
        }
    }
}

/// eframe's default clear colour, behind everything egui paints.
const BACKGROUND: [u8; 4] = [8, 8, 8, 255];

fn fill(target: &mut BufferMutRef, [x0, y0, x1, y1]: [usize; 4]) {
    for y in y0..y1 {
        target.get_mut_span(x0, x1, y).fill(BACKGROUND);
    }
}

/// Tessellates with `Context::tessellate`, and also fingerprints every shape.
///
/// egui merges all shapes that share a clip rectangle and texture into one
/// mesh, so a whole panel is usually a single primitive. Fingerprinting each
/// shape's own tessellation keeps damage as small as the shapes that changed.
/// The fingerprints only need positions and determinism, so they use their
/// own tessellator with a nominal font atlas size.
fn tessellate(
    ctx: &Context,
    shapes: Vec<egui::epaint::ClippedShape>,
    pixels_per_point: f32,
) -> (Vec<egui::ClippedPrimitive>, Vec<(u64, egui::Rect)>) {
    use egui::epaint::{Primitive, tessellator::Tessellator};
    use std::hash::{Hash, Hasher};
    let options = ctx.tessellation_options(|options| *options);
    let mut tessellator = Tessellator::new(pixels_per_point, options, [1024, 1024], Vec::new());
    let mut prints = Vec::with_capacity(shapes.len());
    let mut piece = Vec::new();
    let mut before = 0u64;
    for shape in &shapes {
        tessellator.tessellate_clipped_shape(shape.clone(), &mut piece);
        for primitive in piece.drain(..) {
            let Primitive::Mesh(mesh) = primitive.primitive else {
                continue; // paint callbacks are not supported on the CPU
            };
            if mesh.is_empty() || !primitive.clip_rect.is_positive() {
                continue;
            }
            let mut hasher = ahash::AHasher::default();
            before.hash(&mut hasher);
            for value in [
                primitive.clip_rect.min.x,
                primitive.clip_rect.min.y,
                primitive.clip_rect.max.x,
                primitive.clip_rect.max.y,
            ] {
                value.to_bits().hash(&mut hasher);
            }
            mesh.texture_id.hash(&mut hasher);
            mesh.indices.hash(&mut hasher);
            for vertex in &mesh.vertices {
                vertex.pos.x.to_bits().hash(&mut hasher);
                vertex.pos.y.to_bits().hash(&mut hasher);
                vertex.uv.x.to_bits().hash(&mut hasher);
                vertex.uv.y.to_bits().hash(&mut hasher);
                vertex.color.to_array().hash(&mut hasher);
            }
            before = hasher.finish();
            let bounds = mesh.calc_bounds().intersect(primitive.clip_rect);
            if bounds.is_positive() {
                prints.push((before, bounds));
            }
        }
    }
    (ctx.tessellate(shapes, pixels_per_point), prints)
}

/// Finds the parts of the window that changed since the last presented frame.
///
/// Each shape is fingerprinted together with the one painted before it,
/// so added, removed, changed and reordered primitives all show up as
/// differences. The old and new bounds of every difference are repainted;
/// everything else is left as presented. Texture changes and new buffers
/// repaint the whole window.
#[derive(Default)]
struct Damage {
    previous: HashMap<u64, [usize; 4]>,
    size: [usize; 2],
    pixels_per_point: f32,
}

impl Damage {
    /// `None` means repaint everything; an empty list means nothing changed.
    fn update(
        &mut self,
        prints: Vec<(u64, egui::Rect)>,
        pixels_per_point: f32,
        size: [usize; 2],
        fresh: bool,
    ) -> Option<Vec<[usize; 4]>> {
        let current: HashMap<u64, [usize; 4]> = prints
            .into_iter()
            .map(|(key, bounds)| (key, pixel_bounds(bounds, pixels_per_point, size)))
            .collect();
        let full = fresh || size != self.size || pixels_per_point != self.pixels_per_point;
        let previous = std::mem::replace(&mut self.previous, current);
        self.size = size;
        self.pixels_per_point = pixels_per_point;
        if full {
            return None;
        }
        let mut regions: Vec<[usize; 4]> = previous
            .iter()
            .filter(|(key, _)| !self.previous.contains_key(*key))
            .chain(
                self.previous
                    .iter()
                    .filter(|(key, _)| !previous.contains_key(*key)),
            )
            .map(|(_, &bounds)| bounds)
            .filter(|&[x0, y0, x1, y1]| x0 < x1 && y0 < y1)
            .collect();
        merge(&mut regions);
        let area: usize = regions.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum();
        // Repainting most of the window in pieces costs more than once whole.
        if area * 10 > size[0] * size[1] * 6 {
            return None;
        }
        Some(regions)
    }
}

/// Pixel bounds of a rectangle in points, with a pixel of margin for
/// anti-aliasing and rounding.
fn pixel_bounds(rect: egui::Rect, pixels_per_point: f32, size: [usize; 2]) -> [usize; 4] {
    let clamp = |v: f32, max: usize| (v.max(0.) as usize).min(max);
    [
        clamp((rect.min.x * pixels_per_point).floor() - 1., size[0]),
        clamp((rect.min.y * pixels_per_point).floor() - 1., size[1]),
        clamp((rect.max.x * pixels_per_point).ceil() + 1., size[0]),
        clamp((rect.max.y * pixels_per_point).ceil() + 1., size[1]),
    ]
}

/// Merge overlapping or touching regions so no pixel is painted twice
/// (regions are blended onto their background, so overlap would double it).
fn merge(regions: &mut Vec<[usize; 4]>) {
    const MAX_REGIONS: usize = 16;
    loop {
        let mut merged = false;
        'outer: for i in 0..regions.len() {
            for j in i + 1..regions.len() {
                let (a, b) = (regions[i], regions[j]);
                if a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3] {
                    regions[i] = [
                        a[0].min(b[0]),
                        a[1].min(b[1]),
                        a[2].max(b[2]),
                        a[3].max(b[3]),
                    ];
                    regions.swap_remove(j);
                    merged = true;
                    break 'outer;
                }
            }
        }
        if !merged {
            break;
        }
    }
    if regions.len() > MAX_REGIONS {
        let union = regions.iter().fold([usize::MAX, usize::MAX, 0, 0], |u, r| {
            [
                u[0].min(r[0]),
                u[1].min(r[1]),
                u[2].max(r[2]),
                u[3].max(r[3]),
            ]
        });
        regions.clear();
        regions.push(union);
    }
}

thread_local! {
    /// The event loop that is dispatching right now, so immediate viewports
    /// (opened from inside a frame) can create their windows.
    static EVENT_LOOP: RefCell<Option<*const ActiveEventLoop>> = const { RefCell::new(None) };
}

fn with_event_loop<R>(event_loop: &ActiveEventLoop, f: impl FnOnce() -> R) -> R {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            EVENT_LOOP.with_borrow_mut(|current| *current = None);
        }
    }
    EVENT_LOOP.with_borrow_mut(|current| *current = Some(event_loop as *const _));
    let _reset = Reset;
    f()
}

type Children = Rc<RefCell<HashMap<ViewportId, Surface>>>;

/// Small always-on-top windows such as the game recording indicator.
fn show_immediate(
    ctx: &Context,
    canvas: &SharedCanvas,
    children: &Children,
    viewport: ImmediateViewport<'_>,
) {
    let ImmediateViewport {
        ids,
        builder,
        mut viewport_ui_cb,
    } = viewport;
    let existing = children.borrow_mut().remove(&ids.this);
    let mut child = match existing {
        Some(mut child) => {
            let (commands, recreate) = child.builder.patch(builder.clone());
            if recreate {
                None
            } else {
                child.apply(ctx, commands);
                Some(child)
            }
        }
        None => None,
    };
    if child.is_none() {
        let opened = EVENT_LOOP.with_borrow(|current| {
            // SAFETY: the pointer is only set while that event loop is
            // dispatching on this thread, which is the case for every frame.
            let event_loop = unsafe { &*(*current)? };
            Surface::open(ctx, event_loop, ids.this, builder, canvas).ok()
        });
        child = opened;
    }
    let Some(mut child) = child else {
        // Without a window, show nothing rather than drawing into the desktop.
        return;
    };
    egui_winit::update_viewport_info(&mut child.info, ctx, &child.window, false);
    child.take_actions();
    let mut input = child.input.take_egui_input(&child.window);
    input.viewports = std::iter::once((ids.this, child.info.clone())).collect();
    let mut output = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
    child.info.events.clear();
    child
        .input
        .handle_platform_output(&child.window, std::mem::take(&mut output.platform_output));
    if !child.hidden() {
        let _ = child.paint(ctx, &mut output);
    }
    if let Some(out) = output.viewport_output.remove(&ids.this) {
        child.apply(ctx, out.commands);
    }
    children.borrow_mut().insert(ids.this, child);
}

struct Runner<A: Shell, F: FnOnce(&crate::host::Host) -> Result<A>> {
    ctx: Context,
    builder: ViewportBuilder,
    create: Option<F>,
    app: Option<A>,
    root: Option<Surface>,
    children: Children,
    canvas: SharedCanvas,
    next_paint: HashMap<ViewportId, Instant>,
    /// Input the hidden window received while only app logic ran.
    pending: egui::RawInput,
    start: Instant,
    close: bool,
    error: Option<anyhow::Error>,
}

impl<A: Shell, F: FnOnce(&crate::host::Host) -> Result<A>> Runner<A, F> {
    fn fail(&mut self, event_loop: &ActiveEventLoop, error: anyhow::Error) {
        self.error.get_or_insert(error);
        event_loop.exit();
    }

    fn schedule(&mut self, viewport: ViewportId, when: Instant) {
        // Immediate viewports only draw inside the root frame.
        let viewport =
            if viewport == ViewportId::ROOT || self.children.borrow().contains_key(&viewport) {
                ViewportId::ROOT
            } else {
                return;
            };
        let entry = self.next_paint.entry(viewport).or_insert(when);
        *entry = (*entry).min(when);
    }

    fn frame(&mut self, event_loop: &ActiveEventLoop) {
        if let Err(e) = with_event_loop(event_loop, || self.run_frame()) {
            self.fail(event_loop, e);
            return;
        }
        if self.close {
            event_loop.exit();
        }
    }

    fn run_frame(&mut self) -> Result<()> {
        let (Some(app), Some(root)) = (self.app.as_mut(), self.root.as_mut()) else {
            return Ok(());
        };
        let ctx = &self.ctx;
        egui_winit::update_viewport_info(&mut root.info, ctx, &root.window, false);
        root.update_tray();
        root.take_actions();
        let mut input = std::mem::take(&mut self.pending);
        input.append(root.input.take_egui_input(&root.window));
        input.time = Some(self.start.elapsed().as_secs_f64());
        let mut viewports: ViewportIdMap<ViewportInfo> = Default::default();
        viewports.insert(ViewportId::ROOT, root.info.clone());
        for (id, child) in self.children.borrow().iter() {
            viewports.insert(*id, child.info.clone());
        }
        input.viewports = viewports;
        let close_requested = input.viewport().close_requested();

        if !root.info.visible().unwrap_or(true) {
            // Hidden in the tray or minimized: keep the app ticking, keep the
            // input for the next real frame, paint nothing.
            let logic = ctx.run_logic(&input, |ctx| app.logic(ctx));
            self.pending = input;
            self.canvas.borrow_mut().sync(ctx);
            if root.painted {
                root.release();
            }
            root.info.events.clear();
            root.input
                .handle_platform_output(&root.window, logic.platform_output);
            let mut canceled = false;
            for (id, commands) in logic.viewport_commands {
                if id == ViewportId::ROOT {
                    canceled |= commands.contains(&ViewportCommand::CancelClose);
                    root.apply(ctx, commands);
                }
            }
            self.close |= close_requested && !canceled;
            return Ok(());
        }

        let mut output = ctx.run_ui(input, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });
        root.info.events.clear();
        root.input
            .handle_platform_output(&root.window, std::mem::take(&mut output.platform_output));
        root.paint(ctx, &mut output)?;
        let root_commands = output
            .viewport_output
            .remove(&ViewportId::ROOT)
            .map(|out| out.commands)
            .unwrap_or_default();
        if close_requested && !root_commands.contains(&ViewportCommand::CancelClose) {
            self.close = true;
        }
        root.apply(ctx, root_commands);
        // Close immediate viewports that were not shown this frame.
        self.children
            .borrow_mut()
            .retain(|id, _| output.viewport_output.contains_key(id));
        Ok(())
    }

    fn paint_due(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        if let Some(when) = self.next_paint.get(&ViewportId::ROOT).copied()
            && when <= now
        {
            self.next_paint.remove(&ViewportId::ROOT);
            match self
                .root
                .as_ref()
                .map(|root| (root.hidden(), root.window.clone()))
            {
                // Hidden windows get no RedrawRequested on Windows: tick here.
                Some((true, _)) => {
                    self.frame(event_loop);
                    if let Some(when) = self.next_paint.get_mut(&ViewportId::ROOT) {
                        *when = (*when).max(now + HIDDEN_REPAINT_INTERVAL);
                    }
                }
                Some((false, window)) => window.request_redraw(),
                None => {}
            }
        }
        event_loop.set_control_flow(match self.next_paint.values().min() {
            Some(&when) => ControlFlow::WaitUntil(when),
            None => ControlFlow::Wait,
        });
    }

    fn start(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let root = Surface::open(
            &self.ctx,
            event_loop,
            ViewportId::ROOT,
            self.builder.clone(),
            &self.canvas,
        )?;
        let raw = root
            .window
            .window_handle()
            .ok()
            .map(|handle| handle.as_raw());
        let host = crate::host::Host::new(self.ctx.clone(), raw);
        self.root = Some(root);
        let create = self.create.take().context("The app was already started")?;
        self.app = Some(create(&host)?);
        self.schedule(ViewportId::ROOT, Instant::now());
        Ok(())
    }
}

impl<A: Shell, F: FnOnce(&crate::host::Host) -> Result<A>> ApplicationHandler<UserEvent>
    for Runner<A, F>
{
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.root.is_none()
            && let Err(e) = self.start(event_loop)
        {
            self.fail(event_loop, e);
        }
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, _: winit::event::StartCause) {
        self.paint_due(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        let UserEvent::Repaint {
            viewport,
            when,
            pass,
        } = event;
        let current = self.ctx.cumulative_pass_nr_for(viewport);
        // Requests from before the last frame were already served by it.
        if current == pass || current == pass + 1 {
            let when = match &self.root {
                Some(root) if root.hidden() => when.max(Instant::now() + HIDDEN_REPAINT_INTERVAL),
                _ => when,
            };
            self.schedule(viewport, when);
        }
        self.paint_due(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(root) = self.root.as_mut() else {
            return;
        };
        if root.window.id() != id {
            // An immediate viewport: it is drawn with the root frame.
            let repaint = {
                let mut children = self.children.borrow_mut();
                children
                    .values_mut()
                    .find(|c| c.window.id() == id)
                    .is_some_and(|child| {
                        let close = matches!(event, WindowEvent::CloseRequested);
                        if close {
                            child.info.events.push(egui::ViewportEvent::Close);
                        }
                        child.input.on_window_event(&child.window, &event).repaint || close
                    })
            };
            if repaint {
                self.schedule(ViewportId::ROOT, Instant::now());
            }
            self.paint_due(event_loop);
            return;
        }
        let mut now = false;
        match &event {
            WindowEvent::RedrawRequested => {
                self.frame(event_loop);
                self.paint_due(event_loop);
                return;
            }
            WindowEvent::Resized(size) => {
                // Paint inside the resize so the compositor never stretches
                // a stale frame (the flicker eframe also avoids on Windows).
                now = size.width > 0 && size.height > 0;
                root.stale = true;
            }
            WindowEvent::Occluded(occluded) => {
                root.info.occluded = Some(*occluded);
                root.stale = true;
            }
            WindowEvent::ScaleFactorChanged { .. } => root.stale = true,
            WindowEvent::CloseRequested => {
                if self.close {
                    event_loop.exit();
                    return;
                }
                root.info.events.push(egui::ViewportEvent::Close);
                self.ctx.request_repaint();
            }
            _ => {}
        }
        let response = root.input.on_window_event(&root.window, &event);
        if now && cfg!(windows) {
            self.frame(event_loop);
        } else if response.repaint {
            self.schedule(ViewportId::ROOT, Instant::now());
        }
        self.paint_due(event_loop);
    }

    fn device_event(
        &mut self,
        _: &ActiveEventLoop,
        _: winit::event::DeviceId,
        event: winit::event::DeviceEvent,
    ) {
        // Relative mouse motion, as eframe forwards it.
        if let winit::event::DeviceEvent::MouseMotion { delta } = event
            && let Some(root) = self.root.as_mut()
            && root.input.on_mouse_motion(delta)
        {
            self.schedule(ViewportId::ROOT, Instant::now());
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        // Drop the app (tray icon, device worker) while its window still
        // exists, then the windows.
        self.app = None;
        self.children.borrow_mut().clear();
        self.root = None;
    }
}

/// Run the desktop until its window closes. Returns after the app was dropped.
pub fn run<A: Shell + 'static>(
    builder: ViewportBuilder,
    create: impl FnOnce(&crate::host::Host) -> Result<A>,
) -> Result<()> {
    let event_loop = EventLoop::<UserEvent>::with_user_event()
        .build()
        .context("Could not start the window event loop")?;
    let ctx = Context::default();
    // Real windows for immediate viewports, as eframe does on desktops.
    ctx.set_embed_viewports(false);
    ctx.options_mut(|o| o.max_passes = 2.try_into().expect("non-zero"));

    let proxy: EventLoopProxy<UserEvent> = event_loop.create_proxy();
    ctx.set_request_repaint_callback(move |info| {
        let _ = proxy.send_event(UserEvent::Repaint {
            viewport: info.viewport_id,
            when: Instant::now() + info.delay,
            pass: info.current_cumulative_pass_nr,
        });
    });
    let children: Children = Default::default();
    let canvas = Rc::new(RefCell::new(Canvas::new()));
    {
        let children = children.clone();
        let canvas = canvas.clone();
        Context::set_immediate_viewport_renderer(move |ctx, viewport| {
            show_immediate(ctx, &canvas, &children, viewport);
        });
    }

    let mut runner = Runner {
        ctx,
        builder,
        create: Some(create),
        app: None,
        root: None,
        children,
        canvas,
        next_paint: HashMap::new(),
        pending: Default::default(),
        start: Instant::now(),
        close: false,
        error: None,
    };
    event_loop
        .run_app(&mut runner)
        .context("The window event loop failed")?;
    // Make sure the app is gone even if winit returned without `exiting`.
    runner.app = None;
    runner.children.borrow_mut().clear();
    runner.root = None;
    match runner.error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Step = Box<dyn Fn(&mut Ui)>;

    #[test]
    fn either_renderer_can_be_forced() {
        for name in ["gl", "glow", "opengl"] {
            assert!(!software_choice(Some(name)));
        }
        assert!(software_choice(Some("cpu")));
        for unset in [None, Some(""), Some("typo")] {
            assert_eq!(software_choice(unset), cfg!(windows));
        }
    }

    fn frame(
        ctx: &Context,
        size: [usize; 2],
        ppp: f32,
        mut draw: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(size[0] as f32 / ppp, size[1] as f32 / ppp),
            )),
            viewports: std::iter::once((
                ViewportId::ROOT,
                ViewportInfo {
                    native_pixels_per_point: Some(ppp),
                    ..Default::default()
                },
            ))
            .collect(),
            ..Default::default()
        };
        ctx.run_ui(input, |root| {
            egui::CentralPanel::default().show(root, |ui| draw(ui));
        })
    }

    fn full(
        renderer: &mut EguiSoftwareRender,
        out: &egui::FullOutput,
        ctx: &Context,
        size: [usize; 2],
    ) -> Vec<[u8; 4]> {
        let mut pixels = vec![[0u8; 4]; size[0] * size[1]];
        let mut target = BufferMutRef::new(&mut pixels, size[0], size[1]);
        fill(&mut target, [0, 0, size[0], size[1]]);
        let primitives = ctx.tessellate(out.shapes.clone(), out.pixels_per_point);
        renderer.render_regions(
            &mut target,
            &primitives,
            &out.textures_delta,
            out.pixels_per_point,
            None,
        );
        pixels
    }

    /// Repainting only the damaged regions must give the same pixels as
    /// repainting the whole frame (within one rounding step), for edits,
    /// moves, removals and reorders.
    #[test]
    fn damaged_regions_match_a_full_repaint() {
        let size = [640, 420];
        for ppp in [1.0, 1.5] {
            let ctx = Context::default();
            let steps: Vec<Step> = vec![
                Box::new(|ui| {
                    ui.label("Lighting");
                    let _ = ui.button("Apply");
                    ui.add(egui::Slider::new(&mut 30.0, 0.0..=100.0));
                }),
                Box::new(|ui| {
                    ui.label("Lighting · Wave");
                    let _ = ui.button("Apply");
                    ui.add(egui::Slider::new(&mut 70.0, 0.0..=100.0));
                }),
                Box::new(|ui| {
                    ui.add_space(37.0);
                    let _ = ui.button("Apply");
                    ui.label("Lighting · Wave");
                }),
                Box::new(|ui| {
                    let _ = ui.button("Apply");
                }),
                Box::new(|ui| {
                    let _ = ui.button("Apply");
                    ui.painter().circle_filled(
                        egui::pos2(300.3, 200.7),
                        40.2,
                        egui::Color32::from_rgba_unmultiplied(80, 220, 60, 140),
                    );
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(egui::pos2(280.0, 190.0), egui::vec2(60.0, 30.0)),
                        4.0,
                        egui::Color32::from_rgba_unmultiplied(200, 40, 40, 120),
                    );
                }),
            ];
            let mut incremental =
                EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false);
            let mut reference = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false);
            let mut damage = Damage::default();
            let mut pixels = vec![[0u8; 4]; size[0] * size[1]];
            let mut partial_frames = 0;
            for (n, step) in steps.iter().enumerate() {
                // Settle so text layout and the font atlas are stable.
                let mut out = frame(&ctx, size, ppp, |ui| step(ui));
                let mut textures = std::mem::take(&mut out.textures_delta);
                for _ in 0..2 {
                    let mut again = frame(&ctx, size, ppp, |ui| step(ui));
                    textures.append(std::mem::take(&mut again.textures_delta));
                    out = again;
                }
                out.textures_delta = textures;
                let expected = full(&mut reference, &out, &ctx, size);
                let (primitives, prints) =
                    tessellate(&ctx, out.shapes.clone(), out.pixels_per_point);
                let fresh = n == 0 || !out.textures_delta.is_empty();
                let mut target = BufferMutRef::new(&mut pixels, size[0], size[1]);
                match damage.update(prints, out.pixels_per_point, size, fresh) {
                    None => {
                        fill(&mut target, [0, 0, size[0], size[1]]);
                        incremental.render_regions(
                            &mut target,
                            &primitives,
                            &out.textures_delta,
                            out.pixels_per_point,
                            None,
                        );
                    }
                    Some(regions) => {
                        partial_frames += 1;
                        for &region in &regions {
                            fill(&mut target, region);
                        }
                        incremental.render_regions(
                            &mut target,
                            &primitives,
                            &out.textures_delta,
                            out.pixels_per_point,
                            Some(&regions),
                        );
                    }
                }
                out.textures_delta.clear();
                let diffs: Vec<_> = pixels
                    .iter()
                    .zip(&expected)
                    .enumerate()
                    .filter(|(_, (a, b))| a != b)
                    .map(|(i, (a, b))| (i % size[0], i / size[0], *a, *b))
                    .collect();
                let worst = diffs
                    .iter()
                    .flat_map(|(_, _, a, b)| (0..4).map(move |c| a[c].abs_diff(b[c])))
                    .max()
                    .unwrap_or(0);
                // The rasterizer steps colours and UVs in floating point from
                // the clipped start of each triangle, so a region edge through
                // a triangle can round a channel by one step. Missed or stale
                // damage shows up as much larger differences.
                assert!(
                    worst <= 1,
                    "step {n} at {ppp}x: {} pixels differ from a full repaint, worst channel {worst}: {:?}",
                    diffs.len(),
                    &diffs[..diffs.len().min(8)]
                );
            }
            assert!(
                partial_frames >= 2,
                "damage tracking never repainted partially"
            );
        }
    }

    /// Cost of an animated studio-like page: ~250 small convex shapes with
    /// translucent glows and labels over 1200x700 points at 1.5x, changing
    /// every frame. Run with `cargo test --release -- --ignored animated`.
    #[test]
    #[ignore]
    fn animated_page_frame_cost() {
        let size = [1800, 1050];
        let ppp = 1.5;
        let ctx = Context::default();
        let mut renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra).with_caching(false);
        let mut damage = Damage::default();
        let mut pixels = vec![[0u8; 4]; size[0] * size[1]];
        let scene = |ui: &mut Ui, t: f32| {
            let painter = ui.painter();
            for row in 0..10 {
                for col in 0..25 {
                    let phase = t * 2.0 + (row * 25 + col) as f32 * 0.21;
                    let hue = (phase * 0.1).fract();
                    let colour = egui::Color32::from(egui::ecolor::Hsva::new(hue, 0.9, 1.0, 1.0));
                    let centre = egui::pos2(40.0 + col as f32 * 46.0, 60.0 + row as f32 * 62.0);
                    painter.circle_filled(centre, 22.0, colour.gamma_multiply(0.25));
                    painter.rect_filled(
                        egui::Rect::from_center_size(centre, egui::vec2(30.0, 30.0)),
                        6.0,
                        colour,
                    );
                }
            }
            ui.label(format!("Wave · {:.2}", t));
        };
        let frames = 120;
        let mut spent = [Duration::ZERO; 3];
        for n in 0..frames + 10 {
            let t = n as f32 * 0.03;
            let mut out = frame(&ctx, size, ppp, |ui| scene(ui, t));
            let start = Instant::now();
            let (primitives, prints) = tessellate(&ctx, out.shapes.clone(), out.pixels_per_point);
            let tessellated = Instant::now();
            let fresh = n == 0 || !out.textures_delta.is_empty();
            let regions = damage.update(prints, out.pixels_per_point, size, fresh);
            let tracked = Instant::now();
            let mut target = BufferMutRef::new(&mut pixels, size[0], size[1]);
            match &regions {
                None => {
                    fill(&mut target, [0, 0, size[0], size[1]]);
                    renderer.render_regions(
                        &mut target,
                        &primitives,
                        &out.textures_delta,
                        ppp,
                        None,
                    );
                }
                Some(regions) => {
                    for &region in regions {
                        fill(&mut target, region);
                    }
                    renderer.render_regions(
                        &mut target,
                        &primitives,
                        &out.textures_delta,
                        ppp,
                        Some(regions),
                    );
                }
            }
            out.textures_delta.clear();
            if n >= 10 {
                spent[0] += tessellated - start;
                spent[1] += tracked - tessellated;
                spent[2] += tracked.elapsed();
            }
        }
        let per = |d: Duration| d.as_secs_f64() * 1000.0 / frames as f64;
        let total = per(spent[0]) + per(spent[1]) + per(spent[2]);
        println!(
            "per frame: tessellate+fingerprint {:.2} ms, damage {:.2} ms, raster {:.2} ms; at 30 ms frames that is {:.0}% of one core (egui layout not included)",
            per(spent[0]),
            per(spent[1]),
            per(spent[2]),
            total / 30.0 * 100.0
        );
    }

    #[test]
    fn merged_regions_never_overlap() {
        let mut regions = vec![
            [0, 0, 10, 10],
            [5, 5, 20, 20],
            [30, 30, 40, 40],
            [19, 0, 25, 3],
        ];
        merge(&mut regions);
        for (i, a) in regions.iter().enumerate() {
            for b in &regions[i + 1..] {
                assert!(
                    !(a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]),
                    "{a:?} overlaps {b:?}"
                );
            }
        }
        assert!(regions.contains(&[30, 30, 40, 40]));
    }
}
