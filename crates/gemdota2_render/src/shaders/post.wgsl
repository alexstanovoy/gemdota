@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var hdr: texture_2d<f32>;

@vertex fn fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let triangle = array(vec2f(-1, -1), vec2f(3, -1), vec2f(-1, 3));
    return vec4f(triangle[index], 0, 1);
}

@fragment fn composite(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let pixel = textureLoad(hdr, vec2i(position.xy), 0);
    let linear = max(pixel.rgb * frame.sun_exposure.w, vec3f(0.0));
    if frame.encode_srgb == 0u { return vec4f(linear, pixel.a); }
    let encoded = select(1.055 * pow(linear, vec3f(1.0 / 2.4)) - 0.055, 12.92 * linear, linear <= vec3f(0.0031308));
    return vec4f(encoded, pixel.a);
}
