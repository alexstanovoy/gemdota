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

/// How dark the fog of war makes each cell of the minimap, row by row from the top: nothing where
/// it is seen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinimapFog {
    pub cols: u16,
    pub rows: u16,
    pub alpha: Vec<u8>,
}

/// Cells of the fog that are as dark as each other, side by side and one under the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FogBlock {
    /// The columns and rows from the first up to the last.
    pub from: [u16; 2],
    pub to: [u16; 2],
    pub alpha: u8,
}

impl MinimapFog {
    /// Whether the place at `center` is out of sight.
    #[must_use]
    pub fn covers(&self, center: [Ratio; 2]) -> bool {
        let cell = |at: Ratio, count: u16| {
            let cell = i64::from(at.raw()) * i64::from(count) / i64::from(Ratio::ONE.raw());
            cell.clamp(0, i64::from(count.max(1)) - 1) as usize
        };
        let [x, y] = [cell(center[0], self.cols), cell(center[1], self.rows)];
        let alpha = self.alpha.get(y * usize::from(self.cols) + x);
        let darkest = self.alpha.iter().max();
        alpha
            .zip(darkest)
            .is_some_and(|(alpha, darkest)| *alpha > darkest / 2)
    }

    /// All that is dark in as few blocks as runs of rows make: a run goes on down for as long as
    /// the row under it has the same one.
    #[must_use]
    pub fn blocks(&self) -> Vec<FogBlock> {
        let cols = usize::from(self.cols);
        let mut done = Vec::new();
        if cols == 0 || self.alpha.len() != cols * usize::from(self.rows) {
            return done;
        }
        let mut open: Vec<FogBlock> = Vec::new();
        for (y, row) in (0u16..).zip(self.alpha.chunks_exact(cols)) {
            let mut runs: Vec<FogBlock> = Vec::new();
            let mut x = 0u16;
            for run in row.chunk_by(|a, b| a == b) {
                let end = x + run.len() as u16;
                if run[0] > 0 {
                    runs.push(FogBlock {
                        from: [x, y],
                        to: [end, y + 1],
                        alpha: run[0],
                    });
                }
                x = end;
            }
            // Both are in the order of their columns, so one pass pairs them.
            let mut above = open.drain(..).peekable();
            for run in &mut runs {
                while let Some(ended) = above.next_if(|block| block.from[0] < run.from[0]) {
                    done.push(ended);
                }
                let same = |block: &FogBlock| {
                    (block.from[0], block.to[0], block.alpha) == (run.from[0], run.to[0], run.alpha)
                };
                if let Some(block) = above.next_if(same) {
                    run.from[1] = block.from[1];
                }
            }
            done.extend(above);
            open = runs;
        }
        done.extend(open);
        done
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
    pub fog: Option<MinimapFog>,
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
    fn fog_is_covered_once_by_blocks_that_run_down_where_rows_agree() {
        let rows = ["####", "#..#", "#..#", "#+.#", "...."];
        let shade = |cell: u8| match cell {
            b'#' => 200,
            b'+' => 90,
            _ => 0,
        };
        let fog = MinimapFog {
            cols: 4,
            rows: 5,
            alpha: rows.iter().flat_map(|row| row.bytes().map(shade)).collect(),
        };
        let blocks = fog.blocks();
        let mut drawn = vec![0u8; fog.alpha.len()];
        for block in &blocks {
            for y in block.from[1]..block.to[1] {
                for x in block.from[0]..block.to[0] {
                    let cell = &mut drawn[usize::from(y) * 4 + usize::from(x)];
                    assert_eq!(*cell, 0, "a cell is covered twice");
                    *cell = block.alpha;
                }
            }
        }
        assert_eq!(drawn, fog.alpha);
        // The top row, the two sides under it, and the cell that is half dark.
        assert_eq!(blocks.len(), 4);
    }
}
