//! Effects of the missiles in flight.

use super::{
    ControlPoint, ControlPoints, CpIndex, EffectBinding, EffectStage, FxEffectId, FxStart, FxVec3,
    LiveEffect, ParticleTree, Run, SystemDefinition,
    acts::{level_of, set_numbers},
    book::{Entry, Subject},
    facing_quat,
    flight::{Flight, HAND, LANDING, Sighting, place_unguided, tell_velocity},
    projectile_template_key,
    windup::Surroundings,
};
use crate::cast::{AttachmentPose, root_of};
use dotaoss_proto::{Angle, EntityId, Inflictor, ProjectileView, UnitView, Vec2 as FixedVec2};
use gemdota2_assets::{
    Trigger, UnitCombatMeta,
    dota_7029_constants::{ATTACK_ATTACHMENT, HIT_ATTACHMENT, SECOND_ATTACK_ATTACHMENT},
};
use gemdota2_engine::api::{GameTime, UnitSample, WorldFrame};
use glam::Vec2;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// How many seconds apart the snapshots are that a frame is between.
pub(super) fn snapshot_interval(frame: &WorldFrame<'_>) -> f32 {
    frame.snapshot_ticks() as f32 / f32::from(frame.rate().per_second())
}

impl EffectStage {
    /// Start an effect for each missile that has come into view and move the rest along. Returns
    /// the missiles in view.
    pub(super) fn sync_missiles(
        &mut self,
        figures: Figures<'_>,
        micros: i64,
    ) -> BTreeSet<EntityId> {
        // A missile that was not there on the frame before has flown no longer than since then.
        let since = self.last_sync.replace(micros).map(|last| micros - last);
        let since = since.filter(|since| *since >= 0);
        let mut in_view = BTreeSet::new();
        for missile in figures.around.frame.projectiles() {
            in_view.insert(missile.id);
            let seen = Missile {
                figures,
                missile,
                micros,
            };
            let own = self
                .active
                .iter_mut()
                .filter(|effect| effect.follows(missile.id));
            let mut is_known = false;
            for effect in own {
                seen.follow(effect);
                is_known = true;
            }
            if !is_known {
                self.start_missile(&seen, since);
            }
        }
        in_view
    }

    /// Starts every system of a missile.
    fn start_missile(&mut self, seen: &Missile<'_>, since: Option<i64>) {
        let missile = seen.missile;
        // An attack that carries an orb looks like the orb.
        let orb = missile
            .inflictor
            .is_none()
            .then(|| self.arms.orb_of(missile.id));
        let orb = orb.flatten().map(|orb| (orb, Trigger::Orb));
        let own = missile.inflictor.map(|by| {
            let on = if missile.homing {
                Trigger::Homing
            } else {
                Trigger::Flight
            };
            (by, on)
        });
        let Some((by, on)) = own.or(orb) else {
            let template = projectile_template_key(missile, seen.figures.around.frame);
            let tree = template.and_then(|key| self.unit_projectiles.get(key));
            if let Some(tree) = tree.cloned() {
                self.launch(seen, since, template, tree, None);
            }
            return;
        };
        let level = level_of(seen.figures.unit(missile.source), Some(by));
        for entry in self.missile_entries(by, on, level) {
            let drawn = Drawn {
                entry: &entry,
                level,
            };
            self.launch(seen, since, None, entry.tree.clone(), Some(drawn));
        }
    }

    fn launch(
        &mut self,
        seen: &Missile<'_>,
        since: Option<i64>,
        template: Option<&'static str>,
        tree: ParticleTree,
        drawn: Option<Drawn<'_>>,
    ) {
        let missile = seen.missile;
        let launched = if missile.homing {
            seen.launch_homing(since, &tree.definition, drawn)
        } else {
            drawn.and_then(|drawn| seen.launch_straight(drawn))
        };
        // Until it has moved there is no telling how fast it goes.
        let Some(Launched {
            path,
            launch,
            points,
            at,
        }) = launched
        else {
            return;
        };
        self.next_projectile_id = self.next_projectile_id.saturating_add(1);
        let Some(id) = FxEffectId::new((1_u64 << 62) | self.next_projectile_id) else {
            return;
        };
        let ability = missile.inflictor.and_then(|by| match by {
            Inflictor::Ability(ability) => Some(ability),
            _ => None,
        });
        let variation = (u64::from(missile.id.generation()) << 32) | u64::from(missile.id.index());
        self.push_live_effect(LiveEffect {
            ability,
            template,
            start: FxStart {
                at: GameTime::from_micros(at),
                id,
                variation,
                held: true,
            },
            tree,
            launch,
            points,
            binding: EffectBinding::Projectile {
                projectile_id: missile.id,
                path,
                #[cfg(test)]
                entry_number: drawn.map(|d| d.entry.number),
            },
            last_sync_micros: Some(seen.micros),
            run: Run::default(),
        });
    }

