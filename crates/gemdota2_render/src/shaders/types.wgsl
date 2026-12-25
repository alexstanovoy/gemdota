struct GpuFrame {
    camera: mat4x4f,
    inv_camera: mat4x4f,
    light_camera: mat4x4f,
    eye: vec4i,
    light: vec4f,
    sun_exposure: vec4f,
    ambient_fog: vec4f,
    fog_bounds: vec4f,
    planes: array<vec4i, 12>,
    fraction: u32,
    is_unlit: u32,
    viewport: vec2f,
    time: vec4f,
    sky: vec4f,
    ambient_direction: vec4f,
    shade: vec4f,
    ground: vec4f,
    specular: vec4f,
    specular_direction: vec4f,
    fog: vec4f,
    veil: vec4f,
    ambient_unscaled: vec4f,
    shade_unscaled: vec4f,
    spec_sky: vec4f,
    camera_forward: vec4f,
    height_fog_color: vec4f,
    height_fog_params: vec4f,
    height_fog_layers: vec4f,
    height_fog_scroll: vec4f,
    cloud_params: vec4f,
    cloud_dirs: vec4f,
    counts: vec4u,
    sim_offset: vec4f,
}

struct GpuPointLight {
    origin_radius: vec4f,
    color_falloff: vec4f,
}

struct GpuSlot {
    start_pos: vec4i,
    end_pos: vec4i,
    rotation_from: vec4f,
    rotation_to: vec4f,
    scale: vec2f,
    palette: u32,
    live: u32,
    outline: vec4f,
    status: vec4f,
    response: vec4f,
    tint: vec4f,
}

// `GpuSlot::response.x`, past those of `Finish`: a status effect paints the body and `y` is the number
// of its look, or an effect draws it and what is less opaque than `y` is not there.
const RESPONSE_PAINTED = 5u;
const RESPONSE_CUT = 6u;

// The side of a table of colours by which a status effect changes those of a body.
const WARP_SIDE: u32 = 16u;

// What a status effect paints a body with, by the parameters of `hero.vfx`.
struct GpuStatusLook {
    // The layers of its table of colours and of its picture, and how that is blended in.
    layers: vec4u,
    // Of the table and of the picture, then the ambient light and how much is metal at least.
    weights: vec4f,
    // Along X and Y how the picture is turned and scaled, then how much of the color of the shine is
    // not the body's own at least, and the most of the picture one look at it may take in.
    detail: vec4f,
    // The color of the rims, and how much shines at least.
    rim: vec4f,
    // The color of the shine, and how strong it is.
    specular: vec4f,
    // The exponent and its least share, how strong the rims are, and how much gives light of its own at
    // least.
    shine: vec4f,
    // Of the cube map, and how much shows at least of the table that the light goes through.
    surroundings: vec4f,
}

struct GpuBone {
    x: vec4i,
    y: vec4i,
    z: vec4i,
}

struct GpuWearableLink {
    header: vec4u,
    delta_x: vec4i,
    delta_y: vec4i,
    delta_z: vec4i,
}

struct GpuMaterial {
    uv_transform:array<vec4f,4>,
    terrain_tint:array<vec4f,4>,
    indices:vec4u,
    water:array<vec4f,8>,
    terrain_secondary:array<vec4f,4>,
    terrain_scroll:array<vec4f,4>,
    terrain_normal:array<vec4f,4>,
    terrain_spec_uv:array<vec4f,4>,
    terrain_spec_layers:vec4u,
    hero:vec4f,
    detail_params:vec4f,
    detail_uv:vec4f,
    detail_tint_bump:vec4f,
    env_params:vec4f,
    uv_detail:vec4f,
    tint: vec4f,
    secondary_cutoff: vec4f,
    specular_exponent: vec4f,
    rim: vec4f,
    emission: vec4f,
    floors: vec4f,
    factors: vec4f,
    uv_main: vec4f,
    uv_masks: vec4f,
    uv_warps: vec4f,
    lookups: vec4u,
    layers: vec4u,
    flags: vec4u,
    // Switches, the layer of the detail texture, the bits of the scale mips are chosen by.
    extra_flags: vec4u,
}

