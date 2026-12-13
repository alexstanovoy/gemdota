//! Exact projection and asset-driven regional lighting matching
//! `gemdota2_engine::api::Camera` and cooked `gemdota2_assets::WorldLighting`
//! to `gemdota2_render::View`.
use gemdota2_assets::world::{LightZone, WorldLighting, ZoneShade};
use gemdota2_engine::api::{Camera, WorldFrame, WorldPoint};
use gemdota2_render::{Environment, Sample, View};
use glam::{Mat4, Vec3, Vec4};
use heatel::world::LightAngles;

const Q16_INV: f32 = 1.0 / 65536.0;
const Q30_INV: f32 = 1.0 / 1_073_741_824.0;
const NEAR: f32 = 16.0;
const FAR: f32 = 16384.0;
const SHADOW_DISTANCE: f32 = 5000.0;
const SHADOW_HALF_EXTENT: f32 = 2400.0;
const SHADOW_NEAR: f32 = 1.0;
const SHADOW_FAR: f32 = 10000.0;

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
/// pixel mapping matches `gemdota2_engine::api::Camera::project` identically.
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

    // Camera space: (dot(right, p - eye), dot(up, p - eye), dot(forward, p - eye))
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

/// Build an orthographic shadow view-projection looking from the sun toward `focus`.
/// `to_sun` points toward the light source (`+Z` up) so casters above ground have
/// smaller NDC depth than the surface beneath them.
#[must_use]
pub fn light_matrix(focus: Vec3, to_sun: Vec3) -> Mat4 {
    let dir = to_sun.normalize_or(Vec3::Z);
    let eye = focus + dir * SHADOW_DISTANCE;
    let up = if dir.z.abs() > 0.95 { Vec3::Y } else { Vec3::Z };
    let view = glam::camera::rh::view::look_at_mat4(eye, focus, up);
    let proj = glam::camera::rh::proj::directx::orthographic(
        -SHADOW_HALF_EXTENT,
        SHADOW_HALF_EXTENT,
        -SHADOW_HALF_EXTENT,
        SHADOW_HALF_EXTENT,
        SHADOW_NEAR,
        SHADOW_FAR,
    );
    proj * view
}

fn srgb_to_linear(value: f32) -> f32 {
    let v = value.max(0.0);
    if v <= 0.04045 {
        v / 12.92
    } else {
        libm::powf((v + 0.055) / 1.055, 2.4)
    }
}

fn linear_rgb(color: [f32; 3]) -> Vec3 {
    Vec3::from_array(color.map(|c| srgb_to_linear(c / 255.0)))
}

