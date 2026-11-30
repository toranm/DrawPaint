//! Event loop glue between the window, the UI, input and the session.

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use dp_input::{NativePen, PointerSample};
use dp_ui::{PointerInfo, Tool, UiState};
use glam::{vec2, Vec2};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Window, WindowId};

use crate::gestures::Gesture;
use crate::gpu::Gpu;
use crate::pointer::{PointerInput, TouchAction};
use crate::session::{Combine, PointerContext, Session};

const WORKSPACE_BACKGROUND: wgpu::Color = wgpu::Color { r: 0.16, g: 0.16, b: 0.17, a: 1.0 };
const ZOOM_PER_WHEEL_LINE: f32 = 1.15;
/// How much one press of Ctrl with + or - changes the zoom.
const ZOOM_PER_KEY: f32 = 1.25;
const ROTATION_PER_WHEEL_LINE: f32 = std::f32::consts::PI / 36.0;
/// Pixels of touchpad scroll treated as one wheel line.
const PIXELS_PER_WHEEL_LINE: f32 = 40.0;
const BRUSH_SIZE_STEP: f32 = 1.15;
const AUTOSAVE_RETRY: Duration = Duration::from_secs(1);

pub fn run() -> anyhow::Result<()> {
    let event_loop = EventLoop::new().context("create event loop")?;
    let mut app = App::default();
    event_loop.run_app(&mut app).context("run event loop")?;
    match app.error.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[derive(Default)]
struct App {
    state: Option<State>,
    error: Option<anyhow::Error>,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return;
        }
        match State::new(event_loop) {
            Ok(state) => self.state = Some(state),
            Err(error) => {
                self.error = Some(error);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        if let Some(state) = &mut self.state {
            state.window_event(event);
            if state.session.exit_requested() {
                event_loop.exit();
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(state) = &mut self.state {
            state.about_to_wait(event_loop);
        }
    }
}

/// Largest side of a reference image. It is only looked at, so there is no
/// point in holding more than a screen can show.
const REFERENCE_MAX_SIDE: u32 = 8192;
/// Largest palette file read. Real ones are a few kilobytes.
const MAX_PALETTE_BYTES: u64 = 1024 * 1024;

/// The picture shown in the reference window.
struct Reference {
    texture: egui::TextureHandle,
    size: [u32; 2],
    /// Straight RGBA8.
    pixels: Vec<u8>,
}

impl Reference {
    fn load(ctx: &egui::Context, path: &std::path::Path, max_side: u32) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        let image =
            dp_io::import_image(path, max_side).with_context(|| format!("open {}", path.display()))?;
        let size = [image.width, image.height];
        let color_image =
            egui::ColorImage::from_rgba_premultiplied([size[0] as usize, size[1] as usize], &image.pixels);
        let texture = ctx.load_texture("reference", color_image, egui::TextureOptions::LINEAR);
        // Colours are picked from the straight values.
        let mut pixels = image.pixels;
        for pixel in pixels.chunks_exact_mut(4) {
            let alpha = u32::from(pixel[3]);
            if alpha > 0 && alpha < 255 {
                for channel in &mut pixel[..3] {
                    *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
                }
            }
        }
        Ok(Self { texture, size, pixels })
    }
}

/// A gradient the user saved, as it is kept on disk.
#[derive(serde::Serialize, serde::Deserialize)]
struct SavedGradient {
    name: String,
    gradient: dp_core::Gradient,
}

fn gradients_json(gradients: &[(String, dp_core::Gradient)]) -> String {
    let saved: Vec<SavedGradient> = gradients
        .iter()
        .map(|(name, gradient)| SavedGradient { name: name.clone(), gradient: *gradient })
        .collect();
    serde_json::to_string_pretty(&saved).expect("gradients serialize to JSON")
}

/// The gradients saved by an earlier run. A missing or damaged file gives
/// none: they are a convenience, not work that could be lost.
fn load_gradients(file: &std::path::Path) -> Vec<(String, dp_core::Gradient)> {
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    match serde_json::from_str::<Vec<SavedGradient>>(&text) {
        Ok(saved) => saved
            .into_iter()
            .take(UiState::MAX_GRADIENTS)
            .map(|saved| (saved.name.chars().filter(|c| !c.is_control()).take(32).collect(), saved.gradient))
            .collect(),
        Err(error) => {
            tracing::warn!("could not read the saved gradients: {error}");
            Vec::new()
        }
    }
}

fn read_palette(path: &std::path::Path) -> anyhow::Result<dp_core::Palette> {
    use anyhow::Context as _;
    let size = std::fs::metadata(path).with_context(|| format!("read {}", path.display()))?.len();
    anyhow::ensure!(size <= MAX_PALETTE_BYTES, "{} is too large to be a palette", path.display());
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    dp_core::Palette::from_gpl(&text).with_context(|| format!("{} is not a GIMP palette", path.display()))
}

/// A recent drawing as the gallery shows it.
struct GalleryEntry {
    path: std::path::PathBuf,
    name: String,
    texture: Option<egui::TextureHandle>,
}

enum Drag {
    None,
    Pan { last: Vec2 },
}

struct State {
    window: Arc<Window>,
    gpu: Gpu,
    egui_ctx: egui::Context,
    egui_state: egui_winit::State,
    egui_renderer: egui_wgpu::Renderer,

    session: Session,
    ui: UiState,
    /// Where the user's brushes are kept between runs.
    brushes_file: Option<std::path::PathBuf>,
    /// Where the user's palette is kept between runs.
    palette_file: Option<std::path::PathBuf>,
    /// Where the user's gradients are kept between runs.
    gradients_file: Option<std::path::PathBuf>,
    reference: Option<Reference>,
    /// The flattened picture as textures egui can draw, for the navigator,
    /// with the document they belong to.
    navigator: Option<(u64, [egui::TextureId; 2])>,
    gallery: Vec<GalleryEntry>,
    /// Canvas area in physical pixels, from the last UI pass.
    canvas_rect: egui::Rect,
    /// Window title last sent to the system.
    title: String,

    pointer: PointerInput,
    samples: Vec<PointerSample>,
    drag: Drag,
    modifiers: ModifiersState,
    space_held: bool,
    repaint_at: Option<Instant>,
}

impl State {
    fn new(event_loop: &ActiveEventLoop) -> anyhow::Result<Self> {
        // The same artwork as the executable's icon, as raw RGBA.
        const ICON_SIDE: u32 = 64;
        let icon_pixels = include_bytes!("../../../assets/icon-64.rgba").to_vec();
        let icon = winit::window::Icon::from_rgba(icon_pixels, ICON_SIDE, ICON_SIDE).ok();
        let attributes = Window::default_attributes()
            .with_title("DrawPaint")
            .with_window_icon(icon)
            .with_inner_size(LogicalSize::new(1280.0, 800.0));
        let window = Arc::new(event_loop.create_window(attributes).context("create window")?);
        let gpu = Gpu::new(window.clone(), event_loop.owned_display_handle())?;

        let egui_ctx = egui::Context::default();
        // Ctrl with + and - zooms the canvas, not the panels around it.
        egui_ctx.options_mut(|options| options.zoom_with_keyboard = false);
        dp_ui::icons::install(&egui_ctx);
        let egui_state = egui_winit::State::new(
            egui_ctx.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        let egui_renderer =
            egui_wgpu::Renderer::new(&gpu.device, gpu.config.format, egui_wgpu::RendererOptions::default());

        let mut session = Session::new(&gpu.device, &gpu.queue, gpu.config.format)?;
        if let Some(dir) = crate::autosave::data_dir() {
            session.enable_recent(&dir.join("recent.json"));
        }
        // A document or image passed on the command line opens at startup;
        // otherwise the recent drawings are offered.
        let opened = std::env::args_os().nth(1);
        if let Some(path) = &opened {
            session.open_at_startup(std::path::Path::new(path));
        }
        let mut ui = UiState { home_open: opened.is_none(), ..Default::default() };
        let brushes_file = crate::autosave::data_dir().map(|dir| dir.join("brushes.json"));
        if let Some(file) = &brushes_file {
            crate::brushes::load(&mut ui.library, file);
        }
        let gradients_file = crate::autosave::data_dir().map(|dir| dir.join("gradients.json"));
        if let Some(file) = &gradients_file {
            ui.gradients = load_gradients(file);
        }
        let palette_file = crate::autosave::data_dir().map(|dir| dir.join("palette.gpl"));
        let saved_palette = palette_file.as_ref().and_then(|file| std::fs::read_to_string(file).ok());
        if let Some(palette) = saved_palette.and_then(|text| dp_core::Palette::from_gpl(&text)) {
            ui.palette = palette;
        }
        match crate::autosave::default_dir() {
            Some(dir) => session.enable_autosave(&dir),
            None => tracing::warn!("no user data folder found; recovery copies are disabled"),
        }
        // Timelapse frames are scratch data until the document is saved.
        session.enable_timelapse(&std::env::temp_dir().join("DrawPaint").join("timelapse"));
        let native_pen = NativePen::install(&window);
        tracing::info!(native_pen = native_pen.is_some(), "pointer input ready");

        Ok(Self {
            window,
            gpu,
            egui_ctx,
            egui_state,
            egui_renderer,
            session,
            ui,
            brushes_file,
            palette_file,
            gradients_file,
            reference: None,
            navigator: None,
            gallery: Vec::new(),
            canvas_rect: egui::Rect::NOTHING,
            title: String::new(),
            pointer: PointerInput::new(native_pen),
            samples: Vec::new(),
            drag: Drag::None,
            modifiers: ModifiersState::empty(),
            space_held: false,
            repaint_at: None,
        })
    }

    fn window_event(&mut self, event: WindowEvent) {
        // Pen samples are captured by the native hook before winit sees the
        // message, so they are always ahead of the event handled here.
        self.pointer.poll_native(&mut self.samples);

        let response = self.egui_state.on_window_event(&self.window, &event);
        // egui asks for a repaint after every event, including the redraw
        // itself; honouring that one would redraw forever.
        if response.repaint && event != WindowEvent::RedrawRequested {
            self.window.request_redraw();
        }

        match event {
            WindowEvent::CloseRequested => {
                self.session.request_close();
                self.window.request_redraw();
            }
            WindowEvent::Resized(size) => {
                self.gpu.resize(size.width, size.height);
                self.window.request_redraw();
            }
            WindowEvent::RedrawRequested => self.redraw(),
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput { event, .. } => {
                let pressed = event.state == ElementState::Pressed;
                if event.logical_key == Key::Named(NamedKey::Space) {
                    self.space_held = pressed;
                } else if pressed && !self.egui_ctx.egui_wants_keyboard_input() && !self.session.is_blocked()
                {
                    self.shortcut(&event.logical_key, event.repeat);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let pos = vec2(position.x as f32, position.y as f32);
                if let Drag::Pan { last } = &mut self.drag {
                    self.session.view.pan(pos - *last);
                    *last = pos;
                    self.window.request_redraw();
                }
                self.pointer.cursor_moved(pos, &mut self.samples);
            }
            WindowEvent::MouseInput { button, state, .. } => {
                let pressed = state == ElementState::Pressed;
                let pans = button == MouseButton::Middle || (button == MouseButton::Left && self.space_held);
                let free = !self.session.is_painting() && self.is_over_canvas(self.pointer.cursor());
                if pressed && pans && free {
                    self.drag = Drag::Pan { last: self.pointer.cursor() };
                } else if !pressed && matches!(self.drag, Drag::Pan { .. }) {
                    self.drag = Drag::None;
                } else {
                    self.pointer.mouse_button(button, state, &mut self.samples);
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let (x, y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (x, y),
                    MouseScrollDelta::PixelDelta(p) => {
                        (p.x as f32 / PIXELS_PER_WHEEL_LINE, p.y as f32 / PIXELS_PER_WHEEL_LINE)
                    }
                };
                // Some platforms turn Shift + wheel into horizontal scrolling.
                let lines = if y != 0.0 { y } else { x };
                let anchor = self.pointer.cursor();
                if self.is_over_canvas(anchor) {
                    if self.modifiers.shift_key() {
                        self.session.view.rotate_about(anchor, lines * ROTATION_PER_WHEEL_LINE);
                    } else {
                        self.session.view.zoom_about(anchor, ZOOM_PER_WHEEL_LINE.powf(lines));
                    }
                    self.window.request_redraw();
                }
            }
            WindowEvent::Touch(touch) => {
                let action = self.pointer.touch(&touch, &mut self.samples);
                if let Some(action) = action.filter(|_| !self.session.is_blocked()) {
                    self.touch_action(action);
                }
            }
            _ => {}
        }
        self.process_samples();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.pointer.poll_native(&mut self.samples);
        self.process_samples();
        self.session.background_tick();

        if self.repaint_at.is_some_and(|at| at <= Instant::now()) {
            self.repaint_at = None;
            self.window.request_redraw();
        }
        // A recovery copy that is due but had to be skipped (mid-stroke, or
        // the previous one is still being written) is retried shortly rather
        // than spinning the loop.
        let retry = Instant::now() + AUTOSAVE_RETRY;
        let autosave_at = self.session.background_due().map(|due| due.max(retry));
        // Sleep until whichever comes first: a repaint or a recovery copy.
        let wake_at = [self.repaint_at, autosave_at].into_iter().flatten().min();
        event_loop.set_control_flow(match wake_at {
            Some(at) => ControlFlow::WaitUntil(at),
            None => ControlFlow::Wait,
        });
    }

    fn touch_action(&mut self, action: TouchAction) {
        use dp_ui::Action;
        match action {
            TouchAction::CancelStroke => self.session.cancel_stroke(),
            TouchAction::Gesture(Gesture::View { from, to, zoom, rotation }) => {
                // The canvas follows the point between the two fingers.
                let view = &mut self.session.view;
                view.pan(to - from);
                view.zoom_about(to, zoom);
                view.rotate_about(to, rotation);
            }
            TouchAction::Gesture(Gesture::Tap { fingers: 2 }) => {
                self.session.apply(Action::Undo, self.canvas_rect);
            }
            TouchAction::Gesture(Gesture::Tap { fingers: 3 }) => {
                self.session.apply(Action::Redo, self.canvas_rect);
            }
            TouchAction::Gesture(Gesture::Tap { .. }) => {}
        }
        self.window.request_redraw();
    }

    fn shortcut(&mut self, key: &Key, repeat: bool) {
        use dp_ui::Action;
        let named = match key {
            Key::Named(NamedKey::Delete) => Some(Action::ClearSelected),
            Key::Named(NamedKey::Enter) if self.session.is_transforming() => Some(Action::ApplyTransform),
            Key::Named(NamedKey::Escape) if self.session.is_transforming() => Some(Action::CancelTransform),
            Key::Named(NamedKey::Enter) if self.session.is_filtering() => Some(Action::ApplyFilter),
            Key::Named(NamedKey::Escape) if self.session.is_filtering() => Some(Action::CancelFilter),
            _ => None,
        };
        if let Some(action) = named.filter(|_| !repeat) {
            self.session.apply(action, self.canvas_rect);
            self.window.request_redraw();
            return;
        }
        let Key::Character(text) = key else { return };
        let text = text.to_lowercase();
        let (ctrl, shift) = (self.modifiers.control_key(), self.modifiers.shift_key());
        let action = match (ctrl, shift, text.as_str()) {
            (true, false, "z") => Some(Action::Undo),
            (true, false, "y") | (true, true, "z") => Some(Action::Redo),
            _ if repeat => None,
            (true, false, "s") => Some(Action::Save),
            (true, true, "s") => Some(Action::SaveAs),
            (true, false, "o") => Some(Action::Open),
            (true, false, "e") => Some(Action::Export),
            (true, false, "0") => Some(Action::FitView),
            (true, false, "1") => Some(Action::ActualSize),
            // With or without Shift, since "+" needs it on many keyboards.
            (true, _, "+" | "=") => Some(Action::Zoom(ZOOM_PER_KEY)),
            (true, _, "-" | "_") => Some(Action::Zoom(1.0 / ZOOM_PER_KEY)),
            (true, false, "t") => Some(Action::BeginTransform),
            (true, false, "c") => Some(Action::Copy),
            (true, false, "x") => Some(Action::Cut),
            (true, false, "v") => Some(Action::Paste),
            (true, false, "a") => Some(Action::SelectAll),
            (true, false, "d") => Some(Action::Deselect),
            (true, true, "i") => Some(Action::InvertSelection),
            (true, false, "n") => {
                let document = self.session.document();
                self.ui.new_canvas = Some(dp_ui::NewCanvas::like(document));
                None
            }
            _ => None,
        };
        if let Some(action) = action {
            self.session.apply(action, self.canvas_rect);
        } else if !ctrl {
            match text.as_str() {
                "[" => self.ui.brush.size = (self.ui.brush.size / BRUSH_SIZE_STEP).max(1.0),
                "]" => self.ui.brush.size = (self.ui.brush.size * BRUSH_SIZE_STEP).min(500.0),
                "b" if !repeat => self.ui.select_preset(0),
                "g" if !repeat => self.ui.tool = Tool::Fill,
                "d" if !repeat => self.ui.tool = Tool::Gradient,
                "u" if !repeat => self.ui.tool = Tool::Shape,
                "m" if !repeat => self.ui.tool = Tool::SelectRect,
                "l" if !repeat => self.ui.tool = Tool::SelectLasso,
                "w" if !repeat => self.ui.tool = Tool::SelectWand,
                "e" if !repeat => {
                    let eraser = self.ui.library.presets().iter().position(|p| p.params.erase);
                    if let Some(eraser) = eraser {
                        self.ui.select_preset(eraser);
                    }
                }
                _ => return,
            }
        }
        self.window.request_redraw();
    }

    /// Whether a window position (physical pixels) is on the canvas area and
    /// not covered by a popup or other floating UI.
    fn is_over_canvas(&self, pos: Vec2) -> bool {
        let pos = egui::pos2(pos.x, pos.y);
        if !self.canvas_rect.contains(pos) || self.session.is_blocked() || self.ui.home_open {
            return false;
        }
        let points = pos / self.egui_ctx.pixels_per_point();
        self.egui_ctx.layer_id_at(points).is_none_or(|layer| layer.order == egui::Order::Background)
    }

    /// Feeds queued pointer samples to the session.
    fn process_samples(&mut self) {
        if self.samples.is_empty() {
            return;
        }
        let samples = std::mem::take(&mut self.samples);
        let panning = matches!(self.drag, Drag::Pan { .. }) || self.space_held;
        for sample in &samples {
            let context = PointerContext {
                may_start: !panning && self.is_over_canvas(sample.pos),
                pick_color: self.modifiers.alt_key(),
                combine: if self.modifiers.shift_key() {
                    Combine::Add
                } else if self.modifiers.control_key() {
                    Combine::Subtract
                } else {
                    Combine::Replace
                },
                free_scale: self.modifiers.shift_key(),
                constrain: self.modifiers.shift_key(),
            };
            self.session.pointer(sample, context, &mut self.ui);
        }
        // Reuse the allocation for the next batch.
        self.samples = samples;
        self.samples.clear();
        // The pointer readout and brush outline change with every sample.
        self.window.request_redraw();
    }

    /// Asks for an image and shows it in the reference window.
    fn open_reference(&mut self) {
        let dialog = rfd::FileDialog::new().add_filter("Imágenes", &["png", "jpg", "jpeg", "gif"]);
        let Some(path) = dialog.pick_file() else { return };
        let max_side = self.gpu.device.limits().max_texture_dimension_2d.min(REFERENCE_MAX_SIDE);
        let loaded = Reference::load(&self.egui_ctx, &path, max_side);
        if let Some(reference) = self.session.report_outcome(loaded) {
            self.reference = Some(reference);
            self.ui.reference_open = true;
        }
    }

    fn import_palette(&mut self) {
        let dialog = rfd::FileDialog::new().add_filter("Paleta de GIMP", &["gpl"]);
        let Some(path) = dialog.pick_file() else { return };
        let palette = read_palette(&path);
        if let Some(palette) = self.session.report_outcome(palette) {
            self.ui.palette = palette;
            self.ui.palette_dirty = true;
        }
    }

    fn export_palette(&mut self) {
        let dialog =
            rfd::FileDialog::new().add_filter("Paleta de GIMP", &["gpl"]).set_file_name("Paleta.gpl");
        let Some(mut path) = dialog.save_file() else { return };
        if path.extension().is_none() {
            path.set_extension("gpl");
        }
        let name = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("DrawPaint").to_owned();
        let written = crate::brushes::write_atomically(&path, &self.ui.palette.to_gpl(&name));
        self.session.report_outcome(written);
    }

    /// Writes the saved gradients to disk when they have changed.
    fn store_gradients(&mut self) {
        if !std::mem::take(&mut self.ui.gradients_dirty) {
            return;
        }
        let Some(file) = &self.gradients_file else { return };
        let stored = crate::brushes::write_atomically(file, &gradients_json(&self.ui.gradients));
        self.session.report_outcome(stored);
    }

    /// Writes the palette to disk when it has changed.
    fn store_palette(&mut self) {
        if !std::mem::take(&mut self.ui.palette_dirty) {
            return;
        }
        let Some(file) = &self.palette_file else { return };
        let stored = crate::brushes::write_atomically(file, &self.ui.palette.to_gpl("DrawPaint"));
        self.session.report_outcome(stored);
    }

    /// Asks for an image and makes it the tip or the paper of the brush.
    fn import_texture(&mut self, used_as: dp_brush::TextureUse) {
        let dialog = rfd::FileDialog::new().add_filter("Imágenes", &["png", "jpg", "jpeg", "gif"]);
        let Some(path) = dialog.pick_file() else { return };
        let imported = crate::brushes::import_texture(&path, used_as);
        let Some(id) = self.session.report_outcome(imported) else { return };
        match used_as {
            dp_brush::TextureUse::Tip => self.ui.brush.tip = dp_brush::BrushTip::Texture(id),
            dp_brush::TextureUse::Paper => {
                self.ui.brush.paper = id;
                if self.ui.brush.grain == 0.0 {
                    self.ui.brush.grain = 0.6;
                }
            }
        }
        // The user's textures are kept in the same file as their brushes.
        self.ui.library_dirty = true;
    }

    fn import_brushes(&mut self) {
        let dialog = rfd::FileDialog::new().add_filter("Pinceles de DrawPaint", &[crate::brushes::EXTENSION]);
        let Some(path) = dialog.pick_file() else { return };
        let imported = crate::brushes::import(&mut self.ui.library, &path);
        if let Some(Some(index)) = self.session.report_outcome(imported) {
            self.ui.select_preset(index);
            self.ui.library_dirty = true;
        }
    }

    fn export_brush(&mut self, index: usize) {
        let Some(preset) = self.ui.library.presets().get(index) else { return };
        let dialog = rfd::FileDialog::new()
            .add_filter("Pinceles de DrawPaint", &[crate::brushes::EXTENSION])
            .set_file_name(format!("{}.{}", preset.name, crate::brushes::EXTENSION));
        let Some(mut path) = dialog.save_file() else { return };
        if path.extension().is_none() {
            path.set_extension(crate::brushes::EXTENSION);
        }
        let exported = crate::brushes::export(&self.ui.library, index, &path);
        self.session.report_outcome(exported);
    }

    /// Writes the user's brushes to disk when they have changed.
    fn store_brushes(&mut self) {
        if !std::mem::take(&mut self.ui.library_dirty) {
            return;
        }
        let Some(file) = &self.brushes_file else { return };
        let stored = crate::brushes::store(&self.ui.library, file);
        self.session.report_outcome(stored);
    }

    /// Keeps the gallery entries in step with the list of recent drawings,
    /// reading thumbnails only when the list changes.
    fn refresh_gallery(&mut self) {
        let recent = self.session.recent();
        if self.gallery.iter().map(|entry| &entry.path).eq(recent.iter()) {
            return;
        }
        self.gallery = recent
            .iter()
            .map(|path| {
                let name =
                    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                // A drawing without a readable preview still gets its entry.
                let texture = dp_io::read_thumbnail(path).ok().flatten().map(|thumbnail| {
                    let size = [thumbnail.width as usize, thumbnail.height as usize];
                    let image = egui::ColorImage::from_rgba_unmultiplied(size, &thumbnail.pixels);
                    self.egui_ctx.load_texture(name.clone(), image, egui::TextureOptions::LINEAR)
                });
                GalleryEntry { path: path.clone(), name, texture }
            })
            .collect();
    }

    /// Keeps the navigator's textures those of the open document.
    fn refresh_navigator(&mut self) {
        let serial = self.session.document_serial();
        if self.navigator.is_some_and(|(shown, _)| shown == serial) {
            return;
        }
        if let Some((_, textures)) = self.navigator.take() {
            for texture in textures {
                self.egui_renderer.free_texture(&texture);
            }
        }
        let (views, _) = self.session.composite_views();
        let device = &self.gpu.device;
        let textures = views
            .map(|view| self.egui_renderer.register_native_texture(device, view, wgpu::FilterMode::Linear));
        self.navigator = Some((serial, textures));
    }

    fn redraw(&mut self) {
        self.refresh_gallery();
        self.refresh_navigator();
        let pixels_per_point = egui_winit::pixels_per_point(&self.egui_ctx, &self.window);
        let last = self.pointer.last_sample();
        let pointer_info = PointerInfo {
            native_pen_backend: self.pointer.has_native_pen(),
            device: last.map(|s| s.device),
            pressure: last.map_or(0.0, |s| s.pressure),
            tilt_degrees: last.map_or([0.0; 2], |s| s.tilt.to_array()),
            samples_per_second: self.pointer.samples_per_second(),
        };
        let max_side = dp_render::CanvasRenderer::max_side(&self.gpu.device);
        let cursor = self.pointer.cursor();
        let show_outline = self.is_over_canvas(cursor) && !matches!(self.drag, Drag::Pan { .. });

        let raw_input = self.egui_state.take_egui_input(&self.window);
        let mut ui_output = None;
        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
            let gallery: Vec<dp_ui::GalleryItem<'_>> = self
                .gallery
                .iter()
                .map(|entry| dp_ui::GalleryItem {
                    name: &entry.name,
                    thumbnail: entry
                        .texture
                        .as_ref()
                        .map(|texture| (texture.id(), texture.size_vec2().into())),
                })
                .collect();
            let mut frame = self.session.frame(pointer_info, max_side);
            frame.gallery = &gallery;
            let area = self.canvas_rect;
            let corners = [area.left_top(), area.right_top(), area.right_bottom(), area.left_bottom()];
            frame.navigator = self.navigator.map(|(_, textures)| dp_ui::Navigator {
                texture: textures[self.session.composite_views().1],
                view: corners
                    .map(|corner| self.session.view.to_canvas(glam::vec2(corner.x, corner.y)).to_array()),
            });
            frame.reference = self.reference.as_ref().map(|reference| dp_ui::ReferenceImage {
                texture: reference.texture.id(),
                size: reference.size,
                pixels: &reference.pixels,
            });
            ui_output = Some(dp_ui::show(ui, &mut self.ui, &frame));
            // Overlays stay on the canvas area: guide lines reach far past it.
            let canvas_area = ui_output.as_ref().map_or(egui::Rect::EVERYTHING, |output| output.canvas_rect);
            let painter = ui.ctx().layer_painter(egui::LayerId::background()).with_clip_rect(canvas_area);
            let to_screen = |point: &Vec2| {
                let point = self.session.view.to_screen(*point) / pixels_per_point;
                egui::pos2(point.x, point.y)
            };
            let overlay = self.session.guide_overlay(self.ui.tool);
            let guide_lines = [
                (&overlay.symmetry, egui::Color32::from_rgb(60, 200, 230)),
                (&overlay.ruler, egui::Color32::from_rgb(250, 160, 60)),
            ];
            for (lines, color) in guide_lines {
                for line in lines {
                    let points: Vec<egui::Pos2> = line.iter().map(to_screen).collect();
                    painter
                        .add(egui::Shape::line(points.clone(), (2.5, egui::Color32::from_black_alpha(90))));
                    painter.add(egui::Shape::line(points, (1.0, color)));
                }
            }
            for (handle, anchor) in &overlay.handles {
                let handle = to_screen(handle);
                if let Some(anchor) = anchor {
                    painter.line_segment([to_screen(anchor), handle], (1.0, egui::Color32::WHITE));
                }
                let fill = if anchor.is_some() {
                    egui::Color32::from_rgb(90, 170, 255)
                } else {
                    egui::Color32::WHITE
                };
                painter.circle_filled(handle, 6.0, fill);
                painter.circle_stroke(handle, 6.0, (1.0, egui::Color32::BLACK));
            }
            for outline in self.session.drag_preview() {
                // What is being dragged out, drawn in screen space.
                let points: Vec<egui::Pos2> = outline.iter().map(to_screen).collect();
                painter.add(egui::Shape::closed_line(points.clone(), (2.0, egui::Color32::BLACK)));
                painter.add(egui::Shape::closed_line(points, (1.0, egui::Color32::WHITE)));
            }
            if let Some(corners) = self.session.transform_outline() {
                // Box and corner handles of the content being transformed.
                let corners: Vec<egui::Pos2> = corners
                    .iter()
                    .map(|corner| self.session.view.to_screen(*corner) / pixels_per_point)
                    .map(|corner| egui::pos2(corner.x, corner.y))
                    .collect();
                painter.add(egui::Shape::closed_line(corners.clone(), (2.0, egui::Color32::BLACK)));
                painter.add(egui::Shape::closed_line(corners.clone(), (1.0, egui::Color32::WHITE)));
                // The rotation handle, joined to the middle of the top edge.
                if let Some(knob) = self.session.transform_rotate_handle() {
                    let knob = self.session.view.to_screen(knob) / pixels_per_point;
                    let knob = egui::pos2(knob.x, knob.y);
                    let top = corners[0].lerp(corners[1], 0.5);
                    painter.line_segment([top, knob], (2.0, egui::Color32::BLACK));
                    painter.line_segment([top, knob], (1.0, egui::Color32::WHITE));
                    painter.circle_filled(knob, 6.0, egui::Color32::from_rgb(90, 170, 255));
                    painter.circle_stroke(knob, 6.0, (1.0, egui::Color32::BLACK));
                }
                for corner in corners {
                    painter.circle_filled(corner, 5.0, egui::Color32::WHITE);
                    painter.circle_stroke(corner, 5.0, (1.0, egui::Color32::BLACK));
                }
            }
            let brushing = self.ui.tool == Tool::Brush && !self.session.is_transforming();
            if show_outline && brushing {
                // Brush outline at the cursor, at its on-canvas size.
                let radius = self.ui.brush.size * 0.5 * self.session.view.zoom / pixels_per_point;
                let center = egui::pos2(cursor.x, cursor.y) / pixels_per_point;
                painter.circle_stroke(center, radius + 1.0, (1.0, egui::Color32::from_black_alpha(160)));
                painter.circle_stroke(center, radius, (1.0, egui::Color32::from_white_alpha(220)));
            }
        });
        self.egui_state.handle_platform_output(&self.window, full_output.platform_output);

        if let Some(output) = ui_output {
            self.canvas_rect = output.canvas_rect * pixels_per_point;
            for action in output.actions {
                match action {
                    dp_ui::Action::ImportBrushes => self.import_brushes(),
                    dp_ui::Action::ImportTexture(used_as) => self.import_texture(used_as),
                    dp_ui::Action::OpenReference => self.open_reference(),
                    dp_ui::Action::ImportPalette => self.import_palette(),
                    dp_ui::Action::ExportPalette => self.export_palette(),
                    dp_ui::Action::ExportBrush(index) => self.export_brush(index),
                    action => self.session.apply(action, self.canvas_rect),
                }
            }
        }
        self.store_brushes();
        self.store_palette();
        self.store_gradients();
        self.session.fit_if_pending(self.canvas_rect);
        let title = self.session.window_title();
        if title != self.title {
            self.window.set_title(&title);
            self.title = title;
        }

        let paint_jobs = self.egui_ctx.tessellate(full_output.shapes, pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.gpu.config.width, self.gpu.config.height],
            pixels_per_point,
        };
        let Gpu { device, queue, .. } = &self.gpu;
        // egui requires every texture delta to be consumed, not just read.
        let mut textures = full_output.textures_delta;
        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui_renderer.update_texture(device, queue, id, delta);
            }
        }

        let mut encoder = device.create_command_encoder(&Default::default());
        self.session.prepare_frame(&mut encoder, self.gpu.size());
        let egui_commands =
            self.egui_renderer.update_buffers(device, queue, &mut encoder, &paint_jobs, &screen);

        use wgpu::CurrentSurfaceTexture as Frame;
        let frame = match self.gpu.surface.get_current_texture() {
            Frame::Success(frame) => Some(frame),
            Frame::Suboptimal(frame) => {
                // Still drawable; pick up the new surface state next frame.
                self.window.request_redraw();
                Some(frame)
            }
            Frame::Outdated | Frame::Lost => {
                self.gpu.reconfigure();
                self.window.request_redraw();
                None
            }
            Frame::Timeout | Frame::Occluded => None,
            Frame::Validation => {
                tracing::error!("surface validation error while acquiring a frame");
                None
            }
        };

        if let Some(frame) = &frame {
            let target = frame.texture.create_view(&Default::default());
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("window"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(WORKSPACE_BACKGROUND),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.session.draw(&mut pass);
            self.egui_renderer.render(&mut pass, &paint_jobs, &screen);
        }

        // Canvas work is submitted even when no frame could be acquired.
        queue.submit(egui_commands.into_iter().chain([encoder.finish()]));
        if let Some(frame) = frame {
            self.window.pre_present_notify();
            queue.present(frame);
        }
        for id in textures.free.drain() {
            self.egui_renderer.free_texture(&id);
        }

        // Repaint when egui asks (animations, tooltips) and while the
        // samples-per-second readout is still decaying.
        let mut delay = full_output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map_or(Duration::MAX, |viewport| viewport.repaint_delay);
        if self.pointer.rate_is_settling() {
            delay = delay.min(Duration::from_millis(250));
        }
        self.repaint_at = Instant::now().checked_add(delay);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_gradients_survive_a_restart_and_bad_files_are_ignored() {
        let dir = std::env::temp_dir().join(format!("drawpaint-gradients-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("gradients.json");
        assert!(load_gradients(&file).is_empty(), "no file yet");

        let mut curved = dp_core::Gradient::PRESETS[1].1;
        let bent = dp_core::GradientStop { ease: dp_core::GradientStop::SMOOTH, ..curved.stops()[0] };
        curved.set_stop(0, bent);
        let gradients = vec![("Mío".to_owned(), curved), ("Gris".to_owned(), dp_core::Gradient::GRAYSCALE)];
        std::fs::write(&file, gradients_json(&gradients)).unwrap();
        assert_eq!(load_gradients(&file), gradients);

        // Written by hand without the curve, or with too few colours.
        let plain =
            r#"[{"name":"a","gradient":[{"position":0,"color":[0,0,0]},{"position":1,"color":[9,9,9]}]}]"#;
        std::fs::write(&file, plain).unwrap();
        assert_eq!(load_gradients(&file)[0].1.stops()[0].ease, dp_core::GradientStop::LINEAR);
        std::fs::write(&file, r#"[{"name":"a","gradient":[{"position":0,"color":[0,0,0]}]}]"#).unwrap();
        assert!(load_gradients(&file).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
