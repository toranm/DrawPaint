// Applies the stroke in progress to its layer: paint over it, or erase it.

struct Style {
    // Straight sRGB-encoded brush colour.
    color: vec3<f32>,
    // Ceiling for the stroke's opacity.
    opacity: f32,
    erase: u32,
    // Keep the layer's transparency exactly as it is.
    alpha_lock: u32,
    // Limit the stroke to the selection mask.
    masked: u32,
}

@group(0) @binding(0) var layer: texture_2d<f32>;
@group(0) @binding(1) var coverage: texture_2d<f32>;
@group(0) @binding(2) var<uniform> style: Style;
@group(0) @binding(3) var selection: texture_2d<f32>;

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let below = textureLoad(layer, pixel, 0);
    var alpha = clamp(textureLoad(coverage, pixel, 0).r, 0.0, 1.0) * style.opacity;
    if style.masked != 0u {
        alpha *= textureLoad(selection, pixel, 0).r;
    }
    if style.alpha_lock != 0u {
        if style.erase != 0u {
            // Erasing would change transparency, which the lock forbids.
            return below;
        }
        return vec4(style.color * below.a * alpha + below.rgb * (1.0 - alpha), below.a);
    }
    if style.erase != 0u {
        return below * (1.0 - alpha);
    }
    return vec4(style.color * alpha, alpha) + below * (1.0 - alpha);
}
