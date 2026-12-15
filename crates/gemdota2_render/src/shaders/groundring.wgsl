@group(0) @binding(0) var<uniform> frame: GpuFrame;

struct RingVertex {
    @location(0) pos: vec3f,
    @location(1) color: vec4f,
}

struct RingOut {
    @builtin(position) clip: vec4f,
    @location(0) color: vec4f,
}

@vertex fn vs_ring(v: RingVertex) -> RingOut {
    return RingOut(frame.camera * vec4f(v.pos, 1.0), v.color);
}

@fragment fn fs_ring(i: RingOut) -> @location(0) vec4f {
    return i.color;
}
