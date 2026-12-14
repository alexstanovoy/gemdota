@group(0) @binding(0) var<uniform> bg: GpuPortraitBg;
@group(0) @binding(1) var bg_tex: texture_2d_array<f32>;
@group(0) @binding(2) var bg_sampler: sampler;

struct BgVert {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

struct BgOut {
    @location(0) hdr: vec4f,
    @location(1) selection: vec4f,
}

@vertex fn bg_vertex(@builtin(vertex_index) corner: u32) -> BgVert {
    let pos = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    let uv = array(vec2f(0.0, 1.0), vec2f(2.0, 1.0), vec2f(0.0, -1.0));
    return BgVert(vec4f(pos[corner], 1.0, 1.0), uv[corner]);
}

@fragment fn bg_fragment(i: BgVert) -> BgOut {
    let uv = clamp(i.uv, vec2f(0.0), vec2f(1.0));
    let sample_uv = vec2f(uv.x * bg.flags.y, uv.y * bg.flags.z);
    let raw = textureSampleLevel(bg_tex, bg_sampler, sample_uv, 0u, 0.0);
    let decoded = decode_color(raw, bg.flags.x > 0.5);
    let top_tint = mix(bg.tint_tl.rgb, bg.tint_tr.rgb, uv.x);
    let bot_tint = mix(bg.tint_bl.rgb, bg.tint_br.rgb, uv.x);
    let tint = mix(top_tint, bot_tint, uv.y);
    return BgOut(vec4f(max(decoded.rgb * tint, vec3f(0.0)), 1.0), vec4f(0.0));
}
