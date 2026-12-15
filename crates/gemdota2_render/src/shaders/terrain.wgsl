@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(3) var<storage, read> point_lights: array<GpuPointLight>;
@group(0) @binding(4) var repeat_sampler: sampler;
@group(1) @binding(0) var color0: texture_2d_array<f32>;
@group(1) @binding(1) var color1: texture_2d_array<f32>;
@group(1) @binding(2) var color2: texture_2d_array<f32>;
@group(1) @binding(3) var color3: texture_2d_array<f32>;
@group(1) @binding(4) var normal0: texture_2d_array<f32>;
@group(1) @binding(5) var normal1: texture_2d_array<f32>;
@group(1) @binding(6) var normal2: texture_2d_array<f32>;
@group(1) @binding(7) var normal3: texture_2d_array<f32>;
@group(1) @binding(8) var spec0: texture_2d_array<f32>;
@group(1) @binding(9) var spec1: texture_2d_array<f32>;
@group(1) @binding(10) var spec2: texture_2d_array<f32>;
@group(1) @binding(11) var spec3: texture_2d_array<f32>;
@group(1) @binding(12) var tint_mask: texture_2d_array<f32>;
@group(2) @binding(0) var shadow: texture_depth_2d;
@group(2) @binding(1) var clouds: texture_2d_array<f32>;
@group(2) @binding(2) var compare: sampler_comparison;

struct TerrainVertexIn {
    @location(0) position: vec3f,
    @location(1) normal_oct: vec2f,
    @location(2) tangent_oct: vec2i,
    @location(3) uv: vec2f,
    @location(4) color: vec4f,
    @location(5) blend: vec4f,
    @location(6) softness: vec4f,
    @location(7) instance: vec2u,
}

struct TerrainInterpolants {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) tint: vec4f,
    @location(5) blend: vec4f,
    @location(6) @interpolate(flat) material: u32,
    @location(7) @interpolate(flat) owner: u32,
    @location(8) softness: vec4f,
    @location(9) tri_weights: vec2f,
}

fn terrain_vertex_common(v: TerrainVertexIn, projection: mat4x4f) -> TerrainInterpolants {
    let slot = slots[v.instance.x];
    let rotation = slot_rotation(slot, frame.fraction);
    let normal = decode_oct(v.normal_oct);
    let tangent = decode_tangent_oct(v.tangent_oct);
    let paint = vec4f(srgb_to_linear_rgb(v.color.rgb), v.color.a);
    let world = slot_world_pos(slot, frame.fraction, rotation, v.position);
    let world_normal = rotate(rotation, normal);
    let wn_len = length(world_normal);
    let wn = select(vec3f(0.0, 0.0, 1.0), world_normal / wn_len, wn_len > 1e-6);
    let an = abs(wn);
    let mn = max(max(an.x, an.y), an.z);
    let tri_weights = vec2f(
        select(0.0, 1.0, (mn - an.y) < 0.01),
        select(0.0, 1.0, (mn - an.z) < 0.01),
    );
    return TerrainInterpolants(
        projection * vec4f(world, 1.0),
        world,
        world_normal,
        vec4f(rotate(rotation, tangent.xyz), tangent.w),
        v.uv,
        slot.tint * paint,
        v.blend,
        v.instance.y,
        v.instance.x,
        v.softness,
        tri_weights,
    );
}

@vertex fn terrain_terrain_vertex(v: TerrainVertexIn) -> TerrainInterpolants {
    return terrain_vertex_common(v, frame.camera);
}
@vertex fn terrain_shadow_terrain_vertex(v: TerrainVertexIn) -> TerrainInterpolants {
    return terrain_vertex_common(v, frame.light_camera);
}

@fragment fn terrain_shadow_fragment(i: TerrainInterpolants) {
    let slot = slots[i.owner];
    if slot.response.x == 1.0 && slot.status.a == 1.0 {
        discard;
    }
}

struct LayerSample {
    color: vec4f,
    normal: vec3f,
    // R = reflectance, G = self-illumination, B = bloom mask (Dota 2 build 7029).
    spec_channels: vec3f,
}

