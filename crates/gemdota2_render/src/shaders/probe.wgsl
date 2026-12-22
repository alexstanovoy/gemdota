@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> bones: array<GpuBone>;
@group(0) @binding(3) var<storage, read> vertices: array<GpuVertex>;
@group(0) @binding(4) var<uniform> request: vec4u;
@group(0) @binding(5) var<storage, read_write> points: array<vec4i>;

@compute @workgroup_size(64)
fn probe(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= request.z { return; }
    let slot = slots[request.x];
    let v = vertices[request.y + id.x];
    if id.x == 0u { points[0] = vec4i(origin(slot, frame.fraction), facing(slot, frame.fraction)); }
    var p = v.position.xyz;
    if v.position.w != 0 {
        p += face_offset(v.position.w, slot.palette).position;
    }
    if any(v.weights != vec4u(0)) {
        p = deform(p, v.joints, v.weights, slot.palette, true).exact;
    }
    points[id.x + 1u] = vec4i(p, 0);
}
