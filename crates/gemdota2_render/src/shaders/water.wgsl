@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(3) var repeat_sampler: sampler;
@group(0) @binding(4) var<storage, read> point_lights: array<GpuPointLight>;
@group(1) @binding(0) var flow_tex: texture_2d_array<f32>;
@group(1) @binding(1) var normals: texture_2d_array<f32>;
@group(1) @binding(2) var noise_tex: texture_2d_array<f32>;
@group(2) @binding(0) var background: texture_2d<f32>;
@group(2) @binding(1) var bed: texture_depth_2d;
@group(2) @binding(2) var reflection_map: texture_2d<f32>;
@group(2) @binding(3) var clamp_sampler: sampler;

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
    @location(3) normal: vec3f,
}

@vertex fn water_static_vertex(v: WaterStaticVertex) -> WaterInterpolants {
    let slot = slots[v.instance.x];
    let rotation = slot_rotation(slot, frame.fraction);
    let world = slot_world_pos(slot, frame.fraction, rotation, v.position);
    return WaterInterpolants(
        frame.camera * vec4f(world, 1.0),
        world,
        v.instance.y,
        v.instance.x,
        rotate(rotation, decode_oct(v.normal_oct)),
    );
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
    let xy = slope * (dot(flow, flow) + 0.1) * m.water[0].w;
    return normalize(vec3f(xy, sqrt(max(0.0, 1.0 - dot(xy, xy)))));
}

struct WaterPixel {
    @location(0) color: vec4f,
    @location(1) selection: vec4f,
    @location(2) bloom: vec4f,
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
    // Dota 2 build 7029 water_dota distortion: refract = st - bend * k, reflect = st + bend * k.
    let refract_uv = clamp(st - bend * refraction.a, vec2f(0.0), vec2f(1.0));
    let pixel = vec2i(clamp(refract_uv * frame.viewport, vec2f(0.0), frame.viewport - 1.0));
    let uv = select(st, refract_uv, textureLoad(bed, pixel, 0) >= i.clip.z);
    let src = textureSampleLevel(background, clamp_sampler, uv, 0.0).rgb;
    let bottom = src * mix(vec3f(1.0), refraction.rgb, saturate(depth * 3.5));
    let shaded = m.water[7].w > 0.0 && frame.shade.w > 0.0;
    let fog_light = select(vec3f(1.0), mix(frame.sun_exposure.rgb, frame.shade_unscaled.rgb, m.water[5].w), shaded);
    let body = mix(bottom, m.water[4].rgb * fog_light, depth);

    let refl_uv = clamp(st + bend * reflection.a, vec2f(0.0), vec2f(1.0));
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

    let glint_dot = saturate(dot(m.water[6].xyz, reflect(v, n)));
    let glint = select(0.0, pow(max(glint_dot, 1e-6), m.water[6].w), glint_dot > 0.0);
    let glint_base = reflection.rgb * select(vec3f(1.0), frame.specular.rgb, shaded);
    let indep = select(1.0, saturate(frame.spec_sky.x), shaded);
    let glint_col = mix(glint_base * frame.sun_exposure.rgb, glint_base, indep);
    let color = clamp(combined + glint_col * glint, vec3f(0.0), vec3f(1.0));
    // Dota 2 build 7029 lights the water as a surface of this colour, without its ripples.
    var local_light = vec3f(0.0);
    let light_count = min(frame.counts.x, 64u);
    for (var li = 0u; li < light_count; li++) {
        local_light += point_light_irradiance(i.world, normalize(i.normal), point_lights[li]);
    }
    return WaterPixel(vec4f(color * (1.0 + local_light), UPRIGHT_ALPHA), slots[i.owner].outline, vec4f(0.0));
}
