//! Authoritative per-team Fog of War R8 visibility grid rasterization backed directly by
//! `dotaoss_core::SightBlock` (exact 64-unit cells, cliff tiers, fog blocker walls, Roshan
//! pits, flying vision, felled trees, and planted trees), shared with the Minimap FoW overlay.
use dotaoss_core::{PitZone, SightBlock, Terrain};
use dotaoss_proto::{Fixed, MapId, Vec2};
use gemdota2_assets::dota_7029_constants::{FOW_FADE_IN_RATE, FOW_FADE_OUT_RATE, MINIMAP_FOG};
use gemdota2_assets::world::linear_to_srgb_u8;
use gemdota2_draw::{FilmPicture, ResidencyKey};
use gemdota2_engine::api::{
    GameTime, SightCircle, SightEvaluator, WorldFrame, collect_perspective_sight,
};
use gemdota2_ui::hud::MinimapFog;
use std::sync::Arc;

/// Resolution of the R8 visibility mask (`256 x 256` = 64 KiB).
pub const FOG_GRID_SIZE: u32 = 256;

const Q16_INV: f32 = 1.0 / 65536.0;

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
    seen: Layer,
    /// What is seen and what is around that. See `RIM`.
    around: Layer,
    /// How the ground is lit by both, with soft edges.
    soft: Vec<u8>,
    softener: Softener,
    /// The time of the match the layers are of, in microseconds.
    shown_at: i64,
    initialized: bool,
    sight: SightEvaluator,
    last_key: Option<CacheKey>,
    /// The fog as the minimap has it, until a cell changes.
    minimap: Option<(MinimapBounds, Arc<MinimapFog>, FilmPicture)>,
    /// Reusable scratch buffers for separable minimap FoW smoothing.
    minimap_a: Vec<f32>,
    minimap_b: Vec<f32>,
}

/// The bounds of the map and of the grid the minimap has the fog in.
type MinimapBounds = ([i32; 4], [f32; 4]);

impl FogGrid {
    #[must_use]
    pub fn new(size: u32) -> Self {
        let len = (size as usize).saturating_mul(size as usize);
        Self {
            size,
            seen: Layer::new(len),
            around: Layer::new(len),
            soft: vec![0; len],
            softener: Softener::new(GAME_CELL),
            shown_at: 0,
            initialized: false,
            sight: SightEvaluator::new(),
            last_key: None,
            minimap: None,
            minimap_a: Vec::new(),
            minimap_b: Vec::new(),
        }
    }

    /// Force the next `update` to emit a full-grid dirty patch (e.g. after a GPU scene rebuild).
    pub fn invalidate(&mut self) {
        self.initialized = false;
        self.last_key = None;
        self.minimap = None;
    }

    #[must_use]
    pub fn dimensions(&self) -> [u32; 2] {
        [self.size, self.size]
    }

