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

impl View {
    pub(crate) fn uniform(self, viewport: [u32; 2], encode_srgb: bool) -> Result<GpuFrame, Error> {
        let norm = self
            .light_direction
            .iter()
            .map(|f| f * f)
            .sum::<f32>()
            .sqrt();
        if self.sample.0 > 65536
            || !norm.is_finite()
            || norm == 0.
            || self
                .view_projection
                .iter()
                .chain(&self.light_projection)
                .flatten()
                .any(|f| !f.is_finite())
            || !self.fog_bounds.iter().all(|n| n.is_finite())
            || self.fog_bounds[2] <= 0.
            || self.fog_bounds[3] <= 0.
            || !(0.0..=1.0).contains(&self.fog_light)
            || self
                .sun
                .iter()
                .chain(&self.ambient)
                .chain([&self.exposure])
                .any(|n| !n.is_finite() || *n < 0.)
        {
            return Err(Error::Invalid("view or lighting"));
        }
        let mut frusta = [[0; 4]; 12];
        frusta[..6].copy_from_slice(&planes(self.view_projection));
        frusta[6..].copy_from_slice(&planes(self.light_projection));
        let e = self.environment.unwrap_or_default();
        if self.environment.is_some()
            && (e.fog_end <= e.fog_start
                || e.fog_exponent <= 0.0
                || e.shade
                    .iter()
                    .chain(&e.ground)
                    .chain(&e.sky_tint)
                    .chain(&e.ambient_direction)
                    .chain(&e.specular)
                    .chain(&e.specular_direction)
                    .chain(&e.distance_fog)
                    .chain(&e.veil_tint)
                    .chain([&e.fog_start, &e.fog_end, &e.fog_exponent])
                    .any(|x| !x.is_finite()))
        {
            return Err(Error::Invalid("environment"));
        }
        Ok(GpuFrame {
            sky: with_w(e.sky_tint, 0.),
            ambient_direction: with_w(e.ambient_direction, 0.),
            shade: with_w(e.shade, f32::from(self.environment.is_some())),
            ground: with_w(e.ground, 0.),
            specular: with_w(e.specular, 0.),
            specular_direction: with_w(e.specular_direction, e.fog_exponent),
            fog: with_w(e.distance_fog, e.fog_start),
            veil: with_w(e.veil_tint, e.fog_end),
            camera: self.view_projection,
            light_camera: self.light_projection,
            eye: with_w(self.eye, 0),
            light: with_w(self.light_direction.map(|n| n / norm), 0.),
            sun_exposure: with_w(self.sun, self.exposure),
            ambient_fog: with_w(self.ambient, self.fog_light),
            fog_bounds: self.fog_bounds,
            planes: frusta,
            fraction: self.sample.0,
            encode_srgb: u32::from(encode_srgb),
            time: [0.; 4],
            viewport: viewport.map(|n| n as f32),
        })
    }
}

pub(crate) fn origin(slot: &GpuSlot, fraction: u32) -> [i32; 3] {
    std::array::from_fn(|i| {
        let start = i64::from(slot.start_pos[i]);
        let delta = i64::from(slot.end_pos[i]) - start;
        (start + ((delta * i64::from(fraction)) >> 16)) as i32
    })
}

fn visible(frame: &GpuFrame, slot: &GpuSlot, bucket: &GpuBucket) -> bool {
    if slot.live == 0 {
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
        assert_eq!(view.uniform([1, 1], false).unwrap().shade[3], 0.);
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
        let frame = view.uniform([1, 1], false).unwrap();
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
                view.uniform([1, 1], false).err(),
                Some(Error::Invalid("environment"))
            );
        }
    }
}
