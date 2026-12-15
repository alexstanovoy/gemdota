@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> bones: array<GpuBone>;
@group(0) @binding(3) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(4) var<storage, read> point_lights: array<GpuPointLight>;
@group(0) @binding(5) var repeat_sampler: sampler;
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

override fixed_skin: bool = false;

struct Vertex {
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

struct StaticVertexIn {
    @location(0) position: vec3f,
    @location(1) normal_oct: vec2f,
    @location(2) tangent_oct: vec2i,
    @location(3) uv: vec2f,
    @location(4) color: vec4f,
    @location(7) instance: vec2u,
}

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

fn terrain_vertex_common(v: Vertex, projection: mat4x4f) -> TerrainInterpolants {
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
    var normal = v.normal.xyz;
    var tangent = v.tangent.xyz;
    if any(v.weights != vec4u(0u)) {
        let pose = deform(v.position.xyz, v.joints, v.weights, slot.palette, fixed_skin);
        local = select(vec4f(position, 1.0) * pose.matrix, vec3f(pose.exact) / 65536.0, fixed_skin);
        normal = vec4f(normal, 0.0) * pose.matrix;
        tangent = vec4f(tangent, 0.0) * pose.matrix;
    }
    let scale = mix(slot.scale.x, slot.scale.y, t);
    let world = rotate(rotation, local * scale) + vec3f(origin(slot, frame.fraction)) / 65536.0;
    return TerrainInterpolants(
        projection * vec4f(world, 1.0),
        world,
        rotate(rotation, normal),
        vec4f(rotate(rotation, tangent), v.tangent.w),
        v.uv,
        slot.tint * v.paint,
        v.blend,
        v.instance.y,
        v.instance.x,
        v.softness,
    );
}

fn compact_vertex_common(
    position: vec3f,
    normal_oct: vec2f,
    tangent_oct: vec2i,
    uv: vec2f,
    color: vec4f,
    blend: vec4f,
    softness: vec4f,
    instance: vec2u,
    projection: mat4x4f,
) -> TerrainInterpolants {
    let slot = slots[instance.x];
    let t = f32(frame.fraction) / 65536.0;
    var rotation = normalize(mix(slot.rotation_from, slot.rotation_to, t));
    let yaw = facing(slot, frame.fraction);
    if yaw != 0 {
        let half_angle = f32(yaw) * (3.141592653589793 / 65536.0);
        let twist = rotation * cos(half_angle);
        rotation = twist + vec4f(-rotation.y, rotation.x, rotation.w, -rotation.z) * sin(half_angle);
    }
    let normal = decode_oct(normal_oct);
    let tangent = decode_tangent_oct(tangent_oct);
    let paint = vec4f(srgb_to_linear_rgb(color.rgb), color.a);
    let scale = mix(slot.scale.x, slot.scale.y, t);
    let world = rotate(rotation, position * scale) + vec3f(origin(slot, frame.fraction)) / 65536.0;
    return TerrainInterpolants(
        projection * vec4f(world, 1.0),
        world,
        rotate(rotation, normal),
        vec4f(rotate(rotation, tangent.xyz), tangent.w),
        uv,
        slot.tint * paint,
        blend,
        instance.y,
        instance.x,
        softness,
    );
}

@vertex fn terrain_vertex(v: Vertex) -> TerrainInterpolants {
    return terrain_vertex_common(v, frame.camera);
}
@vertex fn terrain_shadow_vertex(v: Vertex) -> TerrainInterpolants {
    return terrain_vertex_common(v, frame.light_camera);
}
@vertex fn terrain_static_vertex(v: StaticVertexIn) -> TerrainInterpolants {
    return compact_vertex_common(
        v.position, v.normal_oct, v.tangent_oct, v.uv, v.color,
        vec4f(1.0, 0.0, 0.0, 0.0), vec4f(0.5), v.instance, frame.camera,
    );
}
@vertex fn terrain_shadow_static_vertex(v: StaticVertexIn) -> TerrainInterpolants {
    return compact_vertex_common(
        v.position, v.normal_oct, v.tangent_oct, v.uv, v.color,
        vec4f(1.0, 0.0, 0.0, 0.0), vec4f(0.5), v.instance, frame.light_camera,
    );
}
@vertex fn terrain_terrain_vertex(v: TerrainVertexIn) -> TerrainInterpolants {
    return compact_vertex_common(
        v.position, v.normal_oct, v.tangent_oct, v.uv, v.color,
        v.blend, v.softness, v.instance, frame.camera,
    );
}
@vertex fn terrain_shadow_terrain_vertex(v: TerrainVertexIn) -> TerrainInterpolants {
    return compact_vertex_common(
        v.position, v.normal_oct, v.tangent_oct, v.uv, v.color,
        v.blend, v.softness, v.instance, frame.light_camera,
    );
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
    spec_illum: vec2f,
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
    var spec_illum = vec2f(0.0, 0.0);
    if sp_info.z > 0.5 {
        let sp = textureSampleGrad(
            spec_tex,
            repeat_sampler,
            p * sp_info.xy,
            m.terrain_spec_layers[k],
            u * sp_info.xy,
            v * sp_info.xy,
        );
        spec_illum = vec2f(sp.r, sp.b);
    }
    return LayerSample(decode_color(raw, primary.a > 0.0) * vec4f(tint, 1.0), n, spec_illum);
}

fn modulation(x: f32, mask: f32, softness: f32) -> f32 {
    let s = max(softness, 0.0001);
    return smoothstep(max(0.0, mask - s), min(1.0, mask + s), x);
}

fn terrain_shadow_visibility(world: vec3f) -> f32 {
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

struct TerrainPixel {
    @location(0) color: vec4f,
    @location(1) selection: vec4f,
}

fn shade_terrain(i: TerrainInterpolants, front: bool) -> TerrainPixel {
    let m = materials[i.material];
    let dx = dpdx(i.uv);
    let dy = dpdy(i.uv);
    var base_rgb: vec3f;
    var ts = vec3f(0.0, 0.0, 1.0);
    var spec_mask = 0.0;
    var self_illum = 0.0;
    if m.uv_transform[0].z > 0.0 {
        let a = terrain_sample(color0, normal0, spec0, i.uv, dx, dy, m, 0u);
        let b = terrain_sample(color1, normal1, spec1, i.uv, dx, dy, m, 1u);
        let c = terrain_sample(color2, normal2, spec2, i.uv, dx, dy, m, 2u);
        let d = terrain_sample(color3, normal3, spec3, i.uv, dx, dy, m, 3u);
        let y = modulation(i.blend.x, b.color.a, i.softness.x);
        let z = min(1.0 - y, modulation(i.blend.y, c.color.a, i.softness.y));
        let w = min(1.0 - y - z, modulation(i.blend.z, d.color.a, i.softness.z));
        let x = 1.0 - y - z - w;
        ts = a.normal * x + b.normal * y + c.normal * z + d.normal * w;
        base_rgb = a.color.rgb * x + b.color.rgb * y + c.color.rgb * z + d.color.rgb * w;
        spec_mask = a.spec_illum.x * x + b.spec_illum.x * y + c.spec_illum.x * z + d.spec_illum.x * w;
        self_illum = saturate(a.spec_illum.y * x + b.spec_illum.y * y + c.spec_illum.y * z + d.spec_illum.y * w);
    } else {
        let uv = fract(i.uv) * m.uv_main.xy;
        let du = dx * m.uv_main.xy;
        let dv = dy * m.uv_main.xy;
        let packed = m.lookups.z != 0u;
        let layer = m.layers.x;
        let blended = decode_color(textureSampleGrad(color0, repeat_sampler, uv, layer, du, dv), packed) * i.blend.x
            + decode_color(textureSampleGrad(color0, repeat_sampler, uv, layer + 1u, du, dv), packed) * i.blend.y
            + decode_color(textureSampleGrad(color0, repeat_sampler, uv, layer + 2u, du, dv), packed) * i.blend.z
            + decode_color(textureSampleGrad(color0, repeat_sampler, uv, layer + 3u, du, dv), packed) * i.blend.w;
        base_rgb = blended.rgb;
    }

    if frame.time.z > 0.5 && i.world.z < frame.time.y {
        discard;
    }

    var n = normalize(select(-i.normal, i.normal, front));
    let tangent = i.tangent.xyz - n * dot(n, i.tangent.xyz);
    if any(ts.xy != vec2f(0.0)) && dot(tangent, tangent) > 0.0 {
        let t = normalize(tangent);
        let b = cross(n, t) * i.tangent.w;
        n = normalize(t * ts.x - b * ts.y + n * ts.z);
    }
    let eye = normalize(vec3f(frame.eye.xyz) / 65536.0 - i.world);
    let shadow_factor = terrain_shadow_visibility(i.world);
    let diffuse_color = base_rgb * (m.tint.rgb * i.tint.rgb);
    let nl = saturate(dot(n, frame.light.xyz));
    let reach = shadow_factor * nl;
    let direct = frame.sun_exposure.rgb * reach;
    var indirect = frame.ambient_fog.rgb;
    var spec_dir = frame.light.xyz;
    var spec_light = direct;
    if frame.shade.w > 0.0 {
        let hemisphere = mix(frame.ground.rgb, frame.shade.rgb, n.z * 0.5 + 0.5);
        let amb_shadow = mix(1.0, shadow_factor, frame.ambient_direction.w);
        let sky = frame.ambient_fog.rgb * saturate(dot(n, frame.ambient_direction.xyz)) * amb_shadow;
        indirect = sky + hemisphere * (1.0 - reach);
        spec_dir = frame.specular_direction.xyz;
        spec_light = frame.specular.rgb * shadow_factor;
    }
    var local_light = vec3f(0.0);
    let light_count = min(frame.counts.x, 64u);
    for (var li = 0u; li < light_count; li++) {
        local_light += point_light_irradiance(i.world, n, point_lights[li]);
    }
    let spec_exp = select(
        m.specular_exponent.w,
        select(32.0, frame.specular.w, frame.shade.w > 0.0),
        m.specular_exponent.w <= 0.0,
    );
    let r_dot_l = saturate(dot(spec_dir, reflect(-eye, n)));
    let spec_lobe = select(0.0, pow(max(r_dot_l, 1e-6), max(1.0, spec_exp)), r_dot_l > 0.0);
    let specular = m.specular_exponent.rgb * spec_mask;
    let lit = diffuse_color * (indirect * m.factors.y + direct + local_light) + spec_light * spec_lobe * specular;
    let color = mix(lit, diffuse_color, self_illum);
    return TerrainPixel(vec4f(color, 1.0), slots[i.owner].outline);
}

@fragment fn terrain_fragment(i: TerrainInterpolants, @builtin(front_facing) front: bool) -> TerrainPixel {
    return shade_terrain(i, front);
}

@fragment fn terrain_reflect_fragment(i: TerrainInterpolants, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    return shade_terrain(i, front).color;
}
