//! The engine projects only permitted markers through its map-space transform.
//! Coordinates are normalized from top left. Images include the picked icon
//! scale supplied by the asset service.
use crate::{ActionId, Color, Error, Image, LayoutUnit as U, Panel, PanelId, Ratio, Rect, Ui};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub center: [Ratio; 2],
    pub image: Image,
    pub tint: Color,
    /// How much of the map's width it takes, or nothing for the size of its picture.
    pub width: Option<Ratio>,
    /// How far it is turned against the clock, in 65536ths of a turn.
    pub turn: u16,
    pub action: Option<ActionId>,
}

/// Live dynamic texture name used for the GPU-filtered minimap Fog of War overlay.
pub const MINIMAP_FOG_LIVE: &str = "minimap_fog";

/// How dark the fog of war makes each cell of the minimap, used for CPU visibility queries
/// (such as hiding enemy markers and expected runes under fog) alongside the GPU overlay texture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinimapFog {
    size: [u16; 2],
    alpha: Vec<u8>,
    /// Optional unblurred out-of-sight bitmask (1 bit per cell, LSB-first) so `covers()` has zero
    /// blur drift relative to the underlying sight grid.
    covered: Option<Vec<u8>>,
    /// A cell darker than this is out of sight when `covered` is not supplied separately.
    half_dark: u8,
}

impl MinimapFog {
    /// The fog of a map with this many columns and rows, row by row from the top: nothing where it
    /// is seen. Without a cell for each of them there is no fog.
    #[must_use]
    pub fn new(size: [u16; 2], alpha: Vec<u8>) -> Self {
        let darkest = alpha.iter().max().copied().unwrap_or(0);
        Self {
            size,
            covered: None,
            half_dark: darkest / 2,
            alpha,
        }
    }

    /// Construct a minimap fog mask paired with an exact unblurred out-of-sight bitmask (`covered`,
    /// 1 bit per cell LSB-first, `1` = out of sight) so [`Self::covers`] never drifts from the
    /// underlying sight grid due to visual edge smoothing.
    #[must_use]
    pub fn with_covered(size: [u16; 2], alpha: Vec<u8>, covered: Vec<u8>) -> Self {
        let darkest = alpha.iter().max().copied().unwrap_or(0);
        Self {
            size,
            covered: Some(covered),
            half_dark: darkest / 2,
            alpha,
        }
    }

    /// The columns and rows.
    #[must_use]
    pub const fn size(&self) -> [u16; 2] {
        self.size
    }

    /// How dark each cell is, row by row from the top.
    #[must_use]
    pub fn alpha(&self) -> &[u8] {
        &self.alpha
    }

    /// Whether the place at `center` is out of sight.
    #[must_use]
    pub fn covers(&self, center: [Ratio; 2]) -> bool {
        let cell = |at: Ratio, count: u16| {
            let cell = i64::from(at.raw()) * i64::from(count) / i64::from(Ratio::ONE.raw());
            cell.clamp(0, i64::from(count.max(1)) - 1) as usize
        };
        let [x, y] = [0, 1].map(|axis| cell(center[axis], self.size[axis]));
        let idx = y * usize::from(self.size[0]) + x;
        if let Some(bits) = &self.covered {
            return bits
                .get(idx >> 3)
                .is_some_and(|byte| (byte >> (idx & 7)) & 1 != 0);
        }
        let alpha = self.alpha.get(idx);
        alpha.is_some_and(|alpha| *alpha > self.half_dark)
    }
}

/// Animated minimap ping driven deterministically by `UiTime` (`progress` in `0..=1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinimapPing {
    pub center: [Ratio; 2],
    pub icon: Option<Image>,
    pub color: Color,
    pub progress: Ratio,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Minimap {
    pub terrain: Image,
    pub sight: Option<Image>,
    pub fog: Option<Arc<MinimapFog>>,
    /// Flat lit ground colour when `dota_minimap_background_option = 0` (No Background) and no
    /// terrain image is drawn.
    pub bare_ground: Option<Color>,
    /// Paint order, back to front. Omit hidden entities.
    pub markers: Vec<Marker>,
    /// Active timed minimap pings.
    pub pings: Vec<MinimapPing>,
    /// Projected 4 ground-plane corners `[top_left, top_right, bottom_right, bottom_left]`
    /// of the active camera frustum in normalized `[0..1, 0..1]` minimap space.
    pub frustum: Option<[[Ratio; 2]; 4]>,
    /// The picture that is laid over the camera frustum.
    pub frustum_image: Option<Image>,
}

impl Marker {
    pub fn rect(&self, panel: &Panel) -> Option<Rect> {
        let map = panel.geometry.content_box;
        let size = match self.width {
            Some(width) => [width.apply(map.size[0]); 2],
            None => self.image.size(panel.style.scale)?,
        };
        let origin = std::array::from_fn(|i| {
            map.origin[i] + self.center[i].apply(map.size[i]) - size[i].scaled(1, 2)
        });
        Some(Rect { origin, size })
    }
}

impl super::Hud {
    /// Uses the same clipped, transformed map and marker order as the draws.
    pub fn minimap_hit(&self, point: [U; 2]) -> Option<ActionId> {
        let id = self.minimap();
        if self.ui.hit_test(point) != Some(id) {
            return None;
        }
        let panel = self.ui.panel(id).ok()?;
        let local = panel.geometry.transform.unmap(point)?;
        panel.map.as_ref()?.markers.iter().rev().find_map(|m| {
            if m.rect(panel)?.contains(local) {
                m.action
            } else {
                None
            }
        })
    }

    /// Map a screen point inside `#minimap` into normalized `[0..1, 0..1]` coordinates
    /// matching the rendered map content box.
    pub fn minimap_uv(&self, point: [U; 2]) -> Option<[Ratio; 2]> {
        let on_map = self.ui.hit_test(point) == Some(self.minimap());
        on_map.then(|| self.nearest_minimap_uv(point)).flatten()
    }

    /// The same for the spot of the map that is nearest to a point outside it.
    pub fn nearest_minimap_uv(&self, point: [U; 2]) -> Option<[Ratio; 2]> {
        let id = self.minimap();
        let panel = self.ui.panel(id).ok()?;
        let local = panel.geometry.transform.unmap(point)?;
        let map = panel.geometry.content_box;
        if map.size[0] <= U::ZERO || map.size[1] <= U::ZERO {
            return None;
        }
        let nx = (local[0].raw() - map.origin[0].raw()).clamp(0, map.size[0].raw()) as u32;
        let ny = (local[1].raw() - map.origin[1].raw()).clamp(0, map.size[1].raw()) as u32;
        Some([
            Ratio::fraction(nx, map.size[0].raw() as u32)?,
            Ratio::fraction(ny, map.size[1].raw() as u32)?,
        ])
    }
}

impl Ui {
    pub(crate) fn set_map(&mut self, id: PanelId, map: Option<&Arc<Minimap>>) -> Result<(), Error> {
        let i = self.check(id)?;
        if self.rows[i].map.as_ref() == map {
            return Ok(());
        }
        self.bind_image(id, map.map(|m| m.terrain.clone()))?;
        self.rows[i].map = map.cloned();
        self.pending.push(id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_covered_where_its_cell_is_more_than_half_as_dark_as_the_darkest() {
        let fog = MinimapFog::new([4, 1], vec![200, 101, 100, 0]);
        let middles = [1, 3, 5, 7].map(|eighths| Ratio::fraction(eighths, 8).expect("a share"));
        let covered = middles.map(|x| fog.covers([x, Ratio::ZERO]));
        assert_eq!(covered, [true, true, false, false]);
    }
}
