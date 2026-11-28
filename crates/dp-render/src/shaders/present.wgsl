// Draws the canvas texture on screen through the view transform, with the
// selection outline on top.

struct View {
    // Canvas pixels -> clip space.
    transform: mat4x4<f32>,
    canvas_size: vec2<f32>,
    has_selection: u32,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var canvas_texture: texture_2d<f32>;
@group(0) @binding(2) var canvas_sampler: sampler;
@group(0) @binding(3) var selection: texture_2d<f32>;

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VertexOutput {
    var corners = array<vec2<f32>, 6>(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(0.0, 1.0),
        vec2(0.0, 1.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
    );
    let uv = corners[index];
    var out: VertexOutput;
    out.position = view.transform * vec4(uv * view.canvas_size, 0.0, 1.0);
    out.uv = uv;
    return out;
}

// Whether the canvas position is selected. Positions outside the canvas
// count as unselected, so a selection touching the border gets an outline.
fn selected(canvas_position: vec2<f32>) -> bool {
    if any(canvas_position < vec2(0.0)) || any(canvas_position >= view.canvas_size) {
        return false;
    }
    return textureLoad(selection, vec2<i32>(canvas_position), 0).r > 0.5;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    let color = textureSample(canvas_texture, canvas_sampler, in.uv);
    let canvas_position = in.uv * view.canvas_size;
    // How far one screen pixel reaches on the canvas, along each screen axis.
    let step_x = dpdx(canvas_position);
    let step_y = dpdy(canvas_position);
    if view.has_selection == 0u {
        return color;
    }
    let here = selected(canvas_position);
    let edge = here != selected(canvas_position + step_x)
        || here != selected(canvas_position - step_x)
        || here != selected(canvas_position + step_y)
        || here != selected(canvas_position - step_y);
    if !edge {
        return color;
    }
    // Black and white dashes stay visible over any artwork.
    let dash = (i32(floor((in.position.x + in.position.y) / 4.0)) & 1) == 0;
    return vec4(vec3(select(1.0, 0.0, dash)), 1.0);
}
