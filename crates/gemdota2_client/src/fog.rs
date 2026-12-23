//! Authoritative per-team Fog of War R8 visibility grid rasterization backed directly by
//! `dotaoss_core::SightBlock` (exact 64-unit cells, cliff tiers, fog blocker walls, Roshan
//! pits, flying vision, felled trees, and planted trees), shared with the Minimap FoW overlay.
use dotaoss_core::{PitZone, SightBlock, Terrain};
use dotaoss_proto::{Fixed, MapId, Vec2};
use gemdota2_assets::dota_7029_constants::{
    FOW_FADE_IN_RATE, FOW_FADE_OUT_RATE, MINIMAP_FOG_ALPHA,
};
use gemdota2_engine::api::{
    GameTime, SightCircle, SightEvaluator, WorldFrame, collect_perspective_sight,
};
use gemdota2_ui::hud::MinimapFog;
use std::sync::Arc;

/// Resolution of the R8 visibility mask (`256 x 256` = 64 KiB).
pub const FOG_GRID_SIZE: u32 = 256;

const Q16_INV: f32 = 1.0 / 65536.0;
/// Shades between seen and not seen on the minimap, while a cell goes from one to the other.
const MINIMAP_SHADES: u32 = 15;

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

impl CacheKey {
    /// Whether what is seen went from one to the other in the same match, as when somebody moves or
    /// night falls. Anything else is a cut, such as a cheat that lights the whole map.
    fn turns_into(&self, next: &Self) -> bool {
        match (self, next) {
            (
                Self::Team {
                    map_id,
                    bounds_bits,
                    ..
                },
                Self::Team {
                    map_id: next_map,
                    bounds_bits: next_bounds,
                    ..
                },
            ) => (map_id, bounds_bits) == (next_map, next_bounds),
            _ => false,
        }
    }
}

/// The levels a cell goes through from one time of the match to another, in microseconds. Both count
/// from the same start, so that it does not matter how many frames there are in between.
fn levels(rate: i64, [from, to]: [i64; 2]) -> u8 {
    let since_start =
        |micros: i64| (i128::from(micros) * i128::from(rate * 255)).div_euclid(1_000_000);
    (since_start(to) - since_start(from)).clamp(0, 255) as u8
}

/// Retained CPU copy of the fog-of-war R8 mask with input caching and dirty-region diffing. Cells
/// brighten and darken over a quarter of a second of the match, as in the game.
pub struct FogGrid {
    size: u32,
    current: Vec<u8>,
    /// What `current` is turning into.
    target: Vec<u8>,
    /// The time of the match `current` is of, in microseconds.
    shown_at: i64,
    initialized: bool,
    sight: SightEvaluator,
    last_key: Option<CacheKey>,
    /// The fog as the minimap has it, until a cell changes.
    minimap: Option<(MinimapBounds, Arc<MinimapFog>)>,
}

/// The bounds of the map and of the grid the minimap has the fog in.
type MinimapBounds = ([i32; 4], [f32; 4]);

