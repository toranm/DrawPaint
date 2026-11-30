use dp_brush::Dab;
use dp_core::{Document, Filter, Layer, LayerId, Mask, PixelStore, Rect};
use glam::{Affine2, Vec2};

use crate::compositor::{Blend, Group, LayerCompositor, Source};
use crate::filter::FilterPass;
use crate::floating::FloatingLayer;
use crate::pixels::LayerPixels;
use crate::present::CanvasPresenter;
use crate::stroke::{StrokeLayer, StrokeStyle};
use crate::util::{create_texture, read_rgba8, write_pixels};

const SELECTION_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;

/// Work in progress on one layer, shown in place of the layer until it is
/// committed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Preview {
    /// The brush stroke being drawn.
    Stroke(StrokeStyle),
    /// Floating content placed by this matrix, from its texels to canvas
    /// pixels.
    Floating(Affine2),
    /// The layer seen through a filter that is still being adjusted.
    Filter(Filter),
}

/// Everything on the GPU that belongs to one document: its layers, the
/// stroke in progress, the flattened image and its on-screen presentation.
///
/// A renderer is tied to its document's canvas size; a new or opened
/// document gets a new renderer.
pub struct CanvasRenderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    size: (u32, u32),
    pixels: LayerPixels,
    stroke: StrokeLayer,
    floating: FloatingLayer,
    filter: FilterPass,
    compositor: LayerCompositor,
    presenter: CanvasPresenter,
    selection_texture: wgpu::Texture,
    selection: wgpu::TextureView,
    has_selection: bool,
    /// The layer whose "everything below" composite is currently stored.
    below_kept_for: Option<LayerId>,
}

impl CanvasRenderer {
    /// Largest canvas side the device can hold.
    pub fn max_side(device: &wgpu::Device) -> u32 {
        device.limits().max_texture_dimension_2d
    }

