// One smudge dab: drags the paint a little way along the stroke by mixing
// each pixel under the brush with the paint found one step back.

struct Canvas {
    size: vec2<f32>,
    // Limit the smudge to the selection mask.
    masked: u32,
    // Keep the layer's transparency exactly as it is.
    alpha_lock: u32,
}

@group(0) @binding(0) var<uniform> canvas: Canvas;
@group(0) @binding(1) var working: texture_2d<f32>;
@group(0) @binding(2) var working_sampler: sampler;
@group(0) @binding(3) var selection: texture_2d<f32>;

struct Instance {
    @location(0) center: vec2<f32>,
    @location(1) radius: f32,
    @location(2) hardness: f32,
    @location(3) strength: f32,
    // How far the brush moved since the previous dab, in canvas pixels.
    @location(4) step: vec2<f32>,
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) offset: vec2<f32>,
    @location(1) @interpolate(flat) radius: f32,
    @location(2) @interpolate(flat) hardness: f32,
    @location(3) @interpolate(flat) strength: f32,
    @location(4) @interpolate(flat) step: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32, instance: Instance) -> VertexOutput {
    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0),
        vec2(-1.0, 1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
    );
    let offset = corners[index] * (instance.radius + 1.0);
    let pixel = instance.center + offset;
    let ndc = vec2(pixel.x / canvas.size.x * 2.0 - 1.0, 1.0 - pixel.y / canvas.size.y * 2.0);

    var out: VertexOutput;
    out.position = vec4(ndc, 0.0, 1.0);
    out.offset = offset;
    out.radius = instance.radius;
    out.hardness = instance.hardness;
    out.strength = instance.strength;
    out.step = instance.step;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let pixel = vec2<i32>(in.position.xy);
    let here = textureLoad(working, pixel, 0);
    // The paint one step back along the stroke, between pixels if need be.
    let there = textureSampleLevel(working, working_sampler, (in.position.xy - in.step) / canvas.size, 0.0);

    let soft_width = max(in.radius * (1.0 - in.hardness), 1.0);
    let outer = in.radius + 0.5;
    var amount = (1.0 - smoothstep(outer - soft_width, outer, length(in.offset))) * in.strength;
    if canvas.masked != 0u {
        amount *= textureLoad(selection, pixel, 0).r;
    }
    let mixed = mix(here, there, amount);
    if canvas.alpha_lock != 0u {
        // Take the smeared colour but keep this pixel's own coverage.
        if mixed.a <= 0.0 {
            return here;
        }
        return vec4(mixed.rgb / mixed.a * here.a, here.a);
    }
    return mixed;
}
