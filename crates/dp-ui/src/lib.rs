//! The egui user interface: menus and panels around the canvas.
//!
//! This crate only describes widgets and reports what the user asked for as
//! [`Action`]s; it never touches the GPU or changes the document itself.
//!
//! UI strings are Spanish for now. Translations arrive with the i18n work
//! planned for phase 4.

mod color;
mod dialogs;
mod gradient;
mod home;
pub mod icons;
mod panels;

use dp_brush::{BrushLibrary, BrushParams};
use dp_core::{Document, Filter, Gradient, Guides, LayerId, LayerProps, Palette, ShapeKind};
use dp_input::DeviceKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    #[default]
    Brush,
    /// Bucket fill of the area under the pointer.
    Fill,
    /// Fades the paint colour to nothing along a dragged line.
    Gradient,
    /// Lines, rectangles and ellipses dragged out with the pointer.
    Shape,
    SelectRect,
    SelectLasso,
    /// Selects the area of similar colour under the pointer.
    SelectWand,
}

impl Tool {
    pub const ALL: [Tool; 7] = [
        Tool::Brush,
        Tool::Fill,
        Tool::Gradient,
        Tool::Shape,
        Tool::SelectRect,
        Tool::SelectLasso,
        Tool::SelectWand,
    ];

    /// Whether rulers and symmetry act on what the tool draws.
    pub fn uses_guides(self) -> bool {
        matches!(self, Tool::Brush | Tool::Shape)
    }

    pub fn is_selection(self) -> bool {
        matches!(self, Tool::SelectRect | Tool::SelectLasso | Tool::SelectWand)
    }
}

/// Settings shared by the bucket fill and the magic wand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloodSettings {
    /// Largest per-channel difference from the clicked colour, 0..=255.
    pub tolerance: u8,
    /// Compare colours on the whole picture instead of the active layer.
    pub all_layers: bool,
    /// Pixels a fill spreads past its edge, to reach under line art.
    pub grow: u32,
    /// Openings in the surrounding lines up to this many pixels wide do not
    /// let the area out. Zero closes none.
    pub close_gaps: u32,
}

impl Default for FloodSettings {
    fn default() -> Self {
        Self { tolerance: 32, all_layers: true, grow: 1, close_gaps: 0 }
    }
}

/// What the "new canvas" dialog is set to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewCanvas {
    /// Width and height in pixels.
    pub size: [u32; 2],
    /// Colour of the paper under the layers.
    pub background: [u8; 3],
}

impl NewCanvas {
    /// A canvas like the one of `document`.
    pub fn like(document: &Document) -> Self {
        let background = document.background.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8);
        Self { size: [document.width(), document.height()], background }
    }
}

/// Everything the panels own and can edit directly.
#[derive(Debug, Clone, PartialEq)]
pub struct UiState {
    pub tool: Tool,
    pub brush: BrushParams,
    /// The brushes on offer: built-in and the user's own.
    pub library: BrushLibrary,
    /// The user's brushes changed and have not been written to disk yet.
    pub library_dirty: bool,
    /// Position in the library of the brush the settings started from.
    pub preset: usize,
    /// Name typed for the brush about to be saved.
    pub brush_name: String,
    /// Straight sRGB-encoded paint colour.
    pub color: [f32; 3],
    /// The paint colour as hue, saturation and brightness, each 0..=1. The
    /// colour picker keeps it, since the colour alone does not give the hue
    /// of a grey.
    pub hsv: [f32; 3],
    /// The user's colour swatches.
    pub palette: Palette,
    /// The palette changed and has not been written to disk yet.
    pub palette_dirty: bool,
    /// Colours painted with lately, most recent first.
    pub recent_colors: Vec<[u8; 3]>,
    /// Gradients the user saved, with their names.
    pub gradients: Vec<(String, Gradient)>,
    /// The saved gradients changed and have not been written to disk yet.
    pub gradients_dirty: bool,
    /// Name typed for the gradient about to be saved.
    pub gradient_name: String,
    /// The reference image window is showing.
    pub reference_open: bool,
    /// Magnification of the reference image.
    pub reference_zoom: f32,
    pub flood: FloodSettings,
    /// Gradients spread in circles from the start point instead of along
    /// the dragged line.
    pub radial_gradient: bool,
    pub shape: ShapeKind,
    /// Closed shapes are filled with colour instead of outlined with the
    /// brush.
    pub shape_filled: bool,
    /// The "new canvas" dialog, while it is open.
    pub new_canvas: Option<NewCanvas>,
    /// The start page, with the recent drawings, is showing instead of the
    /// canvas.
    pub home_open: bool,
}

