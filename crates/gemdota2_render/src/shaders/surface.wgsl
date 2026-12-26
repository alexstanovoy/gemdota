@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> slots: array<GpuSlot>;
@group(0) @binding(2) var<storage, read> bones: array<GpuBone>;
@group(0) @binding(3) var<storage, read> materials: array<GpuMaterial>;
@group(0) @binding(4) var<storage, read> point_lights: array<GpuPointLight>;
@group(0) @binding(5) var repeat_sampler: sampler;
@group(0) @binding(6) var<storage, read> status_looks: array<GpuStatusLook>;
@group(0) @binding(7) var status_warps: texture_2d_array<f32>;
@group(0) @binding(8) var status_details: texture_2d_array<f32>;
@group(1) @binding(0) var colors: texture_2d_array<f32>;
@group(1) @binding(1) var normals: texture_2d_array<f32>;
@group(1) @binding(2) var mask_one: texture_2d_array<f32>;
@group(1) @binding(3) var mask_two: texture_2d_array<f32>;
@group(1) @binding(4) var fresnel_warp: texture_2d_array<f32>;
@group(1) @binding(5) var diffuse_warp: texture_2d_array<f32>;
@group(1) @binding(6) var detail_tex: texture_2d_array<f32>;
@group(1) @binding(7) var cube_ext: texture_cube<f32>;
@group(1) @binding(8) var cube_int: texture_cube<f32>;
@group(2) @binding(0) var sight: texture_2d<f32>;
@group(2) @binding(1) var clamp_sampler: sampler;
@group(2) @binding(2) var shadow: texture_depth_2d;
@group(2) @binding(3) var compare: sampler_comparison;
@group(2) @binding(4) var clouds: texture_2d_array<f32>;

override fixed_skin: bool = false;

struct Vertex {
    @location(0) position: vec4i,
    @location(1) normal: vec4f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4u,
    @location(6) blend: vec4f,
    @location(7) instance: vec2u,
    @location(8) paint: vec4f,
    @location(9) softness: vec4f,
}

struct Interpolants {
    @builtin(position) clip: vec4f,
    @location(0) world: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) tint: vec4f,
    @location(5) @interpolate(flat) material: u32,
    @location(6) @interpolate(flat) owner: u32,
}

fn vertex(v: Vertex, projection: mat4x4f) -> Interpolants {
    let slot = slots[v.instance.x];
    let rotation = slot_rotation(slot, frame.fraction);
    var rest = v.position.xyz;
    var normal = v.normal.xyz;
    var tangent = v.tangent.xyz;
    if v.position.w != 0 {
        let face = face_offset(v.position.w, slot.palette);
        rest += face.position;
        normal += face.normal;
    }
    let position = vec3f(rest) / 65536.0;
    var local = position;
    if any(v.weights != vec4u(0u)) {
        let pose = deform(rest, v.joints, v.weights, slot.palette, fixed_skin);
        local = select(vec4f(position, 1.0) * pose.matrix, vec3f(pose.exact) / 65536.0, fixed_skin);
        normal = vec4f(normal, 0.0) * pose.matrix;
        tangent = vec4f(tangent, 0.0) * pose.matrix;
    }
    let world = slot_world_pos(slot, frame.fraction, rotation, local);
    return Interpolants(
        projection * vec4f(world, 1.0),
        world,
        rotate(rotation, normal),
        vec4f(rotate(rotation, tangent), v.tangent.w),
        v.uv,
        slot.tint * v.paint,
        v.instance.y,
        v.instance.x,
    );
}

@vertex fn world_vertex(v: Vertex) -> Interpolants { return vertex(v, frame.camera); }
@vertex fn shadow_vertex(v: Vertex) -> Interpolants { return vertex(v, frame.light_camera); }

struct StaticVertexIn {
    @location(0) position: vec3f,
    @location(1) normal_oct: vec2f,
    @location(2) tangent_oct: vec2i,
    @location(3) uv: vec2f,
    @location(4) color: vec4f,
    @location(7) instance: vec2u,
}

