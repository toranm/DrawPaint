use bytemuck::{Pod, Zeroable};
use dp_brush::{BrushKind, BrushTexture, BrushTip, Dab, TEXTURE_SIDE};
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
    pub tip: BrushTip,
    /// Id of the texture used as paper, or 0 for none.
    pub paper: u64,
    /// How strongly the paper shows through the paint.
    pub grain: f32,
    /// Size of the paper pattern; 1 shows it pixel for pixel.
    pub paper_scale: f32,
}

impl StrokeStyle {
    /// A plain round brush that paints `color`.
    pub const fn plain(color: [f32; 3], size: f32) -> Self {
        Self {
            kind: BrushKind::Paint,
            color,
            opacity: 1.0,
            erase: false,
            alpha_lock: false,
            size,
            tip: BrushTip::Round,
            paper: 0,
            grain: 0.0,
            paper_scale: 1.0,
        }
    }
}

/// Values of `BrushUniform::tip` that are not texture layers.
const TIP_ROUND: i32 = -1;
const TIP_SQUARE: i32 = -2;
const NO_PAPER: i32 = -1;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BrushUniform {
    canvas_size: [f32; 2],
    /// A layer of the texture array, or one of the `TIP_` constants.
    tip: i32,
    /// A layer of the texture array, or `NO_PAPER`.
    paper: i32,
    grain: f32,
    paper_scale: f32,
    _padding: [f32; 2],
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
    angle: f32,
    roundness: f32,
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
struct GradientUniform {
    start: [f32; 2],
    end: [f32; 2],
    radial: u32,
    _padding: [u32; 3],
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
    brush: wgpu::Buffer,
    /// Layer of the texture array holding each brush texture, by its id.
    texture_layers: Vec<(u64, i32)>,
    /// The state of the user's textures the array was built from.
    textures_generation: u64,
    smudge_pipeline: wgpu::RenderPipeline,
    smudge_canvas: wgpu::Buffer,
    sampler: wgpu::Sampler,
    merge_pipeline: wgpu::RenderPipeline,
    gradient_pipeline: wgpu::RenderPipeline,
    gradient: wgpu::Buffer,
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
                0 => Float32x2, 1 => Float32, 2 => Float32, 3 => Float32, 4 => Float32x2,
                5 => Float32, 6 => Float32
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
        let brush = uniform_buffer(device, "brush", size_of::<BrushUniform>() as u64);
        let (dab_bind_group, texture_layers) = Self::upload_textures(device, queue, &paint, &brush);

        Self {
            size,
            coverage,
            preview_texture,
            preview,
            scratch: None,
            dab_pipeline: paint,
            dab_bind_group,
            brush,
            texture_layers,
            textures_generation: dp_brush::textures_generation(),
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
            gradient_pipeline: fullscreen_pipeline(
                device,
                "gradient",
                include_str!("shaders/gradient.wgsl"),
                COVERAGE_FORMAT,
            ),
            gradient: uniform_buffer(device, "gradient", size_of::<GradientUniform>() as u64),
            style: uniform_buffer(device, "stroke style", size_of::<StyleUniform>() as u64),
            instances: Self::instance_buffer(device, Self::INITIAL_CAPACITY),
            capacity: Self::INITIAL_CAPACITY,
            pending: Vec::new(),
            last_center: Vec::new(),
            fresh: true,
        }
    }

    /// Uploads every brush texture, built-in and the user's, and returns
    /// the bind group for the dab shader with the layer each one is in.
    fn upload_textures(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipeline: &wgpu::RenderPipeline,
        brush: &wgpu::Buffer,
    ) -> (wgpu::BindGroup, Vec<(u64, i32)>) {
        let mut textures = dp_brush::builtin_textures().to_vec();
        textures.extend(dp_brush::custom_textures());
        let bind_group = Self::dab_bind_group(device, queue, pipeline, brush, &textures);
        (bind_group, textures.iter().zip(0..).map(|(texture, layer)| (texture.id, layer)).collect())
    }

    /// Uploads the brush textures, with their smaller versions for small
    /// brushes, and binds them for the dab shader.
    fn dab_bind_group(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipeline: &wgpu::RenderPipeline,
        brush: &wgpu::Buffer,
        textures: &[BrushTexture],
    ) -> wgpu::BindGroup {
        let side = TEXTURE_SIDE as u32;
        let mip_level_count = side.ilog2() + 1;
        let array = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("brush textures"),
            size: wgpu::Extent3d {
                width: side,
                height: side,
                depth_or_array_layers: textures.len().max(1) as u32,
            },
            mip_level_count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        for (layer, texture) in textures.iter().enumerate() {
            let mut pixels = texture.pixels.clone();
            let mut level_side = side;
            for mip_level in 0..mip_level_count {
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &array,
                        mip_level,
                        origin: wgpu::Origin3d { x: 0, y: 0, z: layer as u32 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    &pixels,
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(level_side),
                        rows_per_image: None,
                    },
                    extent(level_side, level_side),
                );
                pixels = halved(&pixels, level_side as usize);
                level_side /= 2;
            }
        }
        let view = array.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        // Paper repeats across the canvas.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("brush textures"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("dabs"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: brush.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        })
    }

    fn texture_layer(&self, id: u64) -> Option<i32> {
        self.texture_layers.iter().find(|(known, _)| *known == id).map(|(_, layer)| *layer)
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

    /// Replaces whatever the stroke held with a gradient that is full at
    /// `start` and fades to nothing at `end`, so it is shown and committed
    /// like a stroke.
    pub fn gradient(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        start: [f32; 2],
        end: [f32; 2],
        radial: bool,
    ) {
        self.begin();
        let uniform = GradientUniform { start, end, radial: radial.into(), _padding: [0; 3] };
        queue.write_buffer(&self.gradient, 0, bytemuck::bytes_of(&uniform));
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("gradient"),
            layout: &self.gradient_pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: self.gradient.as_entire_binding() }],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = color_pass(&mut encoder, "gradient", &self.coverage, wgpu::LoadOp::Load);
            pass.set_pipeline(&self.gradient_pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        // The coverage is in place: the next render must not clear it.
        self.fresh = false;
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
                angle: dab.angle,
                roundness: dab.roundness,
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
        let generation = dp_brush::textures_generation();
        if generation != self.textures_generation {
            // The user added a texture since the array was built.
            (self.dab_bind_group, self.texture_layers) =
                Self::upload_textures(device, queue, &self.dab_pipeline, &self.brush);
            self.textures_generation = generation;
        }
        // A texture this program does not have falls back to a round tip
        // on plain paper.
        let brush = BrushUniform {
            canvas_size: [self.size.0 as f32, self.size.1 as f32],
            tip: match style.tip {
                BrushTip::Round => TIP_ROUND,
                BrushTip::Square => TIP_SQUARE,
                BrushTip::Texture(id) => self.texture_layer(id).unwrap_or(TIP_ROUND),
            },
            paper: self.texture_layer(style.paper).filter(|_| style.grain > 0.0).unwrap_or(NO_PAPER),
            grain: style.grain.clamp(0.0, 1.0),
            paper_scale: style.paper_scale.max(0.01),
            _padding: [0.0; 2],
        };
        queue.write_buffer(&self.brush, 0, bytemuck::bytes_of(&brush));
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

/// Halves a square greyscale image by averaging each 2 × 2 block.
fn halved(pixels: &[u8], side: usize) -> Vec<u8> {
    let half = side / 2;
    let mut out = Vec::with_capacity(half * half);
    for y in 0..half {
        for x in 0..half {
            let at = |dx: usize, dy: usize| u32::from(pixels[(y * 2 + dy) * side + x * 2 + dx]);
            out.push(((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8);
        }
    }
    out
}