struct GpuVertex {
    position: vec4i,
    normal: vec4f,
    tangent: vec4f,
    blend: vec4f,
    joints: vec4u,
    weights: vec4u,
    uv: vec2f,
    padding: vec2u,
    paint:vec4f,
    softness:vec4f,
}

struct GpuGradient {
    points: vec4f,
    params: vec4f,
    stops: array<vec4f, 8>,
    offsets: array<vec4f, 2>,
}

struct GpuQuad {
    filters: vec4f,
    top: vec4i,
    bottom: vec4i,
    clip: vec4i,
    uv: vec4f,
    tint: vec4f,
    radii: vec4f,
    border: vec4f,
    radial_clip: vec4f,
    mask_uv: vec4f,
    shadow_mask: vec4f,
    brush_rect: vec4f,
    flags: vec4u,
}

struct GpuClip {
    origin_radius: vec4f,
    edges: vec4f,
    radii: vec4f,
    flags: vec4u,
}

struct GpuBucket {
    first: u32,
    count: u32,
    output: u32,
    material: u32,
    near_squared: u32,
    far_squared: u32,
    plane_base: u32,
}

struct GpuDraw {
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    base_vertex: i32,
    first_instance: u32,
}

// Scale an unsigned distance by an inclusive Q0.16 fraction. The low half
// reaches at most 65535 * 65536. The result never exceeds distance.
fn fraction_of(distance: vec3u, alpha: vec3u) -> vec3u {
    let shift = vec3u(16u);
    return (distance >> shift) * alpha + (((distance & vec3u(65535u)) * alpha) >> shift);
}

fn origin(slot: GpuSlot, alpha: u32) -> vec3i {
    return interpolate_position(slot.start_pos.xyz, slot.end_pos.xyz, alpha);
}

fn unit(v: vec3f, fallback: vec3f) -> vec3f {
    let size = length(v);
    return select(fallback, v / max(size, 1e-6), size > 1e-6);
}

fn interpolate_position(a:vec3i,b:vec3i,alpha:u32) -> vec3i {
    // The engine uses an arithmetic right shift even on a negative
    // difference. Reverse the bracket for descending axes to floor exactly.
    let lo = bitcast<vec3u>(min(a, b));
    let hi = bitcast<vec3u>(max(a, b));
    let t = select(vec3u(65536u - alpha), vec3u(alpha), a <= b);
    return bitcast<vec3i>(lo + fraction_of(hi - lo, t));
}

fn facing(slot: GpuSlot, alpha: u32) -> i32 {
    let a = slot.end_pos.w & 65535;
    let b = slot.end_pos.w >> 16u;
    let delta = ((b - a + 32768) & 65535) - 32768;
    return (a + ((delta * i32(alpha)) >> 16u)) & 65535;
}

fn decode_color(color: vec4f, ycocg: bool) -> vec4f {
    if !ycocg { return color; }
    let scale = floor(color.b * 255.0 / 8.0) + 1.0;
    let chroma = (color.rg - 128.0 / 255.0) / scale;
    let rgb = saturate(color.aaa + vec3f(chroma.x - chroma.y, chroma.y, -chroma.x - chroma.y));
    let linear = select(pow((rgb + 0.055) / 1.055, vec3f(2.4)), rgb / 12.92, rgb <= vec3f(0.04045));
    // Packed colours are always in the middle of their range at least. Where all is zero there is no
    // picture yet, and what stands in for it must not show.
    return vec4f(linear, select(1.0, 0.0, all(color == vec4f(0.0))));
}

// Dota 2 build 7029 rational filmic tonemapper (`r_dota_tonemap = 1`).
fn dota_filmic(color: vec3f) -> vec3f {
    let x = 0.6 * clamp(color, vec3f(0.0), vec3f(65504.0));
    let mapped = (x * (15.8 * x + 2.12)) / (x * (1.2 * x + 5.92) + 1.9);
    return clamp(mapped, vec3f(0.0), vec3f(1.0));
}