fn static_vertex_common(v: StaticVertexIn, projection: mat4x4f) -> Interpolants {
    let slot = slots[v.instance.x];
    let rotation = slot_rotation(slot, frame.fraction);
    let normal = decode_oct(v.normal_oct);
    let tangent = decode_tangent_oct(v.tangent_oct);
    let paint = vec4f(srgb_to_linear_rgb(v.color.rgb), v.color.a);
    let world = slot_world_pos(slot, frame.fraction, rotation, v.position);
    return Interpolants(
        projection * vec4f(world, 1.0),
        world,
        rotate(rotation, normal),
        vec4f(rotate(rotation, tangent.xyz), tangent.w),
        v.uv,
        slot.tint * paint,
        v.instance.y,
        v.instance.x,
    );
}

@vertex fn world_static_vertex(v: StaticVertexIn) -> Interpolants {
    return static_vertex_common(v, frame.camera);
}
@vertex fn shadow_static_vertex(v: StaticVertexIn) -> Interpolants {
    return static_vertex_common(v, frame.light_camera);
}

// How much smaller than it is a texture is taken to be drawn, for a sharper level of it.
fn mip_scale(m: GpuMaterial) -> f32 {
    return bitcast<f32>(m.extra_flags.z);
}

// Where on the textures of its material a place of a mesh lies.
fn texcoord(i: Interpolants, m: GpuMaterial) -> vec2f {
    if (m.extra_flags.x & 64u) != 0u { return i.uv * m.detail_uv.x; }
    if m.flags.x != 1u { return i.uv; }
    let place = vec3f(i.uv, 1.0);
    return vec2f(dot(m.uv_transform[0].xyz, place), dot(m.uv_transform[1].xyz, place));
}

fn albedo(i: Interpolants, m: GpuMaterial) -> vec4f {
    let layer = m.layers.x;
    let place = texcoord(i, m);
    let dx = dpdx(place) * mip_scale(m);
    let dy = dpdy(place) * mip_scale(m);
    let du = dx * m.uv_main.xy;
    let dv = dy * m.uv_main.xy;
    let packed = m.lookups.z != 0u;
    var sample_uv = place;
    var scroll_alpha = 1.0;
    if (m.flags.x == 0u || m.flags.x == 2u) && m.hero.z != 0.0 {
        var scroll_speed = 1.0;
        if m.lookups.x != 0xffffffffu {
            let s = textureSampleGrad(
                fresnel_warp,
                repeat_sampler,
                fract(place) * m.uv_warps.xy,
                m.lookups.x,
                dx * m.uv_warps.xy,
                dy * m.uv_warps.xy,
            );
            scroll_speed = s.g;
            scroll_alpha = s.a;
        }
        // Hundreds of turns into a match the few bits left for a place round otherwise in a browser.
        sample_uv = place + fract(m.hero.xy * scroll_speed * frame.time.x);
    }
    let uv = fract(sample_uv) * m.uv_main.xy;
    let first = decode_color(textureSampleGrad(colors, repeat_sampler, uv, layer, du, dv), packed);
    return vec4f(first.rgb, first.a * scroll_alpha);
}

// What of a surface is less opaque than this is not there: as its material asks, or as the effect
// that draws it does.
fn cut_of(slot: GpuSlot, m: GpuMaterial) -> f32 {
    return select(m.secondary_cutoff.w, slot.response.y, u32(slot.response.x) == RESPONSE_CUT);
}

fn coverage(i: Interpolants, m: GpuMaterial) -> vec4f {
    let color = albedo(i, m);
    let alpha = color.a * i.tint.a * m.tint.a;
    return vec4f(color.rgb, alpha);
}

@fragment fn shadow_fragment(i: Interpolants) {
    let m = materials[i.material];
    let slot = slots[i.owner];
    let place = texcoord(i, m);
    let du = dpdx(place) * m.uv_main.xy;
    let dv = dpdy(place) * m.uv_main.xy;
    let cut = cut_of(slot, m);
    if cut > 0.0 {
        let raw = textureSampleGrad(colors, repeat_sampler, fract(place) * m.uv_main.xy, m.layers.x, du, dv);
        if decode_color(raw, m.lookups.z != 0u).a * i.tint.a * m.tint.a < cut { discard; }
    }
    if slot.response.x == 1.0 && slot.status.a == 1.0 { discard; }
}

