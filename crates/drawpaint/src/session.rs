//! The open document and everything that acts on it: painting, layers,
//! undo, files. Independent of the window and of egui's widgets.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use anyhow::Context as _;
use dp_brush::{Dab, StrokeBuilder};
use std::sync::Arc;

use dp_core::{
    Document, Edit, Filter, Guides, History, Layer, LayerId, Mask, Rect, Ruler, Shape, Snapshot,
    ViewTransform,
};
use dp_input::{DeviceKind, Phase, PointerSample};
use dp_render::{CanvasRenderer, Preview, StrokeStyle};
use dp_ui::{Action, FloodSettings, Frame, PointerInfo, TimelapseInfo, Tool, UiState};
use glam::{vec2, Affine2, Vec2};

use crate::autosave::{self, Autosave, Recovery};
use crate::timelapse::Recorder;

const DEFAULT_CANVAS_SIDE: u32 = 2048;
/// Memory the undo history may hold before dropping its oldest steps.
const HISTORY_BUDGET_BYTES: usize = 512 * 1024 * 1024;
const IMAGE_EXTENSIONS: [&str; 3] = ["png", "jpg", "jpeg"];
/// Formats of other programs that keep the layers.
const LAYERED_EXTENSIONS: [&str; 2] = [dp_io::PSD_EXTENSION, dp_io::ORA_EXTENSION];
/// How often a recovery copy is written while there are unsaved changes.
const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(120);
/// Shortest time between two timelapse frames. Quick strokes share a frame.
const TIMELAPSE_INTERVAL: Duration = Duration::from_secs(2);
/// How often a running background task is checked for completion.
const TASK_POLL: Duration = Duration::from_millis(250);
const GIF_SIDE: u32 = 720;
const GIF_MAX_FRAMES: usize = 400;
const GIF_FRAME_MS: u32 = 70;

/// A long operation running off the main thread. It resolves to a message
/// for the user.
struct Task {
    label: &'static str,
    worker: std::thread::JoinHandle<Result<String, String>>,
}

/// An operation that would lose unsaved changes and so may need the user's
/// confirmation first.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Guarded {
    New {
        width: u32,
        height: u32,
        background: [f32; 3],
    },
    Open,
    /// Open the drawing at this position of the recent list.
    OpenRecent(usize),
    Close,
}

/// How many recently used drawings are remembered.
const MAX_RECENT: usize = 24;

/// How a new selection combines with the existing one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Combine {
    #[default]
    Replace,
    Add,
    Subtract,
}

/// What the app knows about a pointer sample beyond the sample itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct PointerContext {
    /// Whether a stroke or tool action may begin at this sample: it is on
    /// the canvas and nothing else claims it.
    pub may_start: bool,
    /// Pick the colour under the pointer instead of using the tool.
    pub pick_color: bool,
    pub combine: Combine,
    /// While scaling a transform, change width and height independently.
    pub free_scale: bool,
    /// Keep shapes regular: squares, circles and lines at steps of 45°.
    pub constrain: bool,
}

/// Screen distance, in pixels, a stroke travels before it is decided which
/// of several rulers it follows.
const RULER_CHOICE_DISTANCE: f32 = 8.0;
/// Screen distance, in pixels, from a guide's centre to its angle handle.
const GUIDE_KNOB_DISTANCE: f32 = 72.0;

/// A handle of the rulers and symmetry that can be dragged on the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuideHandle {
    /// Of the ruler in this slot.
    RulerCenter(usize),
    RulerAngle(usize),
    SymmetryCenter,
    SymmetryAngle,
}

/// What to draw over the canvas to show the rulers and symmetry, in canvas
/// coordinates.
#[derive(Debug, Default)]
pub struct GuideOverlay {
    pub ruler: Vec<Vec<Vec2>>,
    pub symmetry: Vec<Vec<Vec2>>,
    /// Handles to drag, each with the centre it hangs from if it is an
    /// angle handle.
    pub handles: Vec<(Vec2, Option<Vec2>)>,
}

/// Screen distance, in pixels, within which a transform handle is grabbed.
const HANDLE_RADIUS: f32 = 14.0;
/// Screen distance, in pixels, from the box to its rotation handle.
const ROTATE_HANDLE_DISTANCE: f32 = 32.0;

/// Pixels copied from a layer, with where they came from.
struct Clipboard {
    /// Canvas rectangle the pixels were copied from.
    rect: Rect,
    /// Premultiplied RGBA8.
    pixels: Vec<u8>,
}
const MIN_TRANSFORM_SCALE: f32 = 0.01;

enum TransformDrag {
    Move {
        last: Vec2,
    },
    /// `start` is the grab point relative to the centre, before rotation.
    Scale {
        start: Vec2,
        start_scale: Vec2,
        free: bool,
    },
    Rotate {
        start_angle: f32,
        start_rotation: f32,
    },
}

/// Layer content lifted off the canvas while it is moved, scaled or rotated.
struct Transform {
    layer: LayerId,
    /// The whole layer as it was before the content was lifted.
    original: Vec<u8>,
    /// Size of the lifted content in pixels, including a transparent border.
    size: Vec2,
    /// Where the content's centre started, in canvas pixels.
    origin: Vec2,
    translation: Vec2,
    scale: Vec2,
    rotation: f32,
    drag: Option<TransformDrag>,
}

impl Transform {
    fn center(&self) -> Vec2 {
        self.origin + self.translation
    }

    /// Maps the lifted content's pixels to canvas pixels.
    fn matrix(&self) -> Affine2 {
        Affine2::from_scale_angle_translation(self.scale, self.rotation, self.center())
            * Affine2::from_translation(-self.size * 0.5)
    }

    fn is_identity(&self) -> bool {
        self.translation == Vec2::ZERO && self.scale == Vec2::ONE && self.rotation == 0.0
    }

    fn corners(&self) -> [Vec2; 4] {
        let matrix = self.matrix();
        [Vec2::ZERO, vec2(self.size.x, 0.0), self.size, vec2(0.0, self.size.y)]
            .map(|corner| matrix.transform_point2(corner))
    }

    /// The rotation handle: a knob beyond the middle of the box's top edge,
    /// `distance` canvas pixels away from it.
    fn rotate_handle(&self, distance: f32) -> Vec2 {
        let [top_left, top_right, ..] = self.corners();
        let top = (top_left + top_right) * 0.5;
        let outward = (top - self.center()).try_normalize().unwrap_or(Vec2::NEG_Y);
        top + outward * distance
    }

    /// `pos` relative to the centre with the rotation undone.
    fn unrotated(&self, pos: Vec2) -> Vec2 {
        Vec2::from_angle(-self.rotation).rotate(pos - self.center())
    }
}

/// A selection being dragged out, in canvas coordinates.
enum SelectionDrag {
    Rect { start: Vec2, end: Vec2, combine: Combine },
    Lasso { points: Vec<Vec2>, combine: Combine },
}

/// A gradient being dragged out, shown on its layer as it will be.
struct GradientDrag {
    /// In canvas pixels.
    start: Vec2,
    end: Vec2,
    layer: LayerId,
    style: StrokeStyle,
}

struct Stroke {
    builder: StrokeBuilder,
    layer: LayerId,
    style: StrokeStyle,
    /// Bounds of every dab so far, clipped to the canvas.
    rect: Rect,
    /// Where the stroke began, which decides the line a ruler holds it to.
    start: Vec2,
    /// The rulers that are on. The stroke follows one of them.
    rulers: Vec<Ruler>,
    /// The ruler being followed, once the stroke has moved far enough to
    /// tell which.
    ruler: Option<Ruler>,
    /// Where symmetry repeats the stroke, besides where it is drawn.
    copies: Vec<Affine2>,
    /// The stroke outlines this shape instead of following the pointer.
    shape: Option<Shape>,
}

pub struct Session {
    device: wgpu::Device,
    queue: wgpu::Queue,
    target_format: wgpu::TextureFormat,

    document: Document,
    document_serial: u64,
    renderer: CanvasRenderer,
    history: History,
    path: Option<PathBuf>,
    modified: bool,

    pub view: ViewTransform,
    fit_pending: bool,
    stroke: Option<Stroke>,
    selection_drag: Option<SelectionDrag>,
    /// The gradient being dragged out.
    gradient_drag: Option<GradientDrag>,
    /// The filled shape being dragged out.
    fill_drag: Option<Shape>,
    guides: Guides,
    guide_drag: Option<GuideHandle>,
    transform: Option<Transform>,
    /// The tools act on the mask of the active layer, if it has one.
    mask_target: bool,
    /// The filter being adjusted, and the layer it will be applied to.
    filter: Option<(LayerId, Filter)>,
    clipboard: Option<Clipboard>,
    dab_scratch: Vec<Dab>,
    copy_scratch: Vec<Dab>,
    composite_dirty: bool,

    autosave: Option<Autosave>,
    /// Changes not yet in a recovery copy.
    autosave_pending: bool,
    /// A recovery copy from an earlier run, offered to the user, with its
    /// description.
    recovery: Option<(Recovery, String)>,
    /// Drawings opened or saved lately, most recent first.
    recent: Vec<PathBuf>,
    /// Where the recent list is kept between runs.
    recent_file: Option<PathBuf>,
    timelapse: Option<Recorder>,
    /// Changes not yet in a timelapse frame.
    timelapse_pending: bool,
    task: Option<Task>,
    notice: Option<String>,

    /// Operation waiting for the unsaved-changes answer.
    awaiting_confirmation: Option<Guarded>,
    error: Option<String>,
    exit_requested: bool,
}

