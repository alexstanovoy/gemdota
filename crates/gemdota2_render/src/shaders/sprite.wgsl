@group(0) @binding(0) var<uniform> frame: GpuFrame;
@group(0) @binding(1) var<storage, read> rows: array<GpuParticle>;
@group(0) @binding(2) var<storage, read> sampled: array<GpuSprite>;
@group(0) @binding(3) var clamp_sampler: sampler;
@group(0) @binding(4) var sight: texture_2d<f32>;
@group(0) @binding(5) var repeat_sampler: sampler;
@group(0) @binding(6) var scene_depth: texture_depth_2d;
@group(0) @binding(7) var scene: texture_2d<f32>;
@group(0) @binding(8) var view_behind: texture_2d<f32>;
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
    // The centre of a decal and its radius. Its `uv` is the cosine and the sine of its turn.
    @location(10) @interpolate(flat) decal: vec4f,
    // How opaque what a decal shows of its texture is.
    @location(11) @interpolate(flat) middle: f32,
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

// The light of the map on what faces the eye from `world`, where nothing shades it.
fn daylight(world: vec3f) -> vec3f {
    let toward = normalize(eye() - world);
    return shade_global_lit(
        vec3f(1.0),
        toward,
        toward,
        1.0,
        vec3f(0.0),
        0.0,
        0.0,
        0.0,
        1.0,
        vec3f(0.0),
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
}

fn sheet_row(of_layer: bool, row: u32) -> vec4f {
    if of_layer {
        return layer_sheet[row];
    }
    return sheet[row];
}

fn second_number(i: u32) -> f32 {
    return bitcast<f32>(rows[i].sequence_lifetime.y);
}

// A particle has a sequence number for each texture. A sequence plays once every 1 / rate seconds
// unless the rate counts its frames.
fn cells_of(i: u32, of_layer: bool) -> Cells {
    let sequences = select(style.sheet.x, style.sheet.w, of_layer);
    if sequences == 0u {
        return Cells(style.rect, style.rect, vec4f(0.0, 0.0, 1.0, 1.0), 0.0);
    }
    let wanted = select(rows[i].sequence_lifetime.x, u32(max(second_number(i), 0.0)), of_layer);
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

// Which way the right side and the top of a card go that has not turned, as the stock sprite card
// has them.
fn axes_of(row: GpuParticle) -> mat2x3f {
    let normal = unit(row.normal_alpha2.xyz, vec3f(0.0, 0.0, 1.0));
    let camera = transpose(frame.camera);
    let screen = mat2x3f(
        unit(camera[0].xyz, vec3f(1.0, 0.0, 0.0)),
        unit(camera[1].xyz, vec3f(0.0, 1.0, 0.0)),
    );
    let ahead = cross(screen[1], screen[0]);
    switch style.flags.x & 255u {
        case WORLD_Z {
            // The top of what lies on the ground is to the east, where angles count from.
            return mat2x3f(vec3f(0.0, -1.0, 0.0), vec3f(1.0, 0.0, 0.0));
        }
        case PARTICLE_NORMAL {
            let lies = abs(normal.z) > 0.9;
            let across = select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), lies);
            let top = normalize(cross(normal, across));
            return mat2x3f(cross(normal, top), top);
        }
        case SCREEN_Z {
            // It stands upright, and is the narrower the steeper one looks down on it.
            let upright = vec3f(0.0, 0.0, 1.0);
            return mat2x3f(cross(upright, ahead), upright);
        }
        case SCREEN_TO_NORMAL {
            // It lies along its normal and turns about that to face the camera.
            return mat2x3f(normal, unit(cross(normal, ahead), screen[1]));
        }
        default {
            return screen;
        }
    }
}

