use crate::{Error, View, gpu::*};

/// Normalize each clip plane by its L1 norm. Whole-unit centers times Q14
/// coefficients fit in signed 32 bits even at the opposite corners of the map.
/// Widen outwards for *both* coefficient rounding and center quantization.
fn planes(matrix: [[f32; 4]; 4]) -> [[i32; 4]; 6] {
    let row = |r: usize| matrix.map(|column| f64::from(column[r]));
    let w = row(3);
    std::array::from_fn(|i| {
        let axis = row(i / 2);
        let p: [f64; 4] = std::array::from_fn(|j| match i {
            4 => axis[j], // WebGPU near plane z >= 0
            0 | 2 => w[j] + axis[j],
            _ => w[j] - axis[j],
        });
        let length = p[0].abs() + p[1].abs() + p[2].abs();
        if length == 0. {
            return [0, 0, 0, if p[3] >= 0. { 0 } else { -1 << 30 }];
        }
        let scaled = p.map(|n| n * 16384. / length);
        let mut plane = scaled.map(|n| n.round() as i32);
        let error: f64 = (0..3)
            .map(|j| (scaled[j] - f64::from(plane[j])).abs())
            .sum();
        plane[3] = (scaled[3] + 16384. + error * 32768.)
            .ceil()
            .clamp(-1073741824., 1073741824.) as i32;
        plane
    })
}

pub(crate) fn with_w<T>([x, y, z]: [T; 3], w: T) -> [T; 4] {
    [x, y, z, w]
}

const DEG_TO_RAD: f32 = std::f32::consts::PI / 180.0;

/// Exact `f64` 4×4 column-major matrix inversion (returns identity if singular).
pub(crate) fn invert_mat4(m: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut aug = [[0.0_f64; 8]; 4];
    for c in 0..4 {
        for r in 0..4 {
            aug[r][c] = f64::from(m[c][r]);
        }
        aug[c][4 + c] = 1.0;
    }
    for col in 0..4 {
        let mut pivot = col;
        let mut best = aug[col][col].abs();
        for (r, row) in aug.iter().enumerate().skip(col + 1) {
            let v = row[col].abs();
            if v > best {
                best = v;
                pivot = r;
            }
        }
        if !best.is_finite() || best < 1e-18 {
            return std::array::from_fn(|c| std::array::from_fn(|r| f32::from(c == r)));
        }
        if pivot != col {
            aug.swap(col, pivot);
        }
        let inv_diag = 1.0 / aug[col][col];
        for cell in &mut aug[col][col..8] {
            *cell *= inv_diag;
        }
        for r in 0..4 {
            if r == col {
                continue;
            }
            let factor = aug[r][col];
            if factor == 0.0 {
                continue;
            }
            let pivot_row = aug[col];
            for c in col..8 {
                aug[r][c] -= factor * pivot_row[c];
            }
        }
    }
    let mut inv = [[0.0_f32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            let v = aug[r][4 + c] as f32;
            if !v.is_finite() {
                return std::array::from_fn(|i| std::array::from_fn(|j| f32::from(i == j)));
            }
            inv[c][r] = v;
        }
    }
    inv
}

/// Exact `f64` 4×4 column-major matrix multiplication (`a * b`).
fn mul_mat4_f64(a: [[f32; 4]; 4], b: [[f64; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0_f32; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            let mut sum = 0.0_f64;
            for k in 0..4 {
                sum += f64::from(a[k][r]) * b[c][k];
            }
            out[c][r] = sum as f32;
        }
    }
    out
}

/// Build the mirrored planar-reflection `GpuFrame` reflecting world Z across `water_z`.
pub(crate) fn reflect_view_uniform(
    main: &GpuFrame,
    view: View,
    reflection_size: [u32; 2],
) -> GpuFrame {
    let wz = f64::from(main.time[1]);
    let mirror = [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, -1.0, 0.0],
        [0.0, 0.0, 2.0 * wz, 1.0],
    ];
    let reflect_camera = mul_mat4_f64(view.view_projection, mirror);
    let reflect_inv_camera = invert_mat4(reflect_camera);
    let eye_z_world = f64::from(view.eye[2]) / 65536.0;
    let mirrored_eye_z = ((2.0 * wz - eye_z_world) * 65536.0)
        .round()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32;
    let mut reflect = *main;
    reflect.camera = reflect_camera;
    reflect.inv_camera = reflect_inv_camera;
    reflect.planes[..6].copy_from_slice(&planes(reflect_camera));
    reflect.eye[2] = mirrored_eye_z;
    reflect.viewport = [reflection_size[0] as f32, reflection_size[1] as f32];
    reflect.time[2] = 1.0;
    reflect
}

