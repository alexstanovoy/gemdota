//! Closed-form fixed-point camera rig and terrain elevation queries.
//! Panning is anchored at input edges so sampling at any instant is rate-independent.
use crate::api::{Camera, Instant, PickError, WorldPoint};
use alloc::vec::Vec;
use bota_proto::{Angle, Fixed, Vec2};

const Q16: i64 = 1 << 16;
const NS_PER_SEC: i128 = 1_000_000_000;
const DEFAULT_PAN_SPEED_Q16: i64 = 3000 * Q16;
const DEFAULT_DISTANCE_Q16: i64 = 1134 * Q16;
const MIN_DISTANCE_Q16: i64 = 600 * Q16;
const MAX_DISTANCE_Q16: i64 = 2200 * Q16;
const ZOOM_STEP_Q16: i64 = 80 * Q16;
// Default Dota 2 camera: facing north (+Y, +90 deg) pitched -60 deg downward.
const DEFAULT_YAW: Angle = Angle { brads: 16384 };
const DEFAULT_PITCH: Angle = Angle { brads: 54613 };
const DEFAULT_BOUND: i64 = 8192 * Q16;

/// Pure fixed-point heightfield supplying terrain elevation and ray-terrain depth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerrainGrid {
    Flat(Fixed),
    Grid {
        min_xy: [i64; 2],
        cell_q16: i64,
        size: [u32; 2],
        heights: Vec<i32>,
    },
}

impl Default for TerrainGrid {
    fn default() -> Self {
        Self::Flat(Fixed::ZERO)
    }
}

impl TerrainGrid {
    #[must_use]
    pub const fn flat(height: Fixed) -> Self {
        Self::Flat(height)
    }

    /// Construct a height grid from row-major Q16.16 Z heights (`size[0] * size[1]`).
    pub fn from_heights(
        min_xy: Vec2,
        cell: Fixed,
        size: [u32; 2],
        heights: Vec<i32>,
    ) -> Result<Self, PickError> {
        let count = usize::try_from(u64::from(size[0]).saturating_mul(u64::from(size[1])))
            .map_err(|_| PickError::Range)?;
        if size[0] == 0 || size[1] == 0 || cell.raw <= 0 || heights.len() != count {
            return Err(PickError::Range);
        }
        Ok(Self::Grid {
            min_xy: [i64::from(min_xy.x.raw), i64::from(min_xy.y.raw)],
            cell_q16: i64::from(cell.raw),
            size,
            heights,
        })
    }

    /// Query terrain height (Q16.16 Z) at world XY via exact integer bilinear interpolation.
    #[must_use]
    pub fn height_at(&self, pos: Vec2) -> Fixed {
        match self {
            Self::Flat(z) => *z,
            Self::Grid {
                min_xy,
                cell_q16,
                size,
                heights,
            } => {
                let [w, h] = *size;
                let max_x = i64::from(w - 1);
                let max_y = i64::from(h - 1);
                let coord = |raw: i32, origin: i64, max_cell: i64| -> (usize, usize, i64) {
                    let rel = i64::from(raw) - origin;
                    if rel <= 0 || max_cell == 0 {
                        return (0, 0, 0);
                    }
                    let max_rel = max_cell * *cell_q16;
                    if rel >= max_rel {
                        let last = max_cell as usize;
                        return (last, last, 0);
                    }
                    let idx = (rel / *cell_q16) as usize;
                    let rem = rel % *cell_q16;
                    let frac = (i128::from(rem) * i128::from(Q16) / i128::from(*cell_q16)) as i64;
                    (idx, idx + 1, frac)
                };
                let (x0, x1, fx) = coord(pos.x.raw, min_xy[0], max_x);
                let (y0, y1, fy) = coord(pos.y.raw, min_xy[1], max_y);
                let stride = w as usize;
                let sample = |x: usize, y: usize| i64::from(heights[y * stride + x]);
                let lerp = |a: i64, b: i64, f: i64| a + (((b - a) * f) >> 16);
                let bottom = lerp(sample(x0, y0), sample(x1, y0), fx);
                let top = lerp(sample(x0, y1), sample(x1, y1), fx);
                Fixed {
                    raw: lerp(bottom, top, fy).clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                        as i32,
                }
            }
        }
    }