    /// What draws a missile of an ability or an item.
    fn missile_entries(&self, by: Inflictor, on: Trigger, level: Option<u8>) -> Vec<Arc<Entry>> {
        let entries = Subject::of(by).map_or(&[][..], |subject| self.book.of(on, subject));
        let entries = entries.iter().filter(|entry| entry.is_at(level));
        entries.cloned().collect()
    }
}

/// How a missile gets from where it is let go to where it ends.
#[derive(Clone, Copy, Debug)]
pub(super) enum Path {
    Homing(Homing),
    /// Straight on. Its system moves it by itself, and this is where it is by now, so far above the
    /// ground.
    Straight {
        place: FxVec3,
        lift: f32,
    },
}

/// What of an ability or an item draws a missile.
#[derive(Clone, Copy)]
struct Drawn<'a> {
    entry: &'a Entry,
    level: Option<u8>,
}

/// A missile that has just come into view.
struct Launched {
    path: Path,
    launch: Option<Box<ControlPoints>>,
    points: ControlPoints,
    at: i64,
}

/// A homing missile's flight and the units it goes between.
#[derive(Clone, Copy, Debug)]
pub(super) struct Homing {
    pub flight: Flight,
    /// Its thrower and the attachment it left. None for one that came from no hand.
    hand: Option<(EntityId, &'static str)>,
    target: Option<EntityId>,
    /// Some of its particles sit on the body of its target.
    covers_target: bool,
}

/// Where a unit was on the last frame that had it: its feet, and where it is hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Stance {
    pub ground: FxVec3,
    pub hit: FxVec3,
}

/// The units of a frame as they are drawn, for what leaves and meets their bodies.
#[derive(Clone, Copy)]
pub(super) struct Figures<'a> {
    pub around: Surroundings<'a>,
    pub combat_meta: &'a BTreeMap<String, UnitCombatMeta>,
}

impl<'a> Figures<'a> {
    pub fn unit(&self, id: Option<EntityId>) -> Option<&'a UnitView> {
        self.around.frame.unit(id?).map(|unit| unit.observation())
    }

    /// How large the model of a unit is, from one corner of the box around it to the opposite one.
    pub fn size(&self, id: Option<EntityId>) -> Option<f32> {
        let template = self.unit(id)?.template?;
        let meta = self.combat_meta.get(template.key()?)?;
        meta.model_diagonal.map(f32::from)
    }
}