impl Session {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
    ) -> anyhow::Result<Self> {
        let side = DEFAULT_CANVAS_SIDE.min(CanvasRenderer::max_side(device));
        let document = Document::new(side, side).context("create the initial canvas")?;
        let renderer = CanvasRenderer::new(device, queue, target_format, &document);
        let guides = Guides::centered(document.width(), document.height());
        Ok(Self {
            device: device.clone(),
            queue: queue.clone(),
            target_format,
            document,
            document_serial: 0,
            renderer,
            history: History::new(HISTORY_BUDGET_BYTES),
            path: None,
            modified: false,
            view: ViewTransform::default(),
            fit_pending: true,
            stroke: None,
            selection_drag: None,
            gradient_drag: None,
            fill_drag: None,
            guides,
            guide_drag: None,
            transform: None,
            mask_target: false,
            filter: None,
            clipboard: None,
            dab_scratch: Vec::new(),
            copy_scratch: Vec::new(),
            composite_dirty: true,
            autosave: None,
            autosave_pending: false,
            recovery: None,
            recent: Vec::new(),
            recent_file: None,
            timelapse: None,
            timelapse_pending: false,
            task: None,
            notice: None,
            awaiting_confirmation: None,
            error: None,
            exit_requested: false,
        })
    }

    pub fn document(&self) -> &Document {
        &self.document
    }

    pub fn exit_requested(&self) -> bool {
        self.exit_requested
    }

    /// Whether a stroke or a selection drag is in progress.
    pub fn is_painting(&self) -> bool {
        self.stroke.is_some()
            || self.selection_drag.is_some()
            || self.gradient_drag.is_some()
            || self.fill_drag.is_some()
            || self.guide_drag.is_some()
    }

    pub fn is_transforming(&self) -> bool {
        self.transform.is_some()
    }

    pub fn is_filtering(&self) -> bool {
        self.filter.is_some()
    }

    /// Corners of the content being transformed, in canvas coordinates.
    pub fn transform_outline(&self) -> Option<[Vec2; 4]> {
        self.transform.as_ref().map(Transform::corners)
    }

    /// Position of the rotation handle of the content being transformed, in
    /// canvas coordinates.
    pub fn transform_rotate_handle(&self) -> Option<Vec2> {
        let distance = ROTATE_HANDLE_DISTANCE / self.view.zoom;
        self.transform.as_ref().map(|transform| transform.rotate_handle(distance))
    }

    /// Outlines of what is being dragged out, as closed polygons in canvas
    /// coordinates: a selection, a gradient or a filled shape.
    pub fn drag_preview(&self) -> Vec<Vec<Vec2>> {
        if let Some(GradientDrag { start, end, .. }) = self.gradient_drag {
            // Besides the gradient itself, the line it follows.
            return vec![vec![start, end]];
        }
        if let Some(shape) = &self.fill_drag {
            return self.shape_outlines(shape);
        }
        match &self.selection_drag {
            Some(SelectionDrag::Rect { start, end, .. }) => {
                vec![vec![*start, vec2(end.x, start.y), *end, vec2(start.x, end.y)]]
            }
            Some(SelectionDrag::Lasso { points, .. }) => vec![points.clone()],
            None => Vec::new(),
        }
    }

    /// The outline of `shape` and of each copy symmetry makes of it.
    fn shape_outlines(&self, shape: &Shape) -> Vec<Vec<Vec2>> {
        let points = shape.points();
        self.guides
            .symmetry
            .transforms()
            .iter()
            .map(|copy| points.iter().map(|point| copy.transform_point2(*point)).collect())
            .collect()
    }

    // --- Rulers and symmetry ------------------------------------------------

    /// The guides' handles and where they are, the ones drawn on top first.
    fn guide_handles(&self) -> Vec<(GuideHandle, Vec2)> {
        let reach = GUIDE_KNOB_DISTANCE / self.view.zoom;
        let Guides { rulers, symmetry, .. } = self.guides;
        let mut handles = Vec::new();
        for (slot, ruler) in rulers.iter().enumerate() {
            if ruler.kind.uses_angle() {
                let at = ruler.center + Vec2::from_angle(ruler.angle) * reach;
                handles.push((GuideHandle::RulerAngle(slot), at));
            }
        }
        if symmetry.is_on() {
            let up = Vec2::from_angle(symmetry.angle - std::f32::consts::FRAC_PI_2);
            handles.push((GuideHandle::SymmetryAngle, symmetry.center + up * reach));
        }
        for (slot, ruler) in rulers.iter().enumerate() {
            if ruler.is_on() {
                handles.push((GuideHandle::RulerCenter(slot), ruler.center));
            }
        }
        if symmetry.is_on() {
            handles.push((GuideHandle::SymmetryCenter, symmetry.center));
        }
        handles
    }

    /// What to draw over the canvas for the rulers and symmetry while
    /// `tool` is in use.
    pub fn guide_overlay(&self, tool: Tool) -> GuideOverlay {
        if !tool.uses_guides() || self.transform.is_some() {
            return GuideOverlay::default();
        }
        let reach = self.document.size().length();
        let Guides { rulers, symmetry, editing } = self.guides;
        let handles = if editing {
            let anchored = |(handle, at)| {
                let anchor = match handle {
                    GuideHandle::RulerAngle(slot) => Some(rulers[slot].center),
                    GuideHandle::SymmetryAngle => Some(symmetry.center),
                    GuideHandle::RulerCenter(_) | GuideHandle::SymmetryCenter => None,
                };
                (at, anchor)
            };
            self.guide_handles().into_iter().map(anchored).collect()
        } else {
            Vec::new()
        };
        let ruler = if tool == Tool::Brush {
            rulers.iter().flat_map(|ruler| ruler.outline(reach)).collect()
        } else {
            Vec::new()
        };
        GuideOverlay { ruler, symmetry: symmetry.outline(reach), handles }
    }

    /// Moves the guides' handles with the pointer.
    fn guide_pointer(&mut self, pos: Vec2, phase: Phase, may_start: bool) {
        match phase {
            Phase::Down if may_start => {
                let radius = HANDLE_RADIUS / self.view.zoom;
                self.guide_drag = self
                    .guide_handles()
                    .into_iter()
                    .find(|(_, at)| at.distance(pos) <= radius)
                    .map(|(handle, _)| handle);
            }
            Phase::Move => {
                let Guides { rulers, symmetry, .. } = &mut self.guides;
                match self.guide_drag {
                    Some(GuideHandle::RulerCenter(slot)) => rulers[slot].center = pos,
                    Some(GuideHandle::SymmetryCenter) => symmetry.center = pos,
                    Some(GuideHandle::RulerAngle(slot)) => {
                        rulers[slot].angle = (pos - rulers[slot].center).to_angle();
                    }
                    Some(GuideHandle::SymmetryAngle) => {
                        symmetry.angle = (pos - symmetry.center).to_angle() + std::f32::consts::FRAC_PI_2;
                    }
                    None => {}
                }
            }
            Phase::Up => self.guide_drag = None,
            Phase::Down | Phase::Hover => {}
        }
    }

    /// Whether a modal dialog is waiting for an answer, so the canvas and
    /// shortcuts must not react.
    pub fn is_blocked(&self) -> bool {
        self.awaiting_confirmation.is_some()
            || self.error.is_some()
            || self.recovery.is_some()
            || self.notice.is_some()
    }

    fn mark_modified(&mut self) {
        self.modified = true;
        self.autosave_pending = true;
        self.timelapse_pending = true;
    }

    // --- Background work ----------------------------------------------------

    /// When the event loop should next call [`Session::background_tick`].
    pub fn background_due(&self) -> Option<Instant> {
        let task = self.task.as_ref().map(|_| Instant::now() + TASK_POLL);
        let timelapse =
            self.timelapse.as_ref().filter(|recorder| self.timelapse_pending && recorder.recording);
        [self.autosave_due(), timelapse.map(Recorder::due_at), task].into_iter().flatten().min()
    }

    /// Does whatever periodic work is due: recovery copies, timelapse
    /// frames, and collecting the result of a finished background task.
    pub fn background_tick(&mut self) {
        self.autosave_tick();
        self.timelapse_tick(false);
        if self.task.as_ref().is_some_and(|task| task.worker.is_finished()) {
            if let Some(task) = self.task.take() {
                match task.worker.join() {
                    Ok(Ok(message)) => self.notice = Some(message),
                    Ok(Err(message)) => self.error = Some(message),
                    Err(_) => self.error = Some(format!("{} falló de forma inesperada.", task.label)),
                }
            }
        }
    }

    // --- Recent drawings ------------------------------------------------------

    /// Remembers recently used drawings in `file`, and loads the list kept
    /// there. Drawings that no longer exist are dropped.
    pub fn enable_recent(&mut self, file: &Path) {
        let stored =
            std::fs::read(file).ok().and_then(|json| serde_json::from_slice::<Vec<PathBuf>>(&json).ok());
        self.recent = stored.unwrap_or_default().into_iter().filter(|path| path.is_file()).collect();
        self.recent.truncate(MAX_RECENT);
        self.recent_file = Some(file.to_owned());
    }

    /// Drawings opened or saved lately, most recent first.
    pub fn recent(&self) -> &[PathBuf] {
        &self.recent
    }

    /// Puts `path` at the front of the recent list.
    fn note_recent(&mut self, path: &Path) {
        // The same file reached through different spellings is one entry.
        let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        self.recent.retain(|other| *other != path);
        self.recent.insert(0, path);
        self.recent.truncate(MAX_RECENT);
        self.store_recent();
    }

    fn store_recent(&self) {
        let Some(file) = &self.recent_file else { return };
        let result = file
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(file, serde_json::to_vec_pretty(&self.recent).unwrap_or_default()));
        if let Err(error) = result {
            // Forgetting the list is a nuisance, not a reason to interrupt.
            tracing::warn!("could not store the list of recent drawings: {error}");
        }
    }

    fn open_recent(&mut self, index: usize) -> anyhow::Result<()> {
        let Some(path) = self.recent.get(index).cloned() else { return Ok(()) };
        let result = self.open_path(&path);
        if result.is_err() && !path.is_file() {
            // It was moved or deleted: stop offering it.
            self.recent.retain(|other| *other != path);
            self.store_recent();
        }
        result
    }

    // --- Timelapse ----------------------------------------------------------

    /// Starts recording the timelapse into a working folder under `root`.
    pub fn enable_timelapse(&mut self, root: &Path) {
        self.timelapse = Some(Recorder::new(root, TIMELAPSE_INTERVAL));
    }

    /// Records a frame if the picture changed since the last one. Unless
    /// `force`d, it waits for the minimum interval and for the user to
    /// finish what they are doing.
    fn timelapse_tick(&mut self, force: bool) {
        let busy = self.is_painting() || self.is_transforming() || self.is_blocked();
        let Some(recorder) = &self.timelapse else { return };
        if !self.timelapse_pending || !recorder.recording || (!force && (busy || !recorder.ready())) {
            return;
        }
        let picture = self.renderer.flatten(&self.document);
        let bounds = self.renderer.bounds();
        if let Some(recorder) = &mut self.timelapse {
            recorder.capture(bounds.width, bounds.height, picture);
        }
        self.timelapse_pending = false;
    }

    /// Every frame recorded so far, the current state of the picture included.
    fn timelapse_frames(&mut self) -> Vec<PathBuf> {
        self.finish_stroke();
        self.timelapse_tick(true);
        self.timelapse.as_mut().map(Recorder::frames).unwrap_or_default()
    }

    fn export_timelapse_gif(&mut self) {
        if self.task.is_some() {
            return;
        }
        let dialog =
            rfd::FileDialog::new().add_filter("GIF animado", &["gif"]).set_file_name("timelapse.gif");
        let Some(path) = dialog.save_file() else { return };
        self.start_gif_export(with_default_extension(path, "gif"));
    }

    fn start_gif_export(&mut self, path: PathBuf) {
        let frames = self.timelapse_frames();
        let worker = std::thread::spawn(move || {
            dp_io::timelapse::export_gif(&frames, &path, GIF_SIDE, GIF_MAX_FRAMES, GIF_FRAME_MS)
                .map(|()| format!("Timelapse exportado a {}", path.display()))
                .map_err(|error| format!("No se pudo exportar el timelapse: {error}"))
        });
        self.task = Some(Task { label: "Exportando el timelapse…", worker });
    }

    fn export_timelapse_frames(&mut self) {
        let Some(folder) = rfd::FileDialog::new().pick_folder() else { return };
        let result = self.copy_timelapse_frames(&folder);
        if let Some(count) = self.report(result) {
            self.notice = Some(format!("{count} fotogramas copiados a {}", folder.display()));
        }
    }

    fn copy_timelapse_frames(&mut self, folder: &Path) -> anyhow::Result<usize> {
        let frames = self.timelapse_frames();
        for frame in &frames {
            let name = frame.file_name().context("timelapse frame without a name")?;
            std::fs::copy(frame, folder.join(name))
                .with_context(|| format!("No se pudo copiar a {}", folder.display()))?;
        }
        Ok(frames.len())
    }

    // --- Recovery copies ---------------------------------------------------

    /// Starts keeping recovery copies in `dir` and offers the newest copy
    /// left there by a run that ended unexpectedly.
    pub fn enable_autosave(&mut self, dir: &Path) {
        self.recovery = autosave::pending(dir).into_iter().next().map(|recovery| {
            let name = recovery
                .original
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .unwrap_or("Sin título");
            let minutes = SystemTime::now().duration_since(recovery.saved_at).map_or(0, |d| d.as_secs() / 60);
            let age = match minutes {
                0 => "hace menos de un minuto".to_owned(),
                1..=119 => format!("hace {minutes} min"),
                120..=2879 => format!("hace {} h", minutes / 60),
                _ => format!("hace {} días", minutes / 1440),
            };
            let description = format!("{name} (guardada {age})");
            (recovery, description)
        });
        self.autosave = Some(Autosave::new(dir, AUTOSAVE_INTERVAL));
    }

    /// When the event loop should next call [`Session::autosave_tick`].
    pub fn autosave_due(&self) -> Option<Instant> {
        let autosave = self.autosave.as_ref()?;
        self.autosave_pending.then(|| autosave.due_at())
    }

    /// Writes a recovery copy if one is due. Skipped while the user is in
    /// the middle of something, so it never interrupts a stroke.
    pub fn autosave_tick(&mut self) {
        let busy = self.is_painting() || self.is_transforming() || self.is_blocked();
        if !self.autosave_pending || busy {
            return;
        }
        if !self.autosave.as_mut().is_some_and(Autosave::ready) {
            return;
        }
        let snapshot = self.snapshot();
        if let Some(autosave) = &mut self.autosave {
            autosave.write(snapshot);
        }
        self.autosave_pending = false;
    }

    /// Reads the whole document back from the GPU.
    fn snapshot(&mut self) -> autosave::Snapshot {
        let merged = self.renderer.flatten(&self.document);
        let bounds = self.renderer.bounds();
        let ids = self.document.pixel_ids();
        let layers = ids.into_iter().map(|id| (id, self.renderer.pixels().read_rect(id, bounds))).collect();
        autosave::Snapshot { document: self.document.clone(), layers, merged, original: self.path.clone() }
    }

    /// The open document no longer needs its recovery copy.
    fn clear_autosave(&mut self) {
        self.autosave_pending = false;
        if let Some(autosave) = &mut self.autosave {
            autosave.clear();
        }
    }

    fn recover(&mut self) {
        let Some((recovery, _)) = self.recovery.take() else { return };
        let result = self.open_path(&recovery.file);
        if self.report(result).is_some() {
            // The copy stands in for the document it was made from, and its
            // changes are still unsaved.
            self.path = recovery.original.clone();
            self.mark_modified();
            recovery.discard();
            // Until a new copy exists the recovered work is only in memory.
            if let Some(autosave) = &mut self.autosave {
                autosave.hurry();
            }
        } else {
            // Keep the copy on disk: it may still be readable by other means.
            tracing::warn!(file = %recovery.file.display(), "recovery copy could not be opened");
        }
    }

    pub fn window_title(&self) -> String {
        let name = self.file_name().unwrap_or("Sin título");
        let marker = if self.modified { " •" } else { "" };
        format!("{name}{marker} — DrawPaint")
    }

    fn file_name(&self) -> Option<&str> {
        self.path.as_deref().and_then(Path::file_name).and_then(|name| name.to_str())
    }

    pub fn frame(&self, pointer: PointerInfo, max_canvas_side: u32) -> Frame<'_> {
        Frame {
            document: &self.document,
            file_name: self.file_name(),
            modified: self.modified,
            can_undo: self.history.can_undo(),
            can_redo: self.history.can_redo(),
            zoom: self.view.zoom,
            rotation_degrees: self.view.rotation.to_degrees(),
            max_canvas_side,
            pointer,
            guides: self.guides,
            editing_mask: self.editing_mask(),
            transforming: self.transform.is_some(),
            filter: self.filter.map(|(_, filter)| filter),
            can_paste: self.clipboard.is_some(),
            reference: None,
            navigator: None,
            recovery: self.recovery.as_ref().map(|(_, description)| description.as_str()),
            timelapse: self
                .timelapse
                .as_ref()
                .map(|recorder| TimelapseInfo { recording: recorder.recording, frames: recorder.count() }),
            gallery: &[],
            busy: self.task.as_ref().map(|task| task.label),
            notice: self.notice.as_deref(),
            confirm_unsaved: self.awaiting_confirmation.is_some(),
            error: self.error.as_deref(),
        }
    }

    /// Shows the outcome of something done outside the session, as an
    /// error dialog if it failed.
    pub fn report_outcome<T>(&mut self, result: anyhow::Result<T>) -> Option<T> {
        self.report(result)
    }

    /// The window's close button was pressed.
    pub fn request_close(&mut self) {
        self.guarded(Guarded::Close);
    }

    // --- Painting -------------------------------------------------------

    /// Handles one pointer sample with the active tool.
    pub fn pointer(&mut self, sample: &PointerSample, context: PointerContext, ui: &mut UiState) {
        let pos = self.view.to_canvas(sample.pos);
        if self.filter.is_some() {
            // The picture stays as it is until the filter is settled.
            return;
        }
        if self.transform.is_some() {
            // While content is lifted, the pointer only manipulates it.
            self.transform_pointer(pos, sample.phase, context);
            return;
        }
        if self.guides.editing && self.guides.any_on() && ui.tool.uses_guides() && self.stroke.is_none() {
            self.guide_pointer(pos, sample.phase, context.may_start);
            return;
        }
        match sample.phase {
            Phase::Down if context.may_start && context.pick_color => self.pick_color(pos, ui),
            Phase::Down if context.may_start => match ui.tool {
                Tool::Brush => self.begin_stroke(pos, sample, ui, None),
                Tool::Fill => self.fill(pos, ui),
                Tool::Gradient => self.begin_gradient(pos, ui),
                Tool::Shape => {
                    let shape = Shape { kind: ui.shape, start: pos, end: pos, constrain: context.constrain };
                    if ui.shape_filled && ui.shape.is_closed() {
                        self.fill_drag = Some(shape);
                    } else {
                        self.begin_stroke(pos, sample, ui, Some(shape));
                    }
                }
                Tool::SelectWand => self.select_similar(pos, ui.flood, context.combine),
                Tool::SelectRect => {
                    let drag = SelectionDrag::Rect { start: pos, end: pos, combine: context.combine };
                    self.selection_drag = Some(drag);
                }
                Tool::SelectLasso => {
                    let drag = SelectionDrag::Lasso { points: vec![pos], combine: context.combine };
                    self.selection_drag = Some(drag);
                }
            },
            Phase::Move => {
                if let Some(stroke) = &mut self.stroke {
                    if let Some(shape) = &mut stroke.shape {
                        (shape.end, shape.constrain) = (pos, context.constrain);
                        self.redraw_shape();
                    } else {
                        if stroke.ruler.is_none() && !stroke.rulers.is_empty() {
                            // Which ruler the stroke follows shows once it
                            // has set off in some direction.
                            let moved = pos.distance(stroke.start) * self.view.zoom;
                            if moved >= RULER_CHOICE_DISTANCE {
                                stroke.ruler =
                                    dp_core::guides::nearest_ruler(&stroke.rulers, stroke.start, pos);
                            }
                        }
                        let free = stroke.rulers.is_empty();
                        if let Some(pos) =
                            stroke.ruler.map(|r| r.snap(stroke.start, pos)).or(free.then_some(pos))
                        {
                            stroke.builder.extend(pos, sample.pressure, &mut self.dab_scratch);
                            self.flush_dabs();
                        }
                    }
                }
                if let Some(drag) = &mut self.gradient_drag {
                    drag.end = pos;
                    self.renderer.set_gradient(drag.start, drag.end, ui.radial_gradient);
                    self.composite_dirty = true;
                }
                if let Some(shape) = &mut self.fill_drag {
                    (shape.end, shape.constrain) = (pos, context.constrain);
                }
                match &mut self.selection_drag {
                    Some(SelectionDrag::Rect { end, .. }) => *end = pos,
                    Some(SelectionDrag::Lasso { points, .. }) => points.push(pos),
                    None => {}
                }
            }
            // The lift-off sample carries no pressure; the stroke ends where
            // the last contact sample left it.
            Phase::Up => {
                self.finish_stroke();
                self.finish_selection_drag();
                self.finish_gradient(ui);
                self.finish_shape_fill(ui);
            }
            Phase::Down | Phase::Hover => {}
        }
    }

    /// Abandons the stroke or drag in progress, as if it had never begun.
    pub fn cancel_stroke(&mut self) {
        if self.stroke.take().is_some() || self.gradient_drag.is_some() {
            // Nothing was committed: emptying the stroke buffer is enough.
            self.renderer.begin_stroke();
            self.dab_scratch.clear();
        }
        self.selection_drag = None;
        self.gradient_drag = None;
        self.fill_drag = None;
        self.guide_drag = None;
        self.composite_dirty = true;
    }

    /// Whether the tools are acting on the mask of the active layer.
    fn editing_mask(&self) -> bool {
        self.mask_target && self.document.active_layer().has_mask
    }

    /// The id of the pixels the tools act on: the active layer's own, or
    /// its mask's.
    fn target_id(&self) -> LayerId {
        let active = self.document.active();
        if self.editing_mask() {
            active.mask()
        } else {
            active
        }
    }

    /// The active layer if it can be painted on; otherwise explains why not.
    /// While its mask is being edited, what comes back stands for the mask:
    /// it has the mask's id, and nothing locks its transparency, which is
    /// all a mask is.
    fn paintable_layer(&mut self) -> Option<Layer> {
        let layer = self.document.active_layer();
        if self.editing_mask() {
            let mut mask = layer.clone();
            mask.id = layer.id.mask();
            mask.props.alpha_lock = false;
            return Some(mask);
        }
        let problem = if layer.is_folder() {
            "Hay una carpeta seleccionada. Elige una capa para pintar en ella."
        } else if !self.document.is_shown(layer.id) {
            "La capa activa está oculta. Hazla visible para pintar en ella."
        } else {
            return Some(layer.clone());
        };
        self.error = Some(problem.to_owned());
        None
    }

    // --- Layer structure -----------------------------------------------------

    /// Where a new layer goes: on top inside the active folder, or directly
    /// above the active layer, in its folder.
    fn insertion_point(&self) -> (usize, Option<LayerId>) {
        let active = self.document.active_layer();
        let index = self.document.index_of(active.id).unwrap_or(0);
        if active.is_folder() {
            (index, Some(active.id))
        } else {
            (index + 1, active.parent)
        }
    }

    fn add_layer(&mut self, folder: bool) -> bool {
        let active = self.document.active_layer();
        // A new folder goes beside the active one, not inside it.
        let (index, parent) = if folder {
            let end = self.document.block(active.id).map_or(0, |block| block.end);
            (end, active.parent)
        } else {
            self.insertion_point()
        };
        let mut layer = if folder { self.document.new_folder() } else { self.document.new_layer() };
        layer.parent = parent;
        let edit = Edit::InsertLayer { index, layer, pixels: None };
        self.history.perform(edit, &mut self.document, self.renderer.pixels())
    }

    /// Deletes a layer, or a folder with everything in it, as one undo step.
    fn delete_layer(&mut self, id: LayerId) -> bool {
        let Some(block) = self.document.block(id) else { return false };
        let layers = self.document.layers();
        // At least one pixel layer must be left to paint on.
        let pixel_layers =
            |range: std::ops::Range<usize>| layers[range].iter().filter(|layer| !layer.is_folder()).count();
        if pixel_layers(block.clone()) >= pixel_layers(0..layers.len()) {
            self.error = Some("No se puede borrar: debe quedar al menos una capa.".to_owned());
            return false;
        }
        // Contents come before their folder, so each folder is empty by the
        // time it is removed.
        let removals = layers[block].iter().map(|layer| Edit::RemoveLayer { id: layer.id }).collect();
        self.history.perform(Edit::Group(removals), &mut self.document, self.renderer.pixels())
    }

    /// The layers beside `id` in its folder, bottom to top, and its position
    /// among them.
    fn siblings(&self, id: LayerId) -> Option<(Vec<LayerId>, usize)> {
        let parent = self.document.layer(id)?.parent;
        let siblings: Vec<LayerId> = self.document.children(parent).map(|layer| layer.id).collect();
        let position = siblings.iter().position(|sibling| *sibling == id)?;
        Some((siblings, position))
    }

    fn perform_move(&mut self, id: LayerId, to: usize, parent: Option<LayerId>) -> bool {
        let edit = Edit::MoveLayer { id, to, parent };
        self.history.perform(edit, &mut self.document, self.renderer.pixels())
    }

    /// Moves a layer past the next one beside it in its folder.
    fn move_layer(&mut self, id: LayerId, up: bool) -> bool {
        let Some((siblings, position)) = self.siblings(id) else { return false };
        let neighbour =
            if up { siblings.get(position + 1) } else { position.checked_sub(1).map(|i| &siblings[i]) };
        let (Some(own), Some(other)) =
            (self.document.block(id), neighbour.and_then(|other| self.document.block(*other)))
        else {
            return false;
        };
        // Positions are counted in the list without the moved layers.
        let to = if up { other.end - own.len() } else { other.start };
        let parent = self.document.layer(id).and_then(|layer| layer.parent);
        self.perform_move(id, to, parent)
    }

    /// Moves a layer into the folder directly above it, as its top content.
    fn move_into_folder(&mut self, id: LayerId) -> bool {
        let Some((siblings, position)) = self.siblings(id) else { return false };
        let Some(folder) = siblings
            .get(position + 1)
            .filter(|next| self.document.layer(**next).is_some_and(Layer::is_folder))
        else {
            return false;
        };
        let (Some(own), Some(folder_index)) = (self.document.block(id), self.document.index_of(*folder))
        else {
            return false;
        };
        let moved = self.perform_move(id, folder_index - own.len(), Some(*folder));
        if !moved {
            self.error = Some("No se puede: las carpetas no admiten más niveles.".to_owned());
        }
        moved
    }

    /// Moves a layer out of its folder, to just above it.
    fn move_out_of_folder(&mut self, id: LayerId) -> bool {
        let Some(folder) = self.document.layer(id).and_then(|layer| layer.parent) else { return false };
        let (Some(own), Some(folder_index)) = (self.document.block(id), self.document.index_of(folder))
        else {
            return false;
        };
        let grandparent = self.document.layer(folder).and_then(|layer| layer.parent);
        self.perform_move(id, folder_index + 1 - own.len(), grandparent)
    }

    /// Starts a stroke at `pos`. With `shape`, the stroke outlines it
    /// instead of following the pointer.
    fn begin_stroke(&mut self, pos: Vec2, sample: &PointerSample, ui: &mut UiState, shape: Option<Shape>) {
        self.finish_stroke();
        let Some(layer) = self.paintable_layer() else { return };
        ui.note_color_used();
        // The eraser end of the pen always erases, whatever the brush is.
        let erasing = sample.device == DeviceKind::Eraser;
        let style = StrokeStyle {
            kind: if erasing { dp_brush::BrushKind::Paint } else { ui.brush.kind },
            color: ui.color,
            opacity: ui.brush.opacity,
            erase: ui.brush.erase || erasing,
            alpha_lock: layer.props.alpha_lock,
            size: ui.brush.size,
            tip: ui.brush.tip,
            paper: ui.brush.paper,
            grain: ui.brush.grain,
            paper_scale: ui.brush.paper_scale,
        };
        // A ruler, like a shape, is followed exactly: smoothing would pull
        // the stroke off it.
        let rulers: Vec<Ruler> = match shape {
            Some(_) => Vec::new(),
            None => self.guides.rulers.iter().copied().filter(Ruler::is_on).collect(),
        };
        // With a single ruler there is nothing to choose.
        let ruler = if let [only] = rulers[..] { Some(only) } else { None };
        let mut params = ui.brush;
        if shape.is_some() || !rulers.is_empty() {
            params.stabilizer = 0.0;
        }
        let copies = self.guides.symmetry.transforms().split_off(1);
        self.renderer.begin_stroke();
        let builder = StrokeBuilder::begin(params, pos, sample.pressure, &mut self.dab_scratch);
        let stroke = Stroke {
            builder,
            layer: layer.id,
            style,
            rect: Rect::EMPTY,
            start: pos,
            rulers,
            ruler,
            copies,
            shape,
        };
        self.stroke = Some(stroke);
        if shape.is_some() {
            self.redraw_shape();
        } else {
            self.flush_dabs();
        }
    }

    /// Sends freshly generated dabs of the stroke in progress to the renderer.
    fn flush_dabs(&mut self) {
        let Some(mut stroke) = self.stroke.take() else { return };
        stroke.rect = self.queue_dabs(stroke.rect, &stroke.copies);
        self.stroke = Some(stroke);
    }

    /// Draws the shape of the stroke in progress afresh, replacing what the
    /// stroke held.
    fn redraw_shape(&mut self) {
        let Some(mut stroke) = self.stroke.take() else { return };
        if let Some(shape) = stroke.shape {
            self.renderer.begin_stroke();
            self.dab_scratch.clear();
            let points = shape.points();
            let params = *stroke.builder.params();
            // Shapes are drawn at full pressure all the way round.
            let mut outline = StrokeBuilder::begin(params, points[0], 1.0, &mut self.dab_scratch);
            for point in &points[1..] {
                outline.extend(*point, 1.0, &mut self.dab_scratch);
            }
            // The previous outline may have reached further.
            stroke.rect = stroke.rect.union(self.queue_dabs(Rect::EMPTY, &stroke.copies));
            self.composite_dirty = true;
        }
        self.stroke = Some(stroke);
    }

    /// Queues the dabs in `dab_scratch`, with the `copies` symmetry makes of
    /// them, and returns `rect` grown to cover them all.
    fn queue_dabs(&mut self, mut rect: Rect, copies: &[Affine2]) -> Rect {
        if self.dab_scratch.is_empty() {
            return rect;
        }
        let bounds = self.renderer.bounds();
        // One pixel of margin for the antialiased edge.
        let cover =
            |rect: Rect, dab: &Dab| rect.union(Rect::around_circle(dab.center, dab.radius + 1.0, bounds));
        rect = self.dab_scratch.iter().fold(rect, cover);
        self.renderer.queue_dabs(&self.dab_scratch);
        for (index, copy) in copies.iter().enumerate() {
            self.copy_scratch.clear();
            let moved = |dab: &Dab| Dab {
                center: copy.transform_point2(dab.center),
                angle: copy.transform_vector2(Vec2::from_angle(dab.angle)).to_angle(),
                ..*dab
            };
            self.copy_scratch.extend(self.dab_scratch.iter().map(moved));
            rect = self.copy_scratch.iter().fold(rect, cover);
            self.renderer.queue_dabs_on_track(index + 1, &self.copy_scratch);
        }
        self.dab_scratch.clear();
        self.composite_dirty = true;
        rect
    }

    /// Ends the stroke in progress, if any, and makes it undoable.
    fn finish_stroke(&mut self) {
        let Some(Stroke { builder, layer, style, rect, copies, shape, .. }) = self.stroke.take() else {
            return;
        };
        if shape.is_none() {
            builder.finish(&mut self.dab_scratch);
        }
        let rect = self.queue_dabs(rect, &copies);
        if !rect.is_empty() {
            let before = self.renderer.commit_stroke(layer, rect, style);
            self.history.record(Edit::Pixels { layer, snapshot: Snapshot::new(rect, &before) });
            self.mark_modified();
        }
        self.composite_dirty = true;
    }

    /// The canvas pixel under `pos`, if it is on the canvas.
    fn pixel_at(&self, pos: Vec2) -> Option<(u32, u32)> {
        let bounds = self.renderer.bounds();
        let inside =
            pos.x >= 0.0 && pos.y >= 0.0 && pos.x < bounds.width as f32 && pos.y < bounds.height as f32;
        inside.then_some((pos.x as u32, pos.y as u32))
    }

    fn pick_color(&mut self, pos: Vec2, ui: &mut UiState) {
        let Some((x, y)) = self.pixel_at(pos) else { return };
        self.refresh_composite();
        let pixel = self.renderer.read_composite(Rect::new(x, y, 1, 1));
        if let [r, g, b, _] = pixel[..] {
            ui.color = [r, g, b].map(|c| f32::from(c) / 255.0);
        }
    }

    /// Changes `rect` of a layer through `change` as one undoable step.
    /// Returns whether anything changed.
    fn edit_pixels(&mut self, layer: LayerId, rect: Rect, change: impl FnOnce(&mut [u8])) -> bool {
        if rect.is_empty() {
            return false;
        }
        let before = self.renderer.pixels().read_rect(layer, rect);
        let mut after = before.clone();
        change(&mut after);
        if after == before {
            return false;
        }
        self.renderer.pixels().write_rect(layer, rect, &after);
        self.history.record(Edit::Pixels { layer, snapshot: Snapshot::new(rect, &before) });
        self.mark_modified();
        self.composite_dirty = true;
        true
    }

    // --- Transform ---------------------------------------------------------

    /// Lifts the selected content of the active layer, or all of its
    /// content, so it can be moved, scaled and rotated.
    fn begin_transform(&mut self) {
        if self.transform.is_some() {
            return;
        }
        let Some(layer) = self.paintable_layer() else { return };
        let bounds = self.renderer.bounds();
        let original = self.renderer.pixels().read_rect(layer.id, bounds);
        let mut lifted = original.clone();
        if let Some(selection) = self.document.selection() {
            selection.retain(bounds, &mut lifted);
        }
        let area = dp_core::painted_bounds(bounds, &lifted);
        if area.is_empty() {
            self.error = Some("No hay nada que transformar en la capa activa.".to_owned());
            return;
        }

        // The lifted content gets a transparent border one pixel wide, so
        // its edges stay smooth when rotated or scaled.
        let (width, height) = (area.width as usize, area.height as usize);
        let (padded_width, padded_height) = (width + 2, height + 2);
        let mut floating = vec![0u8; padded_width * padded_height * 4];
        // What stays on the layer: the area without the lifted content.
        let mut remaining = vec![0u8; area.byte_len()];
        for y in 0..height {
            let source = ((area.y as usize + y) * bounds.width as usize + area.x as usize) * 4;
            let row = source..source + width * 4;
            let target = ((y + 1) * padded_width + 1) * 4;
            floating[target..target + width * 4].copy_from_slice(&lifted[row.clone()]);
            let rest = &mut remaining[y * width * 4..(y + 1) * width * 4];
            for ((rest, original), lifted) in rest.iter_mut().zip(&original[row.clone()]).zip(&lifted[row]) {
                *rest = original - lifted;
            }
        }
        self.renderer.pixels().write_rect(layer.id, area, &remaining);
        self.renderer.set_floating((padded_width as u32, padded_height as u32), &floating);
        self.transform = Some(Transform {
            layer: layer.id,
            original,
            size: vec2(padded_width as f32, padded_height as f32),
            origin: vec2(area.x as f32, area.y as f32) + vec2(width as f32, height as f32) * 0.5,
            translation: Vec2::ZERO,
            scale: Vec2::ONE,
            rotation: 0.0,
            drag: None,
        });
        self.composite_dirty = true;
    }

    fn transform_pointer(&mut self, pos: Vec2, phase: Phase, context: PointerContext) {
        let zoom = self.view.zoom;
        let Some(transform) = &mut self.transform else { return };
        // On a small box the handles shrink, so its inside stays grabbable.
        let shortest_side = (transform.size * transform.scale.abs()).min_element();
        let handle_radius = (HANDLE_RADIUS / zoom).min(shortest_side * 0.25);
        match phase {
            Phase::Down if context.may_start => {
                let local = transform.matrix().inverse().transform_point2(pos);
                let on_corner =
                    transform.corners().iter().any(|corner| corner.distance(pos) <= handle_radius);
                let inside = local.cmpge(Vec2::ZERO).all() && local.cmple(transform.size).all();
                let knob = transform.rotate_handle(ROTATE_HANDLE_DISTANCE / zoom);
                let on_knob = knob.distance(pos) <= HANDLE_RADIUS / zoom;
                transform.drag = Some(if on_knob {
                    let offset = pos - transform.center();
                    TransformDrag::Rotate {
                        start_angle: offset.to_angle(),
                        start_rotation: transform.rotation,
                    }
                } else if on_corner {
                    TransformDrag::Scale {
                        start: transform.unrotated(pos),
                        start_scale: transform.scale,
                        free: context.free_scale,
                    }
                } else if inside {
                    TransformDrag::Move { last: pos }
                } else {
                    let offset = pos - transform.center();
                    TransformDrag::Rotate {
                        start_angle: offset.to_angle(),
                        start_rotation: transform.rotation,
                    }
                });
            }
            Phase::Move => match &mut transform.drag {
                Some(TransformDrag::Move { last }) => {
                    let delta = pos - *last;
                    *last = pos;
                    transform.translation += delta;
                }
                Some(TransformDrag::Scale { start, start_scale, free }) => {
                    let (start, start_scale, free) = (*start, *start_scale, *free);
                    let current = transform.unrotated(pos);
                    let factor = if free {
                        // Each axis follows the pointer on its own.
                        let ratio = current / start;
                        Vec2::select(start.abs().cmpgt(Vec2::splat(1e-3)), ratio, Vec2::ONE)
                    } else {
                        Vec2::splat(current.length() / start.length().max(1e-3))
                    };
                    let scale = start_scale * factor;
                    // Never collapse to nothing, but keep flips.
                    transform.scale = scale.signum() * scale.abs().max(Vec2::splat(MIN_TRANSFORM_SCALE));
                }
                Some(TransformDrag::Rotate { start_angle, start_rotation }) => {
                    let (start_angle, start_rotation) = (*start_angle, *start_rotation);
                    let angle = (pos - transform.center()).to_angle();
                    transform.rotation = start_rotation + angle - start_angle;
                }
                None => {}
            },
            Phase::Up => transform.drag = None,
            Phase::Down | Phase::Hover => {}
        }
        self.composite_dirty = true;
    }

    /// Puts the lifted content back onto its layer where it now stands, as
    /// one undo step. The selection, which no longer matches the content,
    /// is dropped in the same step.
    fn apply_transform(&mut self) {
        let Some(transform) = self.transform.take() else { return };
        if transform.is_identity() {
            self.restore_lifted(transform);
            return;
        }
        self.renderer.commit_floating(transform.layer, transform.matrix());
        let bounds = self.renderer.bounds();
        let snapshot = Snapshot::new(bounds, &transform.original);
        let mut undo = vec![Edit::Pixels { layer: transform.layer, snapshot }];
        if self.document.selection().is_some() {
            // Performed directly so that it joins the pixels in one step.
            undo.extend(Edit::SetSelection(None).apply(&mut self.document, self.renderer.pixels()));
            self.sync_selection();
        }
        self.history.record(Edit::Group(undo));
        self.mark_modified();
        self.composite_dirty = true;
    }

    fn cancel_transform(&mut self) {
        if let Some(transform) = self.transform.take() {
            self.restore_lifted(transform);
        }
    }

    /// Returns the layer to how it was before its content was lifted.
    fn restore_lifted(&mut self, transform: Transform) {
        let bounds = self.renderer.bounds();
        self.renderer.pixels().write_rect(transform.layer, bounds, &transform.original);
        self.renderer.clear_floating();
        self.composite_dirty = true;
    }

    // --- Filters -------------------------------------------------------------

    /// Starts showing the active layer through `filter`, to be adjusted.
    fn begin_filter(&mut self, filter: Filter) {
        let Some(layer) = self.paintable_layer() else { return };
        self.filter = Some((layer.id, filter.sanitized()));
        self.composite_dirty = true;
    }

    /// Makes the filter being adjusted permanent, as one undoable step.
    fn apply_filter(&mut self) {
        let Some((layer, filter)) = self.filter.take() else { return };
        self.composite_dirty = true;
        if filter.is_identity() {
            return;
        }
        let before = self.renderer.commit_filter(layer, filter);
        let bounds = self.renderer.bounds();
        if self.renderer.pixels().read_rect(layer, bounds) == before {
            // An empty layer, say: nothing to undo.
            return;
        }
        self.history.record(Edit::Pixels { layer, snapshot: Snapshot::new(bounds, &before) });
        self.mark_modified();
    }

    // --- Fill and selection ----------------------------------------------

    /// The area of similar colour around `seed`, judged on the whole picture
    /// or on the active layer alone.
    fn flood(&mut self, seed: (u32, u32), settings: FloodSettings) -> Mask {
        let bounds = self.renderer.bounds();
        let reference = if settings.all_layers {
            self.refresh_composite();
            self.renderer.read_composite(bounds)
        } else {
            let target = self.target_id();
            self.renderer.pixels().read_rect(target, bounds)
        };
        let (width, height) = (bounds.width, bounds.height);
        Mask::flood_closing_gaps(&reference, width, height, seed, settings.tolerance, settings.close_gaps)
    }

    fn fill(&mut self, pos: Vec2, ui: &mut UiState) {
        self.finish_stroke();
        let Some(seed) = self.pixel_at(pos) else { return };
        let Some(layer) = self.paintable_layer() else { return };
        ui.note_color_used();
        let mut area = self.flood(seed, ui.flood);
        area.grow(ui.flood.grow);
        if let Some(selection) = self.document.selection() {
            area.intersect(selection);
        }
        let rect = area.bounds();
        let (color, alpha_lock) = (ui.color, layer.props.alpha_lock);
        self.edit_pixels(layer.id, rect, |pixels| area.paint(rect, pixels, color, 1.0, alpha_lock));
    }

    /// Starts dragging out a gradient on the active layer.
    fn begin_gradient(&mut self, pos: Vec2, ui: &mut UiState) {
        self.finish_stroke();
        let Some(layer) = self.paintable_layer() else { return };
        let style = StrokeStyle {
            opacity: ui.brush.opacity,
            alpha_lock: layer.props.alpha_lock,
            ..StrokeStyle::plain(ui.color, 0.0)
        };
        self.renderer.set_gradient(pos, pos, ui.radial_gradient);
        self.gradient_drag = Some(GradientDrag { start: pos, end: pos, layer: layer.id, style });
    }

    /// Paints the dragged gradient onto its layer, exactly as it was shown.
    fn finish_gradient(&mut self, ui: &mut UiState) {
        let Some(GradientDrag { start, end, layer, style }) = self.gradient_drag.take() else { return };
        self.composite_dirty = true;
        // A click without dragging paints nothing.
        if start.distance(end) < 1.0 {
            self.renderer.begin_stroke();
            return;
        }
        ui.note_color_used();
        let bounds = self.renderer.bounds();
        let before = self.renderer.commit_stroke(layer, bounds, style);
        self.history.record(Edit::Pixels { layer, snapshot: Snapshot::new(bounds, &before) });
        self.mark_modified();
    }

    /// Fills the dragged shape, and the copies symmetry makes of it, on the
    /// active layer.
    fn finish_shape_fill(&mut self, ui: &UiState) {
        let Some(shape) = self.fill_drag.take() else { return };
        if shape.is_degenerate() {
            return;
        }
        let Some(layer) = self.paintable_layer() else { return };
        let bounds = self.renderer.bounds();
        let mut area = Mask::new(bounds.width, bounds.height);
        for outline in self.shape_outlines(&shape) {
            area.union(&Mask::from_polygon(bounds.width, bounds.height, &outline));
        }
        if let Some(selection) = self.document.selection() {
            area.intersect(selection);
        }
        let rect = area.bounds();
        let (color, opacity, alpha_lock) = (ui.color, ui.brush.opacity, layer.props.alpha_lock);
        self.edit_pixels(layer.id, rect, |pixels| area.paint(rect, pixels, color, opacity, alpha_lock));
    }

    fn select_similar(&mut self, pos: Vec2, settings: FloodSettings, combine: Combine) {
        self.finish_stroke();
        let Some(seed) = self.pixel_at(pos) else { return };
        let area = self.flood(seed, settings);
        self.combine_selection(area, combine);
    }

    fn finish_selection_drag(&mut self) {
        let Some(drag) = self.selection_drag.take() else { return };
        let bounds = self.renderer.bounds();
        let (width, height) = (bounds.width, bounds.height);
        let (area, combine) = match drag {
            SelectionDrag::Rect { start, end, combine } => {
                let min = start.min(end).floor().clamp(Vec2::ZERO, self.document.size());
                let max = start.max(end).ceil().clamp(Vec2::ZERO, self.document.size());
                let rect =
                    Rect::new(min.x as u32, min.y as u32, (max.x - min.x) as u32, (max.y - min.y) as u32);
                // A click without dragging selects nothing.
                let dragged = (end - start).abs().max_element() >= 1.0;
                let area =
                    if dragged { Mask::from_rect(width, height, rect) } else { Mask::new(width, height) };
                (area, combine)
            }
            SelectionDrag::Lasso { points, combine } => (Mask::from_polygon(width, height, &points), combine),
        };
        self.combine_selection(area, combine);
    }

    fn combine_selection(&mut self, area: Mask, combine: Combine) {
        let current = self.document.selection();
        let selection = match (combine, current) {
            (Combine::Replace, _) | (Combine::Add, None) => area,
            (Combine::Add, Some(current)) => {
                let mut selection = Mask::clone(current);
                selection.union(&area);
                selection
            }
            (Combine::Subtract, Some(current)) => {
                let mut selection = Mask::clone(current);
                selection.subtract(&area);
                selection
            }
            // With nothing selected there is nothing to take away from.
            (Combine::Subtract, None) => return,
        };
        self.set_selection((!selection.is_empty()).then_some(selection));
    }

    /// Replaces the selection as an undoable step. `None` deselects.
    fn set_selection(&mut self, selection: Option<Mask>) {
        if selection.is_none() && self.document.selection().is_none() {
            return;
        }
        let edit = Edit::SetSelection(selection.map(Arc::new));
        self.history.perform(edit, &mut self.document, self.renderer.pixels());
        self.sync_selection();
    }

    /// Brings the renderer's copy of the selection up to date.
    fn sync_selection(&mut self) {
        self.renderer.set_selection(self.document.selection().map(|mask| mask.as_ref()));
        self.composite_dirty = true;
    }

    /// Erases the selected part of the active layer, or all of it when
    /// nothing is selected.
    fn clear_selected(&mut self) {
        let Some(layer) = self.paintable_layer() else { return };
        if layer.props.alpha_lock {
            // Erasing would change the transparency the lock protects.
            return;
        }
        let bounds = self.renderer.bounds();
        let area = match self.document.selection() {
            Some(selection) => Arc::clone(selection),
            None => Arc::new(Mask::full(bounds.width, bounds.height)),
        };
        let rect = area.bounds();
        self.edit_pixels(layer.id, rect, |pixels| area.erase(rect, pixels));
    }

    /// Copies the selected part of the active layer, or all of its paint.
    /// Returns false, leaving the clipboard alone, if there is nothing there.
    fn copy_selected(&mut self) -> bool {
        let bounds = self.renderer.bounds();
        let target = self.target_id();
        let mut pixels = self.renderer.pixels().read_rect(target, bounds);
        if let Some(selection) = self.document.selection() {
            selection.retain(bounds, &mut pixels);
        }
        let rect = dp_core::painted_bounds(bounds, &pixels);
        if rect.is_empty() {
            return false;
        }
        let row_bytes = rect.width as usize * 4;
        let mut copied = Vec::with_capacity(rect.byte_len());
        for y in rect.y..rect.y + rect.height {
            let start = (y as usize * bounds.width as usize + rect.x as usize) * 4;
            copied.extend_from_slice(&pixels[start..start + row_bytes]);
        }
        self.clipboard = Some(Clipboard { rect, pixels: copied });
        true
    }

    /// Pastes the clipboard as a new layer above the active one and lifts
    /// it, ready to be moved into place.
    fn paste(&mut self) -> bool {
        let Some(clipboard) = &self.clipboard else { return false };
        if !self.document.can_add_layer() {
            return false;
        }
        let bounds = self.renderer.bounds();
        let source = clipboard.rect;
        // Content goes back where it was copied from; if that is outside
        // this canvas (copied from another, larger one), it is centred.
        let fits = source.x + source.width <= bounds.width && source.y + source.height <= bounds.height;
        let (left, top) = if fits {
            (i64::from(source.x), i64::from(source.y))
        } else {
            (
                (i64::from(bounds.width) - i64::from(source.width)) / 2,
                (i64::from(bounds.height) - i64::from(source.height)) / 2,
            )
        };
        let mut pixels = vec![0u8; bounds.byte_len()];
        for row in 0..i64::from(source.height) {
            let y = top + row;
            // Rows and columns that fall outside the canvas are cropped.
            let (x0, x1) = (left.max(0), (left + i64::from(source.width)).min(i64::from(bounds.width)));
            if y < 0 || y >= i64::from(bounds.height) || x0 >= x1 {
                continue;
            }
            let from = ((row * i64::from(source.width) + (x0 - left)) * 4) as usize;
            let to = ((y * i64::from(bounds.width) + x0) * 4) as usize;
            let len = ((x1 - x0) * 4) as usize;
            pixels[to..to + len].copy_from_slice(&clipboard.pixels[from..from + len]);
        }

        let (index, parent) = self.insertion_point();
        let mut layer = self.document.new_layer();
        layer.parent = parent;
        let insert = Edit::InsertLayer { index, layer, pixels: Some(Snapshot::new(bounds, &pixels)) };
        // The old selection would otherwise limit what can be moved.
        let edit = Edit::Group(vec![insert, Edit::SetSelection(None)]);
        if !self.history.perform(edit, &mut self.document, self.renderer.pixels()) {
            return false;
        }
        self.sync_selection();
        self.begin_transform();
        true
    }

    fn duplicate_layer(&mut self, id: LayerId) -> bool {
        let Some(index) = self.document.index_of(id) else { return false };
        let original = self.document.layers()[index].clone();
        if original.is_folder() || !self.document.can_add_layer() {
            return false;
        }
        let bounds = self.renderer.bounds();
        let pixels = self.renderer.pixels().read_rect(id, bounds);
        let mut copy = self.document.new_layer();
        copy.props = dp_core::LayerProps { name: format!("{} copia", original.props.name), ..original.props };
        copy.parent = original.parent;
        let copy_id = copy.id;
        let mut edits = vec![Edit::InsertLayer {
            index: index + 1,
            layer: copy,
            pixels: Some(Snapshot::new(bounds, &pixels)),
        }];
        if original.has_mask {
            let mask = self.renderer.pixels().read_rect(id.mask(), bounds);
            edits.push(Edit::SetMask { id: copy_id, mask: Some(Snapshot::new(bounds, &mask)) });
        }
        self.history.perform(Edit::Group(edits), &mut self.document, self.renderer.pixels())
    }

    // --- Layer masks --------------------------------------------------------

    /// Gives `id` a mask that shows the selection, or everything if nothing
    /// is selected, and turns the tools to it.
    fn add_mask(&mut self, id: LayerId) -> bool {
        if self.document.layer(id).is_none_or(|layer| layer.has_mask) {
            return false;
        }
        let bounds = self.renderer.bounds();
        // A mask is kept like a layer: white paint where it shows.
        let pixels: Vec<u8> = match self.document.selection() {
            Some(selection) => selection.as_bytes().iter().flat_map(|value| [*value; 4]).collect(),
            None => vec![255; bounds.byte_len()],
        };
        let edit = Edit::SetMask { id, mask: Some(Snapshot::new(bounds, &pixels)) };
        let added = self.history.perform(edit, &mut self.document, self.renderer.pixels());
        if added {
            self.document.set_active(id);
            self.mask_target = true;
        }
        added
    }

    fn delete_mask(&mut self, id: LayerId) -> bool {
        if !self.document.layer(id).is_some_and(|layer| layer.has_mask) {
            return false;
        }
        self.history.perform(Edit::SetMask { id, mask: None }, &mut self.document, self.renderer.pixels())
    }

    /// Erases from `id` what its mask hides and removes the mask, as one
    /// undo step. A folder's mask cannot be applied: it has no pixels.
    fn apply_mask(&mut self, id: LayerId) -> bool {
        let Some(layer) = self.document.layer(id).filter(|layer| layer.has_mask) else { return false };
        if layer.is_folder() {
            self.error =
                Some("La máscara de una carpeta no se puede aplicar: la carpeta no tiene píxeles.".into());
            return false;
        }
        let bounds = self.renderer.bounds();
        let masked = self.masked_pixels(id);
        let edits = vec![
            Edit::Pixels { layer: id, snapshot: Snapshot::new(bounds, &masked) },
            Edit::SetMask { id, mask: None },
        ];
        self.history.perform(Edit::Group(edits), &mut self.document, self.renderer.pixels())
    }

    /// The pixels of layer `id` as they show: with what its mask hides, if
    /// it has one that is on, erased.
    fn masked_pixels(&mut self, id: LayerId) -> Vec<u8> {
        let bounds = self.renderer.bounds();
        let mut pixels = self.renderer.pixels().read_rect(id, bounds);
        if self.document.layer(id).is_some_and(Layer::is_masked) {
            let mask = self.renderer.pixels().read_rect(id.mask(), bounds);
            for (pixel, mask) in pixels.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                let shown = u32::from(mask[3]);
                for channel in pixel {
                    *channel = ((u32::from(*channel) * shown + 127) / 255) as u8;
                }
            }
        }
        pixels
    }

    /// Merges a layer into the layer directly below it in the same folder,
    /// as a single undo step.
    fn merge_down(&mut self, id: LayerId) -> bool {
        let Some(index) = self.document.index_of(id).filter(|&index| index > 0) else { return false };
        let above = self.document.layers()[index].clone();
        let below = &self.document.layers()[index - 1];
        if above.is_folder() || below.is_folder() || below.parent != above.parent {
            return false;
        }
        if below.has_mask {
            // What is merged in would fall under the lower layer's mask.
            self.error =
                Some("La capa de debajo tiene máscara. Aplícala o quítala antes de fusionar.".to_owned());
            return false;
        }
        let below = below.id;
        let Some(merged) = self.renderer.merged_pixels(below, &above) else { return false };
        let snapshot = Snapshot::new(self.renderer.bounds(), &merged);
        let edit = Edit::Group(vec![Edit::Pixels { layer: below, snapshot }, Edit::RemoveLayer { id }]);
        self.history.perform(edit, &mut self.document, self.renderer.pixels())
    }

    // --- Actions --------------------------------------------------------

    /// Performs something the user asked for through the UI or a shortcut.
    /// `canvas_rect` is the canvas area in physical pixels.
    pub fn apply(&mut self, action: Action, canvas_rect: egui::Rect) {
        // The few actions allowed while a dialog is open.
        match action {
            Action::DismissError => {
                self.error = None;
                return;
            }
            Action::DismissNotice => {
                self.notice = None;
                return;
            }
            Action::Recover => {
                self.recover();
                return;
            }
            Action::DiscardRecovery => {
                if let Some((recovery, _)) = self.recovery.take() {
                    recovery.discard();
                }
                return;
            }
            Action::UnsavedCancel => {
                self.awaiting_confirmation = None;
                return;
            }
            Action::UnsavedDiscard => {
                if let Some(guarded) = self.awaiting_confirmation.take() {
                    self.run_guarded(guarded);
                }
                return;
            }
            Action::UnsavedSave => {
                if let Some(guarded) = self.awaiting_confirmation.take() {
                    if self.save(false) {
                        self.run_guarded(guarded);
                    }
                }
                return;
            }
            _ if self.is_blocked() => return,
            Action::ApplyTransform => {
                self.apply_transform();
                return;
            }
            Action::CancelTransform => {
                self.cancel_transform();
                return;
            }
            Action::ApplyFilter => {
                self.apply_filter();
                return;
            }
            Action::CancelFilter => {
                self.filter = None;
                self.composite_dirty = true;
                return;
            }
            Action::SetFilter(filter) => {
                if let Some((_, current)) = &mut self.filter {
                    *current = filter.sanitized();
                    self.composite_dirty = true;
                }
                return;
            }
            // Adjustments to the transform in progress must not end it.
            Action::RotateTransform(degrees) => {
                if let Some(transform) = &mut self.transform {
                    transform.rotation += degrees.to_radians();
                    self.composite_dirty = true;
                }
                return;
            }
            Action::FlipTransform { horizontal } => {
                if let Some(transform) = &mut self.transform {
                    transform.scale *= if horizontal { vec2(-1.0, 1.0) } else { vec2(1.0, -1.0) };
                    self.composite_dirty = true;
                }
                return;
            }
            _ => {}
        }

        // Everything below changes or reads the document as a whole.
        let view_only = matches!(
            action,
            Action::FitView
                | Action::ActualSize
                | Action::Zoom(_)
                | Action::CenterView(_)
                | Action::ResetRotation
        );
        if !view_only {
            self.finish_stroke();
            // Anything else acts on the layers as they are, so content
            // being transformed is put down first, and so is a filter.
            self.apply_transform();
            self.apply_filter();
        }
        let center = vec2(canvas_rect.center().x, canvas_rect.center().y);
        let changed = match action {
            Action::FitView => {
                self.fit(canvas_rect);
                false
            }
            Action::ActualSize => {
                self.view.set_zoom_about(center, 1.0);
                false
            }
            Action::Zoom(factor) => {
                self.view.zoom_about(center, factor);
                false
            }
            Action::CenterView([x, y]) => {
                self.view.pan(center - self.view.to_screen(vec2(x, y)));
                false
            }
            Action::ResetRotation => {
                self.view.rotate_about(center, -self.view.rotation);
                false
            }
            Action::Undo => {
                let undone = self.history.undo(&mut self.document, self.renderer.pixels());
                self.sync_selection();
                undone
            }
            Action::Redo => {
                let redone = self.history.redo(&mut self.document, self.renderer.pixels());
                self.sync_selection();
                redone
            }
            Action::DuplicateLayer(id) => self.duplicate_layer(id),
            Action::AddMask(id) => self.add_mask(id),
            Action::DeleteMask(id) => self.delete_mask(id),
            Action::ApplyMask(id) => self.apply_mask(id),
            Action::EditMask(editing) => {
                self.mask_target = editing;
                false
            }
            Action::MergeDown(id) => self.merge_down(id),
            Action::BeginFilter(filter) => {
                self.begin_filter(filter);
                false
            }
            Action::ApplyFilter | Action::CancelFilter | Action::SetFilter(_) => false,
            Action::SetGuides(guides) => {
                self.guides = guides;
                self.guide_drag = None;
                return;
            }
            Action::SelectAll => {
                let bounds = self.renderer.bounds();
                self.set_selection(Some(Mask::full(bounds.width, bounds.height)));
                false
            }
            Action::Deselect => {
                self.set_selection(None);
                false
            }
            Action::InvertSelection => {
                // With nothing selected everything is editable; its inverse
                // would be an empty selection, which is the same as none.
                if let Some(selection) = self.document.selection() {
                    let mut inverted = Mask::clone(selection);
                    inverted.invert();
                    self.set_selection((!inverted.is_empty()).then_some(inverted));
                }
                false
            }
            Action::BeginTransform => {
                self.begin_transform();
                false
            }
            Action::ApplyTransform | Action::CancelTransform => false,
            Action::RotateTransform(_) | Action::FlipTransform { .. } => false,
            Action::Copy => {
                self.copy_selected();
                false
            }
            Action::Cut => {
                if self.copy_selected() {
                    self.clear_selected();
                }
                false
            }
            Action::Paste => self.paste(),
            Action::Recover | Action::DiscardRecovery | Action::DismissNotice => false,
            Action::SetTimelapseRecording(recording) => {
                if let Some(recorder) = &mut self.timelapse {
                    recorder.recording = recording;
                }
                false
            }
            Action::ExportTimelapseGif => {
                self.export_timelapse_gif();
                false
            }
            Action::ExportTimelapseFrames => {
                self.export_timelapse_frames();
                false
            }
            Action::ClearSelected => {
                // Marks the document modified itself when pixels change.
                self.clear_selected();
                false
            }
            Action::AddLayer => self.add_layer(false),
            Action::AddFolder => self.add_layer(true),
            Action::DeleteLayer(id) => self.delete_layer(id),
            Action::MoveLayer { id, up } => self.move_layer(id, up),
            Action::MoveIntoFolder(id) => self.move_into_folder(id),
            Action::MoveOutOfFolder(id) => self.move_out_of_folder(id),
            Action::SelectLayer(id) => {
                self.document.set_active(id);
                false
            }
            Action::SetLayerProps { id, props, finished } => {
                let differs = self.document.layer(id).is_some_and(|layer| layer.props != props);
                let changed = differs && self.history.perform_props(id, props, &mut self.document);
                if finished {
                    self.history.close_props();
                }
                changed
            }
            Action::New { width, height, background } => {
                self.guarded(Guarded::New { width, height, background });
                false
            }
            Action::Open => {
                self.guarded(Guarded::Open);
                false
            }
            Action::OpenRecent(index) => {
                self.guarded(Guarded::OpenRecent(index));
                false
            }
            Action::Save => {
                self.save(false);
                false
            }
            Action::SaveAs => {
                self.save(true);
                false
            }
            Action::Export => {
                self.export();
                false
            }
            Action::DismissError | Action::UnsavedCancel | Action::UnsavedDiscard | Action::UnsavedSave => {
                false
            }
            // The brush library belongs to the application, which handles
            // these before they get here.
            Action::ImportBrushes
            | Action::ExportBrush(_)
            | Action::ImportTexture(_)
            | Action::OpenReference
            | Action::ImportPalette
            | Action::ExportPalette => false,
        };
        if changed {
            self.mark_modified();
        }
        self.composite_dirty = true;
    }

    /// Runs `guarded` now, or asks first if there are unsaved changes.
    fn guarded(&mut self, guarded: Guarded) {
        self.finish_stroke();
        if self.modified {
            self.awaiting_confirmation = Some(guarded);
        } else {
            self.run_guarded(guarded);
        }
    }

    fn run_guarded(&mut self, guarded: Guarded) {
        let result = match guarded {
            Guarded::Close => {
                // Closing on purpose: there is nothing to recover next time.
                self.clear_autosave();
                self.exit_requested = true;
                Ok(())
            }
            Guarded::New { width, height, background } => self.new_document(width, height, background),
            Guarded::Open => self.open(),
            Guarded::OpenRecent(index) => self.open_recent(index),
        };
        self.report(result);
    }

    /// Shows a failure to the user. Returns the value on success.
    fn report<T>(&mut self, result: anyhow::Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::error!("{error:#}");
                self.error = Some(format!("{error:#}"));
                None
            }
        }
    }

    // --- Documents and files ---------------------------------------------

    /// Replaces the open document. `layers` holds premultiplied RGBA8 pixels
    /// for some or all of its layers.
    fn set_document(&mut self, document: Document, layers: &[(LayerId, Vec<u8>)], path: Option<PathBuf>) {
        let mut renderer = CanvasRenderer::new(&self.device, &self.queue, self.target_format, &document);
        let bounds = renderer.bounds();
        for (id, pixels) in layers {
            renderer.pixels().write_rect(*id, bounds, pixels);
        }
        self.document = document;
        self.document_serial += 1;
        self.renderer = renderer;
        self.history = History::new(HISTORY_BUDGET_BYTES);
        self.path = path;
        self.modified = false;
        self.clear_autosave();
        // A different document starts a different timelapse.
        self.timelapse_pending = false;
        if let Some(recorder) = &mut self.timelapse {
            recorder.clear();
        }
        self.stroke = None;
        self.selection_drag = None;
        self.gradient_drag = None;
        self.fill_drag = None;
        self.guide_drag = None;
        self.guides = Guides::centered(self.document.width(), self.document.height());
        self.transform = None;
        self.mask_target = false;
        self.filter = None;
        self.fit_pending = true;
        self.composite_dirty = true;
    }

    fn new_document(&mut self, width: u32, height: u32, background: [f32; 3]) -> anyhow::Result<()> {
        let max = CanvasRenderer::max_side(&self.device);
        anyhow::ensure!(
            width <= max && height <= max,
            "El lienzo de {width} × {height} px supera el máximo de {max} px de este equipo."
        );
        let mut document = Document::new(width, height)?;
        document.background = background.map(|c| if c.is_finite() { c.clamp(0.0, 1.0) } else { 1.0 });
        self.set_document(document, &[], None);
        Ok(())
    }

    fn open(&mut self) -> anyhow::Result<()> {
        let mut extensions = vec![dp_io::DOCUMENT_EXTENSION, dp_io::PSD_EXTENSION, dp_io::ORA_EXTENSION];
        extensions.extend(IMAGE_EXTENSIONS);
        let Some(path) = rfd::FileDialog::new().add_filter("Dibujos e imágenes", &extensions).pick_file()
        else {
            return Ok(());
        };
        self.open_path(&path)
    }

    /// Opens the file given on the command line, reporting failure in the UI.
    pub fn open_at_startup(&mut self, path: &Path) {
        let result = self.open_path(path);
        self.report(result);
    }

    fn open_path(&mut self, path: &Path) -> anyhow::Result<()> {
        let max = CanvasRenderer::max_side(&self.device);
        let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        if extension.as_deref() == Some(dp_io::DOCUMENT_EXTENSION) {
            let loaded = dp_io::load_document(path, max)
                .with_context(|| format!("No se pudo abrir {}", path.display()))?;
            self.set_document(loaded.document, &loaded.layers, Some(path.to_owned()));
            self.note_recent(path);
            if let Some(recorder) = &mut self.timelapse {
                // Carry on from the frames saved with the document. Without
                // them the document still opens; only its history is lost.
                match dp_io::timelapse::extract_timelapse(path, recorder.dir()) {
                    Ok(count) => recorder.resume_from(count),
                    Err(error) => tracing::warn!("could not read the saved timelapse: {error}"),
                }
            }
        } else if let Some(layered) = extension.as_deref().filter(|e| LAYERED_EXTENSIONS.contains(e)) {
            let loaded = if layered == dp_io::PSD_EXTENSION {
                dp_io::import_psd(path, max)
            } else {
                dp_io::import_ora(path, max)
            }
            .with_context(|| format!("No se pudo abrir {}", path.display()))?;
            // Another program's file is not this one's document: saving
            // asks for a DrawPaint file, and exporting writes it back.
            self.set_document(loaded.document, &loaded.layers, None);
        } else {
            let image = dp_io::import_image(path, max)
                .with_context(|| format!("No se pudo abrir {}", path.display()))?;
            let document = Document::new(image.width, image.height)?;
            let layer = document.active();
            // An imported image has no document file yet: saving asks for one.
            self.set_document(document, &[(layer, image.pixels)], None);
        }
        Ok(())
    }

    /// Saves the document, asking for a path if it has none or `ask` is set.
    /// Returns whether it was saved.
    fn save(&mut self, ask: bool) -> bool {
        self.finish_stroke();
        let path = match (&self.path, ask) {
            (Some(path), false) => path.clone(),
            _ => {
                let dialog = rfd::FileDialog::new()
                    .add_filter("Documento de DrawPaint", &[dp_io::DOCUMENT_EXTENSION])
                    .set_file_name(self.file_name().unwrap_or("Sin título.dpaint"));
                match dialog.save_file() {
                    Some(path) => with_default_extension(path, dp_io::DOCUMENT_EXTENSION),
                    None => return false,
                }
            }
        };
        let result = self.save_to(&path);
        let saved = self.report(result).is_some();
        if saved {
            self.note_recent(&path);
            self.path = Some(path);
            self.modified = false;
            self.clear_autosave();
        }
        saved
    }

    fn save_to(&mut self, path: &Path) -> anyhow::Result<()> {
        let timelapse = self.timelapse_frames();
        let merged = self.renderer.flatten(&self.document);
        let bounds = self.renderer.bounds();
        let pixels = self.renderer.pixels();
        dp_io::save_document(path, &self.document, |id| pixels.read_rect(id, bounds), &merged, &timelapse)
            .with_context(|| format!("No se pudo guardar {}", path.display()))
    }

    fn export(&mut self) {
        self.finish_stroke();
        let stem = self.path.as_deref().and_then(Path::file_stem).and_then(|s| s.to_str());
        let dialog = rfd::FileDialog::new()
            .add_filter("PNG", &["png"])
            .add_filter("JPEG", &["jpg", "jpeg"])
            .add_filter("Photoshop, con capas (PSD)", &[dp_io::PSD_EXTENSION])
            .add_filter("OpenRaster, con capas (ORA)", &[dp_io::ORA_EXTENSION])
            .set_file_name(format!("{}.png", stem.unwrap_or("Sin título")));
        let Some(path) = dialog.save_file() else { return };
        let result = self.export_to(&with_default_extension(path, "png"));
        self.report(result);
    }

    fn export_to(&mut self, path: &Path) -> anyhow::Result<()> {
        let bounds = self.renderer.bounds();
        let flat = self.renderer.flatten(&self.document);
        let extension = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
        // These formats get each layer as it shows: what a mask hides is
        // left out, since the mask itself is not written.
        let document = self.document.clone();
        let layer_pixels = |id| self.masked_pixels(id);
        match extension.as_deref() {
            Some(dp_io::PSD_EXTENSION) => dp_io::export_psd(path, &document, layer_pixels, &flat),
            Some(dp_io::ORA_EXTENSION) => dp_io::export_ora(path, &document, layer_pixels, &flat),
            _ => dp_io::export_image(path, bounds.width, bounds.height, &flat),
        }
        .with_context(|| format!("No se pudo exportar {}", path.display()))
    }

    // --- Frame ------------------------------------------------------------

    fn fit(&mut self, canvas_rect: egui::Rect) {
        let (min, size) = (canvas_rect.min, canvas_rect.size());
        self.view = ViewTransform::fit(self.document.size(), vec2(min.x, min.y), vec2(size.x, size.y));
    }

    /// Fits a new document to the canvas area once that area is known.
    pub fn fit_if_pending(&mut self, canvas_rect: egui::Rect) {
        if self.fit_pending && canvas_rect.is_positive() {
            self.fit(canvas_rect);
            self.fit_pending = false;
        }
    }

    /// Brings the composite up to date outside the normal frame.
    fn refresh_composite(&mut self) {
        if self.composite_dirty {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.composite(&mut encoder);
            self.queue.submit([encoder.finish()]);
        }
    }

    fn composite(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let stroke = self.stroke.as_ref().map(|stroke| (stroke.layer, Preview::Stroke(stroke.style)));
        let gradient = self.gradient_drag.as_ref().map(|drag| (drag.layer, Preview::Stroke(drag.style)));
        let stroke = stroke.or(gradient);
        let lifted = self.transform.as_ref().map(|t| (t.layer, Preview::Floating(t.matrix())));
        let filtered = self.filter.map(|(layer, filter)| (layer, Preview::Filter(filter)));
        self.renderer.composite(encoder, &self.document, stroke.or(lifted).or(filtered));
        self.composite_dirty = false;
    }

    /// Records this frame's canvas work. `target_size` is the window size in
    /// physical pixels.
    pub fn prepare_frame(&mut self, encoder: &mut wgpu::CommandEncoder, target_size: Vec2) {
        if self.composite_dirty {
            self.composite(encoder);
        }
        self.renderer.set_view(self.view.canvas_to_screen(), target_size);
    }

    /// The two textures the flattened picture alternates between, and which
    /// of them holds the latest. They change when another document is
    /// opened, which `document_serial` tells.
    pub fn composite_views(&self) -> ([&wgpu::TextureView; 2], usize) {
        self.renderer.composite_views()
    }

    /// Goes up every time the open document is replaced by another.
    pub fn document_serial(&self) -> u64 {
        self.document_serial
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.renderer.draw(pass);
    }
}

