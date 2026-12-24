//! Moves the faces of all who are drawn, in the world and on portraits: their animations move them,
//! and what they say moves their lips. A portrait plays a scene of its own over that, and blinks and
//! smiles by it. A line is heard a little after it was mixed, so a face follows what had been mixed
//! by the last frame.
use dotaoss_proto::EntityId;
use gemdota2_anim::{
    AnimState, PoseValue,
    face::{FacePose, FaceRig, Flex, Scene, SceneControl, SceneMove},
    gpu::MorphPage,
};
use gemdota2_assets::Expression;
use gemdota2_draw::{ActorDraw, FACE_REACH, FaceOffset};
use gemdota2_engine::api::Soundtrack;

/// The face of one mesh: the rules that weigh its shapes, and where each shape moves a vertex.
/// Those of a model go in the order its vertices are numbered.
pub(crate) struct Piece {
    pub rig: FaceRig,
    pub shapes: MorphPage,
}

/// Whose voice may be on a face.
#[derive(Clone, Copy)]
pub(crate) struct Voice<'a> {
    pub track: &'a Soundtrack,
    pub speaker: EntityId,
}

/// What moves a face, each over what is before it.
#[derive(Clone, Copy, Default)]
pub(crate) struct Mover<'a> {
    pub body: Option<AnimState<'a>>,
    /// The scene it plays by itself, and the seconds for which it has.
    pub scene: Option<(&'a Scene, f32)>,
    pub voice: Option<Voice<'a>>,
}

/// The scene of an expression as it is cooked. None if it has a number that is none.
pub(crate) fn scene(expression: &Expression) -> Option<Scene> {
    let moves = expression.moves.iter().map(|part| SceneMove {
        span: part.span,
        ramp: &part.ramp,
        controls: part.controls.iter().map(|control| SceneControl {
            name: &control.name,
            range: control.range,
            keys: &control.keys,
        }),
    });
    Scene::new(expression.looping, moves)
}

#[derive(Default)]
pub(crate) struct Faces {
    /// Whether one could not be held as it should, which is told once.
    has_failed: bool,
    /// What a test holds in the place of every face that moves.
    #[cfg(any(test, feature = "snapshot"))]
    pub mask: Option<Vec<FaceOffset>>,
    /// Whether a test has all faces do nothing by themselves, to see what a voice does alone.
    #[cfg(any(test, feature = "snapshot"))]
    pub are_still: bool,
}

impl Faces {
    /// Hold the `face` of `actor` as `mover` has it.
    pub fn hold(&mut self, face: &[Piece], mover: Mover<'_>, actor: &mut ActorDraw) {
        let voice = mover.voice;
        let mover = Mover {
            voice: voice.filter(|voice| voice.track.speaks(voice.subject())),
            ..mover
        };
        #[cfg(any(test, feature = "snapshot"))]
        let mover = Mover {
            scene: mover.scene.filter(|_| !self.are_still),
            ..mover
        };
        let mut poses = Vec::with_capacity(face.len());
        for piece in face {
            let Some(pose) = piece.pose(mover) else {
                self.fail("the rules of its model do not hold");
                return;
            };
            poses.push((piece, pose));
        }
        if poses
            .iter()
            .all(|(piece, pose)| piece.shapes.is_still(pose.weights()))
        {
            return;
        }
        let vertices = poses.iter().flat_map(|(piece, pose)| {
            let vertices = 0..piece.shapes.vertices();
            vertices.map(|vertex| offset(&piece.shapes, vertex, pose.weights()))
        });
        let Some(moved) = vertices.collect::<Option<Vec<_>>>() else {
            self.fail("its shapes move it out of all bounds");
            return;
        };
        #[cfg(any(test, feature = "snapshot"))]
        let moved = self.mask.clone().unwrap_or(moved);
        if moved.iter().any(|offset| *offset != FaceOffset::default()) {
            actor.face = moved;
        }
    }

    /// Leaves a face as it is modelled.
    fn fail(&mut self, cause: &str) {
        if !std::mem::replace(&mut self.has_failed, true) {
            tracing::warn!(cause, "a face stays still");
        }
    }
}

impl Voice<'_> {
    fn subject(&self) -> gemdota2_audio::Subject {
        Soundtrack::emitter(self.speaker, 0).subject
    }
}

impl Piece {
    fn pose(&self, mover: Mover<'_>) -> Option<FacePose<'_>> {
        let body = mover.body.map(|state| self.rig.animated(state));
        let mut pose = FacePose::new(&self.rig);
        let play = |apply: &mut dyn FnMut(Flex)| {
            if let Some((scene, seconds)) = mover.scene {
                scene.play(seconds, apply);
            }
        };
        pose.sample(body.as_deref(), play).ok()?;
        if let Some(voice) = mover.voice {
            let own = pose.controllers().to_vec();
            let track = voice.track;
            track
                .sample_face(voice.subject(), track.phonemes(), Some(&own), &mut pose)
                .ok()?;
        }
        Some(pose)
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
