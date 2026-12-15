@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var hdr: texture_2d<f32>;
@group(0) @binding(2) var selection: texture_2d<f32>;
@group(0) @binding(3) var color_lut: texture_3d<f32>;
@group(0) @binding(4) var clamp_sampler: sampler;

fn border(p: vec2i) -> vec4f {
    let center = textureLoad(selection, p, 0);
    if center.a > 0.0 {
        return vec4f(0.0);
    }
    let offsets = array(vec2i(-1, 0), vec2i(1, 0), vec2i(0, -1), vec2i(0, 1));
    var best = vec4f(0.0);
    for (var j = 0u; j < 4u; j++) {
        let q = clamp(p + offsets[j], vec2i(0), vec2i(frame.viewport) - 1);
        let neighbor = textureLoad(selection, q, 0);
        if neighbor.a > best.a {
            best = neighbor;
        }
    }
    return best;
}

@fragment fn composite(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let p = vec2i(position.xy);
    let pixel = textureLoad(hdr, p, 0);
    let has_env = frame.shade.w > 0.0;
    let filled = pixel.a > 0.0 || has_env;
    let void_fill = select(
        vec3f(0.0),
        max(frame.fog.rgb, vec3f(0.0)) * saturate(frame.sky.w) * (1.0 - saturate(pixel.a)),
        has_env,
    );
    let scene = max(pixel.rgb, vec3f(0.0)) + void_fill;
    var linear = dota_filmic(scene * frame.sun_exposure.w);
    if frame.time.w > 0.5 && filled {
        // Sample the 16x16x16 sRGB color-correction LUT in exact sRGB space so dark tones
        // decode losslessly without gamma-2.2 dark crush (`P1-14`).
        let srgb_in = display(linear, 1u);
        let lut_coord = (clamp(srgb_in, vec3f(0.0), vec3f(1.0)) * 15.0 + 0.5) / 16.0;
        let graded_srgb = textureSampleLevel(color_lut, clamp_sampler, lut_coord, 0.0).rgb;
        linear = srgb_to_linear_rgb(graded_srgb);
    }
    let edge = border(p);
    let out_alpha = select(max(edge.a, pixel.a), 1.0, has_env);
    return vec4f(
        display(mix(linear, edge.rgb, edge.a), frame.encode_srgb),
        out_alpha,
    );
}
