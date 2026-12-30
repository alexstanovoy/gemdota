//! One tick's facts and view changes, each resolved to the stock binding it raises. Nothing here
//! names a hero, an ability or an item: the cooked tables do.
use super::{
    Part, Soundtrack, change,
    desk::Desk,
    projection::point,
    scene::{
        CAST_SECONDS, Digest, Loop, Missile, MissileKind, Scene, Sequel, Windup,
        launched_as_attack, name,
    },
};
use crate::api::{Fact, TickContext, gold_earned, is_attack_ability};
use crate::values::Growth;
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};
use dotaoss_proto::{
    AbilityId, EntityId, EventKind, Fixed, FlightEnd, Inflictor, ItemId, ObjectiveKind, SlotId,
    Team, UnitKind, UnitView, Vec2, WorldView,
};
use gemdota_audio::{
    Audience, AudioEngine, End, Error, HookId, Key, Origin, Origins, Perspective, Point, Request,
    SAMPLE_RATE, Source, Trigger,
};

/// How far a hero reaches for an item on the ground, with room for one tick of walking.
const HAND_REACH: i32 = 400;

/// What a tick can bring about once without a fact of its own, in the order the numbers go.
#[derive(Clone, Copy)]
#[repr(u32)]
enum Change {
    Combine,
    Sell,
    AghScepter,
    AghShard,
    LevelUp,
    Daylight,
    RadiantHorn,
    DireHorn,
    /// Followed by one number for each team.
    Radar,
}

/// A fact's place in the world, at the precision the viewer was given it.
type Elevation<'a> = &'a mut dyn FnMut(Vec2) -> Option<Fixed>;

pub(super) struct Tick<'a> {
    pub engine: &'a mut AudioEngine,
    pub desk: &'a Desk,
    pub scene: &'a mut Scene,
    pub view: &'a WorldView,
    pub digest: &'a Digest,
    pub game_tick: i64,
    /// Ticks in a second, for what repeats once in one.
    pub second: i64,
    pub night: bool,
    pub base: Request,
    pub attachment: u16,
    pub seat: Option<SlotId>,
    /// The side this viewer is on. Whoever watches both is on neither.
    pub side: Option<Team>,
    pub paid_gold: i32,
    pub elevation: Elevation<'a>,
}

impl Soundtrack {
    /// The listener's explicit emitter grants are checked by the audio engine
    /// before any selection or side effect, independently of the visible unit.
    pub fn commits(
        &mut self,
        context: &TickContext<'_>,
        audience: Audience,
        attachment: u16,
        mut elevation: impl FnMut(Vec2) -> Option<Fixed>,
    ) -> Result<(), Error> {
        let (Some(game_tick), Some(view)) = (context.game_tick(), context.view()) else {
            return Ok(());
        };
        let base = Request {
            epoch: self.epoch,
            key: Key::default(),
            at: self.game(game_tick),
            audience,
            source: None,
        };
        let digest = Digest::read(context, view, &self.scene);
        let seat = self.seat();
        let side = match self.engine.perspective() {
            Perspective::Player { team: 0, .. } => Some(Team::Radiant),
            Perspective::Player { .. } => Some(Team::Dire),
            Perspective::Spectator => None,
        };
        if let Some(desk) = &self.desk {
            let mut tick = Tick {
                engine: &mut self.engine,
                desk,
                scene: &mut self.scene,
                view,
                digest: &digest,
                game_tick,
                second: i64::from(self.hz.get()),
                night: night(view, context.pregame()),
                base,
                attachment,
                seat,
                side,
                paid_gold: 0,
                elevation: &mut elevation,
            };
            if tick.scene.game_tick.is_none() {
                tick.resume()?;
            }
            tick.remember_projectiles();
            for fact in context.facts() {
                tick.fact(&fact)?;
            }
            tick.changes()?;
        }
        self.expect_view(view);
        self.announce(context, view, &digest, game_tick)?;
        self.speak(context, view, &digest, base, attachment)?;
        self.follow_score(context, view, &digest, game_tick)?;
        self.scene
            .remember(view, game_tick, i64::from(self.hz.get()));
        Ok(())
    }
}

