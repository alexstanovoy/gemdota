// Copy animated parent bone matrices into bone-merged wearable palette slots
// using pure integer Q16.16 copies (zero float arithmetic, 100% deterministic).
@group(0) @binding(0) var<storage, read> links: array<vec2u>;
@group(0) @binding(1) var<storage, read_write> palette: array<GpuBone>;

@compute @workgroup_size(64)
fn merge_wearables(@builtin(global_invocation_id) gid: vec3u) {
    let idx = gid.x;
    if idx >= arrayLength(&links) {
        return;
    }
    let link = links[idx];
    if link.y == 0xffffffffu {
        palette[link.x] = GpuBone(
            vec4i(65536, 0, 0, 0),
            vec4i(0, 65536, 0, 0),
            vec4i(0, 0, 65536, 0),
        );
    } else {
        palette[link.x] = palette[link.y];
    }
}
