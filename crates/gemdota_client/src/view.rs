//! Exact projection and asset-driven regional lighting matching
//! `gemdota_engine::api::Camera` and cooked `gemdota_assets::WorldLighting`
//! to `gemdota_draw::View`.
use gemdota_assets::{
    SceneCamera,
    appearance::{Light as PortraitLight, Portrait as CookedPortrait},
    constants::HUD_PORTRAIT_INSETS,
    world::{LightZone, PointLight, WorldLighting, ZoneShade},
};
use gemdota_draw::{Environment, MAX_VISIBLE_POINT_LIGHTS, PointLightDraw, Sample, View};
use gemdota_engine::api::{Camera, WorldFrame, WorldPoint};
use gemdota_ui::draw::ScenePanelAttrs;
use glam::{Mat3, Mat4, Quat, Vec3, Vec4};

const Q16_INV: f32 = 1.0 / 65536.0;
const Q30_INV: f32 = 1.0 / 1_073_741_824.0;
const NEAR: f32 = 16.0;
const FAR: f32 = 16384.0;
const SHADOW_DISTANCE: f64 = 3000.0;
const SHADOW_HALF_EXTENT: f64 = 2400.0;
const SHADOW_MIN_HALF_EXTENT: f64 = 768.0;
const SHADOW_MAX_HALF_EXTENT: f64 = 4096.0;
const SHADOW_NEAR: f64 = 1.0;
const SHADOW_FAR: f64 = 6000.0;
const SHADOW_MAP_SIZE: u32 = 2048;

/// Evaluated linear-space lighting sample from cooked map `WorldLighting`.
#[derive(Clone, Copy, Debug)]
pub struct SampledLighting {
    pub light_direction: Vec3,
    pub sun: [f32; 3],
    pub ambient: [f32; 3],
    pub fog_light: f32,
    pub exposure: f32,
    pub environment: Environment,
}

/// Build a right-handed WebGPU clip-space (depth 0..1) projection matrix whose
/// pixel mapping matches `gemdota_engine::api::Camera::project` identically.
#[must_use]
pub fn projection_matrix(camera: &Camera) -> Mat4 {
    let eye_raw = camera.eye().raw();
    let eye = Vec3::new(
        eye_raw[0] as f32 * Q16_INV,
        eye_raw[1] as f32 * Q16_INV,
        eye_raw[2] as f32 * Q16_INV,
    );
    let axes = camera.axes();
    let axis = |row: [i64; 3]| {
        Vec3::new(
            row[0] as f32 * Q30_INV,
            row[1] as f32 * Q30_INV,
            row[2] as f32 * Q30_INV,
        )
    };
    let right = axis(axes[0]);
    let up = axis(axes[1]);
    let forward = axis(axes[2]);
    let [w, h] = camera.size();
    let focal = camera.focal_q6() as f32 / 64.0;
    let sx = 2.0 * focal / w.max(1) as f32;
    let sy = 2.0 * focal / h.max(1) as f32;
    let a = FAR / (FAR - NEAR);
    let b = -FAR * NEAR / (FAR - NEAR);

    let view = Mat4::from_cols(
        Vec4::new(right.x, up.x, forward.x, 0.0),
        Vec4::new(right.y, up.y, forward.y, 0.0),
        Vec4::new(right.z, up.z, forward.z, 0.0),
        Vec4::new(-right.dot(eye), -up.dot(eye), -forward.dot(eye), 1.0),
    );
    let proj = Mat4::from_cols(
        Vec4::new(sx, 0.0, 0.0, 0.0),
        Vec4::new(0.0, sy, 0.0, 0.0),
        Vec4::new(0.0, 0.0, a, 1.0),
        Vec4::new(0.0, 0.0, b, 0.0),
    );
    proj * view
}

/// Build an orthographic shadow view-projection looking from the sun toward `center`,
/// texel-snapped in light-view XY using `libm::floor` so sub-texel camera panning does not
/// shimmer shadow edges and Native/Web produce bitwise-identical matrices.
fn snapped_light_matrix(
    center: [f64; 3],
    to_sun: Vec3,
    half_extent: f64,
    shadow_size: u32,
) -> Mat4 {
    let sx = f64::from(to_sun.x);
    let sy = f64::from(to_sun.y);
    let sz = f64::from(to_sun.z);
    let slen = libm::sqrt(sx * sx + sy * sy + sz * sz);
    let lz = if slen.is_finite() && slen > 1e-6 {
        [sx / slen, sy / slen, sz / slen]
    } else {
        [0.0, 0.0, 1.0]
    };
    let ref_up = if lz[2].abs() > 0.95 {
        [0.0_f64, 1.0, 0.0]
    } else {
        [0.0_f64, 0.0, 1.0]
    };
    let rx = ref_up[1] * lz[2] - ref_up[2] * lz[1];
    let ry = ref_up[2] * lz[0] - ref_up[0] * lz[2];
    let rz = ref_up[0] * lz[1] - ref_up[1] * lz[0];
    let rlen = libm::sqrt(rx * rx + ry * ry + rz * rz);
    let lx = [rx / rlen, ry / rlen, rz / rlen];
    let ly = [
        lz[1] * lx[2] - lz[2] * lx[1],
        lz[2] * lx[0] - lz[0] * lx[2],
        lz[0] * lx[1] - lz[1] * lx[0],
    ];
    let dot3 = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];

    let extent = half_extent.clamp(SHADOW_MIN_HALF_EXTENT, SHADOW_MAX_HALF_EXTENT);
    let texel_world = (2.0 * extent) / f64::from(shadow_size.max(1));
    let cx = libm::floor(dot3(center, lx) / texel_world) * texel_world;
    let cy = libm::floor(dot3(center, ly) / texel_world) * texel_world;
    let cz = dot3(center, lz);

    let inv_ext = 1.0 / extent;
    let inv_depth = 1.0 / (SHADOW_FAR - SHADOW_NEAR);
    let z_offset = (cz + SHADOW_DISTANCE - SHADOW_NEAR) * inv_depth;

    Mat4::from_cols(
        Vec4::new(
            (lx[0] * inv_ext) as f32,
            (ly[0] * inv_ext) as f32,
            (-lz[0] * inv_depth) as f32,
            0.0,
        ),
        Vec4::new(
            (lx[1] * inv_ext) as f32,
            (ly[1] * inv_ext) as f32,
            (-lz[1] * inv_depth) as f32,
            0.0,
        ),
        Vec4::new(
            (lx[2] * inv_ext) as f32,
            (ly[2] * inv_ext) as f32,
            (-lz[2] * inv_depth) as f32,
            0.0,
        ),
        Vec4::new(
            (-cx * inv_ext) as f32,
            (-cy * inv_ext) as f32,
            z_offset as f32,
            1.0,
        ),
    )
}

/// Fit the orthographic shadow center and half-extent to the visible ground-plane footprint
/// of `camera` at `focus.z`, quantized in 64-unit steps for stable panning texel phase.
fn camera_shadow_bounds(camera: &Camera, focus: Vec3) -> ([f64; 3], f64) {
    let eye_raw = camera.eye().raw();
    let eye = [
        eye_raw[0] as f64 / 65536.0,
        eye_raw[1] as f64 / 65536.0,
        eye_raw[2] as f64 / 65536.0,
    ];
    let axes = camera.axes();
    let axis = |row: [i64; 3]| {
        [
            row[0] as f64 / 1_073_741_824.0,
            row[1] as f64 / 1_073_741_824.0,
            row[2] as f64 / 1_073_741_824.0,
        ]
    };
    let right = axis(axes[0]);
    let up = axis(axes[1]);
    let forward = axis(axes[2]);
    let [w, h] = camera.size();
    let focal = (camera.focal_q6() as f64 / 64.0).max(1.0);
    let half_w = 0.5 * f64::from(w.max(1)) / focal;
    let half_h = 0.5 * f64::from(h.max(1)) / focal;
    let ground_z = f64::from(focus.z);
    let dz = ground_z - eye[2];

    let mut corners = [[f64::from(focus.x), f64::from(focus.y), ground_z]; 4];
    for (idx, (sx, sy)) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .into_iter()
        .enumerate()
    {
        let dir = [
            forward[0] + right[0] * (sx * half_w) + up[0] * (sy * half_h),
            forward[1] + right[1] * (sx * half_w) + up[1] * (sy * half_h),
            forward[2] + right[2] * (sx * half_w) + up[2] * (sy * half_h),
        ];
        if dir[2] >= -0.05 || dz >= 0.0 {
            return (
                [f64::from(focus.x), f64::from(focus.y), ground_z],
                SHADOW_HALF_EXTENT,
            );
        }
        let t = (dz / dir[2]).clamp(0.0, 8192.0);
        corners[idx] = [eye[0] + dir[0] * t, eye[1] + dir[1] * t, ground_z];
    }
    let center = [
        0.25 * (corners[0][0] + corners[1][0] + corners[2][0] + corners[3][0]),
        0.25 * (corners[0][1] + corners[1][1] + corners[2][1] + corners[3][1]),
        ground_z,
    ];
    let mut max_r2 = 0.0_f64;
    for c in &corners {
        let dx = c[0] - center[0];
        let dy = c[1] - center[1];
        max_r2 = max_r2.max(dx * dx + dy * dy);
    }
    let raw_extent = libm::sqrt(max_r2) + 128.0;
    let snapped_extent = libm::ceil(raw_extent / 64.0) * 64.0;
    (
        center,
        snapped_extent.clamp(SHADOW_MIN_HALF_EXTENT, SHADOW_MAX_HALF_EXTENT),
    )
}

/// Build an orthographic shadow view-projection looking from the sun toward `focus`,
/// texel-snapped on the default 2048x2048 shadow map grid.
/// `to_sun` points toward the light source (`+Z` up) so casters above ground have
/// smaller NDC depth than the surface beneath them.
#[must_use]
pub fn light_matrix(focus: Vec3, to_sun: Vec3) -> Mat4 {
    snapped_light_matrix(
        [f64::from(focus.x), f64::from(focus.y), f64::from(focus.z)],
        to_sun,
        SHADOW_HALF_EXTENT,
        SHADOW_MAP_SIZE,
    )
}

