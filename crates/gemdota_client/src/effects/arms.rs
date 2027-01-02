//! What the blows of a unit do besides their damage: the orb a missile carries, the sweep of a
//! blow, the way lightning leaps, and what blows up. A match tells of each blow, and not of these.

use super::{
    acts::{Kind, Known, LEAP_MICROS, Parties, level_of},
    book::{Book, Subject},
    missile::Stance,
};
use dotaoss_core::{Behavior, Strike};
use dotaoss_proto::{
    AbilityId, AbilityView, DamageKind, EffectId, EffectView, EntityId, EventKind, Inflictor,
    ItemId, ItemView, StatusFlags, UnitKind, UnitView, Vec2, WorldView,
};
use gemdota_assets::Trigger;
use gemdota_engine::api::{
    CueSubject, Growth, TickContext, is_attack_ability, orb_launch_attackers,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// More missiles of attacks than are in the air at once.
const MOST_ORBS: usize = 64;

#[derive(Debug, Default)]
pub(super) struct Arms {
    /// The orb each unit had ready on the tick before.
    loaded: BTreeMap<EntityId, Inflictor>,
    /// The abilities with systems for blows that had no cooldown left then.
    ready: BTreeSet<(EntityId, AbilityId)>,
    /// The attacks in the air that carry one, the newest last.
    orbs: VecDeque<Shot>,
    /// Missiles of `Behavior::ATTACK` abilities seen launched without `AttackLaunched` on the
    /// launch tick (such as Hypothermia bursts or Leech Seed heals).
    non_attack: VecDeque<EntityId>,
    /// The orb a unit has just used by hand, and when.
    by_hand: BTreeMap<EntityId, (AbilityId, i64)>,
    /// What each ability or item of a unit struck last.
    leaps: BTreeMap<(EntityId, Inflictor), Victim>,
    /// What stood there on the tick before and can blow up.
    laid: Vec<Laid>,
    /// What each unit wore then that has systems for blows. The last blow of it takes it off.
    worn: BTreeSet<(EntityId, EffectId)>,
}

/// Whom an act struck, where that one stood then, and when.
#[derive(Clone, Copy, Debug)]
struct Victim {
    unit: EntityId,
    stood: Option<Stance>,
    micros: i64,
}

/// An attack in the air: its missile, who let it go and the orb it carries.
#[derive(Clone, Copy, Debug)]
struct Shot {
    missile: EntityId,
    source: EntityId,
    orb: Inflictor,
}

/// A unit that is there to blow up, and whose it is.
#[derive(Clone, Copy, Debug)]
struct Laid {
    unit: EntityId,
    owner: EntityId,
    by: Inflictor,
    at: Vec2,
}

impl Arms {
    /// The orb that an attack carries.
    pub fn orb_of(&self, missile: EntityId) -> Option<Inflictor> {
        self.shot(missile).map(|shot| shot.orb)
    }

    /// Whether `missile` was seen launched for an `ATTACK`-behavior ability without a matching
    /// `AttackLaunched` from its source on the same tick.
    pub fn is_non_attack(&self, missile: EntityId) -> bool {
        self.non_attack.contains(&missile)
    }

    fn shot(&self, missile: EntityId) -> Option<Shot> {
        let mut shots = self.orbs.iter().rev();
        shots.find(|shot| shot.missile == missile).copied()
    }

    pub fn observe_tick(&mut self, ctx: &TickContext<'_>, book: &Book, micros: i64) {
        let Some(view) = ctx.view() else { return };
        let attackers = orb_launch_attackers(ctx);
        for fact in ctx.facts() {
            self.observe(fact.event(), view, &attackers, book, micros);
        }
    }

    fn observe(
        &mut self,
        event: &EventKind,
        view: &WorldView,
        attackers: &BTreeSet<EntityId>,
        book: &Book,
        micros: i64,
    ) {
        let sub = CueSubject::of(event, view);
        let begun = match event {
            EventKind::AbilityCast { .. } => {
                if let (Some(caster), Some(Inflictor::Ability(ability))) = (sub.by, sub.of)
                    && is_orb(ability, book)
                {
                    self.by_hand.insert(caster, (ability, micros));
                }
                sub.by.zip(sub.of)
            }
            EventKind::Proc { .. } if matches!(sub.of, Some(Inflictor::Item(_))) => {
                sub.by.zip(sub.of)
            }
            EventKind::ProjectileLaunched { missile, .. } => {
                if let Some(source) = sub.by {
                    match sub.of {
                        Some(orb) if is_attack_ability(orb) => {
                            if attackers.contains(&source) {
                                self.record_orb(*missile, source, orb);
                            } else {
                                self.record_non_attack(*missile);
                            }
                        }
                        None => self.launch(*missile, source, micros),
                        _ => {}
                    }
                }
                None
            }
            _ => None,
        };
        // It begins anew, at the caster.
        if let Some(begun) = begun {
            self.leaps.remove(&begun);
        }
    }

    fn record_non_attack(&mut self, missile: EntityId) {
        if self.non_attack.len() == MOST_ORBS {
            self.non_attack.pop_front();
        }
        self.non_attack.push_back(missile);
    }

    fn launch(&mut self, missile: EntityId, source: EntityId, micros: i64) {
        let by_hand = self.by_hand.get(&source);
        let by_hand = by_hand.filter(|(_, at)| *at == micros);
        let by_hand = by_hand.map(|(orb, _)| Inflictor::Ability(*orb));
        let Some(orb) = by_hand.or_else(|| self.loaded.get(&source).copied()) else {
            return;
        };
        self.record_orb(missile, source, orb);
    }

    fn record_orb(&mut self, missile: EntityId, source: EntityId, orb: Inflictor) {
        if self.orbs.len() == MOST_ORBS {
            self.orbs.pop_front();
        }
        self.orbs.push_back(Shot {
            missile,
            source,
            orb,
        });
    }

    /// Has the parties know whom the same act of the same unit struck before this one.
    pub fn leap(&mut self, parties: &mut Parties, by: Inflictor, micros: i64) {
        let (Some(caster), Some(unit)) = (parties.caster, parties.target) else {
            return;
        };
        let victim = Victim {
            unit,
            stood: parties.target_stood,
            micros,
        };
        let before = self.leaps.insert((caster, by), victim);
        let before =
            before.filter(|before| micros - before.micros <= LEAP_MICROS && before.unit != unit);
        parties.previous = before.map(|before| before.unit);
        parties.previous_stood = before.and_then(|before| before.stood);
    }

    /// Every blow of a tick that does something of its own, with whom it struck. Those it ended are
    /// only among those who were `known` before.
    pub fn blows(
        &self,
        ctx: &TickContext<'_>,
        view: &WorldView,
        book: &Book,
        known: &BTreeMap<EntityId, Known>,
    ) -> Vec<(Subject, Parties)> {
        let mut blows = self.bursts(ctx, view);
        blows.extend(self.sweeps(ctx, view, book, known));
        blows.extend(self.worn_blows(ctx, view, book));
        blows
    }

    /// The blows of those who wear something that shows with each of them.
    fn worn_blows(
        &self,
        ctx: &TickContext<'_>,
        view: &WorldView,
        book: &Book,
    ) -> Vec<(Subject, Parties)> {
        let mut blows = Vec::new();
        for (unit, target) in struck_by_hand(ctx, view) {
            let wears = unit.effects.iter().map(|worn| worn.id);
            let wore = self.worn.iter().filter(|(id, _)| *id == unit.id);
            let all: BTreeSet<_> = wears.chain(wore.map(|(_, effect)| *effect)).collect();
            let shown = all.into_iter().map(Subject::Effect);
            let shown = shown.filter(|subject| !book.of(Trigger::Blow, *subject).is_empty());
            blows.extend(shown.map(|subject| (subject, struck_parties(view, unit, target, None))));
        }
        blows
    }

    /// The critical strikes of a tick that are of an ability, by whatever of those with systems for
    /// it their striker has learned.
    pub fn crits(
        &self,
        ctx: &TickContext<'_>,
        view: &WorldView,
        book: &Book,
    ) -> Vec<(Subject, Parties)> {
        let of_items: BTreeSet<EntityId> = ctx
            .facts()
            .filter(|fact| matches!(fact.event(), EventKind::Proc { .. }))
            .map(|fact| CueSubject::of(fact.event(), view))
            .filter(|sub| matches!(sub.of, Some(Inflictor::Item(item)) if strikes_critically(item)))
            .filter_map(|sub| sub.by)
            .collect();
        let mut crits = Vec::new();
        for fact in ctx.facts() {
            if !matches!(fact.event(), EventKind::Damaged { critical: true, .. }) {
                continue;
            }
            let sub = CueSubject::of(fact.event(), view);
            let (Some(unit), Some(target), None) =
                (sub.by.and_then(|by| view.unit(by)), sub.on, sub.of)
            else {
                continue;
            };
            if of_items.contains(&unit.id) {
                continue;
            }
            let learned = unit.abilities.iter().filter(|held| held.level != Some(0));
            for held in learned {
                let subject = Subject::Ability(held.id);
                if !book.of(Trigger::Crit, subject).is_empty() {
                    let by = Some(Inflictor::Ability(held.id));
                    crits.push((subject, struck_parties(view, unit, target, by)));
                }
            }
        }
        crits
    }

    /// The orbs that have reached whom they were let go at.
    fn bursts(&self, ctx: &TickContext<'_>, view: &WorldView) -> Vec<(Subject, Parties)> {
        let landed = ctx.facts().filter_map(|fact| {
            let EventKind::ProjectileEnded { missile, .. } = fact.event() else {
                return None;
            };
            let target = CueSubject::of(fact.event(), view).on?;
            let shot = self.shot(*missile)?;
            // It is told of the damage of those that do not miss.
            let is_hit = damaged_subjects(ctx, view)
                .any(|h| h.by == Some(shot.source) && h.on == Some(target) && h.of.is_none());
            let parties = Parties {
                caster: Some(shot.source),
                target: Some(target),
                bearer: Some(target),
                kind: view.unit(target).map(Kind::of),
                foes: true,
                level: level_of(view.unit(shot.source), Some(shot.orb)),
                growth: Growth::of(view, shot.source),
                ..Parties::default()
            };
            is_hit.then_some((Subject::of(shot.orb)?, parties))
        });
        landed.collect()
    }

    /// The blows that sweep.
    fn sweeps(
        &self,
        ctx: &TickContext<'_>,
        view: &WorldView,
        book: &Book,
        known: &BTreeMap<EntityId, Known>,
    ) -> Vec<(Subject, Parties)> {
        let victim = |unit: EntityId| {
            let there = view.unit(unit).map(|unit| (unit.team, unit.kind));
            there.or_else(|| known.get(&unit).map(|known| (known.team, known.kind)))
        };
        let is_shot = |unit: EntityId| {
            ctx.facts().any(|f| {
                matches!(f.event(), EventKind::ProjectileEnded { .. })
                    && CueSubject::of(f.event(), view).on == Some(unit)
            })
        };
        let mut blows = Vec::new();
        for fact in ctx.facts() {
            if !matches!(
                fact.event(),
                EventKind::Damaged {
                    kind: DamageKind::Physical,
                    ..
                }
            ) {
                continue;
            }
            let CueSubject {
                by: Some(source),
                on: Some(target),
                of: None,
                ..
            } = CueSubject::of(fact.event(), view)
            else {
                continue;
            };
            let (Some(unit), Some((team, kind))) = (view.unit(source), victim(target)) else {
                continue;
            };
            if unit.team == team || !is_swept(kind) {
                continue;
            }
            let is_shot = is_shot(target);
            let blows_of = sweeps_of(unit, book).into_iter();
            for by in blows_of.filter(|by| !is_shot || is_of_every_attack(*by)) {
                let mut parties = struck_parties(view, unit, target, Some(by));
                for hit in
                    damaged_subjects(ctx, view).filter(|h| h.by == Some(source) && h.of == Some(by))
                {
                    if let Some(struck) = hit.on {
                        parties.struck.add(struck);
                    }
                }
                if let Some(subject) = Subject::of(by)
                    && self.goes_off(unit, by)
                {
                    blows.push((subject, parties));
                }
            }
        }
        blows
    }

    /// What went off on a tick, and where: it is gone without a death, and its ability struck.
    pub fn blasts(&self, ctx: &TickContext<'_>, view: &WorldView) -> Vec<(Subject, Vec2, Parties)> {
        let is_dead = |unit: EntityId| {
            ctx.facts().any(|f| {
                matches!(f.event(), EventKind::Died { .. })
                    && CueSubject::of(f.event(), view).on == Some(unit)
            })
        };
        let struck = |laid: &Laid| {
            damaged_subjects(ctx, view).any(|h| h.by == Some(laid.owner) && h.of == Some(laid.by))
        };
        let gone = self
            .laid
            .iter()
            .filter(|laid| view.unit(laid.unit).is_none());
        let blown = gone.filter(|laid| struck(laid) && !is_dead(laid.unit));
        let told = blown.filter_map(|laid| {
            let parties = Parties {
                caster: Some(laid.owner),
                level: level_of(view.unit(laid.owner), Some(laid.by)),
                growth: Growth::of(view, laid.owner),
                ..Parties::default()
            };
            Some((Subject::of(laid.by)?, laid.at, parties))
        });
        told.collect()
    }

    /// Whether an attack that has to cool down after it went off with this blow.
    fn goes_off(&self, unit: &UnitView, by: Inflictor) -> bool {
        let Inflictor::Ability(ability) = by else {
            return true;
        };
        let mut held = unit.abilities.iter();
        let held = held.find(|held| held.id == ability);
        // Who has it from somebody else has no such ability.
        held.is_none_or(|held| {
            let went_off = || {
                held.own
                    .and_then(|own| own.cooldown)
                    .is_some_and(|cd| cd.left.count() > 0)
                    && self.ready.contains(&(unit.id, ability))
            };
            !cools_down(ability) || went_off()
        })
    }

    /// Keeps what the units of a tick have ready for the next one, and forgets what is over.
    pub fn ready(&mut self, view: &WorldView, book: &Book, micros: i64) {
        self.by_hand.retain(|_, (_, at)| *at == micros);
        self.leaps
            .retain(|_, struck| micros - struck.micros <= LEAP_MICROS);
        self.loaded.clear();
        self.ready.clear();
        self.laid.clear();
        self.worn.clear();
        for unit in &view.units {
            let worn = unit.effects.iter().map(|worn| worn.id);
            let shown =
                worn.filter(|worn| !book.of(Trigger::Blow, Subject::Effect(*worn)).is_empty());
            self.worn.extend(shown.map(|worn| (unit.id, worn)));
            self.laid.extend(laid_by(unit, book));
            let is_silenced = unit.statuses.bits & StatusFlags::SILENCED != 0;
            let held = unit.abilities.iter();
            for held in held.filter(|held| is_ready(held)) {
                if !book.of(Trigger::Blow, Subject::Ability(held.id)).is_empty() {
                    self.ready.insert((unit.id, held.id));
                }
                if held.on
                    && !is_silenced
                    && !unit.is_illusion
                    && can_pay(unit, held)
                    && is_orb(held.id, book)
                {
                    let orb = Inflictor::Ability(held.id);
                    self.loaded.entry(unit.id).or_insert(orb);
                }
            }
            // What is only carried shows on the attacks that carry nothing else.
            let pockets = in_pockets(unit).filter(|held| {
                held.own
                    .and_then(|own| own.cooldown)
                    .is_none_or(|cd| cd.left.count() == 0)
            });
            let mut pockets = pockets.map(|held| Inflictor::Item(held.id));
            let orb = pockets.find(|by| has_missile(*by, book));
            if let Some(orb) = orb {
                self.loaded.entry(unit.id).or_insert(orb);
            }
        }
    }
}

/// Whom each unit struck with an attack of its own on a tick.
fn struck_by_hand<'a>(
    ctx: &'a TickContext<'a>,
    view: &'a WorldView,
) -> impl Iterator<Item = (&'a UnitView, EntityId)> + 'a {
    let blows = damaged_subjects(ctx, view).filter(|sub| sub.of.is_none());
    blows.filter_map(|sub| Some((view.unit(sub.by?)?, sub.on?)))
}

/// Who and what a blow is about.
fn struck_parties(
    view: &WorldView,
    unit: &UnitView,
    target: EntityId,
    by: Option<Inflictor>,
) -> Parties {
    Parties {
        caster: Some(unit.id),
        target: Some(target),
        bearer: Some(target),
        kind: view.unit(target).map(Kind::of),
        foes: true,
        level: level_of(Some(unit), by),
        growth: Growth::of(view, unit.id),
        ..Parties::default()
    }
}

/// Whether what an item adds to attacks is a chance of a critical strike.
fn strikes_critically(item: ItemId) -> bool {
    adds(item, |strike| matches!(strike, Strike::Crit { .. }))
}

/// Whether something goes with the attacks from afar as well, as nothing does that sweeps.
fn is_of_every_attack(by: Inflictor) -> bool {
    matches!(by, Inflictor::Item(item) if !adds(item, |strike| matches!(strike, Strike::Cleave { .. })))
}

fn adds(item: ItemId, is_one: impl Fn(&Strike) -> bool) -> bool {
    let def = dotaoss_core::item_def(item);
    let mut strikes = def.into_iter().flat_map(|def| def.carried.strikes.iter());
    strikes.any(is_one)
}

fn damaged_subjects<'a>(
    ctx: &'a TickContext<'a>,
    view: &'a WorldView,
) -> impl Iterator<Item = CueSubject> + 'a {
    ctx.facts()
        .filter(|fact| matches!(fact.event(), EventKind::Damaged { .. }))
        .map(|fact| CueSubject::of(fact.event(), view))
}