impl Figures<'_> {
    /// Keep the points a homing missile's effect has on its thrower and its target with them,
    /// also when the missile is gone. A unit out of sight leaves its point where it is.
    pub fn tie(&self, homing: &Homing, points: &mut ControlPoints) {
        let in_view = |id| self.around.frame.unit(id);
        if let Some((thrower, attachment)) = homing.hand
            && let Some(unit) = in_view(thrower)
        {
            let AttachmentPose { position, rotation } = self.hand(&unit, attachment);
            points.set_transform(HAND, position, rotation);
        }
        let Some(unit) = homing.target.and_then(in_view) else {
            return;
        };
        let AttachmentPose { position, rotation } = self.hit(&unit);
        points.set_transform(LANDING, position, rotation);
        if homing.covers_target {
            self.cover(LANDING, &unit, points);
        }
    }

    /// Lets the particles of a point sit on the body of the unit it is on.
    pub fn cover(&self, point: CpIndex, unit: &UnitSample<'_>, points: &mut ControlPoints) {
        let Some(body) = self.around.poses.body(unit, self.around.terrain) else {
            return;
        };
        apply_body_cover(point, body, None, points);
    }

    /// Where a unit holds what it throws: an attachment, or straight above it when its model
    /// does not have that.
    fn hand(&self, unit: &UnitSample<'_>, attachment: &str) -> AttachmentPose {
        let Surroundings { terrain, poses, .. } = self.around;
        let posed = poses.throwing_attachment(unit, terrain, attachment);
        posed.unwrap_or_else(|| self.above(unit, |meta| meta.attack_attach_z))
    }

    /// Where a unit stands, for when it is gone.
    pub fn stance(&self, unit: &UnitSample<'_>) -> Stance {
        Stance {
            ground: root_of(unit, self.around.terrain).position,
            hit: self.above(unit, |meta| meta.hitloc_z).position,
        }
    }

    /// Where a unit is hit.
    pub fn hit(&self, unit: &UnitSample<'_>) -> AttachmentPose {
        let posed = self.attachment(unit, HIT_ATTACHMENT);
        posed.unwrap_or_else(|| self.above(unit, |meta| meta.hitloc_z))
    }

    fn attachment(&self, unit: &UnitSample<'_>, name: &str) -> Option<AttachmentPose> {
        let Surroundings { terrain, poses, .. } = self.around;
        poses.attachment(unit, terrain, name)
    }

    fn above(
        &self,
        unit: &UnitSample<'_>,
        of: impl Fn(&UnitCombatMeta) -> Option<i16>,
    ) -> AttachmentPose {
        let root = root_of(unit, self.around.terrain);
        AttachmentPose {
            position: root.position + FxVec3::Z * height(self.meta_of(unit), of),
            ..root
        }
    }

    fn meta_of(&self, unit: &UnitSample<'_>) -> Option<&UnitCombatMeta> {
        self.meta(unit.observation().template?.key())
    }

    fn meta(&self, template: Option<&str>) -> Option<&UnitCombatMeta> {
        self.combat_meta.get(template?)
    }

    fn ground(&self, pos: FixedVec2) -> f32 {
        self.around.terrain.height_at(pos).to_f32()
    }

    pub fn ground_under(&self, place: FxVec3) -> f32 {
        let [x, y] = [place.x, place.y].map(|v| dotaoss_proto::Fixed {
            raw: libm::roundf(v * 65536.0) as i32,
        });
        self.ground(FixedVec2 { x, y })
    }
}

/// Applies `body`'s hitboxes, bone transforms, and root origin (or an explicit pre-jump `origin`)
/// to control point `point`.
pub(super) fn apply_body_cover(
    point: CpIndex,
    body: crate::cast::Body,
    origin: Option<(FxVec3, super::Quat)>,
    points: &mut ControlPoints,
) {
    let covered = ControlPoint {
        hitboxes: Some(body.hitboxes),
        ..points[point].clone()
    };
    points.set(point, covered);
    points.set_bone_transforms(point, body.joints);
    let (pos, rot) = origin.unwrap_or((body.root.position, body.root.rotation));
    points.set_model_origin(point, pos, rot);
}

/// One missile on one frame.
struct Missile<'a> {
    figures: Figures<'a>,
    missile: &'a ProjectileView,
    micros: i64,
}

/// Where the simulation has a missile, this tick and when it moves it next.
struct Course {
    start: Vec2,
    /// Where to, and in how many seconds.
    next: Option<(Vec2, f32)>,
    /// How long after `start` the frame is, in seconds.
    into: f32,
}

