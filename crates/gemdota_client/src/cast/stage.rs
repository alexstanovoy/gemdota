//! Every body of a frame as it is drawn: of units, of the fallen and of what lies about.
use super::*;
use dotaoss_proto::EffectView;
use gemdota_engine::api::EffectChange;

/// As far around a unit as anything of it reaches, in world units: nothing of it is left out of a
/// picture that shows a part of that.
const UNIT_RADIUS: u16 = 256;
/// The same of what lies about, which is smaller than any hero.
const PROP_RADIUS: u16 = 128;

/// What there is to know of all units besides themselves.
struct Told<'a> {
    combat_meta: &'a BTreeMap<String, UnitCombatMeta>,
    given: Given,
    changed: Changed,
}

/// What a frame draws so far.
struct Stage<'a> {
    frame: &'a WorldFrame<'a>,
    terrain: &'a TerrainGrid,
    actors: Vec<ActorDraw>,
    /// How many of each model there are, for a pool holds only so many.
    counts: BTreeMap<(Link<Model>, u16), usize>,
    capped: u64,
}

struct StagedActor<'a> {
    rig: &'a ActorRig,
    anim: &'a mut ActorAnim,
    key: InstanceKey,
    bracket: [BracketTransform; 2],
    instance: Instance,
}

/// Something that lies about, and where.
struct StagedProp<'a> {
    name: &'a str,
    key: InstanceKey,
    pos: Vec2,
    z: i32,
    facing: u16,
}

fn at_height(z: i32, scale: f32) -> DrawTransform {
    let mut transform = DrawTransform::IDENTITY;
    transform.origin[2] = z;
    transform.scale = scale;
    transform
}

impl Stage<'_> {
    /// Whether the pool of a model takes one more.
    fn takes(&mut self, model: (Link<Model>, u16), most: usize) -> bool {
        let count = self.counts.entry(model).or_insert(0);
        if *count >= most {
            self.capped = self.capped.saturating_add(1);
            return false;
        }
        *count += 1;
        true
    }

    /// Draw a unit in its pose, of its size and turned as it has rolled.
    fn draw_unit(&mut self, rig: &ActorRig, anim: &mut ActorAnim, unit: &UnitSample<'_>) {
        let [mut from, mut to] = unit
            .elevation_bracket(self.terrain)
            .map(|z| at_height(z.raw, rig.scale * anim.size));
        if let Some(rolled) = &anim.rolled {
            [from.rotation, to.rotation] = rolled.over(unit.bracket()).map(|turn| turn.to_array());
        }
        let [red, green, blue] = unit.placed().map_or([1.0; 3], |placed| {
            let parts = placed.colour;
            parts.map(|part| srgb_to_linear(f32::from(part) / 255.0))
        });
        self.draw(StagedActor {
            rig,
            anim,
            key: unit.key(),
            bracket: unit.bracket(),
            instance: Instance {
                from,
                to,
                radius: UNIT_RADIUS,
                tint: [red, green, blue, 1.0],
                cut: None,
            },
        });
    }

    fn draw(&mut self, staged: StagedActor<'_>) {
        let StagedActor {
            rig,
            anim,
            key,
            bracket,
            instance,
        } = staged;
        let most = if rig.is_hero {
            HERO_MODEL_POOL_CAPACITY
        } else {
            UNIT_MODEL_POOL_CAPACITY
        };
        if !self.takes((rig.model, rig.skin), most) {
            return;
        }
        anim.staged_wearables.clear();
        let bones = u16::try_from(rig.bone_count).unwrap_or(u16::MAX);
        let at = self.frame.game_time();
        let body = animator_digest(rig.model, bones, &anim.animator, at);
        let draw = |model, skin, part, bone_count, anim_digest| ActorDraw {
            draw_key: DrawKey {
                pass: DrawPass::Opaque,
                variant: skin,
                material_key: ResidencyKey::ZERO,
                mesh_key: ResidencyKey::from_link(model),
                instance_key: key,
                part,
            },
            model,
            skin,
            is_hero: rig.is_hero,
            offscreen: false,
            bracket,
            instance,
            bone_count,
            anim_digest,
            face: Vec::new(),
        };
        self.actors.push(draw(rig.model, rig.skin, 0, bones, body));
        let is_empty_handed = anim.has_thrown();
        for (index, wearable) in rig.wearables.iter().enumerate() {
            let is_out = is_empty_handed && wearable.is_weapon;
            let model = (wearable.model, wearable.skin);
            if is_out || !self.takes(model, most) {
                continue;
            }
            let part = (index + 1) as u32;
            anim.staged_wearables.push((part, index));
            let bones = u16::try_from(wearable.bone_merge.len()).unwrap_or(u16::MAX);
            let worn = wearable_anim_digest(body, wearable.model, wearable.merge_digest);
            let worn = draw(wearable.model, wearable.skin, part, bones, worn);
            self.actors.push(worn);
        }
    }
}

