@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> rows: array<GpuParticle>;
@group(0) @binding(2) var<storage, read> sampled: array<GpuSprite>;
@group(0) @binding(3) var clamp_sampler: sampler;
@group(0) @binding(4) var sight: texture_2d<f32>;
@group(0) @binding(5) var repeat_sampler: sampler;
@group(0) @binding(6) var scene_depth: texture_depth_2d;
@group(1) @binding(0) var image: texture_2d_array<f32>;
@group(1) @binding(1) var<uniform> style: GpuSpriteStyle;
// One row a sequence (first frame's row, frames, clamped), then two a frame: its texture cell and
// the share of the cell that shows anything.
@group(1) @binding(2) var<storage, read> sheet: array<vec4f>;
@group(1) @binding(3) var layer_image: texture_2d_array<f32>;
@group(1) @binding(4) var<storage, read> layer_sheet: array<vec4f>;

// Matches `SpriteOrientation`.
const SCREEN_Z = 1u;
const WORLD_Z = 2u;
const PARTICLE_NORMAL = 3u;
const SCREEN_TO_NORMAL = 4u;

const SHAPE_TRAIL = 1u;
const SHAPE_ROPE = 2u;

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

fn has(switch_bit: u32) -> bool {
    return (style.flags.y & switch_bit) != 0u;
}

struct SpriteOut {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
    @location(1) tint: vec4f,
    @location(2) fog_uv: vec2f,
    @location(3) world: vec3f,
    @location(4) @interpolate(flat) cell: vec4f,
    @location(5) @interpolate(flat) next_cell: vec4f,
    @location(6) @interpolate(flat) frame_blend: f32,
    @location(7) @interpolate(flat) layer_cell: vec4f,
    @location(8) @interpolate(flat) layer_next_cell: vec4f,
    @location(9) @interpolate(flat) layer_frame_blend: f32,
}

// Where a texture shows two frames of its sheet.
struct Cells {
    current: vec4f,
    next: vec4f,
    // The share of a whole card that either of them needs.
    crop: vec4f,
    blend: f32,
}

// A vertex before the camera: where it is, its place in the texture (U across, V along), and the
// particle's linear colour there.
struct Corner {
    world: vec3f,
    // The point of the particle, trail or rope it belongs to, whose sight it shares.
    anchor: vec3f,
    uv: vec2f,
    tint: vec4f,
}

// Alpha and radius scales by how much of the draw's proxy is in sight.
var<private> dimming: vec2f = vec2f(1.0);

fn eye() -> vec3f {
    return vec3f(frame.eye.xyz) / 65536.0;
}

fn unit(v: vec3f, fallback: vec3f) -> vec3f {
    let size = length(v);
    return select(fallback, v / max(size, 1e-6), size > 1e-6);
}

fn place_of(i: u32) -> vec4f {
    let p = vec4f(sampled[i].center_radius) / 65536.0;
    return vec4f(p.xyz, p.w * style.scales.y * dimming.y);
}

fn tint_of(i: u32, scale: vec3f) -> vec4f {
    let row = rows[i];
    var rgb = row.color_alpha.rgb * scale;
    if has(SPRITE_GAMMA) {
        rgb = srgb_to_linear_rgb(rgb);
    }
    let alpha = saturate(row.color_alpha.a * row.normal_alpha2.w * style.scales.z * dimming.x);
    return vec4f(rgb * style.scales.w, alpha);
}

fn sheet_row(of_layer: bool, row: u32) -> vec4f {
    if of_layer {
        return layer_sheet[row];
    }
    return sheet[row];
}

// A particle has a sequence number for each texture. A sequence plays once every 1 / rate seconds
// unless the rate counts its frames.
fn cells_of(i: u32, of_layer: bool) -> Cells {
    let sequences = select(style.sheet.x, style.sheet.w, of_layer);
    if sequences == 0u {
        return Cells(style.rect, style.rect, vec4f(0.0, 0.0, 1.0, 1.0), 0.0);
    }
    let wanted = select(rows[i].sequence_lifetime.x, rows[i].sequence_lifetime.y, of_layer);
    let sequence = sheet_row(of_layer, select(0u, wanted, wanted < sequences));
    let frames = sequence.y;
    let clamped = sequence.z != 0.0;
    var at = max(rows[i].velocity_age.w * style.clock.z, 0.0);
    if !has(SPRITE_FRAMES_A_SECOND) {
        at *= frames;
    }
    at = select(at - floor(at / frames) * frames, min(at, frames - 1.0), clamped);
    let current = min(floor(at), frames - 1.0);
    let following = select((current + 1.0) % frames, min(current + 1.0, frames - 1.0), clamped);
    let here = u32(sequence.x + 2.0 * current);
    let ahead = u32(sequence.x + 2.0 * following);
    let blended = has(SPRITE_BLEND_FRAMES);
    let cell = sheet_row(of_layer, here);
    let next_cell = sheet_row(of_layer, ahead);
    let crop = sheet_row(of_layer, here + 1u);
    let next_crop = sheet_row(of_layer, ahead + 1u);
    let both = vec4f(min(crop.xy, next_crop.xy), max(crop.zw, next_crop.zw));
    let drawn = select(crop, both, blended);
    let mirrored = style.sheet.y != 0u;
    return Cells(
        select(cell, cell.zyxw, mirrored),
        select(next_cell, next_cell.zyxw, mirrored),
        select(drawn, vec4f(1.0 - drawn.z, drawn.y, 1.0 - drawn.x, drawn.w), mirrored),
        select(0.0, at - current, blended),
    );
}