pub(crate) fn view_uniform(view: View, viewport: [u32; 2]) -> Result<GpuFrame, Error> {
    let norm = view
        .light_direction
        .iter()
        .map(|f| f * f)
        .sum::<f32>()
        .sqrt();
    if view.sample.raw() > 65536
        || !norm.is_finite()
        || norm == 0.
        || view
            .view_projection
            .iter()
            .chain(&view.light_projection)
            .flatten()
            .any(|f| !f.is_finite())
        || !view.fog_bounds.iter().all(|n| n.is_finite())
        || view.fog_bounds[2] <= 0.
        || view.fog_bounds[3] <= 0.
        || !(0.0..=1.0).contains(&view.fog_light)
        || view
            .sun
            .iter()
            .chain(&view.ambient)
            .chain([&view.exposure])
            .any(|n| !n.is_finite() || *n < 0.)
    {
        return Err(Error::Invalid("view or lighting"));
    }
    let mut frusta = [[0; 4]; 12];
    frusta[..6].copy_from_slice(&planes(view.view_projection));
    frusta[6..].copy_from_slice(&planes(view.light_projection));
    let e = view.environment.unwrap_or_default();
    let fog_disabled = e.fog_start == 0.0 && e.fog_end == 0.0;
    if view.environment.is_some()
        && ((!fog_disabled && e.fog_end <= e.fog_start)
            || e.fog_exponent <= 0.0
            || !(0.0..=1.0).contains(&e.fog_max_density)
            || e.specular_power < 0.0
            || e.sun_scale < 0.0
            || !(0.0..=1.0).contains(&e.specular_independence)
            || !(0.0..=1.0).contains(&e.ambient_shadow_amount)
            || e.veil_darkness < 0.0
            || e.bloom_scale < 0.0
            || e.height_fog_density < 0.0
            || e.height_fog_falloff < 0.0
            || e.height_fog_exclusion_inner_radius < 0.0
            || e.cloud_scale < 0.0
            || e.shade
                .iter()
                .chain(&e.shade_unscaled)
                .chain(&e.ground)
                .chain(&e.sky_tint)
                .chain(&e.ambient_direction)
                .chain(&e.ambient_unscaled)
                .chain(&e.specular)
                .chain(&e.specular_direction)
                .chain(&e.distance_fog)
                .chain(&e.camera_forward)
                .chain(&e.veil_tint)
                .chain(&e.height_fog_color)
                .chain(&e.height_fog_scale)
                .chain(&e.height_fog_rotation)
                .chain(&e.height_fog_scroll0)
                .chain(&e.height_fog_scroll1)
                .chain(&e.cloud1_dir_speed)
                .chain(&e.cloud2_dir_speed)
                .chain([
                    &e.fog_start,
                    &e.fog_end,
                    &e.fog_exponent,
                    &e.fog_max_density,
                    &e.camera_distance,
                    &e.sun_scale,
                    &e.specular_power,
                    &e.specular_independence,
                    &e.ambient_shadow_amount,
                    &e.veil_darkness,
                    &e.bloom_scale,
                    &e.water_z,
                    &e.sky_yaw_rad,
                    &e.height_fog_density,
                    &e.height_fog_max_z,
                    &e.height_fog_falloff,
                    &e.height_fog_exclusion_inner_radius,
                    &e.height_fog_exclusion_height_bias,
                    &e.cloud_scale,
                ])
                .any(|x| !x.is_finite()))
    {
        return Err(Error::Invalid("environment"));
    }
    let camera_fog_offset = (e.camera_distance - gemdota2_draw::STOCK_CAMERA_DISTANCE).max(0.0);
    let inv_cloud_scale = if e.cloud_scale > 0.0 {
        1.0 / e.cloud_scale
    } else {
        0.0
    };
    let lut_enabled = f32::from(view.environment.is_some() && e.color_lut_enabled);
    let cam_fwd_len = libm::sqrtf(
        e.camera_forward[0] * e.camera_forward[0]
            + e.camera_forward[1] * e.camera_forward[1]
            + e.camera_forward[2] * e.camera_forward[2],
    );
    let cam_fwd = if cam_fwd_len > 1e-6 && cam_fwd_len.is_finite() {
        e.camera_forward.map(|c| c / cam_fwd_len)
    } else {
        [0.0, 0.0, -1.0]
    };
    Ok(GpuFrame {
        sky: with_w(e.sky_tint, e.fog_max_density),
        ambient_direction: with_w(e.ambient_direction, e.ambient_shadow_amount),
        shade: with_w(e.shade, f32::from(view.environment.is_some())),
        ground: with_w(e.ground, camera_fog_offset),
        specular: with_w(e.specular, e.specular_power),
        specular_direction: with_w(e.specular_direction, e.fog_exponent),
        fog: with_w(e.distance_fog, e.fog_start),
        veil: with_w(e.veil_tint, e.fog_end),
        ambient_unscaled: with_w(e.ambient_unscaled, e.bloom_scale),
        shade_unscaled: with_w(e.shade_unscaled, e.sun_scale),
        spec_sky: [e.specular_independence, e.sky_yaw_rad, e.veil_darkness, 0.0],
        camera_forward: with_w(cam_fwd, 0.0),
        height_fog_color: with_w(e.height_fog_color, e.height_fog_density),
        height_fog_params: [
            e.height_fog_max_z,
            e.height_fog_falloff,
            e.height_fog_exclusion_inner_radius,
            e.height_fog_exclusion_height_bias,
        ],
        height_fog_layers: [
            e.height_fog_scale[0],
            e.height_fog_scale[1],
            e.height_fog_rotation[0] * DEG_TO_RAD,
            e.height_fog_rotation[1] * DEG_TO_RAD,
        ],
        height_fog_scroll: [
            e.height_fog_scroll0[0],
            e.height_fog_scroll0[1],
            e.height_fog_scroll1[0],
            e.height_fog_scroll1[1],
        ],
        cloud_params: [
            inv_cloud_scale,
            e.cloud1_dir_speed[2],
            e.cloud2_dir_speed[2],
            f32::from(e.no_reflection_fog),
        ],
        cloud_dirs: [
            e.cloud1_dir_speed[0],
            e.cloud1_dir_speed[1],
            e.cloud2_dir_speed[0],
            e.cloud2_dir_speed[1],
        ],
        counts: [0, u32::from(e.height_fog_type), 0, 0],
        sim_offset: [0.0; 4],
        camera: view.view_projection,
        inv_camera: invert_mat4(view.view_projection),
        light_camera: view.light_projection,
        eye: with_w(view.eye, 0),
        light: with_w(view.light_direction.map(|n| n / norm), 0.),
        sun_exposure: with_w(view.sun, view.exposure),
        ambient_fog: with_w(view.ambient, view.fog_light),
        fog_bounds: view.fog_bounds,
        planes: frusta,
        fraction: view.sample.raw(),
        is_unlit: u32::from(e.is_unlit),
        time: [0.0, e.water_z, 0.0, lut_enabled],
        viewport: viewport.map(|n| n as f32),
    })
}

