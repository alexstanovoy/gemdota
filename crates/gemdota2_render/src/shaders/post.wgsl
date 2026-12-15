@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var hdr: texture_2d<f32>;
@group(0) @binding(2) var selection: texture_2d<f32>;
@group(0) @binding(3) var bloom: texture_2d<f32>;
@group(0) @binding(4) var color_lut: texture_3d<f32>;
@group(0) @binding(5) var clamp_sampler: sampler;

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

@vertex fn fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let triangle = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(triangle[index], 0.0, 1.0);
}

@fragment fn composite(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let p = vec2i(position.xy);
    let pixel = textureLoad(hdr, p, 0);
    var scene = max(pixel.rgb, vec3f(0.0));
    if frame.ambient_unscaled.w > 0.0 {
        let uv = position.xy / frame.viewport;
        scene += max(textureSampleLevel(bloom, clamp_sampler, uv, 0.0).rgb, vec3f(0.0));
    }
    var linear = dota_filmic(scene * frame.sun_exposure.w);
    if frame.time.w > 0.5 && pixel.a > 0.0 {
        let gamma_in = select(
            pow(max(linear, vec3f(1e-6)), vec3f(1.0 / 2.2)),
            vec3f(0.0),
            linear <= vec3f(0.0),
        );
        let lut_coord = (clamp(gamma_in, vec3f(0.0), vec3f(1.0)) * 15.0 + 0.5) / 16.0;
        let graded_gamma = textureSampleLevel(color_lut, clamp_sampler, lut_coord, 0.0).rgb;
        linear = select(
            pow(max(graded_gamma, vec3f(1e-6)), vec3f(2.2)),
            vec3f(0.0),
            graded_gamma <= vec3f(0.0),
        );
    }
    let edge = border(p);
    return vec4f(
        display(mix(linear, edge.rgb, edge.a), frame.encode_srgb),
        max(edge.a, pixel.a),
    );
}
