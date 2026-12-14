@group(0) @binding(0) var<uniform> params: GpuBlurParams;
@group(0) @binding(1) var source_tex: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;

struct BlurVert {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
}

@vertex fn blur_vertex(@builtin(vertex_index) index: u32) -> BlurVert {
    let pos = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    let uv = array(vec2f(0.0, 1.0), vec2f(2.0, 1.0), vec2f(0.0, -1.0));
    return BlurVert(vec4f(pos[index], 0.0, 1.0), uv[index]);
}

@fragment fn blur_fragment(i: BlurVert) -> @location(0) vec4f {
    let mode = u32(params.exposure_flags.y + 0.5);
    if mode == 0u {
        let sample = textureSampleLevel(source_tex, linear_sampler, i.uv, 0.0);
        let linear = max(sample.rgb * params.exposure_flags.x, vec3f(0.0));
        let alpha = select(sample.a, 1.0, params.exposure_flags.z > 0.5);
        return vec4f(linear, alpha);
    }
    let dir = params.direction_radius.xy;
    let sigma = max(params.direction_radius.z, 0.5);
    let inv_two_sigma2 = 0.5 / (sigma * sigma);
    var acc = vec4f(0.0);
    var weight_sum = 0.0;
    for (var k = -8; k <= 8; k += 1) {
        let fk = f32(k);
        let w = exp(-fk * fk * inv_two_sigma2);
        let uv = clamp(i.uv + dir * fk, vec2f(0.0), vec2f(1.0));
        acc += textureSampleLevel(source_tex, linear_sampler, uv, 0.0) * w;
        weight_sum += w;
    }
    let blurred = acc / max(weight_sum, 1e-6);
    let alpha = select(blurred.a, 1.0, params.exposure_flags.z > 0.5);
    return vec4f(blurred.rgb, alpha);
}
