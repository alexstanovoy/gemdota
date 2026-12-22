//! Effects of the missiles in flight.

use super::{
    ControlPoint, ControlPoints, CpIndex, EffectBinding, EffectParts, EffectStage, FxEffectId,
    FxStart, FxVec3, LiveEffect, Quat, SystemDefinition, facing_quat,
    flight::{Flight, HAND, LANDING, Sighting},
    projectile_template_key,
    windup::Surroundings,
};
use crate::cast::{AttachmentPose, root_of};
use dotaoss_proto::{
    AbilityId, Angle, EntityId, Inflictor, ProjectileView, UnitKind, Vec2 as FixedVec2,
};
use gemdota2_assets::{
    UnitCombatMeta,
    dota_7029_constants::{
        ATTACK_ATTACHMENT, HIT_ATTACHMENT, SECOND_ATTACK_ATTACHMENT,
        TOWER_PROJECTILE_COLLISION_SIZE,
    },
};
use gemdota2_engine::api::{GameTime, UnitSample};
use glam::Vec2;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// The effect a missile is drawn with.
struct MissileSystem {
    ability: Option<AbilityId>,
    template: Option<&'static str>,
    definition: Arc<SystemDefinition>,
    parts: EffectParts,
}

impl EffectStage {
    /// Start an effect for each missile that has come into view and move the rest along. Returns
    /// the missiles in view.
    pub(super) fn sync_missiles(
        &mut self,
        around: Surroundings<'_>,
        combat_meta: &BTreeMap<String, UnitCombatMeta>,
        micros: i64,
    ) -> BTreeSet<EntityId> {
        // A missile that was not there on the frame before has flown no longer than since then.
        let since = self.last_sync.replace(micros).map(|last| micros - last);
        let since = since.filter(|since| *since >= 0);
        let mut in_view = BTreeSet::new();
        for missile in around.frame.projectiles() {
            in_view.insert(missile.id);
            let seen = Missile {
                figures: Figures {
                    around,
                    combat_meta,
                },
                missile,
                micros,
            };
            let mut active = self.active.iter_mut();
            if let Some(effect) = active.find(|effect| effect.follows(missile.id)) {
                seen.follow(effect);
            } else {
                self.start_missile(&seen, since);
            }
        }
        in_view
    }

    fn start_missile(&mut self, seen: &Missile<'_>, since: Option<i64>) {
        let Some(system) = self.missile_system(seen) else {
            return;
        };
        let missile = seen.missile;
        let (homing, launch, points, at) = if missile.homing {
            // Until it has moved there is no telling how fast it goes.
            let Some(homing) = seen.thrown(since, &system.definition) else {
                return;
            };
            let mut launch = Box::new(homing.flight.launched());
            seen.figures.tie(&homing, &mut launch);
            if missile.inflictor.is_none() {
                // Stock gives an attack's missile no other points.
                launch.complete();
            }
            let mut points = ControlPoints::clone(&launch);
            homing.flight.place(&mut points);
            (Some(homing), Some(launch), points, homing.flight.started())
        } else {
            let mut points = ControlPoints::default();
            seen.place_unguided(&mut points);
            (None, None, points, seen.micros)
        };
        self.next_projectile_id = self.next_projectile_id.saturating_add(1);
        let Some(id) = FxEffectId::new((1_u64 << 62) | self.next_projectile_id) else {
            return;
        };
        let variation = (u64::from(missile.id.generation()) << 32) | u64::from(missile.id.index());
        self.push_live_effect(LiveEffect {
            ability: system.ability,
            template: system.template,
            start: FxStart {
                at: GameTime::from_micros(at),
                id,
                variation,
                held: true,
            },
            definition: system.definition,
            launch,
            points,
            parts: system.parts,
            binding: EffectBinding::Projectile {
                projectile_id: missile.id,
                homing,
                ending_sent: false,
            },
            last_sync_micros: Some(seen.micros),
            pending_actions: Vec::new(),
        });
    }

