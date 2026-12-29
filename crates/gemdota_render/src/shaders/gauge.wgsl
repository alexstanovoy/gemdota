@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read_write> sampled: array<GpuSprite>;
@group(0) @binding(2) var scene_depth: texture_depth_2d;
@group(1) @binding(0) var<storage, read_write> style: GpuSpriteStyle;

// Works out once what the vertices of a draw share: how far along its rope each particle is, and
// how much of the draw's proxy is in sight.
@compute @workgroup_size(1)
fn gauge() {
    if ((style.flags.x >> 8u) & 255u) == SHAPE_ROPE {
        measure_rope(style.flags.z, style.flags.w);
    }
    if style.proxy.w > 0.0 {
        // Almost all of it counts for all of it.
        let share = share_in_sight();
        style.sight.y = style.sight.x * select(share, 1.0, share >= 0.95);
    }
}

fn measure_rope(first: u32, count: u32) {
    var passed = 0.0;
    var last = vec3f(0.0);
    for (var n = 0u; n < count; n++) {
        let here = vec3f(sampled[first + n].center_radius.xyz) / 65536.0;
        passed += select(0.0, distance(last, here), n > 0u);
        last = here;
        sampled[first + n].along.x = passed;
    }
}

// Cells a side of the grid a proxy is looked for in, and the fewest pixels from its middle to a side.
const PROXY_CELLS = 6u;
const PROXY_LEAST_PIXELS = 1.77;

// The share of the draw's proxy that nothing stands before: a square facing the camera, a radius
// in front of its point. What is off the screen is out of sight.
fn share_in_sight() -> f32 {
    let eye = vec3f(frame.eye.xyz) / 65536.0;
    let toward_eye = unit(eye - style.proxy.xyz, vec3f(0.0));
    let middle = frame.camera * vec4f(style.proxy.xyz + toward_eye * style.proxy.w, 1.0);
    if middle.w <= 0.0 {
        return 0.0;
    }
    let camera = transpose(frame.camera);
    let half_side = style.proxy.w * sqrt(0.5);
    // The depth may be larger than what is drawn in it.
    let screen = frame.viewport;
    let to_pixels = vec2f(0.5, -0.5) * screen / middle.w;
    let across = (frame.camera * vec4f(unit(camera[0].xyz, vec3f(0.0)) * half_side, 0.0)).xy * to_pixels;
    let up = (frame.camera * vec4f(unit(camera[1].xyz, vec3f(0.0)) * half_side, 0.0)).xy * to_pixels;
    let enlarged = max(1.0, PROXY_LEAST_PIXELS / max(length(across), 1e-6));
    var seen = 0u;
    for (var n = 0u; n < PROXY_CELLS * PROXY_CELLS; n++) {
        let cell = (vec2f(vec2u(n % PROXY_CELLS, n / PROXY_CELLS)) + 0.5) * 2.0 / f32(PROXY_CELLS) - 1.0;
        let pixel = middle.xy * to_pixels + 0.5 * screen + (across * cell.x + up * cell.y) * enlarged;
        if all(pixel >= vec2f(0.0)) && all(pixel < screen) {
            let nearest = textureLoad(scene_depth, vec2u(pixel), 0);
            seen += select(0u, 1u, middle.z <= nearest * middle.w);
        }
    }
    return f32(seen) / f32(PROXY_CELLS * PROXY_CELLS);
}
