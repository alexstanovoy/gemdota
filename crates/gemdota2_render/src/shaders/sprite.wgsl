@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> rows: array<GpuParticle>;
@group(0) @binding(2) var<storage, read> sampled: array<GpuSprite>;
@group(0) @binding(3) var clamp_sampler: sampler;
@group(0) @binding(4) var sight: texture_2d<f32>;
@group(1) @binding(0) var image: texture_2d_array<f32>;
@group(1) @binding(1) var<uniform> style: GpuSpriteStyle;

struct SpriteOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) tint: vec4f,
    @location(2) fog_uv: vec2f,
    @location(3) world: vec3f,
}

@vertex fn billboard(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> SpriteOut {
    let particle = rows[i];
    let p = vec4f(sampled[i].center_radius) / 65536.0;
    let radius = p.w * style.scales.y;
    let corner = array(vec2f(-1, 1), vec2f(-1, -1), vec2f(1, -1), vec2f(1, -1), vec2f(1, 1), vec2f(-1, 1))[v];
    let s = sin(particle.angles.x);
    let c = cos(particle.angles.x);
    let offset = mat2x2f(c, s, -s, c) * corner;
    let orientation = style.flags.x;
    var clip: vec4f;
    var world_pos = p.xyz;
    if orientation == 2u {
        // WorldZ: flat horizontal card in world XY (normal = +Z).
        world_pos = p.xyz + vec3f(offset.x, offset.y, 0.0) * radius;
        clip = frame.camera * vec4f(world_pos, 1.0);
    } else if orientation == 1u || orientation == 4u {
        // ScreenZ (axis = +Z) / ScreenToNormal (axis = particle normal):
        // card stays aligned with `axis` and rotates around it to face the camera.
        var axis = vec3f(0.0, 0.0, 1.0);
        if orientation == 4u {
            let n_raw = particle.normal_alpha2.xyz;
            let n_len = length(n_raw);
            axis = select(vec3f(0.0, 0.0, 1.0), n_raw / n_len, n_len > 1e-6);
        }
        let camera = transpose(frame.camera);
        let cam_to_eye = cross(camera[0].xyz, camera[1].xyz);
        let r_raw = cross(axis, cam_to_eye);
        let r_len = length(r_raw);
        let fallback_ref = select(vec3f(0.0, 0.0, 1.0), vec3f(0.0, 1.0, 0.0), abs(axis.z) > 0.99);
        let fallback_r = cross(fallback_ref, axis);
        let right = select(fallback_r / length(fallback_r), r_raw / r_len, r_len > 1e-6);
        world_pos = p.xyz + (right * offset.x + axis * offset.y) * radius;
        clip = frame.camera * vec4f(world_pos, 1.0);
    } else if orientation == 3u {
        // ParticleNormal: orthonormal card perpendicular to particle.normal.
        let n_raw = particle.normal_alpha2.xyz;
        let n_len = length(n_raw);
        let n = select(vec3f(0.0, 0.0, 1.0), n_raw / n_len, n_len > 1e-6);
        let ref_axis = select(vec3f(0.0, 0.0, 1.0), vec3f(0.0, 1.0, 0.0), abs(n.z) > 0.99);
        let r_raw = cross(ref_axis, n);
        let right = r_raw / length(r_raw);
        let up = cross(n, right);
        world_pos = p.xyz + (right * offset.x + up * offset.y) * radius;
        clip = frame.camera * vec4f(world_pos, 1.0);
    } else {
        // Screen: screen-aligned camera billboard.
        let camera = transpose(frame.camera);
        clip = frame.camera * vec4f(p.xyz, 1.0);
        let xy = clip.xy + offset * radius * vec2f(length(camera[0].xyz), length(camera[1].xyz));
        clip = vec4f(xy, clip.zw);
    }
    let uv = mix(style.rect.xy, style.rect.zw, corner * vec2f(0.5, -0.5) + 0.5);
    let tint = vec4f(
        particle.color_alpha.rgb * style.scales.x,
        particle.color_alpha.a * particle.normal_alpha2.w * style.scales.z,
    );
    return SpriteOut(clip, uv, tint, (p.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw, world_pos);
}

@fragment fn paint(i: SpriteOut) -> @location(0) vec4f {
    let visibility = textureSample(sight, clamp_sampler, i.fog_uv).r;
    let texel = textureSample(image, clamp_sampler, i.uv, 0);
    var out = i.tint * texel;
    var fog_f = 0.0;
    if frame.shade.w > 0.0 {
        let eye = vec3f(frame.eye.xyz) / 65536.0;
        fog_f = distance_fog_factor(
            eye,
            i.world,
            frame.fog.w,
            frame.veil.w,
            frame.ground.w,
            frame.specular_direction.w,
            frame.sky.w,
        );
    }
    if style.flags.y != 0u {
        // Additive particles fade toward black under fog & FoW (never injecting fog color).
        out = vec4f(out.rgb * (1.0 - fog_f), out.a * visibility);
    } else {
        let rgb = select(out.rgb, mix(out.rgb, frame.fog.rgb, fog_f), frame.shade.w > 0.0);
        out = vec4f(rgb, out.a * visibility);
    }
    return out;
}
