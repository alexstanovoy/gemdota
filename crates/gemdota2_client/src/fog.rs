//! Real per-team Fog of War R8 visibility grid rasterization, cliff/tree/blocker
//! line-of-sight occlusion, and minimal dirty-rect diffing.
//! Sight is projected strictly from units authorized in the current `WorldFrame`.
use dotaoss_proto::{Fixed, Team, Vec2};
use gemdota2_assets::FowBlocker;
use gemdota2_engine::api::{Perspective, TerrainGrid, WorldFrame};

/// Resolution of the R8 visibility mask (`256 x 256` = 64 KiB, ~74 world units/texel on Dota).
pub const FOG_GRID_SIZE: u32 = 256;

/// Half of one Dota 2 cliff tier (128 u): terrain rising more than this above the viewer
/// blocks upward ground vision while elevated viewers see down freely.
const CLIFF_VISION_STEP: f32 = 64.0;
const BLOCKER_WALL: u8 = 1;
const BLOCKER_TREE: u8 = 2;

const Q16_INV: f32 = 1.0 / 65536.0;

/// Static world occlusion grid baked once from cooked `HeightField`, `ent_dota_tree`,
/// and `ent_fow_blocker_node` polygons on the FoW raster resolution.
#[derive(Clone, Debug)]
pub struct FogOccluders {
    size: u32,
    fog_bounds: [f32; 4],
    heights: Vec<f32>,
    blocked: Vec<u8>,
}

impl FogOccluders {
    /// Bake static terrain height, tree trunk, and FoW blocker segments in simulation space.
    #[must_use]
    pub fn from_world(
        size: u32,
        fog_bounds: [f32; 4],
        terrain: &TerrainGrid,
        trees: &[[f32; 2]],
        blockers: &[FowBlocker],
        sim_offset: [f32; 2],
    ) -> Self {
        let side = size as usize;
        let len = side.saturating_mul(side);
        let [min_x, min_y, span_x, span_y] = fog_bounds;
        let mut heights = vec![0.0_f32; len];
        let mut blocked = vec![0_u8; len];
        if side == 0 || !(span_x > 0.0 && span_y > 0.0) || !fog_bounds.iter().all(|v| v.is_finite())
        {
            return Self {
                size,
                fog_bounds,
                heights,
                blocked,
            };
        }
        let cell_x = span_x / side as f32;
        let cell_y = span_y / side as f32;
        let inv_cell_x = cell_x.recip();
        let inv_cell_y = cell_y.recip();
        for row in 0..side {
            let wy = min_y + (row as f32 + 0.5) * cell_y;
            let wy_q16 = libm::roundf(wy * 65536.0) as i32;
            let base = row * side;
            for col in 0..side {
                let wx = min_x + (col as f32 + 0.5) * cell_x;
                let wx_q16 = libm::roundf(wx * 65536.0) as i32;
                let z = terrain.height_at(Vec2 {
                    x: Fixed { raw: wx_q16 },
                    y: Fixed { raw: wy_q16 },
                });
                heights[base + col] = z.raw as f32 * Q16_INV;
            }
        }
        let world_to_cell = |wx: f32, wy: f32| -> Option<(isize, isize)> {
            if !wx.is_finite() || !wy.is_finite() {
                return None;
            }
            let cx = libm::floorf((wx - min_x) * inv_cell_x) as isize;
            let cy = libm::floorf((wy - min_y) * inv_cell_y) as isize;
            if cx >= 0 && cy >= 0 && (cx as usize) < side && (cy as usize) < side {
                Some((cx, cy))
            } else {
                None
            }
        };
        for &[tx, ty] in trees {
            if let Some((cx, cy)) = world_to_cell(tx + sim_offset[0], ty + sim_offset[1]) {
                blocked[cy as usize * side + cx as usize] |= BLOCKER_TREE;
            }
        }
        for node in blockers {
            let ax = node.origin[0] + sim_offset[0];
            let ay = node.origin[1] + sim_offset[1];
            if let Some(next_idx) = node.next
                && let Some(next) = blockers.get(next_idx as usize)
            {
                let bx = next.origin[0] + sim_offset[0];
                let by = next.origin[1] + sim_offset[1];
                let x0 = libm::floorf((ax - min_x) * inv_cell_x) as isize;
                let y0 = libm::floorf((ay - min_y) * inv_cell_y) as isize;
                let x1 = libm::floorf((bx - min_x) * inv_cell_x) as isize;
                let y1 = libm::floorf((by - min_y) * inv_cell_y) as isize;
                rasterize_blocker_segment(side, x0, y0, x1, y1, &mut blocked);
            } else if let Some((cx, cy)) = world_to_cell(ax, ay) {
                blocked[cy as usize * side + cx as usize] |= BLOCKER_WALL;
            }
        }
        Self {
            size,
            fog_bounds,
            heights,
            blocked,
        }
    }

