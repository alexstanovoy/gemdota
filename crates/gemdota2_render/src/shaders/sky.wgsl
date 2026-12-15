@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var sky_cube: texture_cube<f32>;
@group(0) @binding(2) var clamp_sampler: sampler;

@vertex fn fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let triangle = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(triangle[index], 1.0, 1.0);
}

@fragment fn sky(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let st = position.xy / max(frame.viewport, vec2f(1.0));
    let ndc = vec2f(st.x * 2.0 - 1.0, 1.0 - st.y * 2.0);
    let h0 = frame.inv_camera * vec4f(ndc, 0.0, 1.0);
    let h1 = frame.inv_camera * vec4f(ndc, 1.0, 1.0);
    let p0 = h0.xyz / select(h0.w, 1.0, abs(h0.w) < 1e-6);
    let p1 = h1.xyz / select(h1.w, 1.0, abs(h1.w) < 1e-6);
    let raw = p1 - p0;
    let len = length(raw);
    let dir = select(vec3f(0.0, 0.0, 1.0), raw / len, len > 1e-6);
    let texel = textureSampleLevel(sky_cube, clamp_sampler, dir, 0.0).rgb;
    let tint = select(vec3f(1.0), frame.sky.rgb, frame.shade.w > 0.0);
    return vec4f(max(texel * tint, vec3f(0.0)), 1.0);
}
