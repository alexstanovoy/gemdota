@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> bones: array<GpuBone>;
@group(0) @binding(3) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(4) var repeat_sampler: sampler;
@group(1) @binding(0) var flow_tex: texture_2d_array<f32>;
@group(1) @binding(1) var normals: texture_2d_array<f32>;
@group(1) @binding(2) var noise_tex: texture_2d_array<f32>;
@group(2) @binding(0) var shadow: texture_depth_2d;
@group(2) @binding(1) var background: texture_2d<f32>;
@group(2) @binding(2) var bed: texture_depth_2d;
@group(2) @binding(3) var reflection_map: texture_2d<f32>;
@group(2) @binding(4) var clamp_sampler: sampler;
@group(2) @binding(5) var compare: sampler_comparison;
@group(2) @binding(6) var clouds: texture_2d_array<f32>;

override fixed_skin: bool = false;

struct WaterVertex {
    @location(0) position: vec4i,
    @location(1) normal: vec4f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4u,
    @location(6) blend: vec4f,
    @location(7) instance: vec2u,
    @location(8) paint: vec4f,
    @location(9) softness: vec4f,
}

struct WaterStaticVertex {
    @location(0) position: vec3f,
    @location(1) normal_oct: vec2f,
    @location(2) tangent_oct: vec2i,
    @location(3) uv: vec2f,
    @location(4) color: vec4f,
    @location(7) instance: vec2u,
}

struct WaterInterpolants {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) @interpolate(flat) material: u32,
    @location(2) @interpolate(flat) owner: u32,
}

@vertex fn water_vertex(v: WaterVertex) -> WaterInterpolants {
    let slot = slots[v.instance.x];
    let t = f32(frame.fraction) / 65536.0;
    var rotation = normalize(mix(slot.rotation_from, slot.rotation_to, t));
    let yaw = facing(slot, frame.fraction);
    if yaw != 0 {
        let half_angle = f32(yaw) * (3.141592653589793 / 65536.0);
        let twist = rotation * cos(half_angle);
        rotation = twist + vec4f(-rotation.y, rotation.x, rotation.w, -rotation.z) * sin(half_angle);
    }
    let position = vec3f(v.position.xyz) / 65536.0;
    var local = position;
    if any(v.weights != vec4u(0u)) {
        let pose = deform(v.position.xyz, v.joints, v.weights, slot.palette, fixed_skin);
        local = select(vec4f(position, 1.0) * pose.matrix, vec3f(pose.exact) / 65536.0, fixed_skin);
    }
    let scale = mix(slot.scale.x, slot.scale.y, t);
    let world = rotate(rotation, local * scale) + vec3f(origin(slot, frame.fraction)) / 65536.0;
    return WaterInterpolants(frame.camera * vec4f(world, 1.0), world, v.instance.y, v.instance.x);
}

@vertex fn water_static_vertex(v: WaterStaticVertex) -> WaterInterpolants {
    let slot = slots[v.instance.x];
    let t = f32(frame.fraction) / 65536.0;
    var rotation = normalize(mix(slot.rotation_from, slot.rotation_to, t));
    let yaw = facing(slot, frame.fraction);
    if yaw != 0 {
        let half_angle = f32(yaw) * (3.141592653589793 / 65536.0);
        let twist = rotation * cos(half_angle);
        rotation = twist + vec4f(-rotation.y, rotation.x, rotation.w, -rotation.z) * sin(half_angle);
    }
    let scale = mix(slot.scale.x, slot.scale.y, t);
    let world = rotate(rotation, v.position * scale) + vec3f(origin(slot, frame.fraction)) / 65536.0;
    return WaterInterpolants(frame.camera * vec4f(world, 1.0), world, v.instance.y, v.instance.x);
}

fn water_shadow_visibility(world: vec3f) -> f32 {
    var vis = 1.0;
    let clip = frame.light_camera * vec4f(world, 1.0);
    let p = clip.xyz / clip.w;
    let uv = p.xy * vec2f(0.5, -0.5) + 0.5;
    let inside = all(uv >= vec2f(0.0)) && all(uv <= vec2f(1.0)) && p.z >= 0.0 && p.z <= 1.0;
    if inside {
        let ref_z = max(p.z - 0.001, 0.0);
        let step = 1.0 / vec2f(textureDimensions(shadow));
        let corners = textureSampleCompareLevel(shadow, compare, uv + vec2f(step.x, step.y), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(-step.x, step.y), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(step.x, -step.y), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(-step.x, -step.y), ref_z);
        let edges = textureSampleCompareLevel(shadow, compare, uv + vec2f(step.x, 0.0), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(-step.x, 0.0), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(0.0, -step.y), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(0.0, step.y), ref_z);
        let center = textureSampleCompareLevel(shadow, compare, uv, ref_z);
        vis = corners * 0.07490636 + edges * 0.1235955 + center * 0.2059925;
    }
    let inv_s = frame.cloud_params.x;
    if inv_s > 0.0 {
        let uv1 = world.xy * inv_s + frame.cloud_dirs.xy * (frame.cloud_params.y * inv_s * frame.time.x);
        let uv2 = world.xy * inv_s + frame.cloud_dirs.zw * (frame.cloud_params.z * inv_s * frame.time.x);
        let c1 = textureSampleLevel(clouds, repeat_sampler, uv1, 0u, 0.0).r;
        let c2 = textureSampleLevel(clouds, repeat_sampler, uv2, 0u, 0.0).g;
        vis *= saturate(min(c1, c2));
    }
    return vis;
}

