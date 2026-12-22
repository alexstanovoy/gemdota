//! Authoritative per-team Fog of War R8 visibility grid rasterization backed directly by
//! `dotaoss_core::SightBlock` (exact 64-unit cells, cliff tiers, fog blocker walls, Roshan
//! pits, flying vision, felled trees, and planted trees), shared with the Minimap FoW overlay.
use dotaoss_core::{PitZone, SightBlock, Terrain};
use dotaoss_proto::{Fixed, MapId, Vec2};
use gemdota2_engine::api::{SightCircle, SightEvaluator, WorldFrame, collect_perspective_sight};
use gemdota2_ui::hud::MinimapFog;

/// Resolution of the R8 visibility mask (`256 x 256` = 64 KiB).
pub const FOG_GRID_SIZE: u32 = 256;

const Q16_INV: f32 = 1.0 / 65536.0;
const MINIMAP_FOG_GRID: u8 = 16;

/// Dirty sub-rectangle patch ready for `gemdota2_draw::Delta::Fog`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FogPatch {
    pub origin: [u32; 2],
    pub size: [u32; 2],
    pub bytes: Vec<u8>,
}

#[derive(Clone, PartialEq, Eq)]
enum CacheKey {
    Clear,
    Team {
        map_id: MapId,
        bounds_bits: [u32; 4],
        sources: Vec<SightCircle>,
        felled: Vec<u32>,
        planted: Vec<Vec2>,
    },
}

