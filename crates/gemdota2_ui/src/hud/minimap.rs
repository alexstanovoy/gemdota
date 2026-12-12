//! The engine projects only permitted markers through its map-space transform.
//! Coordinates are normalized from top left. Images include the picked icon
//! scale supplied by the asset service.
use crate::{ActionId, Error, Image, LayoutUnit as U, Panel, PanelId, Ratio, Rect, Ui};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Marker {
    pub center: [Ratio; 2],
    pub image: Image,
    pub action: Option<ActionId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Minimap {
    pub terrain: Image,
    pub sight: Option<Image>,
    /// Paint order, back to front. Omit hidden entities.
    pub markers: Vec<Marker>,
}

impl Marker {
    pub fn rect(&self, panel: &Panel) -> Option<Rect> {
        let map = panel.geometry.content_box;
        let size = self.image.size(panel.style.scale)?;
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
