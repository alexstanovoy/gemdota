//! Effects of the missiles in flight.

use super::{
    ControlPoint, ControlPoints, CpIndex, EffectBinding, EffectStage, FxEffectId, FxStart, FxVec3,
    LiveEffect, ParticleTree, Run, SystemDefinition,
    acts::{level_of, over_head_of, set_numbers},
    arms,
    book::{Entry, Subject},
    facing_quat,
    flight::{Flight, HAND, LANDING, Sighting, place_unguided, tell_velocity},
    projectile_template_key,
    windup::Surroundings,
};
use crate::cast::{AttachmentPose, root_of};
use dotaoss_proto::{Angle, EntityId, Inflictor, ProjectileView, UnitView, Vec2 as FixedVec2};
use gemdota_assets::{
    Bearers, Trigger, UnitCombatMeta,
    constants::{ATTACK_ATTACHMENT, HIT_ATTACHMENT, SECOND_ATTACK_ATTACHMENT},
};
use gemdota_engine::api::{GameTime, Growth, UnitSample, WorldFrame, is_attack_ability};
use glam::Vec2;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// How many seconds apart the snapshots are that a frame is between.
pub(super) fn snapshot_interval(frame: &WorldFrame<'_>) -> f32 {
    frame.snapshot_ticks() as f32 / f32::from(frame.rate().per_second())
}

