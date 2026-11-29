use bytemuck::{Pod, Zeroable};
use dp_brush::{BrushKind, Dab};
use dp_core::Rect;

use crate::pixels::LayerTexture;
use crate::util::{color_pass, create_texture, extent, fullscreen_pipeline, texture_origin, uniform_buffer};
use crate::CANVAS_FORMAT;

/// Accumulated coverage needs more than 8 bits: low-flow dabs would
/// otherwise band and never reach full opacity.
const COVERAGE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
/// Reach of the blur brush, in pixels each way.
const BLUR_RADIUS: std::ops::RangeInclusive<f32> = 2.0..=8.0;

/// How a stroke is applied to its layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StrokeStyle {
    pub kind: BrushKind,
    /// Straight sRGB-encoded colour.
    pub color: [f32; 3],
    /// Ceiling for the opacity of the whole stroke.
    pub opacity: f32,
    pub erase: bool,
    /// Recolour existing paint without changing the layer's transparency.
    pub alpha_lock: bool,
    /// Diameter of the brush, which sets how far the blur brush reaches.
    pub size: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Instance {
    center: [f32; 2],
    radius: f32,
    hardness: f32,
    flow: f32,
    /// Movement since the previous dab; only the smudge brush uses it.
    step: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct StyleUniform {
    color: [f32; 3],
    opacity: f32,
    erase: u32,
    alpha_lock: u32,
    masked: u32,
    blur_radius: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct CanvasUniform {
    size: [f32; 2],
    masked: u32,
    alpha_lock: u32,
}

/// The stroke in progress.
///
/// Painting and blurring accumulate dabs in a separate coverage buffer and
/// leave the layer untouched until the stroke is committed. That keeps a
/// stroke from building up past its opacity where it overlaps itself, and
/// lets undo capture the layer exactly as it was.
///
/// Smudging is different: every dab moves the paint the previous dab left,
/// so it works dab by dab on a copy of the layer (the preview).
pub(crate) struct StrokeLayer {
    size: (u32, u32),
    coverage: wgpu::TextureView,
    /// The layer with the stroke applied.
    preview_texture: wgpu::Texture,
    preview: wgpu::TextureView,
    /// Where a smudge dab is drawn before it is copied into the preview,
    /// since a pass cannot read the texture it writes. Created on first use.
    scratch: Option<(wgpu::Texture, wgpu::TextureView)>,
    dab_pipeline: wgpu::RenderPipeline,
    dab_bind_group: wgpu::BindGroup,
    smudge_pipeline: wgpu::RenderPipeline,
    smudge_canvas: wgpu::Buffer,
    sampler: wgpu::Sampler,
    merge_pipeline: wgpu::RenderPipeline,
    style: wgpu::Buffer,
    instances: wgpu::Buffer,
    capacity: usize,
    pending: Vec<Instance>,
    /// Centre of the last dab queued on each track, to give the next one
    /// its step.
    last_center: Vec<Option<[f32; 2]>>,
    /// The next render is the first of a stroke.
    fresh: bool,
}

impl StrokeLayer {
    const INITIAL_CAPACITY: usize = 1024;

    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, size: (u32, u32)) -> Self {
        let attachment = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let (_, coverage) = create_texture(device, "stroke coverage", size, COVERAGE_FORMAT, attachment);
        let (preview_texture, preview) = create_texture(
            device,
            "stroke preview",
            size,
            CANVAS_FORMAT,
            attachment | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        );

        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: size_of::<Instance>() as u64,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &wgpu::vertex_attr_array![
                0 => Float32x2, 1 => Float32, 2 => Float32, 3 => Float32, 4 => Float32x2
            ],
        };
        let dab_pipeline = |label, source, format, blend| {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(source)),
            });
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(instance_layout.clone())],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_main"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };

        // c' = s + c * (1 - s): each dab covers part of what is still uncovered.
        let accumulate = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrc,
            operation: wgpu::BlendOperation::Add,
        };
        let paint = dab_pipeline(
            "dabs",
            include_str!("shaders/dab.wgsl"),
            COVERAGE_FORMAT,
            Some(wgpu::BlendState { color: accumulate, alpha: accumulate }),
        );
        // A vec2<f32> uniform is padded to 16 bytes on some backends.
        let canvas_size = uniform_buffer(device, "dab canvas size", 16);
        queue.write_buffer(&canvas_size, 0, bytemuck::cast_slice(&[size.0 as f32, size.1 as f32, 0.0, 0.0]));
        let dab_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("dabs"),
            layout: &paint.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: canvas_size.as_entire_binding() }],
        });

        Self {
            size,
            coverage,
            preview_texture,
            preview,
            scratch: None,
            dab_pipeline: paint,
            dab_bind_group,
            smudge_pipeline: dab_pipeline("smudge", include_str!("shaders/smudge.wgsl"), CANVAS_FORMAT, None),
            smudge_canvas: uniform_buffer(device, "smudge canvas", size_of::<CanvasUniform>() as u64),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("smudge"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            merge_pipeline: fullscreen_pipeline(
                device,
                "stroke merge",
                include_str!("shaders/stroke_merge.wgsl"),
                CANVAS_FORMAT,
            ),
            style: uniform_buffer(device, "stroke style", size_of::<StyleUniform>() as u64),
            instances: Self::instance_buffer(device, Self::INITIAL_CAPACITY),
            capacity: Self::INITIAL_CAPACITY,
            pending: Vec::new(),
            last_center: Vec::new(),
            fresh: true,
        }
    }

    fn instance_buffer(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("dab instances"),
            size: (capacity * size_of::<Instance>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    /// Starts a new stroke, discarding the previous one.
    pub fn begin(&mut self) {
        self.pending.clear();
        self.last_center.clear();
        self.fresh = true;
    }

    pub fn queue(&mut self, track: usize, dabs: &[Dab]) {
        if self.last_center.len() <= track {
            self.last_center.resize(track + 1, None);
        }
        for dab in dabs {
            let center = dab.center.to_array();
            let last = self.last_center[track].replace(center).unwrap_or(center);
            self.pending.push(Instance {
                center,
                radius: dab.radius,
                hardness: dab.hardness,
                flow: dab.flow,
                step: [center[0] - last[0], center[1] - last[1]],
            });
        }
    }

    /// The layer with the stroke applied, valid after [`StrokeLayer::render`].
    /// Between strokes it doubles as scratch space for other full-canvas
    /// renders.
    pub fn preview(&self) -> &wgpu::TextureView {
        &self.preview
    }

    pub fn preview_texture(&self) -> &wgpu::Texture {
        &self.preview_texture
    }

    /// Applies the queued dabs and rebuilds the preview of `layer` with the
    /// stroke applied. `selection`, when given, limits where the stroke
    /// lands.
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        layer: &LayerTexture,
        style: StrokeStyle,
        selection: Option<&wgpu::TextureView>,
    ) {
        if self.pending.len() > self.capacity {
            self.capacity = self.pending.len().next_power_of_two();
            self.instances = Self::instance_buffer(device, self.capacity);
        }
        queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&self.pending));
        let fresh = std::mem::take(&mut self.fresh);
        if style.kind == BrushKind::Smudge {
            self.render_smudge(device, queue, encoder, layer, style, selection, fresh);
        } else {
            self.render_coverage(device, queue, encoder, layer, style, selection, fresh);
        }
        self.pending.clear();
    }

    /// Paint, erase and blur: dabs add up in the coverage buffer, which is
    /// then applied to the layer in one go.
    #[allow(clippy::too_many_arguments)]
    fn render_coverage(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        layer: &LayerTexture,
        style: StrokeStyle,
        selection: Option<&wgpu::TextureView>,
        fresh: bool,
    ) {
        let load = if fresh { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) } else { wgpu::LoadOp::Load };
        {
            let mut pass = color_pass(encoder, "dabs", &self.coverage, load);
            if !self.pending.is_empty() {
                pass.set_pipeline(&self.dab_pipeline);
                pass.set_bind_group(0, &self.dab_bind_group, &[]);
                pass.set_vertex_buffer(0, self.instances.slice(..));
                pass.draw(0..6, 0..self.pending.len() as u32);
            }
        }

        let blur_radius = if style.kind == BrushKind::Blur {
            (style.size * 0.12).clamp(*BLUR_RADIUS.start(), *BLUR_RADIUS.end()).round() as u32
        } else {
            0
        };
        let uniform = StyleUniform {
            color: style.color,
            opacity: style.opacity.clamp(0.0, 1.0),
            erase: style.erase.into(),
            alpha_lock: style.alpha_lock.into(),
            masked: selection.is_some().into(),
            blur_radius,
        };
        queue.write_buffer(&self.style, 0, bytemuck::bytes_of(&uniform));
        let texture = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("stroke merge"),
            layout: &self.merge_pipeline.get_bind_group_layout(0),
            entries: &[
                texture(0, &layer.view),
                texture(1, &self.coverage),
                wgpu::BindGroupEntry { binding: 2, resource: self.style.as_entire_binding() },
                // Without a selection the slot still needs a texture.
                texture(3, selection.unwrap_or(&self.coverage)),
            ],
        });
        let mut pass = color_pass(encoder, "stroke merge", &self.preview, wgpu::LoadOp::Load);
        pass.set_pipeline(&self.merge_pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Smudge: the preview starts as a copy of the layer and each dab, in
    /// order, mixes the paint under it with the paint one step back.
    #[allow(clippy::too_many_arguments)]
    fn render_smudge(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        layer: &LayerTexture,
        style: StrokeStyle,
        selection: Option<&wgpu::TextureView>,
        fresh: bool,
    ) {
        let full = extent(self.size.0, self.size.1);
        if fresh {
            encoder.copy_texture_to_texture(
                layer.texture.as_image_copy(),
                self.preview_texture.as_image_copy(),
                full,
            );
        }
        if self.pending.is_empty() {
            return;
        }
        let size = self.size;
        let (scratch_texture, scratch) = self.scratch.get_or_insert_with(|| {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC;
            create_texture(device, "smudge scratch", size, CANVAS_FORMAT, usage)
        });
        let uniform = CanvasUniform {
            size: [size.0 as f32, size.1 as f32],
            masked: selection.is_some().into(),
            alpha_lock: style.alpha_lock.into(),
        };
        queue.write_buffer(&self.smudge_canvas, 0, bytemuck::bytes_of(&uniform));
        let texture = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("smudge"),
            layout: &self.smudge_pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.smudge_canvas.as_entire_binding() },
                texture(1, &self.preview),
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                texture(3, selection.unwrap_or(&self.preview)),
            ],
        });
        let bounds = Rect::from_size(size.0, size.1);
        for (index, dab) in self.pending.iter().enumerate() {
            // A dab that has not moved has nothing to drag.
            if dab.step == [0.0, 0.0] {
                continue;
            }
            // One pixel of margin for the soft edge, as in the vertex shader.
            let rect = Rect::around_circle(dab.center.into(), dab.radius + 1.0, bounds);
            if rect.is_empty() {
                continue;
            }
            {
                let mut pass = color_pass(encoder, "smudge dab", scratch, wgpu::LoadOp::Load);
                pass.set_pipeline(&self.smudge_pipeline);
                pass.set_bind_group(0, &bind_group, &[]);
                pass.set_vertex_buffer(0, self.instances.slice(..));
                // Only this dab's own pixels are valid in the scratch
                // texture, and only they are copied back.
                pass.set_scissor_rect(rect.x, rect.y, rect.width, rect.height);
                let instance = index as u32;
                pass.draw(0..6, instance..instance + 1);
            }
            encoder.copy_texture_to_texture(
                texture_origin(scratch_texture, rect),
                texture_origin(&self.preview_texture, rect),
                extent(rect.width, rect.height),
            );
        }
    }

    /// Copies `rect` of the preview into the layer, making the stroke
    /// permanent. Call after [`StrokeLayer::render`] on the same encoder.
    pub fn commit(&self, encoder: &mut wgpu::CommandEncoder, layer: &wgpu::Texture, rect: Rect) {
        debug_assert!(rect.x + rect.width <= self.size.0 && rect.y + rect.height <= self.size.1);
        if rect.is_empty() {
            return;
        }
        encoder.copy_texture_to_texture(
            texture_origin(&self.preview_texture, rect),
            texture_origin(layer, rect),
            extent(rect.width, rect.height),
        );
    }
}