// `hero.vfx`'s other detail modes: 1 adds the detail to the base colour, and so does 2.
const DETAIL_ADD_SELF_ILLUM = 2u;
const DETAIL_MOD2X = 3u;

const NO_LOOK = 0xffffffffu;

fn look_of(owner: u32) -> u32 {
    let response = slots[owner].response;
    return select(NO_LOOK, u32(response.y), u32(response.x) == RESPONSE_PAINTED);
}

// What a table of colours makes of one. Its slices lie side by side, by blue.
fn warp_color(color: vec3f, layer: u32) -> vec3f {
    let side = f32(WARP_SIDE);
    let most = side - 1.0;
    let place = clamp(pow(max(color, vec3f(0.0)), vec3f(0.4545)) * side - 0.5, vec3f(0.0), vec3f(most));
    let slice = floor(place.z);
    let at = (vec2f(place.x, place.y) + 0.5) / vec2f(side * side, side);
    let nearer = vec2f(at.x + slice / side, at.y);
    let farther = vec2f(at.x + min(slice + 1.0, most) / side, at.y);
    return mix(
        textureSampleLevel(status_warps, clamp_sampler, nearer, layer, 0.0).rgb,
        textureSampleLevel(status_warps, clamp_sampler, farther, layer, 0.0).rgb,
        place.z - slice,
    );
}

// A value of a material that a status effect may have another for. None is below nothing.
fn replaced(own: f32, other: f32) -> f32 {
    return select(own, other, other >= 0.0);
}

struct Painted {
    color: vec3f,
    self_illum: f32,
}

// The paint of a body under a status effect, by the modes of its second detail.
fn paint_status(base: vec3f, uv: vec2f, look: GpuStatusLook, dx: vec2f, dy: vec2f) -> Painted {
    let color = mix(base, warp_color(base, look.layers.x), look.weights.x);
    let turn = mat2x2f(look.detail.xy, vec2f(-look.detail.y, look.detail.x));
    let across = turn * dx;
    let down = turn * dy;
    // No smaller level is there to be read than the picture came with.
    let widest = max(length(across), length(down));
    let narrowed = min(1.0, look.detail.w / max(widest, 1e-6));
    let texel = textureSampleGrad(
        status_details,
        repeat_sampler,
        turn * (uv - 0.5) + 0.5,
        look.layers.y,
        across * narrowed,
        down * narrowed,
    );
    let detail = texel.rgb;
    let weight = look.weights.y;
    let share = weight * texel.a;
    switch look.layers.z {
        case 1u: { return Painted(color + detail * share, 0.0); }
        case 2u: { return Painted(color + detail * weight, share); }
        case 3u: { return Painted(color * mix(vec3f(1.0), detail * 2.0, share), 0.0); }
        case 4u: { return Painted(color * saturate(1.0 - share + detail), 0.0); }
        case 5u: { return Painted(mix(color, detail, share), 0.0); }
        default: { return Painted(color, 0.0); }
    }
}

struct Surface {
    color: vec3f,
    normal: vec3f,
    specular: vec3f,
    exponent: f32,
    rim: vec3f,
    emission: vec3f,
    self_illum: f32,
    bloom_mask: f32,
    diffuse: vec3f,
    env_spec: vec3f,
    ambient: f32,
}