    /// Compute exact camera forward depth where the physical pixel ray strikes the terrain.
    pub fn ray_depth(&self, camera: &Camera, pixel: [u32; 2]) -> Result<Fixed, PickError> {
        let eye = camera.eye().raw();
        let unit_point = camera.world_point_at(pixel, Fixed::from_int(1))?;
        let dz = unit_point[2] - eye[2];
        match self {
            Self::Flat(plane) => {
                if dz >= 0 {
                    return Err(PickError::Range);
                }
                let numerator = (i128::from(plane.raw) - i128::from(eye[2])) << 16;
                let depth = numerator / i128::from(dz);
                let raw = i32::try_from(depth).map_err(|_| PickError::Range)?;
                if raw <= 0 {
                    return Err(PickError::Range);
                }
                Ok(Fixed { raw })
            }
            Self::Grid { .. } => {
                // Bounded coarse march (64 intervals) followed by 24 bisection steps.
                let min_d = 16 * Q16;
                let max_d = 16384 * Q16;
                let span = max_d - min_d;
                let diff = |d: i64| -> Result<i64, PickError> {
                    let pt = camera.world_point_at(pixel, Fixed { raw: d as i32 })?;
                    let x = i32::try_from(pt[0]).map_err(|_| PickError::Range)?;
                    let y = i32::try_from(pt[1]).map_err(|_| PickError::Range)?;
                    let ground = self.height_at(Vec2 {
                        x: Fixed { raw: x },
                        y: Fixed { raw: y },
                    });
                    Ok(pt[2] - i64::from(ground.raw))
                };
                let mut prev_d = min_d;
                let mut prev_h = diff(prev_d)?;
                if prev_h <= 0 {
                    return Ok(Fixed { raw: prev_d as i32 });
                }
                let mut bracket = None;
                for step in 1..=64_i64 {
                    let cur_d = min_d + (span * step) / 64;
                    let cur_h = diff(cur_d)?;
                    if cur_h <= 0 {
                        bracket = Some((prev_d, cur_d));
                        break;
                    }
                    prev_d = cur_d;
                    prev_h = cur_h;
                }
                let _ = prev_h;
                let Some((mut lo, mut hi)) = bracket else {
                    return Err(PickError::Range);
                };
                for _ in 0..24 {
                    let mid = lo + ((hi - lo) >> 1);
                    if mid == lo || mid == hi {
                        break;
                    }
                    if diff(mid)? > 0 {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                Ok(Fixed { raw: hi as i32 })
            }
        }
    }
}

/// Interactive Dota camera controlled by edge pan, keyboard pan, zoom and hero lock.
/// All motion is a pure closed-form function of `Instant`, with zero frame-delta accumulation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraRig {
    bounds: [[i64; 2]; 2],
    anchor_at: Instant,
    anchor_focus: [i64; 2],
    key_pan: [i8; 2],
    edge_pan: [i8; 2],
    pan_speed_q16: i64,
    distance_q16: i64,
    yaw: Angle,
    pitch: Angle,
    follow: bool,
}

impl CameraRig {
    #[must_use]
    pub fn new(at: Instant, focus: Vec2) -> Self {
        Self {
            bounds: [
                [-DEFAULT_BOUND, -DEFAULT_BOUND],
                [DEFAULT_BOUND, DEFAULT_BOUND],
            ],
            anchor_at: at,
            anchor_focus: [i64::from(focus.x.raw), i64::from(focus.y.raw)],
            key_pan: [0, 0],
            edge_pan: [0, 0],
            pan_speed_q16: DEFAULT_PAN_SPEED_Q16,
            distance_q16: DEFAULT_DISTANCE_Q16,
            yaw: DEFAULT_YAW,
            pitch: DEFAULT_PITCH,
            follow: false,
        }
    }

    pub fn set_bounds(&mut self, min: Vec2, max: Vec2) {
        self.bounds = [
            [i64::from(min.x.raw), i64::from(min.y.raw)],
            [i64::from(max.x.raw), i64::from(max.y.raw)],
        ];
        self.anchor_focus = self.clamp(self.anchor_focus);
    }

    pub fn set_angles(&mut self, yaw: Angle, pitch: Angle) {
        self.yaw = yaw;
        self.pitch = pitch;
    }

    pub fn set_pan_speed(&mut self, at: Instant, units_per_second: Fixed) {
        self.reanchor(at);
        self.pan_speed_q16 = i64::from(units_per_second.raw.max(0));
    }

    #[must_use]
    pub fn distance(&self) -> Fixed {
        Fixed {
            raw: self.distance_q16 as i32,
        }
    }

    #[must_use]
    pub fn following(&self) -> bool {
        self.follow
    }

    fn clamp(&self, xy: [i64; 2]) -> [i64; 2] {
        [
            xy[0].clamp(self.bounds[0][0], self.bounds[1][0]),
            xy[1].clamp(self.bounds[0][1], self.bounds[1][1]),
        ]
    }

    fn velocity_dir(&self) -> [i8; 2] {
        [
            (self.key_pan[0] + self.edge_pan[0]).clamp(-1, 1),
            (self.key_pan[1] + self.edge_pan[1]).clamp(-1, 1),
        ]
    }

    fn evaluate_raw(&self, at: Instant) -> [i64; 2] {
        let elapsed = at
            .since(self.anchor_at)
            .map_or(0, |d| i128::from(d.nanos()));
        let dir = self.velocity_dir();
        if elapsed == 0 || dir == [0, 0] {
            return self.clamp(self.anchor_focus);
        }
        let step = (elapsed * i128::from(self.pan_speed_q16) / NS_PER_SEC) as i64;
        self.clamp([
            self.anchor_focus[0].saturating_add(i64::from(dir[0]).saturating_mul(step)),
            self.anchor_focus[1].saturating_add(i64::from(dir[1]).saturating_mul(step)),
        ])
    }

