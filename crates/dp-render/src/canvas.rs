use dp_brush::Dab;
use dp_core::{Document, Layer, LayerId, Mask, PixelStore, Rect};
use glam::{Affine2, Vec2};

use crate::compositor::{ClipMask, CompositeLayer, LayerCompositor};
use crate::floating::FloatingLayer;
use crate::pixels::LayerPixels;
use crate::present::CanvasPresenter;
use crate::stroke::{StrokeLayer, StrokeStyle};
use crate::util::{create_texture, extent, read_rgba8, texture_origin};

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
    compositor: LayerCompositor,
    presenter: CanvasPresenter,
    selection_texture: wgpu::Texture,
    selection: wgpu::TextureView,
    has_selection: bool,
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
        for layer in document.layers() {
            pixels.create_layer(layer.id);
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
            compositor,
            presenter,
            selection_texture,
            selection,
            has_selection: false,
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
            self.queue.write_texture(
                texture_origin(&self.selection_texture, self.bounds()),
                mask.as_bytes(),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.size.0),
                    rows_per_image: None,
                },
                extent(self.size.0, self.size.1),
            );
            self.has_selection = true;
        }
        self.presenter.show_selection(self.has_selection);
    }

    /// Starts a new stroke with an empty coverage buffer.
    pub fn begin_stroke(&mut self) {
        self.stroke.begin();
    }

    /// Adds dabs to the stroke in progress.
    pub fn queue_dabs(&mut self, dabs: &[Dab]) {
        self.stroke.queue(dabs);
    }

    /// Applies the stroke in progress to `layer` permanently and returns the
    /// pixels `rect` held before, for undo. `rect` must cover every dab of
    /// the stroke.
    pub fn commit_stroke(&mut self, layer: LayerId, rect: Rect, style: StrokeStyle) -> Vec<u8> {
        let before = self.pixels.read_rect(layer, rect);
        if let Some(target) = self.pixels.get(layer) {
            let selection = self.has_selection.then_some(&self.selection);
            let mut encoder = self.device.create_command_encoder(&Default::default());
            self.stroke.render(&self.device, &self.queue, &mut encoder, &target.view, style, selection);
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
                        self.stroke.render(&self.device, &self.queue, encoder, &layer.view, style, selection);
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
                }
            }
        }
        let painted = preview.map(|(id, _)| id);
        // The view to show for a layer: its pixels, or the stroke preview
        // while it is being painted on.
        let view_of = |id: LayerId| -> Option<&wgpu::TextureView> {
            if painted == Some(id) {
                Some(self.stroke.preview())
            } else {
                Some(&self.pixels.get(id)?.view)
            }
        };
        let shown = |layer: &Layer| layer.props.visible && layer.props.opacity > 0.0;
        let layers: Vec<CompositeLayer<'_>> = document
            .layers()
            .iter()
            .filter(|layer| shown(layer))
            .filter_map(|layer| {
                let clip = match document.clip_base(layer.id).filter(|_| layer.props.clip) {
                    // A clipped layer disappears together with its base.
                    Some(base) if !shown(base) => return None,
                    Some(base) => Some(ClipMask { view: view_of(base.id)?, opacity: base.props.opacity }),
                    // Nothing below to clip to: the layer shows normally.
                    None => None,
                };
                Some(CompositeLayer {
                    view: view_of(layer.id)?,
                    opacity: layer.props.opacity,
                    blend: layer.props.blend,
                    clip,
                })
            })
            .collect();
        self.compositor.composite(&self.device, &self.queue, encoder, document.background, &layers);
    }

    /// The pixels `below` would hold after merging `above` down into it:
    /// `above` blended over it with its own opacity, mode and clipping.
    /// Returns `None` if either layer has no pixels. Not to be called while
    /// a stroke is in progress.
    pub fn merged_pixels(&mut self, below: LayerId, above: &Layer) -> Option<Vec<u8>> {
        let (below, top) = (self.pixels.get(below)?, self.pixels.get(above.id)?);
        let layer = CompositeLayer {
            view: &top.view,
            opacity: above.props.opacity,
            blend: above.props.blend,
            clip: above.props.clip.then_some(ClipMask { view: &below.view, opacity: 1.0 }),
        };
        let mut encoder = self.device.create_command_encoder(&Default::default());
        // The stroke preview is free between strokes and has the right size.
        let target = self.stroke.preview();
        self.compositor.blend_into(&self.device, &self.queue, &mut encoder, target, &below.view, &layer, 0);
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

    /// Reads back part of the latest composite as opaque RGBA8.
    pub fn read_composite(&self, rect: Rect) -> Vec<u8> {
        read_rgba8(&self.device, &self.queue, self.compositor.result_texture(), rect)
    }

    /// Composites `document` and reads the whole flattened image back.
    pub fn flatten(&mut self, document: &Document) -> Vec<u8> {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        self.composite(&mut encoder, document, None);
        self.queue.submit([encoder.finish()]);
        self.read_composite(self.bounds())
    }
}
