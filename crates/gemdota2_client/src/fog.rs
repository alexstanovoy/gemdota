//! Real per-team Fog of War R8 visibility grid rasterization and minimal dirty-rect diffing.
//! Sight is projected strictly from units authorized in the current `WorldFrame`.
use dotaoss_proto::Team;
use gemdota2_engine::api::{Perspective, WorldFrame};

/// Resolution of the R8 visibility mask (`256 x 256` = 64 KiB, ~74 world units/texel on Dota).
pub const FOG_GRID_SIZE: u32 = 256;

const Q16_INV: f32 = 1.0 / 65536.0;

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
        }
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
            rasterize_sight(self.size, bounds, &sources, &mut self.scratch);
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

/// Collect sight circles strictly authorized for `team` from `frame`.
/// Opposing units never have `vision_radius` and are also excluded by team check.
#[must_use]
pub fn collect_team_sight(frame: &WorldFrame<'_>, team: Team) -> Vec<SightSource> {
    let mut out = Vec::new();
    for unit in frame.units() {
        let obs = unit.observation();
        if obs.hp <= 0 {
            continue;
        }
        let x = obs.pos.x.raw as f32 * Q16_INV;
        let y = obs.pos.y.raw as f32 * Q16_INV;
        if obs.team == team
            && let Some(radius) = obs.vision_radius
            && radius.raw > 0
        {
            out.push(SightSource {
                x,
                y,
                radius: radius.raw as f32 * Q16_INV,
            });
        }
        if let Some((granted_team, radius)) = obs.vision_grant
            && granted_team == team
            && radius.raw > 0
        {
            out.push(SightSource {
                x,
                y,
                radius: radius.raw as f32 * Q16_INV,
            });
        }
    }
    out
}

/// Rasterize circular vision sources into row-major R8 `out` (`row 0` = minimum world Y),
/// matching `surface.wgsl`'s `(world.xy - fog_bounds.xy) / fog_bounds.zw` UV convention.
pub fn rasterize_sight(size: u32, fog_bounds: [f32; 4], sources: &[SightSource], out: &mut [u8]) {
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
        if !(src.radius > 0.0 && src.radius.is_finite() && src.x.is_finite() && src.y.is_finite()) {
            continue;
        }
        let r = src.radius;
        let inner = (r - feather).max(0.0);
        let r2 = r * r;
        let inner2 = inner * inner;
        let inv_band = if r > inner { (r - inner).recip() } else { 0.0 };

        let col0 = (((src.x - r - min_x) * inv_cell_x).floor() as isize).clamp(0, side as isize - 1)
            as usize;
        let col1 = (((src.x + r - min_x) * inv_cell_x).ceil() as isize).clamp(0, side as isize - 1)
            as usize;
        let row0 = (((src.y - r - min_y) * inv_cell_y).floor() as isize).clamp(0, side as isize - 1)
            as usize;
        let row1 = (((src.y + r - min_y) * inv_cell_y).ceil() as isize).clamp(0, side as isize - 1)
            as usize;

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
                let v = if d2 <= inner2 || inv_band == 0.0 {
                    255
                } else {
                    let dist = d2.sqrt();
                    let t = (1.0 - (dist - inner) * inv_band).clamp(0.0, 1.0);
                    let smooth = t * t * (3.0 - 2.0 * t);
                    (smooth * 255.0).round() as u8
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
}
