//! What moves on a map by itself, on the GPU: a pool of bodies for each kind of it.
use crate::{
    Client, GpuScene, PresentError, TransitionBudget,
    bodies::{ModelAdmission, ModelPoolSpec},
};
use gemdota_assets::{Assets, Link, Model, Pack};
use gemdota_draw::{AmbientDraw, AmbientKind};
use gemdota_engine::api::{InstanceKey, Transform};
use gemdota_render::{Body, Identity, ModelId};
use std::collections::BTreeMap;

/// The generation of the instances, which no slot of a unit ever reaches. The models that particles
/// draw have it as well.
const AMBIENT_INSTANCE_GENERATION: u32 = u32::MAX;
/// All that particles draw is part zero, so no key of theirs is one of these.
const AMBIENT_INSTANCE_PART: u32 = 1;

fn identity(graph: [u8; 32], kind: &AmbientKind) -> Identity {
    let mut buf = [0u8; 30];
    buf[..16].copy_from_slice(&kind.model.digest());
    buf[16..18].copy_from_slice(&kind.skin.to_le_bytes());
    buf[18..26].copy_from_slice(&kind.mask.to_le_bytes());
    buf[26..].copy_from_slice(&kind.count.to_le_bytes());
    Identity::in_pack(b"ambient.model.", graph, &buf)
}

/// The bodies of those of a frame whose models are on the GPU.
pub(crate) fn ambient_bodies<'a>(
    draws: &'a [AmbientDraw],
    pools: &BTreeMap<AmbientKind, ModelId>,
) -> impl Iterator<Item = Body<'a>> {
    draws.iter().filter_map(|draw| {
        let [x, y, _] = draw.instance.from.origin;
        let place = Transform {
            xy: [x, y],
            facing: draw.instance.from.facing,
        };
        Some(Body {
            key: InstanceKey {
                slot: draw.prop,
                generation: AMBIENT_INSTANCE_GENERATION,
            },
            part: AMBIENT_INSTANCE_PART,
            model: *pools.get(&draw.kind)?,
            offscreen: false,
            bracket: [place; 2],
            instance: draw.instance,
            palette: &draw.pose,
            look: None,
            style: Default::default(),
        })
    })
}

/// The models of those of `kinds` that have no pool yet. One is made from the files of its model,
/// even if another kind of the same model has long been there.
pub(crate) fn unbuilt(
    kinds: impl Iterator<Item = AmbientKind>,
    pools: &BTreeMap<AmbientKind, ModelId>,
) -> impl Iterator<Item = Link<Model>> {
    let unbuilt = kinds.filter(|kind| !pools.contains_key(kind));
    unbuilt.map(|kind| kind.model)
}

impl GpuScene {
    fn is_ambient_settled(&self, kind: &AmbientKind) -> bool {
        self.ambient_models.contains_key(kind) || self.refused_ambient.stands(kind, self.room())
    }

    /// Whether all that moves by itself on the map of a match is on the GPU, as far as there is room.
    /// It waits for the map, which it would take the room of, and without which it is on nothing.
    pub(crate) fn has_ambient(&self, client: &Client) -> bool {
        let mut kinds = client.ambient().bodies();
        !self.world_admitted || kinds.all(|kind| self.is_ambient_settled(&kind))
    }

    /// Admit it as far as `budget` goes. The first flag is false while any is left to do, the second
    /// true when one was added.
    pub(crate) fn admit_ambient(
        &mut self,
        client: &Client,
        (pack, assets): (&Pack, &Assets),
        budget: &mut TransitionBudget,
        residency_failures: &mut u64,
    ) -> Result<(bool, bool), PresentError> {
        if self.has_ambient(client) {
            return Ok((true, false));
        }
        let (mut done, mut mutated) = (true, false);
        for kind in client.ambient().bodies() {
            if self.is_ambient_settled(&kind) {
                continue;
            }
            if budget.exhausted() {
                return Ok((false, mutated));
            }
            let before_bytes = self.renderer.resident_bytes();
            if self.admit_ambient_kind(pack, assets, kind, residency_failures)? {
                mutated = true;
                let delta = self.renderer.resident_bytes().saturating_sub(before_bytes);
                budget.charge(delta.max(1), 1);
            } else if !self.is_ambient_settled(&kind) {
                done = false;
            }
        }
        Ok((done, mutated))
    }

    fn admit_ambient_kind(
        &mut self,
        pack: &Pack,
        assets: &Assets,
        kind: AmbientKind,
        residency_failures: &mut u64,
    ) -> Result<bool, PresentError> {
        let spec = ModelPoolSpec {
            identity: identity(pack.graph(), &kind),
            link: kind.model,
            material: None,
            is_faint: false,
            skin: kind.skin,
            mask: Some(kind.mask),
            capacity: kind.count as usize,
        };
        let model = kind.model;
        match self.admit_model(pack, assets, spec, residency_failures)? {
            ModelAdmission::Pending => return Ok(false),
            ModelAdmission::Refused(room) => {
                if self.refused_ambient.refuse(kind, room) {
                    tracing::warn!(?model, room, "no room for what moves on the map by itself");
                }
                return Ok(false);
            }
            ModelAdmission::Broken => {
                self.refused_ambient.give_up(kind);
                tracing::warn!(?model, "a model that moves on the map by itself is broken");
                return Ok(false);
            }
            ModelAdmission::Empty => {
                self.refused_ambient.give_up(kind);
                return Ok(false);
            }
            ModelAdmission::Resident(resident) => {
                self.refused_ambient.forget(&kind);
                self.ambient_models.insert(kind, resident);
            }
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_files_of_a_model_stay_for_a_kind_of_it_that_is_not_there_yet() {
        let [frog, fish] = [[1; 16], [2; 16]].map(Link::<Model>::from_digest);
        let kind = |model, skin| AmbientKind {
            model,
            skin,
            mask: 1,
            count: 4,
        };
        let known = [kind(frog, 0), kind(frog, 1), kind(fish, 0)];
        let pools = BTreeMap::from([(known[0], ModelId::new(0)), (known[2], ModelId::new(1))]);
        assert_eq!(
            unbuilt(known.into_iter(), &pools).collect::<Vec<_>>(),
            [frog]
        );
    }
}