impl Cast {
    /// Update persistent `Animator`s for every visible rigged unit and retained dying corpse,
    /// emitting canonical `ActorDraw`s sorted strictly by `DrawKey` and deterministically capping
    /// instances per `(model, skin)` to its pool capacity.
    /// Every authored marker passed on the way is `reached` once.
    pub fn stage_actors(
        &mut self,
        frame: &WorldFrame<'_>,
        terrain: &TerrainGrid,
        combat_meta: &BTreeMap<String, UnitCombatMeta>,
        reached: &mut dyn FnMut(ReachedMarker<'_>),
    ) -> Vec<ActorDraw> {
        let mut stage = Stage {
            frame,
            terrain,
            actors: Vec::new(),
            counts: BTreeMap::new(),
            capped: 0,
        };
        let mut units: Vec<_> = frame.units().collect();
        units.sort_by_key(UnitSample::key);
        let told = Told {
            combat_meta,
            given: Given::read(&self.gestures, frame),
            changed: self.changes.changed(frame),
        };
        let mut staged = BTreeSet::new();
        for unit in units {
            let id = unit.observation().id;
            if self.stage_unit(&mut stage, &unit, &told, reached) {
                staged.insert(id);
            }
        }
        self.stage_corpses(&mut stage, &staged, &told.changed, reached);
        self.anims.retain(|id, _| staged.contains(id));
        self.stage_props(&mut stage, &staged);
        self.actors_capped = self.actors_capped.saturating_add(stage.capped);
        let mut actors = stage.actors;
        actors.sort_by_key(|actor| actor.draw_key);
        actors
    }

    /// Pose a unit and draw it, if it has a body in the world. Whether it has a rig.
    fn stage_unit(
        &mut self,
        stage: &mut Stage<'_>,
        unit: &UnitSample<'_>,
        told: &Told<'_>,
        reached: &mut dyn FnMut(ReachedMarker<'_>),
    ) -> bool {
        let obs = unit.observation();
        let frame = stage.frame;
        // Clear any corpse entry immediately if its EntityId reappeared alive
        // (respawn, Aegis, Reincarnation, or Demo Hero reset).
        let fell = self.corpses.get(&obs.id).map(|corpse| corpse.death_time);
        if fell.is_some_and(|fell| fell <= frame.game_time()) {
            self.corpses.remove(&obs.id);
        }
        let Some(look) = self.look_of(obs, frame) else {
            return false;
        };
        let Some(rig) = self.rigs.get(&look) else {
            return false;
        };
        let key = unit.key();
        let anim = self
            .anims
            .entry(obs.id)
            .or_insert_with(|| ActorAnim::new(look, key, rig));
        if anim.look != look {
            *anim = ActorAnim::new(look, key, rig);
        }
        let scene = Scene {
            rig,
            meta: combat_meta_of(look.template, told.combat_meta),
            unit,
            frame,
            recent_cast: frame.recent_cast(obs.id),
            given: &told.given,
            changes: &self.changes,
        };
        anim.drive(&scene, &mut self.pose_errors, reached);
        let of_it = (obs.template, &obs.effects[..]);
        let changed = told.changed.get(&obs.id);
        anim.size = size_of(&self.changes, frame, of_it, changed, rig.form_scale);
        anim.rolled = rig
            .roll
            .and_then(|radius| Rolled::along(frame.way(obs.id), f32::from(radius)));
        if has_body(obs) {
            stage.draw_unit(rig, anim, unit);
        }
        true
    }

    /// Prune corpses from a previous epoch (e.g. replay seek / reset) and drive active corpses
    /// deterministically via `ACT_DOTA_DIE` -> `dota_unit_sink_delay` hold -> `dota_unit_sink_speed`
    /// opaque terrain sink until the scaled mesh height is submerged beneath ground.
    fn stage_corpses(
        &mut self,
        stage: &mut Stage<'_>,
        alive: &BTreeSet<EntityId>,
        changed: &Changed,
        reached: &mut dyn FnMut(ReachedMarker<'_>),
    ) {
        let epoch = stage.frame.header().epoch;
        let rigs = &self.rigs;
        let changes = &self.changes;
        let pose_errors = &mut self.pose_errors;
        self.corpses.retain(|&id, corpse| {
            if corpse.epoch != epoch {
                return false;
            }
            if alive.contains(&id) {
                return true;
            }
            // All that made it larger has left it, and it is on its way back from that.
            let of_it = (Some(corpse.template), &[][..]);
            let frame = stage.frame;
            let size = |form| size_of(changes, frame, of_it, changed.get(&id), form);
            corpse.stage(stage, (rigs, &size), id, pose_errors, reached)
        });
    }

    /// Stage 3D world props: visible runes, dropped ground items, and Lotus Pool orbs.
    fn stage_props(&mut self, stage: &mut Stage<'_>, staged: &BTreeSet<EntityId>) {
        let (frame, terrain) = (stage.frame, stage.terrain);
        let mut shown = BTreeSet::new();
        for rune in frame.runes() {
            let prop = StagedProp {
                name: Self::rune_prop_key(rune.kind),
                key: key_of(rune.id),
                pos: rune.pos,
                z: terrain.height_at(rune.pos).raw,
                facing: 0,
            };
            self.stage_prop(stage, &mut shown, prop);
        }
        for loot in frame.loot() {
            let Some(name) = self.loot_prop_key(loot.item) else {
                continue;
            };
            let prop = StagedProp {
                name: &name,
                key: key_of(loot.id),
                pos: loot.pos,
                z: terrain.height_at(loot.pos).raw,
                facing: 0,
            };
            self.stage_prop(stage, &mut shown, prop);
        }
        self.stage_pools(stage, &mut shown, staged);
        self.prop_anims.retain(|key, _| shown.contains(key));
    }

    fn stage_prop(
        &mut self,
        stage: &mut Stage<'_>,
        shown: &mut BTreeSet<InstanceKey>,
        prop: StagedProp<'_>,
    ) {
        let Some(rig) = self.prop_rigs.get(prop.name) else {
            return;
        };
        if !stage.takes((rig.model, rig.skin), UNIT_MODEL_POOL_CAPACITY) {
            return;
        }
        shown.insert(prop.key);
        let new = || PropAnim::new(prop.name.to_owned(), prop.key, rig);
        let anim = self.prop_anims.entry(prop.key).or_insert_with(new);
        if anim.prop_key != prop.name {
            *anim = new();
        }
        let at = stage.frame.game_time();
        anim.ensure_idle(rig, at);
        let place = BracketTransform {
            xy: [prop.pos.x.raw, prop.pos.y.raw],
            facing: prop.facing,
        };
        let transform = at_height(prop.z, rig.scale);
        let bones = u16::try_from(rig.bone_count).unwrap_or(u16::MAX);
        stage.actors.push(ActorDraw {
            draw_key: DrawKey {
                pass: DrawPass::Opaque,
                variant: rig.skin,
                material_key: ResidencyKey::ZERO,
                mesh_key: ResidencyKey::from_link(rig.model),
                instance_key: prop.key,
                part: 0,
            },
            model: rig.model,
            skin: rig.skin,
            is_hero: false,
            offscreen: false,
            bracket: [place, place],
            instance: Instance {
                from: transform,
                to: transform,
                radius: PROP_RADIUS,
                tint: [1.0; 4],
                cut: None,
            },
            bone_count: bones,
            anim_digest: animator_digest(rig.model, bones, &anim.animator, at),
            face: Vec::new(),
        });
    }

    fn stage_pools(
        &mut self,
        stage: &mut Stage<'_>,
        shown: &mut BTreeSet<InstanceKey>,
        staged: &BTreeSet<EntityId>,
    ) {
        let own = self.prop_rigs.get(WORLD_LOTUS_POOL_APPEARANCE);
        let slots = if self.lotus_orb_slots.is_empty() {
            own.map(|rig| rig.lotus_orb_slots.clone())
                .unwrap_or_default()
        } else {
            self.lotus_orb_slots.clone()
        };
        let frame = stage.frame;
        let has_own_pools = frame.map_id() == dotaoss_core::DOTA_ID;
        for pool in frame.pools() {
            let Some(unit) = frame.unit(pool.id) else {
                continue;
            };
            let place = unit.transform();
            let [x, y] = place.xy.map(|raw| Fixed { raw });
            let pos = Vec2 { x, y };
            let z = unit.elevation(stage.terrain).raw;
            if !has_own_pools && !staged.contains(&pool.id) {
                let prop = StagedProp {
                    name: WORLD_LOTUS_POOL_APPEARANCE,
                    key: lotus_key(pool.id, 0),
                    pos,
                    z,
                    facing: place.facing,
                };
                self.stage_prop(stage, shown, prop);
            }
            let slots = slots.iter().cycle().take(usize::from(pool.lotuses));
            for (number, slot) in (1..).zip(slots) {
                let orb = lotus(pool.id, number, *slot, (pos, z, place.facing));
                self.stage_prop(stage, shown, orb);
            }
        }
    }
}

/// How many times as large as usual a unit is with these effects on it, in a form that is so many
/// times as large as the unit itself.
fn size_of(
    changes: &BodyChanges,
    frame: &WorldFrame<'_>,
    (template, effects): (Option<UnitTemplateId>, &[EffectView]),
    changed: Option<&Vec<(EffectChange, i64)>>,
    form: f32,
) -> f32 {
    let has_scepter = |id| {
        let caster = frame.unit(id);
        caster.is_some_and(|caster| has_scepter(frame.players(), caster.observation()))
    };
    let ticks_per_second = frame.rate().per_second() as f32;
    changes.size(&SizedBody {
        template,
        effects,
        changed: changed.map_or(&[], Vec::as_slice),
        form,
        now: frame.game_time().0,
        since_told: frame.since_snapshot_q16() as f32 / 65536.0 / ticks_per_second,
        ticks_per_second,
        has_scepter: &has_scepter,
    })
}

fn key_of(id: EntityId) -> InstanceKey {
    InstanceKey {
        slot: id.index(),
        generation: id.generation(),
    }
}

/// Of the pool itself at zero, and of its flowers from one on.
fn lotus_key(pool: EntityId, number: u32) -> InstanceKey {
    InstanceKey {
        slot: pool.index(),
        generation: LOTUS_ORB_INSTANCE_TAG
            | (number << 24)
            | (pool.generation() & LOTUS_ORB_GENERATION_MASK),
    }
}

/// A flower of a pool that stands here and faces there.
fn lotus(
    pool: EntityId,
    number: u32,
    slot: [f32; 3],
    (pos, z, facing): (Vec2, i32, u16),
) -> StagedProp<'static> {
    use core::f32::consts::TAU;
    let yaw = f32::from(facing) * (TAU / 65536.0);
    let (sin, cos) = (libm::sinf(yaw), libm::cosf(yaw));
    let dx = slot[0] * cos - slot[1] * sin;
    let dy = slot[0] * sin + slot[1] * cos;
    let moved = |raw: i32, by: f32| raw.saturating_add(libm::roundf(by * 65536.0) as i32);
    StagedProp {
        name: WORLD_LOTUS_ORB_APPEARANCE,
        key: lotus_key(pool, number),
        pos: Vec2 {
            x: Fixed {
                raw: moved(pos.x.raw, dx),
            },
            y: Fixed {
                raw: moved(pos.y.raw, dy),
            },
        },
        z: moved(z, slot[2]),
        facing: (libm::atan2f(dy, dx).rem_euclid(TAU) * (65536.0 / TAU)) as u16,
    }
}

impl CorpseState {
    /// What it lies in, and its rig.
    fn rig<'a>(
        &mut self,
        rigs: &'a BTreeMap<Look, ActorRig>,
        is_night: bool,
    ) -> Option<(Look, &'a ActorRig)> {
        let plain = Look::plain(self.template);
        let by_night = *self.died_by_night.get_or_insert(is_night);
        let form = self.forms[usize::from(by_night)];
        let formed = Look { form, ..plain };
        let looks = [formed, plain].into_iter();
        looks
            .filter_map(|look| Some((look, rigs.get(&look)?)))
            .next()
    }

    /// Have it begin to fall. Whether its model can.
    fn fall(&mut self, id: EntityId, look: Look, rig: &ActorRig, pose_errors: &mut u64) -> bool {
        if rig.activities.die.is_none() {
            return false;
        }
        let mut anim = ActorAnim::new(look, self.instance_key, rig);
        let mods = rig.activities.collect_modifiers(self.modifiers);
        let falls = (BaseMode::Dead, rig.activities.die, Phase::Death);
        anim.force_base(id, falls, &mods, self.death_time, pose_errors);
        if anim.base_mode != BaseMode::Dead {
            return false;
        }
        let playing = anim.animator.current(Slot::Base);
        let length = playing.and_then(|playing| {
            rig.graph
                .duration(playing.sequence, anim.animator.drivers())
        });
        self.clip_duration_us = length.map_or(0, |length| i64::from(length.0));
        self.anim = Some(anim);
        true
    }

    /// How far it has sunk into the ground by `at`. None once nothing of it is left.
    fn sunk(&self, rig: &ActorRig, at: GameTime) -> Option<f32> {
        use gemdota_assets::constants::{UNIT_SINK_DELAY_SECS, UNIT_SINK_SPEED};
        let micros = |seconds: f32| libm::roundf(seconds * 1_000_000.0) as i64;
        let elapsed = at.0.saturating_sub(self.death_time.0);
        let sinks_after = self
            .clip_duration_us
            .saturating_add(micros(UNIT_SINK_DELAY_SECS));
        let depth = rig.bounds_height.max(1.0);
        if elapsed >= sinks_after.saturating_add(micros(depth / UNIT_SINK_SPEED)) {
            return None;
        }
        let sinking = elapsed.saturating_sub(sinks_after).max(0);
        Some(((sinking as f32 * 1e-6) * UNIT_SINK_SPEED).min(depth))
    }

    /// Pose it and draw it, of its size in a form that is so many times as large as the unit. False once
    /// it is gone for good.
    fn stage(
        &mut self,
        stage: &mut Stage<'_>,
        (rigs, size): (&BTreeMap<Look, ActorRig>, &dyn Fn(f32) -> f32),
        id: EntityId,
        pose_errors: &mut u64,
        reached: &mut dyn FnMut(ReachedMarker<'_>),
    ) -> bool {
        let at = stage.frame.game_time();
        if at < self.death_time {
            self.anim = None;
            return true;
        }
        let Some((look, rig)) = self.rig(rigs, stage.frame.night()) else {
            return true;
        };
        let has_begun = self.anim.as_ref().is_some_and(|anim| anim.look == look);
        if !has_begun && !self.fall(id, look, rig, pose_errors) {
            return false;
        }
        let Some(sunk) = self.sunk(rig, at) else {
            return false;
        };
        let Some(anim) = self.anim.as_mut() else {
            return true;
        };
        anim.drain_markers(id, at, rig, reached);
        anim.last_time = at;
        anim.size = size(rig.form_scale);
        let ground = stage.terrain.height_at(self.pos).raw;
        let z = ground.saturating_sub(libm::roundf(sunk * 65536.0) as i32);
        let transform = at_height(z, rig.scale * anim.size);
        stage.draw(StagedActor {
            rig,
            anim,
            key: self.instance_key,
            bracket: self.bracket,
            instance: Instance {
                from: transform,
                to: transform,
                radius: UNIT_RADIUS,
                tint: [1.0; 4],
                cut: None,
            },
        });
        true
    }
}