fn distance_fog_factor(
    eye: vec3f,
    world: vec3f,
    fog_start: f32,
    fog_end: f32,
    fog_offset: f32,
    fog_exponent: f32,
    fog_max_density: f32,
) -> f32 {
    if fog_end <= fog_start || fog_max_density <= 0.0 {
        return 0.0;
    }
    let d = distance(eye, world);
    let t = saturate((d - (fog_start + fog_offset)) / (fog_end - fog_start));
    let factor = select(0.0, pow(max(t, 1e-6), fog_exponent), t > 0.0);
    return min(fog_max_density, factor);
}

// Eight 16-byte rows in gemdota2_particles::gpu::Particle order.
struct GpuParticle {
    identity: vec4u,
    position_radius: vec4f,
    previous_length: vec4f,
    velocity_age: vec4f,
    color_alpha: vec4f,
    normal_alpha2: vec4f,
    angles: vec4f,
    sequence_lifetime: vec4u,
}
// A particle at the instant it is drawn.
struct GpuSprite {
    center_radius: vec4i,
    // How far it is along its rope, then nothing.
    along: vec4f,
}

// One renderer's parameters. Lengths are in world units, times in seconds.
struct GpuSpriteStyle {
    // The texture cell of a page without a sheet.
    rect: vec4f,
    // Overbright, radius, alpha, and the vertex colour's gain.
    scales: vec4f,
    // Colour scale, and the blend's coverage.
    tint: vec4f,
    // Orientation | shape << 8 | rope pieces << 16, SPRITE_ switches, first row, row count.
    flags: vec4u,
    // Sequences, mirrored, base channels | layer channels << 8 | layer blend << 16, the layer's
    // sequences.
    sheet: vec4u,
    // Least radius, fade start, fade end, largest radius, as shares of the view distance.
    limits: vec4f,
    // System age, last step, sheet rate, depth bias.
    clock: vec4f,
    // Inverse scale and centred offset of the base texture, then of the layer.
    base_uv: vec4f,
    layer_uv: vec4f,
    // Trail: least length, most, scale, fade-in. Rope: 1 / texture length, texture offset. Decal:
    // how far down and up it reaches, 0 for as far as it is wide.
    line: vec4f,
    // Trail: radius to length, forward shift, head radius, tail radius. Decal: the opacity up to
    // which its texture shows, 0 for any, and the share that is left there.
    ends: vec4f,
    // Trail: colour scale and alpha at the tail.
    tail: vec4f,
    // The point whose sight scales the draw, and the radius of the square about it, 0 for none.
    proxy: vec4f,
    // How far between the scales the draw is with all of the square in sight. Then how far it is, which
    // the GPU fills in.
    sight: vec4f,
    // Alpha and radius with nothing of it in sight, then those it goes to.
    sight_scales: vec4f,
    // How far it bends the view, as a share of the picture, and how near to what is behind it a card
    // is gone and how far from that it is whole.
    bend: vec4f,
}

// `GpuSpriteStyle::flags`: the shapes, a card being 0, then the switches.
const SHAPE_TRAIL = 1u;
const SHAPE_ROPE = 2u;
const SHAPE_DECAL = 3u;
const SPRITE_IGNORE_FOW = 1u;
const SPRITE_MOD2X = 2u;
const SPRITE_SATURATE = 4u;
const SPRITE_GAMMA = 8u;
const SPRITE_IGNORE_DEPTH = 16u;
const SPRITE_CLOSED = 32u;
const SPRITE_PER_STEP = 64u;
const SPRITE_FRAMES_A_SECOND = 128u;
const SPRITE_BLEND_FRAMES = 256u;
const SPRITE_LIMITS = 512u;
const SPRITE_LAYER = 1024u;
const SPRITE_PROJECTED = 2048u;
const SPRITE_LIT = 4096u;
const SPRITE_BENDS = 8192u;
const SPRITE_FEATHERS = 16384u;

// `GpuSpriteStyle::sheet`: the last of stock's numbers for channel mixes, and for layer blends.
const LAST_TEXTURE_CHANNELS = 14u;
const LAST_LAYER_BLEND = 6u;

// What the map leaves for the alpha of a pixel says how far up its normal points, from this alpha
// where it does not to `UPRIGHT_ALPHA` where it points straight up. Units leave more than either.
const GROUND_ALPHA = 1.0;
const UPRIGHT_ALPHA = 1.5;

