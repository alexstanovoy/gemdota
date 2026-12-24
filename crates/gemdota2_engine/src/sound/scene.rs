//! What earlier ticks disclosed and later facts refer to. A unit that fell or walked into fog
//! keeps its last seen template, never a position it moved to unseen.
use crate::api::TickContext;
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};
use dotaoss_proto::{
    AbilityId, ActionPhaseView, EntityId, EventKind, GoldAward, GoldAwardKind, HeroId, Inflictor,
    ItemId, PlayerView, SlotId, Team, UnitActionPhase, UnitKind, UnitView, Vec2, WorldView,
};
use gemdota2_audio as audio;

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
    pub action: Option<ActionPhaseView>,
    pub lit: Option<Team>,
    /// Whether the last tick still showed it. What is kept from before that tells who it was, and
    /// nothing of what it does now.
    visible: bool,
}

impl Seen {
    fn of(unit: &UnitView) -> Self {
        Self {
            name: name(unit),
            kind: unit.kind,
            team: unit.team,
            hero: unit.hero,
            illusion: unit.is_illusion,
            owner: unit.owner,
            at: unit.pos,
            health: (unit.hp, unit.max_hp),
            action: unit.action_phase,
            lit: unit.lit_for,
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

/// Who let a missile go, told once at its launch.
#[derive(Clone, Copy)]
pub(super) struct Missile {
    pub attacker: Option<&'static str>,
    pub inflictor: Option<Inflictor>,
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
    /// By its spell, its side and its center, which never moves, and by how many of the same lie
    /// there before it. The number that a view gives a zone tells only its place in that view.
    Zone(AbilityId, Team, [i32; 2], u32),
    Flight(EntityId),
    Depart(SlotId),
    Arrive(SlotId),
}

/// What the public board says of a seat.
#[derive(Clone, Copy)]
struct Standing {
    kills: u16,
    deaths: u16,
    fallen: bool,
}

#[derive(Default)]
pub(super) struct Scene {
    units: BTreeMap<EntityId, Seen>,
    /// Whose hero each body is. A side is told an enemy's only while it sees it alive.
    seats: BTreeMap<EntityId, (SlotId, Team)>,
    /// The board as the last tick showed it, once one has.
    board: BTreeMap<SlotId, Standing>,
    pub missiles: BTreeMap<EntityId, Missile>,
    pub loops: BTreeMap<Loop, audio::Key>,
    /// Lasting sounds started in this epoch. Each needs an occurrence of its own.
    pub started: u64,
    pub night: Option<bool>,
    pub glyphs: BTreeSet<Team>,
    pub scans: BTreeMap<Team, usize>,
    /// Last game tick each building of a side was hit on.
    pub sieges: BTreeMap<EntityId, i64>,
    pub game_tick: Option<i64>,
    /// What lies on the ground, once the first tick has shown it.
    pub loot: Option<BTreeMap<EntityId, (ItemId, Vec2)>>,
    /// How many of each item the own seat holds anywhere.
    pub bag: BTreeMap<ItemId, u32>,
    /// Which sounds a table started for a unit, and on which game tick.
    pub claims: BTreeMap<(EntityId, audio::EventId), i64>,
}

impl Scene {
    pub fn seen(&self, view: &WorldView, id: EntityId) -> Option<Seen> {
        view.unit(id)
            .map(Seen::of)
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
        let shown = view.players.iter().find(|p| p.unit == Some(id));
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
    pub fn entered(&self, unit: &UnitView, phase: UnitActionPhase) -> bool {
        let Some(now) = unit.action_phase.filter(|p| p.phase == phase) else {
            return false;
        };
        match self.before(unit.id).map(|seen| seen.action) {
            Some(Some(then)) => then.phase != phase || now.elapsed < then.elapsed,
            Some(None) => true,
            None => now.elapsed.count() <= dotaoss_core::BEATS_PER_TICK,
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
        let shown = view.units.iter().map(|unit| (unit.id, Seen::of(unit)));
        self.units.extend(shown);
        let bodies = view.players.iter();
        self.seats
            .extend(bodies.filter_map(|p| Some((p.unit?, (p.slot, p.team)))));
        let standing = |p: &PlayerView| Standing {
            kills: p.kills,
            deaths: p.deaths,
            fallen: !p.respawn_left.is_zero(),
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
    /// The ability or item that dealt the last blow to each unit that was hurt, none for an attack.
    pub blows: BTreeMap<EntityId, Option<Inflictor>>,
    /// The seats that lost their hero, by its body.
    pub heroes: BTreeMap<EntityId, (SlotId, Team)>,
    pub denied: BTreeSet<EntityId>,
    pub evaded: BTreeSet<(EntityId, EntityId)>,
    /// Attackers whose blow is a missile.
    pub throwers: BTreeSet<EntityId>,
    pub launched: BTreeSet<Inflictor>,
    /// Units an attack missile reached.
    pub shot: BTreeSet<EntityId>,
    pub bought: BTreeSet<ItemId>,
    /// Public loot and who picked it up.
    pub taken: BTreeMap<ItemId, SlotId>,
    /// Seats that paid for their return.
    pub returned: BTreeSet<SlotId>,
    /// Blows an item made critical, by carrier and target.
    pub honed: BTreeSet<(EntityId, EntityId)>,
}

impl Digest {
    pub fn read(context: &TickContext<'_>, view: &WorldView, scene: &Scene) -> Self {
        let mut out = Self::default();
        let mut falls = Vec::new();
        for fact in context.facts() {
            match fact.event() {
                EventKind::UnitDeathPose { unit, at, .. } => {
                    out.poses.insert(*unit, *at);
                }
                EventKind::Died {
                    unit,
                    denied,
                    credited_hero,
                    ..
                } => {
                    out.fallen.insert(*unit);
                    out.denied.extend(denied.then_some(*unit));
                    falls.push((*unit, credited_hero.is_some()));
                }
                EventKind::Damaged {
                    target, inflictor, ..
                } => {
                    out.blows.insert(*target, *inflictor);
                }
                EventKind::Missed {
                    source: Some(source),
                    target,
                } => {
                    out.evaded.insert((*source, *target));
                }
                EventKind::ProjectileLaunched {
                    source, inflictor, ..
                } => match inflictor {
                    Some(inflictor) => {
                        out.launched.insert(*inflictor);
                    }
                    None => out.throwers.extend(source.as_deref()),
                },
                EventKind::ProjectileEnded {
                    missile,
                    target: Some(target),
                    ..
                } if scene
                    .missiles
                    .get(missile)
                    .is_some_and(|m| m.inflictor.is_none()) =>
                {
                    out.shot.insert(*target);
                }
                EventKind::ItemBought { item, .. } => {
                    out.bought.insert(*item);
                }
                EventKind::ItemTaken { item, by, .. } => {
                    out.taken.insert(*item, *by);
                }
                EventKind::BoughtBack { slot } => {
                    out.returned.insert(*slot);
                }
                EventKind::ItemProc {
                    item,
                    carrier: Some(carrier),
                    target: Some(target),
                } if critical(*item) => {
                    out.honed.insert((*carrier, *target));
                }
                _ => {}
            }
        }
        out.heroes = scene.casualties(view, &falls);
        out
    }
}

/// Whether a fall paid for its last hit. A breakdown names that among its parts.
pub(super) fn rewarded(awards: Option<&[GoldAward]>, bounty: Option<u16>) -> bool {
    let Some(awards) = awards else {
        return bounty.is_some_and(|gold| gold > 0);
    };
    let mut paid = awards.iter().filter(|award| award.gross > 0);
    paid.any(|award| award.kind == GoldAwardKind::KillBounty)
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
