@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> rows: array<GpuParticle>;
@group(0) @binding(2) var<storage, read> sampled: array<GpuSprite>;
@group(0) @binding(3) var clamp_sampler: sampler;
@group(0) @binding(4) var sight: texture_2d<f32>;
@group(1) @binding(0) var image: texture_2d_array<f32>;
@group(1) @binding(1) var<uniform> style: GpuSpriteStyle;
@group(1) @binding(2) var<storage, read> sheet_rects: array<vec4f>;

fn sprite_rect(seq: u32) -> vec4f {
    let seq_count = style.sheet.x;
    if seq_count == 0u {
        return style.rect;
    }
    let idx = select(0u, seq, seq < seq_count);
    let r = sheet_rects[idx];
    return select(r, vec4f(r.z, r.y, r.x, r.w), style.sheet.y != 0u);
}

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
    if orientation == 5u || orientation == 6u {
        // Closed-loop ribbon (`C_OP_RenderRopes` on ring loops): connect particle `i` to `next_i`
        // within `[span_start .. span_start + span_count)`, interpolating color & alpha along the loop.
        let span_start = style.flags.z;
        let span_count = max(style.flags.w, 1u);
        let local = i - span_start;
        let prev_i = span_start + ((local + span_count - 1u) % span_count);
        let next_i = span_start + ((local + 1u) % span_count);
        let next2_i = span_start + ((local + 2u) % span_count);

        let p_prev = vec4f(sampled[prev_i].center_radius) / 65536.0;
        let p0 = p;
        let p1 = vec4f(sampled[next_i].center_radius) / 65536.0;
        let p_next2 = vec4f(sampled[next2_i].center_radius) / 65536.0;

        let r0 = p0.w * style.scales.y;
        let r1 = p1.w * style.scales.y;

        let t0_raw = p1.xyz - p_prev.xyz;
        let t0_len = length(t0_raw);
        let t0 = select(vec3f(1.0, 0.0, 0.0), t0_raw / t0_len, t0_len > 1e-5);
        let t1_raw = p_next2.xyz - p0.xyz;
        let t1_len = length(t1_raw);
        let t1 = select(t0, t1_raw / t1_len, t1_len > 1e-5);

        let next_row = rows[next_i];
        var n0 = vec3f(0.0, 0.0, 1.0);
        var n1 = vec3f(0.0, 0.0, 1.0);
        if orientation == 5u {
            let rn0 = particle.normal_alpha2.xyz;
            let ln0 = length(rn0);
            n0 = select(vec3f(0.0, 0.0, 1.0), rn0 / ln0, ln0 > 1e-5);
            let rn1 = next_row.normal_alpha2.xyz;
            let ln1 = length(rn1);
            n1 = select(vec3f(0.0, 0.0, 1.0), rn1 / ln1, ln1 > 1e-5);
        } else {
            let eye = vec3f(frame.eye.xyz) / 65536.0;
            let e0 = eye - p0.xyz;
            let le0 = length(e0);
            n0 = select(vec3f(0.0, 0.0, 1.0), e0 / le0, le0 > 1e-5);
            let e1 = eye - p1.xyz;
            let le1 = length(e1);
            n1 = select(vec3f(0.0, 0.0, 1.0), e1 / le1, le1 > 1e-5);
        }
        let s0_raw = cross(t0, n0);
        let s0_len = length(s0_raw);
        let side0 = select(vec3f(0.0, 1.0, 0.0), s0_raw / s0_len, s0_len > 1e-5);
        let s1_raw = cross(t1, n1);
        let s1_len = length(s1_raw);
        let side1 = select(side0, s1_raw / s1_len, s1_len > 1e-5);

        let is_end = corner.y > 0.0;
        let base = select(p0.xyz, p1.xyz, is_end);
        let side = select(side0, side1, is_end);
        let rad = select(r0, r1, is_end);
        let ep_color = select(particle.color_alpha, next_row.color_alpha, is_end);
        let ep_alpha2 = select(particle.normal_alpha2.w, next_row.normal_alpha2.w, is_end);

        let rope_world = base + side * (corner.x * rad);
        let rope_clip = frame.camera * vec4f(rope_world, 1.0);
        let rect = sprite_rect(particle.sequence_lifetime.x);
        let rope_uv = mix(
            rect.xy,
            rect.zw,
            vec2f(corner.x * 0.5 + 0.5, select(0.0, 1.0, is_end)),
        );
        let rope_tint = vec4f(
            ep_color.rgb * style.scales.x,
            ep_color.a * ep_alpha2 * style.scales.z,
        );
        return SpriteOut(
            rope_clip,
            rope_uv,
            rope_tint,
            (rope_world.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw,
            rope_world,
        );
    }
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
    let rect = sprite_rect(particle.sequence_lifetime.x);
    let uv = mix(rect.xy, rect.zw, corner * vec2f(0.5, -0.5) + 0.5);
    let tint = vec4f(
        particle.color_alpha.rgb * style.scales.x,
        particle.color_alpha.a * particle.normal_alpha2.w * style.scales.z,
    );
    return SpriteOut(clip, uv, tint, (p.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw, world_pos);
}

@fragment fn paint(i: SpriteOut) -> @location(0) vec4f {
    let additive = (style.flags.y & 1u) != 0u;
    let ignore_fow = (style.flags.y & 2u) != 0u;
    let visibility = select(textureSample(sight, clamp_sampler, i.fog_uv).r, 1.0, ignore_fow);
    let texel = textureSample(image, clamp_sampler, i.uv, 0);
    var out = i.tint * texel;
    var fog_f = 0.0;
    if frame.shade.w > 0.0 && !ignore_fow {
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
    if additive {
        // Additive particles fade toward black under fog & FoW (never injecting fog color).
        out = vec4f(out.rgb * (1.0 - fog_f), out.a * visibility);
    } else {
        let rgb = select(out.rgb, mix(out.rgb, frame.fog.rgb, fog_f), frame.shade.w > 0.0 && !ignore_fow);
        out = vec4f(rgb, out.a * visibility);
    }
    return out;
}