// Moves a corner of a card in to the edge of the part that shows anything. `uv` is the corner's
// place on the whole card, before the texture is scaled over it.
fn trimmed(uv: vec2f, crop: vec4f) -> vec2f {
    let here = (uv - 0.5) * style.base_uv.xy + style.base_uv.zw;
    let across = (1.0 - 2.0 * uv) * style.base_uv.xy;
    let edge = select(crop.zw, crop.xy, across >= vec2f(0.0));
    let share = saturate((edge - here) * across / max(across * across, vec2f(1e-12)));
    return mix(uv, 1.0 - uv, share);
}

// A card shrinks to nothing between two shares of its distance to the camera, and never gets
// smaller or larger than two others.
fn limited(place: vec4f) -> vec2f {
    if !has(SPRITE_LIMITS) {
        return vec2f(place.w, 1.0);
    }
    let view = distance(eye(), place.xyz);
    let start = style.limits.y * view;
    let end = style.limits.z * view;
    let fade = select(1.0, saturate((end - place.w) / max(end - start, 1e-6)), place.w > start);
    return vec2f(clamp(place.w, style.limits.x * view, max(style.limits.w, style.limits.x) * view), fade);
}

fn card(i: u32, corner: vec2f, crop: vec4f) -> Corner {
    let row = rows[i];
    let place = place_of(i);
    let sized = limited(place);
    let s = sin(row.angles.x);
    let c = cos(row.angles.x);
    let uv = trimmed(corner * vec2f(0.5, -0.5) + 0.5, crop);
    let offset = mat2x2f(c, s, -s, c) * ((uv - 0.5) * vec2f(2.0, -2.0)) * sized.x;
    let orientation = style.flags.x & 255u;
    let normal = unit(row.normal_alpha2.xyz, vec3f(0.0, 0.0, 1.0));
    let camera = transpose(frame.camera);
    var right = vec3f(1.0, 0.0, 0.0);
    var up = vec3f(0.0, 1.0, 0.0);
    if orientation == PARTICLE_NORMAL {
        let reference = select(vec3f(0.0, 0.0, 1.0), vec3f(0.0, 1.0, 0.0), abs(normal.z) > 0.99);
        right = normalize(cross(reference, normal));
        up = cross(normal, right);
    } else if orientation == SCREEN_Z || orientation == SCREEN_TO_NORMAL {
        // The card keeps to the axis and turns about it to face the camera.
        up = select(vec3f(0.0, 0.0, 1.0), normal, orientation == SCREEN_TO_NORMAL);
        let reference = select(vec3f(0.0, 0.0, 1.0), vec3f(0.0, 1.0, 0.0), abs(up.z) > 0.99);
        let toward_eye = cross(camera[0].xyz, camera[1].xyz);
        right = unit(cross(up, toward_eye), normalize(cross(reference, up)));
    } else if orientation != WORLD_Z {
        right = unit(camera[0].xyz, right);
        up = unit(camera[1].xyz, up);
    }
    return Corner(
        place.xyz + right * offset.x + up * offset.y,
        place.xyz,
        uv,
        tint_of(i, style.tint.rgb) * sized.y,
    );
}