fn ground_alpha(normal: vec3f) -> f32 {
    return mix(GROUND_ALPHA, UPRIGHT_ALPHA, saturate(normal.z));
}

// The Q0.16 share of the last step at which particle rows are drawn.
struct GpuMotion {
    fraction: vec4u,
}

struct GpuBlurParams {
    direction_radius: vec4f,
    uv_bounds: vec4f,
    exposure_flags: vec4f,
}

struct GpuPortraitBg {
    tint_tl: vec4f,
    tint_tr: vec4f,
    tint_br: vec4f,
    tint_bl: vec4f,
    flags: vec4f,
    second: vec4f,
    first_uv: vec4f,
    second_uv: vec4f,
}

fn rotate(q: vec4f, p: vec3f) -> vec3f {
    return p + 2.0 * cross(q.xyz, cross(q.xyz, p) + q.w * p);
}

fn decode_normal(value: vec4f, packing: u32) -> vec3f {
    if packing == 1u { return value.xyz * 2.0 - 1.0; }
    if packing == 4u {
        let h = vec2f(value.r + value.g - 256.0 / 255.0, value.r - value.g);
        return vec3f(h, 1.0 - abs(h.x) - abs(h.y));
    }
    let xy = select(value.rg, value.ag, packing == 3u) * 2.0 - 1.0;
    return vec3f(xy, sqrt(max(1.0 - dot(xy, xy), 0.0)));
}

fn decode_oct(p: vec2f) -> vec3f {
    var v = vec3f(p.x, p.y, 1.0 - abs(p.x) - abs(p.y));
    if v.z < 0.0 {
        let folded = (1.0 - abs(v.yx)) * select(vec2f(-1.0), vec2f(1.0), v.xy >= vec2f(0.0));
        v = vec3f(folded.x, folded.y, v.z);
    }
    return normalize(v);
}

fn decode_tangent_oct(packed: vec2i) -> vec4f {
    let sign_bit = (packed.x & 1) != 0;
    let qx = packed.x >> 1u;
    let p = vec2f(f32(qx) / 16383.0, f32(packed.y) / 32767.0);
    return vec4f(decode_oct(p), select(1.0, -1.0, sign_bit));
}

fn srgb_to_linear_rgb(c: vec3f) -> vec3f {
    let s = clamp(c, vec3f(0.0), vec3f(1.0));
    return select(
        pow(max((s + 0.055) / 1.055, vec3f(1e-6)), vec3f(2.4)),
        s / 12.92,
        s <= vec3f(0.04045),
    );
}

fn linear_to_srgb_rgb(c: vec3f) -> vec3f {
    let l = clamp(c, vec3f(0.0), vec3f(1.0));
    return select(
        1.055 * pow(max(l, vec3f(1e-6)), vec3f(1.0 / 2.4)) - 0.055,
        12.92 * l,
        l <= vec3f(0.0031308),
    );
}

fn point_light_irradiance(world: vec3f, normal: vec3f, pl: GpuPointLight) -> vec3f {
    let r = pl.origin_radius.w;
    if r <= 0.0 {
        return vec3f(0.0);
    }
    let delta = pl.origin_radius.xyz - world;
    let dist_sq = dot(delta, delta);
    let r_sq = r * r;
    if dist_sq >= r_sq {
        return vec3f(0.0);
    }
    let dist = sqrt(max(dist_sq, 1e-6));
    let ndl = saturate(dot(normal, delta / dist));
    let atten = smoothstep(0.0, max(pl.color_falloff.w, 1e-4), saturate((r - dist) / r));
    return pl.color_falloff.rgb * (ndl * atten);
}

fn slot_rotation(slot: GpuSlot, fraction: u32) -> vec4f {
    let t = f32(fraction) / 65536.0;
    var rotation = normalize(mix(slot.rotation_from, slot.rotation_to, t));
    let yaw = facing(slot, fraction);
    if yaw != 0 {
        let half_angle = f32(yaw) * (3.141592653589793 / 65536.0);
        let twist = rotation * cos(half_angle);
        rotation = twist + vec4f(-rotation.y, rotation.x, rotation.w, -rotation.z) * sin(half_angle);
    }
    return rotation;
}

