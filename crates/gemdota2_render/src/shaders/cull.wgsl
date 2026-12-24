@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> buckets: array<GpuBucket>;
@group(0) @binding(3) var<storage, read_write> visible: array<vec2u>;
@group(0) @binding(4) var<storage, read_write> draws: array<GpuDraw>;

fn passes(slot: GpuSlot, bucket: GpuBucket) -> bool {
    if slot.live != 1u { return false; }
    // The planes past the first six are those of the sun. What one can see through casts no shadow.
    if bucket.plane_base != 0u && slot.tint.a < 1.0 { return false; }
    let center = origin(slot, frame.fraction) >> vec3u(16u);
    let delta = min(vec3u(abs(center - (frame.eye.xyz >> vec3u(16u)))), vec3u(32768u));
    let distance = dot(delta, delta);
    if distance < bucket.near_squared || distance >= bucket.far_squared { return false; }
    for (var i = 0u; i < 6u; i++) {
        let plane = frame.planes[bucket.plane_base + i];
        if dot(plane.xyz, center) + plane.w < -slot.start_pos.w * 16384 { return false; }
    }
    return true;
}

var<workgroup> scan: array<u32, 64>;
var<workgroup> count: u32;

// One group per primitive, one ordered stream of instance indices. Inactive
// lanes still reach every barrier. The indirect base instance is always zero.
@compute @workgroup_size(64)
fn cull(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_index) lane: u32) {
    let bucket = buckets[group.x];
    for (var base = 0u; base < bucket.count; base += 64u) {
        let index = bucket.first + base + lane;
        let keep = base + lane < bucket.count && passes(slots[index], bucket);
        scan[lane] = u32(keep);
        workgroupBarrier();
        if lane == 0u {
            for (var i = 0u; i < 64u; i++) {
                let flag = scan[i];
                scan[i] = count;
                count += flag;
            }
        }
        workgroupBarrier();
        if keep { visible[bucket.output + scan[lane]] = vec2u(index, bucket.material); }
        workgroupBarrier();
    }
    if lane == 0u { draws[group.x].instance_count = count; }
}