// Two half-cycles of authored world flow with uniform-control-flow gradients.
fn water_normal(world: vec2f, m: GpuMaterial) -> vec3f {
    let bounds = (world - frame.fog_bounds.xy) / frame.fog_bounds.zw;
    let flow = textureSampleLevel(
        flow_tex,
        clamp_sampler,
        vec2f(bounds.x, 1.0 - bounds.y) * m.uv_main.xy,
        m.layers.x,
        0.0,
    ).rg * 2.0 - 1.0;
    let plane = world * vec2f(1.0, -1.0) * m.water[5].x;
    let uv = plane / m.water[0].x;
    let du = dpdx(uv);
    let dv = dpdy(uv);
    let noise = textureSampleLevel(noise_tex, repeat_sampler, plane * m.water[1].x, m.layers.z, 0.0).g;
    let cycle = frame.time.x * m.water[5].y / (2.0 * m.water[0].y) + noise * m.water[1].y;
    let phases = cycle + vec2f(0.0, 0.5);
    let shift = floor(phases) * 0.311 + vec2f(0.0, 0.5);
    let slide = flow * m.water[0].z;
    let n0 = textureSampleGrad(normals, repeat_sampler, uv + shift.x + slide * fract(phases.x), m.layers.y, du, dv);
    let n1 = textureSampleGrad(normals, repeat_sampler, uv + shift.y + slide * fract(phases.y), m.layers.y, du, dv);
    let w = pow(max(abs(fract(phases.yx) * 2.0 - 1.0), vec2f(1e-6)), vec2f(m.water[5].z));
    let slope = (decode_normal(n0, m.flags.y).xy + 1.0) * w.x + (decode_normal(n1, m.flags.y).xy + 1.0) * w.y - 1.0;
    let xy = vec2f(slope.x, -slope.y) * (dot(flow, flow) + 0.1) * m.water[0].w;
    return normalize(vec3f(xy, sqrt(max(0.0, 1.0 - dot(xy, xy)))));
}

struct WaterPixel {
    @location(0) color: vec4f,
    @location(1) selection: vec4f,
}

@fragment fn water_fragment(i: WaterInterpolants) -> WaterPixel {
    let m = materials[i.material];
    let n = water_normal(i.world.xy, m);
    let camera = vec3f(frame.eye.xyz) / 65536.0;
    let v = normalize(camera - i.world);
    let refraction = m.water[3];
    let reflection = m.water[2];
    let floor_z = textureLoad(bed, vec2i(i.clip.xy), 0);
    // Perspective depth is affine in 1/w. Project view-ray segment onto world Z.
    let coefficient = (frame.camera * vec4f(camera, 1.0)).z;
    let inverse_depth = i.clip.w + (floor_z - i.clip.z) / select(-1.0, coefficient, coefficient != 0.0);
    let column = (camera.z - i.world.z) * (i.clip.w / max(0.000001, inverse_depth) - 1.0);
    var depth = saturate(column / m.water[4].w);
    if m.rim.w > 0.5 {
        depth = mix(m.factors.z, m.factors.w, depth);
    }
    let st = i.clip.xy / frame.viewport;
    let bend = n.xy * (70.0 * 16.0 * depth / max(1.0, distance(camera, i.world)));
    let refract_uv = clamp(st + bend * refraction.a, vec2f(0.0), vec2f(1.0));
    let pixel = vec2i(clamp(refract_uv * frame.viewport, vec2f(0.0), frame.viewport - 1.0));
    let uv = select(st, refract_uv, textureLoad(bed, pixel, 0) >= i.clip.z);
    let src = textureSampleLevel(background, clamp_sampler, uv, 0.0).rgb;
    let bottom = src * mix(vec3f(1.0), refraction.rgb, saturate(depth * 3.5));
    let shaded = m.water[7].w > 0.0 && frame.shade.w > 0.0;
    let fog_light = select(vec3f(1.0), mix(frame.sun_exposure.rgb, frame.shade.rgb, m.water[5].w), shaded);
    let body = mix(bottom, m.water[4].rgb * fog_light, depth);

    // Exact Dota 7029 planar reflection tinted by g_vReflectionTint * g_vFogColor (never sky_tint).
    let refl_uv = clamp(st - bend * reflection.a, vec2f(0.0), vec2f(1.0));
    let refl_sample = textureSampleLevel(reflection_map, clamp_sampler, refl_uv, 0.0).rgb;
    let refl_tint = m.water[7].rgb * select(vec3f(1.0), frame.fog.rgb, shaded);
    let refl = refl_sample * refl_tint * saturate(2.0 * depth);
    let shore = saturate((depth - 0.05) * 20.0);
    let f0 = m.water[1].z;
    var combined: vec3f;
    if m.water[1].w > 0.5 {
        let fresnel = f0 + (1.0 - f0) * pow(max(1.0 - saturate(dot(n, v)), 1e-6), 5.0);
        combined = mix(body, refl, saturate(fresnel * shore));
    } else {
        combined = body + refl * (f0 * shore);
    }

    let shadow_factor = water_shadow_visibility(i.world);
    let glint_dot = saturate(dot(m.water[6].xyz, reflect(v, n)));
    let glint = select(0.0, pow(max(glint_dot, 1e-6), m.water[6].w), glint_dot > 0.0);
    let glint_col = reflection.rgb * select(vec3f(1.0), frame.specular.rgb, shaded) * shadow_factor;
    let color = combined + glint_col * glint;
    return WaterPixel(vec4f(color, 1.0), slots[i.owner].outline);
}
