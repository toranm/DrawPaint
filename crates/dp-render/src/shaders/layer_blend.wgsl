// Composites one layer over the layers below it. All colours are
// premultiplied; blend functions work on straight colour and follow the
// W3C compositing specification.

struct Params {
    opacity: f32,
    mode: u32,
    // Non-zero when the layer is clipped to what is below it: it only
    // changes colour where the backdrop already has paint, and never the
    // backdrop's transparency.
    atop: u32,
    // Non-zero when the layer has a mask: it shows only as far as the mask
    // is opaque.
    masked: u32,
}

const MODE_MULTIPLY: u32 = 1u;
const MODE_SCREEN: u32 = 2u;
const MODE_OVERLAY: u32 = 3u;
const MODE_ADD: u32 = 4u;
const MODE_DARKEN: u32 = 5u;
const MODE_LIGHTEN: u32 = 6u;
const MODE_COLOR_DODGE: u32 = 7u;
const MODE_COLOR_BURN: u32 = 8u;
const MODE_HARD_LIGHT: u32 = 9u;
const MODE_SOFT_LIGHT: u32 = 10u;
const MODE_DIFFERENCE: u32 = 11u;
const MODE_EXCLUSION: u32 = 12u;
const MODE_HUE: u32 = 13u;
const MODE_SATURATION: u32 = 14u;
const MODE_COLOR: u32 = 15u;
const MODE_LUMINOSITY: u32 = 16u;

@group(0) @binding(0) var backdrop: texture_2d<f32>;
@group(0) @binding(1) var layer: texture_2d<f32>;
@group(0) @binding(2) var<uniform> params: Params;
@group(0) @binding(3) var mask: texture_2d<f32>;

fn straight(color: vec4<f32>) -> vec3<f32> {
    if color.a <= 0.0 {
        return vec3(0.0);
    }
    return color.rgb / color.a;
}

// `below` lit by `above`: multiply where `above` is dark, screen where light.
fn hard_light(below: vec3<f32>, above: vec3<f32>) -> vec3<f32> {
    let dark = 2.0 * below * above;
    let light = 1.0 - 2.0 * (1.0 - below) * (1.0 - above);
    return select(light, dark, above <= vec3(0.5));
}

fn soft_light(below: vec3<f32>, above: vec3<f32>) -> vec3<f32> {
    let curve = select(sqrt(below), ((16.0 * below - 12.0) * below + 4.0) * below, below <= vec3(0.25));
    let dark = below - (1.0 - 2.0 * above) * below * (1.0 - below);
    let light = below + (2.0 * above - 1.0) * (curve - below);
    return select(light, dark, above <= vec3(0.5));
}

fn color_dodge(below: vec3<f32>, above: vec3<f32>) -> vec3<f32> {
    let dodged = min(vec3(1.0), below / max(1.0 - above, vec3(1e-6)));
    let lit = select(dodged, vec3(1.0), above >= vec3(1.0));
    return select(lit, vec3(0.0), below <= vec3(0.0));
}

fn color_burn(below: vec3<f32>, above: vec3<f32>) -> vec3<f32> {
    let burned = 1.0 - min(vec3(1.0), (1.0 - below) / max(above, vec3(1e-6)));
    let dark = select(burned, vec3(0.0), above <= vec3(0.0));
    return select(dark, vec3(1.0), below >= vec3(1.0));
}

fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3(0.3, 0.59, 0.11));
}

// Shifts `color` to the given luminance, compressing it towards grey where
// that would leave the displayable range.
fn with_luminance(color: vec3<f32>, target_luminance: f32) -> vec3<f32> {
    var shifted = color + (target_luminance - luminance(color));
    let l = luminance(shifted);
    let low = min(shifted.r, min(shifted.g, shifted.b));
    let high = max(shifted.r, max(shifted.g, shifted.b));
    if low < 0.0 {
        shifted = l + (shifted - l) * l / (l - low);
    }
    if high > 1.0 {
        shifted = l + (shifted - l) * (1.0 - l) / (high - l);
    }
    return shifted;
}

fn saturation(color: vec3<f32>) -> f32 {
    return max(color.r, max(color.g, color.b)) - min(color.r, min(color.g, color.b));
}

// Rescales `color` so its saturation becomes `target_saturation` and its
// darkest channel zero.
fn with_saturation(color: vec3<f32>, target_saturation: f32) -> vec3<f32> {
    let low = min(color.r, min(color.g, color.b));
    let range = saturation(color);
    if range <= 0.0 {
        return vec3(0.0);
    }
    return (color - low) * target_saturation / range;
}

fn blend(below: vec3<f32>, above: vec3<f32>, mode: u32) -> vec3<f32> {
    switch mode {
        case MODE_MULTIPLY: { return below * above; }
        case MODE_SCREEN: { return below + above - below * above; }
        case MODE_OVERLAY: { return hard_light(above, below); }
        case MODE_ADD: { return min(below + above, vec3(1.0)); }
        case MODE_DARKEN: { return min(below, above); }
        case MODE_LIGHTEN: { return max(below, above); }
        case MODE_COLOR_DODGE: { return color_dodge(below, above); }
        case MODE_COLOR_BURN: { return color_burn(below, above); }
        case MODE_HARD_LIGHT: { return hard_light(below, above); }
        case MODE_SOFT_LIGHT: { return soft_light(below, above); }
        case MODE_DIFFERENCE: { return abs(below - above); }
        case MODE_EXCLUSION: { return below + above - 2.0 * below * above; }
        case MODE_HUE: {
            return with_luminance(with_saturation(above, saturation(below)), luminance(below));
        }
        case MODE_SATURATION: {
            return with_luminance(with_saturation(below, saturation(above)), luminance(below));
        }
        case MODE_COLOR: { return with_luminance(above, luminance(below)); }
        case MODE_LUMINOSITY: { return with_luminance(below, luminance(above)); }
        default: { return above; }
    }
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let below = textureLoad(backdrop, pixel, 0);
    var above = textureLoad(layer, pixel, 0) * params.opacity;
    if params.masked != 0u {
        above *= textureLoad(mask, pixel, 0).a;
    }
    let mixed = blend(straight(below), straight(above), params.mode);
    // The blend function applies where both have coverage.
    let both = mixed * (above.a * below.a) + below.rgb * (1.0 - above.a);
    if params.atop != 0u {
        return vec4(both, below.a);
    }
    // Where only the layer has coverage it shows unchanged.
    return vec4(above.rgb * (1.0 - below.a) + both, above.a + below.a * (1.0 - above.a));
}