fn slot_world_pos(slot: GpuSlot, fraction: u32, rotation: vec4f, local: vec3f) -> vec3f {
    let t = f32(fraction) / 65536.0;
    let scale = mix(slot.scale.x, slot.scale.y, t);
    return rotate(rotation, local * scale) + vec3f(origin(slot, fraction)) / 65536.0;
}

// How much of the sun reaches a point past whatever casts a shadow.
fn shadow_reach(
    world: vec3f,
    light_camera: mat4x4f,
    shadow: texture_depth_2d,
    compare: sampler_comparison,
) -> f32 {
    var vis = 1.0;
    let clip = light_camera * vec4f(world, 1.0);
    let p = clip.xyz / clip.w;
    let uv = p.xy * vec2f(0.5, -0.5) + 0.5;
    let inside = all(uv >= vec2f(0.0)) && all(uv <= vec2f(1.0)) && p.z >= 0.0 && p.z <= 1.0;
    if inside {
        let ref_z = max(p.z - 0.001, 0.0);
        let step = 1.0 / vec2f(textureDimensions(shadow));
        let corners = textureSampleCompareLevel(shadow, compare, uv + vec2f(step.x, step.y), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(-step.x, step.y), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(step.x, -step.y), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(-step.x, -step.y), ref_z);
        let edges = textureSampleCompareLevel(shadow, compare, uv + vec2f(step.x, 0.0), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(-step.x, 0.0), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(0.0, -step.y), ref_z)
            + textureSampleCompareLevel(shadow, compare, uv + vec2f(0.0, step.y), ref_z);
        let center = textureSampleCompareLevel(shadow, compare, uv, ref_z);
        vis = corners * 0.07490636 + edges * 0.1235955 + center * 0.2059925;
    }
    return vis;
}

// How much of it the clouds let through.
fn cloud_reach(
    world: vec3f,
    cloud_params: vec4f,
    cloud_dirs: vec4f,
    time_x: f32,
    clouds: texture_2d_array<f32>,
    repeat_sampler: sampler,
) -> f32 {
    let inv_s = cloud_params.x;
    if inv_s > 0.0 {
        let uv1 = world.xy * inv_s + cloud_dirs.xy * (cloud_params.y * inv_s * time_x);
        let uv2 = world.xy * inv_s + cloud_dirs.zw * (cloud_params.z * inv_s * time_x);
        let c1 = textureSampleLevel(clouds, repeat_sampler, uv1, 0u, 0.0).r;
        let c2 = textureSampleLevel(clouds, repeat_sampler, uv2, 0u, 0.0).g;
        return saturate(min(c1, c2));
    }
    return 1.0;
}

fn fow_visibility_5tap(sight: texture_2d<f32>, clamp_sampler: sampler, uv: vec2f) -> f32 {
    let center = textureSampleLevel(sight, clamp_sampler, uv, 0.0).r;
    let step = 1.0 / vec2f(textureDimensions(sight));
    let neighbors = textureSampleLevel(sight, clamp_sampler, uv + vec2f(step.x, 0.0), 0.0).r
        + textureSampleLevel(sight, clamp_sampler, uv - vec2f(step.x, 0.0), 0.0).r
        + textureSampleLevel(sight, clamp_sampler, uv + vec2f(0.0, step.y), 0.0).r
        + textureSampleLevel(sight, clamp_sampler, uv - vec2f(0.0, step.y), 0.0).r;
    let filtered = (center * 4.0 + neighbors) * 0.125;
    return mix(center, filtered, saturate(filtered * 1000.0));
}

fn apply_fow_transfer(
    lit: vec3f,
    visibility: f32,
    fog_light: f32,
    veil_rgb: vec3f,
    veil_darkness: f32,
) -> vec3f {
    if visibility >= 1.0 {
        return lit;
    }
    let lum = max(dot(lit, vec3f(0.3, 0.59, 0.11)), 0.0);
    let fow_scale = select(fog_light, veil_darkness * 0.035, veil_darkness > 0.0);
    let fow_tint = select(veil_rgb, veil_rgb * (veil_darkness * 0.6375), veil_darkness > 0.0);
    let fow_luma = max(pow(max(lum, 1e-6), 0.1), 0.5);
    let fogged = lit * fow_scale + fow_tint * fow_luma;
    return mix(fogged, lit, visibility);
}

