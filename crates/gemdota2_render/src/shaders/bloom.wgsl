@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var clamp_sampler: sampler;

@vertex fn fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let triangle = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(triangle[index], 0.0, 1.0);
}

fn bright_extract(color: vec3f, bloom_scale: f32) -> vec3f {
    let c = clamp(color, vec3f(0.0), vec3f(65504.0));
    let lum = max(max(c.r, c.g), c.b);
    let threshold = 1.0;
    let knee = 0.5;
    let soft = clamp(lum - threshold + knee, 0.0, 2.0 * knee);
    let contrib = max(lum - threshold, (soft * soft) / (4.0 * knee)) / max(lum, 1e-4);
    return c * contrib * (bloom_scale / 255.0);
}

@fragment fn extract(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let src_dims = vec2f(textureDimensions(source));
    let dst_dims = max(floor(frame.viewport * 0.25), vec2f(1.0));
    let uv = position.xy / dst_dims;
    let delta = 1.0 / src_dims;
    let s0 = textureSampleLevel(source, clamp_sampler, uv + vec2f(-delta.x, -delta.y), 0.0).rgb;
    let s1 = textureSampleLevel(source, clamp_sampler, uv + vec2f(delta.x, -delta.y), 0.0).rgb;
    let s2 = textureSampleLevel(source, clamp_sampler, uv + vec2f(-delta.x, delta.y), 0.0).rgb;
    let s3 = textureSampleLevel(source, clamp_sampler, uv + vec2f(delta.x, delta.y), 0.0).rgb;
    let avg = 0.25 * (max(s0, vec3f(0.0)) + max(s1, vec3f(0.0)) + max(s2, vec3f(0.0)) + max(s3, vec3f(0.0)));
    return vec4f(bright_extract(avg, frame.ambient_unscaled.w), 1.0);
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