impl FogGrid {
    #[must_use]
    pub fn new(size: u32) -> Self {
        let len = (size as usize).saturating_mul(size as usize);
        Self {
            size,
            current: vec![0; len],
            target: vec![0; len],
            shown_at: 0,
            initialized: false,
            sight: SightEvaluator::new(),
            last_key: None,
            minimap: None,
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

    /// Bring the mask to the time of `frame`, over cooked `fog_bounds` (`[min_x, min_y, width,
    /// height]`), and return the smallest `FogPatch` with every cell that changed. What is seen is
    /// worked out anew only when sight sources, map, or tree state change.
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
        let times = frame.map_or([self.shown_at; 2], |frame| {
            [frame.snapshot_time(), frame.game_time()].map(GameTime::micros)
        });
        self.turn(key, times)
    }

    /// Go on towards what was seen until `snapshot`, and from there to what `key` lets its side see
    /// until `now`, both in microseconds of the match.
    fn turn(&mut self, key: CacheKey, times: [i64; 2]) -> Option<FogPatch> {
        let Changed { from, to } = self.go_on(key, times);
        if from[0] >= to[0] {
            return None;
        }
        self.minimap = None;
        Some(self.patch(from, to))
    }

    fn go_on(&mut self, key: CacheKey, [snapshot, now]: [i64; 2]) -> Changed {
        // Only a broken feed turns the clock back, and there is nothing to fade from by such a clock.
        let went_back = now < self.shown_at;
        let last = self.last_key.take().filter(|_| self.initialized);
        let mut changed = Changed::default();
        if last.as_ref() != Some(&key) {
            // Until the snapshot came what was seen before it was still turning up.
            changed.join(self.fade_to(snapshot));
            self.look(&key);
        }
        let is_cut = went_back || last.is_none_or(|last| last != key && !last.turns_into(&key));
        self.last_key = Some(key);
        if is_cut {
            self.current.copy_from_slice(&self.target);
            self.shown_at = now;
            self.initialized = true;
            return Changed {
                from: [0; 2],
                to: [self.size as usize; 2],
            };
        }
        changed.join(self.fade_to(now));
        changed
    }

    /// Work out what `key` lets its side see.
    fn look(&mut self, key: &CacheKey) {
        match key {
            CacheKey::Clear => self.target.fill(255),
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
                    &mut self.target,
                );
            }
        }
    }

    /// Turn every cell towards its target until `micros`, and tell which ones that changed.
    fn fade_to(&mut self, micros: i64) -> Changed {
        let mut changed = Changed::default();
        let span = [self.shown_at, micros.max(self.shown_at)];
        self.shown_at = span[1];
        let [brighter, darker] =
            [FOW_FADE_IN_RATE, FOW_FADE_OUT_RATE].map(|rate| levels(rate, span));
        if brighter == 0 && darker == 0 {
            return changed;
        }
        let side = (self.size as usize).max(1);
        let rows = self.current.chunks_exact_mut(side);
        for (y, (row, target)) in rows.zip(self.target.chunks_exact(side)).enumerate() {
            if row == target {
                continue;
            }
            let differs = |x: &usize| row[*x] != target[*x];
            let first = (0..side).find(differs).unwrap_or(0);
            let last = (0..side).rfind(differs).unwrap_or(0);
            changed.join(Changed {
                from: [first, y],
                to: [last + 1, y + 1],
            });
            for (cell, &target) in row[first..=last].iter_mut().zip(&target[first..=last]) {
                *cell = if *cell < target {
                    cell.saturating_add(brighter).min(target)
                } else {
                    cell.saturating_sub(darker).max(target)
                };
            }
        }
        changed
    }

    /// The cells from the column and row `from` up to `to`.
    fn patch(&self, from: [usize; 2], to: [usize; 2]) -> FogPatch {
        let side = self.size as usize;
        let rows = (from[1]..to[1]).map(|y| &self.current[y * side + from[0]..y * side + to[0]]);
        FogPatch {
            origin: from.map(|at| at as u32),
            size: [0, 1].map(|axis| (to[axis] - from[axis]) as u32),
            bytes: rows.flatten().copied().collect(),
        }
    }

    /// Whether the viewer sees a place of the ground, whose map `bounds` hold.
    #[must_use]
    pub fn shows(&self, [min_x, min_y, width, height]: [f32; 4], [x, y]: [f32; 2]) -> bool {
        let size = self.size as f32;
        let cell = |at: f32, min: f32, side: f32| ((at - min) / side * size).clamp(0.0, size - 1.0);
        let [column, row] = [cell(x, min_x, width), cell(y, min_y, height)];
        let index = row as usize * self.size as usize + column as usize;
        self.current.get(index).is_none_or(|&seen| seen > 127)
    }

    /// The fog of the world as of the last `update` as the minimap has it, cell by cell, so that
    /// both always agree. For as long as nothing in it changes it is the same one.
    #[must_use]
    pub fn minimap_fog(
        &mut self,
        map_bounds: [i32; 4],
        fog_bounds: [f32; 4],
    ) -> Option<Arc<MinimapFog>> {
        let is_flat = |[width, height]: [f32; 2]| !(width > 0.0 && height > 0.0);
        let is_clear = !matches!(self.last_key, Some(CacheKey::Team { .. }));
        let map_size = [map_bounds[2], map_bounds[3]].map(|side| side as f32);
        let has_none = is_clear || self.size == 0;
        if has_none || is_flat([fog_bounds[2], fog_bounds[3]]) || is_flat(map_size) {
            return None;
        }
        let bounds = (map_bounds, fog_bounds);
        if let Some((made_for, fog)) = &self.minimap
            && *made_for == bounds
        {
            return Some(fog.clone());
        }
        let fog = Arc::new(self.copy_for_minimap(bounds));
        self.minimap = Some((bounds, fog.clone()));
        Some(fog)
    }

    fn copy_for_minimap(&self, (map_bounds, fog_bounds): MinimapBounds) -> MinimapFog {
        let side = self.size as usize;
        let [left, bottom, width, height] = map_bounds.map(|edge| edge as f32);
        // The cell of the world's grid under the middle of each cell of the map's, along an axis.
        let under = |axis: usize, start: f32, step: f32| -> Vec<usize> {
            let cell = |at: usize| {
                let place = start + step * (at as f32 + 0.5) / side as f32;
                let share = (place - fog_bounds[axis]) / fog_bounds[axis + 2];
                (libm::floorf(share * side as f32) as isize).clamp(0, side as isize - 1) as usize
            };
            (0..side).map(cell).collect()
        };
        let columns = under(0, left, width);
        let rows = under(1, bottom + height, -height);
        let dark = |sight: u8| {
            let shade = (u32::from(255 - sight) * MINIMAP_SHADES + 127) / 255;
            (shade * u32::from(MINIMAP_FOG_ALPHA) / MINIMAP_SHADES) as u8
        };
        let cells = rows
            .iter()
            .flat_map(|row| columns.iter().map(move |column| row * side + column));
        let alpha = cells.map(|cell| dark(self.current[cell])).collect();
        MinimapFog::new([side as u16; 2], alpha)
    }
}

