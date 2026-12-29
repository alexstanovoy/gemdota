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

struct Face {
    position: vec3i,
    normal: vec3f,
}

// How far an expression moves a vertex from rest. The offsets of an instance follow the bones of
// its palette, two to a row. `at` is one more than the number of the half row.
fn face_offset(at: i32, palette: u32) -> Face {
    let half = u32(at - 1);
    let row = bones[palette + half / 2u];
    if (half & 1u) == 0u {
        return Face(row.x.xyz, vec3f(vec3i(row.x.w, row.y.xy)) / 65536.0);
    }
    return Face(vec3i(row.y.zw, row.z.x), vec3f(row.z.yzw) / 65536.0);
}

struct Skin {
    matrix: mat3x4f,
    exact: vec3i,
}

// Vertex and snapshot compute kernels consume the same packed pairs.
fn deform(p: vec3i, joints: vec4u, weights: vec4u, palette: u32, fixed: bool) -> Skin {
    var result: Skin;
    for (var j = 0u; j < 8u; j++) {
        let shift = (j & 1u) * 16u;
        let weight = (weights[j / 2u] >> shift) & 65535u;
        if weight == 0u { continue; }
        let joint = (joints[j / 2u] >> shift) & 65535u;
        let b = bones[palette + joint];
        let scale = f32(weight) / (65536.0 * 32768.0);
        result.matrix += mat3x4f(vec4f(b.x), vec4f(b.y), vec4f(b.z)) * scale;
        if fixed {
            result.exact += qmul(fixed_point(b, p), i32(weight) * 2);
        }
    }
    return result;
}