fn with_default_extension(mut path: PathBuf, extension: &str) -> PathBuf {
    if path.extension().is_none() {
        path.set_extension(extension);
    }
    path
}

#[cfg(test)]
// Tests set up their tool settings step by step, as a user would.
#[allow(clippy::field_reassign_with_default)]
mod tests {
    use dp_core::BlendMode;
    use dp_input::{DeviceKind, Phase, PointerSample};

    use super::*;

    const CANVAS_AREA: egui::Rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(800.0, 600.0));

    /// Software Vulkan drivers have crashed when several devices compile
    /// shaders at the same time, which only parallel tests do. GPU tests
    /// take turns.
    static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());

    type GpuTurn = std::sync::MutexGuard<'static, ()>;

    /// Returns `None` when the machine has no usable graphics adapter; with
    /// `DP_REQUIRE_GPU=1` that is a failure instead. The first element keeps
    /// other GPU tests waiting; hold it for the whole test.
    fn session() -> Option<(GpuTurn, Session)> {
        // A test that failed while holding the lock must not fail the others.
        let turn = GPU.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
            Ok(adapter) => adapter,
            Err(error) => {
                assert!(std::env::var_os("DP_REQUIRE_GPU").is_none(), "no graphics adapter: {error}");
                eprintln!("skipping: no graphics adapter ({error})");
                return None;
            }
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let mut session = Session::new(&device, &queue, dp_render::CANVAS_FORMAT).unwrap();
        // A small canvas shown 1:1 keeps the test fast and coordinates simple.
        session.new_document(64, 48, [1.0; 3]).unwrap();
        session.view = ViewTransform::default();
        session.fit_pending = false;
        Some((turn, session))
    }

    fn sample(phase: Phase, x: f32, y: f32) -> PointerSample {
        let pressure = if phase == Phase::Up { 0.0 } else { 1.0 };
        PointerSample {
            device: DeviceKind::Pen,
            phase,
            pos: vec2(x, y),
            pressure,
            tilt: Vec2::ZERO,
            twist: 0.0,
            time: 0.0,
        }
    }

    /// Draws a horizontal line at `y` with the current brush.
    fn draw_line(session: &mut Session, ui: &mut UiState, y: f32) {
        session.pointer(&sample(Phase::Down, 10.0, y), PAINT, ui);
        session.pointer(&sample(Phase::Move, 50.0, y), PAINT, ui);
        session.pointer(&sample(Phase::Up, 50.0, y), PAINT, ui);
    }

    fn flat(session: &mut Session) -> Vec<u8> {
        session.renderer.flatten(&session.document)
    }

    fn pixel(pixels: &[u8], x: usize, y: usize) -> [u8; 4] {
        pixels[(y * 64 + x) * 4..][..4].try_into().unwrap()
    }

    fn hard_brush(ui: &mut UiState, color: [f32; 3]) {
        ui.brush = dp_brush::BrushParams {
            size: 8.0,
            hardness: 1.0,
            pressure_affects_size: false,
            ..Default::default()
        };
        ui.color = color;
    }

    const PAINT: PointerContext = PointerContext {
        may_start: true,
        pick_color: false,
        combine: Combine::Replace,
        free_scale: false,
        constrain: false,
    };
    const PICK: PointerContext = PointerContext { pick_color: true, ..PAINT };

    const WHITE: [u8; 4] = [255, 255, 255, 255];
    const RED: [u8; 4] = [255, 0, 0, 255];
    const BLUE: [u8; 4] = [0, 0, 255, 255];

    #[test]
    fn paint_layers_undo_and_redo() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        assert!(!session.modified);

        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        draw_line(&mut session, &mut ui, 12.0);
        assert!(session.modified);
        assert_eq!(pixel(&flat(&mut session), 30, 12), RED);

        // A second layer on top, painted blue across the same pixels.
        session.apply(Action::AddLayer, CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 2);
        hard_brush(&mut ui, [0.0, 0.0, 1.0]);
        draw_line(&mut session, &mut ui, 12.0);
        assert_eq!(pixel(&flat(&mut session), 30, 12), BLUE);

        // Hiding the top layer reveals the red line below.
        let top = session.document.active();
        let hidden = dp_core::LayerProps { visible: false, ..session.document.active_layer().props.clone() };
        session.apply(Action::SetLayerProps { id: top, props: hidden, finished: true }, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 30, 12), RED);

        // Undo walks back: visibility, blue stroke, new layer, red stroke.
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 30, 12), BLUE);
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 30, 12), RED);
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 1);
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 30, 12), WHITE);
        assert!(!session.history.can_undo());

        for _ in 0..4 {
            session.apply(Action::Redo, CANVAS_AREA);
        }
        assert_eq!(session.document.layers().len(), 2);
        assert_eq!(pixel(&flat(&mut session), 30, 12), RED, "top layer is hidden again");
    }

    #[test]
    fn eraser_and_eyedropper() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        draw_line(&mut session, &mut ui, 20.0);

        // Alt + click picks the colour under the pointer without painting.
        ui.color = [0.0, 1.0, 0.0];
        session.pointer(&sample(Phase::Down, 30.0, 20.0), PICK, &mut ui);
        session.pointer(&sample(Phase::Up, 30.0, 20.0), PICK, &mut ui);
        assert_eq!(ui.color, [1.0, 0.0, 0.0]);
        assert_eq!(pixel(&flat(&mut session), 30, 20), RED);

        // The eraser end of the pen erases whatever the brush settings say.
        let mut down = sample(Phase::Down, 10.0, 20.0);
        down.device = DeviceKind::Eraser;
        session.pointer(&down, PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 50.0, 20.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 50.0, 20.0), PAINT, &mut ui);
        assert_eq!(pixel(&flat(&mut session), 30, 20), WHITE);
    }

    #[test]
    fn hidden_layer_refuses_paint() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        let id = session.document.active();
        let hidden = dp_core::LayerProps { visible: false, ..session.document.active_layer().props.clone() };
        session.apply(Action::SetLayerProps { id, props: hidden, finished: true }, CANVAS_AREA);
        draw_line(&mut session, &mut ui, 12.0);
        assert!(session.error.is_some());
        assert!(!session.is_painting());
        // While the message is up nothing else happens until it is dismissed.
        assert!(session.is_blocked());
        session.apply(Action::AddLayer, CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 1);
        session.apply(Action::DismissError, CANVAS_AREA);
        assert!(!session.is_blocked());
    }

    #[test]
    fn save_reopen_and_export() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        draw_line(&mut session, &mut ui, 12.0);
        session.apply(Action::AddLayer, CANVAS_AREA);
        hard_brush(&mut ui, [0.0, 0.0, 1.0]);
        draw_line(&mut session, &mut ui, 30.0);
        let top = session.document.active();
        let props = dp_core::LayerProps {
            name: "Tinta".to_owned(),
            opacity: 0.5,
            blend: BlendMode::Multiply,
            ..session.document.active_layer().props.clone()
        };
        session.apply(Action::SetLayerProps { id: top, props, finished: true }, CANVAS_AREA);
        let document = session.document.clone();
        let image = flat(&mut session);

        let dir = std::env::temp_dir().join(format!("drawpaint-session-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("test.dpaint");
        session.save_to(&file).unwrap();
        let png = dir.join("test.png");
        session.export_to(&png).unwrap();

        // Start over, then load the saved document back.
        session.new_document(16, 16, [1.0; 3]).unwrap();
        assert_ne!(session.document, document);
        session.open_path(&file).unwrap();
        assert_eq!(session.document, document);
        assert_eq!(flat(&mut session), image);
        assert!(!session.modified && !session.history.can_undo());
        assert_eq!(session.file_name(), Some("test.dpaint"));

        // The exported PNG opens as a single-layer document with the same picture.
        session.open_path(&png).unwrap();
        assert_eq!(session.document.layers().len(), 1);
        assert_eq!(flat(&mut session), image);
        assert_eq!(session.file_name(), None);

        let missing = session.open_path(&dir.join("missing.dpaint"));
        assert!(missing.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unsaved_changes_are_guarded() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        draw_line(&mut session, &mut ui, 12.0);

        // Closing with unsaved work asks first; cancelling keeps everything.
        session.request_close();
        assert!(session.is_blocked() && !session.exit_requested());
        session.apply(Action::UnsavedCancel, CANVAS_AREA);
        assert!(!session.is_blocked() && !session.exit_requested());
        assert!(session.modified);

        // A new canvas discards the work only after confirmation.
        session.apply(Action::New { width: 20, height: 10, background: [0.0, 0.0, 1.0] }, CANVAS_AREA);
        assert_eq!(session.document.width(), 64, "nothing is replaced before the answer");
        session.apply(Action::UnsavedDiscard, CANVAS_AREA);
        assert_eq!((session.document.width(), session.document.height()), (20, 10));
        assert!(!session.modified);
        // The paper has the colour asked for.
        assert_eq!(flat(&mut session)[..4], BLUE);

        // With nothing to lose, closing is immediate.
        session.request_close();
        assert!(session.exit_requested());
    }

    /// Presses at `from`, drags to `to` and releases, with the active tool.
    fn drag(session: &mut Session, ui: &mut UiState, from: (f32, f32), to: (f32, f32), combine: Combine) {
        let context = PointerContext { combine, ..PAINT };
        session.pointer(&sample(Phase::Down, from.0, from.1), context, ui);
        session.pointer(&sample(Phase::Move, to.0, to.1), context, ui);
        session.pointer(&sample(Phase::Up, to.0, to.1), context, ui);
    }

    fn click(session: &mut Session, ui: &mut UiState, x: f32, y: f32) {
        session.pointer(&sample(Phase::Down, x, y), PAINT, ui);
        session.pointer(&sample(Phase::Up, x, y), PAINT, ui);
    }

    fn selection_bounds(session: &Session) -> Option<Rect> {
        session.document.selection().map(|mask| mask.bounds())
    }

    fn set_props(session: &mut Session, change: impl FnOnce(&mut dp_core::LayerProps)) {
        let id = session.document.active();
        let mut props = session.document.active_layer().props.clone();
        change(&mut props);
        session.apply(Action::SetLayerProps { id, props, finished: true }, CANVAS_AREA);
    }

    /// A red line across the whole canvas at y = 24, splitting it in two.
    fn divided_canvas(session: &mut Session, ui: &mut UiState) {
        hard_brush(ui, [1.0, 0.0, 0.0]);
        ui.tool = Tool::Brush;
        drag(session, ui, (-10.0, 24.0), (80.0, 24.0), Combine::Replace);
    }

    #[test]
    fn bucket_fill_stops_at_lines() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        divided_canvas(&mut session, &mut ui);

        ui.tool = Tool::Fill;
        ui.color = [0.0, 0.0, 1.0];
        ui.flood = FloodSettings { tolerance: 16, all_layers: true, grow: 0, close_gaps: 0 };
        click(&mut session, &mut ui, 30.0, 5.0);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 30, 5), BLUE);
        assert_eq!(pixel(&image, 2, 15), BLUE, "the whole upper area is filled");
        assert_eq!(pixel(&image, 30, 24), RED, "the line is untouched");
        assert_eq!(pixel(&image, 30, 40), WHITE, "the fill does not cross the line");

        // Filling is one undo step.
        session.apply(Action::Undo, CANVAS_AREA);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 30, 5), WHITE);
        assert_eq!(pixel(&image, 30, 24), RED);

        // Looking only at the active layer, an empty layer above the line
        // art is one single area: the fill ignores the line below.
        session.apply(Action::AddLayer, CANVAS_AREA);
        ui.flood.all_layers = false;
        click(&mut session, &mut ui, 30.0, 5.0);
        assert_eq!(pixel(&flat(&mut session), 30, 40), BLUE);
    }

    #[test]
    fn fill_and_brush_respect_the_selection() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState { tool: Tool::SelectRect, ..Default::default() };
        drag(&mut session, &mut ui, (10.0, 10.0), (30.0, 30.0), Combine::Replace);
        assert_eq!(selection_bounds(&session), Some(Rect::new(10, 10, 20, 20)));

        // The whole canvas is one colour, but only the selection is filled.
        ui.tool = Tool::Fill;
        ui.color = [0.0, 0.0, 1.0];
        ui.flood.grow = 0;
        click(&mut session, &mut ui, 50.0, 40.0);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 20, 20), BLUE);
        assert_eq!(pixel(&image, 9, 20), WHITE);
        assert_eq!(pixel(&image, 50, 40), WHITE);

        // A brush stroke across the canvas only lands inside the selection.
        ui.tool = Tool::Brush;
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        drag(&mut session, &mut ui, (0.0, 20.0), (60.0, 20.0), Combine::Replace);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 20, 20), RED);
        assert_eq!(pixel(&image, 5, 20), WHITE);
        assert_eq!(pixel(&image, 45, 20), WHITE);

        // Delete erases only the selected part of the layer.
        session.apply(Action::Deselect, CANVAS_AREA);
        drag(&mut session, &mut ui, (0.0, 40.0), (60.0, 40.0), Combine::Replace);
        ui.tool = Tool::SelectRect;
        drag(&mut session, &mut ui, (0.0, 0.0), (20.0, 48.0), Combine::Replace);
        session.apply(Action::ClearSelected, CANVAS_AREA);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 10, 40), WHITE, "erased inside the selection");
        assert_eq!(pixel(&image, 40, 40), RED, "kept outside it");
    }

    #[test]
    fn selection_tools_combine_and_undo() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState { tool: Tool::SelectRect, ..Default::default() };

        drag(&mut session, &mut ui, (10.0, 10.0), (20.0, 20.0), Combine::Replace);
        // Shift adds, Ctrl subtracts.
        drag(&mut session, &mut ui, (30.0, 10.0), (40.0, 20.0), Combine::Add);
        assert_eq!(selection_bounds(&session), Some(Rect::new(10, 10, 30, 10)));
        drag(&mut session, &mut ui, (0.0, 0.0), (25.0, 48.0), Combine::Subtract);
        assert_eq!(selection_bounds(&session), Some(Rect::new(30, 10, 10, 10)));
        // Selecting is not a change to the picture.
        assert!(!session.modified);

        // Each change is an undo step, and the outline follows.
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(selection_bounds(&session), Some(Rect::new(10, 10, 30, 10)));
        session.apply(Action::Redo, CANVAS_AREA);
        assert_eq!(selection_bounds(&session), Some(Rect::new(30, 10, 10, 10)));

        // Dragging backwards and past the canvas edge still gives a rectangle.
        drag(&mut session, &mut ui, (70.0, 60.0), (50.0, 40.0), Combine::Replace);
        assert_eq!(selection_bounds(&session), Some(Rect::new(50, 40, 14, 8)));

        session.apply(Action::InvertSelection, CANVAS_AREA);
        let selection = session.document.selection().unwrap();
        assert_eq!((selection.get(0, 0), selection.get(60, 45)), (255, 0));

        // A click without dragging deselects; so does the menu.
        click(&mut session, &mut ui, 5.0, 5.0);
        assert_eq!(selection_bounds(&session), None);
        session.apply(Action::SelectAll, CANVAS_AREA);
        assert_eq!(selection_bounds(&session), Some(Rect::from_size(64, 48)));
        session.apply(Action::Deselect, CANVAS_AREA);
        assert_eq!(selection_bounds(&session), None);
        // Nothing selected: subtracting and inverting have nothing to act on.
        drag(&mut session, &mut ui, (0.0, 0.0), (9.0, 9.0), Combine::Subtract);
        session.apply(Action::InvertSelection, CANVAS_AREA);
        assert_eq!(selection_bounds(&session), None);

        // The lasso selects the inside of the dragged outline.
        ui.tool = Tool::SelectLasso;
        let context = PAINT;
        session.pointer(&sample(Phase::Down, 10.0, 10.0), context, &mut ui);
        session.pointer(&sample(Phase::Move, 40.0, 10.0), context, &mut ui);
        assert_eq!(session.drag_preview()[0].len(), 2);
        session.pointer(&sample(Phase::Move, 10.0, 40.0), context, &mut ui);
        session.pointer(&sample(Phase::Up, 10.0, 40.0), context, &mut ui);
        assert!(session.drag_preview().is_empty());
        let selection = session.document.selection().unwrap();
        assert_eq!((selection.get(15, 15), selection.get(35, 35)), (255, 0));
    }

    #[test]
    fn magic_wand_selects_an_area() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        divided_canvas(&mut session, &mut ui);

        ui.tool = Tool::SelectWand;
        ui.flood = FloodSettings { tolerance: 16, all_layers: true, grow: 0, close_gaps: 0 };
        click(&mut session, &mut ui, 30.0, 40.0);
        let selection = session.document.selection().unwrap();
        assert_eq!(selection.get(30, 40), 255);
        assert_eq!(selection.get(30, 24), 0, "the line is not part of the area");
        assert_eq!(selection.get(30, 5), 0, "nor is the other side");
        // Clicking the line itself selects just the line.
        click(&mut session, &mut ui, 30.0, 24.0);
        let selection = session.document.selection().unwrap();
        assert_eq!((selection.get(30, 24), selection.get(30, 40)), (255, 0));
    }

    #[test]
    fn alpha_lock_keeps_paint_inside_existing_paint() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        divided_canvas(&mut session, &mut ui);
        set_props(&mut session, |props| props.alpha_lock = true);

        // A vertical blue stroke crossing the red line.
        hard_brush(&mut ui, [0.0, 0.0, 1.0]);
        drag(&mut session, &mut ui, (30.0, 0.0), (30.0, 47.0), Combine::Replace);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 30, 24), BLUE, "the line is recoloured");
        assert_eq!(pixel(&image, 30, 8), WHITE, "nothing is painted where the layer was empty");

        // Fill and delete obey the lock too.
        ui.tool = Tool::Fill;
        ui.flood = FloodSettings { tolerance: 16, all_layers: true, grow: 0, close_gaps: 0 };
        click(&mut session, &mut ui, 5.0, 5.0);
        session.apply(Action::ClearSelected, CANVAS_AREA);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 5, 5), WHITE);
        assert_eq!(pixel(&image, 5, 24), RED);
    }

    #[test]
    fn duplicate_and_merge_layers() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        divided_canvas(&mut session, &mut ui);
        let bottom = session.document.active();

        session.apply(Action::DuplicateLayer(bottom), CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 2);
        let copy = session.document.active_layer().clone();
        assert_ne!(copy.id, bottom);
        assert_eq!(copy.props.name, "Capa 1 copia");
        // The copy holds the same pixels: hiding the original changes nothing.
        let bounds = session.renderer.bounds();
        let original = session.renderer.pixels().read_rect(bottom, bounds);
        assert_eq!(session.renderer.pixels().read_rect(copy.id, bounds), original);

        // Paint on the copy, then merge it down.
        hard_brush(&mut ui, [0.0, 0.0, 1.0]);
        drag(&mut session, &mut ui, (30.0, 0.0), (30.0, 47.0), Combine::Replace);
        let before_merge = flat(&mut session);
        session.apply(Action::MergeDown(copy.id), CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 1);
        assert_eq!(session.document.active(), bottom);
        assert_eq!(flat(&mut session), before_merge);

        // One undo brings both layers back.
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 2);
        assert_eq!(flat(&mut session), before_merge);
        assert_eq!(session.renderer.pixels().read_rect(bottom, bounds), original);

        // The bottom layer has nothing below to merge into.
        session.apply(Action::MergeDown(bottom), CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 2);
    }

    /// A red square covering canvas pixels 10..20 on both axes.
    fn red_square(session: &mut Session, ui: &mut UiState) {
        ui.tool = Tool::SelectRect;
        drag(session, ui, (10.0, 10.0), (20.0, 20.0), Combine::Replace);
        ui.tool = Tool::Fill;
        ui.color = [1.0, 0.0, 0.0];
        ui.flood = FloodSettings { tolerance: 0, all_layers: false, grow: 0, close_gaps: 0 };
        click(session, ui, 15.0, 15.0);
        session.apply(Action::Deselect, CANVAS_AREA);
    }

    #[test]
    fn transform_moves_content_and_undoes_in_one_step() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        red_square(&mut session, &mut ui);
        let before = flat(&mut session);

        session.apply(Action::BeginTransform, CANVAS_AREA);
        assert!(session.is_transforming());
        // Lifting alone changes nothing on screen.
        assert_eq!(flat_with_preview(&mut session), before);

        // Drag from inside the box: the content follows the pointer.
        drag(&mut session, &mut ui, (15.0, 15.0), (35.0, 25.0), Combine::Replace);
        let preview = flat_with_preview(&mut session);
        assert_eq!(pixel(&preview, 35, 25), RED);
        assert_eq!(pixel(&preview, 15, 15), WHITE);

        session.apply(Action::ApplyTransform, CANVAS_AREA);
        assert!(!session.is_transforming());
        let moved = flat(&mut session);
        assert_eq!(pixel(&moved, 31, 21), RED);
        assert_eq!(pixel(&moved, 38, 28), RED);
        assert_eq!(pixel(&moved, 29, 21), WHITE);
        assert_eq!(pixel(&moved, 15, 15), WHITE);

        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(flat(&mut session), before);
        session.apply(Action::Redo, CANVAS_AREA);
        assert_eq!(flat(&mut session), moved);
    }

    /// The picture as the window shows it, work in progress included.
    fn flat_with_preview(session: &mut Session) -> Vec<u8> {
        session.composite_dirty = true;
        session.refresh_composite();
        session.renderer.read_composite(session.renderer.bounds())
    }

    #[test]
    fn transform_cancel_and_untouched_apply_change_nothing() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        red_square(&mut session, &mut ui);
        let before = flat(&mut session);
        let bounds = session.renderer.bounds();
        let layer = session.document.active();
        let pixels_before = session.renderer.pixels().read_rect(layer, bounds);

        session.apply(Action::BeginTransform, CANVAS_AREA);
        drag(&mut session, &mut ui, (15.0, 15.0), (40.0, 30.0), Combine::Replace);
        session.apply(Action::CancelTransform, CANVAS_AREA);
        assert_eq!(flat(&mut session), before);
        assert_eq!(session.renderer.pixels().read_rect(layer, bounds), pixels_before);

        // Applying without having moved anything is not an undo step.
        let had_undo_steps = session.history.can_redo();
        session.apply(Action::BeginTransform, CANVAS_AREA);
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        assert_eq!(session.renderer.pixels().read_rect(layer, bounds), pixels_before);
        assert_eq!(session.history.can_redo(), had_undo_steps);
        session.apply(Action::Undo, CANVAS_AREA);
        // The newest undo step is still the deselect from before: undoing
        // it brings the selection back.
        assert!(session.document.selection().is_some());
    }

    #[test]
    fn transform_lifts_only_the_selection() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        // A red bar across the canvas; only its left part gets selected.
        divided_canvas(&mut session, &mut ui);
        ui.tool = Tool::SelectRect;
        drag(&mut session, &mut ui, (0.0, 15.0), (20.0, 35.0), Combine::Replace);
        let selection = session.document.selection().cloned();

        session.apply(Action::BeginTransform, CANVAS_AREA);
        drag(&mut session, &mut ui, (10.0, 24.0), (10.0, 40.0), Combine::Replace);
        // Another action while transforming puts the content down first.
        session.apply(Action::AddLayer, CANVAS_AREA);
        assert!(!session.is_transforming());
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 10, 40), RED, "the selected part moved down");
        assert_eq!(pixel(&image, 10, 24), WHITE, "and left a hole behind");
        assert_eq!(pixel(&image, 40, 24), RED, "the rest of the bar stayed");
        assert!(session.document.selection().is_none(), "the selection is dropped");

        // Undo the new layer, then the transform: pixels and selection return together.
        session.apply(Action::Undo, CANVAS_AREA);
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 10, 24), RED);
        assert_eq!(session.document.selection().cloned(), selection);
    }

    #[test]
    fn transform_scales_and_rotates() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        red_square(&mut session, &mut ui);

        // Dragging a corner away from the centre scales uniformly. The box
        // is one pixel larger than the content on each side, so its corner
        // sits at (21, 21), 6 px from the centre on each axis.
        session.apply(Action::BeginTransform, CANVAS_AREA);
        drag(&mut session, &mut ui, (21.0, 21.0), (27.0, 27.0), Combine::Replace);
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        let image = flat(&mut session);
        // Twice the size around the same centre: 5..25.
        assert_eq!(pixel(&image, 7, 7), RED);
        assert_eq!(pixel(&image, 23, 23), RED);
        assert_eq!(pixel(&image, 3, 3), WHITE);
        assert_eq!(pixel(&image, 27, 27), WHITE);

        // Shift scales one axis at a time: halve the width only.
        session.apply(Action::BeginTransform, CANVAS_AREA);
        let free = PointerContext { free_scale: true, ..PAINT };
        session.pointer(&sample(Phase::Down, 26.0, 26.0), free, &mut ui);
        session.pointer(&sample(Phase::Move, 20.5, 26.0), free, &mut ui);
        session.pointer(&sample(Phase::Up, 20.5, 26.0), free, &mut ui);
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        let image = flat(&mut session);
        // Width 20 -> 10 (10..20), height unchanged (5..25).
        assert_eq!(pixel(&image, 15, 7), RED);
        assert_eq!(pixel(&image, 7, 15), WHITE);
        assert_eq!(pixel(&image, 22, 15), WHITE);

        // Dragging outside the box rotates: a quarter turn makes the tall
        // bar a wide one.
        session.apply(Action::BeginTransform, CANVAS_AREA);
        drag(&mut session, &mut ui, (45.0, 15.0), (15.0, 45.0), Combine::Replace);
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 7, 15), RED);
        assert_eq!(pixel(&image, 23, 15), RED);
        assert_eq!(pixel(&image, 15, 7), WHITE);
        assert_eq!(pixel(&image, 15, 23), WHITE);
    }

    #[test]
    fn transform_needs_content() {
        let Some((_turn, mut session)) = session() else { return };
        session.apply(Action::BeginTransform, CANVAS_AREA);
        assert!(!session.is_transforming());
        assert!(session.error.is_some());
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("drawpaint-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Writes a recovery copy right now and waits for it to be on disk.
    fn force_autosave(session: &mut Session) {
        session.autosave.as_mut().unwrap().hurry();
        session.autosave_tick();
        session.autosave.as_mut().unwrap().wait();
    }

    #[test]
    fn recovery_copy_survives_a_crash() {
        let Some((_turn, mut session)) = session() else { return };
        let dir = temp_dir("recovery");
        session.enable_autosave(&dir);
        assert!(session.recovery.is_none(), "nothing to recover in an empty folder");
        let mut ui = UiState::default();

        // Nothing changed, nothing due: no copy is written.
        session.autosave.as_mut().unwrap().hurry();
        session.autosave_tick();
        assert!(session.autosave_due().is_none());
        assert!(autosave::pending(&dir).is_empty());

        divided_canvas(&mut session, &mut ui);
        session.apply(Action::AddLayer, CANVAS_AREA);
        assert!(session.autosave_due().is_some());
        // Not due yet: the regular interval has not passed.
        session.autosave_tick();
        assert!(autosave::pending(&dir).is_empty());
        force_autosave(&mut session);
        assert_eq!(autosave::pending(&dir).len(), 1);
        assert!(session.autosave_due().is_none(), "the copy is up to date");
        let document = session.document.clone();
        let image = flat(&mut session);

        // The app "crashes": a new session finds the copy and offers it.
        let (device, queue) = (session.device.clone(), session.queue.clone());
        std::mem::forget(session.autosave.take());
        drop(session);
        let mut session = Session::new(&device, &queue, dp_render::CANVAS_FORMAT).unwrap();
        session.enable_autosave(&dir);
        assert!(session.is_blocked());
        let frame = session.frame(PointerInfo::default(), 4096);
        assert!(frame.recovery.is_some_and(|text| text.starts_with("Sin título")));

        session.apply(Action::Recover, CANVAS_AREA);
        assert!(!session.is_blocked());
        assert_eq!(session.document, document);
        assert_eq!(flat(&mut session), image);
        assert!(session.modified, "recovered work is still unsaved");
        assert_eq!(session.file_name(), None);
        assert!(autosave::pending(&dir).is_empty(), "the old copy is gone");
        // A fresh copy of the recovered work is due at once.
        session.autosave_tick();
        session.autosave.as_mut().unwrap().wait();
        assert_eq!(autosave::pending(&dir).len(), 1);

        // Replacing the document on purpose removes its copy.
        session.new_document(8, 8, [1.0; 3]).unwrap();
        assert!(autosave::pending(&dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recovery_copy_can_be_discarded_and_closing_cleans_up() {
        let Some((_turn, mut session)) = session() else { return };
        let dir = temp_dir("discard");
        session.enable_autosave(&dir);
        let mut ui = UiState::default();
        divided_canvas(&mut session, &mut ui);
        force_autosave(&mut session);

        // A second window opened while the copy exists is offered it too.
        let mut other = Session::new(&session.device, &session.queue, dp_render::CANVAS_FORMAT).unwrap();
        other.enable_autosave(&dir);
        assert!(other.recovery.is_some());
        other.apply(Action::DiscardRecovery, CANVAS_AREA);
        assert!(!other.is_blocked());
        assert!(autosave::pending(&dir).is_empty());

        // Strokes are never interrupted by a copy.
        session.pointer(&sample(Phase::Down, 5.0, 5.0), PAINT, &mut ui);
        session.autosave.as_mut().unwrap().hurry();
        session.autosave_tick();
        session.autosave.as_mut().unwrap().wait();
        assert!(autosave::pending(&dir).is_empty());
        session.pointer(&sample(Phase::Up, 5.0, 5.0), PAINT, &mut ui);
        force_autosave(&mut session);
        assert_eq!(autosave::pending(&dir).len(), 1);

        // Closing and discarding the changes is deliberate: no copy remains.
        session.request_close();
        session.apply(Action::UnsavedDiscard, CANVAS_AREA);
        assert!(session.exit_requested());
        assert!(autosave::pending(&dir).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rotation_handle_and_buttons() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        // A wide bar: 10..40 by 10..20.
        ui.tool = Tool::SelectRect;
        drag(&mut session, &mut ui, (10.0, 10.0), (40.0, 20.0), Combine::Replace);
        ui.tool = Tool::Fill;
        ui.color = [1.0, 0.0, 0.0];
        ui.flood = FloodSettings { tolerance: 0, all_layers: false, grow: 0, close_gaps: 0 };
        click(&mut session, &mut ui, 15.0, 15.0);
        session.apply(Action::Deselect, CANVAS_AREA);

        session.apply(Action::BeginTransform, CANVAS_AREA);
        // The knob sits above the middle of the top edge.
        let knob = session.transform_rotate_handle().unwrap();
        assert!((knob.x - 25.0).abs() < 0.01 && knob.y < 9.0, "{knob:?}");
        // Dragging it a quarter turn around the centre (25, 15) stands the bar up.
        let center = vec2(25.0, 15.0);
        let radius = center.y - knob.y;
        drag(&mut session, &mut ui, (knob.x, knob.y), (center.x + radius, center.y), Combine::Replace);
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 25, 3), RED);
        assert_eq!(pixel(&image, 25, 27), RED);
        assert_eq!(pixel(&image, 12, 15), WHITE);
        assert_eq!(pixel(&image, 38, 15), WHITE);

        // The buttons adjust the transform without ending it.
        session.apply(Action::BeginTransform, CANVAS_AREA);
        session.apply(Action::RotateTransform(90.0), CANVAS_AREA);
        assert!(session.is_transforming());
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 12, 15), RED, "wide again");
        assert_eq!(pixel(&image, 25, 3), WHITE);
    }

    #[test]
    fn flip_mirrors_the_content() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        // Red on the left half of a 20 px wide block, blue on the right.
        ui.flood = FloodSettings { tolerance: 0, all_layers: false, grow: 0, close_gaps: 0 };
        for (x, color) in [(10.0, [1.0, 0.0, 0.0]), (20.0, [0.0, 0.0, 1.0])] {
            ui.tool = Tool::SelectRect;
            drag(&mut session, &mut ui, (x, 10.0), (x + 10.0, 20.0), Combine::Replace);
            ui.tool = Tool::Fill;
            ui.color = color;
            click(&mut session, &mut ui, x + 5.0, 15.0);
        }
        session.apply(Action::Deselect, CANVAS_AREA);
        assert_eq!((pixel(&flat(&mut session), 14, 15), pixel(&flat(&mut session), 25, 15)), (RED, BLUE));

        session.apply(Action::BeginTransform, CANVAS_AREA);
        session.apply(Action::FlipTransform { horizontal: true }, CANVAS_AREA);
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        let image = flat(&mut session);
        assert_eq!((pixel(&image, 14, 15), pixel(&image, 25, 15)), (BLUE, RED));
    }

    #[test]
    fn copy_cut_and_paste() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        // Nothing painted: nothing to copy, nothing to paste.
        session.apply(Action::Copy, CANVAS_AREA);
        session.apply(Action::Paste, CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 1);
        assert!(!session.frame(PointerInfo::default(), 4096).can_paste);

        red_square(&mut session, &mut ui);
        let first = session.document.active();
        // Copy only the left half of the square.
        ui.tool = Tool::SelectRect;
        drag(&mut session, &mut ui, (0.0, 0.0), (15.0, 48.0), Combine::Replace);
        session.apply(Action::Copy, CANVAS_AREA);
        assert!(session.frame(PointerInfo::default(), 4096).can_paste);

        // Paste: a new layer on top, lifted so it can be placed.
        session.apply(Action::Paste, CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 2);
        assert_ne!(session.document.active(), first);
        assert!(session.is_transforming());
        assert!(session.document.selection().is_none());
        drag(&mut session, &mut ui, (12.0, 15.0), (42.0, 35.0), Combine::Replace);
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 42, 35), RED, "the copy, moved");
        assert_eq!(pixel(&image, 46, 35), WHITE, "only half the square was copied");
        assert_eq!(pixel(&image, 17, 15), RED, "the original is intact");

        // Pasting again without moving puts the copy where it came from.
        session.apply(Action::Paste, CANVAS_AREA);
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 3);
        let bounds = session.renderer.bounds();
        let pasted = session.renderer.pixels().read_rect(session.document.active(), bounds);
        assert_eq!(pixel(&pasted, 12, 15), RED);
        assert_eq!(pixel(&pasted, 17, 15), [0, 0, 0, 0]);

        // Cut removes what it copies.
        session.apply(Action::SelectLayer(first), CANVAS_AREA);
        session.apply(Action::Cut, CANVAS_AREA);
        let original = session.renderer.pixels().read_rect(first, bounds);
        assert!(original.iter().all(|&byte| byte == 0), "the whole layer was cut");

        // In a smaller canvas the content no longer fits where it was, so
        // it is centred and cropped.
        session.new_document(8, 8, [1.0; 3]).unwrap();
        session.apply(Action::Paste, CANVAS_AREA);
        session.apply(Action::ApplyTransform, CANVAS_AREA);
        assert_eq!(session.document.layers().len(), 2);
        let image = session.renderer.flatten(&session.document);
        assert_eq!(image[..4], RED, "the 10 px square covers the 8 px canvas");
    }

    /// A session recording its timelapse with no minimum time between frames.
    fn recording_session(name: &str) -> Option<(GpuTurn, Session, PathBuf)> {
        let (turn, mut session) = session()?;
        let root = temp_dir(name);
        session.enable_timelapse(&root);
        session.timelapse.as_mut().unwrap().interval = Duration::ZERO;
        Some((turn, session, root))
    }

    fn frame_count(session: &Session) -> usize {
        session.timelapse.as_ref().unwrap().count()
    }

    #[test]
    fn timelapse_records_changes_only() {
        let Some((_turn, mut session, root)) = recording_session("timelapse") else { return };
        let mut ui = UiState::default();

        session.background_tick();
        assert_eq!(frame_count(&session), 0, "an untouched canvas records nothing");
        assert!(session.background_due().is_none());

        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        // Mid-stroke nothing is recorded; the stroke is one frame once done.
        session.pointer(&sample(Phase::Down, 10.0, 12.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 50.0, 12.0), PAINT, &mut ui);
        session.background_tick();
        assert_eq!(frame_count(&session), 0);
        session.pointer(&sample(Phase::Up, 50.0, 12.0), PAINT, &mut ui);
        assert!(session.background_due().is_some());
        session.background_tick();
        session.background_tick();
        assert_eq!(frame_count(&session), 1);

        // Selecting does not change the picture, so it is not a frame.
        ui.tool = Tool::SelectRect;
        drag(&mut session, &mut ui, (0.0, 0.0), (20.0, 20.0), Combine::Replace);
        session.background_tick();
        assert_eq!(frame_count(&session), 1);

        // With recording off, changes are skipped; turning it back on
        // records the picture as it then stands.
        session.apply(Action::SetTimelapseRecording(false), CANVAS_AREA);
        session.apply(Action::ClearSelected, CANVAS_AREA);
        session.background_tick();
        assert_eq!(frame_count(&session), 1);
        session.apply(Action::SetTimelapseRecording(true), CANVAS_AREA);
        session.background_tick();
        assert_eq!(frame_count(&session), 2);

        // The frames on disk are pictures of the canvas at each moment.
        let frames = session.timelapse_frames();
        assert_eq!(frames.len(), 2);
        let first = image::open(&frames[0]).unwrap().into_rgb8();
        assert_eq!(first.dimensions(), (64, 48));
        let on_line = first.get_pixel(30, 12);
        assert!(on_line[0] > 200 && on_line[1] < 80, "the red line: {on_line:?}");
        let info = session.frame(PointerInfo::default(), 4096).timelapse.unwrap();
        assert_eq!((info.recording, info.frames), (true, 2));

        drop(session);
        assert!(
            std::fs::read_dir(&root).map_or(true, |mut dir| dir.next().is_none()),
            "scratch is cleaned up"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn timelapse_is_saved_reopened_and_exported() {
        let Some((_turn, mut session, root)) = recording_session("timelapse-save") else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        for y in [10.0, 20.0, 30.0] {
            draw_line(&mut session, &mut ui, y);
            session.background_tick();
        }
        assert_eq!(frame_count(&session), 3);
        // A change not yet recorded gets its frame when the document is saved.
        draw_line(&mut session, &mut ui, 40.0);

        let out = temp_dir("timelapse-out");
        std::fs::create_dir_all(&out).unwrap();
        let file = out.join("art.dpaint");
        session.save_to(&file).unwrap();
        assert_eq!(frame_count(&session), 4);

        // A new canvas starts a new timelapse; reopening brings the old one back.
        session.new_document(16, 16, [1.0; 3]).unwrap();
        assert_eq!(frame_count(&session), 0);
        session.open_path(&file).unwrap();
        assert_eq!(frame_count(&session), 4);
        // And it continues where it left off.
        draw_line(&mut session, &mut ui, 15.0);
        session.background_tick();
        assert_eq!(frame_count(&session), 5);

        // Export as loose frames and as a GIF.
        let frames_dir = out.join("frames");
        std::fs::create_dir_all(&frames_dir).unwrap();
        assert_eq!(session.copy_timelapse_frames(&frames_dir).unwrap(), 5);
        assert_eq!(dp_io::timelapse::frames_in(&frames_dir).len(), 5);

        let gif = out.join("timelapse.gif");
        session.start_gif_export(gif.clone());
        assert!(session.frame(PointerInfo::default(), 4096).busy.is_some());
        // Wait for the background export, as the event loop would.
        while session.task.is_some() {
            std::thread::sleep(Duration::from_millis(10));
            session.background_tick();
        }
        assert!(session.error.is_none(), "{:?}", session.error);
        assert!(session.notice.as_deref().is_some_and(|text| text.contains("timelapse.gif")));
        assert!(std::fs::metadata(&gif).unwrap().len() > 100);
        session.apply(Action::DismissNotice, CANVAS_AREA);
        assert!(!session.is_blocked());

        drop(session);
        std::fs::remove_dir_all(&out).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn gradient_tool_fades_across_the_drag() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        ui.tool = Tool::Gradient;
        ui.color = [1.0, 0.0, 0.0];

        // A click without dragging paints nothing.
        click(&mut session, &mut ui, 20.0, 20.0);
        assert!(!session.modified);

        // Mid-drag the line is previewed and nothing is painted yet.
        session.pointer(&sample(Phase::Down, 10.0, 24.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 50.0, 24.0), PAINT, &mut ui);
        assert_eq!(session.drag_preview(), vec![vec![vec2(10.0, 24.0), vec2(50.0, 24.0)]]);
        // The gradient shows as it will be while it is dragged, without
        // being painted yet.
        let shown = flat_with_preview(&mut session);
        assert_eq!(pixel(&shown, 5, 24), RED);
        assert_eq!(pixel(&shown, 60, 24), WHITE);
        assert!(!session.modified && !session.history.can_undo());
        session.pointer(&sample(Phase::Move, 50.0, 30.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 50.0, 24.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 50.0, 24.0), PAINT, &mut ui);
        assert_eq!(flat(&mut session), shown, "what was shown is what is painted");

        let image = flat(&mut session);
        assert_eq!(pixel(&image, 5, 10), RED, "solid before the start, at any height");
        assert_eq!(pixel(&image, 60, 40), WHITE, "nothing past the end");
        let middle = pixel(&image, 30, 24);
        assert!(middle[0] == 255 && (120..=136).contains(&middle[1]), "half red over white: {middle:?}");

        // One undo step; and the selection limits it.
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 5, 10), WHITE);
        ui.tool = Tool::SelectRect;
        drag(&mut session, &mut ui, (0.0, 0.0), (64.0, 20.0), Combine::Replace);
        ui.tool = Tool::Gradient;
        ui.radial_gradient = true;
        drag(&mut session, &mut ui, (32.0, 24.0), (62.0, 24.0), Combine::Replace);
        let image = flat(&mut session);
        assert_eq!(pixel(&image, 32, 30), WHITE, "outside the selection");
        let near = pixel(&image, 32, 18);
        let far = pixel(&image, 55, 18);
        assert!(near[1] < far[1], "fades away from the centre: {near:?} then {far:?}");
    }

    fn layer_names(session: &Session) -> Vec<String> {
        session
            .document
            .layers()
            .iter()
            .map(|layer| format!("{}{}", "  ".repeat(session.document.depth(layer.id)), layer.props.name))
            .collect()
    }

    #[test]
    fn folders_group_move_and_delete_layers() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        let first = session.document.active();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        draw_line(&mut session, &mut ui, 12.0);

        // A folder above the layer; the layer goes into it.
        session.apply(Action::AddFolder, CANVAS_AREA);
        let folder = session.document.active();
        assert!(session.document.active_layer().is_folder());
        session.apply(Action::MoveIntoFolder(first), CANVAS_AREA);
        assert_eq!(layer_names(&session), ["  Capa 1", "Carpeta 2"]);

        // With the folder active, a new layer is created inside it, on top.
        session.apply(Action::SelectLayer(folder), CANVAS_AREA);
        session.apply(Action::AddLayer, CANVAS_AREA);
        let second = session.document.active();
        assert_eq!(layer_names(&session), ["  Capa 1", "  Capa 3", "Carpeta 2"]);
        hard_brush(&mut ui, [0.0, 0.0, 1.0]);
        draw_line(&mut session, &mut ui, 30.0);
        let image = flat(&mut session);
        assert_eq!((pixel(&image, 30, 12), pixel(&image, 30, 30)), (RED, BLUE));

        // Up and down move a layer among the ones beside it in the folder.
        session.apply(Action::MoveLayer { id: second, up: false }, CANVAS_AREA);
        assert_eq!(layer_names(&session), ["  Capa 3", "  Capa 1", "Carpeta 2"]);
        session.apply(Action::MoveLayer { id: second, up: false }, CANVAS_AREA);
        assert_eq!(layer_names(&session), ["  Capa 3", "  Capa 1", "Carpeta 2"], "already at the bottom");
        // Out of the folder: just above it.
        session.apply(Action::MoveOutOfFolder(second), CANVAS_AREA);
        assert_eq!(layer_names(&session), ["  Capa 1", "Carpeta 2", "Capa 3"]);
        // A whole folder moves with its contents.
        session.apply(Action::MoveLayer { id: folder, up: true }, CANVAS_AREA);
        assert_eq!(layer_names(&session), ["Capa 3", "  Capa 1", "Carpeta 2"]);

        // Hiding the folder hides its layer, and it cannot be painted on.
        let hidden =
            dp_core::LayerProps { visible: false, ..session.document.layer(folder).unwrap().props.clone() };
        session.apply(Action::SetLayerProps { id: folder, props: hidden, finished: true }, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 30, 12), WHITE);
        session.apply(Action::SelectLayer(first), CANVAS_AREA);
        draw_line(&mut session, &mut ui, 40.0);
        assert!(session.error.is_some());
        session.apply(Action::DismissError, CANVAS_AREA);
        // Nor can a folder itself be painted on.
        session.apply(Action::Undo, CANVAS_AREA);
        session.apply(Action::SelectLayer(folder), CANVAS_AREA);
        draw_line(&mut session, &mut ui, 40.0);
        assert!(session.error.take().is_some());

        // Deleting the folder deletes its contents, in one undo step.
        let before = flat(&mut session);
        session.apply(Action::DeleteLayer(folder), CANVAS_AREA);
        assert_eq!(layer_names(&session), ["Capa 3"]);
        assert_eq!(pixel(&flat(&mut session), 30, 12), WHITE);
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(layer_names(&session), ["Capa 3", "  Capa 1", "Carpeta 2"]);
        assert_eq!(flat(&mut session), before);

        // The last pixel layer cannot go, even inside a folder.
        session.apply(Action::DeleteLayer(second), CANVAS_AREA);
        assert_eq!(layer_names(&session), ["  Capa 1", "Carpeta 2"]);
        session.apply(Action::DeleteLayer(folder), CANVAS_AREA);
        assert!(session.error.take().is_some());
        assert_eq!(layer_names(&session), ["  Capa 1", "Carpeta 2"]);
    }

    #[test]
    fn folders_survive_saving_and_recovery_copies() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        let first = session.document.active();
        draw_line(&mut session, &mut ui, 12.0);
        session.apply(Action::AddFolder, CANVAS_AREA);
        session.apply(Action::MoveIntoFolder(first), CANVAS_AREA);
        session.apply(Action::AddFolder, CANVAS_AREA);
        let document = session.document.clone();
        let image = flat(&mut session);

        let dir = temp_dir("folders");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("folders.dpaint");
        session.save_to(&file).unwrap();
        session.new_document(8, 8, [1.0; 3]).unwrap();
        session.open_path(&file).unwrap();
        assert_eq!(session.document, document);
        assert_eq!(flat(&mut session), image);
        // A recovery copy only reads back the layers that have pixels.
        assert_eq!(session.snapshot().layers.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recent_drawings_are_remembered_between_runs() {
        let Some((_turn, mut session)) = session() else { return };
        let dir = temp_dir("recent");
        std::fs::create_dir_all(&dir).unwrap();
        let list = dir.join("recent.json");
        session.enable_recent(&list);
        assert!(session.recent().is_empty());
        let mut ui = UiState::default();

        // Opening a drawing puts it at the front; so does opening it again.
        let (first, second) = (dir.join("one.dpaint"), dir.join("two.dpaint"));
        draw_line(&mut session, &mut ui, 12.0);
        session.save_to(&first).unwrap();
        session.save_to(&second).unwrap();
        session.open_path(&first).unwrap();
        session.open_path(&second).unwrap();
        session.open_path(&first).unwrap();
        let names = |session: &Session| -> Vec<String> {
            session.recent().iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect()
        };
        assert_eq!(names(&session), ["one.dpaint", "two.dpaint"]);
        // Plain images are not drawings to come back to.
        let image = dir.join("flat.png");
        session.export_to(&image).unwrap();
        session.open_path(&image).unwrap();
        assert_eq!(names(&session), ["one.dpaint", "two.dpaint"]);

        // The next run finds the list, minus anything that has gone.
        std::fs::remove_file(&first).unwrap();
        let mut next = Session::new(&session.device, &session.queue, dp_render::CANVAS_FORMAT).unwrap();
        next.enable_recent(&list);
        assert_eq!(names(&next), ["two.dpaint"]);

        // Opening from the gallery, with unsaved work protected as usual.
        draw_line(&mut next, &mut ui, 30.0);
        next.apply(Action::OpenRecent(0), CANVAS_AREA);
        assert!(next.is_blocked() && next.file_name().is_none(), "asks before discarding");
        next.apply(Action::UnsavedDiscard, CANVAS_AREA);
        assert_eq!(next.file_name(), Some("two.dpaint"));

        // A drawing that vanished is reported and dropped from the list.
        std::fs::remove_file(&second).unwrap();
        next.apply(Action::OpenRecent(0), CANVAS_AREA);
        assert!(next.error.take().is_some());
        assert!(next.recent().is_empty());
        // An index with nothing behind it does nothing.
        next.apply(Action::OpenRecent(5), CANVAS_AREA);
        assert!(next.error.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
    fn guides(session: &mut Session, change: impl FnOnce(&mut Guides)) {
        let mut guides = session.guides;
        change(&mut guides);
        session.apply(Action::SetGuides(guides), CANVAS_AREA);
    }

    #[test]
    fn symmetry_repeats_strokes_as_one_undo_step() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        guides(&mut session, |guides| guides.symmetry.kind = dp_core::SymmetryKind::Mirror);

        // A short stroke on the left appears mirrored on the right.
        session.pointer(&sample(Phase::Down, 8.0, 10.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 14.0, 10.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 14.0, 10.0), PAINT, &mut ui);
        let pixels = flat(&mut session);
        assert_eq!(pixel(&pixels, 10, 10), RED);
        assert_eq!(pixel(&pixels, 53, 10), RED);
        assert_eq!(pixel(&pixels, 32, 10), WHITE);
        assert_eq!(pixel(&pixels, 10, 38), WHITE);
        session.apply(Action::Undo, CANVAS_AREA);
        assert!(flat(&mut session).chunks_exact(4).all(|p| p == WHITE));

        // Four-way symmetry reaches every corner.
        guides(&mut session, |guides| guides.symmetry.kind = dp_core::SymmetryKind::Quad);
        session.pointer(&sample(Phase::Down, 8.0, 10.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 8.0, 10.0), PAINT, &mut ui);
        let pixels = flat(&mut session);
        for (x, y) in [(8, 10), (55, 10), (8, 37), (55, 37)] {
            assert_eq!(pixel(&pixels, x, y), RED, "{x},{y}");
        }
    }

    #[test]
    fn ruler_keeps_a_wobbly_stroke_straight() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        ui.brush.size = 4.0;
        guides(&mut session, |guides| guides.rulers[0].kind = dp_core::RulerKind::Parallel);

        session.pointer(&sample(Phase::Down, 8.0, 20.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 30.0, 34.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 50.0, 8.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 50.0, 8.0), PAINT, &mut ui);
        let pixels = flat(&mut session);
        // The whole stroke stays on the row where it began.
        assert_eq!(pixel(&pixels, 30, 20), RED);
        assert_eq!(pixel(&pixels, 49, 20), RED);
        assert_eq!(pixel(&pixels, 30, 33), WHITE);
        assert_eq!(pixel(&pixels, 50, 9), WHITE);
    }

    #[test]
    fn guide_handles_move_instead_of_painting() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        guides(&mut session, |guides| {
            guides.symmetry.kind = dp_core::SymmetryKind::Mirror;
            guides.editing = true;
        });
        assert_eq!(session.guide_overlay(Tool::Brush).handles.len(), 2);
        assert!(session.guide_overlay(Tool::Fill).symmetry.is_empty());

        // Dragging the centre handle moves the axis and paints nothing.
        session.pointer(&sample(Phase::Down, 32.0, 24.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 20.0, 30.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 20.0, 30.0), PAINT, &mut ui);
        assert_eq!(session.guides.symmetry.center, vec2(20.0, 30.0));
        // Elsewhere on the canvas nothing happens while editing.
        session.pointer(&sample(Phase::Down, 50.0, 40.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 50.0, 40.0), PAINT, &mut ui);
        assert!(flat(&mut session).chunks_exact(4).all(|p| p == WHITE));
        assert!(!session.history.can_undo());

        // Outside editing mode the pointer paints again, around the new axis.
        guides(&mut session, |guides| guides.editing = false);
        assert!(session.guide_overlay(Tool::Brush).handles.is_empty());
        session.pointer(&sample(Phase::Down, 10.0, 10.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 10.0, 10.0), PAINT, &mut ui);
        let pixels = flat(&mut session);
        assert_eq!(pixel(&pixels, 10, 10), RED);
        assert_eq!(pixel(&pixels, 30, 10), RED);
    }

    #[test]
    fn shapes_are_outlined_or_filled() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        ui.brush.size = 3.0;
        ui.tool = Tool::Shape;
        ui.shape = dp_core::ShapeKind::Rectangle;

        // Outlined: the edge is painted, the inside is not.
        session.pointer(&sample(Phase::Down, 10.0, 10.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 50.0, 44.0), PAINT, &mut ui);
        // Dragging back must leave nothing of the larger outline behind.
        session.pointer(&sample(Phase::Move, 40.0, 30.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 40.0, 30.0), PAINT, &mut ui);
        let pixels = flat(&mut session);
        for (x, y) in [(10, 20), (25, 10), (40, 20), (25, 30)] {
            assert_eq!(pixel(&pixels, x, y), RED, "{x},{y}");
        }
        assert_eq!(pixel(&pixels, 25, 20), WHITE);
        assert_eq!(pixel(&pixels, 50, 40), WHITE);
        assert_eq!(pixel(&pixels, 30, 44), WHITE);
        session.apply(Action::Undo, CANVAS_AREA);
        assert!(flat(&mut session).chunks_exact(4).all(|p| p == WHITE));

        // Filled, with the constraint: a circle.
        ui.shape = dp_core::ShapeKind::Ellipse;
        ui.shape_filled = true;
        ui.color = [0.0, 0.0, 1.0];
        let round = PointerContext { constrain: true, ..PAINT };
        session.pointer(&sample(Phase::Down, 10.0, 10.0), round, &mut ui);
        session.pointer(&sample(Phase::Move, 30.0, 14.0), round, &mut ui);
        assert_eq!(session.drag_preview().len(), 1);
        session.pointer(&sample(Phase::Up, 30.0, 14.0), round, &mut ui);
        let pixels = flat(&mut session);
        assert_eq!(pixel(&pixels, 20, 20), BLUE);
        assert_eq!(pixel(&pixels, 20, 27), BLUE);
        assert_eq!(pixel(&pixels, 11, 11), WHITE);
        assert_eq!(pixel(&pixels, 20, 32), WHITE);

        // A click without dragging fills nothing.
        session.pointer(&sample(Phase::Down, 50.0, 40.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 50.0, 40.0), PAINT, &mut ui);
        assert_eq!(pixel(&flat(&mut session), 50, 40), WHITE);

        // A straight line, mirrored by symmetry.
        ui.shape = dp_core::ShapeKind::Line;
        guides(&mut session, |guides| guides.symmetry.kind = dp_core::SymmetryKind::Mirror);
        session.pointer(&sample(Phase::Down, 4.0, 40.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 20.0, 44.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 20.0, 44.0), PAINT, &mut ui);
        let pixels = flat(&mut session);
        assert_eq!(pixel(&pixels, 12, 42), BLUE);
        assert_eq!(pixel(&pixels, 51, 42), BLUE);
    }
    #[test]
    fn filters_preview_apply_cancel_and_undo() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        draw_line(&mut session, &mut ui, 20.0);
        let invert = dp_core::Filter::Invert;
        const CYAN: [u8; 4] = [0, 255, 255, 255];

        // While adjusting, the picture shows the filter but nothing is done.
        session.apply(Action::BeginFilter(invert), CANVAS_AREA);
        assert!(session.is_filtering() && session.frame(PointerInfo::default(), 4096).filter.is_some());
        assert_eq!(pixel(&flat_with_preview(&mut session), 30, 20), CYAN);
        // The pointer does not paint meanwhile.
        draw_line(&mut session, &mut ui, 40.0);
        assert_eq!(pixel(&flat_with_preview(&mut session), 30, 40), WHITE);
        session.apply(Action::CancelFilter, CANVAS_AREA);
        assert!(!session.is_filtering());
        assert_eq!(pixel(&flat(&mut session), 30, 20), RED);

        // Changing the settings changes the preview; applying is one step.
        session.apply(Action::BeginFilter(dp_core::Filter::Posterize { levels: 4 }), CANVAS_AREA);
        session.apply(Action::SetFilter(invert), CANVAS_AREA);
        assert_eq!(pixel(&flat_with_preview(&mut session), 30, 20), CYAN);
        session.apply(Action::ApplyFilter, CANVAS_AREA);
        assert!(!session.is_filtering());
        assert_eq!(pixel(&flat(&mut session), 30, 20), CYAN);
        assert_eq!(pixel(&flat(&mut session), 30, 40), WHITE);
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 30, 20), RED);
        session.apply(Action::Redo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 30, 20), CYAN);

        // A neutral filter leaves no undo step.
        session.apply(Action::BeginFilter(dp_core::Filter::ALL[0]), CANVAS_AREA);
        session.apply(Action::ApplyFilter, CANVAS_AREA);
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 30, 20), RED);
        session.apply(Action::Redo, CANVAS_AREA);
        // Another action settles a filter that is still open.
        session.apply(Action::BeginFilter(dp_core::Filter::Grayscale), CANVAS_AREA);
        session.apply(Action::AddLayer, CANVAS_AREA);
        assert!(!session.is_filtering());
        session.apply(Action::Undo, CANVAS_AREA);
        let [r, g, b, _] = pixel(&flat(&mut session), 30, 20);
        assert!(r == g && g == b, "{r} {g} {b}");
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 30, 20), CYAN);

        // Only the selection is filtered.
        ui.tool = Tool::SelectRect;
        drag(&mut session, &mut ui, (0.0, 0.0), (30.0, 48.0), Combine::Replace);
        session.apply(Action::BeginFilter(invert), CANVAS_AREA);
        session.apply(Action::ApplyFilter, CANVAS_AREA);
        let pixels = flat(&mut session);
        assert_ne!(pixel(&pixels, 20, 20), pixel(&pixels, 40, 20));
    }
    #[test]
    fn perspective_rulers_pick_a_line_by_the_stroke_direction() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        ui.brush.size = 3.0;
        // One vanishing point at the centre (32, 24), plus level and upright lines.
        guides(&mut session, |guides| guides.rulers = Guides::perspective(64, 48, 1));

        // Setting off sideways with a wobble: a level line.
        session.pointer(&sample(Phase::Down, 6.0, 40.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 9.0, 40.5), PAINT, &mut ui);
        // Too short to tell the direction yet: nothing more is drawn.
        session.pointer(&sample(Phase::Move, 20.0, 41.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 40.0, 44.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 40.0, 44.0), PAINT, &mut ui);
        // Setting off upwards: an upright line.
        session.pointer(&sample(Phase::Down, 58.0, 40.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 59.0, 20.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 59.0, 20.0), PAINT, &mut ui);
        // Setting off towards the centre from a corner: a line to the point.
        session.pointer(&sample(Phase::Down, 4.0, 3.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 20.0, 13.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 20.0, 13.0), PAINT, &mut ui);

        let pixels = flat(&mut session);
        assert_eq!(pixel(&pixels, 38, 40), RED);
        assert_eq!(pixel(&pixels, 38, 43), WHITE);
        assert_eq!(pixel(&pixels, 58, 22), RED);
        assert_eq!(pixel(&pixels, 61, 22), WHITE);
        // (18, 13.5) lies on the line from (4, 3) to (32, 24).
        assert_eq!(pixel(&pixels, 18, 13), RED);
        assert_eq!(pixel(&pixels, 19, 10), WHITE);
        // Each ruler that is on has a handle to drag.
        guides(&mut session, |guides| guides.editing = true);
        assert_eq!(session.guide_overlay(Tool::Brush).handles.len(), 5);
    }
    #[test]
    fn layers_survive_export_to_psd_and_openraster() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        draw_line(&mut session, &mut ui, 10.0);
        session.apply(Action::AddFolder, CANVAS_AREA);
        session.apply(Action::AddLayer, CANVAS_AREA);
        hard_brush(&mut ui, [0.0, 0.0, 1.0]);
        draw_line(&mut session, &mut ui, 30.0);
        set_props(&mut session, |props| {
            props.name = "Azul".to_owned();
            props.opacity = 0.5;
            props.blend = dp_core::BlendMode::Multiply;
        });
        let picture = flat(&mut session);
        let names = layer_names(&session);

        let dir = temp_dir("interchange");
        std::fs::create_dir_all(&dir).unwrap();
        for extension in ["psd", "ora"] {
            let path = dir.join(format!("out.{extension}"));
            session.export_to(&path).unwrap();
            session.modified = false;
            session.open_path(&path).unwrap();
            // The same picture, from the same layers plus one for the paper.
            // To within the rounding of soft edges: these formats keep
            // straight colour, and graphics drivers round differently.
            let reopened = flat(&mut session);
            let worst = reopened.iter().zip(&picture).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert!(worst <= 2, "{extension}: off by {worst}");
            let mut expected = vec!["Fondo".to_owned()];
            expected.extend(names.iter().cloned());
            assert_eq!(layer_names(&session), expected, "{extension}");
            assert!(session.path.is_none(), "saving must ask for a DrawPaint file");
            // Back to the original for the next format.
            session.set_document(Document::new(64, 48).unwrap(), &[], None);
            hard_brush(&mut ui, [1.0, 0.0, 0.0]);
            draw_line(&mut session, &mut ui, 10.0);
            session.apply(Action::AddFolder, CANVAS_AREA);
            session.apply(Action::AddLayer, CANVAS_AREA);
            hard_brush(&mut ui, [0.0, 0.0, 1.0]);
            draw_line(&mut session, &mut ui, 30.0);
            set_props(&mut session, |props| {
                props.name = "Azul".to_owned();
                props.opacity = 0.5;
                props.blend = dp_core::BlendMode::Multiply;
            });
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn layer_masks_hide_without_erasing() {
        let Some((_turn, mut session)) = session() else { return };
        let mut ui = UiState::default();
        hard_brush(&mut ui, [1.0, 0.0, 0.0]);
        draw_line(&mut session, &mut ui, 20.0);
        let layer = session.document.active();
        let bounds = session.renderer.bounds();
        let paint = session.renderer.pixels().read_rect(layer, bounds);

        // A new mask shows everything, and the tools turn to it.
        session.apply(Action::AddMask(layer), CANVAS_AREA);
        assert!(session.document.active_layer().has_mask && session.editing_mask());
        assert_eq!(pixel(&flat(&mut session), 30, 20), RED);

        // Erasing on the mask hides the paint there, and only there.
        ui.brush.erase = true;
        session.pointer(&sample(Phase::Down, 10.0, 20.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 30.0, 20.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 30.0, 20.0), PAINT, &mut ui);
        let pixels = flat(&mut session);
        assert_eq!(pixel(&pixels, 20, 20), WHITE);
        assert_eq!(pixel(&pixels, 45, 20), RED);
        assert_eq!(session.renderer.pixels().read_rect(layer, bounds), paint, "the paint is untouched");

        // Painting on the mask brings it back.
        ui.brush.erase = false;
        session.pointer(&sample(Phase::Down, 10.0, 20.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Move, 20.0, 20.0), PAINT, &mut ui);
        session.pointer(&sample(Phase::Up, 20.0, 20.0), PAINT, &mut ui);
        let pixels = flat(&mut session);
        assert_eq!((pixel(&pixels, 14, 20), pixel(&pixels, 27, 20)), (RED, WHITE));

        // Turned off, the layer shows whole; back on, it hides again.
        set_props(&mut session, |props| props.mask_enabled = false);
        assert_eq!(pixel(&flat(&mut session), 27, 20), RED);
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 27, 20), WHITE);

        // Back on the paint, strokes go to the layer and show through the mask.
        session.apply(Action::EditMask(false), CANVAS_AREA);
        hard_brush(&mut ui, [0.0, 0.0, 1.0]);
        draw_line(&mut session, &mut ui, 20.0);
        let pixels = flat(&mut session);
        assert_eq!(
            (pixel(&pixels, 14, 20), pixel(&pixels, 27, 20), pixel(&pixels, 45, 20)),
            (BLUE, WHITE, BLUE)
        );

        // A copy keeps the mask; saving and reopening keeps it too.
        session.apply(Action::DuplicateLayer(layer), CANVAS_AREA);
        assert!(session.document.active_layer().has_mask);
        session.apply(Action::Undo, CANVAS_AREA);
        let dir = temp_dir("mask");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("masked.dpaint");
        session.save_to(&path).unwrap();
        let shown = flat(&mut session);
        session.modified = false;
        session.open_path(&path).unwrap();
        assert!(session.document.active_layer().has_mask);
        assert_eq!(flat(&mut session), shown);
        // Exported with layers, each layer goes out as it shows.
        let layered = dir.join("masked.psd");
        session.export_to(&layered).unwrap();
        session.open_path(&layered).unwrap();
        // To within the rounding of soft edges, which these formats keep
        // as straight colour.
        let nearly = |a: &[u8], b: &[u8]| a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= 2);
        assert!(nearly(&flat(&mut session), &shown));
        session.open_path(&path).unwrap();
        let layer = session.document.active();

        // Applying the mask erases what it hid, in one step.
        session.apply(Action::ApplyMask(layer), CANVAS_AREA);
        assert!(!session.document.active_layer().has_mask);
        assert!(nearly(&flat(&mut session), &shown));
        assert_eq!(pixel(&session.renderer.pixels().read_rect(layer, bounds), 27, 20)[3], 0);
        session.apply(Action::Undo, CANVAS_AREA);
        assert!(session.document.active_layer().has_mask);
        assert_eq!(pixel(&session.renderer.pixels().read_rect(layer, bounds), 27, 20), BLUE);

        // Removing it shows the layer whole; undo brings the mask back as it was.
        session.apply(Action::DeleteMask(layer), CANVAS_AREA);
        assert_eq!(pixel(&flat(&mut session), 27, 20), BLUE);
        session.apply(Action::Undo, CANVAS_AREA);
        assert_eq!(flat(&mut session), shown);

        // Deleting the layer takes the mask along, and undo restores both.
        session.apply(Action::AddLayer, CANVAS_AREA);
        session.apply(Action::DeleteLayer(layer), CANVAS_AREA);
        assert!(session.document.layer(layer).is_none());
        session.apply(Action::Undo, CANVAS_AREA);
        assert!(session.document.layer(layer).unwrap().has_mask);
        assert_eq!(flat(&mut session), shown);

        // From a selection, the mask shows only what was selected.
        session.apply(Action::DeleteMask(layer), CANVAS_AREA);
        ui.tool = Tool::SelectRect;
        drag(&mut session, &mut ui, (0.0, 0.0), (20.0, 48.0), Combine::Replace);
        session.apply(Action::AddMask(layer), CANVAS_AREA);
        let pixels = flat(&mut session);
        assert_eq!((pixel(&pixels, 14, 20), pixel(&pixels, 45, 20)), (BLUE, WHITE));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