/// Whether a unit has learned an ability and does not have to wait for it.
pub(super) fn is_ready(held: &AbilityView) -> bool {
    held.level != Some(0)
        && held
            .own
            .and_then(|own| own.cooldown)
            .is_none_or(|cd| cd.left.count() == 0)
}

/// An ability that rides on attacks.
fn is_attack(ability: AbilityId) -> bool {
    let def = dotaoss_core::ability_def(ability);
    def.is_some_and(|def| {
        def.behavior.has(Behavior::ATTACK) && def.behavior.has(Behavior::AUTOCAST)
    })
}

/// One of those that has a missile of its own.
fn is_orb(ability: AbilityId, book: &Book) -> bool {
    is_attack(ability) && has_missile(Inflictor::Ability(ability), book)
}

pub(super) fn has_missile(by: Inflictor, book: &Book) -> bool {
    Subject::of(by).is_some_and(|subject| !book.of(Trigger::Orb, subject).is_empty())
}

fn laid_by(unit: &UnitView, book: &Book) -> Option<Laid> {
    unit.effects.iter().find_map(|worn| {
        let (owner, by) = (worn.caster?, worn.inflictor?);
        let is_own = unit.summoned_by == Some(by);
        let blows_up = !book.of(Trigger::Blast, Subject::of(by)?).is_empty();
        (is_own && blows_up).then_some(Laid {
            unit: unit.id,
            owner,
            by,
            at: unit.pos,
        })
    })
}