/// Convert Source 2 `[pitch, yaw, roll]` light angles into a unit vector pointing
/// **toward** the light source (`+Z` upward for positive downward pitch).
fn to_light_vector(angles: Option<[f32; 3]>, fallback: [f32; 2]) -> Vec3 {
    let [pitch, yaw, roll] = angles.unwrap_or([fallback[0], fallback[1], 0.0]);
    let ray = LightAngles([f64::from(pitch), f64::from(yaw), f64::from(roll)]).direction();
    Vec3::new(-ray[0] as f32, -ray[1] as f32, -ray[2] as f32).normalize_or(Vec3::Z)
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
    let mut sun_dir = Vec3::ZERO;
    let mut spec_dir = Vec3::ZERO;
    let mut sky_dir = Vec3::ZERO;
    let mut sky_tint = Vec3::ZERO;
    let mut shade = Vec3::ZERO;
    let mut ground = Vec3::ZERO;
    let mut specular = Vec3::ZERO;
    let mut distance_fog = Vec3::ZERO;
    let mut veil_tint = Vec3::ZERO;
    let mut fog_start = 0.0_f32;
    let mut fog_end = 0.0_f32;
    let mut veil_darkness = 0.0_f32;

    for (zone, &w) in lighting.zones.iter().zip(weights) {
        if w <= 0.0 {
            continue;
        }
        let z: &ZoneShade = if period == 0 { &zone.day } else { &zone.night };
        sun_dir += to_light_vector(zone.sun_angles[period], lighting.sun_dir) * w;
        spec_dir += to_light_vector(zone.specular_angles[period], lighting.spec_dir) * w;
        sky_dir += to_light_vector(zone.ambient_angles[period], lighting.sun_dir) * w;
        sun += linear_rgb(z.sun) * (z.sun_scale * w);
        ambient += linear_rgb(z.sky) * (z.sky_scale * w);
        sky_tint += linear_rgb(z.sky_tint) * w;
        shade += linear_rgb(z.shade) * (z.shade_scale * w);
        ground += linear_rgb(z.shade) * (z.ground_scale * w);
        specular += linear_rgb(z.specular) * w;
        distance_fog += linear_rgb(z.fog) * w;
        veil_tint += Vec3::from_array(z.veil_cast.map(|c| c / 255.0)) * w;
        fog_start += z.fog_start * w;
        fog_end += z.fog_end * w;
        veil_darkness += z.veil_darkness * w;
    }

    let fog_light = if veil_darkness > 0.0 {
        veil_darkness.recip().clamp(0.0, 1.0)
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
            shade: shade.to_array(),
            ground: ground.to_array(),
            specular: specular.to_array(),
            specular_direction: spec_dir.normalize_or(Vec3::Z).to_array(),
            distance_fog: distance_fog.to_array(),
            fog_start,
            fog_end,
            fog_exponent: lighting.fog_exponent,
            veil_tint: veil_tint.to_array(),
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
            shade: lerp3(day.environment.shade, night.environment.shade, t),
            ground: lerp3(day.environment.ground, night.environment.ground, t),
            specular: lerp3(day.environment.specular, night.environment.specular, t),
            specular_direction: lerp_dir(
                day.environment.specular_direction,
                night.environment.specular_direction,
                t,
            ),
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
    let hz = f32::from(frame.rate().hz()).max(1.0);
    let frac = f32::from(frame.header().fraction) / 65536.0;
    let secs_left = (ticks_left as f32 - frac).max(0.0) / hz;
    if secs_left >= turn_secs {
        return if is_night { 1.0 } else { 0.0 };
    }
    let progress = (1.0 - secs_left / turn_secs).clamp(0.0, 1.0);
    if is_night { 1.0 - progress } else { progress }
}

/// Construct a complete `gemdota2_render::View` aligned with `camera`, ground `focus`,
/// `frame`, and cooked map `lighting`. `lighting_origin` is the Source 2 map origin `(0, 0)`
/// expressed in the active render/simulation coordinate frame (`[MAP_SIZE / 2; 2]` for `bota`).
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

    if let Some(lighting) = lighting.filter(|l| !l.zones.is_empty()) {
        let night_w = night_blend(frame, lighting.turn_secs);
        let source_xy = [
            focus_vec.x - lighting_origin[0],
            focus_vec.y - lighting_origin[1],
        ];
        let sampled = sample_lighting(lighting, source_xy, night_w);
        return View {
            environment: Some(sampled.environment),
            sample,
            view_projection: projection_matrix(camera).to_cols_array_2d(),
            light_projection: light_matrix(focus_vec, sampled.light_direction).to_cols_array_2d(),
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
        light_projection: light_matrix(focus_vec, Vec3::Z).to_cols_array_2d(),
        eye: eye_q16,
        light_direction: Vec3::Z.to_array(),
        sun: [0.0; 3],
        ambient: [0.0; 3],
        fog_bounds,
        fog_light: 0.0,
        exposure: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bota_proto::{Angle, Fixed, Vec2};
    use gemdota2_engine::api::TerrainGrid;

    fn test_lighting() -> WorldLighting {
        let radiant_day = ZoneShade {
            sun: [255.0, 240.0, 210.0],
            sun_scale: 2.2,
            sky: [130.0, 175.0, 230.0],
            sky_scale: 1.4,
            shade: [90.0, 110.0, 130.0],
            shade_scale: 0.8,
            ground_scale: 0.5,
            specular: [255.0, 245.0, 220.0],
            fog: [170.0, 195.0, 220.0],
            fog_start: 1200.0,
            fog_end: 4500.0,
            veil_darkness: 2.7,
            veil_cast: [1.0, 2.0, 4.0],
            sky_tint: [255.0, 255.0, 255.0],
        };
        let radiant_night = ZoneShade {
            sun: [110.0, 145.0, 215.0],
            sun_scale: 1.1,
            sky: [45.0, 70.0, 120.0],
            sky_scale: 1.0,
            shade: [35.0, 50.0, 80.0],
            shade_scale: 0.9,
            ground_scale: 0.4,
            specular: [130.0, 165.0, 230.0],
            fog: [40.0, 55.0, 90.0],
            fog_start: 900.0,
            fog_end: 3600.0,
            veil_darkness: 3.2,
            veil_cast: [2.0, 4.0, 8.0],
            sky_tint: [120.0, 140.0, 180.0],
        };
        let dire_day = ZoneShade {
            sun: [230.0, 185.0, 160.0],
            sun_scale: 1.8,
            sky: [120.0, 110.0, 130.0],
            sky_scale: 1.1,
            shade: [70.0, 60.0, 75.0],
            shade_scale: 0.9,
            ground_scale: 0.6,
            specular: [220.0, 180.0, 160.0],
            fog: [120.0, 100.0, 110.0],
            fog_start: 1100.0,
            fog_end: 4200.0,
            veil_darkness: 2.9,
            veil_cast: [3.0, 2.0, 5.0],
            sky_tint: [210.0, 190.0, 200.0],
        };
        WorldLighting {
            zones: vec![
                LightZone {
                    center: [-4000.0, -4000.0],
                    inner: 2000.0,
                    outer: 8000.0,
                    day: radiant_day,
                    night: radiant_night,
                    sun_angles: [Some([66.0, 0.0, 0.0]), Some([58.0, 195.0, 0.0])],
                    ambient_angles: [Some([66.0, 0.0, 0.0]), Some([58.0, 195.0, 0.0])],
                    specular_angles: [Some([64.0, 283.0, 0.0]), Some([55.0, 260.0, 0.0])],
                },
                LightZone {
                    center: [4000.0, 4000.0],
                    inner: 2000.0,
                    outer: 8000.0,
                    day: dire_day,
                    night: radiant_night,
                    sun_angles: [Some([66.0, 0.0, 0.0]), Some([58.0, 195.0, 0.0])],
                    ambient_angles: [Some([66.0, 0.0, 0.0]), Some([58.0, 195.0, 0.0])],
                    specular_angles: [Some([64.0, 283.0, 0.0]), Some([55.0, 260.0, 0.0])],
                },
            ],
            sun_dir: [66.0, 0.0],
            spec_dir: [64.0, 283.0],
            fog_exponent: 2.0,
            turn_secs: 5.0,
            exposure: 1.0,
        }
    }

    #[test]
    fn projection_matches_engine_camera_ray_pixel_exactly() {
        let terrain = TerrainGrid::flat(Fixed::ZERO);
        // Build 7029 default camera: distance 1200, pitch -60 deg, yaw +90 deg (+Y north),
        // Hor+ 4:3 FOV 70 deg -> focal_pixels = round(H * 0.952099).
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

        // Verify explicit angle override path too (camera_view projection still exact).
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
}
