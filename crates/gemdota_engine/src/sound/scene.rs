//! What earlier ticks disclosed and later facts refer to. A unit that fell or walked into fog
//! keeps its last seen template, never a position it moved to unseen.
use super::effects::Effects;
use crate::api::{TickContext, has_non_attack_missile, is_attack_ability, orb_launch_attackers};
use crate::facts::CueSubject;
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};
use dotaoss_proto::{
    AbilityId, ActionPhase, Beat, EffectId, EntityId, EventKind, Fixed, GoldWhy, HeroId, Inflictor,
    ItemId, Payment, PlayerView, SlotId, Team, Tick, UnitActionView, UnitKind, UnitView, Vec2,
    WorldView,
};
use gemdota_audio::{self as audio, Follow, HookId, Origins, Time};

/// One unit as the viewer last saw it.
#[derive(Clone, Copy)]
pub(super) struct Seen {
    pub name: Option<&'static str>,
    pub kind: UnitKind,
    pub team: Team,
    pub hero: Option<HeroId>,
    pub illusion: bool,
    pub owner: Option<SlotId>,
    pub at: Vec2,
    /// Its health and the most it can have.
    pub health: (i32, i32),
    pub action: Option<UnitActionView>,
    pub lit: Option<Team>,
    /// Whether it bears the effect that gives a hero of its kind another form.
    pub transformed: bool,
    /// Whether the last tick still showed it. What is kept from before that tells who it was, and
    /// nothing of what it does now.
    visible: bool,
}

impl Seen {
    fn of(unit: &UnitView, forms: &Forms) -> Self {
        let form = unit.hero.and_then(|hero| forms.of(hero));
        Self {
            name: name(unit),
            kind: unit.kind,
            team: unit.team,
            hero: unit.hero,
            illusion: unit.is_illusion,
            owner: unit.owner,
            at: unit.pos,
            health: (unit.hp, unit.max_hp),
            action: unit.action,
            lit: unit.lit_for,
            transformed: form.is_some_and(|(_, id)| unit.effects.iter().any(|e| e.id == id)),
            visible: true,
        }
    }

    pub fn building(&self) -> bool {
        matches!(
            self.kind,
            UnitKind::Tower | UnitKind::Barracks | UnitKind::Ancient
        )
    }
}

/// The template Dota names the unit by. A hero without one is its registry's.
pub(super) fn name(unit: &UnitView) -> Option<&'static str> {
    let hero = || Some(dotaoss_core::hero_def(unit.hero?)?.key);
    unit.template
        .and_then(|template| template.key())
        .or_else(hero)
}

/// Whether a tracked missile is an attack (plain, replay, or attack-modifier orb) or a spell/item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MissileKind {
    Attack {
        /// Active buff-attack inflictor on the attacker when the attack missile launched.
        buff: Option<Inflictor>,
    },
    Spell(Inflictor),
}

/// Who let a missile go, told once at its launch.
#[derive(Clone, Copy)]
pub(super) struct Missile {
    pub attacker: Option<&'static str>,
    pub kind: MissileKind,
}

impl Missile {
    pub const fn is_attack(&self) -> bool {
        matches!(self.kind, MissileKind::Attack { .. })
    }
}

/// A marker this soon after a table started the same sound is that sound.
const CLAIM_SECONDS: i64 = 1;

/// A sound that lasts as long as what it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Loop {
    Idle(EntityId),
    Channel(EntityId, AbilityId),
    /// By its bearer and what laid it. Of the effects that one spell lays on a unit, one at a time
    /// has the sound, and one that follows another goes on with it.
    Effect(EntityId, Inflictor),
    /// By the zone's stable viewer-local `GroundZoneView.id` and ability, so a fog-clipped wall
    /// whose visible endpoints shift as the viewer moves continues playing without restarting.
    Zone(u32, AbilityId),
    Flight(EntityId),
    /// Returning tethered projectile (e.g. retracting Meat Hook) held until release.
    Return(EntityId, Inflictor),
    /// By what follows the course.
    Course(Follow),
    Depart(SlotId),
    Arrive(SlotId),
}

/// What a spell has sent on its way, where no view shows it: from where it was aimed, for a while,
/// and then on along a straight line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Course {
    /// The game tick of the cast that sent it.
    pub sent: i64,
    pub hook: HookId,
    pub from: Vec2,
    /// Which way it goes, of any length.
    pub heading: [i64; 2],
    /// The game ticks on which it sets out and is over.
    pub begins: i64,
    pub ends: i64,
    /// How far it goes in a second, in map units.
    pub speed: i64,
}

impl Course {
    /// Where it is on a game tick, in Q16. Once it is over it stays where it came to.
    pub fn at(&self, game_tick: i64, second: i64) -> Vec2 {
        let ticks = (game_tick.min(self.ends << 16) - (self.begins << 16)).max(0);
        let [x, y] = self.heading.map(i128::from);
        let length = (x * x + y * y).unsigned_abs().isqrt().max(1) as i128;
        // In the units of [`Fixed`], which has as many bits of fraction as the tick.
        let gone = i128::from(ticks) * i128::from(self.speed);
        let along = |way: i128| (gone * way / (length * i128::from(second))) as i32;
        let raw = |from: Fixed, way| Fixed {
            raw: from.raw.saturating_add(along(way)),
        };
        Vec2 {
            x: raw(self.from.x, x),
            y: raw(self.from.y, y),
        }
    }
}

/// One thing that a spell does some time after its cast.
#[derive(Clone, Copy)]
pub(super) struct Sequel {
    pub hook: HookId,
    pub key: audio::Key,
    pub caster: EntityId,
    pub ability: AbilityId,
    pub origins: Origins,
    /// The game tick of the cast.
    pub sent: i64,
    /// When it comes: the game tick, and the very moment.
    pub due: i64,
    pub at: Time,
    /// Whether it is one of several, each of which strikes by itself.
    pub repeats: bool,
    /// Whether it comes to nothing once its effect on the caster is gone.
    pub winds_up: bool,
}

