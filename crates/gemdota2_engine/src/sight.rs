//! Authoritative simulation Fog-of-War sight evaluator backed directly by
//! `dotaoss_core::SightBlock`, `Terrain`, and `PitZone`s.
//!
//! Used identically by both the 3D Fog-of-War mask (`gemdota2_client::fog`)
//! and the Minimap FoW overlay (`gemdota2_engine::ui`).
use alloc::vec::Vec;
use dotaoss_core::{PitZone, SightBlock, Terrain, map_of, terrain_of};
use dotaoss_proto::{MapId, Vec2};

use crate::world::SightCircle;

/// Cached `SightBlock` state synced incrementally with `WorldView::felled_trees`
/// and `WorldView::planted_trees` via `SightBlock::with_trees` / `relay_trees`.
#[derive(Default)]
pub struct SightEvaluator {
    map_id: Option<MapId>,
    terrain_block: Option<SightBlock>,
    forest_block: Option<SightBlock>,
    all_trees: Vec<Vec2>,
    last_felled: Vec<u32>,
    last_planted: Vec<Vec2>,
}

impl SightEvaluator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Synchronize the forest sight block for `map_id` and the currently felled/planted
    /// trees, recomputing only when the map or tree set changes.
    pub fn sync(
        &mut self,
        map_id: MapId,
        felled: &[u32],
        planted: &[Vec2],
    ) -> (&'static Terrain, &'static [PitZone], &SightBlock) {
        let map = map_of(map_id);
        let terrain = terrain_of(map);
        let tier_at = |p: Vec2| terrain.tier(p);

        let needs_rebuild = self.map_id != Some(map_id)
            || self.terrain_block.is_none()
            || self.forest_block.is_none();
        if needs_rebuild {
            let base = SightBlock::of_terrain(&tier_at, &terrain.fow_walls());
            let all_trees = terrain.tree_positions();
            let forest = base.with_trees(
                &tier_at,
                standing_rooted(&all_trees, felled),
                planted.iter().copied(),
            );
            self.map_id = Some(map_id);
            self.terrain_block = Some(base);
            self.forest_block = Some(forest);
            self.all_trees = all_trees;
            self.last_felled = felled.to_vec();
            self.last_planted = planted.to_vec();
        } else if (felled != self.last_felled.as_slice() || planted != self.last_planted.as_slice())
            && let (Some(base), Some(forest)) =
                (self.terrain_block.as_ref(), self.forest_block.as_mut())
        {
            let mut changed_rooted = Vec::new();
            for &idx in &self.last_felled {
                if !felled.contains(&idx)
                    && let Some(&pos) = self.all_trees.get(idx as usize)
                {
                    changed_rooted.push(pos);
                }
            }
            for &idx in felled {
                if !self.last_felled.contains(&idx)
                    && let Some(&pos) = self.all_trees.get(idx as usize)
                {
                    changed_rooted.push(pos);
                }
            }
            let mut changed_planted = Vec::new();
            for &pos in &self.last_planted {
                if !planted.contains(&pos) {
                    changed_planted.push(pos);
                }
            }
            for &pos in planted {
                if !self.last_planted.contains(&pos) {
                    changed_planted.push(pos);
                }
            }
            forest.relay_trees(
                base,
                &tier_at,
                (&changed_rooted, &changed_planted),
                standing_rooted(&self.all_trees, felled),
                planted.iter().copied(),
            );
            self.last_felled.clear();
            self.last_felled.extend_from_slice(felled);
            self.last_planted.clear();
            self.last_planted.extend_from_slice(planted);
        }

        (
            terrain,
            map.boss_zones,
            self.forest_block.as_ref().expect("synced forest block"),
        )
    }
}

/// Evaluate whether `at` is visible to any viewer in `sources` under `dotaoss_core::SightBlock`.
#[must_use]
pub fn spot_visible(
    terrain: &Terrain,
    pits: &[PitZone],
    forest: &SightBlock,
    sources: &[SightCircle],
    at: Vec2,
) -> bool {
    let target_tier = terrain.tier(at);
    sources.iter().any(|src| {
        at.within(src.pos, src.radius)
            && dotaoss_core::SightCone::permits(src.cone, src.pos, at)
            && forest.spot_clear(
                src.pos,
                terrain.tier(src.pos),
                src.flying,
                at,
                target_tier,
                pits,
            )
    })
}

pub(crate) fn standing_rooted<'a>(
    all: &'a [Vec2],
    felled: &[u32],
) -> impl Iterator<Item = Vec2> + 'a {
    let mut down = alloc::vec![false; all.len()];
    for &idx in felled {
        if let Some(slot) = down.get_mut(idx as usize) {
            *slot = true;
        }
    }
    all.iter()
        .copied()
        .enumerate()
        .filter_map(move |(i, pos)| (!down[i]).then_some(pos))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_core::SightCone;
    use dotaoss_proto::{Angle, Fixed};

    #[test]
    fn spot_visible_enforces_sight_cone_without_blacking_out_allies() {
        let mut eval = SightEvaluator::new();
        let (terrain, pits, forest) = eval.sync(MapId::DOTA, &[], &[]);
        let origin = Vec2::from_ints(9216, 9216);
        let front = Vec2::from_ints(9600, 9216);
        let behind = Vec2::from_ints(8800, 9216);
        let cone = dotaoss_core::EFFECTS
            .iter()
            .find_map(|def| SightCone::from_effects(Angle::from_brads(0), [def.id].into_iter()))
            .expect("dotaoss_core must expose a directional SightCone effect");

        let restricted = [SightCircle {
            pos: origin,
            radius: Fixed::from_int(1400),
            flying: true,
            cone: Some(cone),
        }];
        assert!(spot_visible(terrain, pits, forest, &restricted, front));
        assert!(!spot_visible(terrain, pits, forest, &restricted, behind));

        let with_ally = [
            restricted[0],
            SightCircle {
                pos: Vec2::from_ints(8600, 9216),
                radius: Fixed::from_int(800),
                flying: true,
                cone: None,
            },
        ];
        assert!(spot_visible(terrain, pits, forest, &with_ally, front));
        assert!(spot_visible(terrain, pits, forest, &with_ally, behind));
    }
}
