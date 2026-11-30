use bytemuck::{Pod, Zeroable};
use dp_core::Filter;

use crate::util::{color_pass, create_texture, extent, fullscreen_pipeline, uniform_buffer};
use crate::CANVAS_FORMAT;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    kind: u32,
    masked: u32,
    direction: [i32; 2],
    values: [f32; 4],
}

/// Runs image filters over a layer.
pub(crate) struct FilterPass {
    size: (u32, u32),
    pipeline: wgpu::RenderPipeline,
    /// One buffer per pass: both are written before either pass runs.
    params: [wgpu::Buffer; 2],
    /// Holds the first pass of a blur. Created on first use.
    scratch: Option<wgpu::TextureView>,
    /// The colours of a gradient map, 256 pixels in a row.
    gradient_texture: wgpu::Texture,
    gradient: wgpu::TextureView,
}

/// The shader's number for the filter and its settings as the shader wants
/// them.
fn encode(filter: Filter) -> (u32, [f32; 4]) {
    match filter.sanitized() {
        Filter::BrightnessContrast { brightness, contrast } => {
            // Below zero the contrast fades to flat grey; above, it grows
            // steeply without ever dividing by zero.
            let factor = if contrast < 0.0 { 1.0 + contrast } else { 1.0 / (1.0 - contrast * 0.95) };
            (0, [brightness, factor, 0.0, 0.0])
        }
        Filter::HueSaturation { hue, saturation, lightness } => {
            let factor = if saturation < 0.0 { 1.0 + saturation } else { 1.0 + saturation * 3.0 };
            (1, [(hue / 360.0).rem_euclid(1.0), factor, lightness, 0.0])
        }
        Filter::Invert => (2, [0.0; 4]),
        Filter::Grayscale => (3, [0.0; 4]),
        Filter::Posterize { levels } => (4, [levels as f32, 0.0, 0.0, 0.0]),
        Filter::Blur { radius } => (5, [radius.round(), 0.0, 0.0, 0.0]),
        Filter::Sharpen { amount } => (6, [amount, 0.0, 0.0, 0.0]),
        Filter::Mosaic { size } => (7, [size as f32, 0.0, 0.0, 0.0]),
        Filter::GradientMap(_) => (8, [0.0; 4]),
    }
}

impl FilterPass {
    pub fn new(device: &wgpu::Device, size: (u32, u32)) -> Self {
        let buffer = |label| uniform_buffer(device, label, size_of::<Params>() as u64);
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let (gradient_texture, gradient) =
            create_texture(device, "gradient map", (256, 1), CANVAS_FORMAT, usage);
        Self {
            gradient_texture,
            gradient,
            size,
            pipeline: fullscreen_pipeline(
                device,
                "filter",
                include_str!("shaders/filter.wgsl"),
                CANVAS_FORMAT,
            ),
            params: [buffer("filter pass 1"), buffer("filter pass 2")],
            scratch: None,
        }
    }

    /// Writes `layer` with `filter` applied into `target`. `selection`,
    /// when given, limits where the filter acts.
    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        layer: &wgpu::TextureView,
        target: &wgpu::TextureView,
        selection: Option<&wgpu::TextureView>,
        filter: Filter,
    ) {
        let (kind, values) = encode(filter);
        if let Filter::GradientMap(gradient) = filter.sanitized() {
            queue.write_texture(
                self.gradient_texture.as_image_copy(),
                &gradient.lookup_table(),
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(256 * 4), rows_per_image: None },
                extent(256, 1),
            );
        }
        let gradient = &self.gradient;
        let size = self.size;
        let scratch = self.scratch.get_or_insert_with(|| {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
            create_texture(device, "filter scratch", size, CANVAS_FORMAT, usage).1
        });
        let pipeline = &self.pipeline;
        let mut pass = |index: usize, input, target, direction, masked: bool| {
            let params = Params { kind, masked: masked.into(), direction, values };
            queue.write_buffer(&self.params[index], 0, bytemuck::bytes_of(&params));
            let texture = |binding, view| wgpu::BindGroupEntry {
                binding,
                resource: wgpu::BindingResource::TextureView(view),
            };
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("filter"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[
                    texture(0, input),
                    texture(1, layer),
                    // Without a selection the slot still needs a texture.
                    texture(2, selection.unwrap_or(layer)),
                    wgpu::BindGroupEntry { binding: 3, resource: self.params[index].as_entire_binding() },
                    texture(4, gradient),
                ],
            });
            let mut pass = color_pass(encoder, "filter", target, wgpu::LoadOp::Load);
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        };
        if matches!(filter, Filter::Blur { .. }) {
            // A Gaussian blur is the same blur along x, then along y.
            pass(0, layer, scratch, [1, 0], false);
            pass(1, scratch, target, [0, 1], selection.is_some());
        } else {
            pass(0, layer, target, [0, 0], selection.is_some());
        }
    }
}
