//! What moves on a map by itself: its wildlife, its banners and the plants on its water. A match
//! knows nothing of it, so all of it follows from the moment of the match alone. Whoever comes to
//! the same moment twice, or by another way, sees the same.
use crate::{
    fog::FogGrid,
    hydrate::{Hydrated, sequence_graph},
    view::Frustum,
};
use dotaoss_proto::MapId;
use gemdota_anim::{Age, BoneMatrices, PoseInputs, PoseSampler, SequenceGraph, SequenceId, Weight};
use gemdota_assets::{AMBIENT_PHASES, AmbientProp, AssetState, Assets, MapFrame, Pack, World};
use gemdota_draw::{AmbientDraw, AmbientKind, Bone, Instance, Transform};
use glam::{Mat4, Quat, Vec3};
use std::{collections::BTreeMap, sync::Arc};

/// How far a shadow or a mirror image reaches from what casts it: that much of what is out of sight
/// is drawn still.
const CASTS_WITHIN: f32 = 512.0;
/// One unit of the map: its places are whole numbers with 16 bits of fraction.
const Q16: f32 = 65536.0;

/// What is looked at, and when.
#[derive(Clone, Copy)]
pub struct AmbientView<'a> {
    pub map: MapId,
    pub game_micros: i64,
    pub is_night: bool,
    pub frustum: &'a Frustum,
    pub fog: &'a FogGrid,
    /// What the fog lies over. None where there is none.
    pub bounds: Option<[f32; 4]>,
}

#[derive(Clone, Debug)]
struct Prop {
    /// Its number among those of the map.
    number: u32,
    instance: Instance,
    /// From the space of its model into that of the match.
    placed: Mat4,
    phase: u8,
    by_day: bool,
    by_night: bool,
    in_fog: bool,
}

impl Prop {
    /// None for one that is never to be seen.
    fn of(number: u32, own: &AmbientProp, offset_q16: [i32; 2]) -> Option<Self> {
        if !own.by_day && !own.by_night {
            return None;
        }
        let place = &own.place;
        let [x, y, z] = place.origin_q16;
        let [east, north] = offset_q16;
        let origin = [x.saturating_add(east), y.saturating_add(north), z];
        let at = Transform {
            origin,
            facing: 0,
            rotation: place.rotation,
            scale: place.scale,
        };
        Some(Self {
            number,
            instance: Instance {
                from: at,
                to: at,
                radius: place.radius,
                tint: place.tint,
                cut: None,
            },
            placed: Mat4::from_scale_rotation_translation(
                Vec3::splat(place.scale),
                turn_of(place.rotation),
                Vec3::from_array(origin.map(|axis| axis as f32 / Q16)),
            ),
            phase: own.phase,
            by_day: own.by_day,
            by_night: own.by_night,
            in_fog: own.in_fog,
        })
    }

    /// Whether any of it may be in view, wherever it is off to.
    fn may_show(&self, view: &AmbientView<'_>) -> bool {
        let is_its_time = if view.is_night {
            self.by_night
        } else {
            self.by_day
        };
        let around = f32::from(self.instance.radius) + CASTS_WITHIN;
        is_its_time && view.frustum.sees(self.placed.w_axis.truncate(), around)
    }

    /// Whether its viewer sees the place where it is, `off` from the one it was put at.
    fn is_disclosed(&self, view: &AmbientView<'_>, off: Vec3) -> bool {
        let Some(bounds) = view.bounds.filter(|_| !self.in_fog) else {
            return true;
        };
        let at = self.placed.transform_point3(off);
        view.fog.shows(bounds, [at.x, at.y])
    }
}

/// The props that play the same clip with the same body.
#[derive(Clone, Debug)]
struct Kind {
    drawn: AmbientKind,
    sequence: u16,
    bone: u16,
    clip: Option<Clip>,
    props: Vec<Prop>,
}

#[derive(Clone)]
struct Clip {
    graph: Arc<SequenceGraph>,
    sequence: SequenceId,
    span_micros: i64,
}

