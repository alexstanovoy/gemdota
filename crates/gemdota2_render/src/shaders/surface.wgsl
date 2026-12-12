@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> bones: array<GpuBone>;
@group(0) @binding(3) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(4) var repeat_sampler: sampler;
@group(1) @binding(0) var colors: texture_2d_array<f32>;
@group(1) @binding(1) var normals: texture_2d_array<f32>;
@group(1) @binding(2) var mask_one: texture_2d_array<f32>;
@group(1) @binding(3) var mask_two: texture_2d_array<f32>;
@group(2) @binding(0) var sight: texture_2d<f32>;
@group(2) @binding(1) var clamp_sampler: sampler;
@group(2) @binding(2) var shadow: texture_depth_2d;
@group(2) @binding(3) var compare: sampler_comparison;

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
}

struct Interpolants {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) tint: vec4f,
    @location(5) blend: vec4f,
    @location(6) @interpolate(flat) material: u32,
}

// Low 32 bits of floor(a*b/65536) using signed high and unsigned low halves.
fn qmul(a: vec3i, b: i32) -> vec3i {
    let low = a & vec3i(65535);
    let carry = (vec3u(low) * u32(b & 65535)) >> vec3u(16u);
    return (a >> vec3u(16u)) * b + low * (b >> 16u) + vec3i(carry);
}

fn fixed_point(b: GpuBone, p: vec3i) -> vec3i {
    return qmul(vec3i(b.x.x, b.y.x, b.z.x), p.x)
         + qmul(vec3i(b.x.y, b.y.y, b.z.y), p.y)
         + qmul(vec3i(b.x.z, b.y.z, b.z.z), p.z)
         + vec3i(b.x.w, b.y.w, b.z.w);
}

fn rotate(q: vec4f, p: vec3f) -> vec3f {
    return p + 2.0 * cross(q.xyz, cross(q.xyz, p) + q.w * p);
}

fn vertex(v: Vertex, projection: mat4x4f) -> Interpolants {
    let slot = slots[v.instance.x];
    let t = f32(frame.fraction) / 65536.0;
    let rotation = normalize(mix(slot.rotation_from, slot.rotation_to, t));
    let position = vec3f(v.position.xyz) / 65536.0;
    var local = position;
    var normal = v.normal.xyz;
    var tangent = v.tangent.xyz;
    if any(v.weights != vec4u(0u)) {
        var matrix: mat3x4f;
        var exact = vec3i(0);
        for (var j = 0u; j < 4u; j++) {
            if v.weights[j] == 0u { continue; }
            let b = bones[slot.palette + v.joints[j]];
            let weight = f32(v.weights[j]) / (65536.0 * 32768.0);
            matrix += mat3x4f(vec4f(b.x), vec4f(b.y), vec4f(b.z)) * weight;
            if fixed_skin {
                exact += qmul(fixed_point(b, v.position.xyz), i32(v.weights[j]) * 2);
            }
        }
        local = select(vec4f(position, 1.0) * matrix, vec3f(exact) / 65536.0, fixed_skin);
        normal = vec4f(normal, 0.0) * matrix;
        tangent = vec4f(tangent, 0.0) * matrix;
    }
    let scale = mix(slot.scale.x, slot.scale.y, t);
    let world = rotate(rotation, local * scale) + vec3f(origin(slot, frame.fraction)) / 65536.0;
    return Interpolants(projection * vec4f(world, 1.0), world, rotate(rotation, normal),
        vec4f(rotate(rotation, tangent), v.tangent.w), v.uv, slot.tint, v.blend, v.instance.y);
}

@vertex fn world_vertex(v: Vertex) -> Interpolants { return vertex(v, frame.camera); }
@vertex fn shadow_vertex(v: Vertex) -> Interpolants { return vertex(v, frame.light_camera); }

fn albedo(i: Interpolants, m: GpuMaterial) -> vec4f {
    let layer = m.layers.x;
    let du = dpdx(i.uv);
    let dv = dpdy(i.uv);
    let first = textureSample(colors, repeat_sampler, i.uv, layer);
    if m.flags.x != 3u { return first; }
    return first * i.blend.x
         + textureSampleGrad(colors, repeat_sampler, i.uv, layer + 1u, du, dv) * i.blend.y
         + textureSampleGrad(colors, repeat_sampler, i.uv, layer + 2u, du, dv) * i.blend.z
         + textureSampleGrad(colors, repeat_sampler, i.uv, layer + 3u, du, dv) * i.blend.w;
}