/// What the spells of a match bring about later, as this side was told of each cast. No view shows
/// it, so it is kept for whenever the match is joined anew or a recording taken back.
#[derive(Default)]
pub(super) struct Aftermath {
    /// By what follows each. That has the number of the cast, and so the oldest comes first.
    courses: BTreeMap<Follow, Course>,
    sequels: BTreeMap<audio::Key, Sequel>,
}

/// How much of that is kept, of each kind.
const MAX_REMEMBERED: usize = 1024;

impl Aftermath {
    pub fn send(&mut self, emitter: Follow, course: Course) {
        remember(&mut self.courses, emitter, course);
    }

    pub fn expect(&mut self, sequel: Sequel) {
        remember(&mut self.sequels, sequel.key, sequel);
    }

    pub fn course(&self, emitter: Follow) -> Option<&Course> {
        self.courses.get(&emitter)
    }

    /// The courses that had begun by a game tick and were not over so many ticks before it.
    pub fn courses(&self, game_tick: i64, ago: i64) -> impl Iterator<Item = (Follow, &Course)> {
        let courses = self
            .courses
            .iter()
            .map(|(emitter, course)| (*emitter, course));
        courses.filter(move |(_, course)| course.sent <= game_tick && game_tick - ago < course.ends)
    }

    /// What the casts before a game tick had yet to do, or did within so many ticks before it.
    pub fn sequels(&self, game_tick: i64, ago: i64) -> Vec<Sequel> {
        let sequels = self.sequels.values().copied();
        let sequels =
            sequels.filter(|sequel| sequel.sent < game_tick && game_tick - ago <= sequel.due);
        sequels.collect()
    }
}

/// Who listens, and to which match.
pub(super) type Listener = (audio::Perspective, audio::Seed);

/// What those who listened before were told, for when one of them listens again. Nobody is given
/// what another was told, or what was told of another match.
pub(super) struct Listeners<Told>(Vec<(Listener, Told)>);

/// How many of them are remembered. A recording is watched from either side or from both.
const MAX_LISTENERS: usize = 3;

impl<Told: Default> Listeners<Told> {
    pub fn none() -> Self {
        Self(Vec::new())
    }

    /// Let `next` listen after `last`, who was `told` this much. Returns what `next` was told
    /// before.
    pub fn turn(&mut self, last: Listener, told: Told, next: Listener) -> Told {
        self.0.push((last, told));
        let known = self.0.iter().position(|(listener, _)| *listener == next);
        let known = known.map(|index| self.0.remove(index).1);
        if self.0.len() > MAX_LISTENERS {
            self.0.remove(0);
        }
        known.unwrap_or_default()
    }
}

/// Keep one more. For one too many the oldest is forgotten, unless a recording was taken back: what
/// came later than this will be told again.
fn remember<K: Copy + Ord, V>(kept: &mut BTreeMap<K, V>, key: K, one: V) {
    kept.insert(key, one);
    if kept.len() > MAX_REMEMBERED {
        let is_latest = kept.last_key_value().is_some_and(|(last, _)| *last == key);
        if is_latest {
            kept.pop_first();
        } else {
            kept.pop_last();
        }
    }
}

/// What a spell will sound like once it has wound up, for as long as its effect on the caster shows
/// that it still does.
#[derive(Clone, Copy)]
pub(super) struct Windup {
    pub caster: EntityId,
    pub ability: AbilityId,
    pub key: audio::Key,
    pub due: i64,
}

impl Windup {
    /// Whether the effect of a spell on its caster shows it winding up.
    pub fn shows(view: &WorldView, caster: EntityId, ability: AbilityId) -> bool {
        let laid = Some(Inflictor::Ability(ability));
        let caster = view.unit(caster);
        caster.is_some_and(|unit| unit.effects.iter().any(|effect| effect.inflictor == laid))
    }
}

/// Blasts or windups one match may have under way.
const MAX_SEQUELS: usize = 64;
/// How many ticks a blast may come early or late, as the simulator rounds its delay.
const SLACK_TICKS: i64 = 2;
/// Blows of one spell closer than this belong to the same cast.
pub(super) const CAST_SECONDS: i64 = 5;

/// Put one more under way. The oldest gives way when there are too many.
fn push<T>(under_way: &mut Vec<T>, one: T) {
    if under_way.len() >= MAX_SEQUELS {
        under_way.remove(0);
    }
    under_way.push(one);
}

/// What the public board says of a seat.
#[derive(Clone, Copy)]
struct Standing {
    kills: u16,
    deaths: u16,
    fallen: bool,
    /// Whether its hero lies where it fell and will stand up again by itself.
    reincarnating: bool,
}

fn is_reincarnating(player: &PlayerView) -> bool {
    player.kit().is_some_and(|kit| kit.reincarnating)
}

