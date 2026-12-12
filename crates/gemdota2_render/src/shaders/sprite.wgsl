@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> rows: array<GpuParticle>;
@group(0) @binding(2) var<storage, read> sampled: array<GpuSprite>;
@group(0) @binding(3) var clamp_sampler: sampler;
@group(0) @binding(4) var sight: texture_2d<f32>;
@group(1) @binding(0) var image: texture_2d_array<f32>;
@group(1) @binding(1) var<uniform> rect: vec4f;

struct SpriteOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) tint: vec4f,
    @location(2) fog_uv: vec2f,
}

@vertex fn billboard(@builtin(vertex_index) v:u32,@builtin(instance_index) i:u32) -> SpriteOut {
    let particle = rows[i];
    let p = vec4f(sampled[i].center_radius) / 65536.0;
    let corner = array(vec2f(-1,1),vec2f(-1,-1),vec2f(1,-1),vec2f(1,-1),vec2f(1,1),vec2f(-1,1))[v];
    let s = sin(particle.angles.x);
    let c = cos(particle.angles.x);
    let offset = mat2x2f(c,s,-s,c) * corner;
    let camera = transpose(frame.camera);
    var clip = frame.camera * vec4f(p.xyz,1);
    let xy = clip.xy + offset * p.w * vec2f(length(camera[0].xyz),length(camera[1].xyz));
    clip = vec4f(xy,clip.zw);
    let uv = mix(rect.xy,rect.zw,corner * vec2f(0.5,-0.5) + 0.5);
    let tint = particle.color_alpha * vec4f(1,1,1,particle.normal_alpha2.w);
    return SpriteOut(clip, uv, tint, (p.xy-frame.fog_bounds.xy)/frame.fog_bounds.zw);
}

@fragment fn paint(i:SpriteOut) -> @location(0) vec4f {
    let visibility = textureSample(sight,clamp_sampler,i.fog_uv).r;
    return i.tint * textureSample(image,clamp_sampler,i.uv,0) * vec4f(1,1,1,visibility);
}