/// Which way a unit goes over the ground, and how fast. A jump is no way that it went.
pub(super) fn pace_of(unit: &UnitSample<'_>, frame: &WorldFrame<'_>) -> FxVec3 {
    let [from, to] = unit.bracket().map(|end| end.xy);
    let gone = [0, 1].map(|axis| to[axis].wrapping_sub(from[axis]) as f32 / 65536.0);
    (Vec2::from_array(gone) / snapshot_interval(frame)).extend(0.0)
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
            let (chosen, is_attack) = self.classify_missile(missile);
            let seen = Missile {
                figures,
                missile,
                is_attack,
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
                self.start_missile(&seen, chosen, since);
            }
        }
        in_view
    }

    /// Classifies a missile per instance for both visual cue selection and attack kinematics:
    /// 1. Seen launched with `AttackLaunched` on the same tick -> orb attack (`Trigger::Orb` if
    ///    authored, otherwise the unit's attack projectile).
    /// 2. Seen launched without `AttackLaunched` (e.g. Hypothermia burst or Leech Seed heal) ->
    ///    non-attack missile using the ability's own `Homing`/`Flight` row.
    /// 3. Launch tick not seen (emerged from fog or joined mid-flight) -> prefer `Trigger::Orb`,
    ///    then the ability's own `Homing`/`Flight` row, then the unit's attack projectile.
    fn classify_missile(&self, missile: &ProjectileView) -> (Option<(Inflictor, Trigger)>, bool) {
        let spell_trigger = if missile.homing {
            Trigger::Homing
        } else {
            Trigger::Flight
        };
        let has_spell_cue = |by| {
            Subject::of(by).is_some_and(|subject| !self.book.of(spell_trigger, subject).is_empty())
        };
        match missile.inflictor {
            Some(by) if is_attack_ability(by) => {
                if self.arms.orb_of(missile.id).is_some() {
                    (
                        arms::has_missile(by, &self.book).then_some((by, Trigger::Orb)),
                        true,
                    )
                } else if self.arms.is_non_attack(missile.id) && has_spell_cue(by) {
                    (Some((by, spell_trigger)), false)
                } else if arms::has_missile(by, &self.book) {
                    (Some((by, Trigger::Orb)), true)
                } else if has_spell_cue(by) {
                    (Some((by, spell_trigger)), false)
                } else {
                    (None, missile.homing)
                }
            }
            Some(by) => (Some((by, spell_trigger)), false),
            None => (
                self.arms.orb_of(missile.id).map(|orb| (orb, Trigger::Orb)),
                true,
            ),
        }
    }

    /// Starts every system of a missile.
    fn start_missile(
        &mut self,
        seen: &Missile<'_>,
        chosen: Option<(Inflictor, Trigger)>,
        since: Option<i64>,
    ) {
        let missile = seen.missile;
        let Some((by, on)) = chosen else {
            if self.start_worn_missile(seen, since) {
                return;
            }
            let template = projectile_template_key(missile, seen.figures.around.frame);
            let tree = template.and_then(|key| self.unit_projectiles.get(key));
            if let Some(tree) = tree.cloned() {
                self.launch(seen, since, template, tree, None);
            }
            return;
        };
        let level = level_of(seen.figures.unit(missile.source), Some(by));
        for entry in self.missile_entries(Subject::of(by), on, level, seen) {
            let drawn = Drawn {
                entry: &entry,
                level,
            };
            self.launch(seen, since, None, entry.tree.clone(), Some(drawn));
        }
    }

    /// Starts what the attacks of a unit fly as while it wears some modifier. False if they are as
    /// they always are.
    fn start_worn_missile(&mut self, seen: &Missile<'_>, since: Option<i64>) -> bool {
        let Some(unit) = seen.figures.unit(seen.missile.source) else {
            return false;
        };
        let worn = unit.effects.iter().find_map(|worn| {
            let level = level_of(seen.figures.unit(worn.caster), worn.inflictor);
            let subject = Subject::Effect(worn.id);
            let entries = self.missile_entries(Some(subject), Trigger::Orb, level, seen);
            (!entries.is_empty()).then_some((entries, level))
        });
        let Some((entries, level)) = worn else {
            return false;
        };
        for entry in &entries {
            let drawn = Drawn { entry, level };
            self.launch(seen, since, None, entry.tree.clone(), Some(drawn));
        }
        true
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
    fn missile_entries(
        &self,
        by: Option<Subject>,
        on: Trigger,
        level: Option<u8>,
        seen: &Missile<'_>,
    ) -> Vec<Arc<Entry>> {
        let target = seen.figures.unit(seen.missile.target);
        let is_foe = target.is_none_or(|target| target.team != seen.missile.team);
        let suits = |bearers: Bearers| match bearers {
            Bearers::Foes => is_foe,
            Bearers::Friends => !is_foe,
            _ => true,
        };
        let entries = by.map_or(&[][..], |subject| self.book.of(on, subject));
        let source = seen.missile.source;
        let growth = source.map_or_else(Growth::default, |unit| {
            seen.figures.around.frame.growth(unit)
        });
        let entries = entries.iter().filter(|entry| entry.is_at(level));
        let entries = entries.filter(|entry| entry.is_given(level, growth));
        let entries = entries.filter(|entry| suits(entry.cue.bearers));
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

/// Where a unit was on the last frame that had it: its feet, where it is hit, and where what shows
/// over its head is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Stance {
    pub ground: FxVec3,
    pub hit: FxVec3,
    pub over_head: FxVec3,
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
            over_head: over_head_of(unit, *self).position,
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
    is_attack: bool,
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
                let growth = self
                    .missile
                    .source
                    .map_or_else(Growth::default, |id| self.figures.around.frame.growth(id));
                set_numbers(entry, level, growth, &mut launch);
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
        let growth = self
            .missile
            .source
            .map_or_else(Growth::default, |id| self.figures.around.frame.growth(id));
        set_numbers(entry, level, growth, &mut points);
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
            let hand_offset = if self.is_attack {
                self.definition(unit).map_or(0.0, |def| def.bound as f32)
            } else {
                0.0
            };
            let flown = (sighting.missile - ground_plane(unit.observation().pos)).length();
            let most = since.map_or(f32::MAX, |micros| {
                hand_offset + sighting.speed * (micros as f32 / 1_000_000.0 + self.interval())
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
        let (target, landing, reach, strike_radius) = if let Some(unit) = &target {
            let strike_radius = if self.is_attack {
                self.definition(unit).map_or(0.0, |def| def.bound as f32)
            } else {
                0.0
            };
            (
                drawn_at(unit),
                self.figures.hit(unit),
                self.reach(unit),
                strike_radius,
            )
        } else {
            // It homes on something out of sight. Follow it straight ahead, level.
            let rotation = facing_quat(self.missile.facing);
            let ahead = start + (rotation * FxVec3::X).truncate() * speed;
            let height = known.map_or_else(
                || self.figures.ground(self.missile.pos) + self.hand_height(),
                |flight| flight.body().z,
            );
            let position = ahead.extend(height);
            (ahead, AttachmentPose { position, rotation }, 0.0, 0.0)
        };
        // One there is no next for lands before the next snapshot, if it can.
        let lands = (target - start).length() <= strike_radius + speed * self.interval() * 1.01;
        let landing_now = || lands.then(|| start.lerp(target, course.into / self.interval()));
        let missile = self.between().or_else(landing_now).unwrap_or(start);
        Some(Sighting {
            micros: self.micros,
            missile,
            target,
            landing,
            reach,
            strike_radius,
            speed,
        })
    }

    fn thrower(&self) -> Option<UnitSample<'_>> {
        self.figures.around.frame.unit(self.missile.source?)
    }

    /// How fast its thrower's attacks fly.
    fn thrower_speed(&self) -> Option<f32> {
        if !self.is_attack {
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
        let swung = if self.is_attack {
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

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::{
        AbilityId, EventKind, Fixed, MatchClock, Team, Tick, Ticks, UnitKind, UnitTemplateId,
        WorldView,
    };
    use gemdota_assets::{Bearers, Cue, Until};
    use gemdota_engine::api::{Duration, Manual, Perspective, TerrainGrid, TickRate};

    fn test_entry(on: Trigger, subject: &str, number: u64) -> (Subject, Arc<Entry>) {
        let ability = AbilityId::from_key(subject).expect("stock ability key");
        let cue = Cue {
            on,
            subject: subject.to_owned(),
            level: None,
            bearers: Bearers::All,
            delay: None,
            until: Until::Itself,
            is_cut: false,
            points: Vec::new(),
            caught: Vec::new(),
            repeat: None,
            spread: None,
            fan_out: None,
            sector: None,
            given: None,
        };
        let entry = Arc::new(Entry {
            cue,
            tree: crate::hydrate::synthetic_particle_tree(0, 4),
            of: Some(Inflictor::Ability(ability)),
            unit: None,
            number,
            seed_key: number,
        });
        (Subject::Ability(ability), entry)
    }

    fn unit_view(id: EntityId, hero: &str, team: Team, pos: FixedVec2) -> UnitView {
        let hero_id = dotaoss_core::hero_by_key(hero).expect("stock hero key");
        UnitView {
            id,
            kind: UnitKind::Hero,
            team,
            hero: Some(hero_id),
            template: UnitTemplateId::of_key(hero),
            pos,
            hp: 1000,
            max_hp: 1000,
            ..crate::forms::tests::unit(id.index(), Vec::new(), Vec::new())
        }
    }

    fn projectile_view(
        id: EntityId,
        source: Option<EntityId>,
        target: Option<EntityId>,
        inflictor: Option<Inflictor>,
        pos: FixedVec2,
    ) -> ProjectileView {
        ProjectileView {
            id,
            pos,
            facing: Angle { brads: 0 },
            team: Team::Radiant,
            source,
            target,
            inflictor,
            seen_by: None,
            model: None,
            disjointable: true,
            homing: true,
        }
    }

    fn launch_event(
        missile: EntityId,
        source: EntityId,
        target: EntityId,
        inflictor: Inflictor,
        from: FixedVec2,
    ) -> EventKind {
        EventKind::ProjectileLaunched {
            missile,
            team: Team::Radiant,
            source: Some(Box::new(source)),
            target: Some(Box::new(target)),
            inflictor: Some(inflictor),
            from,
            facing: Angle { brads: 0 },
            speed: Fixed::from_int(1200),
            audience: None,
        }
    }

    fn projectile_effect_of(
        stage: &EffectStage,
        missile: EntityId,
    ) -> Option<(Option<u64>, Option<&'static str>, Option<FxVec3>)> {
        stage.active.iter().find_map(|item| {
            let EffectBinding::Projectile {
                projectile_id,
                entry_number,
                ..
            } = item.binding
            else {
                return None;
            };
            (projectile_id == missile).then(|| {
                let launch_pos = item.launch.as_ref().map(|pts| pts[HAND].pos);
                (entry_number, item.template, launch_pos)
            })
        })
    }

    #[test]
    fn non_attack_missiles_of_attack_abilities_use_homing_rows_while_orb_attacks_use_orb_row() {
        const DROW_ORB: u64 = 101;
        const DROW_HYPOTHERMIA: u64 = 102;
        const TREANT_LEECH_HEAL: u64 = 103;

        let frost_arrows = AbilityId::from_key("drow_ranger_frost_arrows").expect("frost arrows");
        let leech_seed = AbilityId::from_key("treant_leech_seed").expect("leech seed");
        let drow_key = super::super::owner_hero_template_key(frost_arrows).expect("drow key");
        let treant_key = super::super::owner_hero_template_key(leech_seed).expect("treant key");
        let victim_key = dotaoss_core::HEROES[0].key;
        assert!(drow_key.ends_with("_drow_ranger"));
        assert!(treant_key.ends_with("_treant"));

        let mut stage = EffectStage::default();
        let (s, e) = test_entry(Trigger::Orb, "drow_ranger_frost_arrows", DROW_ORB);
        stage.book.insert_test_entry(Trigger::Orb, s, e);
        let (s, e) = test_entry(
            Trigger::Homing,
            "drow_ranger_frost_arrows",
            DROW_HYPOTHERMIA,
        );
        stage.book.insert_test_entry(Trigger::Homing, s, e);
        let (s, e) = test_entry(Trigger::Homing, "treant_leech_seed", TREANT_LEECH_HEAL);
        stage.book.insert_test_entry(Trigger::Homing, s, e);
        stage.unit_projectiles.insert(
            treant_key.to_owned(),
            crate::hydrate::synthetic_particle_tree(0, 4),
        );
        stage.unit_projectiles.insert(
            drow_key.to_owned(),
            crate::hydrate::synthetic_particle_tree(0, 4),
        );

        let drow_orb_shooter = EntityId::new(10, 0);
        let drow_hypo_source = EntityId::new(11, 0);
        let treant = EntityId::new(12, 0);
        let victim = EntityId::new(13, 0);

        let orb_missile = EntityId::new(100, 0);
        let hypo_missile = EntityId::new(101, 0);
        let leech_missile = EntityId::new(102, 0);
        let unseen_drow_orb = EntityId::new(103, 0);
        let unseen_leech_heal = EntityId::new(104, 0);

        let terrain = TerrainGrid::flat(Fixed::from_int(128));
        let cast = crate::cast::Cast::default();
        let combat_meta = BTreeMap::new();
        let rate = TickRate::new(30).expect("30 hz");
        let base = Manual::instant(0);
        let mut app = gemdota_feed::synthetic::start_app(
            gemdota_feed::synthetic::SyntheticSession::recorded(
                rate,
                Perspective::Spectator,
                0,
                Tick::new(1),
                Tick::new(5),
            ),
            base,
        );

        let units = vec![
            unit_view(
                drow_orb_shooter,
                drow_key,
                Team::Radiant,
                FixedVec2::from_ints(0, 0),
            ),
            unit_view(
                drow_hypo_source,
                drow_key,
                Team::Radiant,
                FixedVec2::from_ints(0, 200),
            ),
            unit_view(
                treant,
                treant_key,
                Team::Radiant,
                FixedVec2::from_ints(0, 400),
            ),
            unit_view(
                victim,
                victim_key,
                Team::Dire,
                FixedVec2::from_ints(600, 200),
            ),
        ];

        let projectiles_at = |x: i32| {
            vec![
                projectile_view(
                    orb_missile,
                    Some(drow_orb_shooter),
                    Some(victim),
                    Some(Inflictor::Ability(frost_arrows)),
                    FixedVec2::from_ints(x, 0),
                ),
                projectile_view(
                    hypo_missile,
                    Some(drow_hypo_source),
                    Some(victim),
                    Some(Inflictor::Ability(frost_arrows)),
                    FixedVec2::from_ints(x, 200),
                ),
                projectile_view(
                    leech_missile,
                    Some(treant),
                    Some(victim),
                    Some(Inflictor::Ability(leech_seed)),
                    FixedVec2::from_ints(x, 400),
                ),
                projectile_view(
                    unseen_drow_orb,
                    None,
                    Some(victim),
                    Some(Inflictor::Ability(frost_arrows)),
                    FixedVec2::from_ints(x, 600),
                ),
                projectile_view(
                    unseen_leech_heal,
                    None,
                    Some(victim),
                    Some(Inflictor::Ability(leech_seed)),
                    FixedVec2::from_ints(x, 800),
                ),
            ]
        };

        let events1 = vec![
            EventKind::AttackLaunched {
                attacker: drow_orb_shooter,
                target: Some(victim),
            },
            launch_event(
                orb_missile,
                drow_orb_shooter,
                victim,
                Inflictor::Ability(frost_arrows),
                FixedVec2::from_ints(0, 0),
            ),
            launch_event(
                hypo_missile,
                drow_hypo_source,
                victim,
                Inflictor::Ability(frost_arrows),
                FixedVec2::from_ints(0, 200),
            ),
            launch_event(
                leech_missile,
                treant,
                victim,
                Inflictor::Ability(leech_seed),
                FixedVec2::from_ints(0, 400),
            ),
        ];

        for (tick, x, events) in [(1_u32, 100, events1), (2_u32, 140, Vec::new())] {
            let world = WorldView {
                tick: Tick::new(tick),
                clock: MatchClock {
                    game: tick as i32,
                    day: Ticks::new(tick),
                    ..MatchClock::default()
                },
                units: units.clone(),
                projectiles: projectiles_at(x),
                ..WorldView::default()
            };
            let at = base
                .after(Duration::from_nanos(u64::from(tick - 1) * 34_000_000))
                .expect("instant");
            gemdota_feed::synthetic::ingest_tick(&mut app, at, world, events, |ctx| {
                stage.observe_tick(&terrain, &ctx);
            })
            .expect("ingest tick");
        }

        let frame = app
            .sample(base)
            .expect("sample tick 1 with tick 2 lookahead");
        let micros = 33_333;
        let poses = crate::cast::ActorPoses::new(&cast, GameTime::from_micros(micros));
        let figures = Figures {
            around: Surroundings {
                frame: &frame,
                terrain: &terrain,
                poses: &poses,
            },
            combat_meta: &combat_meta,
        };
        stage.sync_missiles(figures, micros);

        // Live Frost Arrows orb attack (with AttackLaunched) draws Trigger::Orb.
        assert_eq!(
            projectile_effect_of(&stage, orb_missile).map(|(n, t, _)| (n, t)),
            Some((Some(DROW_ORB), None))
        );
        // Replay Hypothermia burst (without AttackLaunched) draws Trigger::Homing, not Orb.
        assert_eq!(
            projectile_effect_of(&stage, hypo_missile).map(|(n, t, _)| (n, t)),
            Some((Some(DROW_HYPOTHERMIA), None))
        );
        // Replay Leech Seed heal (without AttackLaunched) draws Trigger::Homing, not Treant attack.
        assert_eq!(
            projectile_effect_of(&stage, leech_missile).map(|(n, t, _)| (n, t)),
            Some((Some(TREANT_LEECH_HEAL), None))
        );
        // Unseen launch prefers Orb when authored (Frost Arrows), else Homing (Leech Seed).
        assert_eq!(
            projectile_effect_of(&stage, unseen_drow_orb).map(|(n, t, _)| (n, t)),
            Some((Some(DROW_ORB), None))
        );
        assert_eq!(
            projectile_effect_of(&stage, unseen_leech_heal).map(|(n, t, _)| (n, t)),
            Some((Some(TREANT_LEECH_HEAL), None))
        );
    }

    #[test]
    fn fog_launched_orb_missiles_resolve_owner_hero_template_and_hand_height() {
        const DROW_ORB: u64 = 201;
        const GROUND_Z: i32 = 128;
        const MIRANA_HAND_Z: i16 = 112;
        const DROW_HAND_Z: i16 = 138;

        let quiver = AbilityId::from_key("mirana_celestial_quiver").expect("celestial quiver");
        let frost_arrows = AbilityId::from_key("drow_ranger_frost_arrows").expect("frost arrows");
        let mirana_key = super::super::owner_hero_template_key(quiver).expect("mirana key");
        let drow_key = super::super::owner_hero_template_key(frost_arrows).expect("drow key");
        let victim_key = dotaoss_core::HEROES[0].key;
        assert!(mirana_key.ends_with("_mirana"));
        assert!(drow_key.ends_with("_drow_ranger"));

        let mut stage = EffectStage::default();
        let (s, e) = test_entry(Trigger::Orb, "drow_ranger_frost_arrows", DROW_ORB);
        stage.book.insert_test_entry(Trigger::Orb, s, e);
        stage.unit_projectiles.insert(
            mirana_key.to_owned(),
            crate::hydrate::synthetic_particle_tree(0, 4),
        );

        let mut combat_meta = BTreeMap::new();
        combat_meta.insert(
            mirana_key.to_owned(),
            UnitCombatMeta {
                attack_attach_z: Some(MIRANA_HAND_Z),
                ..UnitCombatMeta::default()
            },
        );
        combat_meta.insert(
            drow_key.to_owned(),
            UnitCombatMeta {
                attack_attach_z: Some(DROW_HAND_Z),
                ..UnitCombatMeta::default()
            },
        );

        let victim = EntityId::new(20, 0);
        let quiver_missile = EntityId::new(200, 0);
        let frost_missile = EntityId::new(201, 0);

        let terrain = TerrainGrid::flat(Fixed::from_int(GROUND_Z));
        let cast = crate::cast::Cast::default();
        let rate = TickRate::new(30).expect("30 hz");
        let base = Manual::instant(0);
        let mut app = gemdota_feed::synthetic::start_app(
            gemdota_feed::synthetic::SyntheticSession::recorded(
                rate,
                Perspective::Spectator,
                0,
                Tick::new(1),
                Tick::new(5),
            ),
            base,
        );

        let units = vec![unit_view(
            victim,
            victim_key,
            Team::Dire,
            FixedVec2::from_ints(800, 0),
        )];
        for (tick, x) in [(1_u32, 200), (2_u32, 240)] {
            let world = WorldView {
                tick: Tick::new(tick),
                clock: MatchClock {
                    game: tick as i32,
                    day: Ticks::new(tick),
                    ..MatchClock::default()
                },
                units: units.clone(),
                projectiles: vec![
                    projectile_view(
                        quiver_missile,
                        None,
                        Some(victim),
                        Some(Inflictor::Ability(quiver)),
                        FixedVec2::from_ints(x, 0),
                    ),
                    projectile_view(
                        frost_missile,
                        None,
                        Some(victim),
                        Some(Inflictor::Ability(frost_arrows)),
                        FixedVec2::from_ints(x, 200),
                    ),
                ],
                ..WorldView::default()
            };
            let at = base
                .after(Duration::from_nanos(u64::from(tick - 1) * 34_000_000))
                .expect("instant");
            gemdota_feed::synthetic::ingest_tick(&mut app, at, world, Vec::new(), |ctx| {
                stage.observe_tick(&terrain, &ctx);
            })
            .expect("ingest tick");
        }

        let frame = app
            .sample(base)
            .expect("sample tick 1 with tick 2 lookahead");
        let micros = 33_333;
        let poses = crate::cast::ActorPoses::new(&cast, GameTime::from_micros(micros));
        let figures = Figures {
            around: Surroundings {
                frame: &frame,
                terrain: &terrain,
                poses: &poses,
            },
            combat_meta: &combat_meta,
        };
        stage.sync_missiles(figures, micros);

        // Mirana Celestial Quiver from fog (source=None, model=None) draws Mirana's attack missile
        // and starts at Mirana's hand height above ground.
        let (entry_num, template, launch_pos) =
            projectile_effect_of(&stage, quiver_missile).expect("quiver missile spawned");
        assert_eq!(entry_num, None);
        assert_eq!(template, Some(mirana_key));
        let z = launch_pos.expect("launch points").z;
        assert!(
            (z - f32::from(GROUND_Z as i16 + MIRANA_HAND_Z)).abs() < 1e-2,
            "expected Mirana hand height {}, got {z}",
            GROUND_Z + i32::from(MIRANA_HAND_Z)
        );

        // Drow Frost Arrows from fog (source=None, model=None) draws Trigger::Orb and starts at
        // Drow's hand height above ground.
        let (entry_num, template, launch_pos) =
            projectile_effect_of(&stage, frost_missile).expect("frost missile spawned");
        assert_eq!(entry_num, Some(DROW_ORB));
        assert_eq!(template, None);
        let z = launch_pos.expect("launch points").z;
        assert!(
            (z - f32::from(GROUND_Z as i16 + DROW_HAND_Z)).abs() < 1e-2,
            "expected Drow hand height {}, got {z}",
            GROUND_Z + i32::from(DROW_HAND_Z)
        );
    }

    #[test]
    fn bounced_glaive_draws_orb_and_same_tick_plain_attack_disambiguates_replay_bursts() {
        const SILENCER_ORB: u64 = 301;
        const DROW_ORB: u64 = 302;
        const DROW_HYPOTHERMIA: u64 = 303;
        const TREANT_LEECH_HEAL: u64 = 304;

        let glaives = AbilityId::from_key("silencer_glaives_of_wisdom").expect("glaives");
        let frost_arrows = AbilityId::from_key("drow_ranger_frost_arrows").expect("frost arrows");
        let leech_seed = AbilityId::from_key("treant_leech_seed").expect("leech seed");
        let silencer_key = super::super::owner_hero_template_key(glaives).expect("silencer key");
        let drow_key = super::super::owner_hero_template_key(frost_arrows).expect("drow key");
        let treant_key = super::super::owner_hero_template_key(leech_seed).expect("treant key");
        let victim_key = dotaoss_core::HEROES[0].key;

        let mut stage = EffectStage::default();
        let (s, e) = test_entry(Trigger::Orb, "silencer_glaives_of_wisdom", SILENCER_ORB);
        stage.book.insert_test_entry(Trigger::Orb, s, e);
        let (s, e) = test_entry(Trigger::Orb, "drow_ranger_frost_arrows", DROW_ORB);
        stage.book.insert_test_entry(Trigger::Orb, s, e);
        let (s, e) = test_entry(
            Trigger::Homing,
            "drow_ranger_frost_arrows",
            DROW_HYPOTHERMIA,
        );
        stage.book.insert_test_entry(Trigger::Homing, s, e);
        let (s, e) = test_entry(Trigger::Homing, "treant_leech_seed", TREANT_LEECH_HEAL);
        stage.book.insert_test_entry(Trigger::Homing, s, e);
        for key in [silencer_key, drow_key, treant_key] {
            stage.unit_projectiles.insert(
                key.to_owned(),
                crate::hydrate::synthetic_particle_tree(0, 4),
            );
        }

        let silencer = EntityId::new(30, 0);
        let drow_replay = EntityId::new(31, 0);
        let treant_replay = EntityId::new(32, 0);
        let drow_bulwark = EntityId::new(33, 0);
        let victim1 = EntityId::new(34, 0);
        let victim2 = EntityId::new(35, 0);
        let mars = EntityId::new(36, 0);

        let bounced_glaive = EntityId::new(300, 0);
        let drow_plain = EntityId::new(301, 0);
        let drow_hypo = EntityId::new(302, 0);
        let treant_heal = EntityId::new(304, 0);
        let bulwark_orb = EntityId::new(305, 0);

        let terrain = TerrainGrid::flat(Fixed::from_int(128));
        let cast = crate::cast::Cast::default();
        let combat_meta = BTreeMap::new();
        let rate = TickRate::new(30).expect("30 hz");
        let base = Manual::instant(0);
        let mut app = gemdota_feed::synthetic::start_app(
            gemdota_feed::synthetic::SyntheticSession::recorded(
                rate,
                Perspective::Spectator,
                0,
                Tick::new(1),
                Tick::new(5),
            ),
            base,
        );

        let units = vec![
            unit_view(
                silencer,
                silencer_key,
                Team::Radiant,
                FixedVec2::from_ints(0, 0),
            ),
            unit_view(
                drow_replay,
                drow_key,
                Team::Radiant,
                FixedVec2::from_ints(0, 200),
            ),
            unit_view(
                treant_replay,
                treant_key,
                Team::Radiant,
                FixedVec2::from_ints(0, 400),
            ),
            unit_view(
                drow_bulwark,
                drow_key,
                Team::Radiant,
                FixedVec2::from_ints(0, 600),
            ),
            unit_view(
                victim1,
                victim_key,
                Team::Dire,
                FixedVec2::from_ints(600, 0),
            ),
            unit_view(
                victim2,
                victim_key,
                Team::Dire,
                FixedVec2::from_ints(600, 200),
            ),
            unit_view(mars, victim_key, Team::Dire, FixedVec2::from_ints(600, 600)),
        ];

        let plain_launch = |missile, source, target, from| EventKind::ProjectileLaunched {
            missile,
            team: Team::Radiant,
            source: Some(Box::new(source)),
            target: Some(Box::new(target)),
            inflictor: None,
            from,
            facing: Angle { brads: 0 },
            speed: Fixed::from_int(1200),
            audience: None,
        };

        let events1 = vec![
            // Silencer Aghanim's Shard bounced glaive (no AttackLaunched).
            launch_event(
                bounced_glaive,
                silencer,
                victim2,
                Inflictor::Ability(glaives),
                FixedVec2::from_ints(200, 0),
            ),
            // Replay Drow plain attack + Hypothermia burst on the exact same tick.
            EventKind::AttackLaunched {
                attacker: drow_replay,
                target: Some(victim1),
            },
            plain_launch(
                drow_plain,
                drow_replay,
                victim1,
                FixedVec2::from_ints(0, 200),
            ),
            launch_event(
                drow_hypo,
                drow_replay,
                victim2,
                Inflictor::Ability(frost_arrows),
                FixedVec2::from_ints(0, 200),
            ),
            // Replay melee Treant swing (no attack missile) + Leech Seed heal on the exact same
            // tick.
            EventKind::AttackLaunched {
                attacker: treant_replay,
                target: Some(victim1),
            },
            launch_event(
                treant_heal,
                treant_replay,
                victim2,
                Inflictor::Ability(leech_seed),
                FixedVec2::from_ints(0, 400),
            ),
            // Live Mars Bulwark redirection: AttackLaunched aimed at victim1, orb aimed at mars,
            // no plain missile on the tick -> must remain an orb attack.
            EventKind::AttackLaunched {
                attacker: drow_bulwark,
                target: Some(victim1),
            },
            launch_event(
                bulwark_orb,
                drow_bulwark,
                mars,
                Inflictor::Ability(frost_arrows),
                FixedVec2::from_ints(0, 600),
            ),
        ];

        for (tick, x, events) in [(1_u32, 100, events1), (2_u32, 140, Vec::new())] {
            let world = WorldView {
                tick: Tick::new(tick),
                clock: MatchClock {
                    game: tick as i32,
                    day: Ticks::new(tick),
                    ..MatchClock::default()
                },
                units: units.clone(),
                projectiles: vec![
                    projectile_view(
                        bounced_glaive,
                        Some(silencer),
                        Some(victim2),
                        Some(Inflictor::Ability(glaives)),
                        FixedVec2::from_ints(x + 200, 0),
                    ),
                    projectile_view(
                        drow_plain,
                        Some(drow_replay),
                        Some(victim1),
                        None,
                        FixedVec2::from_ints(x, 180),
                    ),
                    projectile_view(
                        drow_hypo,
                        Some(drow_replay),
                        Some(victim2),
                        Some(Inflictor::Ability(frost_arrows)),
                        FixedVec2::from_ints(x, 220),
                    ),
                    projectile_view(
                        treant_heal,
                        Some(treant_replay),
                        Some(victim2),
                        Some(Inflictor::Ability(leech_seed)),
                        FixedVec2::from_ints(x, 420),
                    ),
                    projectile_view(
                        bulwark_orb,
                        Some(drow_bulwark),
                        Some(mars),
                        Some(Inflictor::Ability(frost_arrows)),
                        FixedVec2::from_ints(x, 600),
                    ),
                ],
                ..WorldView::default()
            };
            let at = base
                .after(Duration::from_nanos(u64::from(tick - 1) * 34_000_000))
                .expect("instant");
            gemdota_feed::synthetic::ingest_tick(&mut app, at, world, events, |ctx| {
                stage.observe_tick(&terrain, &ctx);
            })
            .expect("ingest tick");
        }

        let frame = app
            .sample(base)
            .expect("sample tick 1 with tick 2 lookahead");
        let micros = 33_333;
        let poses = crate::cast::ActorPoses::new(&cast, GameTime::from_micros(micros));
        let figures = Figures {
            around: Surroundings {
                frame: &frame,
                terrain: &terrain,
                poses: &poses,
            },
            combat_meta: &combat_meta,
        };
        stage.sync_missiles(figures, micros);

        // Silencer bounced glaive (no AttackLaunched, no Homing row) falls through to Trigger::Orb.
        assert_eq!(
            projectile_effect_of(&stage, bounced_glaive).map(|(n, t, _)| (n, t)),
            Some((Some(SILENCER_ORB), None))
        );
        // Same-tick replay plain attack accounts for AttackLaunched; Hypothermia uses Homing.
        assert_eq!(
            projectile_effect_of(&stage, drow_plain).map(|(n, t, _)| (n, t)),
            Some((None, Some(drow_key)))
        );
        assert_eq!(
            projectile_effect_of(&stage, drow_hypo).map(|(n, t, _)| (n, t)),
            Some((Some(DROW_HYPOTHERMIA), None))
        );
        // Melee Treant swing has no projectile_speed; Leech Seed heal on that tick uses Homing.
        assert_eq!(
            projectile_effect_of(&stage, treant_heal).map(|(n, t, _)| (n, t)),
            Some((Some(TREANT_LEECH_HEAL), None))
        );
        // Live Mars Bulwark redirect has no plain missile, so Frost Arrows still uses Trigger::Orb.
        assert_eq!(
            projectile_effect_of(&stage, bulwark_orb).map(|(n, t, _)| (n, t)),
            Some((Some(DROW_ORB), None))
        );
    }
}
