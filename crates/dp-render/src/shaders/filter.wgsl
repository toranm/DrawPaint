// Image filters over a whole layer. Colours are premultiplied and
// sRGB-encoded, like everything else on the canvas.

struct Params {
    kind: u32,
    // Limit the filter to the selection mask.
    masked: u32,
    // Axis of a blur pass.
    direction: vec2<i32>,
    values: vec4<f32>,
}

// What the filter reads. For the second pass of a blur this is the result
// of the first.
@group(0) @binding(0) var input: texture_2d<f32>;
// The layer as it is, for where the selection keeps the filter out.
@group(0) @binding(1) var original: texture_2d<f32>;
@group(0) @binding(2) var selection: texture_2d<f32>;
@group(0) @binding(3) var<uniform> params: Params;
// The colours of a gradient map, from the one for black to the one for
// white, 256 pixels in a row.
@group(0) @binding(4) var gradient: texture_2d<f32>;

const BRIGHTNESS_CONTRAST: u32 = 0u;
const HUE_SATURATION: u32 = 1u;
const INVERT: u32 = 2u;
const GRAYSCALE: u32 = 3u;
const POSTERIZE: u32 = 4u;
const BLUR: u32 = 5u;
const SHARPEN: u32 = 6u;
const MOSAIC: u32 = 7u;
const GRADIENT_MAP: u32 = 8u;

fn load(pixel: vec2<i32>) -> vec4<f32> {
    let limit = vec2<i32>(textureDimensions(input)) - 1;
    return textureLoad(input, clamp(pixel, vec2(0), limit), 0);
}

fn rgb_to_hsl(c: vec3<f32>) -> vec3<f32> {
    let high = max(c.r, max(c.g, c.b));
    let low = min(c.r, min(c.g, c.b));
    let lightness = (high + low) * 0.5;
    let span = high - low;
    if span < 1e-5 {
        return vec3(0.0, 0.0, lightness);
    }
    let saturation = span / (1.0 - abs(2.0 * lightness - 1.0) + 1e-5);
    var hue: f32;
    if high == c.r {
        hue = (c.g - c.b) / span;
    } else if high == c.g {
        hue = (c.b - c.r) / span + 2.0;
    } else {
        hue = (c.r - c.g) / span + 4.0;
    }
    return vec3(fract(hue / 6.0 + 1.0), clamp(saturation, 0.0, 1.0), lightness);
}

fn hsl_to_rgb(hsl: vec3<f32>) -> vec3<f32> {
    let k = fract(vec3(0.0, 8.0, 4.0) / 12.0 + hsl.x) * 12.0;
    let a = hsl.y * min(hsl.z, 1.0 - hsl.z);
    return hsl.z - a * clamp(min(k - 3.0, 9.0 - k), vec3(-1.0), vec3(1.0));
}

// Colour filters work on the straight colour and leave alpha alone.
fn recolor(straight: vec3<f32>) -> vec3<f32> {
    switch params.kind {
        case BRIGHTNESS_CONTRAST: {
            // values: brightness to add, contrast factor.
            return (straight - 0.5) * params.values.y + 0.5 + params.values.x;
        }
        case HUE_SATURATION: {
            // values: hue turn in 0..1, saturation factor, lightness to add.
            var hsl = rgb_to_hsl(straight);
            hsl.x = fract(hsl.x + params.values.x);
            hsl.y = clamp(hsl.y * params.values.y, 0.0, 1.0);
            let shifted = hsl_to_rgb(hsl);
            let lightness = params.values.z;
            if lightness >= 0.0 {
                return mix(shifted, vec3(1.0), lightness);
            }
            return shifted * (1.0 + lightness);
        }
        case INVERT: {
            return 1.0 - straight;
        }
        case GRAYSCALE: {
            return vec3(dot(straight, vec3(0.299, 0.587, 0.114)));
        }
        case GRADIENT_MAP: {
            let brightness = dot(straight, vec3(0.299, 0.587, 0.114));
            let index = i32(round(clamp(brightness, 0.0, 1.0) * 255.0));
            return textureLoad(gradient, vec2(index, 0), 0).rgb;
        }
        case POSTERIZE: {
            let steps = params.values.x - 1.0;
            return round(straight * steps) / steps;
        }
        default: {
            return straight;
        }
    }
}

fn filtered(pixel: vec2<i32>) -> vec4<f32> {
    switch params.kind {
        case BLUR: {
            let radius = i32(params.values.x);
            let sigma = max(params.values.x * 0.5, 0.5);
            var total = vec4(0.0);
            var weight_sum = 0.0;
            for (var i = -radius; i <= radius; i++) {
                let weight = exp(-f32(i * i) / (2.0 * sigma * sigma));
                total += load(pixel + params.direction * i) * weight;
                weight_sum += weight;
            }
            return total / weight_sum;
        }
        case SHARPEN: {
            let here = load(pixel);
            let around = load(pixel + vec2(1, 0)) + load(pixel - vec2(1, 0))
                + load(pixel + vec2(0, 1)) + load(pixel - vec2(0, 1));
            let sharp = here.rgb + (here.rgb * 4.0 - around.rgb) * params.values.x;
            // Transparency keeps its shape; colour stays within it.
            return vec4(clamp(sharp, vec3(0.0), vec3(here.a)), here.a);
        }
        case MOSAIC: {
            let size = max(i32(params.values.x), 1);
            let block = pixel / size * size;
            // The average of a few points spread over the square.
            var total = vec4(0.0);
            for (var y = 0; y < 3; y++) {
                for (var x = 0; x < 3; x++) {
                    total += load(block + (vec2(x, y) * 2 + 1) * size / 6);
                }
            }
            return total / 9.0;
        }
        default: {
            let here = load(pixel);
            if here.a <= 0.0 {
                return here;
            }
            let straight = clamp(recolor(here.rgb / here.a), vec3(0.0), vec3(1.0));
            return vec4(straight * here.a, here.a);
        }
    }
}

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(position.xy);
    let result = filtered(pixel);
    if params.masked != 0u {
        return mix(textureLoad(original, pixel, 0), result, textureLoad(selection, pixel, 0).r);
    }
    return result;
}