fn can_pay(unit: &UnitView, held: &AbilityView) -> bool {
    held.own.is_none_or(|own| own.mana_cost <= unit.mana)
}

fn cools_down(ability: AbilityId) -> bool {
    let data = ability.key().and_then(dotaoss_core::ability_data);
    let takes_time = |data: &dotaoss_core::AbilityData| data.cooldown.iter().any(|ms| ms.0 > 0);
    is_attack(ability) && data.is_some_and(takes_time)
}

/// Whether a blow at it reaches those around it as well.
fn is_swept(kind: UnitKind) -> bool {
    !dotaoss_core::kind_def(kind).structure && !matches!(kind, UnitKind::Ward | UnitKind::Courier)
}

/// The items that a unit has at hand.
fn in_pockets(unit: &UnitView) -> impl Iterator<Item = &ItemView> {
    let pockets = dotaoss_proto::limits::INVENTORY_SLOTS;
    unit.items.iter().take(pockets).flatten()
}

/// Those of them that are not turned off.
pub(super) fn at_hand(unit: &UnitView) -> impl Iterator<Item = &ItemView> {
    in_pockets(unit).filter(|held| held.on != Some(false))
}

pub(super) fn has_at_hand(unit: &UnitView, item: ItemId) -> bool {
    at_hand(unit).any(|held| held.id == item)
}

