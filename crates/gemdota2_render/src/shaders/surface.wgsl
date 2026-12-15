@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> bones: array<GpuBone>;
@group(0) @binding(3) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(4) var<storage, read> point_lights: array<GpuPointLight>;
@group(0) @binding(5) var repeat_sampler: sampler;
@group(1) @binding(0) var colors: texture_2d_array<f32>;
@group(1) @binding(1) var normals: texture_2d_array<f32>;
@group(1) @binding(2) var mask_one: texture_2d_array<f32>;
@group(1) @binding(3) var mask_two: texture_2d_array<f32>;
@group(1) @binding(4) var fresnel_warp: texture_2d_array<f32>;
@group(1) @binding(5) var diffuse_warp: texture_2d_array<f32>;
@group(1) @binding(6) var detail_tex: texture_2d_array<f32>;
@group(1) @binding(7) var cube_ext: texture_cube<f32>;
@group(1) @binding(8) var cube_int: texture_cube<f32>;
@group(2) @binding(0) var sight: texture_2d<f32>;
@group(2) @binding(1) var clamp_sampler: sampler;
@group(2) @binding(2) var shadow: texture_depth_2d;
@group(2) @binding(3) var compare: sampler_comparison;
@group(2) @binding(4) var clouds: texture_2d_array<f32>;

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

struct Interpolants {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) tint: vec4f,
    @location(5) @interpolate(flat) material: u32,
    @location(6) @interpolate(flat) owner: u32,
}

fn vertex(v: Vertex, projection: mat4x4f) -> Interpolants {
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
    return Interpolants(
        projection * vec4f(world, 1.0),
        world,
        rotate(rotation, normal),
        vec4f(rotate(rotation, tangent), v.tangent.w),
        v.uv,
        slot.tint * v.paint,
        v.instance.y,
        v.instance.x,
    );
}

@vertex fn world_vertex(v: Vertex) -> Interpolants { return vertex(v, frame.camera); }
@vertex fn shadow_vertex(v: Vertex) -> Interpolants { return vertex(v, frame.light_camera); }

struct StaticVertexIn {
    @location(0) position: vec3f,
    @location(1) normal_oct: vec2f,
    @location(2) tangent_oct: vec2i,
    @location(3) uv: vec2f,
    @location(4) color: vec4f,
    @location(7) instance: vec2u,
}

fn static_vertex_common(v: StaticVertexIn, projection: mat4x4f) -> Interpolants {
    let slot = slots[v.instance.x];
    let t = f32(frame.fraction) / 65536.0;
    var rotation = normalize(mix(slot.rotation_from, slot.rotation_to, t));
    let yaw = facing(slot, frame.fraction);
    if yaw != 0 {
        let half_angle = f32(yaw) * (3.141592653589793 / 65536.0);
        let twist = rotation * cos(half_angle);
        rotation = twist + vec4f(-rotation.y, rotation.x, rotation.w, -rotation.z) * sin(half_angle);
    }
    let normal = decode_oct(v.normal_oct);
    let tangent = decode_tangent_oct(v.tangent_oct);
    let paint = vec4f(srgb_to_linear_rgb(v.color.rgb), v.color.a);
    let scale = mix(slot.scale.x, slot.scale.y, t);
    let world = rotate(rotation, v.position * scale) + vec3f(origin(slot, frame.fraction)) / 65536.0;
    return Interpolants(
        projection * vec4f(world, 1.0),
        world,
        rotate(rotation, normal),
        vec4f(rotate(rotation, tangent.xyz), tangent.w),
        v.uv,
        slot.tint * paint,
        v.instance.y,
        v.instance.x,
    );
}

@vertex fn world_static_vertex(v: StaticVertexIn) -> Interpolants {
    return static_vertex_common(v, frame.camera);
}
@vertex fn shadow_static_vertex(v: StaticVertexIn) -> Interpolants {
    return static_vertex_common(v, frame.light_camera);
}