fn card(i: u32, corner: vec2f, crop: vec4f) -> Corner {
    let row = rows[i];
    let place = place_of(i);
    let sized = limited(place);
    let uv = trimmed(corner * vec2f(0.5, -0.5) + 0.5, crop);
    let offset = (uv - 0.5) * vec2f(2.0, -2.0) * sized.x;
    let axes = axes_of(row);
    let roll = vec2f(cos(row.angles.x), sin(row.angles.x));
    let up = axes[1] * roll.x - axes[0] * roll.y;
    // A yaw turns it about its own top.
    let rolled = axes[0] * roll.x + axes[1] * roll.y;
    let right = rolled * cos(row.angles.z) + cross(up, rolled) * sin(row.angles.z);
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
    let has_moved = any(travel != vec3f(0.0));
    // One that nothing moves points the way it was thrown.
    var velocity = select(row.velocity_age.xyz * style.clock.y, travel, has_moved);
    if !has(SPRITE_PER_STEP) {
        // A particle born within the step has moved for its age alone.
        let step = min(style.clock.y, row.velocity_age.w);
        velocity = select(row.velocity_age.xyz, travel / max(step, 1e-6), step > 0.0 && has_moved);
    }
    let speed = length(velocity);
    let grown = select(1.0, saturate(row.velocity_age.w / max(style.line.w, 1e-6)), style.line.w > 0.0);
    let reach = clamp(speed * row.previous_length.w * style.line.z * grown, style.line.x, max(style.line.y, style.line.x));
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
    let passed = sampled[from_row].along.x;
    let orientation = style.flags.x & 255u;
    var facing = eye() - place.xyz;
    if orientation == PARTICLE_NORMAL {
        facing = mix(rows[from_row].normal_alpha2.xyz, rows[to_row].normal_alpha2.xyz, t);
    } else if orientation == WORLD_Z {
        facing = vec3f(0.0, 0.0, 1.0);
    }
    let slope = spline_slope(a.xyz, b.xyz, c.xyz, d.xyz, t);
    // The texture runs from right to left across a rope that lies flat, and from left to right
    // across one that turns to the eye.
    let turned = select(-1.0, 1.0, orientation == PARTICLE_NORMAL || orientation == WORLD_Z);
    let side = turned * unit(cross(facing, slope), vec3f(0.0));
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

// The part of the screen that what a decal may lie on is in: a box around its particle, however it
// is turned. It covers what stands before the box too, which its pixels then find out.
fn span(place: vec4f, corner: vec2f) -> vec4f {
    let reach = select(style.line.xy, vec2f(place.w), all(style.line.xy == vec2f(0.0)));
    let wide = place.w * sqrt(2.0);
    var low = vec2f(1.0);
    var high = vec2f(-1.0);
    for (var i = 0u; i < 8u; i += 1u) {
        let side = vec3f(
            select(-wide, wide, (i & 1u) != 0u),
            select(-wide, wide, (i & 2u) != 0u),
            select(-reach.x, reach.y, (i & 4u) != 0u),
        );
        let at = frame.camera * vec4f(place.xyz + side, 1.0);
        let is_ahead = at.w > 0.0;
        let seen = at.xy / select(1.0, at.w, is_ahead);
        low = min(low, select(vec2f(-1.0), seen, is_ahead));
        high = max(high, select(vec2f(1.0), seen, is_ahead));
    }
    let edge = clamp(mix(low, high, corner * 0.5 + 0.5), vec2f(-1.0), vec2f(1.0));
    return vec4f(edge, 0.0, 1.0);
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
        dimming = mix(style.sight_scales.xy, style.sight_scales.zw, style.sight.y);
    }
    var at: Corner;
    var decal = vec4f(0.0);
    var clip = vec4f(0.0);
    if shape == SHAPE_DECAL {
        decal = place_of(i);
        let turn = rows[i].angles.x;
        at = Corner(decal.xyz, decal.xyz, vec2f(cos(turn), sin(turn)), tint_of(i, style.tint.rgb));
        clip = span(decal, corner);
    } else if shape == SHAPE_TRAIL {
        at = trail(i, corner, cells.crop);
    } else if shape == SHAPE_ROPE {
        at = rope(i, v / 6u, corner);
    } else {
        at = card(i, corner, cells.crop);
    }
    if shape != SHAPE_DECAL {
        clip = clip_of(at.world);
    }
    if has(SPRITE_LIT) {
        at.tint = vec4f(at.tint.rgb * daylight(at.world), at.tint.a);
    }
    return SpriteOut(
        clip,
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
        decal,
        second_number(i),
    );
}

