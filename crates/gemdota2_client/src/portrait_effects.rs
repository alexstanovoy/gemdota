//! What plays on the bodies of portraits, such as the glow of their eyes. It is drawn with them,
//! apart from the world.
use crate::{
    PortraitAnim, cast,
    effects::{ParticleRenderSink, render_sim_into},
    hydrate::{self, Anchor, AnchorPlace, AttachedEffect, Hydrated},
};
use gemdota2_assets::{Assets, NamedParticle, Pack};
use gemdota2_draw::{ParticleFrame, ResidencyKey};
use gemdota2_gpu_types::GameTime;
use gemdota2_particles::{
    ControlPoint, ControlPoints, CpuParticleSim, EffectId, Quat, Start, Vec3, gpu::State,
};
use glam::Mat4;
use std::{collections::BTreeMap, sync::Arc};

/// The points a system of stock names for a body that has it on.
const CONFIG: &str = "preview";
/// How long an effect has played when it is first seen.
const HEAD_START_MICROS: i64 = 1_500_000;

/// A body in a panel, and what it does.
pub(crate) struct Body<'a> {
    pub panel: u32,
    pub anim: &'a PortraitAnim,
    /// From its model to the panel.
    pub place: Mat4,
    pub at: GameTime,
}

struct Played {
    path: String,
    sim: CpuParticleSim,
    points: ControlPoints,
    anchors: Arc<[Anchor]>,
}

#[derive(Default)]
pub(crate) struct PortraitEffects {
    /// None of one that cannot be played.
    known: BTreeMap<String, Option<AttachedEffect>>,
    /// By panel.
    played: BTreeMap<u32, Played>,
    pub draws_dropped: u64,
}

impl PortraitEffects {
    /// Forget those of panels that show no body any more.
    pub fn keep(&mut self, is_shown: impl Fn(u32) -> bool) {
        self.played.retain(|&panel, _| is_shown(panel));
    }

    /// What of `effect` is seen on `body` now.
    pub fn play(
        &mut self,
        (pack, assets): (&Pack, &Assets),
        hydrated: &mut Hydrated,
        effect: &NamedParticle,
        body: &Body<'_>,
        now_micros: i64,
    ) -> ParticleFrame {
        let mut frame = ParticleFrame::default();
        if !self.known.contains_key(&effect.path) {
            let (compiled, is_pending) =
                hydrate::compile_attached_effect(pack, assets, &effect.path, hydrated);
            if is_pending {
                return frame;
            }
            self.known.insert(effect.path.clone(), compiled);
        }
        let Some(Some(compiled)) = self.known.get(&effect.path) else {
            return frame;
        };
        let start = || Played::new(effect, compiled, body, now_micros);
        let played = match self.played.get_mut(&body.panel) {
            Some(played) if played.path == effect.path => played,
            _ => {
                self.played.insert(body.panel, start());
                let Some(played) = self.played.get_mut(&body.panel) else {
                    return frame;
                };
                played
            }
        };
        attach(&played.anchors, body, &mut played.points);
        let until = gemdota2_particles::GameTime::from_micros(now_micros + HEAD_START_MICROS);
        // One that time went back for, or too far ahead, starts anew.
        if played.sim.advance(until, &played.points).is_err() {
            *played = start();
            if played.sim.advance(until, &played.points).is_err() {
                return frame;
            }
        }
        let mut sink = ParticleRenderSink {
            state: &mut State::default(),
            birth_index: &mut Vec::new(),
            rows: &mut frame.rows,
            draws: &mut frame.draws,
            draws_dropped: &mut self.draws_dropped,
        };
        render_sim_into(&played.sim, &hydrated.particle_textures, &mut sink);
        for draw in &mut frame.draws {
            draw.draw.look.ignore_depth = true;
        }
        frame.live_effects_digest = ResidencyKey::ZERO;
        frame
    }
}

impl Played {
    fn new(effect: &NamedParticle, compiled: &AttachedEffect, body: &Body<'_>, now: i64) -> Self {
        let named = compiled.configs.get(CONFIG).cloned();
        let anchors = named.unwrap_or_else(|| Arc::from([Anchor::ORIGIN]));
        let mut points = ControlPoints::default();
        attach(&anchors, body, &mut points);
        // Its configuration names every point it is given.
        points.complete();
        let id = EffectId::new(u64::from(body.panel) + 1).expect("one more than a panel");
        let start = Start {
            at: gemdota2_particles::GameTime::from_micros(now),
            id,
            variation: id.get(),
            held: true,
        };
        Self {
            path: effect.path.clone(),
            sim: CpuParticleSim::new(Arc::clone(&compiled.tree.definition), start, &points),
            points,
            anchors,
        }
    }
}

fn attach(anchors: &[Anchor], body: &Body<'_>, points: &mut ControlPoints) {
    let graph = body.anim.animator.graph();
    let bones = cast::pose_bones(graph, &body.anim.animator, body.at);
    let place_of = |anchor: &Anchor| match &anchor.place {
        AnchorPlace::World => Mat4::IDENTITY,
        AnchorPlace::Origin => body.place,
        AnchorPlace::Attachment(name) => {
            let attachment = graph.attachment(name).zip(bones.as_ref());
            let place = attachment
                .and_then(|(name, bones)| bones.attachment_world(graph, name, body.place));
            place.unwrap_or(body.place)
        }
    };
    for anchor in anchors {
        let (_, rotation, position) = place_of(anchor).to_scale_rotation_translation();
        let rotation = Quat::from_array(rotation.to_array());
        let point = ControlPoint {
            pos: Vec3::from_array(position.to_array()) + rotation * anchor.offset,
            orientation: rotation * anchor.turn,
            ..ControlPoint::default()
        };
        points.set(anchor.point, point);
    }
}
