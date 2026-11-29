// Stamps brush dabs into the stroke coverage buffer, one instanced quad
// each. The blend state accumulates coverage as c' = s + c * (1 - s).

struct Brush {
    canvas_size: vec2<f32>,
    // A layer of `textures`, or -1 for a round tip, -2 for a square one.
    tip: i32,
    // A layer of `textures`, or -1 for plain paper.
    paper: i32,
    // How strongly the paper shows through.
    grain: f32,
    // Size of the paper pattern; 1 shows it pixel for pixel.
    paper_scale: f32,
}

@group(0) @binding(0) var<uniform> brush: Brush;
@group(0) @binding(1) var textures: texture_2d_array<f32>;
@group(0) @binding(2) var texture_sampler: sampler;

struct Instance {
    @location(0) center: vec2<f32>,
    @location(1) radius: f32,
    @location(2) hardness: f32,
    @location(3) flow: f32,
    // Unused here; the smudge brush shares this instance layout.
    @location(4) step: vec2<f32>,
    // Turn of the tip, clockwise on screen.
    @location(5) angle: f32,
    // Height of the tip as a fraction of its width.
    @location(6) roundness: f32,
}

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    // Offset from the dab centre in canvas pixels, in the tip's own axes
    // and with its height stretched back to a circle.
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) radius: f32,
    @location(2) @interpolate(flat) hardness: f32,
    @location(3) @interpolate(flat) flow: f32,
    @location(4) @interpolate(flat) roundness: f32,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32, instance: Instance) -> VertexOutput {
    // Two triangles covering [-1, 1]^2.
    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0),
        vec2(-1.0, 1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
    );
    // Room for a square tip at any turn, plus a pixel for the antialiased
    // edge.
    let offset = corners[index] * (instance.radius * 1.4143 + 1.0);
    let pixel = instance.center + offset;
    let ndc = vec2(pixel.x / brush.canvas_size.x * 2.0 - 1.0, 1.0 - pixel.y / brush.canvas_size.y * 2.0);
    let c = cos(instance.angle);
    let s = sin(instance.angle);
    let roundness = max(instance.roundness, 0.01);

    var out: VertexOutput;
    out.position = vec4(ndc, 0.0, 1.0);
    out.local = vec2(offset.x * c + offset.y * s, (offset.y * c - offset.x * s) / roundness);
    out.radius = instance.radius;
    out.hardness = instance.hardness;
    out.flow = instance.flow;
    out.roundness = roundness;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // The falloff starts at `hardness * radius` and always spans at least one
    // pixel, so hard brushes stay antialiased. On a flattened tip a pixel
    // across is `1 / roundness` in these stretched coordinates.
    let soft_width = max(in.radius * (1.0 - in.hardness), 1.0 / in.roundness);
    let outer = in.radius + 0.5;
    var coverage: f32;
    if brush.tip == -1 {
        coverage = 1.0 - smoothstep(outer - soft_width, outer, length(in.local));
    } else if brush.tip == -2 {
        let reach = max(abs(in.local.x), abs(in.local.y));
        coverage = 1.0 - smoothstep(outer - soft_width, outer, reach);
    } else {
        let uv = in.local / (in.radius * 2.0) + 0.5;
        if any(uv < vec2(0.0)) || any(uv > vec2(1.0)) {
            coverage = 0.0;
        } else {
            // A small brush reads a smaller version of the texture.
            let size = vec2<f32>(textureDimensions(textures));
            let level = max(log2(size.x / (in.radius * 2.0)), 0.0);
            coverage = textureSampleLevel(textures, texture_sampler, uv, brush.tip, level).r;
        }
    }
    if brush.paper >= 0 {
        let size = vec2<f32>(textureDimensions(textures));
        let uv = in.position.xy / (size * brush.paper_scale);
        let level = max(-log2(brush.paper_scale), 0.0);
        let paper = textureSampleLevel(textures, texture_sampler, uv, brush.paper, level).r;
        coverage *= mix(1.0, paper, brush.grain);
    }
    return vec4(coverage * in.flow);
}
