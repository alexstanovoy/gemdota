//! Closed-form fixed-point camera rig and terrain elevation queries.
//! Panning is anchored at input edges so sampling at any instant is rate-independent.
use crate::api::{Camera, Duration, Instant, PickError, WorldPoint};
use alloc::{collections::VecDeque, vec::Vec};
use dotaoss_proto::{Angle, Fixed, Vec2};
use gemdota2_assets::dota_7029_constants::{
    CAMERA_DISTANCE_MIN_Q16 as MIN_DISTANCE_Q16, CAMERA_DISTANCE_Q16 as DEFAULT_DISTANCE_Q16,
    CAMERA_DISTANCE_TEAMSPEC_Q16 as MAX_DISTANCE_Q16,
    CAMERA_FOCAL_RATIO_DEFAULT as FOCAL_RATIO_DEFAULT,
    CAMERA_FOCAL_RATIO_TEAMSPEC as FOCAL_RATIO_TEAMSPEC,
    CAMERA_FOCAL_RATIO_ZOOM_IN as FOCAL_RATIO_ZOOM_IN, CAMERA_FOCAL_SCALE as FOCAL_SCALE,
    CAMERA_PITCH_MAX_BRADS, CAMERA_PITCH_MIN_BRADS, CAMERA_SMOOTH_HALF_EXTENT,
    CAMERA_SMOOTH_STEP_Q16, CAMERA_SPEED_Q16 as DEFAULT_PAN_SPEED_Q16,
    CAMERA_TERRAIN_SAMPLE_PERIOD_NS, CAMERA_VALID_GROUND_MIN_Q16, CAMERA_YAW_BRADS, Q16,
};

const NS_PER_SEC: i128 = 1_000_000_000;
const DEFAULT_ZOOM_Q16: i64 = Q16 / 2;
const ZOOM_STEP_Q16: i64 = Q16 / 16;
const DEFAULT_YAW: Angle = Angle {
    brads: CAMERA_YAW_BRADS,
};
const DEFAULT_PITCH: Angle = Angle {
    brads: CAMERA_PITCH_MAX_BRADS,
};
const MIN_PITCH: Angle = Angle {
    brads: CAMERA_PITCH_MIN_BRADS,
};
const CAMERA_Z_DECAY_SATURATE_NS: u64 = 2_500_000_000;
const Q30: u64 = 1 << 30;

/// Exact pure-integer Q0.30 evaluation of `exp(-10.0 * elapsed_ns / 1e9)` using argument
/// reduction (`r <= 1/16`) and a 6th-order Taylor polynomial in Q0.40 (< 1 ULP error in Q0.30).
fn exp_neg_10_q30(elapsed_ns: u64) -> u64 {
    if elapsed_ns == 0 {
        return Q30;
    }
    if elapsed_ns >= CAMERA_Z_DECAY_SATURATE_NS {
        return 0;
    }
    const ONE_Q40: u128 = 1_u128 << 40;
    const LIMIT_Q40: u128 = ONE_Q40 >> 4; // 1/16
    // x = 10 * elapsed_ns / 1_000_000_000 = elapsed_ns / 100_000_000
    let mut r = (u128::from(elapsed_ns) << 40) / 100_000_000_u128;
    let mut shifts = 0_u32;
    while r > LIMIT_Q40 {
        r >>= 1;
        shifts += 1;
    }
    let t1 = r;
    let t2 = (r * r) >> 40;
    let t3 = (t2 * r) >> 40;
    let t4 = (t3 * r) >> 40;
    let t5 = (t4 * r) >> 40;
    let t6 = (t5 * r) >> 40;
    let mut y = ONE_Q40 - t1 + (t2 / 2) - (t3 / 6) + (t4 / 24) - (t5 / 120) + (t6 / 720);
    for _ in 0..shifts {
        y = (y * y + (ONE_Q40 >> 1)) >> 40;
    }
    let rounded = (y + (1_u128 << 9)) >> 10;
    u64::try_from(rounded.min(u128::from(Q30))).unwrap_or(Q30)
}

/// Along an angle, one unit long in Q2.30.
fn unit_direction(angle: Angle) -> [i64; 2] {
    let heading = dotaoss_core::heading_of(angle);
    let [x, y] = [i64::from(heading.x.raw), i64::from(heading.y.raw)];
    let length = (x * x + y * y).isqrt().max(1);
    [(x << 30) / length, (y << 30) / length]
}