impl Default for UiState {
    fn default() -> Self {
        let library = BrushLibrary::default();
        Self {
            tool: Tool::default(),
            brush: library.presets()[0].params,
            library,
            library_dirty: false,
            preset: 0,
            brush_name: String::new(),
            color: [0.1, 0.1, 0.1],
            hsv: [0.0, 0.0, 0.1],
            palette: Palette::default(),
            palette_dirty: false,
            recent_colors: Vec::new(),
            gradients: Vec::new(),
            gradients_dirty: false,
            gradient_name: String::new(),
            reference_open: false,
            reference_zoom: 1.0,
            flood: FloodSettings::default(),
            radial_gradient: false,
            shape: ShapeKind::default(),
            shape_filled: false,
            new_canvas: None,
            home_open: false,
        }
    }
}

impl UiState {
    /// Switches to the brush tool with the given preset.
    pub fn select_preset(&mut self, index: usize) {
        if let Some(preset) = self.library.presets().get(index) {
            self.tool = Tool::Brush;
            self.preset = index;
            self.brush = preset.params;
        }
    }

    /// The paint colour as 8-bit channels.
    pub fn color_bytes(&self) -> [u8; 3] {
        self.color.map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
    }

    pub fn set_color_bytes(&mut self, color: [u8; 3]) {
        self.color = color.map(|c| f32::from(c) / 255.0);
    }

    /// Remembers that the current colour was painted with.
    pub fn note_color_used(&mut self) {
        const KEPT: usize = 12;
        let color = self.color_bytes();
        if self.recent_colors.first() != Some(&color) {
            self.recent_colors.retain(|other| *other != color);
            self.recent_colors.insert(0, color);
            self.recent_colors.truncate(KEPT);
        }
    }

    /// Most gradients the user can save.
    pub const MAX_GRADIENTS: usize = 64;

    /// Saves `gradient` under `gradient_name`, in place of the user's
    /// gradient of that name if there is one. Returns whether it was saved.
    pub fn save_gradient(&mut self, gradient: Gradient) -> bool {
        let name: String = self.gradient_name.trim().chars().filter(|c| !c.is_control()).take(32).collect();
        if name.is_empty() {
            return false;
        }
        let existing = self.gradients.iter().position(|(saved, _)| *saved == name);
        match existing {
            Some(index) => self.gradients[index].1 = gradient,
            None if self.gradients.len() < Self::MAX_GRADIENTS => self.gradients.push((name, gradient)),
            None => return false,
        }
        self.gradients_dirty = true;
        self.gradient_name.clear();
        true
    }

    /// Saves the current settings as a brush of the user's under
    /// `brush_name`, and selects it.
    pub fn save_brush(&mut self) {
        if let Ok(index) = self.library.add(&self.brush_name, self.brush) {
            self.preset = index;
            self.library_dirty = true;
            self.brush_name.clear();
        }
    }

    /// Removes the selected brush if it is one of the user's.
    pub fn delete_brush(&mut self) {
        if self.library.remove(self.preset) {
            self.library_dirty = true;
            self.preset = self.preset.saturating_sub(1);
        }
    }
}

/// Diagnostics about the pointer, used to validate tablet support.
#[derive(Debug, Clone, Copy, Default)]
pub struct PointerInfo {
    pub native_pen_backend: bool,
    pub device: Option<DeviceKind>,
    pub pressure: f32,
    pub tilt_degrees: [f32; 2],
    pub samples_per_second: u32,
}

/// A recently used drawing, for the gallery.
#[derive(Debug, Clone, Copy)]
pub struct GalleryItem<'a> {
    /// File name without its folder.
    pub name: &'a str,
    /// Its thumbnail and size in pixels, if it could be read.
    pub thumbnail: Option<(egui::TextureId, [f32; 2])>,
}

/// The picture shown in the reference window.
#[derive(Debug, Clone, Copy)]
pub struct ReferenceImage<'a> {
    pub texture: egui::TextureId,
    /// Width and height in pixels.
    pub size: [u32; 2],
    /// Straight RGBA8, for picking colours from it.
    pub pixels: &'a [u8],
}

impl ReferenceImage<'_> {
    /// The colour at a position given as fractions of the width and height.
    pub fn color_at(&self, at: egui::Vec2) -> Option<[u8; 3]> {
        if !(0.0..1.0).contains(&at.x) || !(0.0..1.0).contains(&at.y) {
            return None;
        }
        let [width, height] = self.size.map(|side| side as usize);
        let (x, y) = ((at.x * width as f32) as usize, (at.y * height as f32) as usize);
        let [r, g, b, _] = self.pixels.get((y * width + x) * 4..)?.first_chunk()?;
        Some([*r, *g, *b])
    }
}

/// The whole picture in small, with the part of it the canvas area shows.
#[derive(Debug, Clone, Copy)]
pub struct Navigator {
    pub texture: egui::TextureId,
    /// Corners of the visible part, in canvas pixels, going round.
    pub view: [[f32; 2]; 4],
}