    /// Creates the GPU state for `document`, with all its layers transparent.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target_format: wgpu::TextureFormat,
        document: &Document,
    ) -> Self {
        let size = (document.width(), document.height());
        let mut pixels = LayerPixels::new(device.clone(), queue.clone(), size);
        for id in document.pixel_ids() {
            pixels.create_layer(id);
        }
        let (selection_texture, selection) = create_texture(
            device,
            "selection",
            size,
            SELECTION_FORMAT,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let compositor = LayerCompositor::new(device, size);
        let presenter = CanvasPresenter::new(device, target_format, size, &compositor.views(), &selection);
        let mut renderer = Self {
            device: device.clone(),
            queue: queue.clone(),
            size,
            pixels,
            stroke: StrokeLayer::new(device, queue, size),
            floating: FloatingLayer::new(device),
            filter: FilterPass::new(device, size),
            compositor,
            presenter,
            selection_texture,
            selection,
            has_selection: false,
            below_kept_for: None,
        };
        renderer.set_selection(document.selection().map(|mask| mask.as_ref()));
        renderer
    }

    pub fn bounds(&self) -> Rect {
        Rect::from_size(self.size.0, self.size.1)
    }

    /// The layer pixels, for undo/redo and file loading.
    pub fn pixels(&mut self) -> &mut dyn PixelStore {
        &mut self.pixels
    }

    /// Mirrors the document's selection on the GPU, where it limits strokes
    /// and is outlined on screen. Call whenever the selection changes.
    pub fn set_selection(&mut self, selection: Option<&Mask>) {
        self.has_selection = false;
        if let Some(mask) = selection.filter(|mask| mask.size() == self.size) {
            write_pixels(&self.queue, &self.selection_texture, self.bounds(), mask.as_bytes(), 1);
            self.has_selection = true;
        }
        self.presenter.show_selection(self.has_selection);
    }

    /// Starts a new stroke with an empty coverage buffer.
    pub fn begin_stroke(&mut self) {
        self.stroke.begin();
    }

    /// Makes the stroke in progress a gradient over the whole canvas, full
    /// at `start` and fading to nothing at `end`; in circles around `start`
    /// if `radial`. It is shown and committed like any stroke.
    pub fn set_gradient(&mut self, start: Vec2, end: Vec2, radial: bool) {
        self.stroke.gradient(&self.device, &self.queue, start.to_array(), end.to_array(), radial);
    }

    /// Adds dabs to the stroke in progress.
    pub fn queue_dabs(&mut self, dabs: &[Dab]) {
        self.stroke.queue(0, dabs);
    }

    /// Adds dabs to one of several lines the stroke draws at once, as
    /// symmetry does. Each track follows its own path.
    pub fn queue_dabs_on_track(&mut self, track: usize, dabs: &[Dab]) {
        self.stroke.queue(track, dabs);
    }

    /// Applies the stroke in progress to `layer` permanently and returns the
    /// pixels `rect` held before, for undo. `rect` must cover every dab of
    /// the stroke.
    pub fn commit_stroke(&mut self, layer: LayerId, rect: Rect, style: StrokeStyle) -> Vec<u8> {
        let before = self.pixels.read_rect(layer, rect);
        if let Some(target) = self.pixels.get(layer) {
            let selection = self.has_selection.then_some(&self.selection);
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.stroke.render(&self.device, &self.queue, &mut encoder, target, style, selection);
            self.stroke.commit(&mut encoder, &target.texture, rect);
            self.queue.submit([encoder.finish()]);
        }
        self.stroke.begin();
        before
    }

    /// Lifts premultiplied RGBA8 `pixels` of the given size off the canvas,
    /// to be shown through [`Preview::Floating`] and finally committed with
    /// [`CanvasRenderer::commit_floating`].
    pub fn set_floating(&mut self, size: (u32, u32), pixels: &[u8]) {
        self.floating.set(&self.device, &self.queue, size, pixels);
    }

    /// Discards the floating content.
    pub fn clear_floating(&mut self) {
        self.floating.clear();
    }

    /// Draws the floating content into `layer` permanently, placed by
    /// `float_to_canvas`, and discards it.
    pub fn commit_floating(&mut self, layer: LayerId, float_to_canvas: Affine2) {
        if let Some(target) = self.pixels.get(layer) {
            let mut encoder = self.device.create_command_encoder(&Default::default());
            let preview = self.stroke.preview();
            self.floating.render(
                &self.device,
                &self.queue,
                &mut encoder,
                preview,
                &target.view,
                float_to_canvas,
            );
            self.stroke.commit(&mut encoder, &target.texture, self.bounds());
            self.queue.submit([encoder.finish()]);
        }
        self.floating.clear();
    }

    /// Applies `filter` to `layer` permanently, within the selection if
    /// there is one, and returns the layer's pixels from before, for undo.
    pub fn commit_filter(&mut self, layer: LayerId, filter: Filter) -> Vec<u8> {
        let bounds = self.bounds();
        let before = self.pixels.read_rect(layer, bounds);
        if let Some(target) = self.pixels.get(layer) {
            let selection = self.has_selection.then_some(&self.selection);
            let mut encoder = self.device.create_command_encoder(&Default::default());
            let preview = self.stroke.preview();
            self.filter.render(
                &self.device,
                &self.queue,
                &mut encoder,
                &target.view,
                preview,
                selection,
                filter,
            );
            self.stroke.commit(&mut encoder, &target.texture, bounds);
            self.queue.submit([encoder.finish()]);
        }
        before
    }

    /// Flattens the visible layers. `preview` names the layer being worked
    /// on, if any, so the work in progress shows in place.
    pub fn composite(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        document: &Document,
        preview: Option<(LayerId, Preview)>,
    ) {
        if let Some((id, preview)) = preview {
            if let Some(layer) = self.pixels.get(id) {
                match preview {
                    Preview::Stroke(style) => {
                        let selection = self.has_selection.then_some(&self.selection);
                        self.stroke.render(&self.device, &self.queue, encoder, layer, style, selection);
                    }
                    Preview::Floating(float_to_canvas) => {
                        let target = self.stroke.preview();
                        self.floating.render(
                            &self.device,
                            &self.queue,
                            encoder,
                            target,
                            &layer.view,
                            float_to_canvas,
                        );
                    }
                    Preview::Filter(filter) => {
                        let selection = self.has_selection.then_some(&self.selection);
                        let target = self.stroke.preview();
                        self.filter.render(
                            &self.device,
                            &self.queue,
                            encoder,
                            &layer.view,
                            target,
                            selection,
                            filter,
                        );
                    }
                }
            }
        }
        let painted = preview.map(|(id, _)| id);
        // The view to show for a layer: its pixels, or the preview while it
        // is being worked on.
        let view_of = |id: LayerId| -> Option<&wgpu::TextureView> {
            if painted == Some(id) {
                Some(self.stroke.preview())
            } else {
                Some(&self.pixels.get(id)?.view)
            }
        };
        let groups = groups_in(document, None, &view_of);

        // The top-level group that holds the layer being worked on, however
        // deep inside folders it is.
        let working_group = painted.and_then(|id| {
            // Work on a mask is work on its layer, as far as this goes.
            let mut root = document.layer(id.owner())?;
            while let Some(parent) = root.parent.and_then(|parent| document.layer(parent)) {
                root = parent;
            }
            top_level_group_of(document, root.id)
        });

        // While one layer is being worked on nothing below its group can
        // change, so that part is composited once and kept.
        let kept_valid = painted.is_some() && self.below_kept_for == painted;
        self.below_kept_for = painted.filter(|_| working_group.is_some());
        self.compositor.composite(
            &self.device,
            &self.queue,
            encoder,
            document.background,
            &groups,
            working_group,
            kept_valid,
        );
    }

    /// The pixels `below` would hold after merging `above` down into it:
    /// `above` blended over it with its own opacity, mode and clipping.
    /// Returns `None` if either layer has no pixels. Not to be called while
    /// a stroke is in progress.
    pub fn merged_pixels(&mut self, below: LayerId, above: &Layer) -> Option<Vec<u8>> {
        let (below, top) = (self.pixels.get(below)?, self.pixels.get(above.id)?);
        let mask = above.is_masked().then(|| self.pixels.get(above.id.mask())).flatten();
        let layer = Blend {
            view: &top.view,
            opacity: above.props.opacity,
            mode: above.props.blend,
            mask: mask.map(|mask| &mask.view),
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        // The stroke preview is free between strokes and has the right size.
        let target = self.stroke.preview();
        self.compositor.begin_frame();
        self.compositor.blend_into(
            &self.device,
            &self.queue,
            &mut encoder,
            target,
            &below.view,
            layer,
            above.props.clip,
        );
        self.queue.submit([encoder.finish()]);
        Some(read_rgba8(&self.device, &self.queue, self.stroke.preview_texture(), self.bounds()))
    }

    /// Updates the view. `canvas_to_screen` maps canvas pixels to physical
    /// window pixels; `target_size` is the window size in physical pixels.
    pub fn set_view(&mut self, canvas_to_screen: Affine2, target_size: Vec2) {
        self.presenter.set_view(&self.queue, canvas_to_screen, target_size);
    }

    /// Draws the latest composite into the window.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.presenter.draw(pass, self.compositor.result_index());
    }

    /// The two textures the composite alternates between, and which of them
    /// holds the latest one.
    pub fn composite_views(&self) -> ([&wgpu::TextureView; 2], usize) {
        (self.compositor.views(), self.compositor.result_index())
    }

    /// Reads back part of the latest composite as opaque RGBA8.
    pub fn read_composite(&self, rect: Rect) -> Vec<u8> {
        read_rgba8(&self.device, &self.queue, self.compositor.result_texture(), rect)
    }

    /// Composites `document` and reads the whole flattened image back.
    pub fn flatten(&mut self, document: &Document) -> Vec<u8> {
        self.flatten_with(document, None)
    }

    /// Like [`CanvasRenderer::flatten`], with work in progress shown in place.
    pub fn flatten_with(&mut self, document: &Document, preview: Option<(LayerId, Preview)>) -> Vec<u8> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.composite(&mut encoder, document, preview);
        self.queue.submit([encoder.finish()]);
        self.read_composite(self.bounds())
    }
}