fn coverage(i: Interpolants, m: GpuMaterial) -> vec4f {
    let color = albedo(i, m);
    let alpha = color.a * i.tint.a * m.tint.a;
    return vec4f(color.rgb, alpha);
}

@fragment fn shadow_fragment(i: Interpolants) {
    let m = materials[i.material];
    if coverage(i, m).a < m.secondary_cutoff.w { discard; }
}

fn decode_normal(value: vec4f, packing: u32) -> vec3f {
    if packing == 1u { return value.xyz * 2.0 - 1.0; }
    if packing == 4u {
        let h = vec2f(value.r + value.g - 256.0 / 255.0, value.r - value.g);
        return vec3f(h, 1.0 - abs(h.x) - abs(h.y));
    }
    let xy = select(value.rg, value.ag, packing == 3u) * 2.0 - 1.0;
    return vec3f(xy, sqrt(max(1.0 - dot(xy, xy), 0.0)));
}

struct Surface {
    color: vec3f,
    normal: vec3f,
    specular: vec3f,
    exponent: f32,
    rim: vec3f,
    emission: vec3f,
}

fn evaluate(i: Interpolants, m: GpuMaterial, base: vec3f, front: bool) -> Surface {
    let du = dpdx(i.uv);
    let dv = dpdy(i.uv);
    var n = normalize(select(-i.normal, i.normal, front));
    if m.flags.y != 0u {
        let raw = textureSampleGrad(normals, repeat_sampler, i.uv, m.layers.y, du, dv);
        let t = normalize(i.tangent.xyz - n * dot(n, i.tangent.xyz));
        let b = cross(n, t) * i.tangent.w;
        n = normalize(mat3x3f(t, b, n) * decode_normal(raw, m.flags.y));
    }
    var a = vec4f(0.0);
    var b = vec4f(1.0);
    if m.flags.z != 0u { a = textureSampleGrad(mask_one, repeat_sampler, i.uv, m.layers.z, du, dv); }
    if m.flags.w != 0u { b = textureSampleGrad(mask_two, repeat_sampler, i.uv, m.layers.w, du, dv); }
    var tint = m.tint.rgb * i.tint.rgb;
    var specular = m.specular_exponent.rgb;
    var exponent = m.specular_exponent.w;
    var emission = m.emission.rgb;
    var rim = m.rim.rgb;
    if m.flags.x == 1u {
        let paint = base * tint;
        specular = mix(paint, specular, b.b) * b.r;
        exponent *= b.a;
        rim *= b.g;
        emission *= a.a;
        tint *= 1.0 - a.b;
    } else if m.flags.x == 2u {
        if m.flags.z != 0u { tint = mix(m.secondary_cutoff.rgb, tint, a.g); }
        specular *= b.r;
        emission *= b.g;
    }
    return Surface(base * tint, n, specular, max(1.0, exponent), rim, base * emission);
}

fn shadow_visibility(world: vec3f) -> f32 {
    let clip = frame.light_camera * vec4f(world, 1.0);
    let p = clip.xyz / clip.w;
    let uv = p.xy * vec2f(0.5, -0.5) + 0.5;
    let inside = all(uv >= vec2f(0.0)) && all(uv <= vec2f(1.0)) && p.z >= 0.0 && p.z <= 1.0;
    return select(1.0, textureSampleCompare(shadow, compare, uv, p.z), inside);
}

@fragment fn world_fragment(i: Interpolants, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    let m = materials[i.material];
    let base = coverage(i, m);
    let s = evaluate(i, m, base.rgb, front);
    let uv = (i.world.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw;
    let visibility = textureSample(sight, clamp_sampler, uv).r;
    let shadow_factor = shadow_visibility(i.world);
    var color = s.color;
    if m.flags.x != 0u {
        let eye = normalize(vec3f(frame.eye.xyz) - i.world);
        let light = frame.light.xyz;
        let diffuse = saturate(dot(s.normal, light));
        let spec = pow(saturate(dot(s.normal, normalize(light + eye))), s.exponent);
        let rim = 1.0 - saturate(dot(eye, s.normal));
        let direct = frame.sun_exposure.rgb * shadow_factor * diffuse;
        color = s.color * (frame.ambient_fog.rgb + direct) + direct * spec * s.specular
              + s.rim * rim * rim + s.emission;
    }
    if base.a < m.secondary_cutoff.w { discard; }
    return vec4f(color * mix(frame.ambient_fog.w, 1.0, visibility), base.a);
}
