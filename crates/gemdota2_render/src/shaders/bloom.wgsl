@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var clamp_sampler: sampler;

// Dota 2 build 7029 13-tap diamond downsample on pre-fog bloom emission (`bloom.metal`).
@fragment fn extract(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let src_dims = vec2f(textureDimensions(source));
    let dst_dims = max(floor(frame.viewport * 0.25), vec2f(1.0));
    let uv = position.xy / dst_dims;
    let delta = 1.0 / src_dims;
    let taps = array<vec3f, 13>(
        vec3f(0.0, -2.0, 0.5),
        vec3f(-1.0, -1.0, 0.5),
        vec3f(0.0, -1.0, 0.75),
        vec3f(1.0, -1.0, 0.5),
        vec3f(-2.0, 0.0, 0.5),
        vec3f(-1.0, 0.0, 0.75),
        vec3f(0.0, 0.0, 1.0),
        vec3f(1.0, 0.0, 0.75),
        vec3f(2.0, 0.0, 0.5),
        vec3f(-1.0, 1.0, 0.5),
        vec3f(0.0, 1.0, 0.75),
        vec3f(1.0, 1.0, 0.5),
        vec3f(0.0, 2.0, 0.5),
    );
    var acc = vec3f(0.0);
    for (var i = 0u; i < 13u; i++) {
        let tap = taps[i];
        let sample_uv = clamp(uv + tap.xy * delta, vec2f(0.0), vec2f(1.0));
        acc += max(textureSampleLevel(source, clamp_sampler, sample_uv, 0.0).rgb, vec3f(0.0)) * tap.z;
    }
    return vec4f(acc * (1.0 / 8.0), 1.0);
}

fn gaussian_blur(position: vec4f, axis: vec2f) -> vec4f {
    let dims = vec2f(textureDimensions(source));
    let uv = position.xy / dims;
    let step = axis / dims;
    let w = array<f32, 5>(0.22702703, 0.19459459, 0.12162162, 0.05405405, 0.01621622);
    var acc = textureSampleLevel(source, clamp_sampler, uv, 0.0).rgb * w[0];
    for (var i = 1u; i < 5u; i++) {
        let off = step * f32(i);
        acc += textureSampleLevel(source, clamp_sampler, uv + off, 0.0).rgb * w[i];
        acc += textureSampleLevel(source, clamp_sampler, uv - off, 0.0).rgb * w[i];
    }
    return vec4f(max(acc, vec3f(0.0)), 1.0);
}

@fragment fn blur_h(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return gaussian_blur(position, vec2f(1.0, 0.0));
}

@fragment fn blur_v(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return gaussian_blur(position, vec2f(0.0, 1.0));
}
