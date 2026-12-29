@group(0) @binding(0) var<uniform> bg: GpuPortraitBg;
@group(0) @binding(1) var bg_tex: texture_2d_array<f32>;
@group(0) @binding(2) var bg_sampler: sampler;
@group(0) @binding(3) var bg_tex2: texture_2d_array<f32>;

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

// What `ui_twotexture.vfx` multiplies the first texture by.
fn second_texture(uv: vec2f) -> vec3f {
    let place = uv * bg.second_uv.xy + bg.second_uv.zw;
    let filled = bg.second.yz;
    let raw = textureSampleGrad(bg_tex2, bg_sampler, fract(place) * filled, 0u, dpdx(place) * filled, dpdy(place) * filled);
    return select(vec3f(1.0), decode_color(raw, bg.second.x > 0.5).rgb, bg.second.w > 0.5);
}

// The light that `dota_filmic` turns into `color`.
fn before_filmic(color: vec3f) -> vec3f {
    let a = 15.8 - 1.2 * color;
    let b = 5.92 * color - 2.12;
    return (b + sqrt(b * b + 7.6 * a * color)) / (2.0 * a) / 0.6;
}

@fragment fn bg_fragment(i: BgVert) -> BgOut {
    let uv = clamp(i.uv * bg.first_uv.xy + bg.first_uv.zw, vec2f(0.0), vec2f(1.0));
    let sample_uv = vec2f(uv.x * bg.flags.y, uv.y * bg.flags.z);
    let raw = textureSampleLevel(bg_tex, bg_sampler, sample_uv, 0u, 0.0);
    let decoded = decode_color(raw, bg.flags.x > 0.5);
    // The game draws two triangles that meet from the bottom left to the top right corner.
    let beyond = uv.x + uv.y - 1.0;
    let upper = bg.tint_tl.rgb * -beyond + bg.tint_tr.rgb * uv.x + bg.tint_bl.rgb * uv.y;
    let lower = bg.tint_br.rgb * beyond + bg.tint_tr.rgb * (1.0 - uv.y) + bg.tint_bl.rgb * (1.0 - uv.x);
    let tint = select(lower, upper, beyond < 0.0);
    // The whole panel is tone mapped, yet the game shows its backdrop as authored.
    let shown = clamp(decoded.rgb * second_texture(uv) * tint, vec3f(0.0), vec3f(1.0));
    return BgOut(vec4f(before_filmic(shown) / max(bg.flags.w, 1e-4), 1.0), vec4f(0.0));
}