    fn reanchor(&mut self, at: Instant) {
        self.anchor_focus = self.evaluate_raw(at);
        self.anchor_at = at;
    }

    /// Evaluate ground focus XY at `at` in closed form (sampling-invariant).
    #[must_use]
    pub fn focus_at(&self, at: Instant) -> Vec2 {
        let [x, y] = self.evaluate_raw(at);
        Vec2 {
            x: Fixed { raw: x as i32 },
            y: Fixed { raw: y as i32 },
        }
    }

    pub fn set_key_pan(&mut self, at: Instant, dir: [i8; 2]) {
        let next = [dir[0].clamp(-1, 1), dir[1].clamp(-1, 1)];
        if next != [0, 0] {
            self.follow = false;
        }
        if next != self.key_pan {
            self.reanchor(at);
            self.key_pan = next;
        }
    }

    pub fn set_edge_pan(&mut self, at: Instant, cursor: [u32; 2], viewport: [u32; 2], margin: u32) {
        if viewport[0] == 0 || viewport[1] == 0 {
            return;
        }
        let margin = margin.min(viewport[0] / 4).min(viewport[1] / 4);
        let dx = if cursor[0] < margin {
            -1
        } else if cursor[0] >= viewport[0].saturating_sub(margin) {
            1
        } else {
            0
        };
        // Screen Y=0 is top (+Y north in Dota world space).
        let dy = if cursor[1] < margin {
            1
        } else if cursor[1] >= viewport[1].saturating_sub(margin) {
            -1
        } else {
            0
        };
        let next = [dx, dy];
        if next != [0, 0] {
            self.follow = false;
        }
        if next != self.edge_pan {
            self.reanchor(at);
            self.edge_pan = next;
        }
    }

    pub fn clear_edge_pan(&mut self, at: Instant) {
        if self.edge_pan != [0, 0] {
            self.reanchor(at);
            self.edge_pan = [0, 0];
        }
    }

    pub fn zoom(&mut self, steps: i32) {
        let change = i64::from(steps).saturating_mul(ZOOM_STEP_Q16);
        self.distance_q16 = self
            .distance_q16
            .saturating_sub(change)
            .clamp(MIN_DISTANCE_Q16, MAX_DISTANCE_Q16);
    }

    pub fn center_on(&mut self, at: Instant, target: Vec2) {
        self.anchor_focus = self.clamp([i64::from(target.x.raw), i64::from(target.y.raw)]);
        self.anchor_at = at;
    }

    pub fn set_follow(&mut self, at: Instant, follow: bool, hero_pos: Option<Vec2>) {
        if !follow && self.follow {
            if let Some(pos) = hero_pos {
                self.center_on(at, pos);
            } else {
                self.reanchor(at);
            }
        }
        self.follow = follow;
    }

    /// Construct the exact fixed-point `picking::Camera` at `at` over `terrain`.
    pub fn camera(
        &self,
        at: Instant,
        viewport: [u32; 2],
        terrain: &TerrainGrid,
        hero_pos: Option<Vec2>,
    ) -> Result<Camera, PickError> {
        let focus = if self.follow {
            hero_pos.unwrap_or_else(|| self.focus_at(at))
        } else {
            self.focus_at(at)
        };
        let ground_z = terrain.height_at(focus);
        // Compute unit forward vector in Q2.30 to step backward by `distance_q16`.
        let unit_dir = |angle: Angle| -> [i64; 2] {
            let v = bota_core::heading_of(angle);
            let [x, y] = [i64::from(v.x.raw), i64::from(v.y.raw)];
            let len = (x * x + y * y).isqrt().max(1);
            [(x << 30) / len, (y << 30) / len]
        };
        let [yx, yy] = unit_dir(self.yaw);
        let [cos_p, sin_p] = unit_dir(self.pitch);
        let fwd = [(yx * cos_p) >> 30, (yy * cos_p) >> 30, sin_p];
        let eye = [
            i64::from(focus.x.raw)
                - ((i128::from(fwd[0]) * i128::from(self.distance_q16)) >> 30) as i64,
            i64::from(focus.y.raw)
                - ((i128::from(fwd[1]) * i128::from(self.distance_q16)) >> 30) as i64,
            i64::from(ground_z.raw)
                - ((i128::from(fwd[2]) * i128::from(self.distance_q16)) >> 30) as i64,
        ];
        // ~26.5 deg vertical FOV: 1 / (2 * tan(13.25 deg)) ≈ 2.123.
        let focal_pixels = (u64::from(viewport[1]) * 2123 / 1000).max(1) as u32;
        Camera::new(
            WorldPoint::from_raw(eye),
            self.yaw,
            self.pitch,
            viewport,
            focal_pixels,
        )
    }
}