impl Missile<'_> {
    fn follow(&self, effect: &mut LiveEffect) {
        let EffectBinding::Projectile { path, .. } = &mut effect.binding else {
            return;
        };
        match path {
            Path::Homing(homing) => {
                homing.target = self.missile.target.or(homing.target);
                if let Some(sighting) = self.sight(Some(&homing.flight)) {
                    homing.flight.follow(sighting);
                    homing.flight.place(&mut effect.points);
                }
            }
            Path::Straight { place, lift } => {
                *place = self.sets_out(*lift);
                if let Some(velocity) = self.velocity() {
                    tell_velocity(velocity, &mut effect.points);
                }
            }
        }
    }

    fn launch_homing(
        &self,
        since: Option<i64>,
        definition: &SystemDefinition,
        drawn: Option<Drawn<'_>>,
    ) -> Option<Launched> {
        let homing = self.thrown(since, definition)?;
        let mut launch = Box::new(homing.flight.launched());
        self.figures.tie(&homing, &mut launch);
        match drawn {
            Some(Drawn { entry, level }) => {
                set_numbers(entry, level, &mut launch);
                if entry.cue.on == Trigger::Orb {
                    launch.complete();
                }
            }
            // Stock gives an attack's missile no other points.
            None => launch.complete(),
        }
        let mut points = ControlPoints::clone(&launch);
        homing.flight.place(&mut points);
        Some(Launched {
            path: Path::Homing(homing),
            launch: Some(launch),
            points,
            at: homing.flight.started(),
        })
    }

    fn launch_straight(&self, Drawn { entry, level }: Drawn<'_>) -> Option<Launched> {
        let velocity = self.velocity()?;
        let lift = entry.lift();
        let place = self.sets_out(lift);
        let mut points = ControlPoints::default();
        place_unguided(place, velocity, &mut points);
        set_numbers(entry, level, &mut points);
        Some(Launched {
            path: Path::Straight { place, lift },
            launch: None,
            points,
            at: self.micros,
        })
    }

    /// Its flight from the hand that threw it. One too far from its thrower to have left it
    /// `since` the last frame, as when it bounces on from a target, starts where it is.
    fn thrown(&self, since: Option<i64>, definition: &SystemDefinition) -> Option<Homing> {
        let sighting = self.sight(None)?;
        let thrower = self.thrower().filter(|unit| {
            let flown = (sighting.missile - ground_plane(unit.observation().pos)).length();
            let most = since.map_or(f32::MAX, |micros| {
                sighting.speed * (micros as f32 / 1_000_000.0 + self.interval())
            });
            flown <= most
        });
        let (from, launch, hand) = if let Some(unit) = &thrower {
            let observed = unit.observation();
            let attachment = self.grip(unit);
            let launch = AttachmentPose {
                position: self.figures.hand(unit, attachment).position,
                rotation: facing_quat(Angle {
                    brads: unit.transform().facing,
                }),
            };
            let hand = (observed.id, attachment);
            (ground_plane(observed.pos), launch, Some(hand))
        } else {
            let height = self.figures.ground(self.missile.pos) + self.hand_height();
            let launch = AttachmentPose {
                position: sighting.missile.extend(height),
                rotation: facing_quat(self.missile.facing),
            };
            (sighting.missile, launch, None)
        };
        Some(Homing {
            flight: Flight::new(from, launch, sighting),
            hand,
            target: self.missile.target,
            covers_target: definition.covers_model(LANDING),
        })
    }

    fn course(&self) -> Course {
        let frame = self.figures.around.frame;
        let next = frame.projectile_next(self.missile.id);
        Course {
            start: ground_plane(self.missile.pos),
            next: next.map(|(next, ticks)| (ground_plane(next), ticks.max(1) as f32 * self.tick())),
            into: frame.since_snapshot_q16() as f32 / 65536.0 * self.tick(),
        }
    }

    /// Where it is on its way to its next place, if that is known.
    fn between(&self) -> Option<Vec2> {
        let frame = self.figures.around.frame;
        frame.projectile_between(self.missile).map(ground_plane)
    }

    fn sight(&self, known: Option<&Flight>) -> Option<Sighting> {
        let frame = self.figures.around.frame;
        let course = self.course();
        let start = course.start;
        let speed = course
            .next
            .map(|(next, seconds)| (next - start).length() / seconds)
            .filter(|speed| *speed > 0.0)
            .or_else(|| known.map(Flight::speed))
            .or_else(|| self.thrower_speed())?;
        let target = self.missile.target.and_then(|id| frame.unit(id));
        let (target, landing, reach) = if let Some(unit) = &target {
            (drawn_at(unit), self.figures.hit(unit), self.reach(unit))
        } else {
            // It homes on something out of sight. Follow it straight ahead, level.
            let rotation = facing_quat(self.missile.facing);
            let ahead = start + (rotation * FxVec3::X).truncate() * speed;
            let height = known.map_or_else(
                || self.figures.ground(self.missile.pos) + self.hand_height(),
                |flight| flight.body().z,
            );
            let position = ahead.extend(height);
            (ahead, AttachmentPose { position, rotation }, 0.0)
        };
        // One there is no next for lands before the next snapshot, if it can.
        let lands = (target - start).length() <= speed * self.interval() * 1.01;
        let landing_now = || lands.then(|| start.lerp(target, course.into / self.interval()));
        let missile = self.between().or_else(landing_now).unwrap_or(start);
        Some(Sighting {
            micros: self.micros,
            missile,
            target,
            landing,
            reach,
            speed,
        })
    }

    fn thrower(&self) -> Option<UnitSample<'_>> {
        self.figures.around.frame.unit(self.missile.source?)
    }

    /// How fast its thrower's attacks fly.
    fn thrower_speed(&self) -> Option<f32> {
        if self.missile.inflictor.is_some() {
            return None;
        }
        let speed = self.definition(&self.thrower()?)?.projectile_speed?;
        (speed > 0).then_some(speed as f32)
    }

    fn definition(&self, unit: &UnitSample<'_>) -> Option<&'static dotaoss_core::UnitDef> {
        let map = dotaoss_core::map_of(self.figures.around.frame.map_id());
        dotaoss_core::unit_definition_of_view(map, unit.observation())
    }

    /// The attachment a unit lets go of it from: that of its last swing, if its model has it.
    fn grip(&self, unit: &UnitSample<'_>) -> &'static str {
        let swung = if self.missile.inflictor.is_none() {
            let cast = self.figures.around.poses.cast();
            cast.attack_attachment(unit.observation().id)
        } else {
            ATTACK_ATTACHMENT
        };
        [swung, ATTACK_ATTACHMENT, SECOND_ATTACK_ATTACHMENT]
            .into_iter()
            .find(|name| self.figures.attachment(unit, name).is_some())
            .unwrap_or(ATTACK_ATTACHMENT)
    }

    /// How near a unit's hit point, over the ground, a missile homing on it is done: its
    /// projectile collision size, or its hull's radius when it has none.
    fn reach(&self, unit: &UnitSample<'_>) -> f32 {
        let own = self.figures.meta_of(unit);
        own.and_then(|meta| meta.projectile_collision_size)
            .map(f32::from)
            .or_else(|| Some(self.definition(unit)?.bound as f32))
            .unwrap_or(0.0)
    }

    /// How high above the ground its kind of thrower lets go.
    fn hand_height(&self) -> f32 {
        let template = projectile_template_key(self.missile, self.figures.around.frame);
        height(self.figures.meta(template), |meta| meta.attack_attach_z)
    }

    fn tick(&self) -> f32 {
        1.0 / f32::from(self.figures.around.frame.rate().per_second())
    }

    fn interval(&self) -> f32 {
        snapshot_interval(self.figures.around.frame)
    }

    /// Where one that flies straight on is, so far above the ground.
    fn sets_out(&self, lift: f32) -> FxVec3 {
        let start = ground_plane(self.missile.pos);
        let place = self.between().unwrap_or(start).extend(0.0);
        place.with_z(self.figures.ground_under(place) + lift)
    }

    /// None until it is known where it goes next.
    fn velocity(&self) -> Option<Vec2> {
        let course = self.course();
        let (next, seconds) = course.next?;
        Some((next - course.start) / seconds)
    }
}

fn ground_plane(pos: FixedVec2) -> Vec2 {
    Vec2::new(pos.x.to_f32(), pos.y.to_f32())
}

fn drawn_at(unit: &UnitSample<'_>) -> Vec2 {
    let [x, y] = unit.transform().xy;
    Vec2::new(x as f32, y as f32) / 65536.0
}

/// A cooked height, or half the model's.
fn height(meta: Option<&UnitCombatMeta>, of: impl Fn(&UnitCombatMeta) -> Option<i16>) -> f32 {
    meta.and_then(|meta| of(meta).or(meta.bounds_height.map(|height| height / 2)))
        .map_or(0.0, f32::from)
}
