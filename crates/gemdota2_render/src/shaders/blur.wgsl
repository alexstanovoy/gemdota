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

// A point of an offscreen scene as it is shown.
fn developed(p: GpuBlurParams, uv: vec2f) -> vec4f {
    let half_texel = 0.5 * p.direction_radius.xy;
    let inside = clamp(uv, p.uv_bounds.xy + half_texel, p.uv_bounds.zw - half_texel);
    let sample = textureSampleLevel(source_tex, linear_sampler, inside, 0.0);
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

// How much a colour stands out to the eye. A dark body stands out of nothing by its cover.
fn prominence(colour: vec4f) -> f32 {
    return sqrt(dot(colour.rgb, vec3f(0.299, 0.587, 0.114))) + colour.a;
}

// An edge of a body has a hard step from pixel to pixel. Mix along it, as FXAA does.
fn smoothed(p: GpuBlurParams, uv: vec2f) -> vec4f {
    let texel = p.direction_radius.xy;
    let centre = developed(p, uv);
    if p.direction_radius.w == 0.0 {
        return centre;
    }
    let nw = prominence(developed(p, uv + texel * vec2f(-1.0, -1.0)));
    let ne = prominence(developed(p, uv + texel * vec2f(1.0, -1.0)));
    let sw = prominence(developed(p, uv + texel * vec2f(-1.0, 1.0)));
    let se = prominence(developed(p, uv + texel * vec2f(1.0, 1.0)));
    let here = prominence(centre);
    let low = min(here, min(min(nw, ne), min(sw, se)));
    let high = max(here, max(max(nw, ne), max(sw, se)));
    if high - low < max(1.0 / 16.0, high / 8.0) {
        return centre;
    }
    let along = vec2f((sw + se) - (nw + ne), (nw + sw) - (ne + se));
    let damp = max((nw + ne + sw + se) / 32.0, 1.0 / 128.0);
    let reach = clamp(along / (min(abs(along.x), abs(along.y)) + damp), vec2f(-8.0), vec2f(8.0));
    let step = reach * texel;
    let near = 0.5 * (developed(p, uv - step / 6.0) + developed(p, uv + step / 6.0));
    let wide = 0.5 * near + 0.25 * (developed(p, uv - step * 0.5) + developed(p, uv + step * 0.5));
    let mixed = prominence(wide);
    return select(wide, near, mixed < low || mixed > high);
}

@fragment fn blur_fragment(i: BlurVert) -> @location(0) vec4f {
    let p = params_table[i.slot];
    let mode = u32(p.exposure_flags.y + 0.5);
    if mode == 0u {
        return smoothed(p, mix(p.uv_bounds.xy, p.uv_bounds.zw, i.uv));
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
