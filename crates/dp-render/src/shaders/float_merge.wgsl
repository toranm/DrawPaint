// Draws floating content (pixels lifted off a layer to be moved, scaled or
// rotated) over what remains of the layer.

struct Params {
    // Rows of the 2x3 matrix taking canvas pixels to floating texels.
    row0: vec4<f32>,
    row1: vec4<f32>,
    size: vec2<f32>,
}

@group(0) @binding(0) var layer: texture_2d<f32>;
@group(0) @binding(1) var floating: texture_2d<f32>;
@group(0) @binding(2) var floating_sampler: sampler;
@group(0) @binding(3) var<uniform> params: Params;

@fragment
fn fs_main(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let below = textureLoad(layer, vec2<i32>(position.xy), 0);
    let point = vec3(position.xy, 1.0);
    let texel = vec2(dot(params.row0.xyz, point), dot(params.row1.xyz, point));
    // An explicit level keeps the sample legal inside the branch below.
    let sampled = textureSampleLevel(floating, floating_sampler, texel / params.size, 0.0);
    let inside = all(texel >= vec2(0.0)) && all(texel <= params.size);
    let above = select(vec4(0.0), sampled, inside);
    return above + below * (1.0 - above.a);
}