fn evaluate(i: Interpolants, m: GpuMaterial, base: vec4f, front: bool, eye: vec3f, reach: f32) -> Surface {
    let place = texcoord(i, m);
    let du = dpdx(place) * mip_scale(m);
    let dv = dpdy(place) * mip_scale(m);
    let mesh_du = dpdx(i.uv) * mip_scale(m);
    let mesh_dv = dpdy(i.uv) * mip_scale(m);
    var n = normalize(select(-i.normal, i.normal, front));
    var ts = vec3f(0.0, 0.0, 1.0);
    let is_ice = (m.extra_flags.x & 64u) != 0u;
    var ice_spec_mask = 1.0;
    if m.flags.y != 0u {
        let raw = textureSampleGrad(normals, repeat_sampler, fract(place) * m.uv_main.zw, m.layers.y, du * m.uv_main.zw, dv * m.uv_main.zw);
        ts = decode_normal(raw, m.flags.y);
        ice_spec_mask = raw.a;
        let bump = select(m.detail_tint_bump.w, m.detail_tint_bump.w * 0.22, is_ice);
        if bump != 1.0 {
            ts = normalize(vec3f(ts.xy * bump, max(ts.z, 1e-4)));
        }
    }
    let tangent = i.tangent.xyz - n * dot(n, i.tangent.xyz);
    if any(ts.xy != vec2f(0.0)) && dot(tangent, tangent) > 0.0 {
        let t = normalize(tangent);
        let b = cross(n, t) * i.tangent.w;
        n = normalize(t * ts.x - b * ts.y + n * ts.z);
    }
    var a = vec4f(0.0);
    var b = vec4f(1.0);
    if m.flags.z != 0u && m.flags.x <= 2u {
        a = textureSampleGrad(mask_one, repeat_sampler, fract(place) * m.uv_masks.xy, m.layers.z, du * m.uv_masks.xy, dv * m.uv_masks.xy);
    }
    if m.flags.w != 0u {
        b = textureSampleGrad(mask_two, repeat_sampler, fract(place) * m.uv_masks.zw, m.layers.w, du * m.uv_masks.zw, dv * m.uv_masks.zw);
    }
    var base_rgb = base.rgb;
    var tint = m.tint.rgb * i.tint.rgb;
    var specular = m.specular_exponent.rgb;
    var exponent = m.specular_exponent.w;
    var least_exponent = 1.0;
    var emission = vec3f(0.0);
    var self_illum = 0.0;
    var bloom_mask = 0.0;
    var rim = m.rim.rgb;
    var env_spec = vec3f(0.0);
    let nl = dot(n, frame.light.xyz);
    var diffuse = vec3f(select(saturate(nl), nl * 0.5 + 0.5, m.flags.x == 1u));
    var bloom_rgb = vec3f(0.0);
    var ambient = m.factors.y;
    if m.flags.x == 1u {
        // The light of its own a detail gives the surface.
        var glow = 0.0;
        if (m.extra_flags.x & 4u) != 0u && m.detail_params.x > 0.0 {
            let rot = m.detail_uv.z;
            let sr = sin(rot);
            let cr = cos(rot);
            let rmat = mat2x2f(vec2f(cr, sr), vec2f(-sr, cr));
            let d_uv = fract(rmat * (i.uv * m.detail_params.zw) + m.detail_uv.xy) * m.uv_detail.xy;
            let d_du = (rmat * (mesh_du * m.detail_params.zw)) * m.uv_detail.xy;
            let d_dv = (rmat * (mesh_dv * m.detail_params.zw)) * m.uv_detail.xy;
            let texel = textureSampleGrad(detail_tex, repeat_sampler, d_uv, m.extra_flags.y, d_du, d_dv);
            let detail = texel.rgb * m.detail_tint_bump.rgb;
            let weight = max(a.r, m.detail_params.y) * m.detail_params.x;
            let mode = u32(m.detail_uv.w + 0.5);
            if mode == DETAIL_MOD2X {
                base_rgb *= mix(vec3f(1.0), detail * 2.0, weight);
            } else {
                base_rgb += detail * weight;
                glow = select(0.0, texel.a * weight, mode == DETAIL_ADD_SELF_ILLUM);
            }
        }
        // The least of metal, light of its own, shine and exponent.
        var floors = m.floors;
        var shine = m.hero.x;
        var untinted = b.b;
        var own = vec3f(0.0);
        var own_share = 0.0;
        var least_warp = m.factors.x;
        var environment = m.env_params.x;
        let look_index = look_of(i.owner);
        if look_index != NO_LOOK {
            let look = status_looks[look_index];
            let painted = paint_status(base_rgb, i.uv, look, mesh_du, mesh_dv);
            base_rgb = painted.color;
            glow += painted.self_illum;
            own = base.rgb;
            own_share = 1.0;
            untinted = max(untinted, look.detail.z);
            least_exponent = 0.0;
            floors = max(floors, vec4f(look.weights.w, look.shine.w, look.rim.w, look.shine.y));
            specular = look.specular.rgb;
            // The rims of nearly every material are white, so its brightest channel is their strength.
            rim = look.rim.rgb * replaced(max(rim.r, max(rim.g, rim.b)), look.shine.z);
            shine = replaced(shine, look.specular.w);
            exponent = replaced(exponent, look.shine.x);
            ambient = replaced(ambient, look.weights.z);
            environment = replaced(environment, look.surroundings.x);
            least_warp = max(least_warp, look.surroundings.y);
        }
        let paint = base_rgb * tint;
        let metal = max(a.b, floors.x);
        let nv = saturate(dot(n, eye));
        var fresnel = vec3f(1.0 - nv, 1.0, 1.0);
        if m.lookups.x != 0xffffffffu {
            fresnel = textureSampleLevel(fresnel_warp, clamp_sampler, vec2f(nv, 0.5) * m.uv_warps.xy, m.lookups.x, 0.0).rgb;
        }
        if m.lookups.y != 0xffffffffu {
            let row = select(0.5, select(0.25, 0.75, a.g >= 0.5), m.hero.z != 0.0);
            let incidence = select(nl * reach, nl, m.hero.w != 0.0);
            let lookup = vec2f(saturate(incidence * 0.5 + 0.5), row);
            let warp = textureSampleLevel(diffuse_warp, clamp_sampler, lookup * m.uv_warps.zw, m.lookups.y, 0.0).rgb;
            diffuse = mix(diffuse, warp, select(max(a.g, least_warp), 1.0, m.hero.z != 0.0));
        }
        let spec_tint = max(vec3f(0.0), mix(mix(paint, own, own_share), specular, untinted));
        specular = spec_tint * shine * max(b.r, floors.z) * max(fresnel.b, metal);
        exponent *= max(b.a, floors.w);
        if frame.shade.w > 0.0 && any(frame.ambient_unscaled.rgb > vec3f(0.0)) {
            rim *= frame.ambient_unscaled.rgb;
        }
        rim *= f32(1u - frame.is_unlit);
        rim *= max(b.g, m.hero.y) * max(0.0, n.z) * fresnel.r * (1.0 - metal);
        if (m.extra_flags.x & 8u) != 0u && environment > 0.0 {
            let env_mask = max(select(b.r, metal, m.env_params.z > 0.5), m.env_params.y);
            env_spec = spec_tint * (environment * env_mask * max(fresnel.b, metal));
        }
        self_illum = saturate(max(a.a, floors.y) + glow);
        emission = select(paint, paint * m.emission.rgb, any(m.emission.rgb > vec3f(0.0)));
        tint *= 1.0 - metal;
    } else if m.flags.x == 2u {
        if m.flags.z != 0u { tint = mix(m.secondary_cutoff.rgb, tint, a.g); }
        let shines_by_green = (m.extra_flags.x & 32u) != 0u;
        specular *= select(b.r, b.g, shines_by_green);
        if (m.extra_flags.x & 2u) != 0u { specular *= base.a; }
        if exponent <= 0.0 && frame.shade.w > 0.0 {
            exponent = frame.specular.w;
        }
        if m.flags.w != 0u && !shines_by_green {
            // Dota 2 build 7029 g_tSpecular channels: R=reflectance, G=self-illum, B=bloom * g_flSpecularBloom.
            self_illum = saturate(b.g);
            bloom_mask = saturate(b.b * m.emission.w);
            emission = base_rgb * tint;
        }
    } else if m.flags.x == 5u {
        if is_ice {
            specular *= ice_spec_mask;
        }
        if exponent <= 0.0 && frame.shade.w > 0.0 {
            exponent = frame.specular.w;
        }
    }
    return Surface(
        base_rgb * tint,
        n,
        specular,
        select(0.0, max(least_exponent, exponent), exponent > 0.0),
        rim,
        emission,
        self_illum,
        bloom_mask,
        diffuse,
        env_spec,
        ambient,
    );
}

