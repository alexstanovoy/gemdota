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
    pub size_px: Option<[u16; 2]>,
    pub action: Option<ActionId>,
}

/// Low-resolution Fog-of-War darkening overlay on the minimap (`0` = visible, `> 0` = fogged alpha).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MinimapFog {
    pub cols: u8,
    pub rows: u8,
    pub alpha: Vec<u8>,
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
    /// Outline color for the minimap camera frustum trapezoid.
    pub frustum_color: Color,
}

impl Marker {
    pub fn rect(&self, panel: &Panel) -> Option<Rect> {
        let map = panel.geometry.content_box;
        let size = match self.size_px {
            Some([w, h]) => [
                panel.style.scale[0].apply(U::px(i32::from(w))),
                panel.style.scale[1].apply(U::px(i32::from(h))),
            ],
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
        let id = self.minimap();
        if self.ui.hit_test(point) != Some(id) {
            return None;
        }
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