// V runs from 0 at the head to 1 at the tail. The sides lose their empty borders, the ends keep
// theirs.
fn trail(i: u32, corner: vec2f, crop: vec4f) -> Corner {
    let row = rows[i];
    let place = place_of(i);
    let travel = place.xyz - row.previous_length.xyz;
    var velocity = travel;
    if !has(SPRITE_PER_STEP) {
        // A particle born within the step has moved for its age alone.
        let step = min(style.clock.y, row.velocity_age.w);
        velocity = select(row.velocity_age.xyz, travel / max(step, 1e-6), step > 0.0 && any(travel != vec3f(0.0)));
    }
    let speed = length(velocity);
    let grown = select(1.0, saturate(row.velocity_age.w / max(style.line.w, 1e-6)), style.line.w > 0.0);
    let reach = clamp(speed * row.previous_length.w * style.line.z, style.line.x, max(style.line.y, style.line.x)) * grown;
    if speed <= 0.0 || reach <= 0.0 {
        return Corner(place.xyz, place.xyz, vec2f(0.0), vec4f(0.0));
    }
    let direction = velocity / speed;
    let along = corner.y * 0.5 + 0.5;
    let center = place.xyz + direction * reach * (style.ends.y + along - 1.0);
    let radius = min(place.w, reach * style.ends.x) * mix(style.ends.w, style.ends.z, along);
    let facing = select(eye() - center, vec3f(0.0, 0.0, 1.0), (style.flags.x & 255u) == WORLD_Z);
    let side = unit(cross(direction, facing), vec3f(0.0));
    let across = trimmed(vec2f(corner.x * 0.5 + 0.5, 0.5), crop).x;
    return Corner(
        center + side * radius * (across * 2.0 - 1.0),
        center,
        vec2f(across, 1.0 - along),
        mix(tint_of(i, style.tail.rgb) * vec4f(1.0, 1.0, 1.0, style.tail.a), tint_of(i, style.tint.rgb), along),
    );
}

// The row of a rope's knot. An open rope repeats its ends, a closed one goes around.
fn knot(k: i32) -> u32 {
    let count = i32(style.flags.w);
    let wrapped = select(clamp(k, 0, count - 1), (k + count) % count, has(SPRITE_CLOSED));
    return style.flags.z + u32(wrapped);
}

fn spline(a: vec4f, b: vec4f, c: vec4f, d: vec4f, t: f32) -> vec4f {
    return 0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t + (3.0 * b - a - 3.0 * c + d) * t * t * t);
}

fn spline_slope(a: vec3f, b: vec3f, c: vec3f, d: vec3f, t: f32) -> vec3f {
    return 0.5 * ((c - a) + 2.0 * (2.0 * a - 5.0 * b + 4.0 * c - d) * t + 3.0 * (3.0 * b - a - 3.0 * c + d) * t * t);
}

// V counts the texture's repeats along the rope from its oldest particle.
fn rope(i: u32, piece: u32, corner: vec2f) -> Corner {
    let k = i32(i - style.flags.z);
    let from_row = knot(k);
    let to_row = knot(k + 1);
    let a = place_of(knot(k - 1));
    let b = place_of(from_row);
    let c = place_of(to_row);
    let d = place_of(knot(k + 2));
    let pieces = max(style.flags.x >> 16u, 1u);
    let t = (f32(piece) + corner.y * 0.5 + 0.5) / f32(pieces);
    let place = spline(a, b, c, d, t);
    var passed = 0.0;
    for (var n = 0; n < k; n++) {
        passed += distance(place_of(knot(n)).xyz, place_of(knot(n + 1)).xyz);
    }
    let orientation = style.flags.x & 255u;
    var facing = eye() - place.xyz;
    if orientation == PARTICLE_NORMAL {
        facing = mix(rows[from_row].normal_alpha2.xyz, rows[to_row].normal_alpha2.xyz, t);
    } else if orientation == WORLD_Z {
        facing = vec3f(0.0, 0.0, 1.0);
    }
    let slope = spline_slope(a.xyz, b.xyz, c.xyz, d.xyz, t);
    let side = unit(cross(slope, facing), vec3f(0.0));
    return Corner(
        place.xyz + side * max(place.w, 0.0) * corner.x,
        place.xyz,
        vec2f(corner.x * 0.5 + 0.5, (passed + distance(b.xyz, c.xyz) * t + style.line.y) * style.line.x),
        mix(tint_of(from_row, style.tint.rgb), tint_of(to_row, style.tint.rgb), t),
    );
}

fn clip_of(world: vec3f) -> vec4f {
    let clip = frame.camera * vec4f(world, 1.0);
    if has(SPRITE_IGNORE_DEPTH) {
        return vec4f(clip.xy, 0.0, clip.w);
    }
    if style.clock.w == 0.0 {
        return clip;
    }
    let biased = frame.camera * vec4f(world + unit(eye() - world, vec3f(0.0)) * style.clock.w, 1.0);
    return vec4f(clip.xy, max(clip.w * biased.z / biased.w, min(0.001, clip.z)), clip.w);
}

