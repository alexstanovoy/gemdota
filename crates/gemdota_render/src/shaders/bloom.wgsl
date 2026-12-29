@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var clamp_sampler: sampler;
// The particles drawn for the bloom alone, which `extract` adds to what surfaces give off.
@group(0) @binding(3) var effects: texture_2d<f32>;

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
    // The stock build gathers them in eight bits a channel.
    let drawn = saturate(textureLoad(effects, vec2u(position.xy), 0).rgb);
    return vec4f(acc * (1.0 / 8.0) + drawn, 1.0);
}

// The stock blur's taps to either side of its middle: how far off, and their weight.
const BLUR_MIDDLE = 0.319224;
const BLUR_SIDES = array(vec2f(1.276878, 0.320561), vec2f(3.096215, 0.019827));

fn gaussian_blur(position: vec4f, axis: vec2f) -> vec4f {
    let dims = vec2f(textureDimensions(source));
    let uv = position.xy / dims;
    let step = axis / dims;
    var acc = textureSampleLevel(source, clamp_sampler, uv, 0.0).rgb * BLUR_MIDDLE;
    for (var i = 0u; i < 2u; i++) {
        let side = BLUR_SIDES[i];
        acc += textureSampleLevel(source, clamp_sampler, uv + step * side.x, 0.0).rgb * side.y;
        acc += textureSampleLevel(source, clamp_sampler, uv - step * side.x, 0.0).rgb * side.y;
    }
    return vec4f(max(acc, vec3f(0.0)), 1.0);
}

@fragment fn blur_h(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return gaussian_blur(position, vec2f(1.0, 0.0));
}

@fragment fn blur_v(@builtin(position) position: vec4f) -> @location(0) vec4f {
    return gaussian_blur(position, vec2f(0.0, 1.0));
}