    fn missile_system(&self, seen: &Missile<'_>) -> Option<MissileSystem> {
        match seen.missile.inflictor {
            Some(Inflictor::Ability(ability)) => Some(MissileSystem {
                ability: Some(ability),
                template: None,
                definition: Arc::clone(self.compiled.get(&ability)?),
                parts: self
                    .ability_parts
                    .get(&ability)
                    .cloned()
                    .unwrap_or_default(),
            }),
            Some(_) => None,
            None => {
                let template = projectile_template_key(seen.missile, seen.figures.around.frame)?;
                Some(MissileSystem {
                    ability: None,
                    template: Some(template),
                    definition: Arc::clone(self.unit_projectiles.get(template)?),
                    parts: self
                        .unit_projectile_parts
                        .get(template)
                        .cloned()
                        .unwrap_or_default(),
                })
            }
        }
    }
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

/// The units of a frame as they are drawn, for what leaves and meets their bodies.
#[derive(Clone, Copy)]
pub(super) struct Figures<'a> {
    pub around: Surroundings<'a>,
    pub combat_meta: &'a BTreeMap<String, UnitCombatMeta>,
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
        let ground = self.around.terrain.height_at(unit.observation().pos);
        if homing.covers_target
            && let Some(body) = self.around.poses.body(&unit, ground)
        {
            let covered = ControlPoint {
                hitboxes: Some(body.hitboxes),
                ..points[LANDING].clone()
            };
            points.set(LANDING, covered);
            points.set_bone_transforms(LANDING, body.joints);
            points.set_model_origin(LANDING, body.root.position, body.root.rotation);
        }
    }

    /// Where a unit holds what it throws: an attachment, or straight above it when its model
    /// does not have that.
    fn hand(&self, unit: &UnitSample<'_>, attachment: &str) -> AttachmentPose {
        let posed = self.attachment(unit, attachment);
        posed.unwrap_or_else(|| self.above(unit, |meta| meta.attack_attach_z))
    }

    /// Where a unit is hit.
    fn hit(&self, unit: &UnitSample<'_>) -> AttachmentPose {
        let posed = self.attachment(unit, HIT_ATTACHMENT);
        posed.unwrap_or_else(|| self.above(unit, |meta| meta.hitloc_z))
    }

    fn attachment(&self, unit: &UnitSample<'_>, name: &str) -> Option<AttachmentPose> {
        let ground = self.around.terrain.height_at(unit.observation().pos);
        self.around.poses.attachment(unit, ground, name)
    }

    fn above(
        &self,
        unit: &UnitSample<'_>,
        of: impl Fn(&UnitCombatMeta) -> Option<i16>,
    ) -> AttachmentPose {
        let observed = unit.observation();
        let root = root_of(unit, self.around.terrain.height_at(observed.pos));
        let template = observed.template.and_then(|template| template.key());
        AttachmentPose {
            position: root.position + FxVec3::Z * height(self.meta(template), of),
            ..root
        }
    }

    fn meta(&self, template: Option<&str>) -> Option<&UnitCombatMeta> {
        self.combat_meta.get(template?)
    }

    fn ground(&self, pos: FixedVec2) -> f32 {
        self.around.terrain.height_at(pos).raw as f32 / 65536.0
    }
}

/// One missile on one frame.
struct Missile<'a> {
    figures: Figures<'a>,
    missile: &'a ProjectileView,
    micros: i64,
}

