@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var hdr: texture_2d<f32>;
@group(0) @binding(2) var depth_tex: texture_depth_2d;
@group(0) @binding(3) var sight: texture_2d<f32>;
@group(0) @binding(4) var bloom: texture_2d<f32>;
@group(0) @binding(5) var hf_tex0: texture_2d_array<f32>;
@group(0) @binding(6) var hf_tex1: texture_2d_array<f32>;
@group(0) @binding(7) var fog_opacity: texture_2d_array<f32>;
@group(0) @binding(8) var hf_flow: texture_2d_array<f32>;
@group(0) @binding(9) var fow_clouds: texture_2d_array<f32>;
@group(0) @binding(10) var clamp_sampler: sampler;
@group(0) @binding(11) var repeat_sampler: sampler;

// Dota 2 build 7029 verified height-fog client defaults.
const STOCK_HEIGHT_FOG_EXCLUSION_OUTER: f32 = 2200.0;
const STOCK_HEIGHT_FOG_PLANE_Z: f32 = 128.0;

fn rot2d(p: vec2f, angle: f32) -> vec2f {
    let s = sin(angle);
    let c = cos(angle);
    return vec2f(p.x * c - p.y * s, p.x * s + p.y * c);
}

@fragment fn atmosphere(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let p = vec2i(position.xy);
    let pixel = textureLoad(hdr, p, 0);
    let depth = textureLoad(depth_tex, p, 0);
    let st = position.xy / frame.viewport;
    // 1. Pre-fog bloom (Dota 2 build 7029 deferred_post_process order).
    var lit = max(pixel.rgb, vec3f(0.0));
    if frame.ambient_unscaled.w > 0.0 {
        lit += max(textureSampleLevel(bloom, clamp_sampler, st, 0.0).rgb, vec3f(0.0));
    }
    if depth >= 1.0 || pixel.a <= 0.0 {
        return vec4f(lit, pixel.a);
    }

    let clip = vec4f(st.x * 2.0 - 1.0, 1.0 - st.y * 2.0, depth, 1.0);
    let h = frame.inv_camera * clip;
    let world = h.xyz / select(h.w, 1.0, abs(h.w) < 1e-6);
    let eye = vec3f(frame.eye.xyz) / 65536.0;
    let fog_uv = (world.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw;

    // 2. Regional / night height fog (`D_CAUSTIC_FOG = 0` volumetric exponential integral
    //    or `D_CAUSTIC_FOG = 1` sun-projected additive caustic fog).
    let hf_density = frame.height_fog_color.w;
    if frame.shade.w > 0.0 && hf_density > 0.0 {
        let max_z = max(frame.height_fog_params.x, 1.0);
        let falloff = max(frame.height_fog_params.y, 0.0);
        let excl_inner = frame.height_fog_params.z;
        let excl_bias = frame.height_fog_params.w;
        let scale0 = max(frame.height_fog_layers.x, 1.0);
        let scale1 = max(frame.height_fog_layers.y, 1.0);
        let excl_span = max(STOCK_HEIGHT_FOG_EXCLUSION_OUTER - excl_inner, 1.0);

        if frame.counts.y == 1u {
            let sun_z = max(abs(frame.light.z), 0.05);
            let proj_xy = world.xy + frame.light.xy * ((max_z - world.z) / sun_z);
            let uv0 = (rot2d(proj_xy, frame.height_fog_layers.z) + frame.height_fog_scroll.xy * frame.time.x) / scale0;
            let uv1 = (rot2d(proj_xy, frame.height_fog_layers.w) + frame.height_fog_scroll.zw * frame.time.x) / scale1;
            let c0 = textureSampleLevel(hf_tex0, repeat_sampler, uv0, 0u, 0.0).rgb;
            let c1 = textureSampleLevel(hf_tex1, repeat_sampler, uv1, 0u, 0.0).rgb;
            let dist_excl = distance(world, vec3f(eye.xy, excl_bias));
            let excl = select(1.0, saturate((dist_excl - excl_inner) / excl_span), excl_inner > 0.0);
            let h_gate = saturate((max_z - world.z) / max_z);
            lit += frame.sun_exposure.rgb * saturate(c0 * c1) * (hf_density * excl * h_gate) * frame.height_fog_color.rgb;
        } else {
            let ray = world - eye;
            let plane_t = select(0.0, (STOCK_HEIGHT_FOG_PLANE_Z - eye.z) / ray.z, abs(ray.z) > 1e-4);
            let plane_hit = eye.xy + ray.xy * plane_t;
            let mid_xy = 0.5 * (plane_hit + world.xy);
            let mid_uv = vec2f(
                (mid_xy.x - frame.fog_bounds.x) / frame.fog_bounds.z,
                1.0 - (mid_xy.y - frame.fog_bounds.y) / frame.fog_bounds.w,
            );
            let uv0 = (rot2d(mid_xy, frame.height_fog_layers.z) + frame.height_fog_scroll.xy * frame.time.x) / scale0;
            let c0 = textureSampleLevel(hf_tex0, repeat_sampler, uv0, 0u, 0.0).r;
            let uv1 = (rot2d(mid_xy, frame.height_fog_layers.w) + frame.height_fog_scroll.zw * frame.time.x) / scale1;
            var c1 = textureSampleLevel(hf_tex1, repeat_sampler, uv1, 0u, 0.0).r;
            if frame.spec_sky.w > 0.5 {
                let flow_s = textureSampleLevel(hf_flow, clamp_sampler, mid_uv, 0u, 0.0);
                let phase = frame.time.x / 12.0;
                let f0 = fract(phase);
                let p1 = phase + 0.5;
                let f1 = fract(p1);
                let flow_v = mix(vec2f(0.0), flow_s.xy * 2.0 - 1.0, flow_s.z) * 0.25;
                let s0 = textureSampleLevel(hf_tex1, repeat_sampler, uv1 + vec2f(floor(phase) * 0.311) + flow_v * (f0 - 0.5), 0u, 0.0).r * abs(2.0 * f1 - 1.0);
                let s1 = textureSampleLevel(hf_tex1, repeat_sampler, uv1 + vec2f(floor(p1) * 0.311 + 0.5) + flow_v * (f1 - 0.5), 0u, 0.0).r * abs(2.0 * f0 - 1.0);
                c1 = s0 + s1;
            }
            let map_opacity = textureSampleLevel(fog_opacity, clamp_sampler, mid_uv, 0u, 0.0).g;
            let excl = select(1.0, saturate((length(ray) - excl_inner) / excl_span), excl_inner > 0.0);

            let z_scale = 10.0 / max_z;
            let p_fs = world * z_scale;
            let cam_fs = eye * z_scale;
            let seg = p_fs - cam_fs;
            let seg_len = length(seg);
            let a = falloff * clamp(cam_fs.z, -2.0, 40.0);
            let b = falloff * clamp(p_fs.z, -2.0, 40.0);
            let diff = a - b;
            let integral = select(
                seg_len * exp(-b),
                seg_len * (exp(-b) - exp(-a)) / diff,
                abs(diff) > 1e-5,
            );
            let hf_amount = saturate(c0 * c1 * map_opacity * (excl * excl) * hf_density * max(integral, 0.0));
            lit = mix(lit, frame.height_fog_color.rgb, hf_amount);
        }
    }

    // 3. Fog of War (5-tap soft filter + luma-power transfer + dedicated stock FoW clouds).
    let visibility = fow_visibility_5tap(sight, clamp_sampler, fog_uv);
    lit = apply_fow_transfer(lit, visibility, frame.ambient_fog.w, frame.veil.rgb, frame.spec_sky.z);
    if frame.light.w > 0.5 && visibility < 1.0 {
        let t = frame.time.x;
        let uv1 = fract(vec2f(world.x + 20.0 * t, world.y + 50.0 * t) * 0.0005);
        let uv2 = fract(vec2f(world.x + 5.0 * t, world.y + 5.0 * t) * 0.002);
        let cloud = min(
            textureSampleLevel(fow_clouds, repeat_sampler, uv1, 0u, 0.0).rgb
                + textureSampleLevel(fow_clouds, repeat_sampler, uv2, 0u, 0.0).rgb * 0.4,
            vec3f(1.0),
        );
        let view_depth = max(dot(world - eye, frame.camera_forward.xyz), 0.0);
        let depth_fade = pow(clamp(view_depth / 1200.0, 0.0, 1.0), 3.0);
        lit += lit * (cloud * saturate(1.0 - visibility) * depth_fade);
    }

    // 4. Distance Fog (with camera-distance offset beyond 1200.0 and fog_max_density clamp).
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
