// Fills the stroke coverage buffer with a gradient: full at the start
// point, fading to nothing at the end point.

struct Gradient {
    start: vec2<f32>,
    end: vec2<f32>,
    // Non-zero: fade in circles around the start instead of along the line.
    radial: u32,
}

@group(0) @binding(0) var<uniform> gradient: Gradient;

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let axis = gradient.end - gradient.start;
    let length_squared = dot(axis, axis);
    if length_squared <= 1e-6 {
        return vec4(0.0);
    }
    let offset = position.xy - gradient.start;
    var along: f32;
    if gradient.radial != 0u {
        along = sqrt(dot(offset, offset) / length_squared);
    } else {
        along = dot(offset, axis) / length_squared;
    }
    return vec4(1.0 - clamp(along, 0.0, 1.0));
}