fn terrain_sample(
    page: texture_2d_array<f32>,
    bump: texture_2d_array<f32>,
    spec_tex: texture_2d_array<f32>,
    uv: vec2f,
    du: vec2f,
    dv: vec2f,
    m: GpuMaterial,
    k: u32,
) -> LayerSample {
    let tr = m.uv_transform[k];
    let movement = m.terrain_scroll[k];
    let basis = mat2x2f(tr.xy, vec2f(-tr.y, tr.x));
    let p = fract(basis * (uv - 0.5) + 0.5 + movement.xy + movement.zw * frame.time.x);
    let u = basis * du;
    let v = basis * dv;
    let raw = textureSampleGrad(page, repeat_sampler, p * tr.zw, m.indices[k], u * tr.zw, v * tr.zw);
    let primary = m.terrain_tint[k];
    var tint = primary.rgb;
    if m.flags.z != 0u {
        let scale = m.uv_masks.xy;
        let mask = textureSampleGrad(tint_mask, repeat_sampler, p * scale, m.layers.z, u * scale, v * scale);
        tint = mix(m.terrain_secondary[k].rgb, tint, mask[k]);
    }
    let info = m.terrain_normal[k];
    var n = vec3f(0.0, 0.0, 1.0);
    if info.z != 0.0 {
        let sample = textureSampleGrad(bump, repeat_sampler, p * info.xy, u32(info.w), u * info.xy, v * info.xy);
        let ts = decode_normal(sample, u32(info.z));
        let bumped = vec2f(ts.x, ts.y) * m.detail_tint_bump.w;
        n = vec3f(transpose(basis) * bumped / max(length(tr.xy), 1e-6), max(ts.z, 1e-4));
    }
    let sp_info = m.terrain_spec_uv[k];
    var spec_channels = vec3f(0.0);
    if sp_info.z > 0.5 {
        let sp = textureSampleGrad(
            spec_tex,
            repeat_sampler,
            p * sp_info.xy,
            m.terrain_spec_layers[k],
            u * sp_info.xy,
            v * sp_info.xy,
        );
        spec_channels = sp.rgb;
    }
    return LayerSample(decode_color(raw, primary.a > 0.0) * vec4f(tint, 1.0), n, spec_channels);
}

fn modulation(x: f32, mask: f32, softness: f32) -> f32 {
    let s = max(softness * 0.5, 0.0001);
    return smoothstep(max(0.0, mask - s), min(1.0, mask + s), x);
}

struct PlaneSample {
    base_rgb: vec3f,
    world_normal: vec3f,
    spec_rgb: vec3f,
}

fn ortho_axis(axis: vec3f, n: vec3f) -> vec3f {
    let p = axis - n * dot(n, axis);
    let len_sq = dot(p, p);
    return select(vec3f(0.0), p * inverseSqrt(len_sq), len_sq > 1e-10);
}

fn blend_plane(
    uv: vec2f,
    du: vec2f,
    dv: vec2f,
    m: GpuMaterial,
    blend: vec4f,
    softness: vec4f,
    n: vec3f,
    t: vec3f,
    b: vec3f,
) -> PlaneSample {
    let a = terrain_sample(color0, normal0, spec0, uv, du, dv, m, 0u);
    let l1 = terrain_sample(color1, normal1, spec1, uv, du, dv, m, 1u);
    let l2 = terrain_sample(color2, normal2, spec2, uv, du, dv, m, 2u);
    let l3 = terrain_sample(color3, normal3, spec3, uv, du, dv, m, 3u);
    let y = modulation(blend.x, l1.color.a, softness.x);
    let z = min(1.0 - y, modulation(blend.y, l2.color.a, softness.y));
    let w = min(1.0 - y - z, modulation(blend.z, l3.color.a, softness.z));
    let x = 1.0 - y - z - w;
    let ts = a.normal * x + l1.normal * y + l2.normal * z + l3.normal * w;
    let base_rgb = a.color.rgb * x + l1.color.rgb * y + l2.color.rgb * z + l3.color.rgb * w;
    let spec_rgb = a.spec_channels * x + l1.spec_channels * y + l2.spec_channels * z + l3.spec_channels * w;
    var wn = n;
    if any(ts.xy != vec2f(0.0)) && dot(t, t) > 0.0 && dot(b, b) > 0.0 {
        wn = normalize(t * ts.x - b * ts.y + n * ts.z);
    }
    return PlaneSample(base_rgb, wn, spec_rgb);
}

struct TerrainPixel {
    @location(0) color: vec4f,
    @location(1) selection: vec4f,
    @location(2) bloom: vec4f,
}

