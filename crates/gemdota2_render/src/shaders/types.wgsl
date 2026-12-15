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
    encode_srgb: u32,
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
    height_fog_color: vec4f,
    height_fog_params: vec4f,
    height_fog_layers: vec4f,
    height_fog_scroll: vec4f,
    cloud_params: vec4f,
    cloud_dirs: vec4f,
    counts: vec4u,
}

struct GpuPointLight {
    origin_radius: vec4f,
    color_pad: vec4f,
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

struct GpuBone {
    x: vec4i,
    y: vec4i,
    z: vec4i,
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
    return vec4f(linear, 1.0);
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

fn display(linear: vec3f, encode_srgb: u32) -> vec3f {
    if encode_srgb == 0u { return linear; }
    let c = max(linear, vec3f(0.0));
    return select(1.055 * pow(max(c, vec3f(1e-6)), vec3f(1.0 / 2.4)) - 0.055, 12.92 * c, c <= vec3f(0.0031308));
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
struct GpuSprite {
    center_radius: vec4i,
    identity: vec4u,
}

struct GpuSpriteStyle {
    rect: vec4f,
    scales: vec4f,
    flags: vec4u,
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
    let ratio = dist / r;
    let win = max(1.0 - ratio * ratio, 0.0);
    let atten = (win * win) / (1.0 + 4.0 * ratio * ratio);
    return pl.color_pad.rgb * (ndl * atten);
}