impl Tick<'_> {
    pub fn hero(&self) -> Option<EntityId> {
        self.view.player(self.seat?)?.unit
    }

    fn unit(&self, id: EntityId) -> Source {
        Source::Follow(Soundtrack::emitter(id, self.attachment))
    }

    fn point(&mut self, at: Vec2) -> Option<Point> {
        point(at, self.elevation)
    }

    fn spot(&mut self, at: Vec2) -> Origins {
        Origins {
            point: self.point(at),
            ..Origins::default()
        }
    }

    fn at_unit(&self, id: EntityId) -> Origins {
        Origins {
            caster: Some(self.unit(id)),
            ..Origins::default()
        }
    }

    fn fire(
        &mut self,
        hook: Option<HookId>,
        occurrence: u64,
        part: Part,
        origins: Origins,
    ) -> Result<(), Error> {
        let Some(hook) = hook else {
            return Ok(());
        };
        let request = self.request(occurrence, part, origins);
        self.desk.hooks.fire_at(self.engine, hook, request, origins)
    }

    fn request(&self, occurrence: u64, part: Part, origins: Origins) -> Request {
        let point = origins.point.map(Source::WorldPoint);
        Request {
            key: key(occurrence, part),
            source: origins.caster.or(origins.target).or(point),
            ..self.base
        }
    }

    /// A cue without a place of its own, for everyone this viewer stands for.
    fn notice(&mut self, trigger: Trigger, subject: &str, occurrence: u64) -> Result<(), Error> {
        let heard = Origins {
            caster: Some(Source::Listener),
            ..Origins::default()
        };
        let hook = self.desk.hooks.lookup(trigger, subject);
        self.fire(hook, occurrence, Part::Notice, heard)
    }

    /// A cue about the player's own purse, bag or hero. A spectator has none.
    fn own(
        &mut self,
        trigger: Trigger,
        subject: &str,
        occurrence: u64,
        part: Part,
    ) -> Result<(), Error> {
        let hook = self.desk.hooks.lookup(trigger, subject);
        let (Some(seat), Some(hook)) = (self.seat, hook) else {
            return Ok(());
        };
        let request = Request {
            key: key(occurrence, part),
            audience: Audience::Player(u16::from(seat.index())),
            source: Some(Source::Listener),
            ..self.base
        };
        self.desk.hooks.fire(self.engine, hook, request)
    }

    fn world(&mut self, subject: &str, occurrence: u64, origins: Origins) -> Result<(), Error> {
        let hook = self.desk.hooks.lookup(Trigger::World, subject);
        self.fire(hook, occurrence, Part::World, origins)
    }

    fn fact(&mut self, fact: &Fact<'_>) -> Result<(), Error> {
        let earned = self.earned(fact.event());
        self.paid_gold = self.paid_gold.saturating_add(earned);
        let paid = earned > 0;
        self.happened(fact, paid)?;
        if paid {
            self.own(Trigger::GoldAward, "", fact.occurrence().id(), Part::Purse)?;
        }
        Ok(())
    }

    /// What everyone hears of a fact, which has `paid` the player or has not.
    fn happened(&mut self, fact: &Fact<'_>, paid: bool) -> Result<(), Error> {
        let id = fact.occurrence().id();
        match fact.event() {
            EventKind::AbilityCast { .. } => self.cast(id, fact.event()),
            EventKind::AttackLaunched { attacker, target } => self.launch(id, *attacker, *target),
            EventKind::ProjectileLaunched {
                missile,
                source,
                inflictor,
                ..
            } => {
                let attacker = source.as_deref().copied();
                let seen = attacker.and_then(|id| self.scene.seen(self.view, id));
                let kind = match *inflictor {
                    Some(by) if !launched_as_attack(Some(by), attacker, &self.digest.attackers) => {
                        MissileKind::Spell(by)
                    }
                    _ => MissileKind::Attack {
                        buff: attacker
                            .and_then(|who| self.buff_attack_inflictor(who).map(|(inf, _)| inf)),
                    },
                };
                self.scene.missiles.insert(
                    *missile,
                    Missile {
                        attacker: seen.and_then(|seen| seen.name),
                        kind,
                    },
                );
                if let MissileKind::Spell(by) = kind {
                    let origins = self.between(attacker, None);
                    let hook = self
                        .desk
                        .hooks
                        .result(Trigger::LAUNCHED_RESULT)
                        .and_then(|role| self.desk.inflictor(by, role));
                    self.fire(hook, id, Part::Launch, origins)?;
                }
                Ok(())
            }
            EventKind::ProjectileEnded {
                missile,
                at,
                target,
                reason: FlightEnd::Impact,
                ..
            } => self.impact(id, *missile, *at, *target),
            EventKind::ProjectileEnded { missile, .. } => {
                self.scene.missiles.remove(missile);
                self.scene.contacted_missiles.remove(missile);
                Ok(())
            }
            EventKind::Damaged {
                source,
                target,
                inflictor,
                critical,
                ..
            } => {
                if *critical {
                    self.critical(id, *source, *target)?;
                }
                self.harm(id, *source, *target, *inflictor)
            }
            EventKind::Healed {
                source,
                target,
                inflictor: Some(inflictor),
                ..
            } => {
                let origins = self.between(*source, Some(*target));
                let healed = self.desk.inflictor(*inflictor, Trigger::Healed);
                self.fire(healed, id, Part::Harm, origins)?;
                let outcome = self.desk.inflictor(*inflictor, Trigger::ItemOutcome);
                self.fire(outcome, id, Part::Outcome, origins)
            }
            EventKind::Died {
                unit,
                killer,
                denied,
                ..
            } => {
                // A hero that ends its own life has denied nobody.
                let own = killer.filter(|killer| killer != unit);
                let deny = *denied && own.is_some() && own == self.hero();
                self.death(id, *unit)?;
                if deny && !paid {
                    self.own(Trigger::Deny, "", id, Part::Purse)?;
                }
                Ok(())
            }
            EventKind::StructureDestroyed {
                unit, team, kind, ..
            } => self.fall(id, *unit, *team, *kind),
            _ => self.errand(id, fact.event()),
        }
    }

    /// Gold `event` added to the player's own purse on this tick.
    fn earned(&self, event: &EventKind) -> i32 {
        let Some(seat) = self.seat else {
            return 0;
        };
        let player = self.view.player(seat);
        player.map_or(0, |player| {
            let payee = |unit| {
                let seen = self.scene.seen(self.view, unit)?;
                Some((seen.owner, seen.team))
            };
            gold_earned(event, (seat, player.team), payee)
        })
    }

    /// Items, runes and the places of the map.
    fn errand(&mut self, id: u64, event: &EventKind) -> Result<(), Error> {
        match event {
            EventKind::ItemUsed {
                caster,
                item,
                at,
                target,
            } => self.item_used(id, *caster, *item, *at, *target),
            EventKind::Proc {
                inflictor: Inflictor::Item(item),
                carrier,
                target,
                ..
            } => {
                let origins = self.between(*carrier, *target);
                let struck = self.desk.item(*item, Trigger::ItemProc);
                self.fire(struck, id, Part::Outcome, origins)?;
                let shot = target.is_some_and(|target| self.digest.shot.contains(&target));
                let reach = Trigger::BLOW_RESULTS[usize::from(shot)];
                let reach = self.desk.hooks.result(reach);
                let by_reach = reach.and_then(|role| self.desk.item(*item, role));
                self.fire(by_reach, id, Part::Side, origins)
            }
            EventKind::Landed {
                missile,
                inflictor,
                caster,
                at,
            } => {
                let mut origins = self.between(*caster, None);
                origins.point = self.point(*at);
                let struck = self.desk.inflictor(*inflictor, Trigger::PointStrike);
                self.fire(struck, id, Part::Impact, origins)?;
                if let Some(missile_id) = *missile
                    && !self.digest.ended_missiles.contains(&missile_id)
                    && let Some(contact) = self.desk.inflictor(*inflictor, Trigger::Contact)
                {
                    let target = self
                        .view
                        .tethers
                        .iter()
                        .find(|t| t.id == missile_id)
                        .and_then(|t| t.head.and_then(|h| h.caught));
                    let mut contact_origins = self.between(None, target);
                    contact_origins.point = self.point(*at);
                    self.scene.contacted_missiles.insert(missile_id);
                    self.fire(Some(contact), id, Part::Outcome, contact_origins)?;
                }
                Ok(())
            }
            EventKind::UnitSpawned {
                unit,
                source,
                inflictor: Some(inflictor),
                at,
                ..
            } => {
                let mut origins = self.between(source.as_deref().copied(), Some(*unit));
                origins.point = self.point(*at);
                let spawned = self.desk.inflictor(*inflictor, Trigger::Spawned);
                self.fire(spawned, id, Part::Outcome, origins)
            }
            // Several levels gained at once are one moment to hear.
            EventKind::LevelUp { unit, .. } if Some(*unit) == self.hero() => {
                let gained = self.moment(Change::LevelUp as u32);
                self.own(Trigger::LevelUp, "", gained, Part::Purse)
            }
            EventKind::ItemBought { slot, .. } if Some(*slot) == self.seat => {
                self.own(Trigger::Interface, "purchase", id, Part::Purse)
            }
            EventKind::RuneActivated { unit, kind, .. } => {
                let hook = self.desk.hooks.lookup(Trigger::RuneActivated, kind.name());
                let origins = self.at_unit(*unit);
                self.fire(hook, id, Part::World, origins)
            }
            EventKind::TreeFelled { at, .. } => self.tree(id, Trigger::TreeCut, *at),
            EventKind::TreeGrew { at } => self.tree(id, Trigger::TreeGrew, *at),
            EventKind::Captured { unit, .. } => {
                let origins = self.at_unit(*unit);
                self.world("Captured", id, origins)?;
                self.notice(Trigger::World, "CapturedNotice", id)
            }
            EventKind::ShrineActivated { unit, .. } => {
                let origins = self.at_unit(*unit);
                self.world("ShrineActivated", id, origins)
            }
            EventKind::LotusPlucked { pool, .. } => {
                let origins = self.at_unit(*pool);
                self.world("LotusPlucked", id, origins)
            }
            EventKind::GateWarped { to, .. } => {
                let origins = self.at_unit(*to);
                self.world("GateWarped", id, origins)
            }
            EventKind::Teleported { slot, landed: true } => self.teleported(id, *slot),
            EventKind::BossRoared {
                objective: ObjectiveKind::Roshan,
                ..
            } => self.notice(Trigger::BossRoared, "Roshan", id),
            _ => Ok(()),
        }
    }

    fn between(&self, caster: Option<EntityId>, target: Option<EntityId>) -> Origins {
        Origins {
            caster: caster.map(|id| self.unit(id)),
            target: target.map(|id| self.unit(id)),
            point: None,
        }
    }

    fn tree(&mut self, id: u64, trigger: Trigger, at: Vec2) -> Result<(), Error> {
        let origins = self.spot(at);
        let hook = self.desk.hooks.lookup(trigger, "");
        self.fire(hook, id, Part::World, origins)
    }

    fn cast(&mut self, id: u64, event: &EventKind) -> Result<(), Error> {
        let EventKind::AbilityCast {
            caster,
            ability,
            target,
            point,
            level,
            ..
        } = event
        else {
            return Ok(());
        };
        let (user, target) = (Some(*caster), target.as_deref().copied());
        let mut origins = self.between(user, target);
        origins.point = self.ground_of(*point, [target, user]);
        let mut roles = Trigger::ACTIVATION.into_iter();
        let cast = roles.find_map(|role| self.desk.ability(*ability, role));
        self.fire(cast, id, Part::Cast, origins)?;
        self.qualify(id, Inflictor::Ability(*ability), user, target, origins)?;
        // One cast on its own caster strikes elsewhere, and the aim of an enemy is not told.
        let aimed = point.is_some() || target.is_some_and(|target| target != *caster);
        let later = Origins {
            point: origins.point.filter(|_| aimed),
            ..origins
        };
        self.go_on(id, (*caster, *ability, *level), later)?;
        let Some(target) = target else {
            return Ok(());
        };
        let outcome = if self.digest.fallen.contains(&target) {
            Trigger::AbilityKill
        } else {
            Trigger::AbilityNoKill
        };
        let outcome = self.desk.ability(*ability, outcome);
        self.fire(outcome, id, Part::Outcome, origins)
    }

    /// What a spell does later, on its caster or where it was aimed. Whoever is not told where that
    /// is hears it where it strikes, and nothing of one that strikes nobody, until a fact tells of
    /// that too. What moves on from there is a course of its own.
    fn go_on(
        &mut self,
        id: u64,
        (caster, ability, level): (EntityId, AbilityId, Option<u8>),
        origins: Origins,
    ) -> Result<(), Error> {
        let desk = self.desk;
        let growth = Growth::of(self.view, caster);
        let stays = desk.sequels(ability).iter().filter(|later| later.stays());
        let each =
            stays.flat_map(|later| later.waits(&growth, level).map(move |wait| (later, wait)));
        for ((later, wait), marker) in each.zip(0..) {
            let frames = u64::try_from(wait).unwrap_or(0) * u64::from(SAMPLE_RATE) / 1000;
            let sequel = Sequel {
                hook: later.hook,
                key: Key {
                    marker,
                    ..key(id, Part::Sequel)
                },
                caster,
                ability,
                origins,
                sent: self.game_tick,
                due: self.game_tick + wait * self.second / 1000,
                at: self.base.at.offset(frames),
                repeats: later.repeats(),
                winds_up: desk.hooks.is_heard_at(later.hook, Origin::Caster)
                    && Windup::shows(self.view, caster, ability),
            };
            self.scene.aftermath.expect(sequel);
            self.follow_up(&sequel)?;
        }
        Ok(())
    }

    /// Take up what the casts of before have yet to do. The match was joined anew or a recording
    /// taken to another moment, and nobody tells of them again.
    fn resume(&mut self) -> Result<(), Error> {
        let lately = CAST_SECONDS * self.second;
        for sequel in self.scene.aftermath.sequels(self.game_tick, lately) {
            self.follow_up(&sequel)?;
        }
        Ok(())
    }

    /// Have what a spell does later be heard on its moment, unless that is past.
    fn follow_up(&mut self, sequel: &Sequel) -> Result<(), Error> {
        let &Sequel {
            hook,
            key,
            caster,
            ability,
            origins,
            due,
            ..
        } = sequel;
        let is_told_where = origins.point.is_some();
        // Whoever is not told where a spell strikes again and again hears each of its blows.
        if self.desk.hooks.is_heard_at(hook, Origin::Point) && (is_told_where || !sequel.repeats) {
            self.scene.expect(ability, due, is_told_where);
        }
        if due < self.game_tick {
            return Ok(());
        }
        if sequel.winds_up {
            self.scene.wind_up(Windup {
                caster,
                ability,
                key,
                due,
            });
        }
        let request = Request {
            key,
            at: sequel.at,
            ..self.request(key.occurrence, Part::Sequel, origins)
        };
        let hooks = &self.desk.hooks;
        hooks.fire_at(self.engine, hook, request, origins)
    }

    /// Whether a unit is on the side of this viewer. Whoever watches both sides is on that of each.
    fn is_friend(&self, unit: EntityId) -> bool {
        self.side.is_none_or(|side| {
            let seen = self.scene.seen(self.view, unit);
            seen.is_some_and(|seen| seen.team == side)
        })
    }

    /// Active buff effect on `attacker` that overrides its attack sound, checking the current
    /// tick's effects first and falling back to the previous tick's buff for single-shot / final-
    /// stack buffs consumed on the same tick `AttackLaunched` fires.
    fn buff_attack_inflictor(&self, attacker: EntityId) -> Option<(Inflictor, HookId)> {
        let role = self.desk.hooks.result(Trigger::BUFF_ATTACK_RESULT)?;
        if let Some(unit) = self.view.unit(attacker) {
            for effect in &unit.effects {
                if effect.caster == Some(attacker)
                    && let Some(inflictor) = effect.inflictor
                    && let Some(hook) = self.desk.inflictor(inflictor, role)
                {
                    return Some((inflictor, hook));
                }
            }
        }
        let prev = *self.scene.buff_attacks.get(&attacker)?;
        let hook = self.desk.inflictor(prev, role)?;
        Some((prev, hook))
    }

    /// A strike or a launch. A melee swing that was evaded lands no blow to hear.
    fn launch(
        &mut self,
        id: u64,
        attacker: EntityId,
        target: Option<EntityId>,
    ) -> Result<(), Error> {
        let evaded = target.is_some_and(|target| self.digest.evaded.contains(&(attacker, target)));
        if evaded && !self.digest.throwers.contains(&attacker) {
            return Ok(());
        }
        let origins = self.between(Some(attacker), target);
        if let Some((inflictor, hook)) = self.buff_attack_inflictor(attacker) {
            let claims = self
                .desk
                .hooks
                .events(hook)
                .map(|event| ((attacker, event), self.game_tick));
            self.scene.claims.extend(claims);
            self.fire(Some(hook), id, Part::Launch, origins)?;
            if !self.digest.throwers.contains(&attacker)
                && target.is_some()
                && let Some(impact_role) = self.desk.hooks.result(Trigger::BUFF_IMPACT_RESULT)
                && let Some(impact_hook) = self.desk.inflictor(inflictor, impact_role)
            {
                self.fire(Some(impact_hook), id, Part::Impact, origins)?;
            }
            return Ok(());
        }
        self.unit_role(id, attacker, Trigger::AttackLaunched, Part::Launch, origins)
    }

    /// One authored role of a unit. The cook left out those its animation starts by itself, and a
    /// claim keeps a marker from repeating the rest.
    fn unit_role(
        &mut self,
        occurrence: u64,
        unit: EntityId,
        role: Trigger,
        part: Part,
        origins: Origins,
    ) -> Result<(), Error> {
        let seen = self.scene.seen(self.view, unit);
        let hook = seen
            .and_then(|seen| seen.name)
            .and_then(|name| self.desk.hooks.unit(role, name, false));
        let Some(hook) = hook else {
            return Ok(());
        };
        let started = self.desk.hooks.events(hook);
        let claims = started.map(|event| ((unit, event), self.game_tick));
        self.scene.claims.extend(claims);
        self.fire(Some(hook), occurrence, part, origins)
    }

    /// Record newly-visible inflictor projectiles (tracking spell and item missiles enter
    /// `view.projectiles` without emitting `ProjectileLaunched`) so their arrival triggers
    /// `ItemOutcome` or `Contact` on the impact tick rather than at cast time.
    fn remember_projectiles(&mut self) {
        for missile in &self.view.projectiles {
            let Some(inflictor) = missile.inflictor else {
                continue;
            };
            if self.scene.missiles.contains_key(&missile.id) {
                continue;
            }
            let attacker = missile
                .source
                .and_then(|id| self.scene.seen(self.view, id))
                .and_then(|seen| seen.name);
            let kind = if missile.homing && is_attack_ability(inflictor) {
                MissileKind::Attack { buff: None }
            } else {
                MissileKind::Spell(inflictor)
            };
            self.scene
                .missiles
                .insert(missile.id, Missile { attacker, kind });
        }
    }

    fn impact(
        &mut self,
        id: u64,
        missile: EntityId,
        at: Vec2,
        target: Option<EntityId>,
    ) -> Result<(), Error> {
        let already_contacted = self.scene.contacted_missiles.remove(&missile);
        let landed = self.digest.landed_missiles.get(&missile).copied();
        let missile = self.scene.missiles.remove(&missile).or_else(|| {
            landed.map(|inflictor| Missile {
                attacker: None,
                kind: MissileKind::Spell(inflictor),
            })
        });
        if already_contacted {
            return Ok(());
        }
        let Some(missile) = missile else {
            return Ok(());
        };
        // For spell and item missiles, when `ProjectileEnded.target` is redacted by server FoW
        // (`None`), play only if `EventKind::Landed` arrived for this missile (carrying
        // server-authoritative vision gating for both unit-aimed and ground-aimed missiles).
        // Ranged attacks (including attack-modifier orbs and converted replays) never emit
        // `Landed` and may omit `target` (e.g. on a killing blow or unnamed launch), so they keep
        // playing via the `WorldPoint` fallback.
        if !missile.is_attack() && target.is_none() && landed.is_none() {
            return Ok(());
        }
        let granted_target = target
            .filter(|unit| self.view.unit(*unit).is_some() || self.digest.poses.contains_key(unit));
        let mut origins = self.between(None, granted_target);
        origins.point = self.point(at);
        match missile.kind {
            MissileKind::Attack { buff } => {
                if let Some(buff) = buff
                    && let Some(role) = self.desk.hooks.result(Trigger::BUFF_IMPACT_RESULT)
                    && let Some(hook) = self.desk.inflictor(buff, role)
                {
                    return self.fire(Some(hook), id, Part::Impact, origins);
                }
                let hook = missile
                    .attacker
                    .and_then(|name| self.desk.hooks.unit(Trigger::ProjectileImpact, name, false));
                self.fire(hook, id, Part::Impact, origins)
            }
            MissileKind::Spell(inflictor) => {
                let role = match inflictor {
                    Inflictor::Item(_) => Trigger::ItemOutcome,
                    _ => Trigger::Contact,
                };
                let hook = self.desk.inflictor(inflictor, role);
                self.fire(hook, id, Part::Outcome, origins)
            }
        }
    }

    fn harm(
        &mut self,
        id: u64,
        source: Option<EntityId>,
        target: EntityId,
        inflictor: Option<Inflictor>,
    ) -> Result<(), Error> {
        let Some(inflictor) = inflictor else {
            if Some(target) != self.hero() {
                return Ok(());
            }
            let shot = self.digest.shot.contains(&target);
            let struck = if shot {
                Trigger::RangedPlayerImpact
            } else {
                Trigger::MeleePlayerImpact
            };
            return self.own(struck, "", id, Part::Harm);
        };
        if let Inflictor::Ability(ability) = inflictor
            && let Some(blast) = self.desk.blast(ability)
        {
            let is_ours = source.is_some_and(|source| self.is_friend(source));
            // Each blow of one that strikes again and again is a strike of its own. How often it will
            // and how fast is not told.
            let rest = if blast.repeats() {
                0
            } else {
                CAST_SECONDS * self.second
            };
            let rest = (!is_ours).then_some(rest);
            if self.scene.strikes(ability, self.game_tick, rest) {
                let origins = Origins {
                    point: self.ground_of(None, [Some(target), None]),
                    ..Origins::default()
                };
                self.fire(Some(blast.hook), id, Part::Sequel, origins)?;
            }
        }
        let origins = self.between(source, Some(target));
        let hook = self.desk.inflictor(inflictor, Trigger::Damaged);
        self.fire(hook, id, Part::Harm, origins)
    }

    /// A critical strike is told without its cause. An item's is told apart, as that item's proc.
    /// Any other comes from an ability of the attacker. Its own side knows which it has learned.
    /// The other side does not, and hears the one it may have.
    fn critical(
        &mut self,
        id: u64,
        source: Option<EntityId>,
        target: EntityId,
    ) -> Result<(), Error> {
        let Some(attacker) = source.and_then(|id| self.view.unit(id)) else {
            return Ok(());
        };
        if self.digest.honed.contains(&(attacker.id, target)) {
            return Ok(());
        }
        let known = attacker.abilities.iter();
        let mut learned = known.filter(|ability| ability.level != Some(0));
        let own = learned.find_map(|held| self.desk.ability(held.id, Trigger::AbilityCrit));
        let origins = self.between(source, Some(target));
        self.fire(own, id, Part::Outcome, origins)
    }

    /// A body is heard only where this viewer saw it fall.
    fn death(&mut self, id: u64, unit: EntityId) -> Result<(), Error> {
        let (Some(seen), Some(&at)) = (
            self.scene.seen(self.view, unit),
            self.digest.poses.get(&unit),
        ) else {
            return Ok(());
        };
        let origins = self.spot(at);
        // Only its own side is told that a body is an image, until it falls.
        if seen.hero.is_some() && !self.digest.heroes.contains_key(&unit) {
            return self.world("IllusionFell", id, origins);
        }
        if seen.kind == UnitKind::Tormentor {
            return self.world("TormentorFell", id, origins);
        }
        self.unit_role(id, unit, Trigger::Death, Part::Death, origins)
    }

    fn fall(&mut self, id: u64, unit: EntityId, team: Team, kind: UnitKind) -> Result<(), Error> {
        let at = self.digest.poses.get(&unit).copied();
        let Some(at) = at.or_else(|| Some(self.scene.seen(self.view, unit)?.at)) else {
            return Ok(());
        };
        let origins = self.spot(at);
        let subject = match (kind, team) {
            (UnitKind::Tower, Team::Radiant) => "Radiant.Tower",
            (UnitKind::Tower, Team::Dire) => "Dire.Tower",
            _ => "Structure",
        };
        self.world(subject, id, origins)
    }

    fn item_used(
        &mut self,
        id: u64,
        caster: Option<EntityId>,
        item: ItemId,
        at: Option<Vec2>,
        target: Option<EntityId>,
    ) -> Result<(), Error> {
        let mut origins = self.between(caster, target);
        origins.point = self.ground_of(at, [target, caster]);
        let mut roles = Trigger::USE.into_iter();
        let used = roles.find_map(|role| self.desk.item(item, role));
        self.fire(used, id, Part::Use, origins)?;
        // Something thrown is heard on its target when it arrives.
        if target.is_some() && !self.digest.launched.contains(&Inflictor::Item(item)) {
            let outcome = self.desk.item(item, Trigger::ItemOutcome);
            self.fire(outcome, id, Part::Outcome, origins)?;
        }
        self.qualify(id, Inflictor::Item(item), caster, target, origins)
    }

    /// Where a layer that stock puts on the ground is heard: at the aimed spot, or where the first
    /// of `units` in view stands. The aim of an enemy is withheld, and a spell without one tells
    /// no spot at all.
    fn ground_of(&mut self, aim: Option<Vec2>, units: [Option<EntityId>; 2]) -> Option<Point> {
        let mut stand = units.into_iter().flatten();
        let at = aim.or_else(|| stand.find_map(|id| Some(self.view.unit(id)?.pos)))?;
        self.point(at)
    }

    /// What is heard of a use only on a friend or only on an enemy, only on a hero or only on a
    /// creep, only of one team, only by the side of the user, by the other one or by the user, or only
    /// as a toggle goes on or off.
    fn qualify(
        &mut self,
        id: u64,
        used: Inflictor,
        user: Option<EntityId>,
        target: Option<EntityId>,
        origins: Origins,
    ) -> Result<(), Error> {
        let team = |id| self.scene.seen(self.view, id).map(|seen| seen.team);
        let own = user.and_then(team);
        if let Some((own, other)) = own.zip(target.and_then(team)) {
            let side = if own == other {
                Trigger::ItemAlly
            } else {
                Trigger::ItemEnemy
            };
            self.fire(self.desk.inflictor(used, side), id, Part::Side, origins)?;
        }
        let turned = user.and_then(|user| self.is_on(self.view.unit(user)?, used));
        let aimed = target.and_then(|id| self.scene.seen(self.view, id));
        let hero = aimed.map(|seen| seen.hero.is_some());
        let results = [
            own.map(|own| Trigger::TEAM_RESULTS[usize::from(own == Team::Dire)]),
            turned.map(|on| Trigger::TOGGLE_RESULTS[usize::from(on)]),
            hero.map(|hero| Trigger::TARGET_RESULTS[usize::from(hero)]),
            user.map(|user| {
                if self.is_friend(user) {
                    Trigger::ALLIES_RESULT
                } else {
                    Trigger::ENEMIES_RESULT
                }
            }),
            user.filter(|user| Some(*user) == self.hero())
                .map(|_| Trigger::OWN_RESULT),
        ];
        for label in results.into_iter().flatten() {
            let role = self.desk.hooks.result(label);
            let hook = role.and_then(|role| self.desk.inflictor(used, role));
            self.fire(hook, id, Part::Notice, origins)?;
        }
        Ok(())
    }

    /// Whether a toggle of `unit` is on. The view of an item does not tell. One that is on has laid
    /// its effect on whoever holds it.
    fn is_on(&self, unit: &UnitView, toggle: Inflictor) -> Option<bool> {
        match toggle {
            Inflictor::Ability(id) => {
                let held = unit.abilities.iter().find(|held| held.id == id);
                held.map(|held| held.on)
            }
            Inflictor::Item(_) => {
                let mut laid = unit.effects.iter();
                Some(laid.any(|effect| effect.inflictor == Some(toggle)))
            }
            Inflictor::MapRule(_) => None,
        }
    }

    fn teleported(&mut self, id: u64, slot: SlotId) -> Result<(), Error> {
        let Some(unit) = self.view.player(slot).and_then(|p| p.unit) else {
            return Ok(());
        };
        if let Some(before) = self.scene.before(unit).map(|seen| seen.at) {
            let origins = self.spot(before);
            self.world("TeleportFrom", id, origins)?;
        }
        let arrival = self.at_unit(unit);
        let hook = self.desk.hooks.lookup(Trigger::World, "TeleportTo");
        self.fire(hook, id, Part::Outcome, arrival)
    }

    /// Edges the simulator tells by a change of state, not by an event.
    fn changes(&mut self) -> Result<(), Error> {
        let view = self.view;
        for unit in &view.units {
            self.phases(unit)?;
            let before = self.scene.before(unit.id);
            if unit.lit_for.is_some() && before.is_some_and(|seen| seen.lit.is_none()) {
                let origins = self.at_unit(unit.id);
                self.world("WatcherLit", self.moment_of(unit.id), origins)?;
            }
        }
        for key in self.scene.called_off(view, self.game_tick) {
            self.engine.cancel(key, End::Cancelled)?;
        }
        self.loops()?;
        self.clock()?;
        self.radars()?;
        let dropped = self.ground()?;
        self.bag(&dropped)?;
        self.upgrades()?;
        self.remember_buff_attacks();
        Ok(())
    }

    fn remember_buff_attacks(&mut self) {
        self.scene.buff_attacks.clear();
        let Some(role) = self.desk.hooks.result(Trigger::BUFF_ATTACK_RESULT) else {
            return;
        };
        for unit in &self.view.units {
            for effect in &unit.effects {
                if effect.caster == Some(unit.id)
                    && let Some(inflictor) = effect.inflictor
                    && self.desk.inflictor(inflictor, role).is_some()
                {
                    self.scene.buff_attacks.insert(unit.id, inflictor);
                    break;
                }
            }
        }
    }

    /// Aghanim's Scepter and Shard acquisition / consumption cues for the local seat.
    fn upgrades(&mut self) -> Result<(), Error> {
        let Some(player) = self.seat.and_then(|seat| self.view.player(seat)) else {
            return Ok(());
        };
        let scepter_active = player
            .unit
            .and_then(|id| self.view.unit(id))
            .is_some_and(|u| u.upgrades.scepter);
        let now = (
            scepter_active,
            player.upgrades().is_some_and(|u| u.scepter_blessing),
            player.upgrades().is_some_and(|u| u.shard),
        );
        let Some(before) = self.scene.upgrades.replace(now) else {
            return Ok(());
        };
        let own_role = self.desk.hooks.result(Trigger::OWN_RESULT);
        let already_fired_by_item = |subject: &str| {
            let Some(iface_hook) = self.desk.hooks.lookup(Trigger::Interface, subject) else {
                return false;
            };
            let Some(own_role) = own_role else {
                return false;
            };
            self.digest.used.iter().any(|&item| {
                self.desk.item(item, own_role).is_some_and(|item_hook| {
                    self.desk
                        .hooks
                        .events(item_hook)
                        .any(|ev| self.desk.hooks.events(iface_hook).any(|ie| ie == ev))
                })
            })
        };
        if ((!before.0 && now.0) || (!before.1 && now.1)) && !already_fired_by_item("agh_scepter") {
            self.own(
                Trigger::Interface,
                "agh_scepter",
                self.moment(Change::AghScepter as u32),
                Part::Purse,
            )?;
        }
        if !before.2 && now.2 && !already_fired_by_item("agh_shard") {
            self.own(
                Trigger::Interface,
                "agh_shard",
                self.moment(Change::AghShard as u32),
                Part::Purse,
            )?;
        }
        Ok(())
    }

    fn moment(&self, index: u32) -> u64 {
        change(self.view.tick, index)
    }

    /// A moment of one unit or thing on the ground, numbered apart from every [`Change`].
    fn moment_of(&self, id: EntityId) -> u64 {
        self.moment(1 << 31 | id.index())
    }

    fn phases(&mut self, unit: &UnitView) -> Result<(), Error> {
        let origins = self.at_unit(unit.id);
        if self.scene.entered(
            unit,
            dotaoss_proto::ActionPhase::AttackWindup,
            self.view.tick,
        ) {
            let moment = self.moment_of(unit.id);
            self.unit_role(moment, unit.id, Trigger::PreAttack, Part::Windup, origins)?;
        }
        if self
            .scene
            .entered(unit, dotaoss_proto::ActionPhase::CastPoint, self.view.tick)
            && let Some(Inflictor::Ability(ability)) = unit.action.and_then(|a| a.inflictor)
        {
            // Where it is aimed is not told before it is cast.
            let origins = Origins {
                point: self.ground_of(None, [Some(unit.id), None]),
                ..origins
            };
            let moment = self.moment_of(unit.id);
            let hook = self.desk.ability(ability, Trigger::CastStart);
            self.fire(hook, moment, Part::Windup, origins)?;
            if self.is_friend(unit.id) {
                let warned = self.desk.hooks.result(Trigger::ALLIES_WINDUP);
                let hook = warned.and_then(|role| self.desk.ability(ability, role));
                self.fire(hook, moment, Part::Notice, origins)?;
            }
        }
        Ok(())
    }

    /// Start every lasting sound whose cause is in view and stop those whose cause has ended.
    fn loops(&mut self) -> Result<(), Error> {
        let mut wanted: BTreeMap<Loop, (HookId, Origins)> = BTreeMap::new();
        let view = self.view;
        for unit in &view.units {
            let origins = self.at_unit(unit.id);
            let idle = name(unit).and_then(|n| self.desk.hooks.lookup(Trigger::Idle, n));
            wanted.extend(idle.map(|hook| (Loop::Idle(unit.id), (hook, origins))));
            let channel = unit
                .action
                .filter(|a| a.phase == dotaoss_proto::ActionPhase::Channel)
                .and_then(|a| match a.inflictor {
                    Some(Inflictor::Ability(id)) => Some(id),
                    _ => None,
                });
            let hook =
                channel.zip(channel.and_then(|id| self.desk.ability(id, Trigger::ChannelStart)));
            wanted.extend(hook.map(|(id, hook)| (Loop::Channel(unit.id, id), (hook, origins))));
            for effect in &unit.effects {
                let (Some(inflictor), Some(hook)) = (effect.inflictor, self.desk.effect(effect))
                else {
                    continue;
                };
                // What is heard on whoever lays it belongs to its own effect. Those that it lays on
                // others at the same time have no sound of their own.
                let own = effect.caster.is_none_or(|caster| caster == unit.id);
                if own || self.desk.hooks.is_heard_at(hook, Origin::Target) {
                    let origins = self.between(effect.caster, Some(unit.id));
                    wanted.insert(Loop::Effect(unit.id, inflictor), (hook, origins));
                }
            }
        }
        for zone in &view.ground_zones {
            let Some((loop_key, sound_at)) = zone_loop_spec(zone) else {
                continue;
            };
            let Loop::Zone(_, ability) = loop_key else {
                continue;
            };
            let Some(hook) = self.desk.zone(ability) else {
                continue;
            };
            let origins = self.spot(sound_at);
            wanted.insert(loop_key, (hook, origins));
        }
        for missile in &view.projectiles {
            if let Some(hook) = self.desk.flight(missile) {
                let origins = self.at_unit(missile.id);
                wanted.insert(Loop::Flight(missile.id), (hook, origins));
            }
        }
        for tether in &view.tethers {
            let Some(head) = tether.head.filter(|head| head.returning) else {
                continue;
            };
            let Some(hook) = self.desk.inflictor(tether.inflictor, Trigger::Return) else {
                continue;
            };
            let spot = head
                .origin
                .or_else(|| tether.spans.first().map(|s| s.start));
            self.scene
                .tether_origins
                .insert(tether.id, (tether.source, spot));
            let origins = if let Some(src) = tether.source {
                self.at_unit(src)
            } else if let Some(pos) = spot {
                self.spot(pos)
            } else {
                Origins::default()
            };
            wanted
                .entry(Loop::Return(tether.id, tether.inflictor))
                .or_insert((hook, origins));
        }
        for (follow, course) in self.scene.aftermath.courses(self.game_tick, 0) {
            let emitter = Some(Source::Follow(follow));
            let origins = Origins {
                caster: emitter,
                target: emitter,
                point: None,
            };
            wanted.insert(Loop::Course(follow), (course.hook, origins));
        }
        self.portals(&mut wanted);
        self.settle(&wanted)
    }

    fn settle(&mut self, wanted: &BTreeMap<Loop, (HookId, Origins)>) -> Result<(), Error> {
        let ended: Vec<(Loop, Key)> = self
            .scene
            .loops
            .iter()
            .filter(|(cause, _)| !wanted.contains_key(cause))
            .map(|(cause, key)| (*cause, *key))
            .collect();
        for (cause, key) in ended {
            self.scene.loops.remove(&cause);
            self.engine.cancel(key, End::Cancelled)?;
            if let Loop::Channel(unit, ability) = cause
                && let Some(role) = self.desk.hooks.result(Trigger::CHANNEL_END_RESULT)
                && let Some(hook) = self.desk.ability(ability, role)
            {
                let origins = self.at_unit(unit);
                self.fire(Some(hook), self.moment_of(unit), Part::Outcome, origins)?;
            }
            if let Loop::Return(tether_id, inflictor) = cause {
                let saved = self.scene.tether_origins.remove(&tether_id);
                if let Some(hook) = self.desk.inflictor(inflictor, Trigger::Release) {
                    let origins = match saved {
                        Some((Some(src), _)) => self.at_unit(src),
                        Some((None, Some(pos))) => self.spot(pos),
                        _ => Origins::default(),
                    };
                    self.fire(
                        Some(hook),
                        self.moment_of(tether_id),
                        Part::Outcome,
                        origins,
                    )?;
                }
            }
        }
        for (&cause, &(hook, origins)) in wanted {
            if self.scene.loops.contains_key(&cause) {
                continue;
            }
            self.scene.started += 1;
            let request = self.request(self.scene.started, Part::Loop, origins);
            self.scene.loops.insert(cause, request.key);
            let hooks = &self.desk.hooks;
            hooks.hold_at(self.engine, hook, request, origins)?;
        }
        Ok(())
    }

    /// A scroll sounds where its hero stands, if that is in sight, and where it will land. The
    /// other side is told of one only if it sees that ground.
    fn portals(&mut self, wanted: &mut BTreeMap<Loop, (HookId, Origins)>) {
        let scroll = ItemId::TOWN_PORTAL_SCROLL;
        let view = self.view;
        for teleport in &view.teleports {
            let unit = view.player(teleport.slot).and_then(|p| p.unit);
            let from = self.desk.item(scroll, Trigger::ChannelOrigin);
            if let (Some(hook), Some(unit)) = (from, unit) {
                let origins = self.at_unit(unit);
                wanted.insert(Loop::Depart(teleport.slot), (hook, origins));
            }
            let to = self.desk.item(scroll, Trigger::ChannelDestination);
            if let Some(hook) = to {
                let mut origins = self.spot(teleport.destination);
                origins.target = origins.point.map(Source::WorldPoint);
                wanted.insert(Loop::Arrive(teleport.slot), (hook, origins));
            }
        }
    }

    /// Dawn, dusk and the horn both Ancients sound when the match begins.
    fn clock(&mut self) -> Result<(), Error> {
        let night = self.night;
        if self.scene.night.is_some_and(|before| before != night) {
            let turn = if night { Trigger::Night } else { Trigger::Day };
            self.notice(turn, "", self.moment(Change::Daylight as u32))?;
        }
        self.scene.night = Some(night);
        let began = self.scene.game_tick.is_some_and(|before| before < 0) && self.game_tick >= 0;
        if began {
            for (horn, change) in [
                ("Radiant.Horn", Change::RadiantHorn),
                ("Dire.Horn", Change::DireHorn),
            ] {
                self.notice(Trigger::World, horn, self.moment(change as u32))?;
            }
        }
        Ok(())
    }

    /// A scan is told to the side that called it. It ticks over empty ground and rings on a hit.
    fn radars(&mut self) -> Result<(), Error> {
        let view = self.view;
        for scan in &view.scans {
            let before = self.scene.scans.get(&scan.team).copied().unwrap_or(0);
            let moment = self.moment(Change::Radar as u32 + scan.team as u32);
            if scan.radars.len() > before {
                self.notice(Trigger::World, "ScanActivated", moment)?;
            } else if !scan.radars.is_empty() && self.game_tick.rem_euclid(self.second) == 0 {
                let found = scan.radars.iter().any(|radar| radar.found);
                let sweep = if found { "ScanFound" } else { "ScanEmpty" };
                self.notice(Trigger::World, sweep, moment)?;
            }
            self.scene.scans.insert(scan.team, scan.radars.len());
        }
        Ok(())
    }

    /// Things put down or picked up by a hero in view. One that only came into sight lay there.
    fn ground(&mut self) -> Result<BTreeSet<ItemId>, Error> {
        let view = self.view;
        let reach = Fixed::from_int(HAND_REACH);
        let heroes = || view.units.iter().filter(|unit| unit.hero.is_some());
        let loot: BTreeMap<EntityId, (ItemId, Vec2)> = view
            .loot
            .iter()
            .map(|loot| (loot.id, (loot.item, loot.pos)))
            .collect();
        let before = self.scene.loot.replace(loot);
        let (Some(before), Some(now)) = (before, self.scene.loot.clone()) else {
            return Ok(BTreeSet::new());
        };
        let mut dropped = BTreeSet::new();
        for (&id, &(item, at)) in now.iter().filter(|(id, _)| !before.contains_key(id)) {
            dropped.insert(item);
            if heroes().any(|unit| unit.pos.within(at, reach)) {
                let origins = self.spot(at);
                let own = self.desk.item(item, Trigger::WorldDrop);
                let hook = own.or_else(|| self.desk.hooks.lookup(Trigger::World, "ItemPlaced"));
                self.fire(hook, self.moment_of(id), Part::Use, origins)?;
            }
        }
        for (&id, &(item, at)) in before.iter().filter(|(id, _)| !now.contains_key(id)) {
            let holds = |unit: &&UnitView| {
                unit.pos.within(at, reach) && unit.items.iter().flatten().any(|i| i.id == item)
            };
            // Both sides are told who took a public item, even one used up at once.
            let taker = self.digest.taken.get(&item);
            let taker = taker.and_then(|slot| view.player(*slot)?.unit);
            if let Some(unit) = taker.or_else(|| Some(heroes().find(holds)?.id)) {
                let origins = self.at_unit(unit);
                self.world("ItemTaken", self.moment_of(id), origins)?;
            }
        }
        Ok(dropped)
    }

    /// Finished recipes and item sales, from the seat's own bag.
    fn bag(&mut self, dropped: &BTreeSet<ItemId>) -> Result<(), Error> {
        let Some(player) = self.seat.and_then(|seat| self.view.player(seat)) else {
            return Ok(());
        };
        let hero = player.unit.and_then(|id| self.view.unit(id));
        let mut bag: BTreeMap<ItemId, (u32, Option<i32>)> = BTreeMap::new();
        let held = hero
            .into_iter()
            .flat_map(|unit| unit.items.iter().chain(core::iter::once(&unit.town_portal)));
        let dead_held = player
            .kit()
            .into_iter()
            .flat_map(|kit| kit.items.iter().chain(core::iter::once(&kit.town_portal)));
        let stash = player.stash().into_iter().flatten();
        let courier = player.courier_bag().into_iter().flatten();
        for item in held.chain(dead_held).chain(stash).chain(courier).flatten() {
            let entry = bag.entry(item.id).or_insert((0, None));
            entry.0 += 1;
            if let Some(price) = item.sell_price().filter(|&price| price > 0) {
                entry.1 = Some(entry.1.map_or(price, |cur| cur.min(price)));
            }
        }
        let has_bag = hero.is_some() || player.kit().is_some();
        let before = core::mem::replace(&mut self.scene.bag, bag);
        let prev_gold = core::mem::replace(&mut self.scene.bag_gold, player.gold());
        let prev_has_bag = self.scene.bag_has_hero.replace(has_bag);
        // The first look has nothing to compare with, and a missing bag cannot be diffed.
        if prev_has_bag != Some(true) || !has_bag {
            return Ok(());
        }
        let any_gained = self
            .scene
            .bag
            .iter()
            .any(|(id, &(count, _))| before.get(id).map_or(0, |&(old, _)| old) < count);
        let gained: Vec<ItemId> = self
            .scene
            .bag
            .iter()
            .filter(|(id, (count, _))| before.get(id).map_or(0, |&(old, _)| old) < *count)
            .map(|(id, _)| *id)
            .filter(|id| !self.digest.bought.contains(id))
            .collect();
        for id in gained {
            let composite =
                dotaoss_core::item_def(id).is_some_and(|def| def.recipes().next().is_some());
            let spent = before
                .iter()
                .any(|(id, &(count, _))| self.scene.bag.get(id).map_or(0, |&(now, _)| now) < count);
            if composite && spent {
                let made = self.moment(Change::Combine as u32);
                return self.own(Trigger::Interface, "combine", made, Part::Purse);
            }
        }
        if !any_gained && let Some((prev_gold, now_gold)) = prev_gold.zip(player.gold()) {
            let sold = before.iter().any(|(id, &(old_count, sell_price))| {
                let now_count = self.scene.bag.get(id).map_or(0, |&(now, _)| now);
                if now_count >= old_count || dropped.contains(id) || self.digest.used.contains(id) {
                    return false;
                }
                let Some(price) = sell_price else {
                    return false;
                };
                let capped = dotaoss_core::rules::MAX_HELD_GOLD;
                if now_gold >= capped && prev_gold.saturating_add(price) >= capped {
                    true
                } else {
                    now_gold.saturating_sub(self.paid_gold) >= prev_gold.saturating_add(price)
                }
            });
            if sold {
                let sold = self.moment(Change::Sell as u32);
                return self.own(Trigger::Interface, "sell", sold, Part::Purse);
            }
        }
        Ok(())
    }
}