/// The columns and rows with cells that changed, up to `to`.
#[derive(Clone, Copy)]
struct Changed {
    from: [usize; 2],
    to: [usize; 2],
}

impl Default for Changed {
    fn default() -> Self {
        Self {
            from: [usize::MAX; 2],
            to: [0; 2],
        }
    }
}

impl Changed {
    fn join(&mut self, other: Self) {
        for axis in [0, 1] {
            self.from[axis] = self.from[axis].min(other.from[axis]);
            self.to[axis] = self.to[axis].max(other.to[axis]);
        }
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

    /// A dark grid of `size` that turns bright from the start of the match on.
    fn dawning(size: u32) -> FogGrid {
        let mut grid = FogGrid::new(size);
        grid.target.fill(255);
        grid
    }

    #[test]
    fn a_cell_turns_bright_or_dark_evenly_over_a_quarter_of_a_second() {
        let mut grid = dawning(1);
        let mut level_at = |micros| {
            grid.fade_to(micros);
            grid.texels()[0]
        };
        assert_eq!(
            [0, 62_500, 125_000, 249_000, 250_000].map(&mut level_at),
            [0, 63, 127, 253, 255]
        );
        grid.target.fill(0);
        let mut level_at = |micros| {
            grid.fade_to(micros);
            grid.texels()[0]
        };
        assert_eq!([375_000, 500_000].map(&mut level_at), [128, 0]);
    }

    #[test]
    fn a_fade_looks_the_same_at_any_frame_rate() {
        let at_a_tenth_of_a_second = |frame_micros: usize| {
            let mut grid = dawning(1);
            for micros in (0..100_000).step_by(frame_micros).chain([100_000]) {
                grid.fade_to(micros);
            }
            grid.texels()[0]
        };
        assert_eq!(
            [100_000, 33_333, 6_944, 500].map(at_a_tenth_of_a_second),
            [102; 4]
        );
    }

    #[test]
    fn nothing_fades_towards_a_time_that_has_passed() {
        let mut grid = dawning(1);
        grid.fade_to(125_000);
        let shown = grid.texels()[0];
        assert_eq!(
            grid.fade_to(50_000).from,
            [usize::MAX; 2],
            "nothing changes"
        );
        assert_eq!(grid.texels(), [shown]);
    }

    /// What a flying unit sees that stands alone at a point of the map.
    fn seen_from(x: i32, y: i32) -> CacheKey {
        let alone = SightCircle {
            pos: Vec2::from_ints(x, y),
            radius: Fixed::from_int(1800),
            flying: true,
            cone: None,
        };
        CacheKey::Team {
            map_id: MapId::DOTA,
            bounds_bits: DOTA_BOUNDS.map(f32::to_bits),
            sources: vec![alone],
            felled: Vec::new(),
            planted: Vec::new(),
        }
    }

    #[test]
    fn the_minimap_keeps_its_fog_until_a_cell_or_its_bounds_change() {
        const MAP: [i32; 4] = [-256, -256, 18944, 18944];
        let mut grid = FogGrid::new(32);
        assert!(grid.minimap_fog(MAP, DOTA_BOUNDS).is_none(), "nothing yet");
        grid.turn(seen_from(4_000, 4_000), [0; 2]);
        let first = grid.minimap_fog(MAP, DOTA_BOUNDS).expect("fog");
        for micros in [0, 16_000, 500_000] {
            let patch = grid.turn(seen_from(4_000, 4_000), [micros; 2]);
            assert_eq!(patch, None, "nothing changes");
            let same = grid.minimap_fog(MAP, DOTA_BOUNDS).expect("fog");
            assert!(Arc::ptr_eq(&first, &same), "made anew at {micros}");
        }

        let mut last = first;
        for micros in [600_000, 700_000] {
            let patch = grid.turn(seen_from(5_000, 4_000), [500_000, micros]);
            assert!(patch.is_some(), "it turns");
            let next = grid.minimap_fog(MAP, DOTA_BOUNDS).expect("fog");
            assert!(last != next, "what was seen before at {micros}");
            last = next;
        }
        let moved = [0, 0, 9216, 9216];
        let other = grid.minimap_fog(moved, DOTA_BOUNDS).expect("fog");
        assert!(last != other, "of other bounds");

        grid.turn(CacheKey::Clear, [700_000; 2]);
        assert!(grid.minimap_fog(moved, DOTA_BOUNDS).is_none(), "all seen");
    }

    #[test]
    fn a_clock_that_goes_back_shows_at_once_what_is_seen_by_then() {
        const SIZE: u32 = 32;
        let alone = |key| {
            let mut grid = FogGrid::new(SIZE);
            grid.turn(key, [0; 2]);
            grid.current
        };
        let [here, there] = [|| seen_from(4_000, 4_000), || seen_from(12_000, 12_000)];
        let mut grid = FogGrid::new(SIZE);
        grid.turn(here(), [5_000_000; 2]);
        let patch = grid.turn(there(), [1_000_000; 2]).expect("another view");
        assert_eq!(patch.size, [SIZE; 2]);
        assert_eq!(grid.texels(), alone(there()));

        // From there on it goes by the clock as it is, and may go back while the fog still turns.
        grid.turn(here(), [1_000_000, 1_100_000]);
        assert!(grid.texels().iter().any(|level| (1..255).contains(level)));
        assert_ne!(grid.texels(), alone(here()));
        grid.turn(here(), [500_000; 2]);
        assert_eq!(grid.texels(), alone(here()));
    }

    #[test]
    fn the_patches_of_a_fade_hold_every_cell_that_changes_and_no_more_around_them() {
        let mut grid = FogGrid::new(8);
        for cell in [2 * 8 + 3, 5 * 8 + 6] {
            grid.target[cell] = 255;
        }
        let mut shown = vec![0; 64];
        for micros in [100_000, 200_000, 300_000] {
            let Changed { from, to } = grid.fade_to(micros);
            let patch = grid.patch(from, to);
            assert_eq!([patch.origin, patch.size], [[3, 2], [4, 4]]);
            for (row, cells) in patch.bytes.chunks(4).enumerate() {
                let start = (2 + row) * 8 + 3;
                shown[start..start + 4].copy_from_slice(cells);
            }
            assert_eq!(shown, grid.texels());
        }
        assert_eq!(shown, grid.target);
    }

    #[test]
    fn what_is_seen_turns_into_what_is_seen_later_on_the_same_map_only() {
        let team = |map_id, felled: &[u32]| CacheKey::Team {
            map_id,
            bounds_bits: DOTA_BOUNDS.map(f32::to_bits),
            sources: Vec::new(),
            felled: felled.to_vec(),
            planted: Vec::new(),
        };
        let before = team(dotaoss_core::DOTA_ID, &[]);
        assert!(before.turns_into(&team(dotaoss_core::DOTA_ID, &[7])));
        assert!(!before.turns_into(&team(MapId(dotaoss_core::DOTA_ID.0 + 1), &[])));
        assert!(!before.turns_into(&CacheKey::Clear));
        assert!(!CacheKey::Clear.turns_into(&before));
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
