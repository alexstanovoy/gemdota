//! What plays on the bodies of portraits, such as the glow of their eyes. It is drawn with them,
//! apart from the world.
use crate::{
    PortraitAnim, cast,
    effects::{ParticleRenderSink, render_sim_into},
    hydrate::{self, Anchor, AnchorPlace, AttachedEffect, Hydrated},
};
use gemdota_assets::{Assets, NamedParticle, Pack};
use gemdota_draw::{ParticleFrame, ResidencyKey};
use gemdota_gpu_types::GameTime;
use gemdota_particles::{
    ControlPoint, ControlPoints, CpuParticleSim, EffectId, Quat, Start, Vec3, gpu::State,
};
use glam::Mat4;
use std::{collections::BTreeMap, sync::Arc};

/// The points a system of stock names for a body that has it on.
const CONFIG: &str = "preview";
/// How long the effects of a portrait that was there all along have played when it is first seen, which
/// is longer than any of them takes to settle.
const HEAD_START_MICROS: i64 = 1_500_000;
/// How many frames after a cut in time the interface may take to have all panels up that belong there.
const FRAMES_TO_LAY_OUT: u32 = 4;

/// The moment that is shown, and what of time it belongs to.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Moment {
    pub micros: i64,
    /// Another one begins with every cut in time. None out of a match.
    pub timeline: Option<u64>,
    /// The timeline begins amid a match that went on before, as after seeking in a recording.
    pub is_amid: bool,
}

/// A body in a panel, and what it does.
pub(crate) struct Body<'a> {
    pub panel: u32,
    /// Its place among the bodies in panels, which stays as it is when the interface gains a panel.
    pub place_in_line: usize,
    /// Whose it is.
    pub of: &'a str,
    pub anim: &'a PortraitAnim,
    /// From its model to the panel.
    pub place: Mat4,
    pub at: GameTime,
}

/// A system that a body in a panel has on.
pub(crate) struct Plays<'a> {
    pub system: &'a NamedParticle,
    /// Where its points are. None where the system itself says that.
    pub anchors: Option<Arc<[Anchor]>>,
}

/// A cut in time to where a match was going on already.
#[derive(Clone, Copy, Debug)]
struct Cut {
    micros: i64,
    /// Frames since then.
    frames: u32,
}

/// Whose body a panel shows, and since when each system has played on it.
#[derive(Debug, Default)]
struct Shown {
    of: String,
    since: BTreeMap<String, i64>,
}

struct Played {
    sim: CpuParticleSim,
    points: ControlPoints,
    anchors: Arc<[Anchor]>,
}

#[derive(Default)]
pub(crate) struct PortraitEffects {
    /// None of one that cannot be played.
    known: BTreeMap<String, Option<AttachedEffect>>,
    /// By panel and system.
    played: BTreeMap<(u32, String), Played>,
    /// By panel.
    shown: BTreeMap<u32, Shown>,
    timeline: Option<u64>,
    cut: Option<Cut>,
    pub draws_dropped: u64,
    /// Whether bodies are drawn alone.
    #[cfg(feature = "snapshot")]
    pub are_off: bool,
}

impl PortraitEffects {
    /// Forget those of panels that show no body any more.
    pub fn keep(&mut self, is_shown: impl Fn(u32) -> bool) {
        self.played.retain(|&(panel, _), _| is_shown(panel));
        self.shown.retain(|&panel, _| is_shown(panel));
    }

    /// Works out anew all that plays, as far as it has come by now.
    pub fn work_out_anew(&mut self) {
        self.played.clear();
    }

    /// Goes on to the moment of the next frame. After a cut in time every portrait begins anew.
    pub fn turn_to(&mut self, moment: Moment) {
        let before = std::mem::replace(&mut self.timeline, moment.timeline);
        if before != moment.timeline {
            self.played.clear();
            self.shown.clear();
            let cut = Cut {
                micros: moment.micros,
                frames: 0,
            };
            self.cut = moment.is_amid.then_some(cut);
        } else if let Some(cut) = &mut self.cut {
            cut.frames = cut.frames.saturating_add(1);
        }
    }

    /// Whether what comes up now is what time was cut to, rather than what came to be after.
    fn is_cut_to(&self, now_micros: i64) -> bool {
        self.cut
            .is_some_and(|cut| cut.micros == now_micros || cut.frames <= FRAMES_TO_LAY_OUT)
    }