fn key(occurrence: u64, part: Part) -> Key {
    Key {
        occurrence,
        role: part as u16,
        ..Key::default()
    }
}

/// Whether the viewer's sky is dark, by the clock or by an ability that overrides it.
fn night(view: &WorldView, pregame: u32) -> bool {
    match view.clock.light {
        Some(dotaoss_proto::TimeOfDayOverride::Night) => true,
        Some(dotaoss_proto::TimeOfDayOverride::Day) => false,
        None => {
            let schedule = dotaoss_core::rules::Schedule::of(pregame);
            dotaoss_core::time_of_day(view.day_tick().index(), schedule).night
        }
    }
}

/// Key and sound origin for a visible ground zone's ambient loop.
///
/// Keyed by the viewer-local stable `zone.id` (plus ability) so fog-clipped wall segments whose
/// visible endpoints slide as the viewer moves keep the exact same loop key without restarting.
fn zone_loop_spec(zone: &dotaoss_proto::GroundZoneView) -> Option<(Loop, Vec2)> {
    let Inflictor::Ability(ability) = zone.inflictor else {
        return None;
    };
    let sound_at = match zone.shape {
        dotaoss_proto::ZoneShape::Wall { end, .. } => Vec2 {
            x: Fixed {
                raw: ((i64::from(zone.at.x.raw) + i64::from(end.x.raw)) / 2) as i32,
            },
            y: Fixed {
                raw: ((i64::from(zone.at.y.raw) + i64::from(end.y.raw)) / 2) as i32,
            },
        },
        _ => zone.at,
    };
    Some((Loop::Zone(zone.id, ability), sound_at))
}