// Cells a side of the grid a proxy is looked for in, and the fewest pixels from its middle to a side.
const PROXY_CELLS = 6u;
const PROXY_LEAST_PIXELS = 1.77;

// The share of the draw's proxy that nothing stands before: a square facing the camera, a radius
// in front of its point. What is off the screen is out of sight.
fn share_in_sight() -> f32 {
    let toward_eye = unit(eye() - style.proxy.xyz, vec3f(0.0));
    let middle = frame.camera * vec4f(style.proxy.xyz + toward_eye * (style.proxy.w + style.sight_range.z), 1.0);
    if middle.w <= 0.0 {
        return 0.0;
    }
    let camera = transpose(frame.camera);
    let half_side = style.proxy.w * sqrt(0.5);
    let screen = vec2f(textureDimensions(scene_depth));
    let to_pixels = vec2f(0.5, -0.5) * screen / middle.w;
    let across = (frame.camera * vec4f(unit(camera[0].xyz, vec3f(0.0)) * half_side, 0.0)).xy * to_pixels;
    let up = (frame.camera * vec4f(unit(camera[1].xyz, vec3f(0.0)) * half_side, 0.0)).xy * to_pixels;
    let enlarged = max(1.0, PROXY_LEAST_PIXELS / max(length(across), 1e-6));
    var seen = 0u;
    for (var n = 0u; n < PROXY_CELLS * PROXY_CELLS; n++) {
        let cell = (vec2f(vec2u(n % PROXY_CELLS, n / PROXY_CELLS)) + 0.5) * 2.0 / f32(PROXY_CELLS) - 1.0;
        let pixel = middle.xy * to_pixels + 0.5 * screen + (across * cell.x + up * cell.y) * enlarged;
        if all(pixel >= vec2f(0.0)) && all(pixel < screen) {
            let nearest = textureLoad(scene_depth, vec2u(pixel), 0);
            seen += select(0u, 1u, middle.z <= nearest * middle.w);
        }
    }
    return f32(seen) / f32(PROXY_CELLS * PROXY_CELLS);
}