const fn is_hole(height: i32) -> bool {
    height <= CAMERA_VALID_GROUND_MIN_Q16
}

/// The heights of a grid with every hole as high as the ground nearest to it.
fn without_holes(heights: &[i32], width: usize) -> Vec<i32> {
    let mut ground = heights.to_vec();
    let mut edge: VecDeque<_> = (0..ground.len())
        .filter(|&at| !is_hole(ground[at]))
        .collect();
    while let Some(at) = edge.pop_front() {
        let column = at % width;
        let beside = [
            (column > 0).then(|| at - 1),
            (column + 1 < width).then(|| at + 1),
            at.checked_sub(width),
            Some(at + width).filter(|&above| above < ground.len()),
        ];
        for hole in beside.into_iter().flatten() {
            if is_hole(ground[hole]) {
                ground[hole] = ground[at];
                edge.push_back(hole);
            }
        }
    }
    ground
}

/// Pure fixed-point heightfield supplying terrain elevation and ray-terrain depth.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerrainGrid {
    Flat(Fixed),
    Grid {
        min_xy: [i64; 2],
        cell_q16: i64,
        size: [u32; 2],
        /// As the map has them, holes included.
        heights: Vec<i32>,
        /// The same with every hole as high as the ground nearest to it, for all that has to
        /// stand somewhere.
        ground: Vec<i32>,
        /// Over the square that starts at each sample, and empty where the map has none.
        water: Vec<i32>,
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

    /// Construct a height grid from a cooked Pack v8 `HeightField`.
    pub fn from_heightfield(hf: &gemdota2_assets::HeightField) -> Result<Self, PickError> {
        let mut grid = Self::from_heights(
            Vec2::from_ints(hf.min_xy[0], hf.min_xy[1]),
            Fixed { raw: hf.cell_q16 },
            hf.size,
            hf.heights.clone(),
        )?;
        if let Self::Grid { heights, water, .. } = &mut grid
            && hf.water.len() == heights.len()
        {
            water.clone_from(&hf.water);
        }
        Ok(grid)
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
            ground: without_holes(&heights, size[0] as usize),
            heights,
            water: Vec::new(),
        })
    }

    /// Query terrain height (Q16.16 Z) at world XY via exact integer bilinear interpolation.
    #[must_use]
    pub fn height_at(&self, pos: Vec2) -> Fixed {
        self.sample_height(pos, false).unwrap_or(Fixed::ZERO)
    }

    /// The height of what is seen from above: the ground, or the water where it is higher.
    #[must_use]
    pub fn surface_at(&self, pos: Vec2) -> Fixed {
        let ground = self.height_at(pos);
        let Self::Grid {
            min_xy,
            cell_q16,
            size,
            water,
            ..
        } = self
        else {
            return ground;
        };
        let square = |raw: i32, axis: usize| {
            let square = (i64::from(raw) - min_xy[axis]).div_euclid(*cell_q16);
            usize::try_from(square)
                .ok()
                .filter(|square| *square < size[axis] as usize)
        };
        let level = square(pos.x.raw, 0)
            .zip(square(pos.y.raw, 1))
            .and_then(|(x, y)| water.get(y * size[0] as usize + x));
        level.map_or(ground, |&raw| ground.max(Fixed { raw }))
    }

    /// Sample height, or none where any bilinear corner is a hole and holes are rejected.
    fn sample_height(&self, pos: Vec2, reject_holes: bool) -> Option<Fixed> {
        match self {
            Self::Flat(z) => (!reject_holes || !is_hole(z.raw)).then_some(*z),
            Self::Grid {
                min_xy,
                cell_q16,
                size,
                heights,
                ground,
                ..
            } => {
                let heights = if reject_holes { heights } else { ground };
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
                let c00 = heights[y0 * stride + x0];
                let c10 = heights[y0 * stride + x1];
                let c01 = heights[y1 * stride + x0];
                let c11 = heights[y1 * stride + x1];
                if reject_holes && [c00, c10, c01, c11].into_iter().any(is_hole) {
                    return None;
                }
                let lerp = |a: i64, b: i64, f: i64| a + (((b - a) * f) >> 16);
                let bottom = lerp(c00.into(), c10.into(), fx);
                let top = lerp(c01.into(), c11.into(), fx);
                Some(Fixed {
                    raw: lerp(bottom, top, fy).clamp(i64::from(i32::MIN), i64::from(i32::MAX))
                        as i32,
                })
            }
        }
    }

    /// Sample the Dota 2 `7.42a` (`build 7029`) `17x17` (`step = 144`) smooth camera ground
    /// elevation around `focus`, averaging valid ground cells (`z > -1000`).
    #[must_use]
    pub fn smooth_camera_height(&self, focus: Vec2) -> Fixed {
        match self {
            Self::Flat(z) => *z,
            Self::Grid { .. } => {
                let mut sum = 0_i128;
                let mut count = 0_i128;
                for iy in -CAMERA_SMOOTH_HALF_EXTENT..=CAMERA_SMOOTH_HALF_EXTENT {
                    let y = focus
                        .y
                        .raw
                        .saturating_add(iy.saturating_mul(CAMERA_SMOOTH_STEP_Q16));
                    for ix in -CAMERA_SMOOTH_HALF_EXTENT..=CAMERA_SMOOTH_HALF_EXTENT {
                        let x = focus
                            .x
                            .raw
                            .saturating_add(ix.saturating_mul(CAMERA_SMOOTH_STEP_Q16));
                        if let Some(z) = self.sample_height(
                            Vec2 {
                                x: Fixed { raw: x },
                                y: Fixed { raw: y },
                            },
                            true,
                        ) {
                            sum += i128::from(z.raw);
                            count += 1;
                        }
                    }
                }
                if count > 0 {
                    Fixed {
                        raw: (sum / count).clamp(i128::from(i32::MIN), i128::from(i32::MAX)) as i32,
                    }
                } else {
                    self.height_at(focus)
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
                if diff(prev_d)? <= 0 {
                    return Ok(Fixed { raw: prev_d as i32 });
                }
                let mut bracket = None;
                for step in 1..=64_i64 {
                    let cur_d = min_d + (span * step) / 64;
                    if diff(cur_d)? <= 0 {
                        bracket = Some((prev_d, cur_d));
                        break;
                    }
                    prev_d = cur_d;
                }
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SmoothHeight {
    current_q16: i64,
    target_q16: i64,
    last_step_at: Instant,
    last_sample_at: Instant,
}

/// Interactive Dota camera controlled by edge pan, keyboard pan, zoom and hero lock.
/// All motion is a pure closed-form function of `Instant`, with zero frame-delta accumulation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CameraRig {
    bounds: Option<[[i64; 2]; 2]>,
    anchor_at: Instant,
    anchor_focus: [i64; 2],
    key_pan: [i8; 2],
    edge_pan: [i8; 2],
    pan_speed_q16: i64,
    zoom_q16: i64,
    yaw: Angle,
    pitch_override: Option<Angle>,
    follow: bool,
    edge_pan_enabled: bool,
    zoom_enabled: bool,
    hold_select_to_follow: bool,
    smooth_z: Option<SmoothHeight>,
}

impl CameraRig {
    #[must_use]
    pub fn new(at: Instant, focus: Vec2) -> Self {
        Self {
            bounds: None,
            anchor_at: at,
            anchor_focus: [i64::from(focus.x.raw), i64::from(focus.y.raw)],
            key_pan: [0, 0],
            edge_pan: [0, 0],
            pan_speed_q16: DEFAULT_PAN_SPEED_Q16,
            zoom_q16: DEFAULT_ZOOM_Q16,
            yaw: DEFAULT_YAW,
            pitch_override: None,
            follow: false,
            edge_pan_enabled: true,
            zoom_enabled: true,
            hold_select_to_follow: false,
            smooth_z: None,
        }
    }

    /// Keeps the eye between two corners, as the game does: how far the ground looked at may
    /// be from them changes with the zoom.
    pub fn set_bounds(&mut self, min: Vec2, max: Vec2) {
        self.bounds = Some([
            [i64::from(min.x.raw), i64::from(min.y.raw)],
            [i64::from(max.x.raw), i64::from(max.y.raw)],
        ]);
        self.anchor_focus = self.clamp(self.anchor_focus);
    }

    /// Keeps the eye where a map lets it be.
    pub fn set_map_frame(&mut self, frame: gemdota2_assets::MapFrame) {
        let [x, y, w, h] = frame.world_bounds;
        self.set_bounds(Vec2::from_ints(x, y), Vec2::from_ints(x + w, y + h));
    }

    pub fn set_angles(&mut self, yaw: Angle, pitch: Angle) {
        self.yaw = yaw;
        self.pitch_override = Some(pitch);
    }

    pub fn set_pan_speed(&mut self, at: Instant, units_per_second: Fixed) {
        self.reanchor(at);
        self.pan_speed_q16 = i64::from(units_per_second.raw.max(0));
    }

    #[must_use]
    pub fn pan_speed(&self) -> Fixed {
        Fixed {
            raw: self
                .pan_speed_q16
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        }
    }

    #[must_use]
    pub fn edge_pan_enabled(&self) -> bool {
        self.edge_pan_enabled
    }

    pub fn set_edge_pan_enabled(&mut self, at: Instant, enabled: bool) {
        self.edge_pan_enabled = enabled;
        if !enabled {
            self.clear_edge_pan(at);
        }
    }

    #[must_use]
    pub fn zoom_enabled(&self) -> bool {
        self.zoom_enabled
    }

    pub fn set_zoom_enabled(&mut self, enabled: bool) {
        self.zoom_enabled = enabled;
    }

    #[must_use]
    pub fn hold_select_to_follow(&self) -> bool {
        self.hold_select_to_follow
    }

    pub fn set_hold_select_to_follow(&mut self, enabled: bool) {
        self.hold_select_to_follow = enabled;
    }

    fn distance_q16(&self) -> i64 {
        if self.zoom_q16 <= DEFAULT_ZOOM_Q16 {
            let u = self.zoom_q16 * 2;
            MIN_DISTANCE_Q16 + (((DEFAULT_DISTANCE_Q16 - MIN_DISTANCE_Q16) * u) >> 16)
        } else {
            let u = (self.zoom_q16 - DEFAULT_ZOOM_Q16) * 2;
            DEFAULT_DISTANCE_Q16 + (((MAX_DISTANCE_Q16 - DEFAULT_DISTANCE_Q16) * u) >> 16)
        }
    }

    #[must_use]
    pub fn yaw(&self) -> Angle {
        self.yaw
    }

    #[must_use]
    pub fn pitch(&self) -> Angle {
        if let Some(pitch) = self.pitch_override {
            return pitch;
        }
        if self.zoom_q16 >= DEFAULT_ZOOM_Q16 {
            return DEFAULT_PITCH;
        }
        let u = self.zoom_q16 * 2;
        let min_b = i64::from(MIN_PITCH.brads);
        let max_b = i64::from(DEFAULT_PITCH.brads);
        let brads = min_b + (((max_b - min_b) * u) >> 16);
        Angle {
            brads: brads as u16,
        }
    }

    fn focal_ratio(&self) -> u64 {
        // Match client camera smoothstep on normalized zoom z in [0, 1]: s = z^2 * (3 - 2z).
        let z = self.zoom_q16.clamp(0, Q16);
        let z2 = (z * z) >> 16;
        let s = (z2 * (3 * Q16 - 2 * z)) >> 16;
        let ratio = if z <= DEFAULT_ZOOM_Q16 {
            let u = (s * 2).clamp(0, Q16);
            FOCAL_RATIO_ZOOM_IN + (((FOCAL_RATIO_DEFAULT - FOCAL_RATIO_ZOOM_IN) * u) >> 16)
        } else {
            let u = ((s - DEFAULT_ZOOM_Q16) * 2).clamp(0, Q16);
            FOCAL_RATIO_DEFAULT + (((FOCAL_RATIO_TEAMSPEC - FOCAL_RATIO_DEFAULT) * u) >> 16)
        };
        ratio.max(1) as u64
    }

    #[must_use]
    pub fn distance(&self) -> Fixed {
        Fixed {
            raw: self.distance_q16() as i32,
        }
    }

    #[must_use]
    pub fn following(&self) -> bool {
        self.follow
    }

    /// The way from the eye to the ground it looks at.
    fn reach(&self) -> [i64; 3] {
        let [yaw_x, yaw_y] = unit_direction(self.yaw);
        let [level, down] = unit_direction(self.pitch());
        let forward = [(yaw_x * level) >> 30, (yaw_y * level) >> 30, down];
        let distance = i128::from(self.distance_q16());
        forward.map(|axis| ((i128::from(axis) * distance) >> 30) as i64)
    }

    fn clamp(&self, xy: [i64; 2]) -> [i64; 2] {
        match self.bounds {
            Some([lo, hi]) => {
                let reach = self.reach();
                [0, 1].map(|axis| xy[axis].clamp(lo[axis] + reach[axis], hi[axis] + reach[axis]))
            }
            None => [
                xy[0].clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
                xy[1].clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
            ],
        }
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
        if !self.edge_pan_enabled {
            self.clear_edge_pan(at);
            return;
        }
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
        if !self.zoom_enabled {
            return;
        }
        let change = i64::from(steps).saturating_mul(ZOOM_STEP_Q16);
        self.zoom_q16 = self.zoom_q16.saturating_sub(change).clamp(0, Q16);
    }

    pub fn center_on(&mut self, at: Instant, target: Vec2) {
        self.anchor_focus = self.clamp([i64::from(target.x.raw), i64::from(target.y.raw)]);
        self.anchor_at = at;
        self.smooth_z = None;
    }

    /// Clear cached smooth camera ground height so the next query snaps to the active terrain.
    pub fn reset_height(&mut self) {
        self.smooth_z = None;
    }

    /// Advance Dota 2 `7.42a` smooth camera ground Z:
    /// - Following a hero tracks the hero's ground elevation directly.
    /// - Free camera samples the `17x17` (`step = 144`) ground grid on a `0.1 s` cadence
    ///   and smoothly interpolates toward the target height with rate-independent decay `1 - exp(-10 * elapsed)`.
    pub fn update_height(&mut self, at: Instant, terrain: &TerrainGrid, hero_pos: Option<Vec2>) {
        if self.follow {
            let focus = hero_pos.unwrap_or_else(|| self.focus_at(at));
            let z = i64::from(terrain.height_at(focus).raw);
            self.smooth_z = Some(SmoothHeight {
                current_q16: z,
                target_q16: z,
                last_step_at: at,
                last_sample_at: at,
            });
            return;
        }
        let focus = self.focus_at(at);
        let Some(state) = &mut self.smooth_z else {
            let z = i64::from(terrain.smooth_camera_height(focus).raw);
            self.smooth_z = Some(SmoothHeight {
                current_q16: z,
                target_q16: z,
                last_step_at: at,
                last_sample_at: at,
            });
            return;
        };
        if let Ok(since_sample) = at.since(state.last_sample_at)
            && since_sample.nanos() >= CAMERA_TERRAIN_SAMPLE_PERIOD_NS
        {
            state.target_q16 = i64::from(terrain.smooth_camera_height(focus).raw);
            let steps = since_sample.nanos() / CAMERA_TERRAIN_SAMPLE_PERIOD_NS;
            let advance = steps.saturating_mul(CAMERA_TERRAIN_SAMPLE_PERIOD_NS);
            state.last_sample_at = state
                .last_sample_at
                .after(Duration::from_nanos(advance))
                .unwrap_or(at);
        }
        if let Ok(elapsed) = at.since(state.last_step_at) {
            let ns = elapsed.nanos();
            if ns > 0 {
                let decay = exp_neg_10_q30(ns);
                let diff = i128::from(state.current_q16 - state.target_q16);
                let next_diff = (diff * i128::from(decay)) / i128::from(Q30);
                state.current_q16 = state.target_q16 + next_diff as i64;
                state.last_step_at = at;
            }
        }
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

    /// Evaluate the active ground focus point (including smoothed terrain height) at `at`.
    #[must_use]
    pub fn focus_point(
        &self,
        at: Instant,
        terrain: &TerrainGrid,
        hero_pos: Option<Vec2>,
    ) -> WorldPoint {
        if self.follow {
            let focus = hero_pos.unwrap_or_else(|| self.focus_at(at));
            return WorldPoint::at(focus, terrain.height_at(focus));
        }
        let focus = self.focus_at(at);
        let z = match self.smooth_z {
            Some(state) => Fixed {
                raw: state
                    .current_q16
                    .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            },
            None => terrain.smooth_camera_height(focus),
        };
        WorldPoint::at(focus, z)
    }

    /// Construct the exact fixed-point `picking::Camera` at `at` over `terrain`.
    pub fn camera(
        &self,
        at: Instant,
        viewport: [u32; 2],
        terrain: &TerrainGrid,
        hero_pos: Option<Vec2>,
    ) -> Result<Camera, PickError> {
        let target = self.focus_point(at, terrain, hero_pos).raw();
        let reach = self.reach();
        let eye = [0, 1, 2].map(|axis| target[axis] - reach[axis]);
        let focal_pixels = ((u64::from(viewport[1]) * self.focal_ratio() + FOCAL_SCALE / 2)
            / FOCAL_SCALE)
            .max(1) as u32;
        Camera::new(
            WorldPoint::from_raw(eye),
            self.yaw,
            self.pitch(),
            viewport,
            focal_pixels,
        )
    }
}