fn albedo(i: Interpolants, m: GpuMaterial) -> vec4f {
    let layer = m.layers.x;
    let dx = dpdx(i.uv);
    let dy = dpdy(i.uv);
    let du = dx * m.uv_main.xy;
    let dv = dy * m.uv_main.xy;
    let packed = m.lookups.z != 0u;
    var sample_uv = i.uv;
    var scroll_alpha = 1.0;
    if (m.flags.x == 0u || m.flags.x == 2u) && m.hero.z != 0.0 {
        var scroll_speed = 1.0;
        if m.lookups.x != 0xffffffffu {
            let s = textureSampleGrad(
                fresnel_warp,
                repeat_sampler,
                fract(i.uv) * m.uv_warps.xy,
                m.lookups.x,
                dx * m.uv_warps.xy,
                dy * m.uv_warps.xy,
            );
            scroll_speed = s.g;
            scroll_alpha = s.a;
        }
        sample_uv = i.uv + m.hero.xy * scroll_speed * frame.time.x;
    }
    let uv = fract(sample_uv) * m.uv_main.xy;
    let first = decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer, du, dv), packed);
    return vec4f(first.rgb, first.a * scroll_alpha);
}

fn coverage(i: Interpolants, m: GpuMaterial) -> vec4f {
    let color = albedo(i, m);
    let alpha = color.a * i.tint.a * m.tint.a;
    return vec4f(color.rgb, alpha);
}

@fragment fn shadow_fragment(i: Interpolants) {
    let m = materials[i.material];
    let slot = slots[i.owner];
    let du = dpdx(i.uv) * m.uv_main.xy;
    let dv = dpdy(i.uv) * m.uv_main.xy;
    if m.secondary_cutoff.w > 0.0 {
        let raw = textureSampleGrad(colors, repeat_sampler, fract(i.uv) * m.uv_main.xy, m.layers.x, du, dv);
        if decode_color(raw, m.lookups.z != 0u).a * i.tint.a * m.tint.a < m.secondary_cutoff.w { discard; }
    }
    if slot.response.x == 1.0 && slot.status.a == 1.0 { discard; }
}

struct Surface {
    color: vec3f,
    normal: vec3f,
    specular: vec3f,
    exponent: f32,
    rim: vec3f,
    emission: vec3f,
    self_illum: f32,
    diffuse: vec3f,
    env_spec: vec3f,
}