fn cell_texel(source: texture_2d_array<f32>, uv: vec2f, cell: vec4f, dx: vec2f, dy: vec2f) -> vec4f {
    let size = cell.zw - cell.xy;
    if ((style.flags.x >> 8u) & 255u) == SHAPE_ROPE && all(size == vec2f(1.0)) {
        return textureSampleGrad(source, repeat_sampler, uv, 0, dx, dy);
    }
    return textureSampleGrad(source, clamp_sampler, cell.xy + saturate(uv) * size, 0, dx * size, dy * size);
}

// The texture's scale is about its centre. `footprint` is how much of a decal a pixel spans, whose
// place in the texture jumps from one thing it lies on to the next, and 0 of all else.
fn texel(
    source: texture_2d_array<f32>,
    transform: vec4f,
    card_uv: vec2f,
    footprint: f32,
    cell: vec4f,
    next_cell: vec4f,
    frame_blend: f32,
) -> vec4f {
    let uv = (card_uv - 0.5) * transform.xy + transform.zw;
    let laid = footprint > 0.0;
    let dx = select(dpdx(uv), vec2f(footprint, 0.0) * transform.xy, laid);
    let dy = select(dpdy(uv), vec2f(0.0, footprint) * transform.xy, laid);
    let current = cell_texel(source, uv, cell, dx, dy);
    let next = cell_texel(source, uv, next_cell, dx, dy);
    let color = mix(current, next, frame_blend);
    let is_raw = has(SPRITE_MOD2X) && !has(SPRITE_PROJECTED);
    return select(color, vec4f(linear_to_srgb_rgb(color.rgb), color.a), is_raw);
}

// The stock sprite card's channel mixes, by the numbers its assets are compiled with.
const CHANNELS_RGB = 0u;
const CHANNELS_RGBA = 1u;
const CHANNELS_A = 2u;
const CHANNELS_RGB_A = 3u;
const CHANNELS_RGB_ALPHA_MASK = 4u;
const CHANNELS_RGB_RGB_MASK = 5u;
const CHANNELS_RGBA_RGB_ALPHA = 6u;
const CHANNELS_A_RGB_ALPHA = 7u;
const CHANNELS_RGB_A_RGB_ALPHA = 8u;
const CHANNELS_R = 9u;
const CHANNELS_G = 10u;
const CHANNELS_B = 11u;
const CHANNELS_R_ALPHA = 12u;
const CHANNELS_G_ALPHA = 13u;
const CHANNELS_B_ALPHA = 14u;
const_assert CHANNELS_B_ALPHA == LAST_TEXTURE_CHANNELS;

// `none` is what a channel the texture does not give leaves the layers under it with.
fn channels(kind: u32, c: vec4f, none: f32) -> vec4f {
    let luminance = dot(c.rgb, vec3f(0.299, 0.587, 0.114));
    switch kind {
        case CHANNELS_RGB: { return vec4f(c.rgb, none); }
        case CHANNELS_A: { return vec4f(vec3f(none), c.a); }
        case CHANNELS_RGB_ALPHA_MASK: { return vec4f(mix(vec3f(1.0), c.rgb, c.a), 1.0); }
        case CHANNELS_RGB_RGB_MASK: { return vec4f(mix(vec3f(1.0), c.rgb, luminance), 1.0); }
        case CHANNELS_RGBA_RGB_ALPHA: { return vec4f(c.rgb, luminance); }
        case CHANNELS_A_RGB_ALPHA: { return vec4f(vec3f(none), luminance); }
        case CHANNELS_RGB_A_RGB_ALPHA: { return vec4f(vec3f(1.0), luminance); }
        case CHANNELS_R: { return vec4f(c.rrr, none); }
        case CHANNELS_G: { return vec4f(c.ggg, none); }
        case CHANNELS_B: { return vec4f(c.bbb, none); }
        case CHANNELS_R_ALPHA: { return c.rrrr; }
        case CHANNELS_G_ALPHA: { return c.gggg; }
        case CHANNELS_B_ALPHA: { return c.bbbb; }
        default: { return c; }
    }
}

