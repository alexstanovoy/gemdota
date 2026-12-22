//! Moves the face of whoever speaks, in the world and on the portrait. A line is heard a little
//! after it was mixed, so a face follows what had been mixed by the last frame.
use crate::hydrate::{self, HydrationErrors};
use dotaoss_proto::EntityId;
use gemdota2_anim::{
    face::{FacePose, FaceRig},
    gpu::MorphPage,
};
use gemdota2_assets::{AssetState, Assets, Link, Model, Pack};
use gemdota2_audio::Subject;
use gemdota2_draw::{ActorDraw, FaceOffset};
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
        let offset = |vertex| {
            let [position, normal] = self.shapes.delta(vertex, pose.weights()).ok()?;
            Some(FaceOffset {
                position: [position[0], position[1], position[2]],
                normal: [normal[0], normal[1], normal[2]],
            })
        };
        (0..self.shapes.vertices()).map(offset).collect()
    }
}