/// Everything a unit has that does something with each of its blows: what it has learned, what it
/// carries, and the boons that others have put on it. What is a harm to it does nothing with them.
fn sweeps_of(unit: &UnitView, book: &Book) -> BTreeSet<Inflictor> {
    let learned = unit.abilities.iter().filter(|held| held.level != Some(0));
    let learned = learned.map(|held| Inflictor::Ability(held.id));
    let is_boon =
        |worn: &&EffectView| dotaoss_core::effect_def(worn.id).is_some_and(|def| !def.harmful);
    let worn = unit
        .effects
        .iter()
        .filter(is_boon)
        .filter_map(|worn| worn.inflictor);
    let carried = in_pockets(unit).map(|held| Inflictor::Item(held.id));
    let all = learned.chain(carried).chain(worn);
    all.filter(|by| {
        let subject = Subject::of(*by);
        subject.is_some_and(|subject| !book.of(Trigger::Blow, subject).is_empty())
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::{Angle, Fixed, Team};

    #[test]
    fn orb_missile_requires_same_tick_attack_launched_and_tracks_non_attack_launches() {
        let book = Book::default();
        let mut arms = Arms::default();
        let liquid_fire = AbilityId::from_key("jakiro_liquid_fire").expect("liquid fire");
        let frost_arrows = AbilityId::from_key("drow_ranger_frost_arrows").expect("frost arrows");
        let leech_seed = AbilityId::from_key("treant_leech_seed").expect("leech seed");
        let storm_bolt = AbilityId::from_key("sven_storm_bolt").expect("storm bolt");
        let shooter = EntityId::new(10, 0);
        let caster = EntityId::new(12, 0);
        let orb_missile = EntityId::new(40, 0);
        let spell_missile = EntityId::new(41, 0);
        let hypo_missile = EntityId::new(42, 0);
        let leech_missile = EntityId::new(43, 0);

        let mut attackers = BTreeSet::new();
        attackers.insert(shooter);

        for (missile, source, ability) in [
            (orb_missile, shooter, liquid_fire),
            (spell_missile, shooter, storm_bolt),
            (hypo_missile, caster, frost_arrows),
            (leech_missile, caster, leech_seed),
        ] {
            arms.observe(
                &EventKind::ProjectileLaunched {
                    missile,
                    team: Team::Radiant,
                    source: Some(Box::new(source)),
                    target: Some(Box::new(EntityId::new(11, 0))),
                    inflictor: Some(Inflictor::Ability(ability)),
                    from: Vec2::ZERO,
                    facing: Angle { brads: 0 },
                    speed: Fixed::from_int(1100),
                    audience: None,
                },
                &WorldView::default(),
                &attackers,
                &book,
                100_000,
            );
        }

        assert_eq!(
            arms.orb_of(orb_missile),
            Some(Inflictor::Ability(liquid_fire))
        );
        assert!(!arms.is_non_attack(orb_missile));
        assert_eq!(arms.orb_of(spell_missile), None);
        assert!(!arms.is_non_attack(spell_missile));
        assert_eq!(arms.orb_of(hypo_missile), None);
        assert!(arms.is_non_attack(hypo_missile));
        assert_eq!(arms.orb_of(leech_missile), None);
        assert!(arms.is_non_attack(leech_missile));
    }
}
