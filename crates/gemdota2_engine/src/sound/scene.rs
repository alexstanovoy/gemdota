//! What earlier ticks disclosed and later facts refer to. A unit that fell or walked into fog
//! keeps its last seen template, never a position it moved to unseen.
use alloc::collections::{BTreeMap, BTreeSet};
use dotaoss_proto::{
    ActionPhaseView, EntityId, EventKind, GoldAward, GoldAwardKind, Inflictor, ItemId, SlotId,
    Team, UnitActionPhase, UnitKind, UnitView, Vec2, WorldView,
};
use gemdota2_audio as audio;

/// One unit as the viewer last saw it.
#[derive(Clone, Copy)]
pub(super) struct Seen {
    pub name: Option<&'static str>,
    pub kind: UnitKind,
    pub team: Team,
    pub hero: bool,
    pub illusion: bool,
    pub owner: Option<SlotId>,
    pub at: Vec2,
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
            hero: unit.hero.is_some(),
            illusion: unit.is_illusion,
            owner: unit.owner,
            at: unit.pos,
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
    Channel(EntityId),
    Effect(EntityId, ItemId),
    Curse(EntityId, dotaoss_proto::AbilityId),
    Zone(u32),
    Depart(SlotId),
    Arrive(SlotId),
}

#[derive(Default)]
pub(super) struct Scene {
    units: BTreeMap<EntityId, Seen>,
    /// Whose hero each body is. A side is told an enemy's only while it sees it alive.
    seats: BTreeMap<EntityId, (SlotId, Team)>,
    /// Kills on the public board, once the first tick has shown it.
    board: BTreeMap<SlotId, u32>,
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

    /// The template of a unit the viewer has seen at some time.
    pub fn name_of(&self, id: EntityId) -> Option<&'static str> {
        self.units.get(&id)?.name
    }

    /// The seat a hero's body belongs to, even once it has fallen.
    pub fn seat_of(&self, view: &WorldView, id: EntityId) -> Option<(SlotId, Team)> {
        let shown = view.players.iter().find(|p| p.unit == Some(id));
        shown
            .map(|p| (p.slot, p.team))
            .or_else(|| self.seats.get(&id).copied())
    }

    /// The one seat whose kills rose this tick, which names a killer nobody saw.
    pub fn scorer(&self, view: &WorldView) -> Option<(SlotId, Team)> {
        let before = |slot| self.board.get(&slot).copied();
        let mut risen = view
            .players
            .iter()
            .filter(|p| before(p.slot).is_some_and(|kills| kills < u32::from(p.kills)));
        let scorer = risen.next()?;
        let alone = risen.next().is_none();
        alone.then_some((scorer.slot, scorer.team))
    }

    /// Whether nobody had killed before this tick, whose own kills the board counts already.
    pub fn bloodless(&self, view: &WorldView) -> bool {
        if self.board.is_empty() {
            let kills: u32 = view.players.iter().map(|p| u32::from(p.kills)).sum();
            return kills <= 1;
        }
        self.board.values().all(|&kills| kills == 0)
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
            seen.building() || seen.hero
        });
        let shown = view.units.iter().map(|unit| (unit.id, Seen::of(unit)));
        self.units.extend(shown);
        let bodies = view.players.iter();
        self.seats
            .extend(bodies.filter_map(|p| Some((p.unit?, (p.slot, p.team)))));
        let board = view.players.iter().map(|p| (p.slot, u32::from(p.kills)));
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
    pub fn read<'a>(events: impl Iterator<Item = &'a EventKind>, scene: &Scene) -> Self {
        let mut out = Self::default();
        for event in events {
            match event {
                EventKind::UnitDeathPose { unit, at, .. } => {
                    out.poses.insert(*unit, *at);
                }
                EventKind::Died { unit, denied, .. } => {
                    out.fallen.insert(*unit);
                    out.denied.extend(denied.then_some(*unit));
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

/// Whether carrying the item gives a chance of a critical strike.
fn critical(item: ItemId) -> bool {
    let strikes = dotaoss_core::item_def(item).map(|def| def.carried.strikes);
    let crit = |strike: &dotaoss_core::Strike| matches!(strike, dotaoss_core::Strike::Crit { .. });
    strikes.is_some_and(|strikes| strikes.iter().any(crit))
}
