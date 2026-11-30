//! GPU side of DrawPaint: layer pixels, brush rasterization, layer
//! compositing and the on-screen presentation of the canvas.
//!
//! Colours are stored as sRGB-encoded RGBA8 with premultiplied alpha and are
//! blended in that encoded space, which is what painters coming from other
//! raster apps expect. For that reason every texture here uses a non-sRGB
//! format: the GPU must not linearize the values.

mod canvas;
mod compositor;
mod filter;
mod floating;
mod pixels;
mod present;
mod stroke;
mod util;

pub use canvas::{CanvasRenderer, Preview};
pub use stroke::StrokeStyle;

/// Format of layer and composite textures.
pub const CANVAS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Picks the surface format that shows canvas values unchanged.
///
/// Returns `None` if the surface only offers sRGB formats.
pub fn preferred_surface_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    formats
        .iter()
        .copied()
        .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
}

/// The limits to ask of a graphics adapter: the usual ones, except that
/// textures may be as large as the adapter allows, up to the largest canvas
/// a document can have. Each layer is one texture, so this is what decides
/// how large a canvas can be.
pub fn device_limits(adapter: &wgpu::Adapter) -> wgpu::Limits {
    let side = adapter.limits().max_texture_dimension_2d.min(dp_core::Document::MAX_SIDE);
    let default = wgpu::Limits::default();
    wgpu::Limits { max_texture_dimension_2d: side.max(default.max_texture_dimension_2d), ..default }
}