impl Missile<'_> {
    fn follow(&self, effect: &mut LiveEffect) {
        let EffectBinding::Projectile { homing, .. } = &mut effect.binding else {
            return;
        };
        let Some(homing) = homing else {
            self.place_unguided(&mut effect.points);
            return;
        };
        homing.target = self.missile.target.or(homing.target);
        if let Some(sighting) = self.sight(Some(&homing.flight)) {
            homing.flight.follow(sighting);
            homing.flight.place(&mut effect.points);
        }
    }

    /// Its flight from the hand that threw it. One too far from its thrower to have left it
    /// `since` the last frame, as when it bounces on from a target, starts where it is.
    fn thrown(&self, since: Option<i64>, definition: &SystemDefinition) -> Option<Homing> {
        let sighting = self.sight(None)?;
        let thrower = self.thrower().filter(|unit| {
            let flown = (sighting.missile - ground_plane(unit.observation().pos)).length();
            let most = since.map_or(f32::MAX, |micros| {
                sighting.speed * (micros as f32 / 1_000_000.0 + self.tick())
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

    fn sight(&self, known: Option<&Flight>) -> Option<Sighting> {
        let frame = self.figures.around.frame;
        let start = ground_plane(self.missile.pos);
        let fraction = f32::from(frame.header().fraction) / 65536.0;
        let next = frame
            .projectile_next(self.missile.id)
            .map(|(next, ticks)| (ground_plane(next), ticks.max(1) as f32));
        let speed = next
            .map(|(next, ticks)| (next - start).length() / (ticks * self.tick()))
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
        let missile = match next {
            Some((next, ticks)) => start.lerp(next, (fraction / ticks).min(1.0)),
            // It lands before the next tick.
            None if (target - start).length() <= speed * self.tick() * 1.01 => {
                start.lerp(target, fraction)
            }
            None => start,
        };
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
        if unit.observation().kind == UnitKind::Tower {
            return TOWER_PROJECTILE_COLLISION_SIZE;
        }
        self.definition(unit).map_or(0.0, |unit| unit.bound as f32)
    }

    /// How high above the ground its kind of thrower lets go.
    fn hand_height(&self) -> f32 {
        let template = projectile_template_key(self.missile, self.figures.around.frame);
        height(self.figures.meta(template), |meta| meta.attack_attach_z)
    }

    fn tick(&self) -> f32 {
        1.0 / f32::from(self.figures.around.frame.rate().per_second())
    }

    /// The control points of a missile that homes on nothing: all on the missile itself.
    fn place_unguided(&self, points: &mut ControlPoints) {
        let frame = self.figures.around.frame;
        let fraction = f32::from(frame.header().fraction) / 65536.0;
        let start = ground_plane(self.missile.pos);
        let next = frame
            .projectile_next(self.missile.id)
            .map(|(next, ticks)| (next, ticks.max(1) as f32));
        let place = next.map_or(start, |(next, ticks)| {
            start.lerp(ground_plane(next), (fraction / ticks).min(1.0))
        });
        let level = |place: Vec2| {
            let [x, y] = place.to_array().map(|v| dotaoss_proto::Fixed {
                raw: libm::roundf(v * 65536.0) as i32,
            });
            place.extend(self.figures.ground(FixedVec2 { x, y }))
        };
        let velocity = next.map_or(FxVec3::ZERO, |(next, ticks)| {
            (level(ground_plane(next)) - level(start)) / (ticks * self.tick())
        });
        let body = ControlPoint {
            pos: level(place) + FxVec3::Z * self.hand_height(),
            orientation: facing_quat(self.missile.facing),
            entity_velocity: velocity,
            ..ControlPoint::default()
        };
        if let Some(target) = CpIndex::new(1) {
            points.set_transform(target, body.pos, body.orientation);
        }
        if let Some(speed) = CpIndex::new(2) {
            let pos = FxVec3::new(velocity.length(), 0.0, 0.0);
            points.set_transform(speed, pos, Quat::IDENTITY);
        }
        if let Some(head) = CpIndex::new(3) {
            points.set(head, body.clone());
        }
        points.set(CpIndex::ORIGIN, body);
    }
}

fn ground_plane(pos: FixedVec2) -> Vec2 {
    Vec2::new(pos.x.raw as f32, pos.y.raw as f32) / 65536.0
}

fn drawn_at(unit: &UnitSample<'_>) -> Vec2 {
    let [x, y] = unit.transform().xy;
    Vec2::new(x as f32, y as f32) / 65536.0
}

/// A cooked height, or half the model's.
fn height(meta: Option<&UnitCombatMeta>, of: impl Fn(&UnitCombatMeta) -> Option<i16>) -> f32 {
    meta.and_then(|meta| of(meta).or_else(|| Some(meta.bounds_height? / 2)))
        .map_or(0.0, f32::from)
}