/// Build a texel-snapped orthographic shadow view-projection fitted to `camera`'s visible
/// ground-plane footprint around `focus`.
#[must_use]
pub fn light_matrix_for_camera(camera: &Camera, focus: Vec3, to_sun: Vec3) -> Mat4 {
    let (center, extent) = camera_shadow_bounds(camera, focus);
    snapped_light_matrix(center, to_sun, extent, SHADOW_MAP_SIZE)
}

fn zone_weight(zone: &LightZone, focus_xy: [f32; 2]) -> f32 {
    let distance = libm::hypotf(focus_xy[0] - zone.center[0], focus_xy[1] - zone.center[1]);
    let span = zone.outer - zone.inner;
    if !distance.is_finite() || !(span > 0.0 && span.is_finite()) {
        return 0.0;
    }
    ((zone.outer - distance) / span).clamp(0.0, 1.0)
}

fn period_sample(lighting: &WorldLighting, weights: &[f32], period: usize) -> SampledLighting {
    let mut sun = Vec3::ZERO;
    let mut ambient = Vec3::ZERO;
    let mut ambient_unscaled = Vec3::ZERO;
    let mut sun_dir = Vec3::ZERO;
    let mut spec_dir = Vec3::ZERO;
    let mut sky_dir = Vec3::ZERO;
    let mut sky_tint = Vec3::ZERO;
    let mut shade = Vec3::ZERO;
    let mut shade_unscaled = Vec3::ZERO;
    let mut ground = Vec3::ZERO;
    let mut sun_scale = 0.0_f32;
    let mut specular = Vec3::ZERO;
    let mut specular_power = 0.0_f32;
    let mut specular_independence = 0.0_f32;
    let mut distance_fog = Vec3::ZERO;
    let mut height_fog_color = Vec3::ZERO;
    let mut veil_tint = Vec3::ZERO;
    let mut ambient_shadow_amount = 0.0_f32;
    let mut fog_start = 0.0_f32;
    let mut fog_end = 0.0_f32;
    let mut height_fog_density = 0.0_f32;
    let mut height_fog_max_z = 0.0_f32;
    let mut height_fog_falloff = 0.0_f32;
    let mut height_fog_exclusion_inner_radius = 0.0_f32;
    let mut height_fog_exclusion_height_bias = 0.0_f32;
    let mut height_fog_scale = [0.0_f32; 2];
    let mut height_fog_rotation = [0.0_f32; 2];
    let mut height_fog_scroll0 = [0.0_f32; 2];
    let mut height_fog_scroll1 = [0.0_f32; 2];
    let mut dominant_weight = -1.0_f32;
    let mut height_fog_type = 0_u8;
    let mut veil_darkness = 0.0_f32;

    for (zone, &w) in lighting.zones.iter().zip(weights) {
        if w <= 0.0 {
            continue;
        }
        let z: &ZoneShade = if period == 0 { &zone.day } else { &zone.night };
        if w > dominant_weight {
            dominant_weight = w;
            height_fog_type = z.height_fog_type;
        }
        sun_dir += Vec3::from_array(z.sun_direction) * w;
        spec_dir += Vec3::from_array(z.specular_direction) * w;
        sky_dir += Vec3::from_array(z.ambient_direction) * w;
        sun += Vec3::from_array(z.sun) * w;
        ambient += Vec3::from_array(z.ambient) * w;
        ambient_unscaled += Vec3::from_array(z.ambient_unscaled) * w;
        sky_tint += Vec3::from_array(z.sky_tint) * w;
        shade += Vec3::from_array(z.shade) * w;
        shade_unscaled += Vec3::from_array(z.shade_unscaled) * w;
        ground += Vec3::from_array(z.ground) * w;
        sun_scale += z.sun_scale * w;
        specular += Vec3::from_array(z.specular) * w;
        specular_power += z.specular_power * w;
        specular_independence += z.specular_independence * w;
        ambient_shadow_amount += z.ambient_shadow_amount * w;
        distance_fog += Vec3::from_array(z.fog) * w;
        height_fog_color += Vec3::from_array(z.height_fog_color) * w;
        veil_tint += Vec3::from_array(z.veil_tint) * w;
        fog_start += z.fog_start * w;
        fog_end += z.fog_end * w;
        height_fog_density += z.height_fog_density * w;
        height_fog_max_z += z.height_fog_max_z * w;
        height_fog_falloff += z.height_fog_falloff * w;
        height_fog_exclusion_inner_radius += z.height_fog_exclusion_inner_radius * w;
        height_fog_exclusion_height_bias += z.height_fog_exclusion_height_bias * w;
        height_fog_scale[0] += z.height_fog_scale[0] * w;
        height_fog_scale[1] += z.height_fog_scale[1] * w;
        height_fog_rotation[0] += z.height_fog_rotation[0] * w;
        height_fog_rotation[1] += z.height_fog_rotation[1] * w;
        height_fog_scroll0[0] += z.height_fog_scroll0[0] * w;
        height_fog_scroll0[1] += z.height_fog_scroll0[1] * w;
        height_fog_scroll1[0] += z.height_fog_scroll1[0] * w;
        height_fog_scroll1[1] += z.height_fog_scroll1[1] * w;
        veil_darkness += z.veil_darkness * w;
    }

    let fog_light = if veil_darkness > 0.0 {
        (veil_darkness * 0.035).clamp(0.0, 1.0)
    } else {
        0.0
    };
    SampledLighting {
        light_direction: sun_dir.normalize_or(Vec3::Z),
        sun: sun.max(Vec3::ZERO).to_array(),
        ambient: ambient.max(Vec3::ZERO).to_array(),
        fog_light,
        exposure: lighting.exposure.max(0.0),
        environment: Environment {
            sky_tint: sky_tint.to_array(),
            ambient_direction: sky_dir.normalize_or(Vec3::Z).to_array(),
            ambient_unscaled: ambient_unscaled.max(Vec3::ZERO).to_array(),
            is_unlit: false,
            shade: shade.to_array(),
            shade_unscaled: shade_unscaled.to_array(),
            ground: ground.to_array(),
            sun_scale: sun_scale.max(0.0),
            specular: specular.to_array(),
            specular_direction: spec_dir.normalize_or(Vec3::Z).to_array(),
            specular_power: if specular_power > 0.0 {
                specular_power
            } else {
                lighting.specular_power
            },
            specular_independence: specular_independence.clamp(0.0, 1.0),
            ambient_shadow_amount: ambient_shadow_amount.clamp(0.0, 1.0),
            distance_fog: distance_fog.to_array(),
            fog_start,
            fog_end,
            fog_exponent: lighting.fog_exponent,
            fog_max_density: lighting.fog_max_density,
            camera_distance: gemdota_draw::STOCK_CAMERA_DISTANCE,
            camera_forward: [0.0, 0.0, -1.0],
            no_reflection_fog: lighting.no_reflection_fog,
            veil_tint: veil_tint.to_array(),
            veil_darkness: veil_darkness.max(0.0),
            bloom_scale: lighting.bloom_scale,
            color_lut_enabled: lighting.color_lut.is_some(),
            water_z: 0.0,
            sky_yaw_rad: 0.0,
            height_fog_color: height_fog_color.max(Vec3::ZERO).to_array(),
            height_fog_density: height_fog_density.max(0.0),
            height_fog_max_z,
            height_fog_falloff: height_fog_falloff.max(0.0),
            height_fog_exclusion_inner_radius: height_fog_exclusion_inner_radius.max(0.0),
            height_fog_exclusion_height_bias,
            height_fog_scale: [height_fog_scale[0].max(0.0), height_fog_scale[1].max(0.0)],
            height_fog_rotation,
            height_fog_scroll0,
            height_fog_scroll1,
            height_fog_type,
            cloud_scale: lighting.cloud_scale,
            cloud1_dir_speed: [
                lighting.cloud1_dir[0],
                lighting.cloud1_dir[1],
                lighting.cloud1_speed,
            ],
            cloud2_dir_speed: [
                lighting.cloud2_dir[0],
                lighting.cloud2_dir[1],
                lighting.cloud2_speed,
            ],
            suppress_fow_clouds: false,
        },
    }
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn lerp_dir(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    Vec3::from_array(a)
        .lerp(Vec3::from_array(b), t)
        .normalize_or(Vec3::Z)
        .to_array()
}

/// Evaluate cooked map lighting at world ground `focus_xy` and `night_weight` in `[0.0, 1.0]`.
#[must_use]
pub fn sample_lighting(
    lighting: &WorldLighting,
    focus_xy: [f32; 2],
    night_weight: f32,
) -> SampledLighting {
    let mut weights: Vec<f32> = lighting
        .zones
        .iter()
        .map(|z| zone_weight(z, focus_xy))
        .collect();
    let total: f32 = weights.iter().sum();
    if total > 0.0 && total.is_finite() {
        for w in &mut weights {
            *w /= total;
        }
    } else if !lighting.zones.is_empty() {
        let mut best = 0usize;
        let mut best_dist = f32::INFINITY;
        for (i, z) in lighting.zones.iter().enumerate() {
            let d = libm::hypotf(focus_xy[0] - z.center[0], focus_xy[1] - z.center[1]);
            if d < best_dist {
                best_dist = d;
                best = i;
            }
        }
        weights[best] = 1.0;
    }

    let t = night_weight.clamp(0.0, 1.0);
    if t <= 0.0 {
        return period_sample(lighting, &weights, 0);
    }
    if t >= 1.0 {
        return period_sample(lighting, &weights, 1);
    }
    let day = period_sample(lighting, &weights, 0);
    let night = period_sample(lighting, &weights, 1);
    SampledLighting {
        light_direction: day
            .light_direction
            .lerp(night.light_direction, t)
            .normalize_or(Vec3::Z),
        sun: lerp3(day.sun, night.sun, t),
        ambient: lerp3(day.ambient, night.ambient, t),
        fog_light: (day.fog_light + (night.fog_light - day.fog_light) * t).clamp(0.0, 1.0),
        exposure: day.exposure,
        environment: Environment {
            sky_tint: lerp3(day.environment.sky_tint, night.environment.sky_tint, t),
            ambient_direction: lerp_dir(
                day.environment.ambient_direction,
                night.environment.ambient_direction,
                t,
            ),
            ambient_unscaled: lerp3(
                day.environment.ambient_unscaled,
                night.environment.ambient_unscaled,
                t,
            ),
            is_unlit: false,
            shade: lerp3(day.environment.shade, night.environment.shade, t),
            shade_unscaled: lerp3(
                day.environment.shade_unscaled,
                night.environment.shade_unscaled,
                t,
            ),
            ground: lerp3(day.environment.ground, night.environment.ground, t),
            sun_scale: day.environment.sun_scale
                + (night.environment.sun_scale - day.environment.sun_scale) * t,
            specular: lerp3(day.environment.specular, night.environment.specular, t),
            specular_direction: lerp_dir(
                day.environment.specular_direction,
                night.environment.specular_direction,
                t,
            ),
            specular_power: day.environment.specular_power
                + (night.environment.specular_power - day.environment.specular_power) * t,
            specular_independence: day.environment.specular_independence
                + (night.environment.specular_independence - day.environment.specular_independence)
                    * t,
            ambient_shadow_amount: day.environment.ambient_shadow_amount
                + (night.environment.ambient_shadow_amount - day.environment.ambient_shadow_amount)
                    * t,
            distance_fog: lerp3(
                day.environment.distance_fog,
                night.environment.distance_fog,
                t,
            ),
            fog_start: day.environment.fog_start
                + (night.environment.fog_start - day.environment.fog_start) * t,
            fog_end: day.environment.fog_end
                + (night.environment.fog_end - day.environment.fog_end) * t,
            fog_exponent: lighting.fog_exponent,
            veil_tint: lerp3(day.environment.veil_tint, night.environment.veil_tint, t),
            veil_darkness: day.environment.veil_darkness
                + (night.environment.veil_darkness - day.environment.veil_darkness) * t,
            height_fog_color: lerp3(
                day.environment.height_fog_color,
                night.environment.height_fog_color,
                t,
            ),
            height_fog_density: day.environment.height_fog_density
                + (night.environment.height_fog_density - day.environment.height_fog_density) * t,
            height_fog_max_z: day.environment.height_fog_max_z
                + (night.environment.height_fog_max_z - day.environment.height_fog_max_z) * t,
            height_fog_falloff: day.environment.height_fog_falloff
                + (night.environment.height_fog_falloff - day.environment.height_fog_falloff) * t,
            height_fog_exclusion_inner_radius: day.environment.height_fog_exclusion_inner_radius
                + (night.environment.height_fog_exclusion_inner_radius
                    - day.environment.height_fog_exclusion_inner_radius)
                    * t,
            height_fog_exclusion_height_bias: day.environment.height_fog_exclusion_height_bias
                + (night.environment.height_fog_exclusion_height_bias
                    - day.environment.height_fog_exclusion_height_bias)
                    * t,
            height_fog_scale: [
                day.environment.height_fog_scale[0]
                    + (night.environment.height_fog_scale[0] - day.environment.height_fog_scale[0])
                        * t,
                day.environment.height_fog_scale[1]
                    + (night.environment.height_fog_scale[1] - day.environment.height_fog_scale[1])
                        * t,
            ],
            height_fog_rotation: [
                day.environment.height_fog_rotation[0]
                    + (night.environment.height_fog_rotation[0]
                        - day.environment.height_fog_rotation[0])
                        * t,
                day.environment.height_fog_rotation[1]
                    + (night.environment.height_fog_rotation[1]
                        - day.environment.height_fog_rotation[1])
                        * t,
            ],
            height_fog_scroll0: [
                day.environment.height_fog_scroll0[0]
                    + (night.environment.height_fog_scroll0[0]
                        - day.environment.height_fog_scroll0[0])
                        * t,
                day.environment.height_fog_scroll0[1]
                    + (night.environment.height_fog_scroll0[1]
                        - day.environment.height_fog_scroll0[1])
                        * t,
            ],
            height_fog_scroll1: [
                day.environment.height_fog_scroll1[0]
                    + (night.environment.height_fog_scroll1[0]
                        - day.environment.height_fog_scroll1[0])
                        * t,
                day.environment.height_fog_scroll1[1]
                    + (night.environment.height_fog_scroll1[1]
                        - day.environment.height_fog_scroll1[1])
                        * t,
            ],
            height_fog_type: if t < 0.5 {
                day.environment.height_fog_type
            } else {
                night.environment.height_fog_type
            },
            ..day.environment
        },
    }
}

/// Compute continuous day/night blend weight (`0.0` = day, `1.0` = night) using the
/// map's authored `turn_secs` (`foglerptime`) ahead of each natural turn.
#[must_use]
pub fn night_blend(frame: Option<&WorldFrame<'_>>, turn_secs: f32) -> f32 {
    let Some(frame) = frame else {
        return 0.0;
    };
    let (is_night, ticks_left) = frame.time_of_day();
    let Some(ticks_left) = ticks_left else {
        return if is_night { 1.0 } else { 0.0 };
    };
    if turn_secs <= 0.0 {
        return if is_night { 1.0 } else { 0.0 };
    }
    let hz = f32::from(frame.rate().per_second()).max(1.0);
    let passed = frame.since_snapshot_q16() as f32 / 65536.0;
    let secs_left = (ticks_left as f32 - passed).max(0.0) / hz;
    if secs_left >= turn_secs {
        return if is_night { 1.0 } else { 0.0 };
    }
    let progress = (1.0 - secs_left / turn_secs).clamp(0.0, 1.0);
    if is_night { 1.0 - progress } else { progress }
}

/// The cooked map lights `camera` sees, shifted from Source 2 centered map coordinates into active
/// simulation coordinates by `sim_offset`. See [`strongest_point_lights`].
#[must_use]
pub fn select_visible_point_lights(
    camera: &Camera,
    lights: &[PointLight],
    sim_offset: [f32; 2],
) -> Vec<PointLightDraw> {
    strongest_point_lights(
        camera,
        lights.iter().map(|light| PointLightDraw {
            id: light.id,
            origin: [
                light.origin[0] + sim_offset[0],
                light.origin[1] + sim_offset[1],
                light.origin[2],
            ],
            color: light.color,
            radius: light.radius,
            start_falloff: light.start_falloff,
        }),
    )
}

/// What a camera has in view.
#[derive(Clone, Copy, Debug)]
pub struct Frustum([[f32; 4]; 6]);

impl Frustum {
    #[must_use]
    pub fn of(camera: &Camera) -> Self {
        Self::from_matrix(projection_matrix(camera))
    }

    /// What a camera of this projection has in view.
    #[must_use]
    pub fn from_matrix(projection: Mat4) -> Self {
        let vp = projection.to_cols_array_2d();
        let row = |r: usize| [vp[0][r], vp[1][r], vp[2][r], vp[3][r]];
        let w = row(3);
        let raw_planes = [
            [
                w[0] + row(0)[0],
                w[1] + row(0)[1],
                w[2] + row(0)[2],
                w[3] + row(0)[3],
            ],
            [
                w[0] - row(0)[0],
                w[1] - row(0)[1],
                w[2] - row(0)[2],
                w[3] - row(0)[3],
            ],
            [
                w[0] + row(1)[0],
                w[1] + row(1)[1],
                w[2] + row(1)[2],
                w[3] + row(1)[3],
            ],
            [
                w[0] - row(1)[0],
                w[1] - row(1)[1],
                w[2] - row(1)[2],
                w[3] - row(1)[3],
            ],
            row(2),
            [
                w[0] - row(2)[0],
                w[1] - row(2)[1],
                w[2] - row(2)[2],
                w[3] - row(2)[3],
            ],
        ];
        Self(raw_planes.map(|p| {
            let len = libm::sqrtf(p[0] * p[0] + p[1] * p[1] + p[2] * p[2]);
            if len > 1e-6 && len.is_finite() {
                let inv = len.recip();
                [p[0] * inv, p[1] * inv, p[2] * inv, p[3] * inv]
            } else {
                [0.0; 4]
            }
        }))
    }

    /// Whether any of what is within `radius` of a place is in view.
    #[must_use]
    pub fn sees(&self, at: Vec3, radius: f32) -> bool {
        let Self(planes) = self;
        planes
            .iter()
            .all(|p| p[0] * at.x + p[1] * at.y + p[2] * at.z + p[3] >= -radius)
    }
}

/// Frustum-cull `lights` against `camera`, rank them above `MAX_VISIBLE_POINT_LIGHTS` by visual
/// contribution (luma × radius² / distance² × screen-center proximity, with canonical `id`
/// tie-break), and return the kept lights in canonical ascending `id` order.
#[must_use]
pub fn strongest_point_lights(
    camera: &Camera,
    lights: impl IntoIterator<Item = PointLightDraw>,
) -> Vec<PointLightDraw> {
    let mut lights = lights.into_iter().peekable();
    if lights.peek().is_none() {
        return Vec::new();
    }
    let vp_mat = projection_matrix(camera);
    let eye_raw = camera.eye().raw();
    let eye = Vec3::new(
        eye_raw[0] as f32 * Q16_INV,
        eye_raw[1] as f32 * Q16_INV,
        eye_raw[2] as f32 * Q16_INV,
    );
    let frustum = Frustum::from_matrix(vp_mat);
    let mut ranked: Vec<(f32, PointLightDraw)> = lights
        .filter_map(|light| {
            if !(light.radius > 0.0 && light.radius.is_finite()) {
                return None;
            }
            let origin = light.origin;
            if !origin.iter().all(|v| v.is_finite())
                || !light.color.iter().all(|v| v.is_finite())
                || !light.start_falloff.is_finite()
            {
                return None;
            }
            if !frustum.sees(Vec3::from_array(origin), light.radius) {
                return None;
            }
            let luma = (0.2126 * light.color[0].max(0.0)
                + 0.7152 * light.color[1].max(0.0)
                + 0.0722 * light.color[2].max(0.0))
            .max(1e-6);
            let r2 = light.radius * light.radius;
            let delta = Vec3::from_array(origin) - eye;
            let dist_sq = delta.length_squared().max(r2);
            let clip = vp_mat * Vec4::new(origin[0], origin[1], origin[2], 1.0);
            let ndc_sq = if clip.w > 1e-4 {
                let nx = clip.x / clip.w;
                let ny = clip.y / clip.w;
                (nx * nx + ny * ny).min(4.0)
            } else {
                4.0
            };
            let score = (luma * r2) / (dist_sq * (1.0 + 0.25 * ndc_sq));
            Some((
                score,
                PointLightDraw {
                    start_falloff: light.start_falloff.clamp(0.0, 1.0),
                    ..light
                },
            ))
        })
        .collect();
    if ranked.len() > MAX_VISIBLE_POINT_LIGHTS {
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
        ranked.truncate(MAX_VISIBLE_POINT_LIGHTS);
    }
    let mut visible: Vec<PointLightDraw> = ranked.into_iter().map(|(_, draw)| draw).collect();
    visible.sort_by_key(|l| l.id);
    visible
}

/// Construct a complete `gemdota_draw::View` aligned with `camera`, ground `focus`,
/// `frame`, and cooked map `lighting`. `lighting_origin` is the Source 2 map origin `(0, 0)`
/// expressed in the active render/simulation coordinate frame (`MapFrame::sim_offset_f32`).
#[must_use]
pub fn camera_view(
    camera: &Camera,
    focus: WorldPoint,
    frame: Option<&WorldFrame<'_>>,
    lighting: Option<&WorldLighting>,
    lighting_origin: [f32; 2],
    sample: Sample,
    fog_bounds: [f32; 4],
) -> View {
    let eye_raw = camera.eye().raw();
    let eye_q16 = [
        eye_raw[0].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        eye_raw[1].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        eye_raw[2].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    ];
    let focus_raw = focus.raw();
    let focus_vec = Vec3::new(
        focus_raw[0] as f32 * Q16_INV,
        focus_raw[1] as f32 * Q16_INV,
        focus_raw[2] as f32 * Q16_INV,
    );
    let eye_vec = Vec3::new(
        eye_raw[0] as f32 * Q16_INV,
        eye_raw[1] as f32 * Q16_INV,
        eye_raw[2] as f32 * Q16_INV,
    );
    let camera_distance = libm::sqrtf((eye_vec - focus_vec).length_squared());

    let axes = camera.axes();
    let cam_forward = Vec3::new(
        axes[2][0] as f32 * Q30_INV,
        axes[2][1] as f32 * Q30_INV,
        axes[2][2] as f32 * Q30_INV,
    )
    .normalize_or(Vec3::NEG_Z);

    if let Some(lighting) = lighting.filter(|l| !l.zones.is_empty()) {
        let night_w = night_blend(frame, lighting.turn_secs);
        let source_xy = [
            focus_vec.x - lighting_origin[0],
            focus_vec.y - lighting_origin[1],
        ];
        let mut sampled = sample_lighting(lighting, source_xy, night_w);
        if camera_distance.is_finite() && camera_distance > 0.0 {
            sampled.environment.camera_distance = camera_distance;
        }
        sampled.environment.camera_forward = cam_forward.to_array();
        return View {
            environment: Some(sampled.environment),
            sample,
            view_projection: projection_matrix(camera).to_cols_array_2d(),
            light_projection: light_matrix_for_camera(camera, focus_vec, sampled.light_direction)
                .to_cols_array_2d(),
            eye: eye_q16,
            light_direction: sampled.light_direction.to_array(),
            sun: sampled.sun,
            ambient: sampled.ambient,
            fog_bounds,
            fog_light: sampled.fog_light,
            exposure: sampled.exposure,
        };
    }

    View {
        environment: None,
        sample,
        view_projection: projection_matrix(camera).to_cols_array_2d(),
        light_projection: light_matrix_for_camera(camera, focus_vec, Vec3::Z).to_cols_array_2d(),
        eye: eye_q16,
        light_direction: Vec3::Z.to_array(),
        sun: [0.0; 3],
        ambient: [0.0; 3],
        fog_bounds,
        fog_light: 0.0,
        exposure: 1.0,
    }
}

const OFF_FRUSTUM_LIGHT_PROJECTION: [[f32; 4]; 4] = [
    [0.0, 0.0, 0.0, 0.0],
    [0.0, 0.0, 0.0, 0.0],
    [0.0, 0.0, 0.0, 0.0],
    [10.0, 10.0, 10.0, 1.0],
];

fn angle_vectors(angles_deg: [f32; 3]) -> (Vec3, Vec3, Vec3) {
    let (sp, cp) = libm::sincosf(angles_deg[0].to_radians());
    let (sy, cy) = libm::sincosf(angles_deg[1].to_radians());
    let (sr, cr) = libm::sincosf(angles_deg[2].to_radians());
    let forward = Vec3::new(cp * cy, cp * sy, -sp);
    let right = Vec3::new(-sr * sp * cy + cr * sy, -sr * sp * sy - cr * cy, -sr * cp);
    let up = Vec3::new(cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp);
    (forward, right, up)
}

fn clamp_q16(value: f32) -> i32 {
    let scaled = (f64::from(value) * 65536.0).round();
    scaled.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Source 2 `PortraitFOV` / `<DOTAScenePanel fov=...>` horizontal-FOV perspective matrix
/// (`sx = 1 / tan(0.5 * hfov)`, `sy = sx * aspect`), right-handed WebGPU depth `[0..1]`.
const PORTRAIT_NEAR: f32 = 4.0;
/// Source 2 `point_camera` entity FGD defaults when neither cooked `SceneCamera` nor `default_portrait` is mounted.
const POINT_CAMERA_DEFAULT_FOV: f32 = 90.0;
const POINT_CAMERA_DEFAULT_NEAR: f32 = 4.0;
const POINT_CAMERA_DEFAULT_FAR: f32 = 10_000.0;

fn portrait_perspective(
    eye: Vec3,
    basis: [Vec3; 3],
    hfov_deg: f32,
    aspect: f32,
    near: f32,
    far: f32,
) -> [[f32; 4]; 4] {
    let [right, up, forward] = basis;
    let clamped_fov = if hfov_deg.is_finite() {
        hfov_deg.clamp(1.0, 179.0)
    } else {
        POINT_CAMERA_DEFAULT_FOV
    };
    let safe_aspect = if aspect.is_finite() {
        aspect.max(1e-3)
    } else {
        1.0
    };
    let near = if near.is_finite() && near > 0.0 {
        near
    } else {
        POINT_CAMERA_DEFAULT_NEAR
    };
    let far = if far.is_finite() && far > near {
        far
    } else {
        near + POINT_CAMERA_DEFAULT_FAR
    };
    let sx = 1.0 / libm::tanf(0.5 * clamped_fov.to_radians()).max(1e-4);
    let sy = sx * safe_aspect;
    let a = far / (far - near);
    let b = -far * near / (far - near);
    let view = Mat4::from_cols(
        Vec4::new(right.x, up.x, forward.x, 0.0),
        Vec4::new(right.y, up.y, forward.y, 0.0),
        Vec4::new(right.z, up.z, forward.z, 0.0),
        Vec4::new(-right.dot(eye), -up.dot(eye), -forward.dot(eye), 1.0),
    );
    let proj = Mat4::from_cols(
        Vec4::new(sx, 0.0, 0.0, 0.0),
        Vec4::new(0.0, sy, 0.0, 0.0),
        Vec4::new(0.0, 0.0, a, 1.0),
        Vec4::new(0.0, 0.0, b, 0.0),
    );
    (proj * view).to_cols_array_2d()
}

fn srgb_255_to_linear(c: f32, mult: f32) -> f32 {
    let srgb = (c / 255.0).clamp(0.0, 1.0);
    gemdota_draw::overlay::srgb_to_linear(srgb) * mult.max(0.0)
}

fn portrait_lighting_fields(light: &PortraitLight) -> ([f32; 3], [f32; 3], [f32; 3], Environment) {
    let (light_fwd, _, _) = angle_vectors(light.angles);
    let light_direction = (-light_fwd).normalize_or(Vec3::Z).to_array();
    let sun = light.color.map(|c| srgb_255_to_linear(c, light.scale));
    let ambient = light
        .ambient
        .map(|c| srgb_255_to_linear(c, light.ambient_scale));
    let shade = light
        .shadow
        .map(|c| srgb_255_to_linear(c, light.shadow_scale));
    // One that nothing falls on is a black shape, without so much as a gleam on its edges.
    let is_unlit = light.scale <= 0.0 && light.ambient_scale <= 0.0;
    let specular = light
        .specular
        .map(|c| srgb_255_to_linear(c, f32::from(!is_unlit)));
    let ambient_unscaled = light.ambient.map(|c| srgb_255_to_linear(c, 1.0));
    let ambient_direction = Vec3::from_array(light.ambient_direction)
        .normalize_or(Vec3::Z)
        .to_array();
    // `fog_start == fog_end == 0.0` cleanly disables distance fog in `surface.wgsl`.
    let env = Environment {
        sky_tint: [1.0; 3],
        ambient_direction,
        ambient_unscaled,
        is_unlit,
        shade,
        ground: shade,
        specular,
        specular_direction: light_direction,
        distance_fog: [0.0; 3],
        fog_start: 0.0,
        fog_end: 0.0,
        fog_exponent: 1.0,
        veil_tint: [0.0; 3],
        ..Environment::default()
    };
    (light_direction, sun, ambient, env)
}

/// How far `PortraitHeroRotation` turns a hero: the large model of the Loadout page by twice as much
/// as it says, the portrait of the About page by as much. Measured on build 7029 with Bane, whose
/// entry says -31.5 degrees, and Enigma, whose says -18.9.
#[must_use]
pub fn preset_turn(angles_deg: [f32; 3], is_large_model: bool) -> [f32; 3] {
    let times = if is_large_model { 2.0 } else { 1.0 };
    angles_deg.map(|angle| angle * times)
}

/// Convert Source 2 `PortraitHeroRotation` Euler angles `[pitch, yaw, roll]` (degrees)
/// into a normalized `[x, y, z, w]` quaternion in right-handed model space.
#[must_use]
pub fn portrait_hero_rotation_quat(angles_deg: [f32; 3]) -> [f32; 4] {
    if angles_deg.iter().all(|&a| !a.is_finite() || a.abs() < 1e-4) {
        return Quat::IDENTITY.to_array();
    }
    let (fwd, right, up) = angle_vectors(angles_deg);
    let q = Quat::from_mat3(&Mat3::from_cols(fwd, -right, up)).normalize();
    if q.is_finite() {
        q.to_array()
    } else {
        Quat::IDENTITY.to_array()
    }
}

/// Source 2 `ScaleFOVByWidthRatio` reference aspect (`4:3`) inverse (`3 / 4`).
/// Authored `PortraitFOV` / scene-panel `fov` values represent horizontal FOV at `4:3`, widened
/// Hor+ for panels wider than `4:3` and kept unchanged down to square ones. In a panel taller than
/// it is wide they span its height: the game stands a hero as tall in the high portrait of the
/// About page as a square one would, and cuts off what is beside it.
const SOURCE_PORTRAIT_INV_BASE_ASPECT: f32 = 3.0 / 4.0;

fn portrait_hfov_deg(raw_fov_deg: f32, eff_aspect: f32) -> f32 {
    let ratio = (eff_aspect * SOURCE_PORTRAIT_INV_BASE_ASPECT).max(eff_aspect.min(1.0));
    2.0 * libm::atanf(libm::tanf(0.5 * raw_fov_deg.clamp(1.0, 179.0).to_radians()) * ratio)
        .to_degrees()
}

/// How much wider than its entry says the portrait of the HUD is filmed, and how many degrees its
/// camera is turned to the right. Both were measured on build 7029 from eight buildings, which stand still in
/// their portraits, with entries from 30 to 65 degrees wide.
const HUD_PORTRAIT_FOV_SCALE: f32 = 1.2;
const HUD_PORTRAIT_YAW_DEG: f32 = -1.0;
/// Its picture is a square this many texels wide, of which [`HUD_PORTRAIT_INSETS`] choose a part.
const HUD_PORTRAIT_SIDE: f32 = 256.0;

/// The part of its picture that the portrait of the HUD shows, as a scale and an offset. An inset cuts
/// off the left and the top, and shows more on the right and at the bottom.
#[must_use]
pub fn hud_portrait_window() -> [[f32; 2]; 2] {
    let [left, right, top, bottom] = HUD_PORTRAIT_INSETS.map(f32::from);
    let scale = [right - left, bottom - top].map(|more| 1.0 + more / HUD_PORTRAIT_SIDE);
    [scale, [left, top].map(|inset| inset / HUD_PORTRAIT_SIDE)]
}

/// The part of that picture in a cell of the strip of units in hand: as much of it as there is, drawn
/// over the whole cell and behind its bars, with the unit in the middle and not to the left of the
/// statistics. Measured on films of build 7029 with Meepo, Arc Warden and Lone Druid. Their heads move,
/// so it may be off by a twentieth of the cell.
const STRIP_PORTRAIT_OFFSET: [f32; 2] = [-0.15, 0.06];

#[must_use]
pub fn strip_portrait_window() -> [[f32; 2]; 2] {
    [[1.0; 2], STRIP_PORTRAIT_OFFSET]
}

/// The view of a `<DOTAPortrait>` of the HUD, by the entry of its unit in `portraits.txt`.
#[must_use]
pub fn hud_portrait_view(
    portrait: &CookedPortrait,
    sample: Sample,
    opaque_background: bool,
) -> (View, [f32; 4]) {
    square_portrait_view(portrait, hud_portrait_window(), sample, opaque_background)
}

/// The view of a `window` of the square picture of a unit.
#[must_use]
pub fn square_portrait_view(
    portrait: &CookedPortrait,
    window: [[f32; 2]; 2],
    sample: Sample,
    opaque_background: bool,
) -> (View, [f32; 4]) {
    let [pitch, yaw, roll] = portrait.angles;
    let (forward, right, up) = angle_vectors([pitch, yaw + HUD_PORTRAIT_YAW_DEG, roll]);
    let eye = Vec3::from_array(portrait.position);
    let whole = portrait_perspective(
        eye,
        [right, up, forward],
        portrait.fov * HUD_PORTRAIT_FOV_SCALE,
        1.0,
        PORTRAIT_NEAR,
        portrait.far,
    );
    let [[width, height], [left, top]] = window;
    let scale = Vec3::new(1.0 / width, 1.0 / height, 1.0);
    let center = Vec3::new(2.0 * left + width - 1.0, 1.0 - 2.0 * top - height, 0.0);
    let window = Mat4::from_scale(scale) * Mat4::from_translation(-center);
    let view_projection = (window * Mat4::from_cols_array_2d(&whole)).to_cols_array_2d();
    portrait_scene(portrait, eye, view_projection, sample, opaque_background)
}

/// Build the isolated offscreen `<DOTALargeModelLoadout>` / `<DOTAScenePanel>` 3D view and clear
/// color strictly from a cooked `portraits.txt` or
/// `portraits_full_body_loadout.txt` entry in model-local origin space `(0, 0, 0)`.
///
/// Uses Source 2's clamped Hor+ `PortraitFOV` rule (`4:3` horizontal FOV widened for panels wider
/// than `4:3`, unchanged for narrower/square panels). The portrait of the HUD has a rule of its
/// own, see [`hud_portrait_view`].
#[must_use]
pub fn portrait_view(
    portrait: &CookedPortrait,
    attrs: &ScenePanelAttrs,
    sample: Sample,
    aspect: f32,
    opaque_background: bool,
) -> (View, [f32; 4]) {
    let q6_vec = |raw: [i32; 3]| {
        Vec3::new(
            raw[0] as f32 / 64.0,
            raw[1] as f32 / 64.0,
            raw[2] as f32 / 64.0,
        )
    };
    let eye = attrs
        .camera_origin_q6
        .map_or_else(|| Vec3::from_array(portrait.position), q6_vec);
    let basis = if let Some(look_at_q6) = attrs.look_at_q6 {
        look_at_basis(eye, q6_vec(look_at_q6))
    } else {
        let (fwd, right, up) = angle_vectors(portrait.angles);
        [right, up, fwd]
    };
    let raw_fov = attrs.fov_q6.map_or(portrait.fov, |q| q as f32 / 64.0);
    // Horizontal-FOV projection has pixel aspect ratio `aspect / eff_aspect`;
    // `squarePixels="true"` therefore uses `eff_aspect == aspect`.
    let eff_aspect = if attrs.square_pixels.unwrap_or(true) {
        aspect
    } else {
        1.0
    };
    let hfov_deg = portrait_hfov_deg(raw_fov, eff_aspect);
    let view_projection = portrait_perspective(
        eye,
        basis,
        hfov_deg,
        eff_aspect,
        PORTRAIT_NEAR,
        portrait.far,
    );
    portrait_scene(portrait, eye, view_projection, sample, opaque_background)
}

/// A view by the light of a portrait, and what it is cleared to.
fn portrait_scene(
    portrait: &CookedPortrait,
    eye: Vec3,
    view_projection: [[f32; 4]; 4],
    sample: Sample,
    opaque_background: bool,
) -> (View, [f32; 4]) {
    let (light_direction, sun, ambient, environment) = portrait_lighting_fields(&portrait.light);
    let clear = [0.0, 0.0, 0.0, if opaque_background { 1.0 } else { 0.0 }];
    let view = View {
        environment: Some(environment),
        sample,
        view_projection,
        light_projection: OFF_FRUSTUM_LIGHT_PROJECTION,
        eye: [clamp_q16(eye.x), clamp_q16(eye.y), clamp_q16(eye.z)],
        light_direction,
        sun,
        ambient,
        fog_bounds: [0.0, 0.0, 1.0, 1.0],
        fog_light: 1.0,
        exposure: 1.0,
    };
    (view, clear)
}

fn look_at_basis(eye: Vec3, target: Vec3) -> [Vec3; 3] {
    let forward = (target - eye).normalize_or(Vec3::Y);
    let world_up = if forward.z.abs() > 0.98 {
        Vec3::Y
    } else {
        Vec3::Z
    };
    let right = forward.cross(world_up).normalize_or(Vec3::X);
    let up = right.cross(forward).normalize_or(Vec3::Z);
    [right, up, forward]
}

fn attrs_camera_view(
    attrs: &ScenePanelAttrs,
    scene_camera: Option<&SceneCamera>,
    default_portrait: Option<&CookedPortrait>,
    default_square_pixels: bool,
    sample: Sample,
    aspect: f32,
) -> View {
    let q6_vec = |raw: [i32; 3]| {
        Vec3::new(
            raw[0] as f32 / 64.0,
            raw[1] as f32 / 64.0,
            raw[2] as f32 / 64.0,
        )
    };
    let (base_eye, base_basis, base_fov, near, far, cam_square) = if let Some(cam) = scene_camera {
        let (fwd, right, up) = angle_vectors(cam.angles);
        (
            Vec3::from_array(cam.origin),
            [right, up, fwd],
            cam.fov,
            cam.near,
            cam.far,
            cam.use_screen_aspect,
        )
    } else if let Some(p) = default_portrait {
        let (fwd, right, up) = angle_vectors(p.angles);
        (
            Vec3::from_array(p.position),
            [right, up, fwd],
            p.fov,
            PORTRAIT_NEAR,
            p.far,
            default_square_pixels,
        )
    } else {
        (
            Vec3::ZERO,
            [Vec3::X, Vec3::Z, Vec3::Y],
            POINT_CAMERA_DEFAULT_FOV,
            POINT_CAMERA_DEFAULT_NEAR,
            POINT_CAMERA_DEFAULT_FAR,
            default_square_pixels,
        )
    };
    let eye = attrs.camera_origin_q6.map_or(base_eye, q6_vec);
    let basis = if let Some(look_at) = attrs.look_at_q6 {
        look_at_basis(eye, q6_vec(look_at))
    } else if attrs.camera_origin_q6.is_some()
        && scene_camera.is_none()
        && default_portrait.is_none()
    {
        look_at_basis(eye, Vec3::ZERO)
    } else {
        base_basis
    };
    let raw_fov = attrs.fov_q6.map_or(base_fov, |q| q as f32 / 64.0);
    // Horizontal-FOV projection has pixel aspect ratio `aspect / eff_aspect`;
    // square pixels therefore use `eff_aspect == aspect`.
    let eff_aspect = if attrs.square_pixels.unwrap_or(cam_square) {
        aspect
    } else {
        1.0
    };
    // A camera of the map is as wide as it was authored, whatever the shape of its panel.
    let hfov_deg = if scene_camera.is_some() && attrs.fov_q6.is_none() {
        raw_fov
    } else {
        portrait_hfov_deg(raw_fov, eff_aspect)
    };
    let view_projection = portrait_perspective(eye, basis, hfov_deg, eff_aspect, near, far);
    let (light_direction, sun, ambient, environment) = match default_portrait {
        Some(p) => {
            let (ld, s, a, env) = portrait_lighting_fields(&p.light);
            (ld, s, a, Some(env))
        }
        None => ([0.0, 0.0, 1.0], [0.0; 3], [0.0; 3], None),
    };
    View {
        environment,
        sample,
        view_projection,
        light_projection: OFF_FRUSTUM_LIGHT_PROJECTION,
        eye: [clamp_q16(eye.x), clamp_q16(eye.y), clamp_q16(eye.z)],
        light_direction,
        sun,
        ambient,
        fog_bounds: [0.0, 0.0, 1.0, 1.0],
        fog_light: 1.0,
        exposure: 1.0,
    }
}

/// Build an offscreen `<DOTAScenePanel>` camera and linear clear color strictly from cooked
/// `point_camera` entities, cooked `scripts/npc/portraits.txt` `"default"` lighting/framing,
/// and per-panel XML overrides (`cameraOrigin`, `lookAt`, `fov`, `squarePixels`).
#[must_use]
pub fn scene_panel_view(
    attrs: &ScenePanelAttrs,
    scene_camera: Option<&SceneCamera>,
    default_portrait: Option<&CookedPortrait>,
    sample: Sample,
    aspect: f32,
    opaque_background: bool,
) -> (View, [f32; 4]) {
    let view = attrs_camera_view(attrs, scene_camera, default_portrait, true, sample, aspect);
    let clear = [0.0, 0.0, 0.0, if opaque_background { 1.0 } else { 0.0 }];
    (view, clear)
}

/// Build the bounded offscreen `<DOTAParticleScenePanel>` sub-viewport camera honoring cooked
/// scene cameras (`UseScreenAspectRatio`), `default_portrait`, and XML camera attributes.
#[must_use]
pub fn particle_scene_view(
    attrs: &ScenePanelAttrs,
    scene_camera: Option<&SceneCamera>,
    default_portrait: Option<&CookedPortrait>,
    sample: Sample,
    aspect: f32,
) -> View {
    attrs_camera_view(attrs, scene_camera, default_portrait, false, sample, aspect)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::{Angle, Fixed, Vec2};
    use gemdota_engine::api::TerrainGrid;

    fn test_lighting() -> WorldLighting {
        let day_dir = [-0.406_736_64, 0.0, 0.913_545_4];
        let night_dir = [0.511_882_2, 0.137_158_42, 0.848_048_1];
        let day_spec = [-0.098_606_56, 0.427_141_6, 0.898_794_05];
        let night_spec = [0.099_597_64, 0.564_865_35, 0.819_152_06];
        let radiant_day = ZoneShade {
            sun_direction: day_dir,
            ambient_direction: day_dir,
            specular_direction: day_spec,
            sun: [2.2, 1.918, 1.421],
            sun_scale: 5.0,
            ambient: [0.312, 0.599, 1.111],
            ambient_unscaled: [0.0624, 0.1198, 0.2222],
            shade: [0.083, 0.125, 0.178],
            shade_unscaled: [0.055, 0.083, 0.119],
            ground: [0.052, 0.078, 0.111],
            specular: [1.0, 0.913, 0.716],
            specular_power: 28.0,
            specular_independence: 0.0,
            ambient_shadow_amount: 0.0,
            fog: [0.402, 0.546, 0.716],
            fog_start: 1200.0,
            fog_end: 4500.0,
            height_fog_color: [0.57, 0.78, 0.94],
            height_fog_density: 0.0,
            height_fog_max_z: 512.0,
            height_fog_falloff: 0.125,
            height_fog_exclusion_inner_radius: 1024.0,
            height_fog_exclusion_height_bias: 128.0,
            height_fog_scale: [1024.0, 1024.0],
            height_fog_rotation: [-33.0, 0.0],
            height_fog_type: 0,
            height_fog_scroll0: [33.0, -33.0],
            height_fog_scroll1: [33.0, -33.0],
            veil_darkness: 2.7,
            veil_tint: [0.004, 0.008, 0.016],
            sky_tint: [1.0, 1.0, 1.0],
        };
        let radiant_night = ZoneShade {
            sun_direction: night_dir,
            ambient_direction: night_dir,
            specular_direction: night_spec,
            sun: [0.172, 0.311, 0.747],
            sun_scale: 5.0,
            ambient: [0.026, 0.061, 0.188],
            ambient_unscaled: [0.0052, 0.0122, 0.0376],
            shade: [0.015, 0.029, 0.072],
            shade_unscaled: [0.01, 0.019, 0.048],
            ground: [0.007, 0.013, 0.032],
            specular: [0.223, 0.376, 0.791],
            specular_power: 28.0,
            specular_independence: 0.0,
            ambient_shadow_amount: 0.0,
            fog: [0.021, 0.038, 0.102],
            fog_start: 900.0,
            fog_end: 3600.0,
            height_fog_color: [0.16, 0.34, 0.74],
            height_fog_density: 0.1,
            height_fog_max_z: 512.0,
            height_fog_falloff: 0.125,
            height_fog_exclusion_inner_radius: 1024.0,
            height_fog_exclusion_height_bias: 128.0,
            height_fog_scale: [1024.0, 1024.0],
            height_fog_rotation: [-33.0, 0.0],
            height_fog_type: 0,
            height_fog_scroll0: [33.0, -33.0],
            height_fog_scroll1: [33.0, -33.0],
            veil_darkness: 3.2,
            veil_tint: [0.008, 0.016, 0.031],
            sky_tint: [0.188, 0.262, 0.456],
        };
        let dire_day = ZoneShade {
            sun_direction: day_dir,
            ambient_direction: day_dir,
            specular_direction: day_spec,
            sun: [1.424, 0.873, 0.633],
            sun_scale: 5.0,
            ambient: [0.207, 0.172, 0.245],
            ambient_unscaled: [0.0414, 0.0344, 0.049],
            shade: [0.055, 0.041, 0.064],
            shade_unscaled: [0.037, 0.027, 0.043],
            ground: [0.037, 0.027, 0.043],
            specular: [0.716, 0.456, 0.352],
            specular_power: 28.0,
            specular_independence: 0.0,
            ambient_shadow_amount: 0.0,
            fog: [0.188, 0.127, 0.156],
            fog_start: 1100.0,
            fog_end: 4200.0,
            height_fog_color: [0.77, 0.69, 0.81],
            height_fog_density: 0.0,
            height_fog_max_z: 512.0,
            height_fog_falloff: 0.125,
            height_fog_exclusion_inner_radius: 1024.0,
            height_fog_exclusion_height_bias: 128.0,
            height_fog_scale: [1024.0, 1024.0],
            height_fog_rotation: [-33.0, 0.0],
            height_fog_type: 0,
            height_fog_scroll0: [33.0, -33.0],
            height_fog_scroll1: [33.0, -33.0],
            veil_darkness: 2.9,
            veil_tint: [0.012, 0.008, 0.020],
            sky_tint: [0.644, 0.515, 0.578],
        };
        WorldLighting {
            zones: vec![
                LightZone {
                    center: [-4000.0, -4000.0],
                    inner: 2000.0,
                    outer: 8000.0,
                    day: radiant_day,
                    night: radiant_night,
                },
                LightZone {
                    center: [4000.0, 4000.0],
                    inner: 2000.0,
                    outer: 8000.0,
                    day: dire_day,
                    night: radiant_night,
                },
            ],
            fog_exponent: 2.0,
            fog_max_density: 1.0,
            no_reflection_fog: true,
            turn_secs: 5.0,
            exposure: 1.0,
            specular_power: 28.0,
            bloom_scale: 20.0,
            color_lut: None,
            cloud_texture: None,
            cloud_scale: 8000.0,
            cloud1_dir: [1.0, 0.0],
            cloud1_speed: 15.0,
            cloud2_dir: [0.0707, 0.9975],
            cloud2_speed: 10.0,
            fow_clouds_texture: None,
            height_fog_texture0: None,
            height_fog_texture1: None,
            height_fog_opacity_map: None,
            height_fog_flow_map: None,
        }
    }

    /// The camera of a portrait looks at the front of the hero, along -x. A hand that drags to the right
    /// turns the front to its own right.
    #[test]
    fn a_hero_who_is_turned_further_looks_to_the_right_of_who_sees_them() {
        let front = |yaw: f32| {
            let [x, y, z] = [0.0, yaw, 0.0];
            let turn = Quat::from_array(portrait_hero_rotation_quat([x, y, z]));
            turn * Vec3::X
        };
        let right_of_the_camera = Vec3::NEG_X.cross(Vec3::Z);
        assert!((front(0.0) - Vec3::X).length() < 1e-5);
        assert!((front(90.0) - right_of_the_camera).length() < 1e-5);
        assert!((front(180.0) + Vec3::X).length() < 1e-5);
    }

    #[test]
    fn a_preset_turns_the_large_model_of_a_hero_twice_and_its_portrait_once() {
        let bane = [0.0, -31.5, 0.0];
        assert_eq!(preset_turn(bane, true), [0.0, -63.0, 0.0]);
        assert_eq!(preset_turn(bane, false), bane);
    }

    #[test]
    fn projection_matches_engine_camera_ray_pixel_exactly() {
        let terrain = TerrainGrid::flat(Fixed::ZERO);
        let eye = WorldPoint::at(Vec2::from_ints(512, -1423), Fixed::from_int(1039));
        for (viewport, focal) in [([1280, 720], 686), ([1920, 1080], 1028)] {
            let cam = Camera::new(
                eye,
                Angle { brads: 16384 },
                Angle { brads: 54613 },
                viewport,
                focal,
            )
            .unwrap();
            let pixel = [viewport[0] * 7 / 10, viewport[1] / 3];
            let depth = terrain.ray_depth(&cam, pixel).unwrap();
            let pt_raw = cam.world_point_at(pixel, depth).unwrap();
            let pt = Vec4::new(
                pt_raw[0] as f32 * Q16_INV,
                pt_raw[1] as f32 * Q16_INV,
                pt_raw[2] as f32 * Q16_INV,
                1.0,
            );
            let clip = projection_matrix(&cam) * pt;
            let ndc = clip.truncate() / clip.w;
            let px = (ndc.x * 0.5 + 0.5) * viewport[0] as f32;
            let py = (0.5 - ndc.y * 0.5) * viewport[1] as f32;
            assert!(
                (px - pixel[0] as f32).abs() < 0.05,
                "viewport={viewport:?} px={px}"
            );
            assert!(
                (py - pixel[1] as f32).abs() < 0.05,
                "viewport={viewport:?} py={py}"
            );
            assert!(
                (0.0..=1.0).contains(&ndc.z),
                "viewport={viewport:?} ndc.z={}",
                ndc.z
            );
        }
    }

    #[test]
    fn upward_terrain_normal_receives_positive_sunlight_and_valid_shadow_order() {
        let lighting = test_lighting();
        let focus = WorldPoint::at(Vec2::from_ints(-2000, -2000), Fixed::from_int(128));
        let cam = Camera::new(
            WorldPoint::at(Vec2::from_ints(-2000, -2600), Fixed::from_int(1167)),
            Angle { brads: 16384 },
            Angle { brads: 54613 },
            [1280, 720],
            686,
        )
        .unwrap();
        let view = camera_view(
            &cam,
            focus,
            None,
            Some(&lighting),
            [0.0, 0.0],
            Sample::END,
            [-9472.0, -9472.0, 18944.0, 18944.0],
        );

        let light = Vec3::from_array(view.light_direction);
        let ndotl = Vec3::Z.dot(light);
        assert!(
            ndotl > 0.8,
            "expected positive sun dot(up, light), got {ndotl}"
        );

        let lp = Mat4::from_cols_array_2d(&view.light_projection);
        let ground = Vec3::new(-2000.0, -2000.0, 128.0);
        let caster = Vec3::new(-2000.0, -2000.0, 328.0);
        let g_clip = lp * ground.extend(1.0);
        let g_ndc = g_clip.truncate() / g_clip.w;
        let c_clip = lp * caster.extend(1.0);
        let c_ndc = c_clip.truncate() / c_clip.w;

        assert!((-1.0..=1.0).contains(&g_ndc.x), "g_ndc.x={}", g_ndc.x);
        assert!((-1.0..=1.0).contains(&g_ndc.y), "g_ndc.y={}", g_ndc.y);
        assert!((0.0..=1.0).contains(&g_ndc.z), "g_ndc.z={}", g_ndc.z);
        assert!(
            c_ndc.z < g_ndc.z,
            "object above ground must be closer to sun: caster={} ground={}",
            c_ndc.z,
            g_ndc.z
        );
    }

    #[test]
    fn day_vs_night_and_radiant_vs_dire_produce_distinct_environments() {
        let lighting = test_lighting();
        let rad_day = sample_lighting(&lighting, [-4000.0, -4000.0], 0.0);
        let rad_night = sample_lighting(&lighting, [-4000.0, -4000.0], 1.0);
        let dire_day = sample_lighting(&lighting, [4000.0, 4000.0], 0.0);

        assert!(rad_day.sun[0] > rad_night.sun[0]);
        assert!(rad_day.environment.distance_fog != rad_night.environment.distance_fog);
        assert!(rad_day.sun != dire_day.sun);
        assert!(rad_day.environment.distance_fog != dire_day.environment.distance_fog);
        assert!(rad_day.fog_light > 0.0 && rad_day.fog_light <= 1.0);
        assert!(rad_day.environment.fog_end > rad_day.environment.fog_start);

        let cam = Camera::new(
            WorldPoint::at(Vec2::from_ints(0, -600), Fixed::from_int(1039)),
            Angle { brads: 16384 },
            Angle { brads: 54613 },
            [1280, 720],
            686,
        )
        .unwrap();
        let view = camera_view(
            &cam,
            WorldPoint::at(Vec2::ZERO, Fixed::ZERO),
            None,
            Some(&lighting),
            [0.0, 0.0],
            Sample::START,
            [-9472.0, -9472.0, 18944.0, 18944.0],
        );
        assert!(view.environment.is_some());
    }

    #[test]
    fn scene_and_particle_panel_views_honor_camera_attributes() {
        let default_attrs = ScenePanelAttrs::default();
        let (base_view, base_clear) =
            scene_panel_view(&default_attrs, None, None, Sample::START, 1.5, true);
        let custom_attrs = ScenePanelAttrs {
            camera_origin_q6: Some([120 * 64, -80 * 64, 90 * 64]),
            look_at_q6: Some([0, 0, 40 * 64]),
            fov_q6: Some(45 * 64),
            square_pixels: Some(false),
            ..ScenePanelAttrs::default()
        };
        let (custom_view, custom_clear) =
            scene_panel_view(&custom_attrs, None, None, Sample::START, 1.5, false);
        assert_ne!(base_view.view_projection, custom_view.view_projection);
        assert_ne!(base_view.eye, custom_view.eye);
        assert_eq!(base_clear, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(custom_clear, [0.0, 0.0, 0.0, 0.0]);

        let mut square_attrs = custom_attrs.clone();
        square_attrs.square_pixels = Some(true);
        let (square_view, _) =
            scene_panel_view(&square_attrs, None, None, Sample::START, 1.5, false);
        assert_ne!(square_view.view_projection, custom_view.view_projection);

        let p_default = particle_scene_view(&default_attrs, None, None, Sample::START, 1.5);
        let p_custom = particle_scene_view(&custom_attrs, None, None, Sample::START, 1.5);
        assert_ne!(p_default.view_projection, p_custom.view_projection);
        assert_ne!(p_default.eye, p_custom.eye);
    }

    /// Measured on build 7029 from buildings, whose portraits stand still.
    #[test]
    fn a_portrait_of_the_hud_is_wider_than_its_entry_and_off_the_middle_of_its_panel() {
        const PANEL: f32 = 175.0;
        let portrait = CookedPortrait {
            position: [0.0, 0.0, 100.0],
            angles: [0.0; 3],
            fov: 50.0,
            far: 1000.0,
            light: PortraitLight {
                position: [0.0; 3],
                angles: [0.0; 3],
                fov: 60.0,
                distance: 100.0,
                color: [1.0; 3],
                scale: 1.0,
                shadow: [0.0; 3],
                shadow_scale: 1.0,
                ambient: [1.0; 3],
                ambient_scale: 1.0,
                specular: [0.0; 3],
                ambient_direction: [0.0, 0.0, 1.0],
            },
            background: None,
            hide_particles: false,
            activity: String::new(),
            fallback_activity: String::new(),
            pose: None,
            effect: None,
        };
        let (view, _) = hud_portrait_view(&portrait, Sample::START, false);
        let on_panel = |yaw_deg: f32, pitch_deg: f32| {
            let (forward, ..) = angle_vectors([pitch_deg, yaw_deg, 0.0]);
            let point = Vec3::from_array(portrait.position) + forward * 200.0;
            let clip = Mat4::from_cols_array_2d(&view.view_projection) * point.extend(1.0);
            let [x, y] = [clip.x / clip.w, clip.y / clip.w];
            [(1.0 + x) / 2.0 * PANEL, (1.0 - y) / 2.0 * PANEL].map(|at| (at * 10.0).round() / 10.0)
        };
        // One degree right of where the entry looks is all but the middle, thirty more each way
        // the edge.
        assert_eq!(on_panel(-1.0, 0.0), [86.1, 86.5]);
        assert_eq!(on_panel(29.0, 0.0), [-1.4, 86.5]);
        assert_eq!(on_panel(-31.0, 0.0), [173.6, 86.5]);
        assert_eq!(on_panel(-1.0, 30.0), [86.1, 175.0]);
    }

    #[test]
    fn square_pixels_produces_isotropic_screen_projection_on_nonsquare_panel() {
        let panel_w = 1600.0_f32;
        let panel_h = 900.0_f32;
        let aspect = panel_w / panel_h;
        let eye = Vec3::new(0.0, -240.0, 0.0);
        let target = Vec3::ZERO;
        let attrs_base = ScenePanelAttrs {
            camera_origin_q6: Some([0, -240 * 64, 0]),
            look_at_q6: Some([0, 0, 0]),
            fov_q6: Some(40 * 64),
            ..ScenePanelAttrs::default()
        };
        let project_px = |vp: &[[f32; 4]; 4], pt: Vec3| -> [f32; 2] {
            let clip = Mat4::from_cols_array_2d(vp) * pt.extend(1.0);
            let ndc = clip.truncate() / clip.w;
            [(ndc.x * 0.5 + 0.5) * panel_w, (0.5 - ndc.y * 0.5) * panel_h]
        };
        let step_ratio = |vp: &[[f32; 4]; 4]| -> f32 {
            let c = project_px(vp, target);
            let r = project_px(vp, target + Vec3::new(10.0, 0.0, 0.0));
            let u = project_px(vp, target + Vec3::new(0.0, 0.0, 10.0));
            let dx = (r[0] - c[0]).abs();
            let dy = (u[1] - c[1]).abs();
            dx / dy
        };

        // ScenePanel defaults to square pixels (`squarePixels` omitted or `"true"`): dx == dy.
        let (scene_default, _) =
            scene_panel_view(&attrs_base, None, None, Sample::START, aspect, false);
        assert!(
            (step_ratio(&scene_default.view_projection) - 1.0).abs() < 1e-4,
            "default scene_panel_view must preserve 1:1 square pixels, got {}",
            step_ratio(&scene_default.view_projection)
        );
        // Verify clamped Hor+ horizontal FOV exactness: at z = 240 with authored 4:3 fov = 40°
        // on a 16:9 panel (`ratio = 16/9 * 3/4 = 4/3`), x = 240 * tan(20°) * 4/3 hits NDC x = +1.0,
        // while a 1:1 panel (`ratio = 1.0`) keeps raw 40° unzoomed (`portrait_hfov_deg == 40.0`).
        let ratio = (aspect * SOURCE_PORTRAIT_INV_BASE_ASPECT).max(1.0);
        let half_w_world = 240.0 * libm::tanf(20.0_f32.to_radians()) * ratio;
        let edge_px = project_px(
            &scene_default.view_projection,
            Vec3::new(half_w_world, 0.0, 0.0),
        );
        assert!(
            (edge_px[0] - panel_w).abs() < 1e-2,
            "clamped Hor+ FOV must map half-width {half_w_world} to right edge {panel_w}, got {}",
            edge_px[0]
        );
        assert!(
            (portrait_hfov_deg(25.0, 1.0) - 25.0).abs() < 1e-4,
            "1:1 HUD portrait must keep authored FOV unchanged"
        );
        assert!(
            (portrait_hfov_deg(25.0, 4.0 / 3.0) - 25.0).abs() < 1e-4,
            "4:3 panel must match authored FOV exactly"
        );
        assert!(
            portrait_hfov_deg(25.0, 16.0 / 9.0) > 32.0,
            "16:9 showcase must widen Hor+ above authored 4:3 FOV"
        );
        let tall = portrait_hfov_deg(25.0, 0.72).to_radians();
        let height = libm::tanf(0.5 * tall) / 0.72;
        assert!(
            (height - libm::tanf(12.5_f32.to_radians())).abs() < 1e-5,
            "a panel taller than wide must span the authored FOV from top to bottom, got {height}"
        );
        let mut attrs_true = attrs_base.clone();
        attrs_true.square_pixels = Some(true);
        let (scene_sq, _) = scene_panel_view(&attrs_true, None, None, Sample::START, aspect, false);
        assert!((step_ratio(&scene_sq.view_projection) - 1.0).abs() < 1e-4);

        // Explicit squarePixels="false" stretches by panel aspect (`16/9`).
        let mut attrs_false = attrs_base.clone();
        attrs_false.square_pixels = Some(false);
        let (scene_stretch, _) =
            scene_panel_view(&attrs_false, None, None, Sample::START, aspect, false);
        assert!(
            (step_ratio(&scene_stretch.view_projection) - aspect).abs() < 1e-4,
            "squarePixels=false must stretch by aspect {aspect}, got {}",
            step_ratio(&scene_stretch.view_projection)
        );

        // ParticleScenePanel stretches when omitted and locks 1:1 when `squarePixels="true"`.
        let part_default = particle_scene_view(&attrs_base, None, None, Sample::START, aspect);
        assert!((step_ratio(&part_default.view_projection) - aspect).abs() < 1e-4);
        let part_sq = particle_scene_view(&attrs_true, None, None, Sample::START, aspect);
        assert!((step_ratio(&part_sq.view_projection) - 1.0).abs() < 1e-4);

        // Keep eye used cleanly.
        assert_eq!(scene_default.eye, [0, clamp_q16(eye.y), 0]);
    }

    #[test]
    fn shadow_frustum_texel_snapping_keeps_sub_texel_shifts_stable_and_fits_camera() {
        let sun = Vec3::new(-0.406_736_64, 0.0, 0.913_545_4);
        let focus = Vec3::new(1000.0, -500.0, 128.0);
        // Compute light-space right/up axes to apply a strictly sub-texel shift within one cell.
        let m0 = light_matrix(focus, sun);
        let lx = Vec3::new(m0.x_axis.x, m0.y_axis.x, m0.z_axis.x).normalize();
        let ly = Vec3::new(m0.x_axis.y, m0.y_axis.y, m0.z_axis.y).normalize();
        let base = focus + lx * 0.25 + ly * 0.25;
        let m_base = light_matrix(base, sun);
        // Shift by 0.2 world units (< texel_world = 4800/2048 ~= 2.34) along light X/Y:
        // stays inside the same floor() cell so the shadow matrix is bit-for-bit identical.
        let m_sub = light_matrix(base + lx * 0.2 + ly * 0.2, sun);
        assert_eq!(
            m_base.to_cols_array_2d(),
            m_sub.to_cols_array_2d(),
            "sub-texel shift within one shadow texel cell must keep light_matrix bit-identical"
        );

        // Large pan across many texels: a fixed world point's fractional shadow-texel phase stays invariant.
        let m_far = light_matrix(base + lx * 137.3 - ly * 89.7, sun);
        let probe = Vec4::new(1050.0, -480.0, 128.0, 1.0);
        let texel_xy = |m: Mat4| {
            let clip = m * probe;
            let u = (clip.x / clip.w * 0.5 + 0.5) * SHADOW_MAP_SIZE as f32;
            let v = (0.5 - clip.y / clip.w * 0.5) * SHADOW_MAP_SIZE as f32;
            (u, v)
        };
        let (u0, v0) = texel_xy(m_base);
        let (u1, v1) = texel_xy(m_far);
        let du_frac = (u1 - u0) - (u1 - u0).round();
        let dv_frac = (v1 - v0) - (v1 - v0).round();
        assert!(
            du_frac.abs() < 1e-3 && dv_frac.abs() < 1e-3,
            "large pan must shift shadow texels by exact integers: du={:.4} dv={:.4}",
            u1 - u0,
            v1 - v0
        );

        // Camera-fitted frustum covers default gameplay zoom tightly and expands when zoomed out.
        let cam_default = Camera::new(
            WorldPoint::at(Vec2::from_ints(0, -600), Fixed::from_int(1167)),
            Angle { brads: 16384 },
            Angle { brads: 54613 },
            [1280, 720],
            686,
        )
        .unwrap();
        let cam_zoomed_out = Camera::new(
            WorldPoint::at(Vec2::from_ints(0, -1000), Fixed::from_int(1860)),
            Angle { brads: 16384 },
            Angle { brads: 54613 },
            [1280, 720],
            686,
        )
        .unwrap();
        let (_, ext_default) = camera_shadow_bounds(&cam_default, Vec3::new(0.0, 0.0, 128.0));
        let (_, ext_far) = camera_shadow_bounds(&cam_zoomed_out, Vec3::new(0.0, 0.0, 128.0));
        assert!(
            ext_default < SHADOW_HALF_EXTENT && ext_far > ext_default,
            "camera-fitted shadow extent should tighten at default zoom ({ext_default}) and expand when zoomed out ({ext_far})"
        );
        let lp_cam = light_matrix_for_camera(&cam_default, Vec3::new(0.0, 0.0, 128.0), sun);
        let ground_clip = lp_cam * Vec4::new(0.0, 0.0, 128.0, 1.0);
        let ndc = ground_clip.truncate() / ground_clip.w;
        assert!((-1.0..=1.0).contains(&ndc.x) && (-1.0..=1.0).contains(&ndc.y));
        assert!((0.0..=1.0).contains(&ndc.z));
    }

    #[test]
    fn visible_point_lights_frustum_cull_and_stay_shuffle_invariant_in_canonical_id_order() {
        let cam = Camera::new(
            WorldPoint::at(Vec2::from_ints(0, -600), Fixed::from_int(1167)),
            Angle { brads: 16384 },
            Angle { brads: 54613 },
            [1280, 720],
            686,
        )
        .unwrap();
        let forward = vec![
            PointLight {
                id: 10,
                origin: [100.0, 0.0, 128.0],
                color: [2.0, 0.5, 0.2],
                radius: 400.0,
                start_falloff: 0.5,
            },
            PointLight {
                id: 2,
                origin: [-100.0, 50.0, 128.0],
                color: [1.0, 1.0, 0.5],
                radius: 300.0,
                start_falloff: 0.5,
            },
            PointLight {
                id: 1,
                origin: [9000.0, -9000.0, 128.0],
                color: [5.0, 5.0, 5.0],
                radius: 200.0,
                start_falloff: 0.5,
            },
        ];
        let mut reversed = forward.clone();
        reversed.reverse();
        let a = select_visible_point_lights(&cam, &forward, [0.0, 0.0]);
        let b = select_visible_point_lights(&cam, &reversed, [0.0, 0.0]);
        assert_eq!(
            a, b,
            "visible point lights must be strictly shuffle-invariant"
        );
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].id, 2);
        assert_eq!(a[1].id, 10);
    }

    #[test]
    fn visible_point_lights_rank_by_contribution_above_64_with_canonical_id_tiebreak() {
        let cam = Camera::new(
            WorldPoint::at(Vec2::from_ints(0, -600), Fixed::from_int(1167)),
            Angle { brads: 16384 },
            Angle { brads: 54613 },
            [1280, 720],
            686,
        )
        .unwrap();
        // Build 80 visible lights:
        // - IDs 1..=20: dim, small radius near the far edge of the frustum (low contribution).
        // - IDs 21..=80: bright, large radius near the camera focus (high contribution).
        // Also place 8 equal-contribution lights at IDs 1..=8 to exercise canonical ID tie-break.
        let mut lights = Vec::with_capacity(80);
        for id in 1..=20u32 {
            lights.push(PointLight {
                id,
                origin: [280.0, 260.0, 128.0],
                color: [0.1, 0.1, 0.1],
                radius: 80.0,
                start_falloff: 0.5,
            });
        }
        for id in 21..=80u32 {
            lights.push(PointLight {
                id,
                origin: [((id as i32 - 50) * 4) as f32, 0.0, 128.0],
                color: [3.0, 1.5, 0.5],
                radius: 400.0,
                start_falloff: 0.5,
            });
        }
        let mut reversed = lights.clone();
        reversed.reverse();
        let selected = select_visible_point_lights(&cam, &lights, [0.0, 0.0]);
        let selected_rev = select_visible_point_lights(&cam, &reversed, [0.0, 0.0]);
        assert_eq!(selected.len(), gemdota_draw::MAX_VISIBLE_POINT_LIGHTS);
        assert_eq!(
            selected, selected_rev,
            "ranking >64 point lights must be strictly shuffle-invariant"
        );
        assert!(
            selected.windows(2).all(|w| w[0].id < w[1].id),
            "selected lights must remain in canonical ascending ID order"
        );
        // All 60 bright high-ID lights (21..=80) beat the 20 dim low-ID lights; the 4 remaining slots
        // break ties deterministically by lowest canonical ID (1, 2, 3, 4).
        let ids: Vec<u32> = selected.iter().map(|l| l.id).collect();
        assert_eq!(&ids[..4], &[1, 2, 3, 4]);
        assert!(
            (21..=80).all(|id| ids.contains(&id)),
            "all 60 high-contribution lights must survive over dim lower-ID lights"
        );
    }
}
