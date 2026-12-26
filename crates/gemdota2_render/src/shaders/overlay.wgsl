@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> quads: array<GpuQuad>;
@group(0) @binding(2) var atlas: texture_2d_array<f32>;
@group(0) @binding(3) var atlas_sampler: sampler;

@group(0) @binding(4) var page0: texture_2d_array<f32>;
@group(0) @binding(5) var page1: texture_2d_array<f32>;
@group(0) @binding(6) var page2: texture_2d_array<f32>;
@group(0) @binding(7) var page3: texture_2d_array<f32>;
@group(0) @binding(8) var page4: texture_2d_array<f32>;
@group(0) @binding(9) var page5: texture_2d_array<f32>;
@group(0) @binding(10) var page6: texture_2d_array<f32>;
@group(0) @binding(11) var page7: texture_2d_array<f32>;
@group(0) @binding(12) var<storage, read> clips: array<GpuClip>;
@group(0) @binding(13) var<storage, read> gradients: array<GpuGradient>;

@group(1) @binding(0) var mask_page: texture_2d_array<f32>;

struct Paint {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) index: u32,
    @location(2) local: vec2f,
    @location(3) mask_uv: vec2f,
}

// The way to a point from the middle of the corner that is nearest to it, and the radius of that. The point is
// beside a straight side unless both parts of the way are positive.
fn way_in_corner(p: vec2f, half_size: vec2f, radii: vec4f) -> vec3f {
    let pair = select(radii.xw, radii.yz, p.x >= 0.0);
    let raw_r = select(pair.x, pair.y, p.y >= 0.0);
    let r = min(raw_r, min(half_size.x, half_size.y));
    return vec3f(abs(p) - half_size + vec2f(r), r);
}

fn sd_rounded_box(p: vec2f, half_size: vec2f, radii: vec4f) -> f32 {
    let corner = way_in_corner(p, half_size, radii);
    let q = corner.xy;
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2f(0.0))) - corner.z;
}

// How much of a pixel the two edges of a ring in a round corner cover, the outer one and the inner one.
// Fitted to rings of 28 pixels with a border of 1.5 and of 56 with one of 3 in build 7029: a ring lies
// further out where it runs straight than between, so that 1.5 pixels are hardly more than one there.
const RING_LEAN: f32 = 0.8;
fn outer_edge_of_ring(corner: vec3f) -> f32 {
    let far = length(corner.xy);
    let lean = RING_LEAN * (corner.x + corner.y) / far;
    return saturate((1.39 - lean - (far - corner.z) / 64.0) / 0.7);
}
fn inner_edge_of_ring(corner: vec3f) -> f32 {
    let far = length(corner.xy);
    let lean = RING_LEAN * (corner.x + corner.y) / far;
    return saturate((far - corner.z) / 64.0 + lean - 0.74);
}

// How far a pixel is into a quad, in the units of its corners. Exact where the quad stands upright, so
// that every device sees the same pixels on an edge.
fn from_first_corner(q: GpuQuad, pixel: vec2f, interpolated: vec2f) -> vec2f {
    let is_upright = q.top.y == q.top.w && q.top.x == q.bottom.z
        && q.top.x < q.top.z && q.top.y < q.bottom.w;
    return select(interpolated, pixel - vec2f(q.top.xy), is_upright);
}

// Two colours mix as light. As filmed in the game, more of them mix by their numbers.
fn mix_stops(a: vec4f, b: vec4f, f: f32, count: u32) -> vec4f {
    let light = mix(a, b, f);
    if count <= 2u { return light; }
    let number = mix(linear_to_srgb_rgb(a.rgb), linear_to_srgb_rgb(b.rgb), f);
    return vec4f(srgb_to_linear_rgb(number), light.a);
}

fn eval_gradient(idx: u32, p: vec2f) -> vec4f {
    let g = gradients[idx];
    var t: f32;
    if g.params.z > 0.5 {
        let center = g.points.xy + g.points.zw;
        let rad = max(abs(g.params.xy), vec2f(1e-4));
        t = clamp(length((p - center) / rad), 0.0, 1.0);
    } else {
        let d = g.points.zw - g.points.xy;
        let len2 = dot(d, d);
        t = select(0.0, clamp(dot(p - g.points.xy, d) / len2, 0.0, 1.0), len2 > 1e-6);
    }
    let count = max(u32(g.params.w), 1u);
    let offs = array<f32, 8>(
        g.offsets[0].x, g.offsets[0].y, g.offsets[0].z, g.offsets[0].w,
        g.offsets[1].x, g.offsets[1].y, g.offsets[1].z, g.offsets[1].w,
    );
    var out = g.stops[0];
    if t > offs[0] {
        out = g.stops[count - 1u];
        for (var k = 0u; k < 7u; k += 1u) {
            if k + 1u >= count { break; }
            let o0 = offs[k];
            let o1 = offs[k + 1u];
            if t <= o1 {
                let f = select(1.0, clamp((t - o0) / (o1 - o0), 0.0, 1.0), o1 > o0);
                out = mix_stops(g.stops[k], g.stops[k + 1u], f, count);
                break;
            }
        }
    }
    return out;
}