fn shade_global_lit(
    diffuse_color: vec3f,
    n: vec3f,
    eye: vec3f,
    shadow_factor: f32,
    spec_mask_rgb: vec3f,
    spec_exp: f32,
    self_illum: f32,
    bloom_mask: f32,
    ambient_scale: f32,
    local_light: vec3f,
    has_env: bool,
    light_dir: vec3f,
    sun_rgb: vec3f,
    sun_scale: f32,
    amb_rgb: vec3f,
    amb_dir: vec3f,
    amb_shadow_amt: f32,
    shade_rgb: vec3f,
    ground_rgb: vec3f,
    spec_rgb_env: vec3f,
    spec_dir_env: vec3f,
    spec_indep: f32,
) -> vec3f {
    let nl = saturate(dot(n, light_dir));
    let reach = shadow_factor * nl;
    let direct = sun_rgb * reach;
    let luma_w = vec3f(0.2125, 0.7154, 0.0721);
    var indirect = amb_rgb;
    var spec_dir = light_dir;
    var spec_color = sun_rgb;
    if has_env {
        let amb1_desat = mix(amb_rgb, vec3f(dot(amb_rgb, luma_w)), bloom_mask);
        let hemi = mix(ground_rgb, shade_rgb, n.z * 0.5 + 0.5);
        let hemi_desat = mix(hemi, vec3f(dot(hemi, luma_w)), bloom_mask);
        let amb_shadow = mix(1.0, shadow_factor, amb_shadow_amt);
        let sky = amb1_desat * saturate(dot(n, amb_dir)) * amb_shadow;
        indirect = sky + hemi_desat * (1.0 - reach);
        spec_dir = spec_dir_env;
        spec_color = spec_rgb_env;
    }
    var spec_term = vec3f(0.0);
    if spec_exp > 0.0 {
        let r_dot_l = saturate(dot(spec_dir, reflect(-eye, n)));
        let spec_pow = select(0.0, pow(max(r_dot_l, 1e-6), spec_exp), r_dot_l > 0.0);
        spec_term = spec_color * spec_mask_rgb * spec_pow;
    }
    let indep = select(1.0, saturate(spec_indep), has_env);
    let albedo = diffuse_color + spec_term * (1.0 - indep);
    let indep_spec = select(
        spec_term * shadow_factor,
        spec_term * sun_scale * indep * shadow_factor,
        has_env,
    );
    let lit = albedo * (indirect * ambient_scale + direct + local_light) + indep_spec;
    return mix(lit, albedo, self_illum);
}

// Dota 2 build 7029 pre-fog bloom emission (`deferred_global_light` + `bloom.metal`).
fn global_lit_bloom(
    diffuse_color: vec3f,
    n: vec3f,
    eye: vec3f,
    spec_mask_scalar: f32,
    spec_exp: f32,
    self_illum: f32,
    bloom_mask: f32,
    bloom_scale: f32,
    spec_dir: vec3f,
    spec_color: vec3f,
) -> vec3f {
    if bloom_mask <= 0.0 || bloom_scale <= 0.0 {
        return vec3f(0.0);
    }
    var spec_scalar = 0.0;
    if spec_exp > 0.0 && spec_mask_scalar > 0.0 {
        let r_dot_l = saturate(dot(spec_dir, reflect(-eye, n)));
        spec_scalar = select(0.0, pow(max(r_dot_l, 1e-6), spec_exp), r_dot_l > 0.0) * spec_mask_scalar;
    }
    let spec_w = bloom_mask * saturate(spec_scalar);
    let spec_alpha = select(0.0, spec_w, spec_w >= 0.25);
    var out = spec_color * saturate(spec_alpha * bloom_scale);
    if self_illum > 0.0 {
        out += diffuse_color * saturate(self_illum * bloom_mask);
    }
    return out;
}

@vertex fn fullscreen(@builtin(vertex_index) index: u32) -> @builtin(position) vec4f {
    let triangle = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(triangle[index], 0.0, 1.0);
}