/// The heroes whose lines depend on an effect they bear: the fact that the stock rules ask for, and
/// the effect.
pub(super) struct Forms(BTreeMap<HeroId, (&'static str, EffectId)>);

impl Default for Forms {
    fn default() -> Self {
        let forms = audio::criteria().iter().filter_map(|row| {
            let audio::Stated::Bears(effect) = row.stated else {
                return None;
            };
            let hero = HeroId::from_key(row.of)?;
            Some((hero, (row.fact, EffectId::from_key(effect)?)))
        });
        Self(forms.collect())
    }
}

impl Forms {
    pub fn of(&self, hero: HeroId) -> Option<(&'static str, EffectId)> {
        self.0.get(&hero).copied()
    }
}

#[derive(Default)]
pub(super) struct Scene {
    pub forms: Forms,
    units: BTreeMap<EntityId, Seen>,
    /// Whose hero each body is. A side is told an enemy's only while it sees it alive.
    seats: BTreeMap<EntityId, (SlotId, Team)>,
    /// The board as the last tick showed it, once one has.
    board: BTreeMap<SlotId, Standing>,
    pub missiles: BTreeMap<EntityId, Missile>,
    /// Missiles whose `Trigger::Contact` already fired on `EventKind::Landed`, so a later
    /// `EventKind::ProjectileEnded` does not replay the impact sound.
    pub contacted_missiles: BTreeSet<EntityId>,
    /// Last known `(source_unit, world_pos)` for active returning tethers so `Trigger::Release`
    /// plays at the caster's position when the tether disappears.
    pub tether_origins: BTreeMap<EntityId, (Option<EntityId>, Option<Vec2>)>,
    pub loops: BTreeMap<Loop, audio::Key>,
    pub effects: Effects,
    pub aftermath: Aftermath,
    windups: Vec<Windup>,
    /// Blasts yet to come at a place that this side was not told, and when they are due.
    blasts: Vec<(AbilityId, i64)>,
    /// When each spell with a blast struck last, or will.
    struck: BTreeMap<AbilityId, i64>,
    /// Lasting sounds started in this epoch. Each needs an occurrence of its own.
    pub started: u64,
    pub night: Option<bool>,
    /// For how many ticks each side's buildings were still covered on the last tick.
    pub glyphs: BTreeMap<Team, u32>,
    pub scans: BTreeMap<Team, usize>,
    /// Last game tick each building of a side was hit on.
    pub sieges: BTreeMap<EntityId, i64>,
    pub game_tick: Option<i64>,
    /// What lies on the ground, once the first tick has shown it.
    pub loot: Option<BTreeMap<EntityId, (ItemId, Vec2)>>,
    /// How many of each item the own seat holds anywhere, and the lowest nonzero sale refund
    /// across those stacks.
    pub bag: BTreeMap<ItemId, (u32, Option<i32>)>,
    /// Unspent gold of the own seat on the prior tick.
    pub bag_gold: Option<i32>,
    /// Whether the own seat had an observable hero bag (live unit or dead kit) on the prior tick.
    pub bag_has_hero: Option<bool>,
    /// Own seat's last observed `(scepter_active, scepter_blessing, shard)` upgrade state.
    pub upgrades: Option<(bool, bool, bool)>,
    /// Last tick's active buff-attack inflictor per unit (covers single-shot / final-stack buffs
    /// consumed on the same tick `AttackLaunched` fires).
    pub buff_attacks: BTreeMap<EntityId, Inflictor>,
    /// Which sounds a table started for a unit, and on which game tick.
    pub claims: BTreeMap<(EntityId, audio::EventId), i64>,
}

impl Scene {
    /// Begin anew with nothing but what this side was told of the spells.
    pub fn after(aftermath: Aftermath) -> Self {
        Self {
            aftermath,
            ..Self::default()
        }
    }

    pub fn wind_up(&mut self, windup: Windup) {
        push(&mut self.windups, windup);
    }

    /// What was to be heard of the spells that no longer wind up, because their casters fell or
    /// called them off. Nothing will come of these any more, whenever the match is joined anew.
    pub fn called_off(&mut self, view: &WorldView, game_tick: i64) -> Vec<audio::Key> {
        self.windups.retain(|windup| windup.due > game_tick);
        let shows = |windup: &Windup| Windup::shows(view, windup.caster, windup.ability);
        let gone = self.windups.iter().filter(|windup| !shows(windup));
        let gone: Vec<_> = gone.map(|windup| windup.key).collect();
        self.windups.retain(shows);
        for key in &gone {
            self.aftermath.sequels.remove(key);
        }
        gone
    }

    /// A blast that comes on game tick `due`. Unless this side was told where, it is heard where it
    /// strikes.
    pub fn expect(&mut self, ability: AbilityId, due: i64, told_where: bool) {
        if !told_where {
            push(&mut self.blasts, (ability, due));
        }
        self.struck_on(ability, due);
    }

    /// Whether a blow on this game tick is the first of a blast of `ability`. This side may see nothing
    /// of an enemy's before it strikes, so one that is not due is the first if the last lies more than
    /// `rest` ticks back. One of its own is always due, and has none.
    pub fn strikes(&mut self, ability: AbilityId, game_tick: i64, rest: Option<i64>) -> bool {
        self.blasts
            .retain(|(_, due)| due + SLACK_TICKS >= game_tick);
        let mut blasts = self.blasts.iter();
        let is_due = |due: i64| due - SLACK_TICKS <= game_tick;
        let due = blasts.position(|&(of, due)| of == ability && is_due(due));
        let last = self.struck.get(&ability);
        let rested = |rest| last.is_none_or(|last| game_tick - last > rest);
        let surprises = rest.is_some_and(rested);
        self.struck_on(ability, game_tick);
        due.map(|index| self.blasts.remove(index)).is_some() || surprises
    }

    fn struck_on(&mut self, ability: AbilityId, game_tick: i64) {
        let last = self.struck.entry(ability).or_insert(game_tick);
        *last = game_tick.max(*last);
    }

    pub fn seen(&self, view: &WorldView, id: EntityId) -> Option<Seen> {
        view.unit(id)
            .map(|unit| Seen::of(unit, &self.forms))
            .or_else(|| self.units.get(&id).copied())
    }

    /// The unit as the tick before this one showed it, if that one did.
    pub fn before(&self, id: EntityId) -> Option<&Seen> {
        self.units.get(&id).filter(|seen| seen.visible)
    }

    /// The unit as of the last tick that showed it.
    pub fn last(&self, id: EntityId) -> Option<&Seen> {
        self.units.get(&id)
    }

    /// The seat a hero's body belongs to, even once it has fallen.
    pub fn seat_of(&self, view: &WorldView, id: EntityId) -> Option<(SlotId, Team)> {
        let shown = view
            .unit(id)
            .and_then(|unit| crate::world::seat_of(view, unit))
            .or_else(|| view.players.iter().find(|p| p.unit == Some(id)));
        shown
            .map(|p| (p.slot, p.team))
            .or_else(|| self.seats.get(&id).copied())
    }

    /// Whose heroes fell this tick, by the body each fall was told of. Both sides are told of every
    /// hero, yet the body of an enemy names no seat while nobody sees it or its images stand by.
    /// Then the board tells whose it was. A fall that cost no seat a life was no hero's.
    fn casualties(
        &self,
        view: &WorldView,
        falls: &[(EntityId, bool)],
    ) -> BTreeMap<EntityId, (SlotId, Team)> {
        let before = |slot| self.board.get(&slot).map(|seat| seat.deaths);
        let mut lost: Vec<&PlayerView> = view.players.iter().collect();
        lost.retain(|p| before(p.slot).is_some_and(|deaths| deaths < p.deaths));
        let known = |&(body, credited)| {
            let (seat, seen) = (self.seat_of(view, body), self.seen(view, body));
            (body, seat, seen, credited)
        };
        let mut falls: Vec<_> = falls.iter().map(known).collect();
        // The surest first. What nobody saw or was credited with may be a creep as well.
        falls.sort_by_key(|(_, seat, seen, credited)| (seat.is_none(), seen.is_none(), !credited));
        let mut heroes = BTreeMap::new();
        for (body, seat, seen, _) in falls {
            let fits = |p: &&&PlayerView| {
                seen.is_none_or(|seen| seen.hero == Some(p.hero) && !seen.illusion)
            };
            let seat = seat.or_else(|| lost.iter().find(fits).map(|p| (p.slot, p.team)));
            if let Some(seat) = seat {
                lost.retain(|p| p.slot != seat.0);
                heroes.insert(body, seat);
            }
        }
        heroes
    }

    /// The one seat against `fallen` whose kills rose this tick, which names a killer nobody saw.
    pub fn scorer(&self, view: &WorldView, fallen: Team) -> Option<(SlotId, Team)> {
        let before = |slot| self.board.get(&slot).map(|seat| seat.kills);
        let mut risen = view
            .players
            .iter()
            .filter(|p| p.team != fallen && before(p.slot).is_some_and(|kills| kills < p.kills));
        let scorer = risen.next()?;
        let alone = risen.next().is_none();
        alone.then_some((scorer.slot, scorer.team))
    }

    /// The heroes that fell since the last tick and will stand up again by themselves, and where each
    /// was seen last. No fact tells of such a fall, and only its own side is told that it will be back.
    fn laid_down(&self, view: &WorldView) -> impl Iterator<Item = (EntityId, Vec2)> {
        let falls = view.players.iter().filter(|p| {
            let stood = self
                .board
                .get(&p.slot)
                .is_some_and(|seat| !seat.reincarnating);
            stood && is_reincarnating(p)
        });
        falls.filter_map(|p| Some((p.unit?, self.before(p.unit?)?.at)))
    }

    /// Whether the fallen hero of a seat stands again since the last tick, seen or not.
    pub fn rose(&self, view: &WorldView, slot: SlotId) -> bool {
        let fallen = self.board.get(&slot).is_some_and(|seat| seat.fallen);
        fallen && view.player(slot).is_some_and(|p| p.respawn_left.is_zero())
    }

    /// Whether nobody had killed before this tick, whose own kills the board counts already.
    pub fn bloodless(&self, view: &WorldView) -> bool {
        if self.board.is_empty() {
            let kills: u32 = view.players.iter().map(|p| u32::from(p.kills)).sum();
            return kills <= 1;
        }
        self.board.values().all(|seat| seat.kills == 0)
    }

    /// Whether a table started `event` for `unit` around `tick`, so its animation must not.
    pub fn claimed(&self, unit: EntityId, event: audio::EventId, tick: i64, second: i64) -> bool {
        let started = self.claims.get(&(unit, event));
        started.is_some_and(|started| (tick - started).abs() <= CLAIM_SECONDS * second)
    }

    /// Whether `unit` entered `phase` since the last tick, or comes into sight on its first one.
    pub fn entered(&self, unit: &UnitView, phase: ActionPhase, now: Tick) -> bool {
        let Some(act) = unit.action.filter(|a| a.phase == phase) else {
            return false;
        };
        match self.before(unit.id).map(|seen| seen.action) {
            Some(Some(then)) => {
                then.phase != phase || act.began != then.began || act.phase_zero != then.phase_zero
            }
            Some(None) => true,
            None => act.phase_zero.until(now) <= Beat::PER_TICK,
        }
    }

    /// Close the tick: what it showed becomes what the next one remembers.
    pub fn remember(&mut self, view: &WorldView, game_tick: i64, second: i64) {
        // A body leaves the view when it falls, and its death may be told with it. Keep the last
        // look at a building, whose fall is public, and at a hero, whose return is.
        self.units.retain(|_, seen| {
            seen.visible = false;
            seen.building() || seen.hero.is_some()
        });
        let shown = view
            .units
            .iter()
            .map(|unit| (unit.id, Seen::of(unit, &self.forms)));
        self.units.extend(shown);
        let bodies = view.players.iter();
        self.seats
            .extend(bodies.filter_map(|p| Some((p.unit?, (p.slot, p.team)))));
        let standing = |p: &PlayerView| Standing {
            kills: p.kills,
            deaths: p.deaths,
            fallen: !p.respawn_left.is_zero(),
            reincarnating: is_reincarnating(p),
        };
        let board = view.players.iter().map(|p| (p.slot, standing(p)));
        self.board = board.collect();
        self.game_tick = Some(game_tick);
        self.missiles
            .retain(|id, _| view.projectiles.iter().any(|p| p.id == *id));
        // The animation on screen is older than this tick, so a claim outlives its window.
        self.claims
            .retain(|_, started| game_tick - *started <= 2 * CLAIM_SECONDS * second);
    }
}

/// Facts of one tick that change how another of the same tick sounds.
#[derive(Default)]
pub(super) struct Digest {
    /// Where a dying body was seen.
    pub poses: BTreeMap<EntityId, Vec2>,
    pub fallen: BTreeSet<EntityId>,
    /// Heroes that fell and will stand up again by themselves.
    pub laid_down: BTreeSet<EntityId>,
    /// The ability or item that dealt the last blow to each unit that was hurt, none for an attack.
    pub blows: BTreeMap<EntityId, Option<Inflictor>>,
    /// The seats that lost their hero, by its body.
    pub heroes: BTreeMap<EntityId, (SlotId, Team)>,
    pub denied: BTreeSet<EntityId>,
    pub evaded: BTreeSet<(EntityId, EntityId)>,
    /// Units whose `AttackLaunched` on this tick is not already accounted for by a plain missile.
    pub attackers: BTreeSet<EntityId>,
    /// Attackers whose blow is a missile.
    pub throwers: BTreeSet<EntityId>,
    pub launched: BTreeSet<Inflictor>,
    /// Homing projectiles whose landing fact arrived on this tick, by missile entity.
    pub landed_missiles: BTreeMap<EntityId, Inflictor>,
    /// All projectiles whose `EventKind::ProjectileEnded` arrived on this tick.
    pub ended_missiles: BTreeSet<EntityId>,
    /// Target entities carried by `EventKind::ProjectileEnded` on this tick, by missile entity.
    pub ended_targets: BTreeMap<EntityId, EntityId>,
    /// Units an attack missile reached.
    pub shot: BTreeSet<EntityId>,
    pub bought: BTreeSet<ItemId>,
    pub used: BTreeSet<ItemId>,
    /// Public loot and who picked it up.
    pub taken: BTreeMap<ItemId, SlotId>,
    /// Seats that paid for their return.
    pub returned: BTreeSet<SlotId>,
    /// Blows an item made critical, by carrier and target.
    pub honed: BTreeSet<(EntityId, EntityId)>,
    /// Units whose death paid a positive `KillBounty` on this tick.
    pub rewarded: BTreeSet<EntityId>,
}

impl Digest {
    pub fn read(context: &TickContext<'_>, view: &WorldView, scene: &Scene) -> Self {
        let mut out = Self {
            attackers: orb_launch_attackers(context),
            ..Self::default()
        };
        let mut falls = Vec::new();
        for fact in context.facts() {
            let sub = CueSubject::of(fact.event(), view);
            match fact.event() {
                EventKind::Died {
                    denied,
                    credited_hero,
                    ..
                } => {
                    let Some(unit) = sub.on else {
                        continue;
                    };
                    out.poses.extend(sub.at.map(|at| (unit, at)));
                    out.fallen.insert(unit);
                    out.denied.extend(denied.then_some(unit));
                    falls.push((unit, credited_hero.is_some()));
                }
                EventKind::Paid {
                    payment:
                        Payment::Gold {
                            gross,
                            why: GoldWhy::KillBounty,
                            ..
                        },
                    ..
                } if *gross > 0 => {
                    out.rewarded.extend(sub.on);
                }
                EventKind::Damaged { .. } => {
                    if let Some(target) = sub.on {
                        out.blows.insert(target, sub.of);
                    }
                }
                EventKind::Missed { .. } => {
                    out.evaded.extend(sub.by.zip(sub.on));
                }
                EventKind::ProjectileLaunched { .. } => {
                    if launched_as_attack(sub.of, sub.by, &out.attackers) {
                        out.throwers.extend(sub.by);
                    } else {
                        out.launched.extend(sub.of);
                    }
                }
                EventKind::Landed {
                    missile: Some(missile),
                    ..
                } => {
                    if let Some(inflictor) = sub.of {
                        out.landed_missiles.insert(*missile, inflictor);
                        if !scene.missiles.contains_key(missile) {
                            out.launched.insert(inflictor);
                        }
                    }
                }
                EventKind::ProjectileEnded { missile, .. } => {
                    out.ended_missiles.insert(*missile);
                    if let Some(target) = sub.on {
                        out.ended_targets.insert(*missile, target);
                        if scene.missiles.get(missile).is_some_and(Missile::is_attack) {
                            out.shot.insert(target);
                        }
                    }
                }
                EventKind::ItemBought { item, .. } => {
                    out.bought.insert(*item);
                }
                EventKind::ItemUsed { item, .. } => {
                    out.used.insert(*item);
                }
                EventKind::ItemTaken { item, by, .. } => {
                    out.taken.insert(*item, *by);
                }
                EventKind::BoughtBack { slot } => {
                    out.returned.insert(*slot);
                }
                EventKind::Proc { .. } if matches!(sub.of, Some(Inflictor::Item(item)) if critical(item)) =>
                {
                    out.honed.extend(sub.by.zip(sub.on));
                }
                _ => {}
            }
        }
        for missile in &view.projectiles {
            if let Some(inflictor) = missile.inflictor
                && !scene.missiles.contains_key(&missile.id)
                && !is_attack_ability(inflictor)
            {
                out.launched.insert(inflictor);
            }
        }
        for (hero, at) in scene.laid_down(view) {
            out.laid_down.insert(hero);
            out.poses.insert(hero, at);
        }
        out.heroes = scene.casualties(view, &falls);
        out
    }
}

/// Whether a `ProjectileLaunched` fact represents a unit attack: plain/replay (`None`), an
/// `ATTACK`-behavior ability without its own non-attack missile (such as Silencer's bounced
/// glaives), or an `ATTACK`-behavior ability whose visible source has an unaccounted
/// `AttackLaunched` on the same tick (or whose source was hidden by fog).
pub(super) fn launched_as_attack(
    inflictor: Option<Inflictor>,
    source: Option<EntityId>,
    attackers: &BTreeSet<EntityId>,
) -> bool {
    match inflictor {
        None => true,
        Some(by) if is_attack_ability(by) => {
            !has_non_attack_missile(by) || source.is_none_or(|src| attackers.contains(&src))
        }
        Some(_) => false,
    }
}

/// The stock name of what deals damage. A rule of the map has none.
pub(super) fn weapon(inflictor: Inflictor) -> Option<&'static str> {
    match inflictor {
        Inflictor::Ability(id) => Some(dotaoss_core::ability_def(id)?.key),
        Inflictor::Item(id) => Some(dotaoss_core::item_def(id)?.key),
        Inflictor::MapRule(_) => None,
    }
}

/// Whether carrying the item gives a chance of a critical strike.
fn critical(item: ItemId) -> bool {
    let strikes = dotaoss_core::item_def(item).map(|def| def.carried.strikes);
    let crit = |strike: &dotaoss_core::Strike| matches!(strike, dotaoss_core::Strike::Crit { .. });
    strikes.is_some_and(|strikes| strikes.iter().any(crit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn what_was_just_told_is_kept_whichever_way_the_recording_was_taken() {
        let full = MAX_REMEMBERED as u64;
        let told = |ticks: &mut dyn Iterator<Item = u64>| {
            let mut kept = BTreeMap::new();
            for tick in ticks {
                remember(&mut kept, tick, ());
                assert!(kept.contains_key(&tick), "{tick}");
            }
            (kept.len() as u64, *kept.first_key_value().expect("one").0)
        };
        assert_eq!(told(&mut (0..full + 10)), (full, 10));
        // Taken back to before all that is known.
        assert_eq!(told(&mut (100..full + 100).chain(0..10)), (full, 0));
    }

    #[test]
    fn each_listener_gets_back_what_they_were_told_and_nothing_else() {
        let listener = |team, match_id| {
            let seed = audio::Seed {
                match_id,
                perspective: u64::from(team),
            };
            (audio::Perspective::Player { seat: team, team }, seed)
        };
        let (radiant, dire) = (listener(0, 1), listener(1, 1));
        let mut listeners = Listeners::none();
        let mut turn = |last, told, next| listeners.turn(last, vec![told], next);
        assert_eq!(turn(radiant, 'r', radiant), ['r'], "the same one goes on");
        assert_eq!(turn(radiant, 'r', dire), [], "the other side");
        assert_eq!(turn(dire, 'd', radiant), ['r'], "the first again");
        assert_eq!(turn(radiant, 'r', dire), ['d'], "the other side again");
        assert_eq!(turn(dire, 'd', listener(0, 2)), [], "another match");
    }

    #[test]
    fn more_listeners_than_a_match_has_do_not_pile_up() {
        let mut listeners = Listeners::none();
        let listener = |seat| {
            let seed = audio::Seed {
                match_id: 1,
                perspective: u64::from(seat),
            };
            (audio::Perspective::Player { seat, team: 0 }, seed)
        };
        for seat in 0..20 {
            listeners.turn(listener(seat), seat, listener(seat + 1));
            assert!(listeners.0.len() <= MAX_LISTENERS, "{seat}");
        }
    }

    #[test]
    fn orb_projectiles_classify_per_missile_using_same_tick_attack_launched() {
        let frost_arrows = AbilityId::from_key("drow_ranger_frost_arrows").expect("frost arrows");
        let leech_seed = AbilityId::from_key("treant_leech_seed").expect("leech seed");
        let storm_bolt = AbilityId::from_key("sven_storm_bolt").expect("storm bolt");
        let rod = dotaoss_core::item_by_key("item_rod_of_atos").expect("rod of atos");
        let drow = EntityId::new(10, 0);
        let treant = EntityId::new(11, 0);
        let ally = EntityId::new(12, 0);
        let enemy = EntityId::new(13, 0);

        let mut attackers = BTreeSet::new();
        attackers.insert(drow);
        assert!(launched_as_attack(None, Some(treant), &attackers));
        assert!(launched_as_attack(
            Some(Inflictor::Ability(frost_arrows)),
            Some(drow),
            &attackers
        ));
        assert!(!launched_as_attack(
            Some(Inflictor::Ability(frost_arrows)),
            Some(treant),
            &attackers
        ));
        assert!(!launched_as_attack(
            Some(Inflictor::Ability(leech_seed)),
            Some(treant),
            &attackers
        ));
        assert!(!launched_as_attack(
            Some(Inflictor::Ability(storm_bolt)),
            Some(drow),
            &attackers
        ));
        assert!(!launched_as_attack(
            Some(Inflictor::Item(rod)),
            Some(drow),
            &attackers
        ));

        // Drive `Digest::read` through a real `TickContext`: Leech Seed heal and Hypothermia
        // without `AttackLaunched` must not mark their source as a thrower or their target as shot,
        // whereas a live Frost Arrows orb attack with `AttackLaunched` must mark both.
        use crate::api::{Perspective, Perspectives, Start, TickRate, Timeline, World};
        use crate::clock::{Clock, Manual};
        use alloc::boxed::Box;
        use alloc::sync::Arc;
        use dotaoss_proto::{Angle, FlightEnd};

        let at = Clock::new(Manual { nanos: 0 }).now().expect("instant");
        let start = Start {
            match_id: 1,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate: TickRate::DOTA,
            perspective: Perspective::Spectator,
            pregame: 0,
            timeline: Timeline::Recorded {
                first: Tick::new(1),
                last: Tick::new(10),
            },
        };
        let mut world = World::start(&start, at);
        let orb_missile = EntityId::new(40, 0);
        let hypo_missile = EntityId::new(41, 0);
        let leech_missile = EntityId::new(42, 0);

        let mut scene = Scene::default();
        let make_launch = |missile, source, target, inflictor| EventKind::ProjectileLaunched {
            missile,
            team: Team::Radiant,
            source: Some(Box::new(source)),
            target: Some(Box::new(target)),
            inflictor: Some(Inflictor::Ability(inflictor)),
            from: Vec2::ZERO,
            facing: Angle::default(),
            speed: Fixed::from_int(1200),
            audience: None,
        };
        let view1 = WorldView {
            tick: Tick::new(1),
            ..WorldView::default()
        };
        let events1 = vec![
            EventKind::AttackLaunched {
                attacker: drow,
                target: Some(enemy),
            },
            make_launch(orb_missile, drow, enemy, frost_arrows),
            make_launch(hypo_missile, treant, enemy, frost_arrows),
            make_launch(leech_missile, treant, ally, leech_seed),
        ];
        let hero_key_of = |ab| {
            dotaoss_core::HEROES
                .iter()
                .find(|h| h.abilities.contains(&ab) || h.innate == Some(ab))
                .map(|h| h.key)
                .expect("hero owning ability")
        };
        let drow_key = hero_key_of(frost_arrows);
        let treant_key = hero_key_of(leech_seed);
        let mut launch_throwers = BTreeSet::new();
        world
            .ingest(
                at,
                Arc::new(view1),
                &events1,
                None,
                Perspectives::ALL,
                |ctx| {
                    let view = ctx.view().expect("view");
                    let digest = Digest::read(&ctx, view, &scene);
                    launch_throwers = digest.throwers;
                    scene.missiles.insert(
                        orb_missile,
                        Missile {
                            attacker: Some(drow_key),
                            kind: MissileKind::Attack { buff: None },
                        },
                    );
                    scene.missiles.insert(
                        hypo_missile,
                        Missile {
                            attacker: Some(drow_key),
                            kind: MissileKind::Spell(Inflictor::Ability(frost_arrows)),
                        },
                    );
                    scene.missiles.insert(
                        leech_missile,
                        Missile {
                            attacker: Some(treant_key),
                            kind: MissileKind::Spell(Inflictor::Ability(leech_seed)),
                        },
                    );
                },
            )
            .expect("ingest launch tick");
        assert!(launch_throwers.contains(&drow));
        assert!(!launch_throwers.contains(&treant));

        let view2 = WorldView {
            tick: Tick::new(2),
            ..WorldView::default()
        };
        let events2 = vec![
            EventKind::ProjectileEnded {
                missile: orb_missile,
                team: Team::Radiant,
                at: Vec2::ZERO,
                target: Some(enemy),
                reason: FlightEnd::Impact,
                audience: None,
            },
            EventKind::ProjectileEnded {
                missile: hypo_missile,
                team: Team::Radiant,
                at: Vec2::ZERO,
                target: Some(ally),
                reason: FlightEnd::Impact,
                audience: None,
            },
            EventKind::ProjectileEnded {
                missile: leech_missile,
                team: Team::Radiant,
                at: Vec2::ZERO,
                target: Some(ally),
                reason: FlightEnd::Impact,
                audience: None,
            },
        ];
        let at2 = Clock::new(Manual { nanos: 34_000_000 })
            .now()
            .expect("instant");
        let mut shot = BTreeSet::new();
        world
            .ingest(
                at2,
                Arc::new(view2),
                &events2,
                None,
                Perspectives::ALL,
                |ctx| {
                    let view = ctx.view().expect("view");
                    let digest = Digest::read(&ctx, view, &scene);
                    shot = digest.shot;
                },
            )
            .expect("ingest impact tick");
        assert!(shot.contains(&enemy));
        assert!(!shot.contains(&ally));
    }

    #[test]
    fn bounced_glaives_stay_attacks_while_same_tick_plain_attack_disambiguates_hypothermia() {
        use crate::api::{Perspective, Perspectives, Start, TickRate, Timeline, World};
        use crate::clock::{Clock, Manual};
        use alloc::boxed::Box;
        use alloc::sync::Arc;
        use dotaoss_proto::{Angle, FlightEnd};

        let glaives = AbilityId::from_key("silencer_glaives_of_wisdom").expect("glaives");
        let frost_arrows = AbilityId::from_key("drow_ranger_frost_arrows").expect("frost arrows");
        let leech_seed = AbilityId::from_key("treant_leech_seed").expect("leech seed");
        let treant_hero = dotaoss_core::HEROES
            .iter()
            .find(|h| h.abilities.contains(&leech_seed))
            .map(|h| h.id)
            .expect("treant hero");
        let silencer = EntityId::new(20, 0);
        let drow_replay = EntityId::new(21, 0);
        let drow_bulwark = EntityId::new(22, 0);
        let treant_melee = EntityId::new(26, 0);
        let victim1 = EntityId::new(23, 0);
        let victim2 = EntityId::new(24, 0);
        let mars = EntityId::new(25, 0);
        let ally = EntityId::new(27, 0);

        let bounced_glaive = EntityId::new(50, 0);
        let plain_arrow = EntityId::new(51, 0);
        let hypo_same_tick = EntityId::new(52, 0);
        let bulwark_orb = EntityId::new(53, 0);
        let treant_heal = EntityId::new(54, 0);

        let empty_attackers = BTreeSet::new();
        assert!(launched_as_attack(
            Some(Inflictor::Ability(glaives)),
            Some(silencer),
            &empty_attackers,
        ));
        assert!(!launched_as_attack(
            Some(Inflictor::Ability(frost_arrows)),
            Some(drow_replay),
            &empty_attackers,
        ));

        let at = Clock::new(Manual { nanos: 0 }).now().expect("instant");
        let start = Start {
            match_id: 2,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate: TickRate::DOTA,
            perspective: Perspective::Spectator,
            pregame: 0,
            timeline: Timeline::Recorded {
                first: Tick::new(1),
                last: Tick::new(10),
            },
        };
        let mut world = World::start(&start, at);
        let mut scene = Scene::default();
        let make_launch = |missile, source, target, inflictor| EventKind::ProjectileLaunched {
            missile,
            team: Team::Radiant,
            source: Some(Box::new(source)),
            target: Some(Box::new(target)),
            inflictor,
            from: Vec2::ZERO,
            facing: Angle::default(),
            speed: Fixed::from_int(1200),
            audience: None,
        };
        let melee_hero_unit = |id, hero| UnitView {
            id,
            kind: UnitKind::Hero,
            team: Team::Radiant,
            pos: Vec2::ZERO,
            facing: Angle::default(),
            hp: 700,
            max_hp: 1000,
            mana: 250,
            max_mana: 400,
            move_speed: Fixed::ZERO,
            attack_damage: 60,
            attack_range: Fixed::ZERO,
            attack_time: dotaoss_proto::GameSpan::ZERO,
            attack_point: dotaoss_proto::GameSpan::ZERO,
            attack_speed: Fixed::from_int(100),
            armor: Fixed::ZERO,
            magic_resist: Fixed::ZERO,
            collision: Fixed::ZERO,
            bound: Fixed::ZERO,
            statuses: dotaoss_proto::StatusFlags::default(),
            attributes: dotaoss_proto::Attributes::ZERO,
            primary: None,
            hero: Some(hero),
            owner: Some(SlotId::of::<0>()),
            level: 6,
            abilities: Vec::new(),
            items: Vec::new(),
            effects: Vec::new(),
            attack_damage_min: 55,
            attack_damage_max: 65,
            hp_regen: Fixed::ZERO,
            mana_regen: Fixed::ZERO,
            town_portal: None,
            neutral_creep: None,
            status_resist: Fixed::ZERO,
            evasion: Fixed::ZERO,
            seen_by: None,
            hit_health: None,
            vision_grant: None,
            gathering: None,
            lit_for: None,
            forced: None,
            creep_tier: None,
            action: None,
            neutral: None,
            is_illusion: false,
            barriers: Vec::new(),
            activity: dotaoss_proto::ActivityView::default(),
            summoned_by: None,
            host: None,
            template: None,
            objective_ready: None,
            look: 0,
            upgrades: dotaoss_proto::UnitUpgrades::default(),
            own: None,
        };
        let view1 = WorldView {
            tick: Tick::new(1),
            units: vec![melee_hero_unit(treant_melee, treant_hero)],
            ..WorldView::default()
        };
        let events1 = vec![
            // Silencer bounced glaive: no AttackLaunched.
            make_launch(
                bounced_glaive,
                silencer,
                victim1,
                Some(Inflictor::Ability(glaives)),
            ),
            // Replay Drow: plain attack + Hypothermia burst on the same tick.
            EventKind::AttackLaunched {
                attacker: drow_replay,
                target: Some(victim1),
            },
            make_launch(plain_arrow, drow_replay, victim1, None),
            make_launch(
                hypo_same_tick,
                drow_replay,
                victim2,
                Some(Inflictor::Ability(frost_arrows)),
            ),
            // Replay melee Treant: AttackLaunched (no attack missile) + Leech Seed heal on the
            // same tick.
            EventKind::AttackLaunched {
                attacker: treant_melee,
                target: Some(victim1),
            },
            make_launch(
                treant_heal,
                treant_melee,
                ally,
                Some(Inflictor::Ability(leech_seed)),
            ),
            // Live Mars Bulwark redirect: AttackLaunched at victim1, orb aimed at mars, no plain missile.
            EventKind::AttackLaunched {
                attacker: drow_bulwark,
                target: Some(victim1),
            },
            make_launch(
                bulwark_orb,
                drow_bulwark,
                mars,
                Some(Inflictor::Ability(frost_arrows)),
            ),
        ];
        let mut attackers = BTreeSet::new();
        let mut throwers = BTreeSet::new();
        world
            .ingest(
                at,
                Arc::new(view1),
                &events1,
                None,
                Perspectives::ALL,
                |ctx| {
                    let view = ctx.view().expect("view");
                    let digest = Digest::read(&ctx, view, &scene);
                    attackers = digest.attackers.clone();
                    throwers = digest.throwers.clone();
                    // Mirror facts.rs classification into scene.missiles.
                    for (id, source, inf) in [
                        (bounced_glaive, silencer, Some(Inflictor::Ability(glaives))),
                        (plain_arrow, drow_replay, None),
                        (
                            hypo_same_tick,
                            drow_replay,
                            Some(Inflictor::Ability(frost_arrows)),
                        ),
                        (
                            treant_heal,
                            treant_melee,
                            Some(Inflictor::Ability(leech_seed)),
                        ),
                        (
                            bulwark_orb,
                            drow_bulwark,
                            Some(Inflictor::Ability(frost_arrows)),
                        ),
                    ] {
                        let kind = match inf {
                            Some(by) if !launched_as_attack(Some(by), Some(source), &attackers) => {
                                MissileKind::Spell(by)
                            }
                            _ => MissileKind::Attack { buff: None },
                        };
                        scene.missiles.insert(
                            id,
                            Missile {
                                attacker: None,
                                kind,
                            },
                        );
                    }
                },
            )
            .expect("ingest tick 1");

        assert!(!attackers.contains(&drow_replay));
        assert!(!attackers.contains(&treant_melee));
        assert!(attackers.contains(&drow_bulwark));
        assert!(throwers.contains(&silencer));
        assert!(throwers.contains(&drow_replay));
        assert!(!throwers.contains(&treant_melee));
        assert!(throwers.contains(&drow_bulwark));
        assert!(scene.missiles[&bounced_glaive].is_attack());
        assert!(scene.missiles[&plain_arrow].is_attack());
        assert!(!scene.missiles[&hypo_same_tick].is_attack());
        assert!(!scene.missiles[&treant_heal].is_attack());
        assert!(scene.missiles[&bulwark_orb].is_attack());

        let view2 = WorldView {
            tick: Tick::new(2),
            ..WorldView::default()
        };
        let events2 = vec![
            EventKind::ProjectileEnded {
                missile: bounced_glaive,
                team: Team::Radiant,
                at: Vec2::ZERO,
                target: Some(victim1),
                reason: FlightEnd::Impact,
                audience: None,
            },
            EventKind::ProjectileEnded {
                missile: hypo_same_tick,
                team: Team::Radiant,
                at: Vec2::ZERO,
                target: Some(victim2),
                reason: FlightEnd::Impact,
                audience: None,
            },
            EventKind::ProjectileEnded {
                missile: treant_heal,
                team: Team::Radiant,
                at: Vec2::ZERO,
                target: Some(ally),
                reason: FlightEnd::Impact,
                audience: None,
            },
            EventKind::ProjectileEnded {
                missile: bulwark_orb,
                team: Team::Radiant,
                at: Vec2::ZERO,
                target: Some(mars),
                reason: FlightEnd::Impact,
                audience: None,
            },
        ];
        let at2 = Clock::new(Manual { nanos: 34_000_000 })
            .now()
            .expect("instant");
        let mut shot = BTreeSet::new();
        world
            .ingest(
                at2,
                Arc::new(view2),
                &events2,
                None,
                Perspectives::ALL,
                |ctx| {
                    let view = ctx.view().expect("view");
                    let digest = Digest::read(&ctx, view, &scene);
                    shot = digest.shot;
                },
            )
            .expect("ingest tick 2");
        assert!(shot.contains(&victim1));
        assert!(shot.contains(&mars));
        assert!(!shot.contains(&victim2));
        assert!(!shot.contains(&ally));
    }

    #[test]
    fn has_non_attack_missile_matches_only_dual_missile_attack_abilities() {
        let mut matched: Vec<&str> = dotaoss_core::ABILITIES
            .iter()
            .filter(|def| has_non_attack_missile(Inflictor::Ability(def.id)))
            .map(|def| def.key)
            .collect();
        matched.sort_unstable();
        assert_eq!(matched, ["drow_ranger_frost_arrows", "treant_leech_seed"]);
    }
}
