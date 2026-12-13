@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> quads: array<GpuQuad>;
@group(0) @binding(2) var atlas: texture_2d_array<f32>;
@group(0) @binding(3) var atlas_sampler: sampler;

@group(0) @binding(4) var page0: texture_2d_array<f32>;
@group(0) @binding(5) var page1: texture_2d_array<f32>;
@group(0) @binding(6) var page2: texture_2d_array<f32>;
@group(0) @binding(7) var page3: texture_2d_array<f32>;
@group(0) @binding(8) var page4: texture_2d_array<f32>;
@group(0) @binding(9) var page5: texture_2d_array<f32>;
@group(0) @binding(10) var page6: texture_2d_array<f32>;
@group(0) @binding(11) var page7: texture_2d_array<f32>;
@group(0) @binding(12) var<storage, read> clips: array<GpuClip>;

struct Paint {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) index: u32,
    @location(2) local: vec2f,
}

@vertex fn overlay_vertex(@builtin(vertex_index) v: u32, @builtin(instance_index) index: u32) -> Paint {
    let q = quads[index];
    let corner = array(0u, 1u, 2u, 2u, 3u, 0u)[v];
    let pixels = array(q.top.xy, q.top.zw, q.bottom.xy, q.bottom.zw);
    let uv = array(q.uv.xy, q.uv.zy, q.uv.zw, q.uv.xw);
    let point = vec2f(pixels[corner]) / (64.0 * frame.viewport);
    let local = array(vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0));
    return Paint(vec4f(point * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0), uv[corner], index, local[corner]);
}

@fragment fn overlay_fragment(i: Paint) -> @location(0) vec4f {
    let q = quads[i.index];
    let du = dpdx(i.uv);
    let dv = dpdy(i.uv);
    var texel: vec4f;
    switch q.flags.w {
        default: { texel = textureSampleGrad(atlas, atlas_sampler, i.uv, q.flags.x, du, dv); }
        case 1u: { texel = textureSampleGrad(page0, atlas_sampler, i.uv, q.flags.x, du, dv); }
        case 2u: { texel = textureSampleGrad(page1, atlas_sampler, i.uv, q.flags.x, du, dv); }
        case 3u: { texel = textureSampleGrad(page2, atlas_sampler, i.uv, q.flags.x, du, dv); }
        case 4u: { texel = textureSampleGrad(page3, atlas_sampler, i.uv, q.flags.x, du, dv); }
        case 5u: { texel = textureSampleGrad(page4, atlas_sampler, i.uv, q.flags.x, du, dv); }
        case 6u: { texel = textureSampleGrad(page5, atlas_sampler, i.uv, q.flags.x, du, dv); }
        case 7u: { texel = textureSampleGrad(page6, atlas_sampler, i.uv, q.flags.x, du, dv); }
        case 8u: { texel = textureSampleGrad(page7, atlas_sampler, i.uv, q.flags.x, du, dv); }
    }
    let pixel_f = i.position.xy * 64.0;
    let pixel = vec2i(pixel_f);
    if any(pixel < q.clip.xy) || any(pixel >= q.clip.zw) { discard; }
    var node = q.flags.y >> 8u;
    for (var step = 0u; step < 16u && node != 0u; step += 1u) {
        let c = clips[node - 1u];
        let d = pixel_f - c.origin_radius.xy;
        let u = c.edges.xy;
        let v = c.edges.zw;
        let det = u.x * v.y - u.y * v.x;
        if abs(det) < 1e-4 { discard; }
        let s = (d.x * v.y - d.y * v.x) / det;
        let t = (u.x * d.y - u.y * d.x) / det;
        if (c.flags.y & 1u) != 0u && (s < 0.0 || s > 1.0) { discard; }
        if (c.flags.y & 2u) != 0u && (t < 0.0 || t > 1.0) { discard; }
        if c.origin_radius.z > 0.0 && c.flags.y == 3u {
            let csize = vec2f(length(u), length(v));
            let cradius = min(c.origin_radius.z, 0.5 * min(csize.x, csize.y));
            let cd = max((abs(vec2f(s, t) - 0.5) - 0.5) * csize + cradius, vec2f(0.0));
            if dot(cd, cd) > cradius * cradius { discard; }
        }
        node = c.flags.x;
    }
    if q.flags.z != 0u {
        let size = vec2f(length(vec2f(q.top.zw) - vec2f(q.top.xy)), length(vec2f(q.bottom.zw) - vec2f(q.top.xy)));
        let radius = min(f32(q.flags.z), 0.5 * min(size.x, size.y));
        let d = max((abs(i.local - 0.5) - 0.5) * size + radius, vec2f(0.0));
        if dot(d, d) > radius * radius { discard; }
    }
    if q.filters.w >= 0.0 && q.filters.w < 1.0 {
        let dir = i.local - 0.5;
        if q.filters.w == 0.0 || (any(dir != vec2f(0.0)) && fract(atan2(dir.x, -dir.y) / 6.28318530718) > q.filters.w) { discard; }
    }
    let mode = q.flags.y & 255u;
    let color = select(decode_color(texel, mode == 2u), vec4f(1.0, 1.0, 1.0, texel.r), mode == 1u) * q.tint;
    var rgb = color.rgb;
    if any(q.filters.xyz != vec3f(1.0)) {
        let luma = dot(rgb, vec3f(0.2126, 0.7152, 0.0722));
        rgb = (mix(vec3f(luma), rgb, q.filters.y) - 0.5) * q.filters.z + 0.5;
        rgb = saturate(rgb * q.filters.x);
    }
    return vec4f(display(rgb, frame.encode_srgb), color.a);
}