fn is_shown(layer: &Layer) -> bool {
    layer.props.visible && layer.props.opacity > 0.0
}

/// Whether a layer is drawn clipped to the one below it in its folder.
/// Folders themselves are never clipped, and the bottom layer of a folder
/// has nothing to clip to.
fn is_clipped(document: &Document, layer: &Layer) -> bool {
    layer.props.clip && !layer.is_folder() && document.clip_base(layer.id).is_some()
}

/// Builds the groups to composite for the contents of `parent`: each
/// unclipped layer or folder with the clipped layers directly above it.
/// A hidden base hides its whole group.
fn groups_in<'a>(
    document: &Document,
    parent: Option<LayerId>,
    view_of: &impl Fn(LayerId) -> Option<&'a wgpu::TextureView>,
) -> Vec<Group<'a>> {
    let mut groups: Vec<Group<'a>> = Vec::new();
    let mut base_shown = false;
    let mask_of = |layer: &Layer| layer.is_masked().then(|| view_of(layer.id.mask())).flatten();
    for layer in document.children(parent) {
        if is_clipped(document, layer) {
            if let (true, Some(group), Some(view)) =
                (base_shown && is_shown(layer), groups.last_mut(), view_of(layer.id))
            {
                let mask = mask_of(layer);
                group.clipped.push(Blend {
                    view,
                    opacity: layer.props.opacity,
                    mode: layer.props.blend,
                    mask,
                });
            }
            continue;
        }
        base_shown = is_shown(layer);
        if !base_shown {
            continue;
        }
        let source = if layer.is_folder() {
            Some(Source::Folder(groups_in(document, Some(layer.id), view_of)))
        } else {
            view_of(layer.id).map(Source::Layer)
        };
        match source {
            Some(source) => groups.push(Group {
                source,
                opacity: layer.props.opacity,
                mode: layer.props.blend,
                mask: mask_of(layer),
                clipped: Vec::new(),
            }),
            None => base_shown = false,
        }
    }
    groups
}

/// The position, among the top-level groups that [`groups_in`] builds, of
/// the group that the top-level layer `id` belongs to. `None` if it is
/// hidden.
fn top_level_group_of(document: &Document, id: LayerId) -> Option<usize> {
    let mut count = 0;
    let mut base_shown = false;
    for layer in document.children(None) {
        if !is_clipped(document, layer) {
            base_shown = is_shown(layer);
            count += usize::from(base_shown);
        }
        if layer.id == id {
            return (base_shown && count > 0).then(|| count - 1);
        }
    }
    None
}
