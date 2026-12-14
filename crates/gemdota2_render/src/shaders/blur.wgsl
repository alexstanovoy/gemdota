@group(0) @binding(0) var<storage, read> params_table: array<GpuBlurParams>;
@group(0) @binding(1) var source_tex: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;

struct BlurVert {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) slot: u32,
}

@vertex fn blur_vertex(@builtin(vertex_index) index: u32) -> BlurVert {
    let slot = index / 3u;
    let corner = index % 3u;
    let pos = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    let uv = array(vec2f(0.0, 1.0), vec2f(2.0, 1.0), vec2f(0.0, -1.0));
    return BlurVert(vec4f(pos[corner], 0.0, 1.0), uv[corner], slot);
}

@fragment fn blur_fragment(i: BlurVert) -> @location(0) vec4f {
    let p = params_table[i.slot];
    let mode = u32(p.exposure_flags.y + 0.5);
    if mode == 0u {
        let sample_uv = mix(p.uv_bounds.xy, p.uv_bounds.zw, i.uv);
        let sample = textureSampleLevel(source_tex, linear_sampler, sample_uv, 0.0);
        let scaled = max(sample.rgb * p.exposure_flags.x, vec3f(0.0));
        if p.exposure_flags.z > 0.5 {
            return vec4f(dota_filmic(scaled), 1.0);
        }
        // Transparent offscreen target: `scaled` holds premultiplied linear HDR radiance
        // (alpha particles premultiplied by `a`, pure additive particles with `a == 0`).
        let a = saturate(sample.a);
        let mapped_alpha = select(vec3f(0.0), dota_filmic(scaled / max(a, 1e-4)) * a, a > 1e-4);
        let mapped_add = dota_filmic(scaled);
        return vec4f(max(mapped_alpha, mapped_add), a);
    }
    let dir = p.direction_radius.xy;
    let sigma = p.direction_radius.z;
    let uv_min = p.uv_bounds.xy;
    let uv_max = p.uv_bounds.zw;
    var blurred: vec4f;
    if sigma < 0.05 {
        blurred = textureSampleLevel(source_tex, linear_sampler, clamp(i.uv, uv_min, uv_max), 0.0);
    } else {
        let radius = clamp(i32(ceil(sigma * 3.0)), 1, 48);
        let inv_two_sigma2 = 0.5 / (sigma * sigma);
        var acc = vec4f(0.0);
        var weight_sum = 0.0;
        for (var k = -radius; k <= radius; k += 1) {
            let fk = f32(k);
            let w = exp(-fk * fk * inv_two_sigma2);
            let uv = clamp(i.uv + dir * fk, uv_min, uv_max);
            acc += textureSampleLevel(source_tex, linear_sampler, uv, 0.0) * w;
            weight_sum += w;
        }
        blurred = acc / max(weight_sum, 1e-6);
    }
    if p.exposure_flags.w > 0.5 {
        if blurred.a > 1e-4 {
            return vec4f(blurred.rgb / blurred.a, blurred.a);
        }
        return vec4f(0.0);
    }
    return blurred;
}