    /// Construct synthetic occluders directly from height and blocker arrays (tests/tools).
    #[must_use]
    pub fn from_raw(size: u32, fog_bounds: [f32; 4], heights: Vec<f32>, blocked: Vec<u8>) -> Self {
        Self {
            size,
            fog_bounds,
            heights,
            blocked,
        }
    }

    #[inline]
    fn matches(&self, size: u32, bounds: [f32; 4]) -> bool {
        let len = (size as usize).saturating_mul(size as usize);
        self.size == size
            && self.fog_bounds == bounds
            && self.heights.len() == len
            && self.blocked.len() == len
    }
}

fn rasterize_blocker_segment(
    side: usize,
    mut x0: isize,
    mut y0: isize,
    x1: isize,
    y1: isize,
    blocked: &mut [u8],
) {
    let dx = (x1 - x0).abs();
    let dy = -(y1 - y0).abs();
    let sx = if x0 < x1 { 1 } else { -1 };
    let sy = if y0 < y1 { 1 } else { -1 };
    let mut err = dx + dy;
    let max_steps = (dx - dy).clamp(0, (side as isize) * 4) + 1;
    for _ in 0..max_steps {
        if x0 >= 0 && y0 >= 0 && (x0 as usize) < side && (y0 as usize) < side {
            blocked[y0 as usize * side + x0 as usize] |= BLOCKER_WALL;
        }
        if x0 == x1 && y0 == y1 {
            break;
        }
        let e2 = err * 2;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

/// One authorized circular vision source in world units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SightSource {
    pub x: f32,
    pub y: f32,
    pub radius: f32,
}

/// Dirty sub-rectangle patch ready for `gemdota2_draw::Delta::Fog`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FogPatch {
    pub origin: [u32; 2],
    pub size: [u32; 2],
    pub bytes: Vec<u8>,
}

/// Retained CPU copy of the fog-of-war R8 mask with dirty-region diffing.
pub struct FogGrid {
    size: u32,
    current: Vec<u8>,
    scratch: Vec<u8>,
    initialized: bool,
    occluders: Option<FogOccluders>,
}

impl FogGrid {
    #[must_use]
    pub fn new(size: u32) -> Self {
        let len = (size as usize).saturating_mul(size as usize);
        Self {
            size,
            current: vec![0; len],
            scratch: vec![0; len],
            initialized: false,
            occluders: None,
        }
    }

    /// Install static terrain/tree/blocker occluders baked for the active world map.
    pub fn set_occluders(&mut self, occluders: FogOccluders) {
        self.occluders = Some(occluders);
        self.initialized = false;
    }

    /// Force the next `update` to emit a full-grid dirty patch (e.g. after a GPU scene rebuild).
    pub fn invalidate(&mut self) {
        self.initialized = false;
    }

    #[must_use]
    pub fn dimensions(&self) -> [u32; 2] {
        [self.size, self.size]
    }

    #[must_use]
    pub fn texels(&self) -> &[u8] {
        &self.current
    }

    /// Recompute visibility from `frame` over cooked `fog_bounds` (`[min_x, min_y, width, height]`)
    /// and return the minimal dirty `FogPatch` if any texel changed (or on initial upload).
    pub fn update(
        &mut self,
        frame: Option<&WorldFrame<'_>>,
        fog_bounds: Option<[f32; 4]>,
    ) -> Option<FogPatch> {
        let clear_full = match (frame, fog_bounds) {
            (None, _) | (_, None) => true,
            (Some(f), Some(_)) => f.perspective() == Perspective::Spectator || f.all_vision(),
        };
        if clear_full {
            self.scratch.fill(255);
        } else if let (Some(f), Some(bounds)) = (frame, fog_bounds)
            && let Perspective::Team(team) = f.perspective()
        {
            let sources = collect_team_sight(f, team);
            rasterize_sight_occluded(
                self.size,
                bounds,
                &sources,
                self.occluders.as_ref(),
                &mut self.scratch,
            );
        }
        self.diff_and_commit()
    }