struct Pixel {
    @location(0) color: vec4f,
    @location(1) selection: vec4f,
    @location(2) bloom: vec4f,
}

fn finish(slot: GpuSlot, color: vec4f, n: vec3f, eye: vec3f, light: vec3f) -> vec4f {
    let mode = u32(slot.response.x);
    if mode == 0u || slot.status.w == 0.0 { return color; }
    let gray = dot(color.rgb, vec3f(0.2126, 0.7152, 0.0722));
    let rim = pow(max(1.0 - saturate(dot(n, eye)), 1e-6), max(1.0, slot.response.w)) * slot.response.z;
    let tint = slot.status.rgb;
    var rgb = color.rgb;
    var opacity = 1.0;
    switch mode {
        case 1u: {
            let ndoth = saturate(dot(n, normalize(light + eye)));
            let glass = pow(max(ndoth, 1e-6), 24.0) * 0.45;
            let vis = select(0.0, 1.0, slot.response.y > 0.0);
            let body = mix(color.rgb, vec3f(gray), 0.35) * 0.75 + vec3f(0.28);
            rgb = body * tint + (rim * 0.90 + glass) * tint;
            opacity = saturate(slot.response.y + (rim * 0.35 + glass * 0.25) * vis);
        }
        case 2u: { rgb = (color.rgb + rim) * tint; opacity = slot.response.y; }
        case 3u: { rgb = gray * tint; }
        case 4u: {
            let ndoth = saturate(dot(n, normalize(light + eye)));
            let spec = select(0.0, pow(max(ndoth, 1e-6), max(1.0, slot.response.w)), ndoth > 0.0);
            rgb = (color.rgb + rim) * tint + vec3f(spec * slot.response.z);
        }
        default: {}
    }
    return mix(color, vec4f(rgb, color.a * opacity), slot.status.a);
}