/// State of the timelapse recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimelapseInfo {
    pub recording: bool,
    pub frames: usize,
}

/// Read-only application state the UI displays this frame.
pub struct Frame<'a> {
    pub document: &'a Document,
    /// File name of the document, if it has been saved.
    pub file_name: Option<&'a str>,
    pub modified: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub zoom: f32,
    pub rotation_degrees: f32,
    /// Largest canvas side the graphics device supports.
    pub max_canvas_side: u32,
    pub pointer: PointerInfo,
    pub guides: Guides,
    /// The tools act on the mask of the active layer instead of on its
    /// paint.
    pub editing_mask: bool,
    /// Layer content is lifted and being moved, scaled or rotated.
    pub transforming: bool,
    /// The filter being adjusted on the active layer, shown but not yet
    /// applied.
    pub filter: Option<Filter>,
    /// Something has been copied and can be pasted.
    pub can_paste: bool,
    /// Recently used drawings, most recent first.
    pub gallery: &'a [GalleryItem<'a>],
    /// The picture for the navigator panel, when it is available.
    pub navigator: Option<Navigator>,
    /// The reference image, if one is loaded.
    pub reference: Option<ReferenceImage<'a>>,
    /// `None` when timelapse recording is unavailable.
    pub timelapse: Option<TimelapseInfo>,
    /// A long task running in the background, named for the status bar.
    pub busy: Option<&'a str>,
    /// Something that finished well and is worth telling, until dismissed.
    pub notice: Option<&'a str>,
    /// A recovery copy from a run that ended unexpectedly, described for the
    /// user, waiting to be recovered or discarded.
    pub recovery: Option<&'a str>,
    /// Ask whether to save the unsaved changes before they are lost.
    pub confirm_unsaved: bool,
    /// An error to show until dismissed.
    pub error: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    New {
        width: u32,
        height: u32,
        /// Colour of the paper under the layers, straight sRGB.
        background: [f32; 3],
    },
    Open,
    Save,
    SaveAs,
    Export,
    /// Opens the drawing at this position of the gallery.
    OpenRecent(usize),
    Undo,
    Redo,
    FitView,
    ActualSize,
    /// Multiplies the zoom of the canvas, about the middle of its area.
    Zoom(f32),
    /// Brings this point of the canvas, in canvas pixels, to the middle of
    /// its area.
    CenterView([f32; 2]),
    ResetRotation,
    AddLayer,
    /// Adds an empty folder above the active layer.
    AddFolder,
    /// Moves a layer into the folder directly above it.
    MoveIntoFolder(LayerId),
    /// Moves a layer out of its folder, to just above it.
    MoveOutOfFolder(LayerId),
    DuplicateLayer(LayerId),
    /// Gives a layer a mask: showing only the selection if there is one,
    /// everything otherwise.
    AddMask(LayerId),
    /// Takes a layer's mask away, leaving the layer whole.
    DeleteMask(LayerId),
    /// Erases from a layer what its mask hides, and takes the mask away.
    ApplyMask(LayerId),
    /// Makes the tools act on the active layer's mask, or back on its paint.
    EditMask(bool),
    DeleteLayer(LayerId),
    /// Merges a layer into the one below it.
    MergeDown(LayerId),
    /// Moves a layer one step up (towards the top) or down.
    MoveLayer {
        id: LayerId,
        up: bool,
    },
    SelectLayer(LayerId),
    /// `finished` is false while a slider is still being dragged.
    SetLayerProps {
        id: LayerId,
        props: LayerProps,
        finished: bool,
    },
    /// Chooses the image shown in the reference window.
    OpenReference,
    /// Replaces the palette with one read from a file.
    ImportPalette,
    /// Writes the palette to a file.
    ExportPalette,
    /// Makes a brush tip or a paper out of an image file.
    ImportTexture(dp_brush::TextureUse),
    /// Adds the brushes of a brush file to the library.
    ImportBrushes,
    /// Writes the brush at this position of the library to a brush file.
    ExportBrush(usize),
    /// Changes the rulers and symmetry.
    SetGuides(Guides),
    SelectAll,
    Deselect,
    InvertSelection,
    /// Erases the selected area of the active layer, or the whole layer when
    /// nothing is selected.
    ClearSelected,
    /// Lifts the selected content of the active layer (or all of it) to
    /// move, scale and rotate it.
    BeginTransform,
    ApplyTransform,
    CancelTransform,
    /// Turns the content being transformed by this many degrees, clockwise.
    RotateTransform(f32),
    /// Mirrors the content being transformed left-to-right or top-to-bottom.
    FlipTransform {
        horizontal: bool,
    },
    /// Starts adjusting a filter on the active layer.
    BeginFilter(Filter),
    /// Changes the settings of the filter being adjusted.
    SetFilter(Filter),
    ApplyFilter,
    CancelFilter,
    /// Copies the selected part of the active layer, or all of it.
    Copy,
    Cut,
    /// Pastes the copied content as a new layer, ready to be placed.
    Paste,
    SetTimelapseRecording(bool),
    /// Saves the timelapse as an animated GIF.
    ExportTimelapseGif,
    /// Copies the timelapse frames into a folder.
    ExportTimelapseFrames,
    DismissNotice,
    /// Answers to the offer of a recovery copy.
    Recover,
    DiscardRecovery,
    /// Answers to the unsaved-changes question.
    UnsavedSave,
    UnsavedDiscard,
    UnsavedCancel,
    DismissError,
}