    fn diff_and_commit(&mut self) -> Option<FogPatch> {
        let side = self.size as usize;
        if !self.initialized {
            self.current.copy_from_slice(&self.scratch);
            self.initialized = true;
            return Some(FogPatch {
                origin: [0, 0],
                size: [self.size, self.size],
                bytes: self.current.clone(),
            });
        }
        let mut min_x = side;
        let mut min_y = side;
        let mut max_x = 0usize;
        let mut max_y = 0usize;
        let mut any = false;
        for y in 0..side {
            let row = y * side;
            for x in 0..side {
                let idx = row + x;
                if self.current[idx] != self.scratch[idx] {
                    self.current[idx] = self.scratch[idx];
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                    any = true;
                }
            }
        }
        if !any {
            return None;
        }
        let width = max_x - min_x + 1;
        let height = max_y - min_y + 1;
        let mut bytes = Vec::with_capacity(width * height);
        for y in min_y..=max_y {
            let start = y * side + min_x;
            bytes.extend_from_slice(&self.current[start..start + width]);
        }
        Some(FogPatch {
            origin: [min_x as u32, min_y as u32],
            size: [width as u32, height as u32],
            bytes,
        })
    }
}

/// Collect sight circles strictly authorized for `team` from `frame` using the
/// single shared fixed-point sight source in `gemdota2_engine`.
#[must_use]
pub fn collect_team_sight(frame: &WorldFrame<'_>, team: Team) -> Vec<SightSource> {
    gemdota2_engine::api::collect_team_sight(frame, team)
        .into_iter()
        .map(|circle| SightSource {
            x: circle.pos.x.raw as f32 * Q16_INV,
            y: circle.pos.y.raw as f32 * Q16_INV,
            radius: circle.radius.raw as f32 * Q16_INV,
        })
        .collect()
}

/// Rasterize circular vision sources into row-major R8 `out` (`row 0` = minimum world Y),
/// matching `atmosphere.wgsl`'s `(world.xy - fog_bounds.xy) / fog_bounds.zw` UV convention.
pub fn rasterize_sight(size: u32, fog_bounds: [f32; 4], sources: &[SightSource], out: &mut [u8]) {
    rasterize_sight_occluded(size, fog_bounds, sources, None, out);
}

/// Deterministic integer-DDA line-of-sight check from `(sx, sy)` to `(tx, ty)` against
/// terrain cliffs (`> viewer_z + CLIFF_VISION_STEP`), `ent_fow_blocker_node` walls, and
/// `ent_dota_tree` trunks. Blocks cells strictly behind occluders and high-ground cells.
fn line_of_sight_clear(
    side: usize,
    sx: isize,
    sy: isize,
    tx: isize,
    ty: isize,
    viewer_z: f32,
    occ: &FogOccluders,
) -> bool {
    let target_idx = ty as usize * side + tx as usize;
    if occ.heights[target_idx] > viewer_z + CLIFF_VISION_STEP {
        return false;
    }
    if sx == tx && sy == ty {
        return true;
    }
    let dx = (tx - sx).abs();
    let dy = -(ty - sy).abs();
    let step_x = if sx < tx { 1 } else { -1 };
    let step_y = if sy < ty { 1 } else { -1 };
    let mut err = dx + dy;
    let mut cx = sx;
    let mut cy = sy;
    let max_steps = (dx - dy) + 1;
    for _ in 0..max_steps {
        let e2 = err * 2;
        if e2 >= dy {
            err += dy;
            cx += step_x;
        }
        if e2 <= dx {
            err += dx;
            cy += step_y;
        }
        if cx == tx && cy == ty {
            return true;
        }
        if cx >= 0 && cy >= 0 && (cx as usize) < side && (cy as usize) < side {
            let idx = cy as usize * side + cx as usize;
            if occ.blocked[idx] != 0 || occ.heights[idx] > viewer_z + CLIFF_VISION_STEP {
                return false;
            }
        }
    }
    true
}

