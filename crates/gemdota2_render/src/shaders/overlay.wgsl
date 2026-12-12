@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> quads: array<GpuQuad>;
@group(0) @binding(2) var atlas: texture_2d_array<f32>;
@group(0) @binding(3) var atlas_sampler: sampler;

struct Paint {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) index: u32,
}

@vertex fn overlay_vertex(@builtin(vertex_index) v: u32, @builtin(instance_index) index: u32) -> Paint {
    let q = quads[index];
    let corner = array(0u, 1u, 2u, 2u, 3u, 0u)[v];
    let pixels = array(q.top.xy, q.top.zw, q.bottom.xy, q.bottom.zw);
    let uv = array(q.uv.xy, q.uv.zy, q.uv.zw, q.uv.xw);
    let point = vec2f(pixels[corner]) / (64.0 * frame.viewport);
    return Paint(vec4f(point * vec2f(2, -2) + vec2f(-1, 1), 0, 1), uv[corner], index);
}

@fragment fn overlay_fragment(i: Paint) -> @location(0) vec4f {
    let q = quads[i.index];
    let texel = textureSample(atlas, atlas_sampler, i.uv, q.flags.x);
    let pixel = vec2i(i.position.xy * 64.0);
    if any(pixel < q.clip.xy) || any(pixel >= q.clip.zw) { discard; }
    let color = select(texel, vec4f(1, 1, 1, texel.r), q.flags.y != 0u) * q.tint;
    return vec4f(display(color.rgb, frame.encode_srgb), color.a);
}