pub(crate) fn origin(slot: &GpuSlot, fraction: u32) -> [i32; 3] {
    std::array::from_fn(|i| {
        let start = i64::from(slot.start_pos[i]);
        let delta = i64::from(slot.end_pos[i]) - start;
        (start + ((delta * i64::from(fraction)) >> 16)) as i32
    })
}

fn visible(frame: &GpuFrame, slot: &GpuSlot, bucket: &GpuBucket) -> bool {
    // The planes past the first six are those of the sun. What one can see through casts no shadow.
    if slot.live != 1 || bucket.plane_base != 0 && slot.tint[3] < 1.0 {
        return false;
    }
    let center = origin(slot, frame.fraction).map(|x| x >> 16);
    let squared: u32 = center
        .iter()
        .zip(frame.eye)
        .map(|(&a, b)| a.abs_diff(b >> 16).min(32768).pow(2))
        .sum();
    if !(bucket.near_squared..bucket.far_squared).contains(&squared) {
        return false;
    }
    let start = bucket.plane_base as usize;
    frame.planes[start..start + 6].iter().all(|[x, y, z, w]| {
        x * center[0] + y * center[1] + z * center[2] + w >= -slot.start_pos[3] * 16384
    })
}

/// Returns `true` if at least one instance in `bucket` passes `frame` frustum/LOD culling.
fn bucket_visible(frame: &GpuFrame, slots: &[GpuSlot], bucket: &GpuBucket) -> bool {
    (bucket.first..bucket.first + bucket.count)
        .any(|index| visible(frame, &slots[index as usize], bucket))
}