@vertex fn billboard(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> SpriteOut {
    let corner = array(vec2f(-1, 1), vec2f(-1, -1), vec2f(1, -1), vec2f(1, -1), vec2f(1, 1), vec2f(-1, 1))[v % 6u];
    let shape = (style.flags.x >> 8u) & 255u;
    let cells = cells_of(i, false);
    var layer_cells = cells;
    if has(SPRITE_LAYER) {
        layer_cells = cells_of(i, true);
    }
    if style.proxy.w > 0.0 {
        let range = style.sight_range.xy;
        let share = saturate((share_in_sight() - range.x) / max(range.y - range.x, 1e-6));
        dimming = mix(style.sight_scales.xy, style.sight_scales.zw, share);
    }
    var at: Corner;
    if shape == SHAPE_TRAIL {
        at = trail(i, corner, cells.crop);
    } else if shape == SHAPE_ROPE {
        at = rope(i, v / 6u, corner);
    } else {
        at = card(i, corner, cells.crop);
    }
    return SpriteOut(
        clip_of(at.world),
        at.uv,
        at.tint,
        (at.anchor.xy - frame.fog_bounds.xy) / frame.fog_bounds.zw,
        at.world,
        cells.current,
        cells.next,
        cells.blend,
        layer_cells.current,
        layer_cells.next,
        layer_cells.blend,
    );
}

fn cell_texel(source: texture_2d_array<f32>, uv: vec2f, cell: vec4f, dx: vec2f, dy: vec2f) -> vec4f {
    let size = cell.zw - cell.xy;
    if ((style.flags.x >> 8u) & 255u) == SHAPE_ROPE && all(size == vec2f(1.0)) {
        return textureSampleGrad(source, repeat_sampler, uv, 0, dx, dy);
    }
    return textureSampleGrad(source, clamp_sampler, cell.xy + saturate(uv) * size, 0, dx * size, dy * size);
}

// The texture's scale is about its centre.
fn texel(
    source: texture_2d_array<f32>,
    transform: vec4f,
    card_uv: vec2f,
    cell: vec4f,
    next_cell: vec4f,
    frame_blend: f32,
) -> vec4f {
    let uv = (card_uv - 0.5) * transform.xy + transform.zw;
    let dx = dpdx(uv);
    let dy = dpdy(uv);
    let current = cell_texel(source, uv, cell, dx, dy);
    let next = cell_texel(source, uv, next_cell, dx, dy);
    let color = mix(current, next, frame_blend);
    return select(color, vec4f(linear_to_srgb_rgb(color.rgb), color.a), has(SPRITE_MOD2X));
}

// The stock sprite card's channel mixes, in its order. `none` is what a channel the texture does
// not give leaves the layers under it with.
fn channels(kind: u32, c: vec4f, none: f32) -> vec4f {
    let luminance = dot(c.rgb, vec3f(0.299, 0.587, 0.114));
    switch kind {
        case 0u: { return vec4f(c.rgb, none); }
        case 2u: { return vec4f(vec3f(none), c.a); }
        case 4u: { return vec4f(mix(vec3f(1.0), c.rgb, c.a), 1.0); }
        case 5u: { return vec4f(mix(vec3f(1.0), c.rgb, luminance), 1.0); }
        case 6u: { return vec4f(c.rgb, luminance); }
        case 7u: { return vec4f(vec3f(none), luminance); }
        case 8u: { return vec4f(vec3f(1.0), luminance); }
        case 9u: { return vec4f(c.rrr, none); }
        case 10u: { return vec4f(c.ggg, none); }
        case 11u: { return vec4f(c.bbb, none); }
        case 12u: { return c.rrrr; }
        case 13u: { return c.gggg; }
        case 14u: { return c.bbbb; }
        default: { return c; }
    }
}

// The stock sprite card's layer blends, in its order.
fn layered(kind: u32, under: vec4f, over: vec4f) -> vec4f {
    switch kind {
        case 1u: { return under * over * 2.0; }
        case 2u: { return over; }
        case 3u: { return under + over; }
        case 4u: { return under - over; }
        case 5u: { return (under + over) * 0.5; }
        case 6u: { return vec4f(under.rgb * dot(over.rgb, vec3f(0.2125, 0.7154, 0.0721)), over.a); }
        default: { return under * over; }
    }
}

fn fog_share(world: vec3f) -> f32 {
    if frame.shade.w <= 0.0 || has(SPRITE_IGNORE_FOW) {
        return 0.0;
    }
    return distance_fog_factor(
        eye(),
        world,
        frame.fog.w,
        frame.veil.w,
        frame.ground.w,
        frame.specular_direction.w,
        frame.sky.w,
    );
}

fn painted(i: SpriteOut) -> vec4f {
    let mix_code = style.sheet.z;
    let under = texel(image, style.base_uv, i.uv, i.cell, i.next_cell, i.frame_blend);
    let over = texel(
        layer_image,
        style.layer_uv,
        i.uv,
        i.layer_cell,
        i.layer_next_cell,
        i.layer_frame_blend,
    );
    var surface = saturate(channels(mix_code & 255u, under, 1.0));
    if has(SPRITE_LAYER) {
        let blend = (mix_code >> 16u) & 255u;
        let part = channels((mix_code >> 8u) & 255u, over, select(1.0, 0.0, blend == 4u));
        surface = saturate(layered(blend, surface, part));
    }
    var color = surface.rgb * i.tint.rgb * style.scales.x;
    let alpha = surface.a * i.tint.a;
    if has(SPRITE_SATURATE) {
        color = saturate(color);
    }
    let sighted = select(textureSampleLevel(sight, clamp_sampler, i.fog_uv, 0.0).r, 1.0, has(SPRITE_IGNORE_FOW));
    let fog = fog_share(i.world);
    if has(SPRITE_MOD2X) {
        // Fog and unseen ground draw it toward the grey that leaves what is behind alone.
        let grey = vec3f(0.5);
        let modulated = mix(grey, mix(grey, color, i.tint.rgb), alpha);
        return vec4f(mix(grey, modulated, sighted * (1.0 - fog)), alpha);
    }
    // Premultiplied. Light a particle adds fades toward black in fog, what it covers takes the
    // fog's colour.
    let coverage = style.tint.w;
    let covered = alpha * abs(coverage);
    let light = color * mix(alpha, 1.0, saturate(-coverage));
    return vec4f(light * (1.0 - fog) + frame.fog.rgb * fog * covered, covered) * sighted;
}

@fragment fn paint(i: SpriteOut) -> @location(0) vec4f {
    return painted(i);
}

// What a particle gives the bloom, which has no depth of its own: a quarter of the scene across,
// each of its pixels is hidden by the first of the sixteen it stands for.
@fragment fn shine(i: SpriteOut) -> @location(0) vec4f {
    let light = painted(i);
    if i.clip.z > textureLoad(scene_depth, 4u * vec2u(i.clip.xy), 0) {
        discard;
    }
    return saturate(light);
}