fn evaluate(i: Interpolants, m: GpuMaterial, base: vec4f, front: bool, eye: vec3f, reach: f32) -> Surface {
    let du = dpdx(i.uv);
    let dv = dpdy(i.uv);
    var n = normalize(select(-i.normal, i.normal, front));
    var ts = vec3f(0.0, 0.0, 1.0);
    if m.flags.y != 0u {
        let raw = textureSampleGrad(normals, repeat_sampler, fract(i.uv) * m.uv_main.zw, m.layers.y, du * m.uv_main.zw, dv * m.uv_main.zw);
        ts = decode_normal(raw, m.flags.y);
        let bump = m.detail_tint_bump.w;
        if bump != 1.0 {
            ts = normalize(vec3f(ts.xy * bump, max(ts.z, 1e-4)));
        }
    }
    let tangent = i.tangent.xyz - n * dot(n, i.tangent.xyz);
    if any(ts.xy != vec2f(0.0)) && dot(tangent, tangent) > 0.0 {
        let t = normalize(tangent);
        let b = cross(n, t) * i.tangent.w;
        n = normalize(t * ts.x - b * ts.y + n * ts.z);
    }
    var a = vec4f(0.0);
    var b = vec4f(1.0);
    if m.flags.z != 0u && m.flags.x <= 2u {
        a = textureSampleGrad(mask_one, repeat_sampler, fract(i.uv) * m.uv_masks.xy, m.layers.z, du * m.uv_masks.xy, dv * m.uv_masks.xy);
    }
    if m.flags.w != 0u {
        b = textureSampleGrad(mask_two, repeat_sampler, fract(i.uv) * m.uv_masks.zw, m.layers.w, du * m.uv_masks.zw, dv * m.uv_masks.zw);
    }
    var base_rgb = base.rgb;
    var tint = m.tint.rgb * i.tint.rgb;
    var specular = m.specular_exponent.rgb;
    var exponent = m.specular_exponent.w;
    var emission = vec3f(0.0);
    var self_illum = 0.0;
    var rim = m.rim.rgb;
    var env_spec = vec3f(0.0);
    let nl = dot(n, frame.light.xyz);
    var diffuse = vec3f(select(saturate(nl), nl * 0.5 + 0.5, m.flags.x == 1u));
    if m.flags.x == 1u {
        if (m.extra_flags.x & 4u) != 0u && m.detail_params.x > 0.0 {
            let rot = m.detail_uv.z;
            let sr = sin(rot);
            let cr = cos(rot);
            let rmat = mat2x2f(vec2f(cr, sr), vec2f(-sr, cr));
            let d_uv = fract(rmat * (i.uv * m.detail_params.zw) + m.detail_uv.xy) * m.uv_detail.xy;
            let d_du = (rmat * (du * m.detail_params.zw)) * m.uv_detail.xy;
            let d_dv = (rmat * (dv * m.detail_params.zw)) * m.uv_detail.xy;
            let d_col = textureSampleGrad(detail_tex, repeat_sampler, d_uv, m.extra_flags.y, d_du, d_dv).rgb * m.detail_tint_bump.rgb;
            let dw = saturate(max(a.r, m.detail_params.y) * m.detail_params.x);
            let mode = u32(m.detail_uv.w + 0.5);
            if mode == 2u {
                base_rgb = base_rgb + d_col * dw;
            } else if mode == 3u {
                base_rgb = mix(base_rgb, d_col, dw);
            } else if mode == 4u {
                base_rgb = mix(base_rgb, base_rgb * d_col, dw);
            } else {
                base_rgb = mix(base_rgb, base_rgb * d_col * 2.0, dw);
            }
        }
        let paint = base_rgb * tint;
        let metal = max(a.b, m.floors.x);
        let nv = saturate(dot(n, eye));
        var fresnel = vec3f(1.0 - nv, 1.0, 1.0);
        if m.lookups.x != 0xffffffffu {
            fresnel = textureSampleLevel(fresnel_warp, clamp_sampler, vec2f(nv, 0.5) * m.uv_warps.xy, m.lookups.x, 0.0).rgb;
        }
        if m.lookups.y != 0xffffffffu {
            let row = select(0.5, select(0.25, 0.75, a.g >= 0.5), m.hero.z != 0.0);
            let incidence = select(nl * reach, nl, m.hero.w != 0.0);
            let lookup = vec2f(saturate(incidence * 0.5 + 0.5), row);
            let warp = textureSampleLevel(diffuse_warp, clamp_sampler, lookup * m.uv_warps.zw, m.lookups.y, 0.0).rgb;
            diffuse = mix(diffuse, warp, select(max(a.g, m.factors.x), 1.0, m.hero.z != 0.0));
        }
        let spec_tint = mix(paint, specular, b.b);
        specular = spec_tint * m.hero.x * max(b.r, m.floors.z) * max(fresnel.b, metal);
        exponent *= max(b.a, m.floors.w);
        if frame.shade.w > 0.0 && any(frame.ambient_unscaled.rgb > vec3f(0.0)) {
            rim *= frame.ambient_unscaled.rgb;
        }
        rim *= max(b.g, m.hero.y) * max(0.0, n.z) * fresnel.r * (1.0 - metal);
        if (m.extra_flags.x & 8u) != 0u && m.env_params.x > 0.0 {
            let env_mask = max(select(b.r, metal, m.env_params.z > 0.5), m.env_params.y);
            env_spec = spec_tint * (m.env_params.x * env_mask * max(fresnel.b, metal));
        }
        self_illum = saturate(max(a.a, m.floors.y));
        emission = select(paint, paint * m.emission.rgb, any(m.emission.rgb > vec3f(0.0)));
        tint *= 1.0 - metal;
    } else if m.flags.x == 2u {
        if m.flags.z != 0u { tint = mix(m.secondary_cutoff.rgb, tint, a.g); }
        specular *= b.r;
        if (m.extra_flags.x & 2u) != 0u { specular *= base.a; }
        if exponent <= 0.0 {
            exponent = select(32.0, frame.specular.w, frame.shade.w > 0.0);
        }
        if m.flags.w != 0u {
            self_illum = saturate(b.b);
            emission = base_rgb * tint;
        }
    } else if m.flags.x == 5u {
        if exponent <= 0.0 {
            exponent = select(32.0, frame.specular.w, frame.shade.w > 0.0);
        }
    }
    return Surface(base_rgb * tint, n, specular, max(1.0, exponent), rim, emission, self_illum, diffuse, env_spec);
}