impl std::fmt::Debug for Clip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut shown = f.debug_struct("Clip");
        shown.field("sequence", &self.sequence);
        shown
            .field("span_micros", &self.span_micros)
            .finish_non_exhaustive()
    }
}

/// How the props that began at the same part of a clip are this moment.
#[derive(Clone)]
struct Pose {
    bones: Arc<[Bone]>,
    /// Where most of the body is, in the space of the model.
    body: Vec3,
}

impl Clip {
    fn of(graph: Arc<SequenceGraph>, sequence: u16) -> Option<Self> {
        let (sequence, _) = graph.sequences().nth(usize::from(sequence))?;
        let span = graph.duration(sequence, &PoseInputs::new(&graph))?;
        // The first pose reads all of the clip, which is not to happen while a frame is made.
        graph.pose(sequence, Age::ZERO, true)?;
        Some(Self {
            graph,
            sequence,
            span_micros: i64::from(span.0).max(1),
        })
    }

    /// How far into the clip those of a phase are.
    fn elapsed(&self, game_micros: i64, phase: u8) -> Option<Age> {
        let ahead = self.span_micros * i64::from(phase) / i64::from(AMBIENT_PHASES);
        let into = game_micros
            .rem_euclid(self.span_micros)
            .checked_add(ahead)?;
        Age::from_micros((into % self.span_micros) as u64)
    }
}

/// Works out the poses of one clip, each once however many props share it.
struct Posing<'a> {
    clip: &'a Clip,
    bone: usize,
    inputs: PoseInputs,
    sampler: PoseSampler<'a>,
    bones: BoneMatrices,
    game_micros: i64,
    poses: [Option<Pose>; AMBIENT_PHASES as usize],
}

impl<'a> Posing<'a> {
    fn new(clip: &'a Clip, bone: u16, game_micros: i64) -> Self {
        let graph = &*clip.graph;
        Self {
            clip,
            bone: usize::from(bone),
            inputs: PoseInputs::new(graph),
            sampler: PoseSampler::new(graph),
            bones: BoneMatrices::new(graph),
            game_micros,
            poses: [const { None }; AMBIENT_PHASES as usize],
        }
    }

    fn at(&mut self, phase: u8) -> Option<Pose> {
        let slot = usize::from(phase);
        if self.poses.get(slot)?.is_none() {
            self.poses[slot] = self.pose(phase);
        }
        self.poses[slot].clone()
    }

    fn pose(&mut self, phase: u8) -> Option<Pose> {
        let Clip {
            graph, sequence, ..
        } = self.clip;
        let elapsed = self.clip.elapsed(self.game_micros, phase)?;
        let cycle = elapsed.cycle(graph.duration(*sequence, &self.inputs)?, true);
        self.sampler.reset();
        self.sampler
            .layer(*sequence, cycle, Weight::ONE, &self.inputs)
            .ok()?;
        self.bones.solve(graph, self.sampler.local()).ok()?;
        let palette = self.bones.palette().iter().map(Mat4::to_cols_array_2d);
        let bones = palette.map(|bone| Bone::from_columns(bone).ok());
        Some(Pose {
            bones: bones.collect::<Option<_>>()?,
            body: self.bones.model().get(self.bone)?.w_axis.truncate(),
        })
    }
}

/// None at all, which a file may have, turns nothing.
fn turn_of(rotation: [f32; 4]) -> Quat {
    let turn = Quat::from_array(rotation);
    let is_one = turn.length_squared().is_normal();
    if is_one {
        turn.normalize()
    } else {
        Quat::IDENTITY
    }
}

/// All that moves by itself on the map a match is on.
#[derive(Clone, Debug, Default)]
pub struct Ambient {
    map: Option<MapId>,
    kinds: Vec<Kind>,
}

impl Ambient {
    pub(crate) fn is_of(&self, map: MapId) -> bool {
        self.map == Some(map)
    }

