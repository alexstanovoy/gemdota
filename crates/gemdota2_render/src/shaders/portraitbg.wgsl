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

// The light that `dota_filmic` turns into `color`.
fn before_filmic(color: vec3f) -> vec3f {
    let a = 15.8 - 1.2 * color;
    let b = 5.92 * color - 2.12;
    return (b + sqrt(b * b + 7.6 * a * color)) / (2.0 * a) / 0.6;
}

@fragment fn bg_fragment(i: BgVert) -> BgOut {
    let uv = clamp(i.uv, vec2f(0.0), vec2f(1.0));
    let sample_uv = vec2f(uv.x * bg.flags.y, uv.y * bg.flags.z);
    let raw = textureSampleLevel(bg_tex, bg_sampler, sample_uv, 0u, 0.0);
    let decoded = decode_color(raw, bg.flags.x > 0.5);
    // The game draws two triangles that meet from the bottom left to the top right corner.
    let beyond = uv.x + uv.y - 1.0;
    let upper = bg.tint_tl.rgb * -beyond + bg.tint_tr.rgb * uv.x + bg.tint_bl.rgb * uv.y;
    let lower = bg.tint_br.rgb * beyond + bg.tint_tr.rgb * (1.0 - uv.y) + bg.tint_bl.rgb * (1.0 - uv.x);
    let tint = select(lower, upper, beyond < 0.0);
    // The whole panel is tone mapped, yet the game shows its backdrop as authored.
    let shown = clamp(decoded.rgb * tint, vec3f(0.0), vec3f(1.0));
    return BgOut(vec4f(before_filmic(shown) / max(bg.flags.w, 1e-4), 1.0), vec4f(0.0));
}
