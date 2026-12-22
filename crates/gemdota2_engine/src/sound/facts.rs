//! One tick's facts and view changes, each resolved to the stock binding it raises. Nothing here
//! names a hero, an ability or an item: the cooked tables do.
use super::{
    Part, Soundtrack, change,
    desk::Desk,
    scene::{Digest, Loop, Missile, Scene, name, rewarded},
};
use crate::api::{Fact, TickContext};
use alloc::{collections::BTreeMap, vec::Vec};
use dotaoss_proto::{
    EntityId, EventKind, Fixed, FlightEnd, GoldAward, Inflictor, ItemId, ObjectiveKind, RuneKind,
    SlotId, Team, TimeOfDayOverride, UnitActionPhase, UnitKind, UnitView, Vec2, WorldView,
};
use gemdota2_audio::{
    Audience, AudioEngine, End, Error, HookId, Key, Origins, Point, Request, Source, Trigger,
};

/// How far a hero reaches for an item on the ground, with room for one tick of walking.
const HAND_REACH: i32 = 400;

/// What a tick can bring about once without a fact of its own, in the order the numbers go.
#[derive(Clone, Copy)]
#[repr(u32)]
enum Change {
    Combine,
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
        if let Some(desk) = &self.desk {
            let mut tick = Tick {
                engine: &mut self.engine,
                desk,
                scene: &mut self.scene,
                view,
                digest: &digest,
                game_tick,
                second: i64::from(self.hz.get()),
                night: night(view, game_tick),
                base,
                attachment,
                seat,
                elevation: &mut elevation,
            };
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
        let z = (self.elevation)(at)?;
        Some(Point(
            [at.x, at.y, z].map(|v| ((i64::from(v.raw) * 1000) >> 16) as i32),
        ))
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
        let point = origins.point.map(Source::WorldPoint);
        let request = Request {
            key: key(occurrence, part),
            source: origins.caster.or(origins.target).or(point),
            ..self.base
        };
        self.desk.hooks.fire_at(self.engine, hook, request, origins)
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
    fn own(&mut self, trigger: Trigger, occurrence: u64, part: Part) -> Result<(), Error> {
        let (Some(seat), Some(hook)) = (self.seat, self.desk.hooks.lookup(trigger, "")) else {
            return Ok(());
        };
        let request = Request {
            key: key(occurrence, part),
            audience: Audience::Player(u16::from(seat.0)),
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
                let missile_of = Missile {
                    attacker: seen.and_then(|seen| seen.name),
                    inflictor: *inflictor,
                };
                self.scene.missiles.insert(*missile, missile_of);
                Ok(())
            }
            EventKind::ProjectileEnded {
                missile,
                at,
                target,
                reason: FlightEnd::Impact,
                ..
            } => self.impact(id, *missile, *at, *target),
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
                awards,
                bounty_gross,
                ..
            } => {
                let awards = awards.as_deref().map(Vec::as_slice);
                let coins = self.paid(*killer, awards, *bounty_gross);
                // A hero that ends its own life has denied nobody.
                let own = killer.filter(|killer| killer != unit);
                let deny = *denied && own.is_some() && own == self.hero();
                self.death(id, *unit)?;
                if coins {
                    self.own(Trigger::GoldAward, id, Part::Purse)?;
                } else if deny {
                    self.own(Trigger::Deny, id, Part::Purse)?;
                }
                Ok(())
            }
            EventKind::StructureDestroyed {
                unit, team, kind, ..
            } => self.fall(id, *unit, *team, *kind),
            _ => self.errand(id, fact.event()),
        }
    }

    /// Whether a fall filled the player's own purse. Without a breakdown of who was paid, the
    /// bounty is the last hitter's.
    fn paid(
        &self,
        killer: Option<EntityId>,
        awards: Option<&[GoldAward]>,
        bounty: Option<u16>,
    ) -> bool {
        if let Some(awards) = awards {
            let mut own = awards.iter().filter(|a| Some(a.recipient) == self.seat);
            return own.any(|award| award.gross > 0);
        }
        let killer = killer.and_then(|id| self.scene.seen(self.view, id));
        let owner = killer.and_then(|killer| killer.owner);
        owner.is_some() && owner == self.seat && rewarded(awards, bounty)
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
            EventKind::ItemProc {
                item,
                carrier,
                target,
            } => {
                let origins = self.between(*carrier, *target);
                let struck = self.desk.item(*item, Trigger::ItemProc);
                self.fire(struck, id, Part::Outcome, origins)?;
                let shot = target.is_some_and(|target| self.digest.shot.contains(&target));
                let reach = self
                    .desk
                    .hooks
                    .result(if shot { "ranged" } else { "melee" });
                let by_reach = reach.and_then(|role| self.desk.item(*item, role));
                self.fire(by_reach, id, Part::Side, origins)
            }
            EventKind::Landed {
                inflictor,
                caster,
                at,
                ..
            } => {
                let mut origins = self.between(*caster, None);
                origins.point = self.point(*at);
                let struck = self.desk.inflictor(*inflictor, Trigger::PointStrike);
                self.fire(struck, id, Part::Impact, origins)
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
                self.own(Trigger::LevelUp, gained, Part::Purse)
            }
            EventKind::ItemBought { slot, .. } if Some(*slot) == self.seat => {
                self.press(id, "purchase")
            }
            EventKind::RuneActivated { unit, kind, .. } => {
                let hook = self
                    .desk
                    .hooks
                    .lookup(Trigger::RuneActivated, rune_key(*kind));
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
            ..
        } = event
        else {
            return Ok(());
        };
        let target = target.as_deref().copied();
        let mut origins = self.between(Some(*caster), target);
        origins.point = point.and_then(|at| self.point(at));
        // A passive that goes off by itself, as a bash does, is told like a cast.
        let cast = self.desk.ability(*ability, Trigger::AbilityCast);
        let cast = cast.or_else(|| self.desk.ability(*ability, Trigger::AbilityProc));
        self.fire(cast, id, Part::Cast, origins)?;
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

    fn impact(
        &mut self,
        id: u64,
        missile: EntityId,
        at: Vec2,
        target: Option<EntityId>,
    ) -> Result<(), Error> {
        let Some(missile) = self.scene.missiles.remove(&missile) else {
            return Ok(());
        };
        let mut origins = self.between(None, target);
        origins.point = self.point(at);
        match missile.inflictor {
            None => {
                let hook = missile
                    .attacker
                    .and_then(|name| self.desk.hooks.unit(Trigger::ProjectileImpact, name, false));
                self.fire(hook, id, Part::Impact, origins)
            }
            Some(inflictor) => {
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
            return if self.digest.shot.contains(&target) {
                self.own(Trigger::RangedPlayerImpact, id, Part::Harm)
            } else {
                self.own(Trigger::MeleePlayerImpact, id, Part::Harm)
            };
        };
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
        origins.point = at.and_then(|at| self.point(at));
        let used = self
            .desk
            .item(item, Trigger::ItemUsed)
            .or_else(|| self.desk.item(item, Trigger::ItemConsumed));
        self.fire(used, id, Part::Use, origins)?;
        let Some(target) = target else {
            return Ok(());
        };
        // Something thrown is heard on its target when it arrives.
        if !self.digest.launched.contains(&Inflictor::Item(item)) {
            let outcome = self.desk.item(item, Trigger::ItemOutcome);
            self.fire(outcome, id, Part::Outcome, origins)?;
        }
        let team = |id| self.scene.seen(self.view, id).map(|seen| seen.team);
        let friendly = caster.and_then(team).zip(team(target)).map(|(a, b)| a == b);
        let side = match friendly {
            Some(true) => Trigger::ItemAlly,
            Some(false) => Trigger::ItemEnemy,
            None => return Ok(()),
        };
        let side = self.desk.item(item, side);
        self.fire(side, id, Part::Side, origins)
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
        self.loops()?;
        self.clock()?;
        self.radars()?;
        self.ground()?;
        self.bag()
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
        if self.scene.entered(unit, UnitActionPhase::AttackWindup) {
            let moment = self.moment_of(unit.id);
            self.unit_role(moment, unit.id, Trigger::PreAttack, Part::Windup, origins)?;
        }
        if self.scene.entered(unit, UnitActionPhase::CastPoint)
            && let Some(ability) = unit.cast.and_then(|cast| cast.ability)
        {
            let hook = self.desk.ability(ability, Trigger::CastStart);
            self.fire(hook, self.moment_of(unit.id), Part::Windup, origins)?;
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
            let channel = unit.channel.map(|channel| channel.ability);
            let hook = channel.and_then(|id| self.desk.ability(id, Trigger::ChannelStart));
            wanted.extend(hook.map(|hook| (Loop::Channel(unit.id), (hook, origins))));
            for effect in &unit.effects {
                let Some(inflictor) = effect.inflictor else {
                    continue;
                };
                let Some(hook) = self.desk.inflictor(inflictor, Trigger::EffectStart) else {
                    continue;
                };
                let origins = self.between(effect.caster, Some(unit.id));
                let owner = effect.caster.unwrap_or(unit.id);
                let cause = match inflictor {
                    Inflictor::Item(item) => Loop::Effect(unit.id, item),
                    Inflictor::Ability(ability) => Loop::Curse(owner, ability),
                    Inflictor::MapRule(_) => continue,
                };
                wanted.entry(cause).or_insert((hook, origins));
            }
        }
        for zone in &view.ground_zones {
            if let Some(hook) = self.desk.ability(zone.ability, Trigger::ZoneStart) {
                let origins = self.spot(zone.center);
                wanted.insert(Loop::Zone(zone.id), (hook, origins));
            }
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
        }
        for (&cause, &(hook, origins)) in wanted {
            if self.scene.loops.contains_key(&cause) {
                continue;
            }
            self.scene.started += 1;
            let occurrence = self.scene.started;
            self.scene.loops.insert(cause, key(occurrence, Part::Loop));
            self.fire(Some(hook), occurrence, Part::Loop, origins)?;
        }
        Ok(())
    }

    /// A scroll sounds where its hero stands and where it will land. The other side hears the
    /// far end only where it could see it.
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
            if let Some(hook) = to
                && self.overlooks(teleport.team, teleport.destination)
            {
                let mut origins = self.spot(teleport.destination);
                origins.target = origins.point.map(Source::WorldPoint);
                wanted.insert(Loop::Arrive(teleport.slot), (hook, origins));
            }
        }
    }

    /// Whether the viewer is on `team`, watches everyone, or has eyes on the spot.
    fn overlooks(&self, team: Team, spot: Vec2) -> bool {
        self.view.viewer.is_none_or(|viewer| {
            viewer == team
                || self.view.units.iter().any(|unit| {
                    unit.team == viewer
                        && unit
                            .vision_radius
                            .is_some_and(|radius| unit.pos.within(spot, radius))
                })
        })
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
    fn ground(&mut self) -> Result<(), Error> {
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
            return Ok(());
        };
        for (&id, &(item, at)) in now.iter().filter(|(id, _)| !before.contains_key(id)) {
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
        Ok(())
    }

    /// Finished recipes, from the seat's own bag.
    fn bag(&mut self) -> Result<(), Error> {
        let Some(player) = self.seat.and_then(|seat| self.view.player(seat)) else {
            return Ok(());
        };
        let hero = player.unit.and_then(|id| self.view.unit(id));
        let mut bag: BTreeMap<ItemId, u32> = BTreeMap::new();
        let held = hero.into_iter().flat_map(|unit| &unit.items);
        let stash = player.stash.iter().flatten();
        let courier = player.courier_bag.iter().flatten();
        for item in held.chain(stash).chain(courier).flatten() {
            *bag.entry(item.id).or_default() += 1;
        }
        let before = core::mem::replace(&mut self.scene.bag, bag);
        // The first look has nothing to compare with, and a fallen hero shows no bag.
        if before.is_empty() || hero.is_none() {
            return Ok(());
        }
        let gained: Vec<ItemId> = self
            .scene
            .bag
            .iter()
            .filter(|(id, count)| before.get(id).copied().unwrap_or(0) < **count)
            .map(|(id, _)| *id)
            .filter(|id| !self.digest.bought.contains(id))
            .collect();
        for id in gained {
            let composite =
                dotaoss_core::item_def(id).is_some_and(|def| def.recipes().next().is_some());
            let spent = before
                .iter()
                .any(|(id, count)| self.scene.bag.get(id).copied().unwrap_or(0) < *count);
            if composite && spent {
                return self.press(self.moment(Change::Combine as u32), "combine");
            }
        }
        Ok(())
    }

    fn press(&mut self, occurrence: u64, action: &str) -> Result<(), Error> {
        let (Some(seat), Some(hook)) = (
            self.seat,
            self.desk.hooks.lookup(Trigger::Interface, action),
        ) else {
            return Ok(());
        };
        let request = Request {
            key: key(occurrence, Part::Purse),
            audience: Audience::Player(u16::from(seat.0)),
            source: Some(Source::Listener),
            ..self.base
        };
        self.desk.hooks.fire(self.engine, hook, request)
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
fn night(view: &WorldView, game_tick: i64) -> bool {
    match view.time_of_day_override {
        Some(TimeOfDayOverride::Night) => true,
        Some(TimeOfDayOverride::Day) => false,
        None => {
            let pregame = i64::from(view.game_tick().index()) - game_tick;
            let schedule = dotaoss_core::rules::Schedule::of(pregame.max(0) as u32);
            dotaoss_core::time_of_day(view.day_tick().index(), schedule).night
        }
    }
}

/// The key a rune's activation is bound under.
fn rune_key(kind: RuneKind) -> &'static str {
    match kind {
        RuneKind::Water => "water",
        RuneKind::Bounty => "bounty",
        RuneKind::Haste => "haste",
        RuneKind::AmplifyDamage => "amplify_damage",
        RuneKind::Arcane => "arcane",
        RuneKind::Regeneration => "regeneration",
        RuneKind::Illusion => "illusion",
        RuneKind::Invisibility => "invisibility",
        RuneKind::Shield => "shield",
    }
}