// The stock sprite card's layer blends, numbered likewise.
const LAYER_MULTIPLY = 0u;
const LAYER_MOD2X = 1u;
const LAYER_REPLACE = 2u;
const LAYER_ADD = 3u;
const LAYER_SUBTRACT = 4u;
const LAYER_AVERAGE = 5u;
const LAYER_LUMINANCE = 6u;
const_assert LAYER_LUMINANCE == LAST_LAYER_BLEND;

fn layered(kind: u32, under: vec4f, over: vec4f) -> vec4f {
    switch kind {
        case LAYER_MOD2X: { return under * over * 2.0; }
        case LAYER_REPLACE: { return over; }
        case LAYER_ADD: { return under + over; }
        case LAYER_SUBTRACT: { return under - over; }
        case LAYER_AVERAGE: { return (under + over) * 0.5; }
        case LAYER_LUMINANCE: { return vec4f(under.rgb * dot(over.rgb, vec3f(0.2125, 0.7154, 0.0721)), over.a); }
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

// Where a pixel of a decal is on it, how much of it the pixel spans, and how much of it is left
// where the ground is that steep.
struct Laid {
    world: vec3f,
    uv: vec2f,
    footprint: f32,
    share: f32,
}

// What `pixel` of the scene shows.
fn scene_place(pixel: vec2u) -> vec3f {
    let st = (vec2f(pixel) + 0.5) / vec2f(textureDimensions(scene_depth));
    let clip = vec4f(st.x * 2.0 - 1.0, 1.0 - st.y * 2.0, textureLoad(scene_depth, pixel, 0), 1.0);
    let hit = frame.inv_camera * clip;
    return hit.xyz / hit.w;
}

// `pixel` of the scene, which a decal lies on and which points that far `upright`.
fn lay(i: SpriteOut, pixel: vec2u, upright: f32) -> Laid {
    let size = vec2f(textureDimensions(scene_depth));
    let world = scene_place(pixel);
    let offset = world - i.decal.xyz;
    let away = vec2f(i.uv.x * offset.x + i.uv.y * offset.y, i.uv.x * offset.y - i.uv.y * offset.x);
    // What a pixel spans square to the view, wherever on it the pixel is.
    let across = 2.0 * (frame.camera * vec4f(world, 1.0)).w / (size.y * length(vec3f(
        frame.camera[0].y,
        frame.camera[1].y,
        frame.camera[2].y,
    )));
    let radius = max(i.decal.w, 1e-6);
    let slope = style.line.zw;
    let share = saturate((upright - slope.x) / (slope.y - slope.x));
    return Laid(
        world,
        away / radius * vec2f(0.5, -0.5) + 0.5,
        across / (2.0 * radius),
        select(share, 1.0, slope.x == slope.y),
    );
}

// How much is left of a decal that shows only what is about as opaque as `middle` of its texture.
fn rim_share(opacity: f32, middle: f32) -> f32 {
    let off = middle - opacity;
    let along = select(abs(off), max(off, 0.0), style.ends.z != 0.0) / max(style.ends.x, 1e-6);
    let share = select(0.0, mix(1.0, style.ends.y, along), along <= 1.0);
    return select(share, 1.0, style.ends.x == 0.0);
}

// How much is left of a card at `world` where it comes near to what `pixel` of the scene shows.
fn feather_share(world: vec3f, pixel: vec2u) -> f32 {
    if !has(SPRITE_FEATHERS) {
        return 1.0;
    }
    let near = style.bend.y;
    let width = style.bend.z - near;
    let apart = distance(world, scene_place(pixel));
    return saturate((apart - near) / select(width, 1e-6, width == 0.0));
}

// What is behind a card that bends the view, at the place its `texture` sends `pixel` to. The
// numbers of the texture are those of a normal, and its alpha scales them.
// The stock build has no light above white there, so a card tints what shines the most as well.
fn bent_view(pixel: vec2f, texture: vec4f) -> vec3f {
    let normal = linear_to_srgb_rgb(texture.rgb).xy * 2.0 - 1.0;
    let size = vec2f(textureDimensions(view_behind));
    let place = pixel / size - normal * style.bend.x * texture.a;
    return saturate(textureSampleLevel(view_behind, clamp_sampler, place, 0.0).rgb);
}

fn painted(card: SpriteOut, pixel: vec2u) -> vec4f {
    var i = card;
    var footprint = 0.0;
    var share = 1.0;
    let is_decal = ((style.flags.x >> 8u) & 255u) == SHAPE_DECAL;
    if is_decal {
        let left = textureLoad(scene, pixel, 0).a;
        let upright = saturate((left - GROUND_ALPHA) / (UPRIGHT_ALPHA - GROUND_ALPHA));
        let laid = lay(i, pixel, upright);
        let reach = select(style.line.xy, vec2f(i.decal.w), all(style.line.xy == vec2f(0.0)));
        let height = laid.world.z - i.decal.z;
        let is_off = any(laid.uv != saturate(laid.uv)) || height < -reach.x || height > reach.y;
        if is_off || left > UPRIGHT_ALPHA {
            discard;
        }
        i.world = laid.world;
        i.uv = laid.uv;
        footprint = laid.footprint;
        share = laid.share;
    }
    let mix_code = style.sheet.z;
    var under = texel(image, style.base_uv, i.uv, footprint, i.cell, i.next_cell, i.frame_blend);
    if is_decal {
        share *= rim_share(under.a, i.middle);
    }
    let is_projected = has(SPRITE_PROJECTED);
    if has(SPRITE_MOD2X) && !is_projected {
        // Compression lifts the grey that leaves what is behind alone. Stock takes that back.
        under -= vec4f(1.5, 2.5, 1.5, 0.0) / 256.0;
    }
    let over = texel(
        layer_image,
        style.layer_uv,
        i.uv,
        footprint,
        i.layer_cell,
        i.layer_next_cell,
        i.layer_frame_blend,
    );
    var surface = saturate(channels(mix_code & 255u, under, 1.0));
    if has(SPRITE_LAYER) {
        let blend = (mix_code >> 16u) & 255u;
        let part = channels((mix_code >> 8u) & 255u, over, select(1.0, 0.0, blend == LAYER_SUBTRACT));
        surface = saturate(layered(blend, surface, part));
    }
    var color = surface.rgb * i.tint.rgb * style.scales.x;
    let alpha = surface.a * i.tint.a * share * feather_share(i.world, pixel);
    if has(SPRITE_SATURATE) {
        color = saturate(color);
    }
    let coverage = style.tint.w;
    let sighted = select(textureSampleLevel(sight, clamp_sampler, i.fog_uv, 0.0).r, 1.0, has(SPRITE_IGNORE_FOW));
    if has(SPRITE_BENDS) {
        // The fog is on what is behind already.
        let behind = bent_view(i.clip.xy, surface) * i.tint.rgb * style.scales.x;
        let light = behind * mix(alpha, 1.0, saturate(-coverage));
        return vec4f(light, alpha * abs(coverage)) * sighted;
    }
    let fog = fog_share(i.world);
    if has(SPRITE_MOD2X) {
        // Fog and unseen ground draw it toward the grey that leaves what is behind alone.
        let grey = vec3f(0.5);
        let whole = select(mix(grey, color, i.tint.rgb), color, is_projected);
        let modulated = mix(grey, whole, alpha);
        return vec4f(mix(grey, modulated, sighted * (1.0 - fog)), alpha);
    }
    // Premultiplied. Light a particle adds fades toward black in fog, what it covers takes the
    // fog's colour.
    let covered = alpha * abs(coverage);
    let light = color * mix(alpha, 1.0, saturate(-coverage));
    return vec4f(light * (1.0 - fog) + frame.fog.rgb * fog * covered, covered) * sighted;
}

@fragment fn paint(i: SpriteOut) -> @location(0) vec4f {
    // The stock build draws into eight bits a channel, which hold what is drawn to white. One card
    // can double what is behind it and no more.
    return saturate(painted(i, vec2u(i.clip.xy)));
}

// What a particle gives the bloom, which has no depth of its own: a quarter of the scene across,
// each of its pixels is hidden by the first of the sixteen it stands for.
@fragment fn shine(i: SpriteOut) -> @location(0) vec4f {
    let pixel = 4u * vec2u(i.clip.xy);
    let light = painted(i, pixel);
    if i.clip.z > textureLoad(scene_depth, pixel, 0) {
        discard;
    }
    return saturate(light);
}
