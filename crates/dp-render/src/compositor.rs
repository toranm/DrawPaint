use bytemuck::{Pod, Zeroable};
use dp_core::BlendMode;

use crate::util::{color_pass, create_texture, extent, fullscreen_pipeline, uniform_buffer};
use crate::CANVAS_FORMAT;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    opacity: f32,
    mode: u32,
    atop: u32,
    _padding: u32,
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

/// How one layer is blended over what is below it.
#[derive(Clone, Copy)]
pub(crate) struct Blend<'a> {
    pub view: &'a wgpu::TextureView,
    pub opacity: f32,
    pub mode: BlendMode,
}

/// A layer together with the layers clipped to it, bottom first. The
/// clipped layers are painted onto the base, confined to its paint, and the
/// result is then blended as one with the base's opacity and mode.
pub(crate) struct Group<'a> {
    pub base: Blend<'a>,
    pub clipped: Vec<Blend<'a>>,
}

/// Flattens the layer stack into one texture.
///
/// Blend modes need to read what is below, which a render target cannot do
/// with itself, so layers are accumulated back and forth between two
/// textures; clipping groups are built the same way in a second pair.
pub(crate) struct LayerCompositor {
    size: (u32, u32),
    targets: [(wgpu::Texture, wgpu::TextureView); 2],
    group_targets: [(wgpu::Texture, wgpu::TextureView); 2],
    /// The composite of the layers below the one being worked on, kept
    /// between frames so they are not blended again for every frame.
    below: (wgpu::Texture, wgpu::TextureView),
    pipeline: wgpu::RenderPipeline,
    /// One uniform buffer per blend pass of a frame, grown on demand.
    params: Vec<wgpu::Buffer>,
    next_slot: usize,
    /// Which target holds the latest result.
    result: usize,
}

impl LayerCompositor {
    pub fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
        let usage = wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST;
        let target = |label| create_texture(device, label, size, CANVAS_FORMAT, usage);
        Self {
            size,
            targets: [target("composite a"), target("composite b")],
            group_targets: [target("clip group a"), target("clip group b")],
            below: target("composite below"),
            pipeline: fullscreen_pipeline(
                device,
                "layer blend",
                include_str!("shaders/layer_blend.wgsl"),
                CANVAS_FORMAT,
            ),
            params: Vec::new(),
            next_slot: 0,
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

    /// Writes `layer` blended over `backdrop` into `target`. With `atop`
    /// the layer is confined to the backdrop's paint.
    #[allow(clippy::too_many_arguments)]
    pub fn blend_into(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        backdrop: &wgpu::TextureView,
        layer: Blend<'_>,
        atop: bool,
    ) {
        // Every pass recorded in one encoder needs its own uniform buffer:
        // the writes all land before any of the passes run.
        let slot = self.next_slot;
        self.next_slot += 1;
        while self.params.len() <= slot {
            self.params.push(uniform_buffer(device, "layer blend", size_of::<Params>() as u64));
        }
        let params = &self.params[slot];
        let uniform = Params {
            opacity: layer.opacity.clamp(0.0, 1.0),
            mode: shader_mode(layer.mode),
            atop: atop.into(),
            _padding: 0,
        };
        queue.write_buffer(params, 0, bytemuck::bytes_of(&uniform));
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
            ],
        });
        let mut pass = color_pass(encoder, "layer blend", target, wgpu::LoadOp::Load);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }

    /// Starts a new batch of blend passes; call once per command encoder.
    pub fn begin_frame(&mut self) {
        self.next_slot = 0;
    }

    /// Composites `groups` over an opaque `background`.
    ///
    /// `kept` says how many of the bottom groups are the same as in the
    /// previous call that also named a count: their composite is reused
    /// when `kept_valid`, and stored for the next call otherwise.
    #[allow(clippy::too_many_arguments)]
    pub fn composite(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        background: [f32; 3],
        groups: &[Group<'_>],
        kept: Option<usize>,
        kept_valid: bool,
    ) {
        self.begin_frame();
        let full = extent(self.size.0, self.size.1);
        let mut current = 0;
        let split = kept.map_or(0, |count| count.min(groups.len()));
        if kept.is_some() && kept_valid {
            encoder.copy_texture_to_texture(
                self.below.0.as_image_copy(),
                self.targets[current].0.as_image_copy(),
                full,
            );
        } else {
            let [r, g, b] = background.map(f64::from);
            drop(color_pass(
                encoder,
                "composite background",
                &self.targets[current].1,
                wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 }),
            ));
            for group in &groups[..split] {
                current = self.blend_group(device, queue, encoder, group, current);
            }
            if kept.is_some() {
                encoder.copy_texture_to_texture(
                    self.targets[current].0.as_image_copy(),
                    self.below.0.as_image_copy(),
                    full,
                );
            }
        }
        for group in &groups[split..] {
            current = self.blend_group(device, queue, encoder, group, current);
        }
        self.result = current;
    }

    /// Blends one group over `targets[current]` and returns the index of
    /// the target now holding the result.
    fn blend_group(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        group: &Group<'_>,
        current: usize,
    ) -> usize {
        // Paint the clipped layers onto the base, one after another.
        let mut built: Option<usize> = None;
        for clipped in &group.clipped {
            let next = built.map_or(0, |index| 1 - index);
            let backdrop = match built {
                Some(index) => self.group_targets[index].1.clone(),
                None => group.base.view.clone(),
            };
            let target = self.group_targets[next].1.clone();
            self.blend_into(device, queue, encoder, &target, &backdrop, *clipped, true);
            built = Some(next);
        }
        let group_view = built.map(|index| self.group_targets[index].1.clone());
        let layer = Blend { view: group_view.as_ref().unwrap_or(group.base.view), ..group.base };

        let next = 1 - current;
        let (target, backdrop) = (self.targets[next].1.clone(), self.targets[current].1.clone());
        self.blend_into(device, queue, encoder, &target, &backdrop, layer, false);
        next
    }
}