#[derive(Debug)]
pub struct UiOutput {
    /// The area left for the canvas, in egui points.
    pub canvas_rect: egui::Rect,
    pub actions: Vec<Action>,
}

pub fn show(ui: &mut egui::Ui, state: &mut UiState, frame: &Frame<'_>) -> UiOutput {
    let mut actions = Vec::new();
    if state.home_open {
        // The start page takes the whole window; the canvas waits behind.
        let canvas_rect = ui.available_rect_before_wrap();
        home::show(ui, state, frame, &mut actions);
        dialogs::show(ui.ctx(), state, frame, &mut actions);
        return UiOutput { canvas_rect, actions };
    }
    panels::menu_bar(ui, state, frame, &mut actions);
    panels::command_bar(ui, state, frame, &mut actions);
    panels::tool_panel(ui, state, frame, &mut actions);
    panels::layer_panel(ui, frame, &mut actions);
    panels::reference_window(ui.ctx(), state, frame, &mut actions);
    dialogs::show(ui.ctx(), state, frame, &mut actions);
    UiOutput { canvas_rect: ui.available_rect_before_wrap(), actions }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_colours_keep_the_latest_first_without_repeats() {
        let mut state = UiState::default();
        for color in [[1, 1, 1], [2, 2, 2], [1, 1, 1], [1, 1, 1]] {
            state.set_color_bytes(color);
            assert_eq!(state.color_bytes(), color);
            state.note_color_used();
        }
        assert_eq!(state.recent_colors, vec![[1, 1, 1], [2, 2, 2]]);
        for value in 0..40 {
            state.set_color_bytes([value, 0, 0]);
            state.note_color_used();
        }
        assert_eq!(state.recent_colors.len(), 12);
        assert_eq!(state.recent_colors[0], [39, 0, 0]);
    }

    #[test]
    fn gradients_are_saved_by_name() {
        let mut state = UiState::default();
        assert!(!state.save_gradient(Gradient::GRAYSCALE), "a name is needed");
        state.gradient_name = "  Mío ".to_owned();
        assert!(state.save_gradient(Gradient::GRAYSCALE));
        assert!(state.gradients_dirty && state.gradient_name.is_empty());
        // The same name replaces.
        state.gradient_name = "Mío".to_owned();
        assert!(state.save_gradient(Gradient::PRESETS[1].1));
        assert_eq!(state.gradients, vec![("Mío".to_owned(), Gradient::PRESETS[1].1)]);
        for index in 0..100 {
            state.gradient_name = format!("g{index}");
            state.save_gradient(Gradient::GRAYSCALE);
        }
        assert_eq!(state.gradients.len(), UiState::MAX_GRADIENTS);
    }

    #[test]
    fn reference_image_gives_the_colour_under_a_point() {
        // Two pixels side by side: red, then blue.
        let pixels = [255, 0, 0, 255, 0, 0, 255, 255];
        let reference = ReferenceImage { texture: egui::TextureId::default(), size: [2, 1], pixels: &pixels };
        assert_eq!(reference.color_at(egui::vec2(0.2, 0.5)), Some([255, 0, 0]));
        assert_eq!(reference.color_at(egui::vec2(0.99, 0.0)), Some([0, 0, 255]));
        assert_eq!(reference.color_at(egui::vec2(1.0, 0.5)), None);
        assert_eq!(reference.color_at(egui::vec2(-0.1, 0.5)), None);
    }

    #[test]
    fn saving_and_deleting_brushes_marks_the_library_for_storing() {
        let mut state = UiState::default();
        let builtin = state.library.presets().len();
        state.brush.size = 123.0;
        state.brush_name = "Grande".to_owned();
        state.save_brush();
        assert!(state.library_dirty && state.brush_name.is_empty());
        assert_eq!(state.preset, builtin);
        state.library_dirty = false;
        state.select_preset(0);
        state.delete_brush();
        assert!(!state.library_dirty, "built-in brushes stay");
        state.select_preset(builtin);
        assert_eq!(state.brush.size, 123.0);
        state.delete_brush();
        assert!(state.library_dirty);
        assert_eq!(state.library.presets().len(), builtin);
    }
}