#[cfg(test)]
mod zone_loop_tests {
    use super::*;
    use dotaoss_proto::{GroundZoneView, Ticks, ZoneShape};

    #[test]
    fn shifting_fog_clipped_wall_with_stable_zone_id_keeps_identical_loop_key() {
        let ability = AbilityId::from_key("jakiro_macropyre").expect("macropyre");
        let wall = |id: u32, x0: i32, x1: i32| GroundZoneView {
            id,
            team: Team::Dire,
            host: None,
            inflictor: Inflictor::Ability(ability),
            at: Vec2::from_ints(x0, 2000),
            shape: ZoneShape::Wall {
                end: Vec2::from_ints(x1, 2000),
                half_width: 250,
            },
            remaining: Ticks::ZERO,
            formation: Ticks::ZERO,
        };

        let (k0, at0) = zone_loop_spec(&wall(7, 1000, 1600)).expect("first wall");
        let (k1, at1) = zone_loop_spec(&wall(7, 1200, 2000)).expect("shifted wall");
        let (k2, at2) = zone_loop_spec(&wall(7, 1450, 2450)).expect("further shifted wall");
        assert_eq!(k0, Loop::Zone(7, ability));
        assert_eq!(
            k0, k1,
            "shifting wall endpoints must preserve Loop::Zone key"
        );
        assert_eq!(
            k0, k2,
            "shifting wall endpoints must preserve Loop::Zone key"
        );
        assert_eq!(at0, Vec2::from_ints(1300, 2000));
        assert_eq!(at1, Vec2::from_ints(1600, 2000));
        assert_eq!(at2, Vec2::from_ints(1950, 2000));

        // Two distinct zones at identical geometry still produce distinct keys.
        let (other_key, other_at) = zone_loop_spec(&wall(8, 1000, 1600)).expect("second wall");
        assert_ne!(k0, other_key);
        assert_eq!(other_at, at0);
    }

    #[test]
    fn night_uses_authoritative_pregame_even_when_day_clock_is_shifted() {
        let pregame = 2_700;
        let half_day =
            dotaoss_core::time_of_day(pregame, dotaoss_core::rules::Schedule::of(pregame))
                .ticks_left;
        // After a time-of-day shift, clock.day advances by one half-day while clock.game stays near 0.
        let view = WorldView {
            clock: dotaoss_proto::MatchClock {
                game: 100,
                day: Ticks::new(pregame + 100 + half_day),
                paused: false,
                light: None,
            },
            ..WorldView::default()
        };
        assert!(
            night(&view, pregame),
            "shifted day clock past first dusk must be recognized as night"
        );
    }
}
