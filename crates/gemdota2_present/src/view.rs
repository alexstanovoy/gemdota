//! Exact projection matching `gemdota2_engine::api::Camera` to `gemdota2_render::View`.
use gemdota2_engine::api::{Camera, WorldFrame};
use gemdota2_render::{Sample, View};
use glam::{Mat4, Vec3, Vec4};

const Q16_INV: f32 = 1.0 / 65536.0;
const Q30_INV: f32 = 1.0 / 1_073_741_824.0;
const NEAR: f32 = 16.0;
const FAR: f32 = 16384.0;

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

/// Build an orthographic shadow view-projection centered near the camera focus.
#[must_use]
fn light_matrix(focus: Vec3, light_dir: Vec3) -> Mat4 {
    let dir = light_dir.normalize_or_zero();
    let eye = focus - dir * 4096.0;
    let up = if dir.z.abs() > 0.95 { Vec3::Y } else { Vec3::Z };
    let view = glam::camera::rh::view::look_to_mat4(eye, dir, up);
    let proj = glam::camera::rh::proj::directx::orthographic(
        -2048.0, 2048.0, -2048.0, 2048.0, 16.0, 8192.0,
    );
    proj * view
}

/// Construct a complete `gemdota2_render::View` aligned with `camera` and `frame`.
#[must_use]
pub fn camera_view(
    camera: &Camera,
    frame: Option<&WorldFrame<'_>>,
    sample: Sample,
    fog_bounds: [f32; 4],
) -> View {
    let eye_raw = camera.eye().raw();
    let eye_q16 = [
        eye_raw[0].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        eye_raw[1].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        eye_raw[2].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
    ];
    let focus = Vec3::new(
        eye_raw[0] as f32 * Q16_INV,
        eye_raw[1] as f32 * Q16_INV,
        0.0,
    );
    let night = frame.is_some_and(WorldFrame::night);
    let light_dir = if night {
        Vec3::new(0.30, 0.45, -0.84).normalize()
    } else {
        Vec3::new(-0.35, 0.40, -0.85).normalize()
    };
    let (sun, ambient) = if night {
        ([0.45, 0.55, 0.85], [0.18, 0.22, 0.34])
    } else {
        ([1.0, 0.96, 0.88], [0.32, 0.36, 0.42])
    };
    View {
        environment: None,
        sample,
        view_projection: projection_matrix(camera).to_cols_array_2d(),
        light_projection: light_matrix(focus, light_dir).to_cols_array_2d(),
        eye: eye_q16,
        light_direction: light_dir.to_array(),
        sun,
        ambient,
        fog_bounds,
        fog_light: 0.35,
        exposure: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bota_proto::{Angle, Fixed, Vec2};
    use gemdota2_engine::api::{TerrainGrid, WorldPoint};

    #[test]
    fn projection_matches_engine_camera_ray_pixel_exactly() {
        let terrain = TerrainGrid::flat(Fixed::ZERO);
        let eye = WorldPoint::at(Vec2::from_ints(512, -823), Fixed::from_int(982));
        let cam = Camera::new(
            eye,
            Angle { brads: 16384 },
            Angle { brads: 54613 },
            [1280, 720],
            1528,
        )
        .unwrap();
        let depth = terrain.ray_depth(&cam, [900, 260]).unwrap();
        let pt_raw = cam.world_point_at([900, 260], depth).unwrap();
        let pt = Vec4::new(
            pt_raw[0] as f32 * Q16_INV,
            pt_raw[1] as f32 * Q16_INV,
            pt_raw[2] as f32 * Q16_INV,
            1.0,
        );
        let clip = projection_matrix(&cam) * pt;
        let ndc = clip.truncate() / clip.w;
        let px = (ndc.x * 0.5 + 0.5) * 1280.0;
        let py = (0.5 - ndc.y * 0.5) * 720.0;
        assert!((px - 900.0).abs() < 0.05, "px={px}");
        assert!((py - 260.0).abs() < 0.05, "py={py}");
        assert!((0.0..=1.0).contains(&ndc.z), "ndc.z={}", ndc.z);
    }
}