    /// Forgets all of it but that of `map`. It has to join again to come back.
    pub(crate) fn leave_unless(&mut self, map: Option<MapId>) {
        if self.map != map {
            *self = Self::default();
        }
    }

    /// Takes over what `world` has instead of what the last map did.
    pub(crate) fn join(&mut self, map: MapId, world: &World) {
        let offset_q16 = world.map_frame.map_or([0, 0], MapFrame::sim_offset_q16);
        *self = Self::of(map, &world.ambient, offset_q16);
    }

    /// That of a map with these props, none of whose clips have come yet.
    #[must_use]
    pub fn of(map: MapId, props: &[AmbientProp], offset_q16: [i32; 2]) -> Self {
        let mut kinds: BTreeMap<_, Vec<Prop>> = BTreeMap::new();
        for (number, own) in (0_u32..).zip(props) {
            let look = (own.model, own.skin, own.mask);
            let props = kinds.entry((look, own.sequence, own.bone)).or_default();
            props.extend(Prop::of(number, own, offset_q16));
        }
        kinds.retain(|_, props| !props.is_empty());
        let mut counts: BTreeMap<_, u32> = BTreeMap::new();
        for ((look, ..), props) in &kinds {
            *counts.entry(*look).or_default() += props.len() as u32;
        }
        let kinds = kinds
            .into_iter()
            .map(|((look, sequence, bone), props)| Kind {
                drawn: AmbientKind {
                    model: look.0,
                    skin: look.1,
                    mask: look.2,
                    count: counts[&look],
                },
                sequence,
                bone,
                clip: None,
                props,
            });
        Self {
            map: Some(map),
            kinds: kinds.collect(),
        }
    }

    /// Reads the clips that have come since the last time. Whether there were any.
    pub(crate) fn wake(&mut self, hydrated: &mut Hydrated, pack: &Pack, assets: &Assets) -> bool {
        let mut woke = false;
        for kind in self.kinds.iter_mut().filter(|kind| kind.clip.is_none()) {
            let model = pack.key(kind.drawn.model).map(|key| assets.get(key));
            let Some(AssetState::Ready(model)) = model else {
                continue;
            };
            let graph = sequence_graph(hydrated, pack, assets, model);
            let graph = graph.filter(|graph| graph.bind_pose().len() == model.bones.len());
            kind.clip = graph.and_then(|graph| Clip::of(graph, kind.sequence));
            woke |= kind.clip.is_some();
        }
        woke
    }