fn shadow_visibility(world: vec3f) -> f32 {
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

struct Pixel {
    @location(0) color: vec4f,
    @location(1) selection: vec4f,
}

fn finish(slot: GpuSlot, color: vec4f, n: vec3f, eye: vec3f, light: vec3f) -> vec4f {
    let mode = u32(slot.response.x);
    if mode == 0u || slot.status.w == 0.0 { return color; }
    let gray = dot(color.rgb, vec3f(0.2126, 0.7152, 0.0722));
    let rim = pow(max(1.0 - saturate(dot(n, eye)), 1e-6), max(1.0, slot.response.w)) * slot.response.z;
    let tint = slot.status.rgb;
    var rgb = color.rgb;
    var opacity = 1.0;
    switch mode {
        case 1u: { rgb = gray * tint + rim * tint; opacity = slot.response.y; }
        case 2u: { rgb = (color.rgb + rim) * tint; opacity = slot.response.y; }
        case 3u: { rgb = gray * tint; }
        case 4u: {
            let ndoth = saturate(dot(n, normalize(light + eye)));
            let spec = select(0.0, pow(max(ndoth, 1e-6), max(1.0, slot.response.w)), ndoth > 0.0);
            rgb = (color.rgb + rim) * tint + vec3f(spec * slot.response.z);
        }
        default: {}
    }
    return mix(color, vec4f(rgb, color.a * opacity), slot.status.a);
}

fn shade_surface(i: Interpolants, front: bool) -> Pixel {
    let m = materials[i.material];
    let base = coverage(i, m);
    let eye = normalize(vec3f(frame.eye.xyz) / 65536.0 - i.world);

    let uv = (i.world.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw;
    let visibility = fow_visibility(uv);
    let shadow_factor = shadow_visibility(i.world);
    let s = evaluate(i, m, base, front, eye, shadow_factor);
    var color = s.color;
    var local_light = vec3f(0.0);
    if m.flags.x != 0u {
        let light_count = min(frame.counts.x, 64u);
        for (var li = 0u; li < light_count; li++) {
            local_light += point_light_irradiance(i.world, s.normal, point_lights[li]);
        }
    }
    if m.flags.x == 1u {
        let reach = shadow_factor * s.diffuse;
        let direct = frame.sun_exposure.rgb * reach;
        var indirect = frame.ambient_fog.rgb;
        if frame.shade.w > 0.0 {
            let amb_shadow = mix(1.0, shadow_factor, frame.ambient_direction.w);
            indirect = frame.ambient_fog.rgb * saturate(dot(s.normal, frame.ambient_direction.xyz)) * amb_shadow;
        }
        let nl = saturate(dot(s.normal, frame.light.xyz));
        let r_dot_l = saturate(dot(frame.light.xyz, reflect(-eye, s.normal)));
        let spec = nl * pow(max(0.001, r_dot_l), s.exponent);
        let spec_light = frame.sun_exposure.rgb * shadow_factor;
        var env_add = vec3f(0.0);
        if any(s.env_spec > vec3f(0.0)) {
            let env_col = textureSampleLevel(cube_ext, clamp_sampler, reflect(-eye, s.normal), 0.0).rgb;
            env_add = env_col * s.env_spec;
        }
        let lit = s.color * (indirect * m.factors.y + direct + local_light)
            + spec_light * spec * s.specular
            + env_add
            + s.rim;
        color = mix(lit, s.emission, s.self_illum);
    } else if m.flags.x == 5u {
        let reach = shadow_factor * s.diffuse;
        let direct = frame.sun_exposure.rgb * reach;
        var indirect = frame.ambient_fog.rgb;
        var spec_dir = frame.light.xyz;
        var spec_light = direct;
        if frame.shade.w > 0.0 {
            let hemisphere = mix(frame.ground.rgb, frame.shade.rgb, s.normal.z * 0.5 + 0.5);
            let amb_shadow = mix(1.0, shadow_factor, frame.ambient_direction.w);
            let sky = frame.ambient_fog.rgb * saturate(dot(s.normal, frame.ambient_direction.xyz)) * amb_shadow;
            indirect = sky + hemisphere * (1.0 - reach);
            spec_dir = frame.specular_direction.xyz;
            spec_light = frame.specular.rgb * shadow_factor;
        }
        let r_vec = reflect(-eye, s.normal);
        let r_dot_l = saturate(dot(spec_dir, r_vec));
        let spec = select(0.0, pow(max(r_dot_l, 1e-6), s.exponent), r_dot_l > 0.0);
        let nv = saturate(dot(s.normal, eye));
        let fres = saturate(
            m.env_params.w + (1.0 - m.env_params.w) * pow(max(1.0 - nv, 1e-6), max(m.env_params.z, 0.1)),
        );
        let ext_col = select(
            vec3f(0.0),
            textureSampleLevel(cube_ext, clamp_sampler, r_vec, 0.0).rgb * m.env_params.x,
            (m.extra_flags.x & 8u) != 0u,
        );
        let int_dir = normalize(-eye - s.normal * 0.25);
        let int_col = select(
            ext_col,
            textureSampleLevel(cube_int, clamp_sampler, int_dir, 0.0).rgb * m.env_params.y,
            (m.extra_flags.x & 16u) != 0u,
        );
        let crystal_env = mix(int_col * saturate(1.0 - m.tint.a * 0.5), ext_col, fres);
        color = s.color * (indirect * m.factors.y + direct + local_light + crystal_env)
            + spec_light * spec * s.specular;
    } else if m.flags.x != 0u {
        let reach = shadow_factor * s.diffuse;
        let direct = frame.sun_exposure.rgb * reach;
        var indirect = frame.ambient_fog.rgb;
        var spec_dir = frame.light.xyz;
        var spec_light = direct;
        if frame.shade.w > 0.0 {
            let hemisphere = mix(frame.ground.rgb, frame.shade.rgb, s.normal.z * 0.5 + 0.5);
            let amb_shadow = mix(1.0, shadow_factor, frame.ambient_direction.w);
            let sky = frame.ambient_fog.rgb * saturate(dot(s.normal, frame.ambient_direction.xyz)) * amb_shadow;
            indirect = sky + hemisphere * (1.0 - reach);
            spec_dir = frame.specular_direction.xyz;
            spec_light = frame.specular.rgb * shadow_factor;
        }
        let r_dot_l = saturate(dot(spec_dir, reflect(-eye, s.normal)));
        let spec = select(0.0, pow(max(r_dot_l, 1e-6), s.exponent), r_dot_l > 0.0);
        let lit = s.color * (indirect * m.factors.y + direct + local_light)
            + spec_light * spec * s.specular
            + s.rim;
        color = mix(lit, s.emission, s.self_illum);
    }
    if frame.time.z > 0.5 && i.world.z < frame.time.y { discard; }
    if base.a < m.secondary_cutoff.w { discard; }
    let is_opaque = m.lookups.w == 1u;
    let is_additive = m.lookups.w == 2u;
    var alpha = select(base.a, 1.0, is_opaque);
    if (m.flags.x == 0u || m.flags.x == 2u) && !is_opaque && m.hero.w > 0.0 {
        alpha *= pow(max(abs(dot(s.normal, eye)), 1e-6), m.hero.w);
    }
    let owner = slots[i.owner];
    let pixel = finish(owner, vec4f(color, alpha), s.normal, eye, frame.light.xyz);
    if pixel.a <= 0.0 { discard; }
    if is_opaque {
        return Pixel(pixel, owner.outline);
    }
    let cam_eye = vec3f(frame.eye.xyz) / 65536.0;
    var fog_f = 0.0;
    if frame.shade.w > 0.0 {
        fog_f = distance_fog_factor(
            cam_eye,
            i.world,
            frame.fog.w,
            frame.veil.w,
            frame.ground.w,
            frame.specular_direction.w,
            frame.sky.w,
        );
    }
    if is_additive {
        let lit = pixel.rgb * visibility * (1.0 - fog_f);
        return Pixel(vec4f(lit, pixel.a), owner.outline);
    }
    var lit = pixel.rgb;
    if visibility < 1.0 {
        let lum = dot(pixel.rgb, vec3f(0.3, 0.59, 0.11));
        let fow_scale = frame.ambient_fog.w;
        let fow_darkness = select(1.0, 1.0 / max(fow_scale, 1e-4), fow_scale > 0.0);
        let fow_luma = max(pow(max(lum, 1e-6), fow_darkness), 0.5);
        let fogged = pixel.rgb * fow_scale + frame.veil.rgb * fow_luma;
        lit = mix(fogged, pixel.rgb, visibility);
    }
    if frame.shade.w > 0.0 {
        lit = mix(lit, frame.fog.rgb, fog_f);
    }
    return Pixel(vec4f(lit, pixel.a), owner.outline);
}

@fragment fn world_fragment(i: Interpolants, @builtin(front_facing) front: bool) -> Pixel {
    return shade_surface(i, front);
}

@fragment fn reflect_fragment(i: Interpolants, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    return shade_surface(i, front).color;
}