    /// Notes what has begun to play on a body, and lets go of what does no more. All plays from its
    /// start once it is seen, but what a cut in time leads to has played all along.
    fn note(&mut self, effects: &[Plays<'_>], body: &Body<'_>, now_micros: i64) {
        let missed = if self.is_cut_to(now_micros) {
            HEAD_START_MICROS
        } else {
            0
        };
        let shown = self.shown.entry(body.panel).or_default();
        if shown.of != body.of {
            body.of.clone_into(&mut shown.of);
            shown.since.clear();
        }
        let plays = |path: &str| effects.iter().any(|effect| effect.system.path == path);
        shown
            .since
            .retain(|path, since| *since <= now_micros && plays(path));
        for Plays { system, .. } in effects {
            if !shown.since.contains_key(&system.path) {
                self.played.remove(&(body.panel, system.path.clone()));
                let since = now_micros - missed;
                shown.since.insert(system.path.clone(), since);
            }
        }
    }

    /// What of `effects` is seen on `body` now, which has nothing else about it.
    pub fn play(
        &mut self,
        known: (&Pack, &Assets),
        hydrated: &mut Hydrated,
        effects: &[Plays<'_>],
        body: &Body<'_>,
        now_micros: i64,
    ) -> ParticleFrame {
        self.played.retain(|(panel, path), _| {
            *panel != body.panel || effects.iter().any(|effect| effect.system.path == *path)
        });
        let mut frame = ParticleFrame::default();
        #[cfg(feature = "snapshot")]
        if self.are_off {
            return frame;
        }
        self.note(effects, body, now_micros);
        for effect in effects {
            self.play_one(known, hydrated, effect, body, now_micros, &mut frame);
        }
        frame
    }

    fn play_one(
        &mut self,
        (pack, assets): (&Pack, &Assets),
        hydrated: &mut Hydrated,
        effect: &Plays<'_>,
        body: &Body<'_>,
        now_micros: i64,
        frame: &mut ParticleFrame,
    ) {
        let Plays { system, anchors } = effect;
        if !self.known.contains_key(&system.path) {
            let (compiled, is_pending) =
                hydrate::compile_attached_effect(pack, assets, &system.path, hydrated);
            if is_pending {
                return;
            }
            if let Some(compiled) = &compiled {
                hydrated.keep_for_interface(&compiled.tree);
            }
            self.known.insert(system.path.clone(), compiled);
        }
        let Some(Some(compiled)) = self.known.get(&system.path) else {
            return;
        };
        let shown = self.shown.get(&body.panel);
        let since = shown.and_then(|shown| shown.since.get(&system.path));
        let since = since.copied().unwrap_or(now_micros);
        // One that has played for longer looks the same.
        let from = since.max(now_micros - HEAD_START_MICROS);
        let variation = variation(&system.path, body.place_in_line, since);
        let start = || Played::new(compiled, anchors.clone(), body, variation, from);
        let key = (body.panel, system.path.clone());
        let played = self.played.entry(key).or_insert_with(start);
        attach(&played.anchors, body, &mut played.points);
        let until = gemdota_particles::GameTime::from_micros(now_micros);
        // One that is too far behind to be caught up with starts anew.
        if played.sim.advance(until, &played.points).is_err() {
            *played = start();
            if played.sim.advance(until, &played.points).is_err() {
                return;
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
        frame.live_effects_digest = ResidencyKey::ZERO;
    }
}

/// Where the random numbers of an effect on a portrait start: elsewhere for each effect, for each body
/// beside another and for each time that it comes up. The number of its panel has no part in it, as that
/// tells how many were made before.
fn variation(system: &str, place_in_line: usize, since: i64) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&(place_in_line as u64).to_le_bytes());
    hasher.update(&since.to_le_bytes());
    hasher.update(system.as_bytes());
    let low = hasher.finalize().as_bytes()[..8].try_into();
    u64::from_le_bytes(low.expect("eight bytes"))
}

impl Played {
    fn new(
        compiled: &AttachedEffect,
        anchors: Option<Arc<[Anchor]>>,
        body: &Body<'_>,
        variation: u64,
        from: i64,
    ) -> Self {
        let named = || compiled.configs.get(CONFIG).cloned();
        let anchors = anchors
            .or_else(named)
            .unwrap_or_else(|| Arc::from([Anchor::ORIGIN]));
        let mut points = ControlPoints::default();
        attach(&anchors, body, &mut points);
        // Its configuration names every point it is given.
        points.complete();
        let id = EffectId::new(u64::from(body.panel) + 1).expect("one more than a panel");
        let start = Start {
            at: gemdota_particles::GameTime::from_micros(from),
            id,
            variation,
            held: true,
        };
        Self {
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
        AnchorPlace::Origin | AnchorPlace::Loose => body.place,
        AnchorPlace::Attachment(name) => {
            let attachment = graph.attachment(name).zip(bones.as_ref());
            let place = attachment
                .and_then(|(name, bones)| bones.attachment_world(graph, name, body.place));
            place.unwrap_or(body.place)
        }
        AnchorPlace::Bone(name) => {
            let bones = bones.as_ref();
            let bone = bones.and_then(|bones| cast::bone_of(graph, bones, name));
            bone.map_or(body.place, |bone| body.place * bone)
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