    /// How much of each cell is seen, for the ground to be lit by.
    #[must_use]
    pub fn texels(&self) -> &[u8] {
        &self.soft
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
                planted: f.planted_trees().iter().map(|t| t.pos).collect(),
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
        let width = match &key {
            CacheKey::Clear => None,
            CacheKey::Team { bounds_bits, .. } => Some(f32::from_bits(bounds_bits[2])),
        };
        let changed = self.go_on(key, times);
        if changed.is_empty() {
            return None;
        }
        self.minimap = None;
        if let Some(width) = width {
            self.softener.fit(width / self.size as f32);
        }
        let side = self.size as usize;
        let [seen, around] = [&self.seen.current, &self.around.current];
        let light = |cell: usize| {
            let [seen, around] = [seen[cell], around[cell]].map(|level| f32::from(level) / 255.0);
            around * RIM_LIGHT + seen * (1.0 - RIM_LIGHT)
        };
        let changed = self.softener.soften(light, &mut self.soft, side, changed);
        Some(self.patch(changed))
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
            self.seen.cut();
            self.around.cut();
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
            CacheKey::Clear => {
                self.seen.target.fill(255);
                self.around.target.fill(255);
            }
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
                    [&mut self.seen.target, &mut self.around.target],
                );
            }
        }
    }

    /// Turn every cell towards its target until `micros`, and tell which ones that changed.
    fn fade_to(&mut self, micros: i64) -> Changed {
        let span = [self.shown_at, micros.max(self.shown_at)];
        self.shown_at = span[1];
        let speeds = [FOW_FADE_IN_RATE, FOW_FADE_OUT_RATE].map(|rate| levels(rate, span));
        let side = (self.size as usize).max(1);
        let mut changed = self.seen.turn(side, speeds);
        changed.join(self.around.turn(side, speeds));
        changed
    }

    fn patch(&self, Changed { from, to }: Changed) -> FogPatch {
        let side = self.size as usize;
        let rows = (from[1]..to[1]).map(|y| &self.soft[y * side + from[0]..y * side + to[0]]);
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
        self.seen.current.get(index).is_none_or(|&seen| seen > 127)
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
            self.minimap = None;
            return None;
        }
        let bounds = (map_bounds, fog_bounds);
        if let Some((made_for, fog, _)) = &self.minimap
            && *made_for == bounds
        {
            return Some(fog.clone());
        }
        let (fog, picture) = self.copy_for_minimap(bounds);
        let fog = Arc::new(fog);
        self.minimap = Some((bounds, fog.clone(), picture));
        Some(fog)
    }

    /// Cached RGBA GPU texture corresponding to the last [`Self::minimap_fog`] result.
    /// Returns the exact same `ResidencyKey` while fog is unchanged so GPU uploads are skipped.
    #[must_use]
    pub fn minimap_picture(&self) -> Option<FilmPicture> {
        self.minimap.as_ref().map(|(_, _, picture)| picture.clone())
    }

    fn copy_for_minimap(
        &mut self,
        (map_bounds, fog_bounds): MinimapBounds,
    ) -> (MinimapFog, FilmPicture) {
        let side = self.size as usize;
        let len = side * side;
        let [left, bottom, width, height] = map_bounds.map(|edge| edge as f32);
        let side_f = side as f32;
        let last = (side - 1) as f32;

        // Precompute bilinear sampling taps mapping minimap cell centers into `self.seen.current`.
        let taps = |axis: usize, start: f32, step: f32| -> Vec<(usize, usize, f32)> {
            (0..side)
                .map(|at| {
                    let place = start + step * (at as f32 + 0.5) / side_f;
                    let share = (place - fog_bounds[axis]) / fog_bounds[axis + 2];
                    let coord = (share * side_f - 0.5).clamp(0.0, last);
                    let lo = libm::floorf(coord) as usize;
                    let hi = (lo + 1).min(side - 1);
                    (lo, hi, coord - lo as f32)
                })
                .collect()
        };
        let cols = taps(0, left, width);
        let rows = taps(1, bottom + height, -height);

        self.minimap_a.resize(len, 0.0);
        self.minimap_b.resize(len, 0.0);
        let seen = &self.seen.current;
        for (y, &(y0, y1, ty)) in rows.iter().enumerate() {
            let row0 = &seen[y0 * side..(y0 + 1) * side];
            let row1 = &seen[y1 * side..(y1 + 1) * side];
            let dst = &mut self.minimap_a[y * side..(y + 1) * side];
            let wy0 = 1.0 - ty;
            for (dst_cell, &(x0, x1, tx)) in dst.iter_mut().zip(&cols) {
                let top = f32::from(row0[x0]) * (1.0 - tx) + f32::from(row0[x1]) * tx;
                let bot = f32::from(row1[x0]) * (1.0 - tx) + f32::from(row1[x1]) * tx;
                *dst_cell = (top * wy0 + bot * ty) * (1.0 / 255.0);
            }
        }

        // Record the exact unblurred out-of-sight bitmask (`vis <= 0.5`, matching `seen <= 127`)
        // before visual smoothing so `MinimapFog::covers()` has zero blur drift.
        let mut covered = vec![0u8; len.div_ceil(8)];
        for (i, &vis) in self.minimap_a.iter().enumerate() {
            if vis <= 0.5 {
                covered[i >> 3] |= 1u8 << (i & 7);
            }
        }

        // Single separable `[0.25, 0.50, 0.25]` smoothing pass applied uniformly on all maps,
        // matching build 7029's soft minimap FoW edges (~1-2 partly lit pixels on both full and Demo maps).
        for y in 0..side {
            let src = &self.minimap_a[y * side..(y + 1) * side];
            let dst = &mut self.minimap_b[y * side..(y + 1) * side];
            for x in 0..side {
                let l = src[x.saturating_sub(1)];
                let c = src[x];
                let r = src[(x + 1).min(side - 1)];
                dst[x] = 0.25 * l + 0.5 * c + 0.25 * r;
            }
        }
        for y in 0..side {
            let y_up = y.saturating_sub(1) * side;
            let y_mid = y * side;
            let y_dn = (y + 1).min(side - 1) * side;
            let dst = &mut self.minimap_a[y_mid..y_mid + side];
            for x in 0..side {
                dst[x] = 0.25 * self.minimap_b[y_up + x]
                    + 0.5 * self.minimap_b[y_mid + x]
                    + 0.25 * self.minimap_b[y_dn + x];
            }
        }

        // The key is made of `alpha`, so each of its levels has one texel, encoded once.
        let texels: [[u8; 4]; 256] = std::array::from_fn(|dark| {
            let seen = 1.0 - dark as f32 / 255.0;
            let light = MINIMAP_FOG.light + (1.0 - MINIMAP_FOG.light) * seen;
            let cover = f32::from(MINIMAP_FOG.cover);
            let shade = linear_to_srgb_u8(f64::from(light));
            let cover = (cover + (255.0 - cover) * seen + 0.5) as u8;
            [shade, shade, shade, cover]
        });
        let mut alpha = Vec::with_capacity(len);
        let mut pixels = Vec::with_capacity(len * 4);
        for &seen in &self.minimap_a {
            let dark = ((1.0 - seen.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8;
            alpha.push(dark);
            pixels.extend_from_slice(&texels[usize::from(dark)]);
        }
        let key = ResidencyKey::from_tagged(b"minimap.fog.", &alpha);
        let picture = FilmPicture {
            size: [self.size; 2],
            key,
            pixels: pixels.into(),
        };
        (
            MinimapFog::with_covered([side as u16; 2], alpha, covered),
            picture,
        )
    }
}

/// How much of each cell is seen, and what that is turning into.
struct Layer {
    current: Vec<u8>,
    target: Vec<u8>,
}

impl Layer {
    fn new(len: usize) -> Self {
        Self {
            current: vec![0; len],
            target: vec![0; len],
        }
    }

    fn cut(&mut self) {
        self.current.copy_from_slice(&self.target);
    }

    /// Turn every cell of rows `side` long towards its target by so many levels at most, and tell
    /// which ones that changed.
    fn turn(&mut self, side: usize, [brighter, darker]: [u8; 2]) -> Changed {
        let mut changed = Changed::default();
        if brighter == 0 && darker == 0 {
            return changed;
        }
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
    fn is_empty(&self) -> bool {
        self.from[0] >= self.to[0]
    }

    /// All that is no farther from it than so many of `side` cells.
    fn grown(self, by: usize, side: usize) -> Self {
        Self {
            from: self.from.map(|at| at.saturating_sub(by)),
            to: self.to.map(|at| (at + by).min(side)),
        }
    }

    fn join(&mut self, other: Self) {
        for axis in [0, 1] {
            self.from[axis] = self.from[axis].min(other.from[axis]);
            self.to[axis] = self.to[axis].max(other.to[axis]);
        }
    }
}

/// How wide the cells of the game are, in units. [source: dota_fow_grid_size]
const GAME_CELL: f32 = 64.0;
/// The ground has some light so far beyond where a unit sees to, if nothing is in the way, and that
/// much of it. Neither units nor the minimap show anything there. [source: film of build 7029]
const RIM: f32 = 256.0;
const RIM_LIGHT: f32 = 0.65;
/// Where the game looks at the fog to soften it along an axis, in cells of its own from the middle,
/// and how much of each it takes. [source: materials/dev/fow_blur.vmat]
const LOOKS: [(f32, f32); 5] = [
    (-3.0, 0.004_433),
    (-1.182_425, 0.296_042),
    (0.0, 0.399_05),
    (1.182_425, 0.296_042),
    (3.0, 0.004_433),
];
/// How far what was softened along an axis turns into its square, so that the dark closes in.
const SQUARED: f32 = 0.8;
/// No cell of ours is so small that one of the game's holds more of them.
const MOST_REACH: usize = 16;

/// Gives the fog the soft edges it has in the game, which blurs it along one axis and then along the
/// other.
struct Softener {
    cell: f32,
    /// How much is taken of either cell so many steps away. The cell itself counts as both of those
    /// no step away.
    shares: Vec<f32>,
    /// The fog after the first axis.
    half: Vec<f32>,
    /// A row of the fog with its ends drawn out.
    line: Vec<f32>,
}

impl Softener {
    fn new(cell: f32) -> Self {
        let mut softener = Self {
            cell: 0.0,
            shares: Vec::new(),
            half: Vec::new(),
            line: Vec::new(),
        };
        softener.fit(cell);
        softener
    }

    /// Works for cells of so many units from now on.
    fn fit(&mut self, cell: f32) {
        if self.cell == cell {
            return;
        }
        self.cell = cell;
        self.shares = vec![0.0; MOST_REACH + 2];
        for (at, share) in LOOKS {
            let at = (at * GAME_CELL / cell).abs().min(MOST_REACH as f32);
            let [near, part] = [at.trunc(), at.fract()];
            self.shares[near as usize] += share / 2.0 * (1.0 - part);
            self.shares[near as usize + 1] += share / 2.0 * part;
        }
        let used = self.shares.iter().rposition(|share| *share > 0.0);
        self.shares.truncate(used.map_or(1, |last| last + 1));
    }

    /// Softens all that a change of `light` changes, and tells where that is.
    fn soften(
        &mut self,
        light: impl Fn(usize) -> f32,
        soft: &mut [u8],
        side: usize,
        changed: Changed,
    ) -> Changed {
        let reach = self.shares.len() - 1;
        let wide = changed.grown(reach, side);
        let [left, right] = [wide.from[0], wide.to[0]];
        self.half.resize(soft.len(), 0.0);
        for y in changed.from[1]..changed.to[1] {
            let columns = (left..right + 2 * reach).map(|x| x.saturating_sub(reach).min(side - 1));
            self.line.clear();
            self.line.extend(columns.map(|x| light(y * side + x)));
            let beside = |step| [&self.line[reach - step..], &self.line[reach + step..]];
            let row = &mut self.half[y * side..];
            blend(&self.shares, beside, &mut row[left..right]);
        }
        // Rows beside those that changed are as they were after the first axis.
        for y in wide.from[1]..wide.to[1] {
            let row = |y: usize| &self.half[y * side + left..y * side + right];
            let beside = |step| [row(y.saturating_sub(step)), row((y + step).min(side - 1))];
            self.line.resize(right - left, 0.0);
            blend(&self.shares, beside, &mut self.line);
            let soft = &mut soft[y * side + left..y * side + right];
            for (soft, light) in soft.iter_mut().zip(&self.line) {
                *soft = (light * 255.0 + 0.5) as u8;
            }
        }
        wide
    }
}

/// What the cells so many steps on either side of each make of a line.
fn blend<'a>(shares: &[f32], beside: impl Fn(usize) -> [&'a [f32]; 2], line: &mut [f32]) {
    line.fill(0.0);
    for (step, share) in shares.iter().enumerate() {
        let [before, after] = beside(step);
        for ((sum, before), after) in line.iter_mut().zip(before).zip(after) {
            *sum += share * (before + after);
        }
    }
    for sum in line {
        *sum *= 1.0 - SQUARED + SQUARED * *sum;
    }
}