fn shade_surface(i: Interpolants, front: bool, is_ground: bool) -> Pixel {
    let m = materials[i.material];
    let base = coverage(i, m);
    let eye = normalize(vec3f(frame.eye.xyz) / 65536.0 - i.world);

    let uv = (i.world.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw;
    let visibility = fow_visibility_5tap(sight, clamp_sampler, uv);
    let shade = shadow_reach(i.world, frame.light_camera, shadow, compare);
    let cloud = cloud_reach(i.world, frame.cloud_params, frame.cloud_dirs, frame.time.x, clouds, repeat_sampler);
    // `hero.vfx` takes no sun for the clouds.
    let shadow_factor = shade * select(cloud, 1.0, m.flags.x == 1u);
    let s = evaluate(i, m, base, front, eye, shadow_factor);
    var color = s.color;
    var local_light = vec3f(0.0);
    if m.flags.x != 0u {
        let light_count = min(frame.counts.x, 64u);
        for (var li = 0u; li < light_count; li++) {
            local_light += point_light_irradiance(i.world, s.normal, point_lights[li]);
        }
    }
    var bloom_rgb = vec3f(0.0);
    if m.flags.x == 1u {
        let reach = shadow_factor * s.diffuse;
        let direct = frame.sun_exposure.rgb * reach;
        var indirect = frame.ambient_fog.rgb;
        if frame.shade.w > 0.0 {
            // What the sun does not reach the sky and the ground light instead.
            let around = mix(frame.ground.rgb, frame.shade.rgb, s.normal.z * 0.5 + 0.5);
            indirect = frame.ambient_fog.rgb * saturate(dot(s.normal, frame.ambient_direction.xyz))
                + around * max(1.0 - shade, 1.0 - cloud);
        }
        let nl = saturate(dot(s.normal, frame.light.xyz));
        let r_dot_l = saturate(dot(frame.light.xyz, reflect(-eye, s.normal)));
        let spec = select(0.0, nl * pow(max(0.001, r_dot_l), s.exponent), s.exponent > 0.0);
        let spec_light = frame.sun_exposure.rgb * shadow_factor;
        var env_add = vec3f(0.0);
        if any(s.env_spec > vec3f(0.0)) {
            let env_col = textureSampleLevel(cube_ext, clamp_sampler, reflect(-eye, s.normal), 0.0).rgb;
            env_add = env_col * s.env_spec;
        }
        let lit = s.color * (indirect * s.ambient + direct + local_light)
            + spec_light * spec * s.specular
            + env_add
            + s.rim;
        color = mix(lit * m.factors.z, s.emission, s.self_illum);
    } else if m.flags.x == 5u && (m.extra_flags.x & 64u) != 0u {
        let r_vec = reflect(-eye, s.normal);
        let nv = saturate(dot(s.normal, eye));
        let fres = saturate(
            m.env_params.w + (1.0 - m.env_params.w) * pow(max(1.0 - nv, 1e-6), max(m.env_params.z, 0.1)),
        );
        let nl = saturate(dot(s.normal, frame.light.xyz));
        let direct = frame.sun_exposure.rgb * (shadow_factor * nl * m.detail_params.x);
        let hemi = select(
            frame.ambient_fog.rgb,
            mix(frame.ground.rgb, frame.shade.rgb, s.normal.z * 0.5 + 0.5),
            frame.shade.w > 0.0,
        );
        let amb = hemi * (m.factors.y + 0.22 * (1.0 - saturate(m.factors.y)));
        let interior = s.color * m.detail_tint_bump.rgb * (direct + amb + local_light);
        let env_col = select(
            vec3f(0.0),
            textureSampleLevel(cube_ext, clamp_sampler, r_vec, 0.0).rgb * m.rim.rgb * m.env_params.x,
            (m.extra_flags.x & 8u) != 0u,
        );
        let has_env = frame.shade.w > 0.0;
        let spec_dir = select(frame.light.xyz, frame.specular_direction.xyz, has_env);
        let spec_col = select(frame.sun_exposure.rgb, frame.specular.rgb, has_env);
        let r_dot_l = saturate(dot(spec_dir, r_vec));
        let spec_pow = select(0.0, pow(max(r_dot_l, 1e-6), s.exponent), r_dot_l > 0.0);
        let spec_gain = s.specular / (vec3f(1.0) + s.specular * 0.12);
        let spec = spec_col * spec_gain * (spec_pow * shadow_factor * 0.16);
        let rim_dark = mix(0.38, 1.0, pow(nv, 0.35));
        color = (interior + env_col * (0.34 + 0.36 * fres) + spec) * rim_dark;
    } else if m.flags.x != 0u {
        var extra_light = local_light;
        if m.flags.x == 5u {
            let r_vec = reflect(-eye, s.normal);
            let nv = saturate(dot(s.normal, eye));
            let fres = saturate(
                m.env_params.w + (1.0 - m.env_params.w) * pow(max(1.0 - nv, 1e-6), max(m.env_params.z, 0.1)),
            );
            let ext_col = select(
                vec3f(0.0),
                textureSampleLevel(cube_ext, clamp_sampler, r_vec, 0.0).rgb * m.env_params.x,
                (m.extra_flags.x & 8u) != 0u,
            );
            let int_col = select(
                ext_col,
                textureSampleLevel(cube_int, clamp_sampler, -eye, 0.0).rgb * m.env_params.y,
                (m.extra_flags.x & 16u) != 0u,
            );
            extra_light += mix(int_col, ext_col, fres);
        }
        color = shade_global_lit(
            s.color,
            s.normal,
            eye,
            shadow_factor,
            s.specular,
            s.exponent,
            s.self_illum,
            s.bloom_mask,
            m.factors.y,
            extra_light,
            frame.shade.w > 0.0,
            frame.light.xyz,
            frame.sun_exposure.rgb,
            frame.shade_unscaled.w,
            frame.ambient_fog.rgb,
            frame.ambient_direction.xyz,
            frame.ambient_direction.w,
            frame.shade.rgb,
            frame.ground.rgb,
            frame.specular.rgb,
            frame.specular_direction.xyz,
            frame.spec_sky.x,
        );
        if m.flags.x == 2u {
            let has_env = frame.shade.w > 0.0;
            let spec_dir = select(frame.light.xyz, frame.specular_direction.xyz, has_env);
            let spec_col = select(frame.sun_exposure.rgb, frame.specular.rgb, has_env);
            let spec_scalar = max(s.specular.x, max(s.specular.y, s.specular.z));
            bloom_rgb = global_lit_bloom(
                s.color,
                s.normal,
                eye,
                spec_scalar,
                s.exponent,
                s.self_illum,
                s.bloom_mask,
                frame.ambient_unscaled.w,
                spec_dir,
                spec_col,
            );
        }
    }
    if frame.time.z > 0.5 && i.world.z < frame.time.y { discard; }
    let owner = slots[i.owner];
    if base.a < cut_of(owner, m) { discard; }
    let is_opaque = m.lookups.w == 1u;
    let is_additive = m.lookups.w == 2u;
    var alpha = select(base.a, 1.0, is_opaque);
    if (m.extra_flags.x & 64u) != 0u && !is_opaque {
        let tint_a = i.tint.a * m.tint.a;
        let translucency = select(0.0, saturate(base.a / tint_a), tint_a > 1e-4);
        let nv = saturate(dot(s.normal, eye));
        let fres = saturate(
            m.env_params.w + (1.0 - m.env_params.w) * pow(max(1.0 - nv, 1e-6), max(m.env_params.z, 0.1)),
        );
        let body = mix(m.detail_params.y, m.detail_params.z, 1.0 - translucency) * m.detail_params.w;
        alpha = saturate(mix(body, 0.94, fres)) * tint_a;
    }
    if (m.flags.x == 0u || m.flags.x == 2u) && !is_opaque && m.hero.w > 0.0 {
        alpha *= pow(max(abs(dot(s.normal, eye)), 1e-6), m.hero.w);
    }
    let pixel = finish(owner, vec4f(color, alpha), s.normal, eye, frame.light.xyz);
    if pixel.a <= 0.0 { discard; }
    if is_opaque {
        let left = select(pixel.a, ground_alpha(s.normal), is_ground);
        return Pixel(vec4f(pixel.rgb, left), owner.outline, vec4f(bloom_rgb, 1.0));
    }
    let cam_eye = vec3f(frame.eye.xyz) / 65536.0;
    var fog_f = 0.0;
    if frame.shade.w > 0.0 {
        fog_f = distance_fog_factor(
            cam_eye,
            i.world,
            frame.fog.w,
            frame.veil.w,
            frame.ground.w,
            frame.specular_direction.w,
            frame.sky.w,
        );
    }
    if is_additive {
        let lit = pixel.rgb * visibility * (1.0 - fog_f);
        return Pixel(vec4f(lit, pixel.a), owner.outline, vec4f(0.0));
    }
    var lit = apply_fow_transfer(
        pixel.rgb,
        visibility,
        frame.ambient_fog.w,
        frame.veil.rgb,
        frame.spec_sky.z,
    );
    if frame.shade.w > 0.0 {
        lit = mix(lit, frame.fog.rgb, fog_f);
    }
    return Pixel(vec4f(lit, pixel.a), owner.outline, vec4f(0.0));
}

@fragment fn world_fragment(i: Interpolants, @builtin(front_facing) front: bool) -> Pixel {
    return shade_surface(i, front, false);
}

// What is solid of the map.
@fragment fn ground_fragment(i: Interpolants, @builtin(front_facing) front: bool) -> Pixel {
    return shade_surface(i, front, true);
}

@fragment fn reflect_fragment(i: Interpolants, @builtin(front_facing) front: bool) -> @location(0) vec4f {
    return shade_surface(i, front, false).color;
}