/// Retained CPU copy of the fog-of-war R8 mask with input caching and dirty-region diffing.
pub struct FogGrid {
    size: u32,
    current: Vec<u8>,
    scratch: Vec<u8>,
    initialized: bool,
    sight: SightEvaluator,
    last_key: Option<CacheKey>,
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
            sight: SightEvaluator::new(),
            last_key: None,
        }
    }

    /// Force the next `update` to emit a full-grid dirty patch (e.g. after a GPU scene rebuild).
    pub fn invalidate(&mut self) {
        self.initialized = false;
        self.last_key = None;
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
    /// only when sight sources, map, or tree state change, returning the minimal dirty `FogPatch`.
    pub fn update(
        &mut self,
        frame: Option<&WorldFrame<'_>>,
        fog_bounds: Option<[f32; 4]>,
    ) -> Option<FogPatch> {
        let key = match (frame, fog_bounds) {
            (Some(f), Some(bounds)) if !f.all_vision() => CacheKey::Team {
                map_id: f.map_id(),
                bounds_bits: bounds.map(f32::to_bits),
                sources: collect_perspective_sight(f, f.perspective()),
                felled: f.felled_trees().to_vec(),
                planted: f.planted_trees().to_vec(),
            },
            _ => CacheKey::Clear,
        };
        if self.initialized && self.last_key.as_ref() == Some(&key) {
            return None;
        }
        match &key {
            CacheKey::Clear => self.scratch.fill(255),
            CacheKey::Team {
                map_id,
                bounds_bits,
                sources,
                felled,
                planted,
            } => {
                let bounds = bounds_bits.map(f32::from_bits);
                let (terrain, pits, forest) = self.sight.sync(*map_id, felled, planted);
                rasterize_sight_block(
                    self.size,
                    bounds,
                    sources,
                    terrain,
                    pits,
                    forest,
                    &mut self.scratch,
                );
            }
        }
        self.last_key = Some(key);
        self.diff_and_commit()
    }

    /// Downsample the current 3D Fog-of-War mask into the `16x16` Minimap FoW overlay so the
    /// minimap and 3D world never disagree on cliffs, trees, blockers, pits, or flying vision.
    #[must_use]
    pub fn minimap_fog(
        &self,
        frame: Option<&WorldFrame<'_>>,
        map_bounds: [i32; 4],
        fog_bounds: [f32; 4],
    ) -> Option<MinimapFog> {
        let frame = frame?;
        if frame.all_vision() {
            return None;
        }
        let side = self.size as usize;
        let [fx, fy, fw, fh] = fog_bounds;
        if side == 0 || !(fw > 0.0 && fh > 0.0) || !fog_bounds.iter().all(|v| v.is_finite()) {
            return None;
        }
        let [mx, my, mw, mh] = map_bounds;
        if mw <= 0 || mh <= 0 {
            return None;
        }
        let grid = usize::from(MINIMAP_FOG_GRID);
        let mut alpha = vec![135u8; grid * grid];
        let inv_fw = fw.recip();
        let inv_fh = fh.recip();
        for row in 0..grid {
            let wy = my as f32 + mh as f32 * (1.0 - (row as f32 + 0.5) / grid as f32);
            let fy_norm = (wy - fy) * inv_fh;
            let ty =
                (libm::floorf(fy_norm * side as f32) as isize).clamp(0, side as isize - 1) as usize;
            for col in 0..grid {
                let wx = mx as f32 + mw as f32 * ((col as f32 + 0.5) / grid as f32);
                let fx_norm = (wx - fx) * inv_fw;
                let tx = (libm::floorf(fx_norm * side as f32) as isize).clamp(0, side as isize - 1)
                    as usize;
                if self.current[ty * side + tx] >= 128 {
                    alpha[row * grid + col] = 0;
                }
            }
        }
        Some(MinimapFog {
            cols: MINIMAP_FOG_GRID,
            rows: MINIMAP_FOG_GRID,
            alpha,
        })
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

/// Rasterize authorized `SightCircle`s into row-major R8 `out` (`row 0` = minimum world Y)
/// using `dotaoss_core::SightBlock::spot_clear` for exact simulation parity.
pub fn rasterize_sight_block(
    size: u32,
    fog_bounds: [f32; 4],
    sources: &[SightCircle],
    terrain: &Terrain,
    pits: &[PitZone],
    forest: &SightBlock,
    out: &mut [u8],
) {
    let side = size as usize;
    out.fill(0);
    let [min_x, min_y, span_x, span_y] = fog_bounds;
    if side == 0 || !(span_x > 0.0 && span_y > 0.0) || !fog_bounds.iter().all(|v| v.is_finite()) {
        return;
    }
    let cell_x = span_x / side as f32;
    let cell_y = span_y / side as f32;
    let inv_cell_x = cell_x.recip();
    let inv_cell_y = cell_y.recip();
    let feather = cell_x.max(cell_y) * 1.5;

    for src in sources {
        let r = src.radius.raw as f32 * Q16_INV;
        if !(r > 0.0 && r.is_finite()) {
            continue;
        }
        let sx = src.pos.x.raw as f32 * Q16_INV;
        let sy = src.pos.y.raw as f32 * Q16_INV;
        let viewer_tier = terrain.tier(src.pos);
        let inner = (r - feather).max(0.0);
        let r2 = r * r;
        let inner2 = inner * inner;
        let inv_band = if r > inner { (r - inner).recip() } else { 0.0 };

        let col0 = (libm::floorf((sx - r - min_x) * inv_cell_x) as isize)
            .clamp(0, side as isize - 1) as usize;
        let col1 = (libm::ceilf((sx + r - min_x) * inv_cell_x) as isize).clamp(0, side as isize - 1)
            as usize;
        let row0 = (libm::floorf((sy - r - min_y) * inv_cell_y) as isize)
            .clamp(0, side as isize - 1) as usize;
        let row1 = (libm::ceilf((sy + r - min_y) * inv_cell_y) as isize).clamp(0, side as isize - 1)
            as usize;

        for row in row0..=row1 {
            let wy = min_y + (row as f32 + 0.5) * cell_y;
            let dy = wy - sy;
            let dy2 = dy * dy;
            if dy2 >= r2 {
                continue;
            }
            let wy_fixed = Fixed {
                raw: libm::roundf(wy * 65536.0) as i32,
            };
            let base = row * side;
            for col in col0..=col1 {
                // Nothing lights a cell further than fully, so spare it the line of sight.
                if out[base + col] == u8::MAX {
                    continue;
                }
                let wx = min_x + (col as f32 + 0.5) * cell_x;
                let dx = wx - sx;
                let d2 = dx * dx + dy2;
                if d2 >= r2 {
                    continue;
                }
                let at = Vec2 {
                    x: Fixed {
                        raw: libm::roundf(wx * 65536.0) as i32,
                    },
                    y: wy_fixed,
                };
                if !dotaoss_core::SightCone::permits(src.cone, src.pos, at) {
                    continue;
                }
                let target_tier = terrain.tier(at);
                if !forest.spot_clear(src.pos, viewer_tier, src.flying, at, target_tier, pits) {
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
    use dotaoss_core::{map_of, terrain_of};

    const DOTA_BOUNDS: [f32; 4] = [-256.0, -256.0, 18944.0, 18944.0];

    fn sample_world(buf: &[u8], size: u32, bounds: [f32; 4], at: Vec2) -> u8 {
        let wx = at.x.raw as f32 * Q16_INV;
        let wy = at.y.raw as f32 * Q16_INV;
        let col =
            (((wx - bounds[0]) / bounds[2]) * size as f32).clamp(0.0, (size - 1) as f32) as usize;
        let row =
            (((wy - bounds[1]) / bounds[3]) * size as f32).clamp(0.0, (size - 1) as f32) as usize;
        buf[row * size as usize + col]
    }

    #[test]
    fn units_standing_together_light_every_cell_as_well_as_the_best_of_them_alone() {
        let mut eval = SightEvaluator::new();
        let (terrain, pits, forest) = eval.sync(MapId::DOTA, &[], &[]);
        let light = |sources: &[SightCircle]| {
            let mut lit = vec![0_u8; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize];
            rasterize_sight_block(
                FOG_GRID_SIZE,
                DOTA_BOUNDS,
                sources,
                terrain,
                pits,
                forest,
                &mut lit,
            );
            lit
        };
        let unit = |x, y, radius, flying| SightCircle {
            pos: Vec2::from_ints(x, y),
            radius: Fixed::from_int(radius),
            flying,
            cone: None,
        };
        let units = [
            unit(9216, 9216, 1800, false),
            unit(9500, 9100, 800, false),
            unit(9000, 9400, 1800, true),
            unit(10400, 9216, 1400, false),
        ];
        let mut best = light(&units[..1]);
        for alone in &units[1..] {
            for (best, lit) in best.iter_mut().zip(light(std::slice::from_ref(alone))) {
                *best = lit.max(*best);
            }
        }
        assert!(best.iter().any(|lit| (1..u8::MAX).contains(lit)));
        assert!(light(&units) == best, "a unit changed what another lights");
        let reversed: Vec<_> = units.iter().rev().copied().collect();
        assert!(light(&reversed) == best, "the order of the units matters");
    }

    #[test]
    fn flying_vision_sees_over_dota_cliffs_and_trees_while_ground_vision_is_blocked() {
        let mut eval = SightEvaluator::new();
        let (terrain, pits, forest) = eval.sync(MapId::DOTA, &[], &[]);
        // Find a real river-to-high-ground mid step on the Dota map (low tier next to higher tier).
        let low = Vec2::from_ints(9216, 9216);
        let low_tier = terrain.tier(low);
        let high = (1..20)
            .map(|k| Vec2::from_ints(9216 - k * 64, 9216 - k * 64))
            .find(|&p| terrain.tier(p) > low_tier)
            .expect("mid river to Radiant high-ground step");

        let mut ground_buf = vec![0u8; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize];
        rasterize_sight_block(
            FOG_GRID_SIZE,
            DOTA_BOUNDS,
            &[SightCircle {
                pos: low,
                radius: Fixed::from_int(1400),
                flying: false,
                cone: None,
            }],
            terrain,
            pits,
            forest,
            &mut ground_buf,
        );
        assert_eq!(
            sample_world(&ground_buf, FOG_GRID_SIZE, DOTA_BOUNDS, low),
            255
        );
        assert_eq!(
            sample_world(&ground_buf, FOG_GRID_SIZE, DOTA_BOUNDS, high),
            0,
            "ground vision must not see uphill onto higher cliff tier"
        );

        let mut flying_buf = vec![0u8; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize];
        rasterize_sight_block(
            FOG_GRID_SIZE,
            DOTA_BOUNDS,
            &[SightCircle {
                pos: low,
                radius: Fixed::from_int(1400),
                flying: true,
                cone: None,
            }],
            terrain,
            pits,
            forest,
            &mut flying_buf,
        );
        assert_eq!(
            sample_world(&flying_buf, FOG_GRID_SIZE, DOTA_BOUNDS, high),
            255,
            "flying vision must see over cliffs and trees"
        );
    }

    #[test]
    fn felling_and_planting_trees_dynamically_opens_and_blocks_sight() {
        let map = map_of(MapId::DOTA);
        let terrain = terrain_of(map);
        let trees = terrain.tree_positions();
        // Find an isolated rooted tree on flat ground where a viewer on one side has
        // an unblocked line to the far side ONLY when that tree is felled.
        let mut eval = SightEvaluator::new();
        let (_, pits, initial_forest) = eval.sync(MapId::DOTA, &[], &[]);
        let (tree_idx, viewer, behind) = trees
            .iter()
            .enumerate()
            .find_map(|(idx, &tree)| {
                let tier = terrain.tier(tree);
                let v = Vec2::from_ints(tree.x.to_int() - 256, tree.y.to_int());
                let b = Vec2::from_ints(tree.x.to_int() + 256, tree.y.to_int());
                if terrain.tier(v) != tier || terrain.tier(b) != tier {
                    return None;
                }
                if initial_forest.spot_clear(v, tier, false, b, tier, pits) {
                    return None;
                }
                // Confirm felling just this tree opens the sight line.
                let mut probe = SightEvaluator::new();
                let (t2, p2, f2) = probe.sync(MapId::DOTA, &[idx as u32], &[]);
                f2.spot_clear(v, t2.tier(v), false, b, t2.tier(b), p2)
                    .then_some((idx as u32, v, b))
            })
            .expect("isolated Dota tree on flat ground");

        let src = [SightCircle {
            pos: viewer,
            radius: Fixed::from_int(1000),
            flying: false,
            cone: None,
        }];
        let mut standing_buf = vec![0u8; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize];
        let (t, p, f_stand) = eval.sync(MapId::DOTA, &[], &[]);
        rasterize_sight_block(
            FOG_GRID_SIZE,
            DOTA_BOUNDS,
            &src,
            t,
            p,
            f_stand,
            &mut standing_buf,
        );
        assert_eq!(
            sample_world(&standing_buf, FOG_GRID_SIZE, DOTA_BOUNDS, behind),
            0,
            "standing tree must block ground sight behind it"
        );

        let mut felled_buf = vec![0u8; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize];
        let (t, p, f_felled) = eval.sync(MapId::DOTA, &[tree_idx], &[]);
        rasterize_sight_block(
            FOG_GRID_SIZE,
            DOTA_BOUNDS,
            &src,
            t,
            p,
            f_felled,
            &mut felled_buf,
        );
        assert_eq!(
            sample_world(&felled_buf, FOG_GRID_SIZE, DOTA_BOUNDS, behind),
            255,
            "felling the tree via WorldView::felled_trees must immediately open sight"
        );

        let mut replanted_buf = vec![0u8; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize];
        let (t, p, f_planted) = eval.sync(MapId::DOTA, &[tree_idx], &[trees[tree_idx as usize]]);
        rasterize_sight_block(
            FOG_GRID_SIZE,
            DOTA_BOUNDS,
            &src,
            t,
            p,
            f_planted,
            &mut replanted_buf,
        );
        assert_eq!(
            sample_world(&replanted_buf, FOG_GRID_SIZE, DOTA_BOUNDS, behind),
            0,
            "planting a tree at the same cell via WorldView::planted_trees must block sight again"
        );
    }

    #[test]
    fn fog_grid_emits_no_patch_when_unchanged_and_reuses_cache() {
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
    fn sight_cone_restricts_only_own_viewer_arc_while_preserving_allied_team_vision() {
        use dotaoss_core::SightCone;
        use dotaoss_proto::Angle;

        let mut eval = SightEvaluator::new();
        let (terrain, pits, forest) = eval.sync(MapId::DOTA, &[], &[]);
        // Flat mid-river origin with clear ground in all four cardinal directions.
        let sniper_pos = Vec2::from_ints(9216, 9216);
        let front = Vec2::from_ints(9600, 9216);
        // +55° off East (inside the 140° / ±70° forward cone).
        let edge_inside = Vec2::from_ints(9445, 9543);
        // +90° off East (outside the ±70° half-angle).
        let side_outside = Vec2::from_ints(9216, 9600);
        // Directly behind (-180°).
        let behind = Vec2::from_ints(8800, 9216);
        let cone = dotaoss_core::EFFECTS
            .iter()
            .find_map(|def| SightCone::from_effects(Angle::from_brads(0), [def.id].into_iter()))
            .expect("dotaoss_core must expose a directional SightCone effect");

        let sniper_only = [SightCircle {
            pos: sniper_pos,
            radius: Fixed::from_int(1600),
            flying: true,
            cone: Some(cone),
        }];
        let mut alone_buf = vec![0u8; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize];
        rasterize_sight_block(
            FOG_GRID_SIZE,
            DOTA_BOUNDS,
            &sniper_only,
            terrain,
            pits,
            forest,
            &mut alone_buf,
        );
        assert_eq!(
            sample_world(&alone_buf, FOG_GRID_SIZE, DOTA_BOUNDS, sniper_pos),
            255,
            "viewer's own tile must stay revealed"
        );
        assert_eq!(
            sample_world(&alone_buf, FOG_GRID_SIZE, DOTA_BOUNDS, front),
            255,
            "target directly ahead inside 140-degree cone must be revealed"
        );
        assert_eq!(
            sample_world(&alone_buf, FOG_GRID_SIZE, DOTA_BOUNDS, edge_inside),
            255,
            "target at +55 deg inside 140-degree cone must be revealed"
        );
        assert_eq!(
            sample_world(&alone_buf, FOG_GRID_SIZE, DOTA_BOUNDS, side_outside),
            0,
            "target at +90 deg outside 140-degree cone must be darkened in FoW"
        );
        assert_eq!(
            sample_world(&alone_buf, FOG_GRID_SIZE, DOTA_BOUNDS, behind),
            0,
            "target behind viewer must be darkened in FoW when alone"
        );

        // Shared team vision invariant: adding an allied viewer behind Sniper must reveal behind
        // Sniper without blacking out teammates or clipping Sniper's forward cone.
        let with_ally = [
            sniper_only[0],
            SightCircle {
                pos: Vec2::from_ints(8600, 9216),
                radius: Fixed::from_int(700),
                flying: true,
                cone: None,
            },
        ];
        let mut ally_buf = vec![0u8; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize];
        rasterize_sight_block(
            FOG_GRID_SIZE,
            DOTA_BOUNDS,
            &with_ally,
            terrain,
            pits,
            forest,
            &mut ally_buf,
        );
        assert_eq!(
            sample_world(&ally_buf, FOG_GRID_SIZE, DOTA_BOUNDS, front),
            255,
            "forward cone target stays revealed with ally behind"
        );
        assert_eq!(
            sample_world(&ally_buf, FOG_GRID_SIZE, DOTA_BOUNDS, behind),
            255,
            "ally behind Sniper must reveal behind him under shared team vision"
        );
        assert_eq!(
            sample_world(&ally_buf, FOG_GRID_SIZE, DOTA_BOUNDS, side_outside),
            0,
            "region outside both Sniper's cone and ally's vision stays fogged"
        );
    }
}
