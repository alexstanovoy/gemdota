//! Moves the face of whoever speaks, in the world and on the portrait. A line is heard a little
//! after it was mixed, so a face follows what had been mixed by the last frame.
use crate::hydrate::{self, HydrationErrors};
use dotaoss_proto::EntityId;
use gemdota2_anim::{
    PoseValue,
    face::{FacePose, FaceRig},
    gpu::MorphPage,
};
use gemdota2_assets::{AssetState, Assets, Link, Model, Pack};
use gemdota2_audio::Subject;
use gemdota2_draw::{ActorDraw, FACE_REACH, FaceOffset};
use gemdota2_engine::api::Soundtrack;
use std::collections::{BTreeMap, btree_map::Entry};

/// The face of one mesh: the rules that weigh its shapes, and where each shape moves a vertex.
pub(crate) struct Piece {
    pub rig: FaceRig,
    pub shapes: MorphPage,
}

/// The faces of the models that have spoken, piece by piece in the order their vertices are
/// numbered. A model without one has no pieces.
#[derive(Default)]
pub(crate) struct Faces {
    models: BTreeMap<Link<Model>, Vec<Piece>>,
    /// What a test holds in the place of every face that speaks.
    #[cfg(any(test, feature = "snapshot"))]
    pub mask: Option<Vec<FaceOffset>>,
}

/// What is being said, and by whom it can be seen.
pub(crate) struct Speech<'a> {
    pub track: &'a Soundtrack,
    pub pack: &'a Pack,
    pub assets: &'a Assets,
    pub errors: &'a mut HydrationErrors,
}

impl Faces {
    /// Hold the face of `actor` as the line `speaker` is saying has it.
    pub fn speak(&mut self, speech: &mut Speech<'_>, speaker: EntityId, actor: &mut ActorDraw) {
        let subject = Soundtrack::emitter(speaker, 0).subject;
        if !actor.is_hero || !speech.track.speaks(subject) {
            return;
        }
        let pieces = match self.models.entry(actor.model) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(unknown) => {
                let key = speech.pack.key(actor.model);
                let Some(AssetState::Ready(model)) = key.map(|key| speech.assets.get(key)) else {
                    return;
                };
                unknown.insert(hydrate::face(model).unwrap_or_else(|_| {
                    speech.errors.rig = speech.errors.rig.saturating_add(1);
                    Vec::new()
                }))
            }
        };
        let mut face = Vec::new();
        for piece in pieces.iter() {
            let Some(moved) = piece.follow(speech.track, subject) else {
                speech.errors.rig = speech.errors.rig.saturating_add(1);
                return;
            };
            face.extend(moved);
        }
        #[cfg(any(test, feature = "snapshot"))]
        let face = self.mask.clone().unwrap_or(face);
        if face.iter().any(|offset| *offset != FaceOffset::default()) {
            actor.face = face;
        }
    }
}

impl Piece {
    /// Where the line that is sounding holds every vertex of this piece.
    fn follow(&self, track: &Soundtrack, subject: Subject) -> Option<Vec<FaceOffset>> {
        let mut pose = FacePose::new(&self.rig);
        track
            .sample_face(subject, track.phonemes(), None, &mut pose)
            .ok()?;
        let vertices = 0..self.shapes.vertices();
        vertices
            .map(|vertex| offset(&self.shapes, vertex, pose.weights()))
            .collect()
    }
}

/// How far these weights move one vertex. Shapes add up, and a renderer takes no more than its
/// reach.
fn offset(shapes: &MorphPage, vertex: u32, weights: &[PoseValue]) -> Option<FaceOffset> {
    let [position, normal] = shapes.delta(vertex, weights).ok()?;
    let [x, y, z, _] = position.map(|axis| axis.clamp(-FACE_REACH, FACE_REACH));
    Some(FaceOffset {
        position: [x, y, z],
        normal: [normal[0], normal[1], normal[2]],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_anim::gpu::Contribution;

    #[test]
    fn shapes_that_add_up_beyond_the_reach_of_a_face_stop_at_it() {
        let shape = |flex| Contribution {
            vertex: 0,
            flex,
            position: [20 << 16, -20 << 16, 1 << 16],
            normal: [0.; 3],
        };
        let shapes = MorphPage::new(1, 2, [shape(0), shape(1)]).expect("two shapes of a vertex");
        let whole = [PoseValue(1 << 16); 2];
        let moved = offset(&shapes, 0, &whole).expect("a vertex of the face");
        assert_eq!(moved.position, [FACE_REACH, -FACE_REACH, 2 << 16]);
    }
}
