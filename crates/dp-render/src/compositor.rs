use bytemuck::{Pod, Zeroable};
use dp_core::BlendMode;

use crate::util::{color_pass, create_texture, fullscreen_pipeline, uniform_buffer};
use crate::CANVAS_FORMAT;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    opacity: f32,
    mode: u32,
    clip: u32,
    clip_opacity: f32,
}

/// The mode numbers `layer_blend.wgsl` switches on.
fn shader_mode(blend: BlendMode) -> u32 {
    match blend {
        BlendMode::Normal => 0,
        BlendMode::Multiply => 1,
        BlendMode::Screen => 2,
        BlendMode::Overlay => 3,
        BlendMode::Add => 4,
        BlendMode::Darken => 5,
        BlendMode::Lighten => 6,
        BlendMode::ColorDodge => 7,
        BlendMode::ColorBurn => 8,
        BlendMode::HardLight => 9,
        BlendMode::SoftLight => 10,
        BlendMode::Difference => 11,
        BlendMode::Exclusion => 12,
        BlendMode::Hue => 13,
        BlendMode::Saturation => 14,
        BlendMode::Color => 15,
        BlendMode::Luminosity => 16,
    }
}

/// The layer a clipped layer is confined to.
pub(crate) struct ClipMask<'a> {
    pub view: &'a wgpu::TextureView,
    pub opacity: f32,
}

/// One layer to composite, bottom first.
pub(crate) struct CompositeLayer<'a> {
    pub view: &'a wgpu::TextureView,
    pub opacity: f32,
    pub blend: BlendMode,
    pub clip: Option<ClipMask<'a>>,
}

/// Flattens the layer stack into one texture.
///
/// Blend modes need to read what is below, which a render target cannot do
/// with itself, so layers are accumulated back and forth between two
/// textures.
pub(crate) struct LayerCompositor {
    targets: [(wgpu::Texture, wgpu::TextureView); 2],
    pipeline: wgpu::RenderPipeline,
    /// One uniform buffer per layer position, grown on demand.
    params: Vec<wgpu::Buffer>,
    /// Which target holds the latest result.
    result: usize,
}

impl LayerCompositor {
    pub fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC;
        let target = |label| create_texture(device, label, size, CANVAS_FORMAT, usage);
        Self {
            targets: [target("composite a"), target("composite b")],
            pipeline: fullscreen_pipeline(
                device,
                "layer blend",
                include_str!("shaders/layer_blend.wgsl"),
                CANVAS_FORMAT,
            ),
            params: Vec::new(),
            result: 0,
        }
    }

    pub fn views(&self) -> [&wgpu::TextureView; 2] {
        [&self.targets[0].1, &self.targets[1].1]
    }

    pub fn result_index(&self) -> usize {
        self.result
    }

    pub fn result_texture(&self) -> &wgpu::Texture {
        &self.targets[self.result].0
    }

    /// Writes `layer` blended over `backdrop` into `target`. `slot` picks
    /// the uniform buffer, which must not be shared by two passes of one
    /// command encoder.
    #[allow(clippy::too_many_arguments)]
    pub fn blend_into(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        backdrop: &wgpu::TextureView,
        layer: &CompositeLayer<'_>,
        slot: usize,
    ) {
        while self.params.len() <= slot {
            self.params.push(uniform_buffer(device, "layer blend", size_of::<Params>() as u64));
        }
        let params = &self.params[slot];
        let uniform = Params {
            opacity: layer.opacity.clamp(0.0, 1.0),
            mode: shader_mode(layer.blend),
            clip: layer.clip.is_some().into(),
            clip_opacity: layer.clip.as_ref().map_or(1.0, |clip| clip.opacity.clamp(0.0, 1.0)),
        };
        queue.write_buffer(params, 0, bytemuck::bytes_of(&uniform));
        // Unclipped layers still need something bound in the mask slot.
        let mask = layer.clip.as_ref().map_or(layer.view, |clip| clip.view);
        let texture = |binding, view| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        };
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("layer blend"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                texture(0, backdrop),
                texture(1, layer.view),
                wgpu::BindGroupEntry { binding: 2, resource: params.as_entire_binding() },
                texture(3, mask),
            ],
        });
        let mut pass = color_pass(encoder, "layer blend", target, wgpu::LoadOp::Load);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Composites `layers` over an opaque `background`.
    pub fn composite(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        background: [f32; 3],
        layers: &[CompositeLayer<'_>],
    ) {
        let [r, g, b] = background.map(f64::from);
        let mut current = 0;
        drop(color_pass(
            encoder,
            "composite background",
            &self.targets[current].1,
            wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }),
        ));
        for (slot, layer) in layers.iter().enumerate() {
            let next = 1 - current;
            let (target, backdrop) = (self.targets[next].1.clone(), self.targets[current].1.clone());
            self.blend_into(device, queue, encoder, &target, &backdrop, layer, slot);
            current = next;
        }
        self.result = current;
    }
}