@vertex fn overlay_vertex(@builtin(vertex_index) v: u32, @builtin(instance_index) index: u32) -> Paint {
    let q = quads[index];
    let corner = array(0u, 1u, 2u, 2u, 3u, 0u)[v];
    let pixels = array(q.top.xy, q.top.zw, q.bottom.xy, q.bottom.zw);
    let uv = array(q.uv.xy, q.uv.zy, q.uv.zw, q.uv.xw);
    let muv = array(q.mask_uv.xy, q.mask_uv.zy, q.mask_uv.zw, q.mask_uv.xw);
    let point = vec2f(pixels[corner]) / (64.0 * frame.viewport);
    let local = array(vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0), vec2f(0.0, 1.0));
    return Paint(
        vec4f(point * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0),
        uv[corner],
        index,
        local[corner],
        muv[corner],
    );
}

@fragment fn overlay_fragment(i: Paint) -> @location(0) vec4f {
    let q = quads[i.index];
    let du = dpdx(i.uv);
    let dv = dpdy(i.uv);
    let mdu = dpdx(i.mask_uv);
    let mdv = dpdy(i.mask_uv);
    let mode = q.flags.y & 15u;
    var texel = vec4f(1.0);
    if mode != 3u {
        switch q.flags.w {
            default: { texel = textureSampleGrad(atlas, atlas_sampler, i.uv, q.flags.x, du, dv); }
            case 1u: { texel = textureSampleGrad(page0, atlas_sampler, i.uv, q.flags.x, du, dv); }
            case 2u: { texel = textureSampleGrad(page1, atlas_sampler, i.uv, q.flags.x, du, dv); }
            case 3u: { texel = textureSampleGrad(page2, atlas_sampler, i.uv, q.flags.x, du, dv); }
            case 4u: { texel = textureSampleGrad(page3, atlas_sampler, i.uv, q.flags.x, du, dv); }
            case 5u: { texel = textureSampleGrad(page4, atlas_sampler, i.uv, q.flags.x, du, dv); }
            case 6u: { texel = textureSampleGrad(page5, atlas_sampler, i.uv, q.flags.x, du, dv); }
            case 7u: { texel = textureSampleGrad(page6, atlas_sampler, i.uv, q.flags.x, du, dv); }
            case 8u: { texel = textureSampleGrad(page7, atlas_sampler, i.uv, q.flags.x, du, dv); }
        }
    }
    let has_mask = ((q.flags.z >> 16u) & 1u) != 0u;
    var mask_texel = vec4f(1.0);
    if has_mask {
        mask_texel = textureSampleGrad(mask_page, atlas_sampler, i.mask_uv, q.flags.z & 65535u, mdu, mdv);
    }

    let pixel_f = i.position.xy * 64.0;
    let pixel = vec2i(pixel_f);
    if any(pixel < q.clip.xy) || any(pixel >= q.clip.zw) { discard; }

    var node = (q.flags.y >> 8u) & 1023u;
    for (var step = 0u; step < 16u && node != 0u; step += 1u) {
        let c = clips[node - 1u];
        let d = pixel_f - c.origin_radius.xy;
        let u = c.edges.xy;
        let v = c.edges.zw;
        let det = u.x * v.y - u.y * v.x;
        if abs(det) < 1e-4 { discard; }
        let s = (d.x * v.y - d.y * v.x) / det;
        let t = (u.x * d.y - u.y * d.x) / det;
        if (c.flags.y & 1u) != 0u && (s < 0.0 || s > 1.0) { discard; }
        if (c.flags.y & 2u) != 0u && (t < 0.0 || t > 1.0) { discard; }
        if any(c.radii > vec4f(0.0)) && c.flags.y == 3u {
            let csize = vec2f(length(u), length(v));
            let cp = (vec2f(s, t) - 0.5) * csize;
            if sd_rounded_box(cp, 0.5 * csize, c.radii) > 0.0 { discard; }
        }
        node = c.flags.x;
    }

    let size = vec2f(
        length(vec2f(q.top.zw) - vec2f(q.top.xy)),
        length(vec2f(q.bottom.zw) - vec2f(q.top.xy)),
    );
    let p = (i.local - 0.5) * size;
    let half_size = 0.5 * size;
    let shadow_mode = (q.flags.y >> 4u) & 3u;
    var coverage = 1.0;

    if shadow_mode == 1u || shadow_mode == 2u {
        // This quad is the panel box moved by the shadow offset and grown by spread + blur, so the
        // insets back to that box on two opposite sides average to spread + blur.
        let blur = max(q.shadow_mask.x, 0.0);
        let spread = 0.5 * (q.border.y + q.border.w) - blur;
        if shadow_mode == 2u {
            let panel_min = q.border.wx - half_size;
            let panel_max = half_size - q.border.yz;
            let d_panel = sd_rounded_box(
                p - 0.5 * (panel_min + panel_max),
                0.5 * (panel_max - panel_min),
                q.radii,
            );
            // A pixel centre exactly on the panel's edge may rasterize outside the panel. Keep it
            // shadowed: at worst the shadow is then hidden behind the panel's own edge.
            if d_panel < -0.5 { discard; }
        }
        let box_half = max(half_size - vec2f(blur), vec2f(0.0));
        let d_sh = sd_rounded_box(p, box_half, max(q.radii + vec4f(spread), vec4f(0.0)));
        if blur > 0.0 {
            if d_sh > blur { discard; }
            let f = 1.0 - clamp(d_sh / blur, 0.0, 1.0);
            coverage *= f * f;
        } else if d_sh > 0.0 {
            discard;
        }
    } else if shadow_mode == 3u {
        if sd_rounded_box(p, half_size, q.radii) > 0.0 { discard; }
        // Light comes through the hole. It grows with the square of the way from the edge, all of it
        // after the blur, and the corners are as round as they were measured in the game.
        let blur = max(q.shadow_mask.x, 1.0);
        let hole_min = q.border.wx - half_size;
        let hole_max = half_size - q.border.yz;
        let hole_half = 0.5 * (hole_max - hole_min);
        if all(hole_half > vec2f(0.0)) {
            let radii = max(q.radii, vec4f(1.5 * blur));
            let depth = -sd_rounded_box(p - 0.5 * (hole_min + hole_max), hole_half, radii);
            let light = clamp(depth / blur, 0.0, 1.0);
            if light == 1.0 { discard; }
            coverage *= 1.0 - light * light;
        }
    } else {
        // The game shows the whole pixels of a border where a side runs straight. The part of one that is
        // left is in the round corners between two borders, whose edges are soft for it.
        let lines = select(floor(q.border / 64.0) * 64.0, q.border, q.border < vec4f(64.0));
        let has_part = any(lines != q.border);
        let beside = vec2f(
            select(q.border.w, q.border.y, p.x >= 0.0),
            select(q.border.x, q.border.z, p.y >= 0.0),
        );
        let is_soft = has_part && all(beside > vec2f(0.0));
        if any(q.radii > vec4f(0.0)) {
            let corner = way_in_corner(p, half_size, q.radii);
            if is_soft && all(corner.xy > vec2f(0.0)) {
                coverage *= outer_edge_of_ring(corner);
            } else if sd_rounded_box(p, half_size, q.radii) > 0.0 {
                discard;
            }
        }
        if any(q.border > vec4f(0.0)) {
            let inner_min = vec2f(q.border.w, q.border.x);
            let inner_max = size - vec2f(q.border.y, q.border.z);
            let inner_half = max(0.5 * (inner_max - inner_min), vec2f(0.0));
            let inner_center = 0.5 * (inner_min + inner_max) - half_size;
            let inner_radii = max(
                q.radii - vec4f(
                    max(q.border.x, q.border.w),
                    max(q.border.x, q.border.y),
                    max(q.border.z, q.border.y),
                    max(q.border.z, q.border.w),
                ),
                vec4f(0.0),
            );
            if inner_half.x > 0.0 && inner_half.y > 0.0 {
                // As with the panel itself, a pixel whose middle is right on the edge of the inside
                // counts to it on the left and at the top alone. A side without a border would paint
                // one there otherwise.
                let at = from_first_corner(q, pixel_f, p + half_size);
                let is_inside = all(at >= lines.wx) && all(at < size - lines.yz);
                if is_inside {
                    let corner = way_in_corner(p - inner_center, inner_half, inner_radii);
                    let is_straight = any(corner.xy <= vec2f(0.0));
                    if is_soft && !is_straight {
                        coverage *= inner_edge_of_ring(corner);
                    } else if (has_part && is_straight)
                        || sd_rounded_box(p - inner_center, inner_half, inner_radii) <= 0.0 {
                        discard;
                    }
                }
            }
        }
        if coverage == 0.0 { discard; }
    }

    let sweep = q.radial_clip.w;
    if abs(sweep) < 6.283185 {
        if abs(sweep) < 1e-6 { discard; }
        let dir = i.local - q.radial_clip.xy;
        if any(dir != vec2f(0.0)) {
            let theta = atan2(dir.x, -dir.y);
            if sweep > 0.0 {
                let ang = fract((theta - q.radial_clip.z) / 6.28318530718) * 6.28318530718;
                if ang > sweep { discard; }
            } else {
                let ang = fract((q.radial_clip.z - theta) / 6.28318530718) * 6.28318530718;
                if ang > -sweep { discard; }
            }
        }
    }

    let silhouette = ((q.flags.y >> 6u) & 1u) != 0u;
    var base_color: vec4f;
    if mode == 3u {
        base_color = eval_gradient(q.flags.x, i.local);
    } else if mode == 1u {
        base_color = vec4f(1.0, 1.0, 1.0, texel.r);
    } else {
        base_color = decode_color(texel, mode == 2u);
    }
    let premul_src = ((q.flags.z >> 18u) & 1u) != 0u;
    var alpha_scale = q.tint.a * coverage;
    // A picture is filtered as it is and washed after that. A plain colour is that of its tint.
    let is_picture = mode != 1u && !silhouette;
    let paint = select(q.tint.rgb, vec3f(1.0), is_picture);
    let wash = select(vec3f(1.0), q.tint.rgb, is_picture);
    let ink = select(base_color.rgb, vec3f(1.0), silhouette);
    var color = vec4f(ink * paint, base_color.a * q.tint.a);
    color.a *= coverage;

    if has_mask {
        let mask_ycocg = ((q.flags.z >> 17u) & 1u) != 0u;
        let mask_modulate_rgba = ((q.flags.z >> 19u) & 1u) != 0u;
        let m = decode_color(mask_texel, mask_ycocg);
        // A CSS opacity-mask covers by the number it holds, not by the light that number stands for;
        // an RGBA mask scales both linear colour and alpha cover directly (e.g. minimap fog of war).
        let luma_mask = m.a * linear_to_srgb_rgb(vec3f(max(m.r, max(m.g, m.b)))).x;
        let mask_val = select(luma_mask, m.a, mask_modulate_rgba);
        let mask_factor = mix(1.0, mask_val, q.shadow_mask.y);
        let rgb_factor = mix(vec3f(1.0), m.rgb, select(0.0, q.shadow_mask.y, mask_modulate_rgba));
        color = vec4f(color.rgb * rgb_factor, color.a * mask_factor);
        alpha_scale *= mask_factor;
    }

    let brush = q.flags.y >> 18u;
    if brush != 0u {
        let bsize = q.brush_rect.zw - q.brush_rect.xy;
        let brush_p = select(
            i.local,
            clamp((pixel_f - q.brush_rect.xy) / max(bsize, vec2f(1e-4)), vec2f(0.0), vec2f(1.0)),
            bsize.x > 0.0 && bsize.y > 0.0,
        );
        let b = eval_gradient(brush - 1u, brush_p);
        color *= b;
        alpha_scale *= b.a;
    }

    var rgb = color.rgb;
    if any(q.filters.xyz != vec3f(1.0)) {
        // Saturation is that of HSV: the brightest channel stays, and grey is as bright as it.
        let grey = max(rgb.r, max(rgb.g, rgb.b));
        let mid = select(0.5, 0.5 * base_color.a, premul_src);
        rgb = (mix(vec3f(grey), rgb, q.filters.y) - mid) * q.filters.z + mid;
        rgb = saturate(rgb * q.filters.x);
    }
    if q.filters.w != 0.0 {
        let c = cos(q.filters.w);
        let s = sin(q.filters.w);
        let k = vec3f(0.57735027);
        rgb = saturate(rgb * c + cross(k, rgb) * s + k * dot(k, rgb) * (1.0 - c));
    }
    rgb *= wash;
    if premul_src {
        return vec4f(rgb * alpha_scale, color.a);
    }
    return vec4f(rgb * color.a, color.a);
}
