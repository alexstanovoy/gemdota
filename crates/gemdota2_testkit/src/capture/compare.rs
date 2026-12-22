//! Structural and perceptual pixel comparison (`SSIM`, `CIEDE2000`, diff heatmap)
//! for repeat-determinism and Native-vs-Web parity checks.
use super::{CaptureError, FrameCapture, save_png};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Configurable structural and perceptual thresholds for comparing two captures.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParityPolicy {
    pub require_exact_structure: bool,
    pub require_exact_draws: bool,
    pub min_equal_ratio: f64,
    pub max_channel_diff: u8,
    pub min_ssim: f64,
    pub max_delta_e2000_mean: f64,
    pub max_delta_e2000_p95: f64,
}

impl ParityPolicy {
    /// Strict bitwise equality for same-backend repeat determinism.
    #[must_use]
    pub const fn bitwise_identical() -> Self {
        Self {
            require_exact_structure: true,
            require_exact_draws: true,
            min_equal_ratio: 1.0,
            max_channel_diff: 0,
            min_ssim: 1.0,
            max_delta_e2000_mean: 0.0,
            max_delta_e2000_p95: 0.0,
        }
    }

    /// Tight Native-Vulkan vs Chromium-WebGPU parity policy under `deterministic-render`.
    #[must_use]
    pub const fn native_vs_web() -> Self {
        Self {
            require_exact_structure: true,
            require_exact_draws: true,
            min_equal_ratio: 0.99999,
            max_channel_diff: 1,
            min_ssim: 0.999,
            max_delta_e2000_mean: 0.1,
            max_delta_e2000_p95: 0.5,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuralMismatch {
    pub path: String,
    pub left: String,
    pub right: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PixelMetrics {
    pub total_pixels: usize,
    pub equal_pixels: usize,
    pub equal_ratio: f64,
    pub max_channel_diff: u8,
    pub mean_abs_diff: f64,
    pub ssim: f64,
    pub delta_e2000_mean: f64,
    pub delta_e2000_p95: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptureComparison {
    pub id: String,
    pub left_backend: String,
    pub right_backend: String,
    pub structural_mismatches: Vec<StructuralMismatch>,
    pub pixels: PixelMetrics,
    pub passed: bool,
    pub failures: Vec<String>,
}

/// Compare two `FrameCapture`s across scene structure, UI draw lists, GPU draws,
/// and per-pixel/perceptual image metrics (`SSIM` and `CIEDE2000`).
#[must_use]
pub fn compare_captures(
    left: &FrameCapture,
    right: &FrameCapture,
    policy: &ParityPolicy,
) -> CaptureComparison {
    let mut structural_mismatches = Vec::new();
    check_eq(
        &mut structural_mismatches,
        "frame_digest_blake3",
        &left.frame_digest_blake3,
        &right.frame_digest_blake3,
    );
    check_eq(
        &mut structural_mismatches,
        "meta.tick",
        &left.meta.tick,
        &right.meta.tick,
    );
    check_eq(
        &mut structural_mismatches,
        "meta.fraction_q16",
        &left.meta.fraction_q16,
        &right.meta.fraction_q16,
    );
    check_eq(
        &mut structural_mismatches,
        "meta.game_micros",
        &left.meta.game_micros,
        &right.meta.game_micros,
    );
    check_eq(
        &mut structural_mismatches,
        "meta.perspective",
        &left.meta.perspective,
        &right.meta.perspective,
    );
    check_eq(
        &mut structural_mismatches,
        "meta.viewport",
        &left.meta.viewport,
        &right.meta.viewport,
    );
    check_eq(
        &mut structural_mismatches,
        "meta.resolved_pointer_pixels",
        &left.meta.resolved_pointer_pixels,
        &right.meta.resolved_pointer_pixels,
    );
    check_eq(
        &mut structural_mismatches,
        "camera",
        &left.camera,
        &right.camera,
    );
    check_eq(&mut structural_mismatches, "view", &left.view, &right.view);
    check_eq(
        &mut structural_mismatches,
        "world",
        &left.world,
        &right.world,
    );
    check_eq(
        &mut structural_mismatches,
        "sound.started",
        &left.sound.started,
        &right.sound.started,
    );
    check_eq(
        &mut structural_mismatches,
        "sound.pcm",
        &(left.sound.frames, &left.sound.pcm_blake3),
        &(right.sound.frames, &right.sound.pcm_blake3),
    );
    check_eq(
        &mut structural_mismatches,
        "ui.quad_count",
        &left.ui.quad_count,
        &right.ui.quad_count,
    );
    check_eq(
        &mut structural_mismatches,
        "ui.text_count",
        &left.ui.text_count,
        &right.ui.text_count,
    );
    check_eq(
        &mut structural_mismatches,
        "ui.clip_count",
        &left.ui.clip_count,
        &right.ui.clip_count,
    );
    check_eq(
        &mut structural_mismatches,
        "ui.draw_list_blake3",
        &left.ui.draw_list_blake3,
        &right.ui.draw_list_blake3,
    );
    check_eq(
        &mut structural_mismatches,
        "ui.offscreen_blur",
        &left.ui.offscreen_blur,
        &right.ui.offscreen_blur,
    );
    check_eq(
        &mut structural_mismatches,
        "ui.offscreen_scene_panel",
        &left.ui.offscreen_scene_panel,
        &right.ui.offscreen_scene_panel,
    );
    check_eq(
        &mut structural_mismatches,
        "ui.blur_regions",
        &left.ui.blur_regions,
        &right.ui.blur_regions,
    );
    check_eq(
        &mut structural_mismatches,
        "ui.world_plates",
        &left.ui.world_plates,
        &right.ui.world_plates,
    );
    check_eq(
        &mut structural_mismatches,
        "ui.active_tooltip",
        &left.ui.active_tooltip,
        &right.ui.active_tooltip,
    );
    check_eq(
        &mut structural_mismatches,
        "ui.panels",
        &left.ui.panels,
        &right.ui.panels,
    );
    check_eq(
        &mut structural_mismatches,
        "gpu.bucket_count",
        &left.gpu.bucket_count,
        &right.gpu.bucket_count,
    );
    check_eq(
        &mut structural_mismatches,
        "gpu.draw_count",
        &left.gpu.draw_count,
        &right.gpu.draw_count,
    );
    check_eq(
        &mut structural_mismatches,
        "gpu.shadow_draw_count",
        &left.gpu.shadow_draw_count,
        &right.gpu.shadow_draw_count,
    );
    check_eq(
        &mut structural_mismatches,
        "gpu.visible_instances",
        &left.gpu.visible_instances,
        &right.gpu.visible_instances,
    );
    check_eq(
        &mut structural_mismatches,
        "gpu.shadow_visible_instances",
        &left.gpu.shadow_visible_instances,
        &right.gpu.shadow_visible_instances,
    );
    check_eq(
        &mut structural_mismatches,
        "gpu.visible_triangles",
        &left.gpu.visible_triangles,
        &right.gpu.visible_triangles,
    );
    check_eq(
        &mut structural_mismatches,
        "gpu.palette_count",
        &left.gpu.palette_count,
        &right.gpu.palette_count,
    );
    check_eq(
        &mut structural_mismatches,
        "gpu.non_identity_bones",
        &left.gpu.non_identity_bones,
        &right.gpu.non_identity_bones,
    );
    check_eq(
        &mut structural_mismatches,
        "gpu.particle_count",
        &left.gpu.particle_count,
        &right.gpu.particle_count,
    );
    check_eq(
        &mut structural_mismatches,
        "effects",
        &left.effects,
        &right.effects,
    );
    if policy.require_exact_draws {
        check_eq(
            &mut structural_mismatches,
            "gpu.draws_blake3",
            &left.gpu.draws_blake3,
            &right.gpu.draws_blake3,
        );
        check_eq(
            &mut structural_mismatches,
            "gpu.palettes_blake3",
            &left.gpu.palettes_blake3,
            &right.gpu.palettes_blake3,
        );
        check_eq(
            &mut structural_mismatches,
            "gpu.particles_blake3",
            &left.gpu.particles_blake3,
            &right.gpu.particles_blake3,
        );
    }

    let pixels = compute_pixel_metrics(left, right);
    let mut failures = Vec::new();
    if left.frame_digest_blake3.is_empty() || right.frame_digest_blake3.is_empty() {
        failures.push("missing frame_digest_blake3".to_owned());
    } else if left.frame_digest_blake3 != right.frame_digest_blake3 {
        failures.push(format!(
            "frame_digest_blake3 mismatch: {} vs {}",
            left.frame_digest_blake3, right.frame_digest_blake3
        ));
    }
    if policy.require_exact_structure && !structural_mismatches.is_empty() {
        for m in &structural_mismatches {
            failures.push(format!("structural mismatch at {}", m.path));
        }
    }
    if left.image.width != right.image.width || left.image.height != right.image.height {
        failures.push(format!(
            "viewport dimensions differ: {}x{} vs {}x{}",
            left.image.width, left.image.height, right.image.width, right.image.height
        ));
    }
    if pixels.equal_ratio < policy.min_equal_ratio {
        failures.push(format!(
            "equal_ratio {:.6} < {:.6}",
            pixels.equal_ratio, policy.min_equal_ratio
        ));
    }
    if pixels.max_channel_diff > policy.max_channel_diff {
        failures.push(format!(
            "max_channel_diff {} > {}",
            pixels.max_channel_diff, policy.max_channel_diff
        ));
    }
    if pixels.ssim < policy.min_ssim {
        failures.push(format!("ssim {:.6} < {:.6}", pixels.ssim, policy.min_ssim));
    }
    if pixels.delta_e2000_mean > policy.max_delta_e2000_mean {
        failures.push(format!(
            "delta_e2000_mean {:.6} > {:.6}",
            pixels.delta_e2000_mean, policy.max_delta_e2000_mean
        ));
    }
    if pixels.delta_e2000_p95 > policy.max_delta_e2000_p95 {
        failures.push(format!(
            "delta_e2000_p95 {:.6} > {:.6}",
            pixels.delta_e2000_p95, policy.max_delta_e2000_p95
        ));
    }

    CaptureComparison {
        id: left.meta.id.clone(),
        left_backend: left.meta.backend.clone(),
        right_backend: right.meta.backend.clone(),
        structural_mismatches,
        pixels,
        passed: failures.is_empty(),
        failures,
    }
}

fn check_eq<T: PartialEq + std::fmt::Debug>(
    out: &mut Vec<StructuralMismatch>,
    path: &str,
    left: &T,
    right: &T,
) {
    if left != right {
        out.push(StructuralMismatch {
            path: path.to_owned(),
            left: truncate_debug(left),
            right: truncate_debug(right),
        });
    }
}

fn truncate_debug<T: std::fmt::Debug>(value: &T) -> String {
    let mut text = format!("{value:?}");
    if text.len() > 240 {
        text.truncate(237);
        text.push_str("...");
    }
    text
}

/// Write an 8x-amplified difference heatmap PNG: unchanged pixels appear as dimmed
/// grayscale context from `left`, and differing pixels glow hot yellow/magenta/red.
pub fn write_diff_png(
    left: &FrameCapture,
    right: &FrameCapture,
    path: &Path,
) -> Result<(), CaptureError> {
    let width = left.image.width;
    let height = left.image.height;
    if width != right.image.width
        || height != right.image.height
        || left.rgba8.len() != right.rgba8.len()
    {
        return Err(CaptureError::InvalidSpec(format!(
            "cannot write diff PNG for mismatched dimensions {}x{} vs {}x{}",
            width, height, right.image.width, right.image.height
        )));
    }
    let mut diff = Vec::with_capacity(left.rgba8.len());
    for (a, b) in left
        .rgba8
        .as_chunks::<4>()
        .0
        .iter()
        .zip(right.rgba8.as_chunks::<4>().0)
    {
        let dr = a[0].abs_diff(b[0]);
        let dg = a[1].abs_diff(b[1]);
        let db = a[2].abs_diff(b[2]);
        let da = a[3].abs_diff(b[3]);
        let peak = dr.max(dg).max(db).max(da);
        if peak == 0 {
            let lum =
                ((u16::from(a[0]) * 54 + u16::from(a[1]) * 183 + u16::from(a[2]) * 19) >> 8) as u8;
            let dim = lum / 3;
            diff.extend_from_slice(&[dim, dim, dim, 255]);
        } else {
            let amp = peak.saturating_mul(8);
            let r = amp.max(96);
            let g = if peak <= 4 {
                amp
            } else {
                255_u8.saturating_sub(amp / 2)
            };
            let b_ch = if da > dr.max(dg).max(db) { 255 } else { 48 };
            diff.extend_from_slice(&[r, g, b_ch, 255]);
        }
    }
    save_png(path, width, height, &diff)
}

fn compute_pixel_metrics(left: &FrameCapture, right: &FrameCapture) -> PixelMetrics {
    if left.image.width != right.image.width || left.image.height != right.image.height {
        let total_pixels = (left.image.width as usize) * (left.image.height as usize);
        return PixelMetrics {
            total_pixels,
            equal_pixels: 0,
            equal_ratio: 0.0,
            max_channel_diff: 255,
            mean_abs_diff: 255.0,
            ssim: 0.0,
            delta_e2000_mean: 100.0,
            delta_e2000_p95: 100.0,
        };
    }
    compute_pixel_metrics_rgba(
        &left.rgba8,
        &right.rgba8,
        left.image.width as usize,
        left.image.height as usize,
    )
}

fn compute_pixel_metrics_rgba(
    left_rgba: &[u8],
    right_rgba: &[u8],
    w: usize,
    h: usize,
) -> PixelMetrics {
    let total_pixels = w * h;
    if total_pixels == 0
        || left_rgba.len() != total_pixels * 4
        || right_rgba.len() != total_pixels * 4
    {
        return PixelMetrics {
            total_pixels,
            equal_pixels: 0,
            equal_ratio: 0.0,
            max_channel_diff: 255,
            mean_abs_diff: 255.0,
            ssim: 0.0,
            delta_e2000_mean: 100.0,
            delta_e2000_p95: 100.0,
        };
    }

    if left_rgba == right_rgba {
        return PixelMetrics {
            total_pixels,
            equal_pixels: total_pixels,
            equal_ratio: 1.0,
            max_channel_diff: 0,
            mean_abs_diff: 0.0,
            ssim: 1.0,
            delta_e2000_mean: 0.0,
            delta_e2000_p95: 0.0,
        };
    }

    let mut equal_pixels = 0usize;
    let mut max_channel_diff = 0_u8;
    let mut sum_abs_diff = 0_u64;
    let mut nonzero_des = Vec::new();
    let mut delta_e_sum = 0.0_f64;

    for (a, b) in left_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(right_rgba.as_chunks::<4>().0)
    {
        let dr = a[0].abs_diff(b[0]);
        let dg = a[1].abs_diff(b[1]);
        let db = a[2].abs_diff(b[2]);
        let da = a[3].abs_diff(b[3]);
        if dr == 0 && dg == 0 && db == 0 && da == 0 {
            equal_pixels += 1;
            continue;
        }
        max_channel_diff = max_channel_diff.max(dr).max(dg).max(db).max(da);
        sum_abs_diff += u64::from(dr) + u64::from(dg) + u64::from(db) + u64::from(da);
        if dr != 0 || dg != 0 || db != 0 {
            let de = delta_e2000(
                srgb_to_lab([a[0], a[1], a[2]]),
                srgb_to_lab([b[0], b[1], b[2]]),
            );
            delta_e_sum += de;
            if de > 0.0 {
                nonzero_des.push(de as f32);
            }
        }
    }

    let p95_idx = ((total_pixels - 1) * 95) / 100;
    let zero_count = total_pixels - nonzero_des.len();
    let delta_e2000_p95 = if p95_idx < zero_count {
        0.0
    } else {
        nonzero_des.sort_unstable_by(|x, y| x.total_cmp(y));
        f64::from(nonzero_des[p95_idx - zero_count])
    };
    let delta_e2000_mean = delta_e_sum / total_pixels as f64;
    let mean_abs_diff = sum_abs_diff as f64 / (total_pixels as f64 * 4.0);
    let ssim = compute_ssim(left_rgba, right_rgba, w, h);

    PixelMetrics {
        total_pixels,
        equal_pixels,
        equal_ratio: equal_pixels as f64 / total_pixels as f64,
        max_channel_diff,
        mean_abs_diff,
        ssim,
        delta_e2000_mean,
        delta_e2000_p95,
    }
}

/// Convert sRGB `[0..255]` to CIE L*a*b* (D65 2-degree observer).
fn srgb_to_lab(rgb: [u8; 3]) -> [f64; 3] {
    let lin = |c: u8| {
        let v = f64::from(c) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            libm::pow((v + 0.055) / 1.055, 2.4)
        }
    };
    let r = lin(rgb[0]);
    let g = lin(rgb[1]);
    let b = lin(rgb[2]);
    let x = (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) / 0.95047;
    let y = 0.2126729 * r + 0.7151522 * g + 0.0721750 * b;
    let z = (0.0193339 * r + 0.1191920 * g + 0.9503041 * b) / 1.08883;

    let f = |t: f64| {
        if t > 216.0 / 24389.0 {
            libm::cbrt(t)
        } else {
            (841.0 / 108.0) * t + 4.0 / 29.0
        }
    };
    let fx = f(x);
    let fy = f(y);
    let fz = f(z);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// Exact CIEDE2000 perceptual color distance (Sharma, Wu, Dalal 2005).
fn delta_e2000(lab1: [f64; 3], lab2: [f64; 3]) -> f64 {
    let [l1, a1, b1] = lab1;
    let [l2, a2, b2] = lab2;
    let c1 = libm::hypot(a1, b1);
    let c2 = libm::hypot(a2, b2);
    let c_bar = 0.5 * (c1 + c2);
    let c_bar7 = libm::pow(c_bar, 7.0);
    let g = 0.5 * (1.0 - libm::sqrt(c_bar7 / (c_bar7 + 6_103_515_625.0)));
    let a1_p = (1.0 + g) * a1;
    let a2_p = (1.0 + g) * a2;
    let c1_p = libm::hypot(a1_p, b1);
    let c2_p = libm::hypot(a2_p, b2);

    let hue_deg = |ap: f64, b: f64| {
        if ap == 0.0 && b == 0.0 {
            0.0
        } else {
            let deg = libm::atan2(b, ap).to_degrees();
            if deg < 0.0 { deg + 360.0 } else { deg }
        }
    };
    let h1_p = hue_deg(a1_p, b1);
    let h2_p = hue_deg(a2_p, b2);

    let dl_p = l2 - l1;
    let dc_p = c2_p - c1_p;
    let dh_p = if c1_p * c2_p == 0.0 {
        0.0
    } else {
        let mut diff = h2_p - h1_p;
        if diff > 180.0 {
            diff -= 360.0;
        } else if diff < -180.0 {
            diff += 360.0;
        }
        diff
    };
    let big_dh_p = 2.0 * libm::sqrt(c1_p * c2_p) * libm::sin((dh_p * 0.5).to_radians());

    let l_bar_p = 0.5 * (l1 + l2);
    let c_bar_p = 0.5 * (c1_p + c2_p);
    let h_bar_p = if c1_p * c2_p == 0.0 {
        h1_p + h2_p
    } else if (h1_p - h2_p).abs() <= 180.0 {
        0.5 * (h1_p + h2_p)
    } else if h1_p + h2_p < 360.0 {
        0.5 * (h1_p + h2_p + 360.0)
    } else {
        0.5 * (h1_p + h2_p - 360.0)
    };

    let t = 1.0 - 0.17 * libm::cos((h_bar_p - 30.0).to_radians())
        + 0.24 * libm::cos((2.0 * h_bar_p).to_radians())
        + 0.32 * libm::cos((3.0 * h_bar_p + 6.0).to_radians())
        - 0.20 * libm::cos((4.0 * h_bar_p - 63.0).to_radians());

    let l_delta = (l_bar_p - 50.0) * (l_bar_p - 50.0);
    let s_l = 1.0 + (0.015 * l_delta) / libm::sqrt(20.0 + l_delta);
    let s_c = 1.0 + 0.045 * c_bar_p;
    let s_h = 1.0 + 0.015 * c_bar_p * t;

    let d_theta = 30.0 * libm::exp(-libm::pow((h_bar_p - 275.0) / 25.0, 2.0));
    let c_bar_p7 = libm::pow(c_bar_p, 7.0);
    let r_c = 2.0 * libm::sqrt(c_bar_p7 / (c_bar_p7 + 6_103_515_625.0));
    let r_t = -libm::sin((2.0 * d_theta).to_radians()) * r_c;

    let kl = dl_p / s_l;
    let kc = dc_p / s_c;
    let kh = big_dh_p / s_h;
    libm::sqrt((kl * kl + kc * kc + kh * kh + r_t * kc * kh).max(0.0))
}

/// Mean luminance SSIM (11x11 Gaussian sigma=1.5, Wang et al. 2004).
fn compute_ssim(left_rgba: &[u8], right_rgba: &[u8], w: usize, h: usize) -> f64 {
    let n = w * h;
    let luma = |rgba: &[u8]| -> Vec<f64> {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .map(|px| {
                0.2126 * f64::from(px[0]) + 0.7152 * f64::from(px[1]) + 0.0722 * f64::from(px[2])
            })
            .collect()
    };
    let a = luma(left_rgba);
    let b = luma(right_rgba);
    let mut a2 = vec![0.0_f64; n];
    let mut b2 = vec![0.0_f64; n];
    let mut ab = vec![0.0_f64; n];
    for i in 0..n {
        a2[i] = a[i] * a[i];
        b2[i] = b[i] * b[i];
        ab[i] = a[i] * b[i];
    }

    let kernel = gaussian_kernel_11();
    let mut scratch = vec![0.0_f64; n];
    let mu_a = blur_separable(&a, w, h, &kernel, &mut scratch);
    let mu_b = blur_separable(&b, w, h, &kernel, &mut scratch);
    let sigma_a2 = blur_separable(&a2, w, h, &kernel, &mut scratch);
    let sigma_b2 = blur_separable(&b2, w, h, &kernel, &mut scratch);
    let sigma_ab = blur_separable(&ab, w, h, &kernel, &mut scratch);

    const C1: f64 = (0.01 * 255.0) * (0.01 * 255.0);
    const C2: f64 = (0.03 * 255.0) * (0.03 * 255.0);

    let mut sum = 0.0_f64;
    for i in 0..n {
        let ma = mu_a[i];
        let mb = mu_b[i];
        let va = (sigma_a2[i] - ma * ma).max(0.0);
        let vb = (sigma_b2[i] - mb * mb).max(0.0);
        let vab = sigma_ab[i] - ma * mb;
        let num = (2.0 * ma * mb + C1) * (2.0 * vab + C2);
        let den = (ma * ma + mb * mb + C1) * (va + vb + C2);
        sum += num / den;
    }
    sum / n as f64
}

fn gaussian_kernel_11() -> [f64; 11] {
    let mut k = [0.0_f64; 11];
    let mut sum = 0.0;
    for (i, slot) in k.iter_mut().enumerate() {
        let d = i as f64 - 5.0;
        let w = libm::exp(-(d * d) / (2.0 * 1.5 * 1.5));
        *slot = w;
        sum += w;
    }
    for slot in &mut k {
        *slot /= sum;
    }
    k
}

fn blur_separable(
    src: &[f64],
    w: usize,
    h: usize,
    kernel: &[f64; 11],
    tmp: &mut [f64],
) -> Vec<f64> {
    let r = 5usize;
    let r_i = r as isize;
    for y in 0..h {
        let src_row = &src[y * w..(y + 1) * w];
        let tmp_row = &mut tmp[y * w..(y + 1) * w];
        let left_end = r.min(w);
        for (x, slot) in tmp_row.iter_mut().enumerate().take(left_end) {
            let mut acc = 0.0;
            for (ki, &weight) in kernel.iter().enumerate() {
                let sx = (x as isize + ki as isize - r_i).clamp(0, w as isize - 1) as usize;
                acc += src_row[sx] * weight;
            }
            *slot = acc;
        }
        if w > 2 * r {
            for (offset, slot) in tmp_row[r..(w - r)].iter_mut().enumerate() {
                let win = &src_row[offset..offset + 11];
                let mut acc = 0.0;
                for (&v, &weight) in win.iter().zip(kernel.iter()) {
                    acc += v * weight;
                }
                *slot = acc;
            }
            for (offset, slot) in tmp_row[(w - r)..w].iter_mut().enumerate() {
                let x = (w - r) + offset;
                let mut acc = 0.0;
                for (ki, &weight) in kernel.iter().enumerate() {
                    let sx = (x as isize + ki as isize - r_i).clamp(0, w as isize - 1) as usize;
                    acc += src_row[sx] * weight;
                }
                *slot = acc;
            }
        } else {
            for (offset, slot) in tmp_row[left_end..w].iter_mut().enumerate() {
                let x = left_end + offset;
                let mut acc = 0.0;
                for (ki, &weight) in kernel.iter().enumerate() {
                    let sx = (x as isize + ki as isize - r_i).clamp(0, w as isize - 1) as usize;
                    acc += src_row[sx] * weight;
                }
                *slot = acc;
            }
        }
    }
    let mut out = vec![0.0_f64; w * h];
    for y in 0..h {
        let out_row = &mut out[y * w..(y + 1) * w];
        for (ki, &weight) in kernel.iter().enumerate() {
            let sy = (y as isize + ki as isize - r_i).clamp(0, h as isize - 1) as usize;
            let src_row = &tmp[sy * w..(sy + 1) * w];
            for (dst, &v) in out_row.iter_mut().zip(src_row.iter()) {
                *dst += v * weight;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciede2000_matches_sharma_wu_dalal_reference_pair() {
        // Sharma et al. (2005) Table 1 Pair 1: L*=50, a*=2.6772, b*=-79.7751 vs L*=50, a*=0, b*=-82.7485 -> 2.0425
        let de = delta_e2000([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485]);
        assert!((de - 2.0425).abs() < 1e-4, "got {de}");
        assert_eq!(delta_e2000([50.0, 10.0, -20.0], [50.0, 10.0, -20.0]), 0.0);
    }

    #[test]
    fn ssim_is_one_for_identical_frames() {
        let rgba: Vec<u8> = (0..16 * 16)
            .flat_map(|i| [(i % 256) as u8, ((i * 3) % 256) as u8, 128, 255])
            .collect();
        let s = compute_ssim(&rgba, &rgba, 16, 16);
        assert!((s - 1.0).abs() < 1e-12, "got {s}");
    }

    fn blur_separable_reference(
        src: &[f64],
        w: usize,
        h: usize,
        kernel: &[f64; 11],
        tmp: &mut [f64],
    ) -> Vec<f64> {
        let r = 5isize;
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0.0;
                for (ki, &weight) in kernel.iter().enumerate() {
                    let sx = (x as isize + ki as isize - r).clamp(0, w as isize - 1) as usize;
                    acc += src[y * w + sx] * weight;
                }
                tmp[y * w + x] = acc;
            }
        }
        let mut out = vec![0.0_f64; w * h];
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0.0;
                for (ki, &weight) in kernel.iter().enumerate() {
                    let sy = (y as isize + ki as isize - r).clamp(0, h as isize - 1) as usize;
                    acc += tmp[sy * w + x] * weight;
                }
                out[y * w + x] = acc;
            }
        }
        out
    }

    #[test]
    fn blur_separable_matches_reference_bitwise() {
        let kernel = gaussian_kernel_11();
        for w in 0..=40usize {
            for h in 0..=24usize {
                let n = w * h;
                let src: Vec<f64> = (0..n)
                    .map(|i| {
                        let v = (i.wrapping_mul(73) ^ (i >> 3)).wrapping_add(17) & 0xff;
                        v as f64 + (i % 7) as f64 * 0.125
                    })
                    .collect();
                let mut tmp_ref = vec![0.0_f64; n];
                let mut tmp_opt = vec![0.0_f64; n];
                let out_ref = blur_separable_reference(&src, w, h, &kernel, &mut tmp_ref);
                let out_opt = blur_separable(&src, w, h, &kernel, &mut tmp_opt);
                assert_eq!(
                    tmp_opt.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    tmp_ref.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "tmp mismatch at {w}x{h}"
                );
                assert_eq!(
                    out_opt.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    out_ref.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "out mismatch at {w}x{h}"
                );
            }
        }
    }

    fn reference_delta_e_metrics(left_rgba: &[u8], right_rgba: &[u8]) -> (f64, f64) {
        let total = left_rgba.len() / 4;
        let mut all_des: Vec<f32> = Vec::with_capacity(total);
        let mut sum = 0.0_f64;
        for (a, b) in left_rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(right_rgba.as_chunks::<4>().0)
        {
            let de = if a[0] == b[0] && a[1] == b[1] && a[2] == b[2] {
                0.0
            } else {
                delta_e2000(
                    srgb_to_lab([a[0], a[1], a[2]]),
                    srgb_to_lab([b[0], b[1], b[2]]),
                )
            };
            sum += de;
            all_des.push(de as f32);
        }
        all_des.sort_unstable_by(|x, y| x.total_cmp(y));
        let p95_idx = ((total - 1) * 95) / 100;
        (sum / total as f64, f64::from(all_des[p95_idx]))
    }

    #[test]
    fn compute_pixel_metrics_p95_matches_full_sort_across_zero_boundary() {
        // 100 pixels (10x10) => p95_idx = (99 * 95) / 100 = 94.
        // Test nonzero RGB counts 5 (zero_count=95 => p95_idx=zero_count-1),
        // 6 (zero_count=94 => p95_idx=zero_count), and 7 (zero_count=93 => p95_idx=zero_count+1),
        // plus alpha-only diffs that must stay in the zero-delta_e bucket.
        let (w, h) = (10usize, 10usize);
        let total = w * h;
        for nonzero_rgb in [5usize, 6, 7] {
            let mut left = vec![0u8; total * 4];
            let mut right = vec![0u8; total * 4];
            for i in 0..total {
                let base = [
                    ((i * 19 + 30) % 256) as u8,
                    ((i * 37 + 60) % 256) as u8,
                    ((i * 53 + 90) % 256) as u8,
                    255,
                ];
                left[i * 4..i * 4 + 4].copy_from_slice(&base);
                right[i * 4..i * 4 + 4].copy_from_slice(&base);
            }
            // Add 3 alpha-only differences (delta_e == 0, equal_pixels excluded).
            for i in 0..3 {
                right[i * 4 + 3] = 200;
            }
            // Add `nonzero_rgb` distinct RGB perturbations with varied magnitudes.
            for k in 0..nonzero_rgb {
                let idx = 20 + k * 7;
                right[idx * 4] = right[idx * 4].wrapping_add(10 + (k as u8) * 15);
                right[idx * 4 + 1] = right[idx * 4 + 1].wrapping_sub(5 + (k as u8) * 7);
            }

            let actual = compute_pixel_metrics_rgba(&left, &right, w, h);
            let (ref_mean, ref_p95) = reference_delta_e_metrics(&left, &right);
            assert_eq!(actual.equal_pixels, total - 3 - nonzero_rgb);
            assert_eq!(
                actual.delta_e2000_mean.to_bits(),
                ref_mean.to_bits(),
                "mean mismatch for nonzero_rgb={nonzero_rgb}"
            );
            assert_eq!(
                actual.delta_e2000_p95.to_bits(),
                ref_p95.to_bits(),
                "p95 mismatch for nonzero_rgb={nonzero_rgb}"
            );
            if nonzero_rgb == 5 {
                assert_eq!(actual.delta_e2000_p95, 0.0);
            } else {
                assert!(actual.delta_e2000_p95 > 0.0);
            }
        }
    }
}
