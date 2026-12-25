// Lays the pictures of status effects out side by side for bodies to find them, whatever the size and
// format they come in.
@group(0) @binding(0) var status_picture: texture_2d_array<f32>;
@group(0) @binding(1) var status_sampler: sampler;

struct StatusVertex {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    // Whether the colours are packed, and twice the level of the picture to read.
    @location(1) @interpolate(flat) reading: u32,
}

@vertex fn status_vertex(
    @builtin(vertex_index) corner: u32,
    @builtin(instance_index) reading: u32,
) -> StatusVertex {
    let pos = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    let uv = array(vec2f(0.0, 1.0), vec2f(2.0, 1.0), vec2f(0.0, -1.0));
    return StatusVertex(vec4f(pos[corner], 1.0, 1.0), uv[corner], reading);
}

fn read_picture(uv: vec2f, slice: i32, reading: u32) -> vec4f {
    let raw = textureSampleLevel(status_picture, status_sampler, uv, slice, f32(reading >> 1u));
    return decode_color(raw, (reading & 1u) != 0u);
}

@fragment fn detail_fragment(i: StatusVertex) -> @location(0) vec4f {
    return read_picture(i.uv, 0, i.reading);
}

// The slices of a table of colours lie side by side, by blue.
@fragment fn warp_fragment(i: StatusVertex) -> @location(0) vec4f {
    let across = i.uv.x * f32(WARP_SIDE);
    let blue = (floor(across) + 0.5) / f32(WARP_SIDE);
    let slices = f32(textureNumLayers(status_picture));
    let depth = clamp(blue * slices - 0.5, 0.0, slices - 1.0);
    let place = vec2f(fract(across), i.uv.y);
    let nearer = read_picture(place, i32(floor(depth)), i.reading);
    let farther = read_picture(place, i32(min(floor(depth) + 1.0, slices - 1.0)), i.reading);
    return mix(nearer, farther, fract(depth));
}
