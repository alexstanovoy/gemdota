@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var hdr: texture_2d<f32>;
@group(0) @binding(2) var depth_tex: texture_depth_2d;
@group(0) @binding(3) var sight: texture_2d<f32>;
@group(0) @binding(4) var fow_clouds0: texture_2d_array<f32>;
@group(0) @binding(5) var fow_clouds1: texture_2d_array<f32>;
@group(0) @binding(6) var fog_opacity: texture_2d_array<f32>;
@group(0) @binding(7) var clamp_sampler: sampler;
@group(0) @binding(8) var repeat_sampler: sampler;

@vertex fn fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let triangle = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(triangle[index], 0.0, 1.0);
}

fn rot2d(p: vec2f, angle: f32) -> vec2f {
    let s = sin(angle);
    let c = cos(angle);
    return vec2f(p.x * c - p.y * s, p.x * s + p.y * c);
}

fn fow_visibility(uv: vec2f) -> f32 {
    let center = textureSampleLevel(sight, clamp_sampler, uv, 0.0).r;
    let step = 1.0 / vec2f(textureDimensions(sight));
    let neighbors = textureSampleLevel(sight, clamp_sampler, uv + vec2f(step.x, 0.0), 0.0).r
        + textureSampleLevel(sight, clamp_sampler, uv - vec2f(step.x, 0.0), 0.0).r
        + textureSampleLevel(sight, clamp_sampler, uv + vec2f(0.0, step.y), 0.0).r
        + textureSampleLevel(sight, clamp_sampler, uv - vec2f(0.0, step.y), 0.0).r;
    let filtered = (center * 4.0 + neighbors) * 0.125;
    return mix(center, filtered, saturate(filtered * 1000.0));
}

@fragment fn atmosphere(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let p = vec2i(position.xy);
    let pixel = textureLoad(hdr, p, 0);
    let depth = textureLoad(depth_tex, p, 0);
    if depth >= 1.0 || pixel.a <= 0.0 {
        return pixel;
    }

    let st = position.xy / frame.viewport;
    let clip = vec4f(st.x * 2.0 - 1.0, 1.0 - st.y * 2.0, depth, 1.0);
    let h = frame.inv_camera * clip;
    let world = h.xyz / select(h.w, 1.0, abs(h.w) < 1e-6);
    let eye = vec3f(frame.eye.xyz) / 65536.0;
    let fog_uv = (world.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw;

    var lit = pixel.rgb;

    // 1. Night / regional height fog (Dota 7029 deferred_post_process order).
    let hf_density = frame.height_fog_color.w;
    if frame.shade.w > 0.0 && hf_density > 0.0 {
        let max_z = frame.height_fog_params.x;
        let falloff = max(frame.height_fog_params.y, 0.0);
        let excl_radius = frame.height_fog_params.z;
        let excl_bias = frame.height_fog_params.w;
        let below = max(max_z - world.z, 0.0);
        let height_t = saturate(below / max(abs(max_z), 1.0));
        let height_curve = select(
            0.0,
            pow(max(height_t, 1e-6), 1.0 + falloff * 4.0),
            height_t > 0.0,
        );
        let scale0 = max(frame.height_fog_layers.x, 1.0);
        let scale1 = max(frame.height_fog_layers.y, 1.0);
        let uv0 = (rot2d(world.xy, frame.height_fog_layers.z) + frame.height_fog_scroll.xy * frame.time.x) / scale0;
        let uv1 = (rot2d(world.xy, frame.height_fog_layers.w) + frame.height_fog_scroll.zw * frame.time.x) / scale1;
        let cloud0 = textureSampleLevel(fow_clouds0, repeat_sampler, uv0, 0u, 0.0).r;
        let cloud1 = textureSampleLevel(fow_clouds1, repeat_sampler, uv1, 0u, 0.0).r;
        let cloud_mask = mix(0.5, 1.0, saturate(0.5 * (cloud0 + cloud1)));
        let op_uv = vec2f(fog_uv.x, 1.0 - fog_uv.y);
        let op_sample = textureSampleLevel(fog_opacity, clamp_sampler, op_uv, 0u, 0.0);
        let map_opacity = max(op_sample.r, op_sample.g);
        let dist_eye = distance(eye, world);
        let excl_inner = max(excl_radius - excl_bias, 0.0) * 0.5;
        let excl = select(
            1.0,
            saturate((dist_eye - excl_inner) / max(excl_radius * 0.5, 1.0)),
            excl_radius > 0.0,
        );
        let hf_amount = saturate(hf_density * height_curve * map_opacity * cloud_mask * excl);
        lit = mix(lit, frame.height_fog_color.rgb, hf_amount);
    }

    // 2. Fog of War (5-tap soft filter + luma-power transfer + 2-layer scrolling fow_clouds_01).
    let visibility = fow_visibility(fog_uv);
    if visibility < 1.0 {
        let lum = dot(lit, vec3f(0.3, 0.59, 0.11));
        let fow_scale = frame.ambient_fog.w;
        let fow_darkness = select(1.0, 1.0 / max(fow_scale, 1e-4), fow_scale > 0.0);
        let fow_luma = max(pow(max(lum, 1e-6), fow_darkness), 0.5);
        var fow_cloud = 1.0;
        if frame.light.w > 0.5 {
            let scale0 = max(frame.height_fog_layers.x, 1.0);
            let scale1 = max(frame.height_fog_layers.y, 1.0);
            let c0 = textureSampleLevel(
                fow_clouds0,
                repeat_sampler,
                world.xy / scale0 + frame.height_fog_scroll.xy * (frame.time.x / scale0),
                0u,
                0.0,
            ).r;
            let c1 = textureSampleLevel(
                fow_clouds1,
                repeat_sampler,
                world.xy / (scale1 * 1.35) - frame.height_fog_scroll.zw * (frame.time.x / scale1),
                0u,
                0.0,
            ).r;
            fow_cloud = mix(0.85, 1.15, saturate(c0 * c1 * 2.0));
        }
        let fogged = lit * fow_scale + frame.veil.rgb * fow_luma * fow_cloud;
        lit = mix(fogged, lit, visibility);
    }

    // 3. Distance Fog (with camera-distance offset beyond 1200.0 and fog_max_density clamp).
    if frame.shade.w > 0.0 {
        let fog_f = distance_fog_factor(
            eye,
            world,
            frame.fog.w,
            frame.veil.w,
            frame.ground.w,
            frame.specular_direction.w,
            frame.sky.w,
        );
        lit = mix(lit, frame.fog.rgb, fog_f);
    }

    return vec4f(lit, pixel.a);
}
