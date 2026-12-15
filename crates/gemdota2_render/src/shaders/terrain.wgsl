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
}

fn terrain_vertex_common(v: TerrainVertexIn, projection: mat4x4f) -> TerrainInterpolants {
    let slot = slots[v.instance.x];
    let rotation = slot_rotation(slot, frame.fraction);
    let normal = decode_oct(v.normal_oct);
    let tangent = decode_tangent_oct(v.tangent_oct);
    let paint = vec4f(srgb_to_linear_rgb(v.color.rgb), v.color.a);
    let world = slot_world_pos(slot, frame.fraction, rotation, v.position);
    return TerrainInterpolants(
        projection * vec4f(world, 1.0),
        world,
        rotate(rotation, normal),
        vec4f(rotate(rotation, tangent.xyz), tangent.w),
        v.uv,
        slot.tint * paint,
        v.blend,
        v.instance.y,
        v.instance.x,
        v.softness,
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
    let worldspace = (m.extra_flags.x & 1u) != 0u;
    let base_uv = select(uv - 0.5, uv, worldspace);
    let center = select(0.5, 0.0, worldspace);
    let p = fract(basis * base_uv + center + movement.xy + movement.zw * frame.time.x);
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
    let s = max(softness, 0.0001);
    return smoothstep(max(0.0, mask - s), min(1.0, mask + s), x);
}

struct TerrainPixel {
    @location(0) color: vec4f,
    @location(1) selection: vec4f,
    @location(2) bloom: vec4f,
}

fn shade_terrain(i: TerrainInterpolants, front: bool) -> TerrainPixel {
    let m = materials[i.material];
    let dx = dpdx(i.uv);
    let dy = dpdy(i.uv);
    let a = terrain_sample(color0, normal0, spec0, i.uv, dx, dy, m, 0u);
    let b = terrain_sample(color1, normal1, spec1, i.uv, dx, dy, m, 1u);
    let c = terrain_sample(color2, normal2, spec2, i.uv, dx, dy, m, 2u);
    let d = terrain_sample(color3, normal3, spec3, i.uv, dx, dy, m, 3u);
    let y = modulation(i.blend.x, b.color.a, i.softness.x);
    let z = min(1.0 - y, modulation(i.blend.y, c.color.a, i.softness.y));
    let w = min(1.0 - y - z, modulation(i.blend.z, d.color.a, i.softness.z));
    let x = 1.0 - y - z - w;
    let ts = a.normal * x + b.normal * y + c.normal * z + d.normal * w;
    let base_rgb = a.color.rgb * x + b.color.rgb * y + c.color.rgb * z + d.color.rgb * w;
    let spec_rgb = a.spec_channels * x + b.spec_channels * y + c.spec_channels * z + d.spec_channels * w;

    if frame.time.z > 0.5 && i.world.z < frame.time.y {
        discard;
    }

    var n = normalize(select(-i.normal, i.normal, front));
    let tangent = i.tangent.xyz - n * dot(n, i.tangent.xyz);
    if any(ts.xy != vec2f(0.0)) && dot(tangent, tangent) > 0.0 {
        let t = normalize(tangent);
        let bitangent = cross(n, t) * i.tangent.w;
        n = normalize(t * ts.x - bitangent * ts.y + n * ts.z);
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