fn shade_terrain(i: TerrainInterpolants, front: bool) -> TerrainPixel {
    let m = materials[i.material];
    let ws = vec3f(i.world.xy - frame.sim_offset.xy, i.world.z) * 0.0078125;
    let uv_x = vec2f(ws.y, -ws.z);
    let uv_y = vec2f(ws.x, -ws.z);
    let uv_z = vec2f(ws.x, -ws.y);
    let dux = dpdx(uv_x);
    let dvx = dpdy(uv_x);
    let duy = dpdx(uv_y);
    let dvy = dpdy(uv_y);
    let duz = dpdx(uv_z);
    let dvz = dpdy(uv_z);
    let du_uv = dpdx(i.uv);
    let dv_uv = dpdy(i.uv);

    if frame.time.z > 0.5 && i.world.z < frame.time.y {
        discard;
    }

    let geom_n = normalize(select(-i.normal, i.normal, front));
    var base_rgb = vec3f(0.0);
    var spec_rgb = vec3f(0.0);
    var n = geom_n;
    if (m.extra_flags.x & 1u) != 0u {
        let wy = saturate(i.tri_weights.x * 2.0);
        let wz = saturate(i.tri_weights.y * 2.0);
        var px = PlaneSample(vec3f(0.0), geom_n, vec3f(0.0));
        var py = PlaneSample(vec3f(0.0), geom_n, vec3f(0.0));
        var pz = PlaneSample(vec3f(0.0), geom_n, vec3f(0.0));
        if wz < 1.0 && wy < 1.0 {
            let tx = ortho_axis(vec3f(0.0, 1.0, 0.0), geom_n);
            let bx = ortho_axis(vec3f(0.0, 0.0, -1.0), geom_n);
            px = blend_plane(uv_x, dux, dvx, m, i.blend, i.softness, geom_n, tx, bx);
        }
        if wz < 1.0 && wy > 0.0 {
            let ty = ortho_axis(vec3f(1.0, 0.0, 0.0), geom_n);
            let by = ortho_axis(vec3f(0.0, 0.0, -1.0), geom_n);
            py = blend_plane(uv_y, duy, dvy, m, i.blend, i.softness, geom_n, ty, by);
        }
        if wz > 0.0 {
            let tz = ortho_axis(vec3f(1.0, 0.0, 0.0), geom_n);
            let bz = ortho_axis(vec3f(0.0, -1.0, 0.0), geom_n);
            pz = blend_plane(uv_z, duz, dvz, m, i.blend, i.softness, geom_n, tz, bz);
        }
        let xy_base = mix(px.base_rgb, py.base_rgb, wy);
        let xy_spec = mix(px.spec_rgb, py.spec_rgb, wy);
        let xy_norm = mix(px.world_normal, py.world_normal, wy);
        base_rgb = mix(xy_base, pz.base_rgb, wz);
        spec_rgb = mix(xy_spec, pz.spec_rgb, wz);
        let blended_n = mix(xy_norm, pz.world_normal, wz);
        n = select(geom_n, normalize(blended_n), dot(blended_n, blended_n) > 1e-10);
    } else {
        let tangent = i.tangent.xyz - geom_n * dot(geom_n, i.tangent.xyz);
        let t_len_sq = dot(tangent, tangent);
        let t = select(vec3f(0.0), tangent * inverseSqrt(t_len_sq), t_len_sq > 1e-10);
        let b = cross(geom_n, t) * i.tangent.w;
        let sample = blend_plane(i.uv, du_uv, dv_uv, m, i.blend, i.softness, geom_n, t, b);
        base_rgb = sample.base_rgb;
        spec_rgb = sample.spec_rgb;
        n = sample.world_normal;
    }
    let eye = normalize(vec3f(frame.eye.xyz) / 65536.0 - i.world);
    let shadow_factor = shadow_and_clouds(
        i.world,
        frame.light_camera,
        frame.cloud_params,
        frame.cloud_dirs,
        frame.time.x,
        shadow,
        compare,
        clouds,
        repeat_sampler,
        true,
    );
    var local_light = vec3f(0.0);
    let light_count = min(frame.counts.x, 64u);
    for (var li = 0u; li < light_count; li++) {
        local_light += point_light_irradiance(i.world, n, point_lights[li]);
    }
    let has_env = frame.shade.w > 0.0;
    let spec_exp = select(
        m.specular_exponent.w,
        select(0.0, frame.specular.w, has_env),
        m.specular_exponent.w <= 0.0,
    );
    let diffuse_color = base_rgb * (m.tint.rgb * i.tint.rgb);
    let self_illum = saturate(spec_rgb.y);
    let bloom_mask = saturate(spec_rgb.z * m.emission.w);
    let clamped_exp = select(0.0, max(1.0, spec_exp), spec_exp > 0.0);
    let color = shade_global_lit(
        diffuse_color,
        n,
        eye,
        shadow_factor,
        m.specular_exponent.rgb * spec_rgb.x,
        clamped_exp,
        self_illum,
        bloom_mask,
        m.factors.y,
        local_light,
        has_env,
        frame.light.xyz,
        frame.sun_exposure.rgb,
        frame.shade_unscaled.w,
        frame.ambient_fog.rgb,
        frame.ambient_direction.xyz,
        frame.ambient_direction.w,
        frame.shade.rgb,
        frame.ground.rgb,
        frame.specular.rgb,
        frame.specular_direction.xyz,
        frame.spec_sky.x,
    );
    let spec_dir = select(frame.light.xyz, frame.specular_direction.xyz, has_env);
    let spec_col = select(frame.sun_exposure.rgb, frame.specular.rgb, has_env);
    let spec_scalar = max(m.specular_exponent.x, max(m.specular_exponent.y, m.specular_exponent.z)) * spec_rgb.x;
    let bloom_rgb = global_lit_bloom(
        diffuse_color,
        n,
        eye,
        spec_scalar,
        clamped_exp,
        self_illum,
        bloom_mask,
        frame.ambient_unscaled.w,
        spec_dir,
        spec_col,
    );
    return TerrainPixel(vec4f(color, 1.0), slots[i.owner].outline, vec4f(bloom_rgb, 1.0));
}

@fragment fn terrain_fragment(i: TerrainInterpolants, @builtin(front_facing) front: bool) -> TerrainPixel {
    return shade_terrain(i, front);
}

@fragment fn terrain_reflect_fragment(i: TerrainInterpolants, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    return shade_terrain(i, front).color;
}