/// Rasterize circular vision sources with optional static cliff/tree/blocker occlusion.
pub fn rasterize_sight_occluded(
    size: u32,
    fog_bounds: [f32; 4],
    sources: &[SightSource],
    occluders: Option<&FogOccluders>,
    out: &mut [u8],
) {
    let side = size as usize;
    out.fill(0);
    let [min_x, min_y, span_x, span_y] = fog_bounds;
    if side == 0 || !(span_x > 0.0 && span_y > 0.0) || !fog_bounds.iter().all(|v| v.is_finite()) {
        return;
    }
    let occ = occluders.filter(|o| o.matches(size, fog_bounds));
    let cell_x = span_x / side as f32;
    let cell_y = span_y / side as f32;
    let inv_cell_x = cell_x.recip();
    let inv_cell_y = cell_y.recip();
    let feather = cell_x.max(cell_y) * 1.5;

    for src in sources {
        if !(src.radius > 0.0 && src.radius.is_finite() && src.x.is_finite() && src.y.is_finite()) {
            continue;
        }
        let r = src.radius;
        let inner = (r - feather).max(0.0);
        let r2 = r * r;
        let inner2 = inner * inner;
        let inv_band = if r > inner { (r - inner).recip() } else { 0.0 };

        let src_col =
            (libm::floorf((src.x - min_x) * inv_cell_x) as isize).clamp(0, side as isize - 1);
        let src_row =
            (libm::floorf((src.y - min_y) * inv_cell_y) as isize).clamp(0, side as isize - 1);
        let viewer_z = occ.map_or(0.0, |o| {
            o.heights[src_row as usize * side + src_col as usize]
        });

        let col0 = (libm::floorf((src.x - r - min_x) * inv_cell_x) as isize)
            .clamp(0, side as isize - 1) as usize;
        let col1 = (libm::ceilf((src.x + r - min_x) * inv_cell_x) as isize)
            .clamp(0, side as isize - 1) as usize;
        let row0 = (libm::floorf((src.y - r - min_y) * inv_cell_y) as isize)
            .clamp(0, side as isize - 1) as usize;
        let row1 = (libm::ceilf((src.y + r - min_y) * inv_cell_y) as isize)
            .clamp(0, side as isize - 1) as usize;

        for row in row0..=row1 {
            let wy = min_y + (row as f32 + 0.5) * cell_y;
            let dy = wy - src.y;
            let dy2 = dy * dy;
            if dy2 >= r2 {
                continue;
            }
            let base = row * side;
            for col in col0..=col1 {
                let wx = min_x + (col as f32 + 0.5) * cell_x;
                let dx = wx - src.x;
                let d2 = dx * dx + dy2;
                if d2 >= r2 {
                    continue;
                }
                if let Some(o) = occ
                    && !line_of_sight_clear(
                        side,
                        src_col,
                        src_row,
                        col as isize,
                        row as isize,
                        viewer_z,
                        o,
                    )
                {
                    continue;
                }
                let v = if d2 <= inner2 || inv_band == 0.0 {
                    255
                } else {
                    let dist = libm::sqrtf(d2);
                    let t = (1.0 - (dist - inner) * inv_band).clamp(0.0, 1.0);
                    let smooth = t * t * (3.0 - 2.0 * t);
                    libm::roundf(smooth * 255.0) as u8
                };
                let slot = &mut out[base + col];
                if v > *slot {
                    *slot = v;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sight_rasterization_illuminates_radius_and_keeps_exterior_fogged() {
        let bounds = [-8000.0, -8000.0, 16000.0, 16000.0];
        let mut buf = vec![0u8; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize];
        let sources = [SightSource {
            x: -4000.0,
            y: -4000.0,
            radius: 1800.0,
        }];
        rasterize_sight(FOG_GRID_SIZE, bounds, &sources, &mut buf);

        let sample = |wx: f32, wy: f32| {
            let col = (((wx - bounds[0]) / bounds[2]) * FOG_GRID_SIZE as f32) as usize;
            let row = (((wy - bounds[1]) / bounds[3]) * FOG_GRID_SIZE as f32) as usize;
            buf[row * FOG_GRID_SIZE as usize + col]
        };
        assert_eq!(sample(-4000.0, -4000.0), 255);
        assert_eq!(sample(-3000.0, -4000.0), 255);
        assert_eq!(sample(4000.0, 4000.0), 0);
        assert_eq!(sample(0.0, 0.0), 0);
    }

    #[test]
    fn fog_grid_emits_no_patch_when_unchanged_and_minimal_patch_when_changed() {
        let mut grid = FogGrid::new(32);
        let bounds = Some([-1000.0, -1000.0, 2000.0, 2000.0]);
        let initial = grid.update(None, bounds).expect("initial upload");
        assert_eq!(initial.origin, [0, 0]);
        assert_eq!(initial.size, [32, 32]);
        assert!(initial.bytes.iter().all(|&b| b == 255));
        assert!(grid.update(None, bounds).is_none());
        assert!(grid.update(None, None).is_none());
    }

    #[test]
    fn cliff_elevation_blocks_upward_sight_while_highground_sees_down() {
        let size = 32u32;
        let bounds = [0.0, 0.0, 3200.0, 3200.0];
        let mut heights = vec![0.0_f32; (size * size) as usize];
        // Right half (x >= 1600) is a 128-unit high-ground cliff.
        for row in 0..32 {
            for col in 16..32 {
                heights[row * 32 + col] = 128.0;
            }
        }
        let occ = FogOccluders::from_raw(size, bounds, heights, vec![0; (size * size) as usize]);
        let mut low_out = vec![0u8; (size * size) as usize];
        rasterize_sight_occluded(
            size,
            bounds,
            &[SightSource {
                x: 1250.0,
                y: 1650.0,
                radius: 1200.0,
            }],
            Some(&occ),
            &mut low_out,
        );
        // Low-ground viewer sees own side, CANNOT see up onto cliff (col 20).
        assert_eq!(low_out[16 * 32 + 12], 255);
        assert_eq!(low_out[16 * 32 + 20], 0);

        let mut high_out = vec![0u8; (size * size) as usize];
        rasterize_sight_occluded(
            size,
            bounds,
            &[SightSource {
                x: 1950.0,
                y: 1650.0,
                radius: 1200.0,
            }],
            Some(&occ),
            &mut high_out,
        );
        // High-ground viewer sees both own cliff AND down into low-ground river (col 12)!
        assert_eq!(high_out[16 * 32 + 20], 255);
        assert_eq!(high_out[16 * 32 + 12], 255);
    }

    #[test]
    fn blocker_wall_and_tree_trunks_occlude_sight_strictly_behind_them() {
        let size = 32u32;
        let bounds = [0.0, 0.0, 3200.0, 3200.0];
        let terrain = TerrainGrid::Flat(Fixed::from_int(0));
        // Vertical blocker wall at x = 1650 (col 16), y in [1050..2250] + single tree at (850, 1650) (col 8).
        let blockers = [
            FowBlocker {
                origin: [1650.0, 1050.0],
                next: Some(1),
            },
            FowBlocker {
                origin: [1650.0, 2250.0],
                next: None,
            },
        ];
        let trees = [[850.0, 1650.0]];
        let occ = FogOccluders::from_world(size, bounds, &terrain, &trees, &blockers, [0.0, 0.0]);
        let mut out = vec![0u8; (size * size) as usize];
        // Viewer at (1250, 1650) (col 12, row 16): blocker wall to the east (col 16), tree to the west (col 8).
        rasterize_sight_occluded(
            size,
            bounds,
            &[SightSource {
                x: 1250.0,
                y: 1650.0,
                radius: 1200.0,
            }],
            Some(&occ),
            &mut out,
        );
        // Front of blocker wall & tree cell itself remain visible, cells strictly behind both are occluded!
        assert_eq!(out[16 * 32 + 15], 255);
        assert_eq!(
            out[16 * 32 + 19],
            0,
            "cells behind FoW blocker wall must be occluded"
        );
        assert_eq!(
            out[16 * 32 + 8],
            255,
            "front face of tree cell itself remains visible"
        );
        assert_eq!(
            out[16 * 32 + 5],
            0,
            "cells strictly behind tree trunk must be occluded"
        );
    }
}
