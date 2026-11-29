use bytemuck::{Pod, Zeroable};
use glam::Affine2;

use crate::util::{color_pass, create_texture, extent, fullscreen_pipeline, uniform_buffer};
use crate::CANVAS_FORMAT;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    row0: [f32; 4],
    row1: [f32; 4],
    size: [f32; 2],
    _padding: [f32; 2],
}

/// Pixels lifted off a layer while they are being transformed.
pub(crate) struct FloatingLayer {
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    content: Option<(wgpu::TextureView, (u32, u32))>,
}

impl FloatingLayer {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            pipeline: fullscreen_pipeline(
                device,
                "float merge",
                include_str!("shaders/float_merge.wgsl"),
                CANVAS_FORMAT,
            ),
            sampler: device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("floating"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                ..Default::default()
            }),
            params: uniform_buffer(device, "float merge", size_of::<Params>() as u64),
            content: None,
        }
    }

    /// Replaces the floating content with premultiplied RGBA8 `pixels`.
    pub fn set(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, size: (u32, u32), pixels: &[u8]) {
        assert_eq!(pixels.len(), size.0 as usize * size.1 as usize * 4, "pixels do not match the size");
        let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
        let (texture, view) = create_texture(device, "floating", size, CANVAS_FORMAT, usage);
        queue.write_texture(
            texture.as_image_copy(),
            pixels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.0 * 4), rows_per_image: None },
            extent(size.0, size.1),
        );
        self.content = Some((view, size));
    }

    pub fn clear(&mut self) {
        self.content = None;
    }

    /// Writes `layer` with the floating content on top into `target`.
    /// `float_to_canvas` places the content's texels on the canvas. Does
    /// nothing if there is no content.
    pub fn render(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        layer: &wgpu::TextureView,
        float_to_canvas: Affine2,
    ) {
        let Some((floating, size)) = &self.content else { return };
        let inverse = float_to_canvas.inverse();
        let (m, t) = (inverse.matrix2, inverse.translation);
        let params = Params {
            row0: [m.x_axis.x, m.y_axis.x, t.x, 0.0],
            row1: [m.x_axis.y, m.y_axis.y, t.y, 0.0],
            size: [size.0 as f32, size.1 as f32],
            _padding: [0.0; 2],
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("float merge"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(layer) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(floating) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                wgpu::BindGroupEntry { binding: 3, resource: self.params.as_entire_binding() },
            ],
        });
        let mut pass = color_pass(encoder, "float merge", target, wgpu::LoadOp::Load);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}