/// Returns `true` if at least one instance in `buckets` passes `frame` frustum/LOD culling.
pub(crate) fn any_bucket_visible(
    frame: &GpuFrame,
    slots: &[GpuSlot],
    buckets: &[GpuBucket],
) -> bool {
    buckets
        .iter()
        .any(|bucket| bucket_visible(frame, slots, bucket))
}

/// Note in `occupied` which of `buckets` the compute shader leaves with an instance to draw.
/// It decides by the same integers, so a draw call for any other bucket would draw nothing.
pub(crate) fn mark_occupied(
    frame: &GpuFrame,
    slots: &[GpuSlot],
    buckets: &[GpuBucket],
    occupied: &mut Vec<bool>,
) {
    occupied.clear();
    occupied.extend(
        buckets
            .iter()
            .map(|bucket| bucket_visible(frame, slots, bucket)),
    );
}

/// The CPU path and the compute shader deliberately use different arithmetic
/// for the same contract (widening here, split limbs on the GPU).
pub(crate) fn compact(
    frame: &GpuFrame,
    slots: &[GpuSlot],
    buckets: &[GpuBucket],
    draws: &mut [GpuDraw],
    indices: &mut [[u32; 2]],
) {
    for (bucket, draw) in buckets.iter().zip(draws) {
        draw.instance_count = 0;
        for index in bucket.first..bucket.first + bucket.count {
            if visible(frame, &slots[index as usize], bucket) {
                indices[(bucket.output + draw.instance_count) as usize] = [index, bucket.material];
                draw.instance_count += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{Environment, Error, Sample, View};

    #[test]
    fn regional_light_and_fog_parameters_use_separate_slots_and_validate_the_interval() {
        let matrix = std::array::from_fn(|i| std::array::from_fn(|j| f32::from(i == j)));
        let mut view = View {
            sample: Sample::START,
            view_projection: matrix,
            light_projection: matrix,
            eye: [0; 3],
            light_direction: [0., 0., 1.],
            sun: [1.; 3],
            ambient: [0.; 3],
            fog_bounds: [0., 0., 1., 1.],
            fog_light: 0.,
            exposure: 1.,
            environment: None,
        };
        assert_eq!(super::view_uniform(view, [1, 1]).unwrap().shade[3], 0.);
        let zone = Environment {
            shade: [0.25, 0.5, 0.75],
            distance_fog: [0., 0.25, 0.5],
            veil_tint: [0.5, 0.25, 0.],
            fog_start: 16.,
            fog_end: 128.,
            fog_exponent: 2.,
            ..Default::default()
        };
        view.environment = Some(zone);
        let frame = super::view_uniform(view, [1, 1]).unwrap();
        assert_eq!(frame.shade, [0.25, 0.5, 0.75, 1.]);
        assert_eq!(frame.fog, [0., 0.25, 0.5, 16.]);
        assert_eq!(frame.veil, [0.5, 0.25, 0., 128.]);
        assert_eq!(frame.specular_direction[3], 2.);
        for invalid in [
            Environment {
                fog_end: 16.,
                ..zone
            },
            Environment {
                fog_exponent: 0.,
                ..zone
            },
            Environment {
                ground: [f32::NAN; 3],
                ..zone
            },
        ] {
            view.environment = Some(invalid);
            assert_eq!(
                super::view_uniform(view, [1, 1]).err(),
                Some(Error::Invalid("environment"))
            );
        }
    }

    #[test]
    fn terrain_worldspace_uv_is_invariant_to_simulation_offset() {
        // Matches `terrain.wgsl:shade_terrain`: `ws = vec3f(i.world.xy - frame.sim_offset.xy, i.world.z) * 0.0078125`.
        let ws_uv_z = |world: [f32; 3], sim_offset: [f32; 2]| -> [f32; 2] {
            let ws_x = (world[0] - sim_offset[0]) * 0.0078125;
            let ws_y = (world[1] - sim_offset[1]) * 0.0078125;
            [ws_x, -ws_y]
        };
        let map_point = [-1234.5_f32, 678.25_f32, 128.0_f32];
        let offset_a = [0.0_f32, 0.0_f32];
        let offset_b = [9216.0_f32, 9216.0_f32];
        let world_a = [
            map_point[0] + offset_a[0],
            map_point[1] + offset_a[1],
            map_point[2],
        ];
        let world_b = [
            map_point[0] + offset_b[0],
            map_point[1] + offset_b[1],
            map_point[2],
        ];
        assert_eq!(ws_uv_z(world_a, offset_a), ws_uv_z(world_b, offset_b));

        // Verify `reflect_view_uniform` preserves `sim_offset` for water reflection passes.
        let matrix = std::array::from_fn(|i| std::array::from_fn(|j| f32::from(i == j)));
        let view = View {
            sample: Sample::START,
            view_projection: matrix,
            light_projection: matrix,
            eye: [0; 3],
            light_direction: [0., 0., 1.],
            sun: [1.; 3],
            ambient: [0.; 3],
            fog_bounds: [0., 0., 1., 1.],
            fog_light: 0.,
            exposure: 1.,
            environment: None,
        };
        let mut frame = super::view_uniform(view, [64, 64]).unwrap();
        frame.sim_offset = [offset_b[0], offset_b[1], 0.0, 0.0];
        let reflected = super::reflect_view_uniform(&frame, view, [32, 32]);
        assert_eq!(reflected.sim_offset, frame.sim_offset);
    }

    #[test]
    fn spectator_haze_disable_zeroes_fog_and_clouds_while_preserving_fow_darkening() {
        let matrix = std::array::from_fn(|i| std::array::from_fn(|j| f32::from(i == j)));
        let mut player_env = Environment {
            distance_fog: [0.25, 0.35, 0.5],
            fog_start: 1500.0,
            fog_end: 4500.0,
            fog_exponent: 1.5,
            fog_max_density: 0.85,
            height_fog_color: [0.1, 0.2, 0.3],
            height_fog_density: 0.4,
            veil_tint: [0.05, 0.08, 0.14],
            veil_darkness: 1.8,
            ..Environment::default()
        };
        let player_view = View {
            sample: Sample::START,
            view_projection: matrix,
            light_projection: matrix,
            eye: [0; 3],
            light_direction: [0., 0., 1.],
            sun: [1.; 3],
            ambient: [0.3; 3],
            fog_bounds: [0., 0., 1., 1.],
            fog_light: 0.063,
            exposure: 1.,
            environment: Some(player_env),
        };
        let player_gpu = super::view_uniform(player_view, [64, 64]).unwrap();
        assert_eq!(player_gpu.sky[3], 0.85);
        assert_eq!(player_gpu.height_fog_color[3], 0.4);
        assert!(!player_env.suppress_fow_clouds);

        player_env.disable_atmospheric_haze();
        let spectator_view = View {
            environment: Some(player_env),
            ..player_view
        };
        let spectator_gpu = super::view_uniform(spectator_view, [64, 64]).unwrap();
        assert_eq!(spectator_gpu.sky[3], 0.0);
        assert_eq!(spectator_gpu.fog[3], 0.0);
        assert_eq!(spectator_gpu.veil[3], 0.0);
        assert_eq!(spectator_gpu.height_fog_color[3], 0.0);
        assert!(player_env.suppress_fow_clouds);
        // FoW darkening inputs remain completely intact.
        assert_eq!(spectator_gpu.veil[..3], player_gpu.veil[..3]);
        assert_eq!(spectator_gpu.spec_sky[2], player_gpu.spec_sky[2]);
        assert_eq!(spectator_gpu.ambient_fog[3], player_gpu.ambient_fog[3]);
    }
}