/// Rasterize authorized `SightCircle`s into row-major R8 `seen` (`row 0` = minimum world Y), and the
/// same with their `RIM` into `around`, using `dotaoss_core::SightBlock::spot_clear` for exact simulation parity.
pub fn rasterize_sight_block(
    size: u32,
    fog_bounds: [f32; 4],
    sources: &[SightCircle],
    terrain: &Terrain,
    pits: &[PitZone],
    forest: &SightBlock,
    [seen, around]: [&mut [u8]; 2],
) {
    let side = size as usize;
    seen.fill(0);
    around.fill(0);
    let [min_x, min_y, span_x, span_y] = fog_bounds;
    if side == 0 || !(span_x > 0.0 && span_y > 0.0) || !fog_bounds.iter().all(|v| v.is_finite()) {
        return;
    }
    let cell_x = span_x / side as f32;
    let cell_y = span_y / side as f32;
    let inv_cell_x = cell_x.recip();
    let inv_cell_y = cell_y.recip();
    for src in sources {
        let r = src.radius.raw as f32 * Q16_INV;
        if !(r > 0.0 && r.is_finite()) {
            continue;
        }
        let sx = src.pos.x.raw as f32 * Q16_INV;
        let sy = src.pos.y.raw as f32 * Q16_INV;
        let viewer_tier = terrain.tier(src.pos);
        let r2 = r * r;
        let rim = r + RIM;
        let rim2 = rim * rim;

        let col0 = (libm::floorf((sx - rim - min_x) * inv_cell_x) as isize)
            .clamp(0, side as isize - 1) as usize;
        let col1 = (libm::ceilf((sx + rim - min_x) * inv_cell_x) as isize)
            .clamp(0, side as isize - 1) as usize;
        let row0 = (libm::floorf((sy - rim - min_y) * inv_cell_y) as isize)
            .clamp(0, side as isize - 1) as usize;
        let row1 = (libm::ceilf((sy + rim - min_y) * inv_cell_y) as isize)
            .clamp(0, side as isize - 1) as usize;

        for row in row0..=row1 {
            let wy = min_y + (row as f32 + 0.5) * cell_y;
            let dy = wy - sy;
            let dy2 = dy * dy;
            if dy2 >= rim2 {
                continue;
            }
            let wy_fixed = Fixed {
                raw: libm::roundf(wy * 65536.0) as i32,
            };
            let base = row * side;
            for col in col0..=col1 {
                let wx = min_x + (col as f32 + 0.5) * cell_x;
                let dx = wx - sx;
                let d2 = dx * dx + dy2;
                let is_near = d2 < r2;
                // Spare a cell the line of sight that has got all it can get from this one.
                let had = if is_near { &*seen } else { &*around };
                if d2 >= rim2 || had[base + col] == u8::MAX {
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
                around[base + col] = u8::MAX;
                if is_near {
                    seen[base + col] = u8::MAX;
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

    /// What these see on the Dota map.
    fn seen_by(
        sources: &[SightCircle],
        (terrain, pits, forest): (&Terrain, &[PitZone], &SightBlock),
    ) -> Vec<u8> {
        let mut layers = [(); 2].map(|()| vec![0; (FOG_GRID_SIZE * FOG_GRID_SIZE) as usize]);
        rasterize_sight_block(
            FOG_GRID_SIZE,
            DOTA_BOUNDS,
            sources,
            terrain,
            pits,
            forest,
            layers.each_mut().map(Vec::as_mut_slice),
        );
        let [seen, _] = layers;
        seen
    }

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
        let light = |sources: &[SightCircle]| seen_by(sources, (terrain, pits, forest));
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
        assert!(best.iter().any(|lit| *lit > 0));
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

        let ground_buf = seen_by(
            &[SightCircle {
                pos: low,
                radius: Fixed::from_int(1400),
                flying: false,
                cone: None,
            }],
            (terrain, pits, forest),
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

        let flying_buf = seen_by(
            &[SightCircle {
                pos: low,
                radius: Fixed::from_int(1400),
                flying: true,
                cone: None,
            }],
            (terrain, pits, forest),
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
        let (t, p, f_stand) = eval.sync(MapId::DOTA, &[], &[]);
        let standing_buf = seen_by(&src, (t, p, f_stand));
        assert_eq!(
            sample_world(&standing_buf, FOG_GRID_SIZE, DOTA_BOUNDS, behind),
            0,
            "standing tree must block ground sight behind it"
        );

        let (t, p, f_felled) = eval.sync(MapId::DOTA, &[tree_idx], &[]);
        let felled_buf = seen_by(&src, (t, p, f_felled));
        assert_eq!(
            sample_world(&felled_buf, FOG_GRID_SIZE, DOTA_BOUNDS, behind),
            255,
            "felling the tree via WorldView::felled_trees must immediately open sight"
        );

        let (t, p, f_planted) = eval.sync(MapId::DOTA, &[tree_idx], &[trees[tree_idx as usize]]);
        let replanted_buf = seen_by(&src, (t, p, f_planted));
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
        grid.seen.target.fill(255);
        grid
    }

    #[test]
    fn a_cell_turns_bright_or_dark_evenly_over_a_quarter_of_a_second() {
        let mut grid = dawning(1);
        let mut level_at = |micros| {
            grid.fade_to(micros);
            grid.seen.current[0]
        };
        assert_eq!(
            [0, 62_500, 125_000, 249_000, 250_000].map(&mut level_at),
            [0, 63, 127, 253, 255]
        );
        grid.seen.target.fill(0);
        let mut level_at = |micros| {
            grid.fade_to(micros);
            grid.seen.current[0]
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
            grid.seen.current[0]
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
        let shown = grid.seen.current[0];
        assert_eq!(
            grid.fade_to(50_000).from,
            [usize::MAX; 2],
            "nothing changes"
        );
        assert_eq!(grid.seen.current, [shown]);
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

        let pic_before = grid.minimap_picture().expect("minimap picture");
        assert_eq!(pic_before.size, [32, 32]);
        assert_eq!(pic_before.pixels.len(), 32 * 32 * 4);
        // Smooth edge: interior lit, interior fogged, and graduated mid-levels along the boundary.
        let darkest = other.alpha().iter().copied().max().unwrap_or(0);
        assert_eq!(darkest, 255);
        let lit_idx = other
            .alpha()
            .iter()
            .position(|&a| a == 0)
            .expect("lit cell");
        let fog_idx = other
            .alpha()
            .iter()
            .position(|&a| a == darkest)
            .expect("fogged cell");
        assert_eq!(
            &pic_before.pixels[lit_idx * 4..lit_idx * 4 + 4],
            &[255, 255, 255, 255]
        );
        let fog_px = &pic_before.pixels[fog_idx * 4..fog_idx * 4 + 4];
        assert_eq!(fog_px[3], MINIMAP_FOG.cover);
        assert_eq!(fog_px[0], fog_px[1]);
        assert_eq!(fog_px[1], fog_px[2]);
        assert!(
            (136..=140).contains(&fog_px[0]),
            "expected sRGB-encoded fog light multiplier near 138, got {}",
            fog_px[0]
        );
        let mid_count = other
            .alpha()
            .iter()
            .filter(|&&a| a > 0 && a < darkest)
            .count();
        assert!(
            mid_count > 10,
            "expected smooth boundary cells, got {mid_count}"
        );
        // Encoded RGBA texels are strictly a pure function of the `alpha` cache-key byte.
        let (chunks, rem) = pic_before.pixels.as_chunks::<4>();
        assert!(rem.is_empty());
        let mut by_dark: [Option<[u8; 4]>; 256] = [None; 256];
        for (&dark, &px) in other.alpha().iter().zip(chunks) {
            let expected = *by_dark[usize::from(dark)].get_or_insert(px);
            assert_eq!(
                px, expected,
                "minimap fog picture must be a pure function of alpha byte {dark}"
            );
        }

        // Unchanged query returns identical picture ResidencyKey without rebuilding.
        let _ = grid.minimap_fog(moved, DOTA_BOUNDS).expect("fog");
        let pic_same = grid.minimap_picture().expect("cached minimap picture");
        assert_eq!(pic_before.key, pic_same.key);

        grid.turn(CacheKey::Clear, [700_000; 2]);
        assert!(grid.minimap_fog(moved, DOTA_BOUNDS).is_none(), "all seen");
        assert!(
            grid.minimap_picture().is_none(),
            "picture cleared when all seen"
        );
    }

    #[test]
    fn minimap_fog_covers_matches_unblurred_sight_without_blur_drift() {
        const MAP: [i32; 4] = [-256, -256, 18944, 18944];
        let f = MAP.map(|v| v as f32);
        let mut grid = FogGrid::new(FOG_GRID_SIZE);
        let sources = vec![
            SightCircle {
                pos: Vec2::from_ints(5_000, 6_000),
                radius: Fixed::from_int(1_200),
                flying: false,
                cone: None,
            },
            SightCircle {
                pos: Vec2::from_ints(11_000, 9_500),
                radius: Fixed::from_int(800),
                flying: false,
                cone: None,
            },
        ];
        grid.turn(
            CacheKey::Team {
                map_id: MapId::DOTA,
                bounds_bits: f.map(f32::to_bits),
                sources,
                felled: Vec::new(),
                planted: Vec::new(),
            },
            [0; 2],
        );
        let fog = grid.minimap_fog(MAP, f).expect("fog");
        let cell_w = f[2] / FOG_GRID_SIZE as f32;
        let cell_h = f[3] / FOG_GRID_SIZE as f32;
        let mut mismatches = 0u32;
        for row in 0..FOG_GRID_SIZE {
            for col in 0..FOG_GRID_SIZE {
                let wx = f[0] + (col as f32 + 0.5) * cell_w;
                let wy = f[1] + (row as f32 + 0.5) * cell_h;
                let is_seen = grid.shows(f, [wx, wy]);
                let ratio = |v: f32| {
                    gemdota2_ui::Ratio::fraction(
                        (v.clamp(0.0, 1.0) * 1_000_000.0) as u32,
                        1_000_000,
                    )
                    .expect("ratio")
                };
                let covered =
                    fog.covers([ratio((wx - f[0]) / f[2]), ratio((f[1] + f[3] - wy) / f[3])]);
                if is_seen == covered {
                    mismatches += 1;
                }
            }
        }
        assert_eq!(
            mismatches, 0,
            "MinimapFog::covers() must match unblurred FogGrid::shows() on every cell"
        );
    }

    #[test]
    fn a_clock_that_goes_back_shows_at_once_what_is_seen_by_then() {
        const SIZE: u32 = 32;
        let alone = |key| {
            let mut grid = FogGrid::new(SIZE);
            grid.turn(key, [0; 2]);
            grid.soft
        };
        let [here, there] = [|| seen_from(4_000, 4_000), || seen_from(12_000, 12_000)];
        let mut grid = FogGrid::new(SIZE);
        grid.turn(here(), [5_000_000; 2]);
        let patch = grid.turn(there(), [1_000_000; 2]).expect("another view");
        assert_eq!(patch.size, [SIZE; 2]);
        assert_eq!(grid.texels(), alone(there()));

        // From there on it goes by the clock as it is, and may go back while the fog still turns.
        grid.turn(here(), [1_000_000, 1_100_000]);
        assert_ne!(grid.texels(), alone(here()));
        grid.turn(here(), [500_000; 2]);
        assert_eq!(grid.texels(), alone(here()));
    }

    #[test]
    fn the_patches_of_a_fade_hold_every_cell_that_changes_and_little_around_them() {
        const SIZE: usize = 256;
        let whole = |key: CacheKey| {
            let mut grid = FogGrid::new(SIZE as u32);
            grid.turn(key, [0; 2]);
            grid.soft
        };
        let mut grid = FogGrid::new(SIZE as u32);
        let first = grid.turn(seen_from(4_000, 4_000), [0; 2]).expect("all");
        let mut shown = first.bytes;
        for micros in [100_000, 200_000, 300_000] {
            let patch = grid.turn(seen_from(4_300, 4_000), [0, micros]);
            let patch = patch.expect("it turns");
            let [width, height] = patch.size.map(|size| size as usize);
            assert!(width.max(height) < 70, "{:?}", patch.size);
            for (row, cells) in patch.bytes.chunks(width).enumerate() {
                let start = (patch.origin[1] as usize + row) * SIZE + patch.origin[0] as usize;
                shown[start..start + width].copy_from_slice(cells);
            }
            assert!(shown == grid.texels(), "a cell changed beside them");
        }
        assert!(
            shown == whole(seen_from(4_300, 4_000)),
            "not as it is there"
        );
    }

    /// How much of the light the ground has so far from one that sees freely as far as `sees`.
    fn light_around(sees: i32, away: std::ops::Range<i32>) -> f32 {
        const AT: [i32; 2] = [9_216, 9_216];
        let mut key = seen_from(AT[0], AT[1]);
        if let CacheKey::Team { sources, .. } = &mut key {
            sources[0].radius = Fixed::from_int(sees);
        }
        let mut grid = FogGrid::new(FOG_GRID_SIZE);
        grid.turn(key, [0; 2]);
        let cells = (0..FOG_GRID_SIZE * FOG_GRID_SIZE).filter(|cell| {
            let middle = |at: u32| DOTA_BOUNDS[0] + (at as f32 + 0.5) * 74.0;
            let [x, y] = [cell % FOG_GRID_SIZE, cell / FOG_GRID_SIZE].map(middle);
            let far = libm::hypotf(x - AT[0] as f32, y - AT[1] as f32);
            far >= away.start as f32 && far < away.end as f32
        });
        let lit: Vec<_> = cells.map(|cell| grid.texels()[cell as usize]).collect();
        lit.iter().copied().map(f32::from).sum::<f32>() / 255.0 / lit.len() as f32
    }

    /// Two viewers over the same place, filmed by day and by night in build 7029.
    #[test]
    fn the_light_of_what_is_seen_goes_out_as_far_beyond_it_as_in_the_game() {
        const FILM: [(i32, [f32; 7]); 2] = [
            (400, [1.0, 0.97, 0.725, 0.35, 0.185, 0.08, 0.02]),
            (600, [1.0, 0.97, 0.755, 0.425, 0.21, 0.075, 0.02]),
        ];
        for (sees, film) in FILM {
            let from = sees - 300;
            let rings = (0..).map(|ring| from + 100 * ring);
            for (at, film) in rings.zip(film) {
                let light = light_around(sees, at..at + 100);
                assert!(
                    (light - film).abs() < 0.08,
                    "{sees} at {at}: {light}, not {film}"
                );
            }
        }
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
        let alone_buf = seen_by(&sniper_only, (terrain, pits, forest));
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
        let ally_buf = seen_by(&with_ally, (terrain, pits, forest));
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