    /// The bodies that all of it is drawn with, each once, and whether any with it is awake.
    pub fn kinds(&self) -> impl Iterator<Item = (AmbientKind, bool)> + '_ {
        let alike = self.kinds.chunk_by(|one, next| one.drawn == next.drawn);
        alike.map(|alike| {
            let is_awake = alike.iter().any(|kind| kind.clip.is_some());
            (alike[0].drawn, is_awake)
        })
    }

    /// The bodies that what is awake is drawn with, each once.
    pub fn bodies(&self) -> impl Iterator<Item = AmbientKind> + '_ {
        let awake = self.kinds().filter(|(_, is_awake)| *is_awake);
        awake.map(|(kind, _)| kind)
    }

    /// All of it but the props that `leaves` picks by their numbers in [`World::ambient`].
    #[cfg(feature = "snapshot")]
    #[must_use]
    pub fn without(&self, leaves: impl Fn(u32) -> bool) -> Self {
        let mut rest = self.clone();
        for kind in &mut rest.kinds {
            kind.props.retain(|own| !leaves(own.number));
        }
        rest
    }

    /// Those that may be in view as they are at that moment, in the order of the map.
    #[must_use]
    pub fn draws(&self, view: &AmbientView<'_>) -> Vec<AmbientDraw> {
        let mut draws = Vec::new();
        if self.map != Some(view.map) {
            return draws;
        }
        for kind in &self.kinds {
            let Some(clip) = &kind.clip else { continue };
            let mut seen = kind.props.iter().filter(|prop| prop.may_show(view));
            let Some(first) = seen.next() else { continue };
            let mut posing = Posing::new(clip, kind.bone, view.game_micros);
            for prop in std::iter::once(first).chain(seen) {
                let Some(pose) = posing.at(prop.phase) else {
                    continue;
                };
                if prop.is_disclosed(view, pose.body) {
                    draws.push(AmbientDraw {
                        prop: prop.number,
                        kind: kind.drawn,
                        instance: prop.instance,
                        pose: pose.bones,
                    });
                }
            }
        }
        draws.sort_unstable_by_key(|draw| draw.prop);
        draws
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hydrate::synthetic_graph;
    use dotaoss_proto::{Angle, Fixed, Vec2};
    use gemdota_assets::{Link, StaticPropInstance};
    use gemdota_engine::api::{Camera, WorldPoint};

    const MAP: MapId = MapId(7);
    const SECOND: i64 = 1_000_000;

    /// One that was put `x` units east of the middle of the map.
    fn prop(x: i32, reach: u16) -> AmbientProp {
        AmbientProp {
            model: Link::from_digest([7; 16]),
            skin: 0,
            mask: 1,
            sequence: 0,
            bone: 0,
            phase: 0,
            place: StaticPropInstance {
                origin_q16: [x << 16, 0, 0],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: 1.0,
                radius: reach,
                tint: [1.0; 4],
            },
            by_day: true,
            by_night: true,
            in_fog: true,
        }
    }

    /// A clip of two seconds.
    fn clip() -> Clip {
        let graph = synthetic_graph(&[("swim", "ACT_DOTA_IDLE", 61, true)]);
        Clip::of(Arc::new(graph), 0).unwrap()
    }

    /// Those of a map whose clips have all come.
    fn awake(props: &[AmbientProp]) -> Ambient {
        let mut ambient = Ambient::of(MAP, props, [0, 0]);
        for kind in &mut ambient.kinds {
            kind.clip = Some(clip());
        }
        ambient
    }

    /// What a camera over the middle of the map has in view.
    fn frustum() -> Frustum {
        let eye = WorldPoint::at(Vec2::from_ints(0, -600), Fixed::from_int(1_039));
        let (north, down) = (Angle { brads: 16_384 }, Angle { brads: 54_613 });
        Frustum::of(&Camera::new(eye, north, down, [1280, 720], 686).unwrap())
    }

    fn seen(ambient: &Ambient, change: impl FnOnce(&mut AmbientView<'_>)) -> Vec<AmbientDraw> {
        let mut view = AmbientView {
            map: MAP,
            game_micros: 0,
            is_night: false,
            frustum: &frustum(),
            fog: &FogGrid::new(4),
            bounds: None,
        };
        change(&mut view);
        ambient.draws(&view)
    }

    fn numbers(draws: &[AmbientDraw]) -> Vec<u32> {
        draws.iter().map(|draw| draw.prop).collect()
    }

    #[test]
    fn a_clip_goes_on_from_its_phase_before_the_horn_as_after_it() {
        let clip = clip();
        let length = clip.span_micros;
        let into = |micros, phase| clip.elapsed(micros, phase).unwrap().micros() as i64;
        assert_eq!(into(0, 0), 0);
        assert_eq!(into(length + 5, 0), 5);
        assert_eq!(into(-5, 0), length - 5);
        assert_eq!(into(0, AMBIENT_PHASES / 2), length / 2);
        assert_eq!(into(length - 5, AMBIENT_PHASES / 2), length / 2 - 5);
    }

    #[test]
    fn a_place_or_a_turn_that_no_map_has_is_none_to_fail_at() {
        for part in [0.0, f32::MIN_POSITIVE, f32::MAX] {
            let mut lost = prop(0, 100);
            lost.place.origin_q16 = [i32::MAX, i32::MIN, 0];
            lost.place.rotation = [part; 4];
            let own = Prop::of(0, &lost, [i32::MAX, i32::MIN]).unwrap();
            assert_eq!(own.instance.from.origin, [i32::MAX, i32::MIN, 0]);
            let up = own.placed.transform_vector3(Vec3::Z);
            assert_eq!(up, Vec3::Z, "it stands as it was made: {own:?}");
        }
    }

    #[test]
    fn it_leaves_with_its_map_and_stays_for_the_same() {
        let mut ambient = awake(&[prop(0, 100)]);
        ambient.leave_unless(Some(MAP));
        assert_eq!(ambient.bodies().count(), 1);
        assert!(ambient.is_of(MAP));
        ambient.leave_unless(Some(MapId(8)));
        assert_eq!(ambient.kinds().count(), 0);
        assert!(!ambient.is_of(MAP));
    }

    #[test]
    fn a_kind_is_known_before_its_clip_comes() {
        let dressed = AmbientProp {
            skin: 1,
            ..prop(0, 100)
        };
        let mut ambient = Ambient::of(MAP, &[prop(0, 100), dressed, prop(9, 100)], [0, 0]);
        ambient.kinds[1].clip = Some(clip());
        let known = ambient.kinds();
        let known: Vec<_> = known
            .map(|(kind, is_awake)| (kind.skin, kind.count, is_awake))
            .collect();
        assert_eq!(known, [(0, 2, false), (1, 1, true)]);
        assert_eq!(
            ambient.bodies().map(|kind| kind.skin).collect::<Vec<_>>(),
            [1]
        );
    }

    #[test]
    fn what_wanders_far_shows_though_its_place_is_out_of_view() {
        let ambient = awake(&[prop(9_000, 100), prop(9_000, 9_000), prop(0, 100)]);
        assert_eq!(numbers(&seen(&ambient, |_| {})), [1, 2]);
    }

    #[test]
    fn each_keeps_its_hours_and_one_without_any_never_shows() {
        let hours = [(true, false), (false, true), (true, true), (false, false)];
        let props = hours.map(|(by_day, by_night)| AmbientProp {
            by_day,
            by_night,
            ..prop(0, 100)
        });
        let ambient = awake(&props);
        assert_eq!(numbers(&seen(&ambient, |_| {})), [0, 2]);
        assert_eq!(
            numbers(&seen(&ambient, |view| view.is_night = true)),
            [1, 2]
        );
    }

    #[test]
    fn only_what_keeps_out_of_the_fog_is_hidden_by_it() {
        let shy = AmbientProp {
            in_fog: false,
            ..prop(0, 100)
        };
        let ambient = awake(&[shy, prop(0, 100)]);
        // Nobody has seen anything yet.
        let fogged = |view: &mut AmbientView<'_>| view.bounds = Some([-500.0, -500.0, 1e3, 1e3]);
        assert_eq!(numbers(&seen(&ambient, |_| {})), [0, 1]);
        assert_eq!(numbers(&seen(&ambient, fogged)), [1]);
    }

    #[test]
    fn those_of_one_phase_share_a_pose() {
        let late = AmbientProp {
            phase: 3,
            ..prop(0, 100)
        };
        let draws = seen(&awake(&[prop(0, 100), late, prop(50, 100)]), |_| {});
        assert!(Arc::ptr_eq(&draws[0].pose, &draws[2].pose));
        assert!(!Arc::ptr_eq(&draws[0].pose, &draws[1].pose));
    }

    #[test]
    fn a_moment_looks_the_same_whatever_was_looked_at_before() {
        let ambient = awake(&[prop(0, 100)]);
        let at = |micros| seen(&ambient, |view| view.game_micros = micros);
        let first = at(SECOND);
        at(90 * SECOND);
        at(-SECOND);
        assert!(at(SECOND) == first);
    }

    #[test]
    fn nothing_of_a_map_shows_on_another() {
        let ambient = awake(&[prop(0, 100)]);
        assert!(seen(&ambient, |view| view.map = MapId(8)).is_empty());
    }
}
