@group(0) @binding(0) var<uniform> motion_at: GpuMotion;
@group(0) @binding(1) var<storage, read> rows: array<GpuParticle>;
@group(0) @binding(2) var<storage, read_write> sampled: array<GpuSprite>;

// Life, birth order and authorization are resolved upstream. The operator
// samples an absolute bracket. Nothing depends on the previous GPU dispatch.
@compute @workgroup_size(64)
fn motion(@builtin(global_invocation_id) id: vec3u) {
    if id.x >= arrayLength(&rows) { return; }
    let p = rows[id.x];
    let a = vec3i(p.previous_length.xyz * 65536.0);
    let b = vec4i(p.position_radius * 65536.0);
    sampled[id.x] = GpuSprite(vec4i(interpolate_position(a,b.xyz,motion_at.fraction.x),b.w), vec4f(0.0));
}
