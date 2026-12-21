// Copy animated parent bone matrices into bone-merged wearable palette slots
// using pure integer Q16.16 arithmetic (zero float drift, 100% deterministic).
// When a wearable's bind pose differs from its parent skeleton (e.g. weapons
// authored in hero-hand space against an origin parent bone), apply the static
// Q16.16 compensation `D = M_parent_bind[p] * M_wearable_inv_bind[w]` so
// `W = P * D = M_parent_anim_world[p] * M_wearable_inv_bind[w]`.
@group(0) @binding(0) var<storage, read> links: array<GpuWearableLink>;
@group(0) @binding(1) var<storage, read_write> palette: array<GpuBone>;

fn qmul_i(a: i32, b: i32) -> i32 {
    let low = a & 65535;
    let carry = (u32(low) * u32(b & 65535)) >> 16u;
    return (a >> 16u) * b + low * (b >> 16u) + i32(carry);
}

fn compose_row(p: vec4i, dx: vec4i, dy: vec4i, dz: vec4i) -> vec4i {
    let c0 = qmul_i(p.x, dx.x) + qmul_i(p.y, dy.x) + qmul_i(p.z, dz.x);
    let c1 = qmul_i(p.x, dx.y) + qmul_i(p.y, dy.y) + qmul_i(p.z, dz.y);
    let c2 = qmul_i(p.x, dx.z) + qmul_i(p.y, dy.z) + qmul_i(p.z, dz.z);
    let c3 = qmul_i(p.x, dx.w) + qmul_i(p.y, dy.w) + qmul_i(p.z, dz.w) + p.w;
    return vec4i(c0, c1, c2, c3);
}

@compute @workgroup_size(64)
fn merge_wearables(@builtin(global_invocation_id) gid: vec3u) {
    let idx = gid.x;
    if idx >= arrayLength(&links) {
        return;
    }
    let link = links[idx];
    let dst = link.header.x;
    let src = link.header.y;
    if src == 0xffffffffu {
        palette[dst] = GpuBone(
            vec4i(65536, 0, 0, 0),
            vec4i(0, 65536, 0, 0),
            vec4i(0, 0, 65536, 0),
        );
    } else if link.header.z == 0u {
        palette[dst] = palette[src];
    } else {
        let parent = palette[src];
        palette[dst] = GpuBone(
            compose_row(parent.x, link.delta_x, link.delta_y, link.delta_z),
            compose_row(parent.y, link.delta_x, link.delta_y, link.delta_z),
            compose_row(parent.z, link.delta_x, link.delta_y, link.delta_z),
        );
    }
}
