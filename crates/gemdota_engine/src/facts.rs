//! Exhaustive extraction of who, what, where, and at what rank a match [`EventKind`] is about.
//!
//! Audio, effects, speech, sights, and combat listeners all share this mapping so adding a new
//! [`EventKind`] fails to compile here until its subject is defined once.

use alloc::boxed::Box;
use dotaoss_proto::{AbilityId, EntityId, EventKind, GoldWhy, Inflictor, Payment, Vec2, WorldView};

/// The subject of a match event: what acted (`of`), who acted (`by`), whom it affected (`on`),
/// where on the ground (`at`), and at what rank (`level`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CueSubject {
    pub of: Option<Inflictor>,
    pub by: Option<EntityId>,
    pub on: Option<EntityId>,
    pub at: Option<Vec2>,
    pub level: Option<u8>,
}

impl CueSubject {
    const fn new(
        of: Option<Inflictor>,
        by: Option<EntityId>,
        on: Option<EntityId>,
        at: Option<Vec2>,
        level: Option<u8>,
    ) -> Self {
        Self {
            of,
            by,
            on,
            at,
            level,
        }
    }

    /// Extracts the canonical subject of `event` against `view`.
    ///
    /// Exhaustive across every [`EventKind`] variant without a wildcard fallback.
    #[must_use]
    pub fn of(event: &EventKind, view: &WorldView) -> Self {
        use EventKind as E;
        let who = |slot| {
            view.player(slot)?
                .unit
                .or_else(|| crate::world::only_body(view, slot).map(|unit| unit.id))
        };
        let plain = |of, by, on, at| Self::new(of, by, on, at, None);
        let item = |id| Some(Inflictor::Item(id));
        match event {
            E::AbilityCast {
                caster: c,
                ability: a,
                point: p,
                target: t,
                level: l,
                ..
            } => cast(view, *c, *a, *p, deref(t), *l),
            E::Damaged {
                source: s,
                target: t,
                inflictor: i,
                ..
            }
            | E::Healed {
                source: s,
                target: t,
                inflictor: i,
                ..
            } => leveled(view, *i, *s, Some(*t), None),
            E::Missed {
                source: by,
                target: on,
            }
            | E::Captured { unit: on, by, .. }
            | E::ShrineActivated { unit: on, by, .. }
            | E::LotusPlucked {
                pool: on, unit: by, ..
            }
            | E::GateWarped {
                to: on, unit: by, ..
            } => plain(None, *by, Some(*on), None),
            E::Died {
                unit: u,
                killer: k,
                pose,
                ..
            } => plain(None, *k, Some(*u), pose.map(|p| p.at)),
            E::LevelUp { unit: u, level: l } => Self::new(None, Some(*u), Some(*u), None, Some(*l)),
            E::ItemBought { slot: s, item: i } | E::ItemTaken { by: s, item: i, .. } => {
                plain(item(*i), who(*s), None, None)
            }
            E::StructureDestroyed { unit: u, .. } => plain(None, None, Some(*u), None),
            E::Teleported { slot: s, .. } | E::BoughtBack { slot: s } => {
                plain(None, who(*s), None, None)
            }
            E::Landed {
                inflictor: i,
                caster: c,
                at,
                missile: m,
            } => leveled(view, Some(*i), *c, caught(view, *m), Some(*at)),
            E::TreeFelled { at, by } => plain(None, *by, None, Some(*at)),
            E::TreeGrew { at } => plain(None, None, None, Some(*at)),
            E::ItemUsed {
                caster: c,
                item: i,
                at,
                target: t,
            } => plain(item(*i), *c, *t, *at),
            E::RuneActivated { unit: u, .. } | E::RuneBottled { unit: u, .. } => {
                plain(None, Some(*u), None, None)
            }
            E::RuneDenied { unit: u, at, .. } => plain(None, Some(*u), None, Some(*at)),
            E::BossFell { killer: k, .. } => plain(None, *k, None, None),
            E::ItemDestroyed { item: i, by: s, .. } => plain(item(*i), s.and_then(who), None, None),
            E::ItemPlaced { item: i, at, .. } => plain(item(*i), None, None, Some(*at)),
            E::BossRoared { .. } | E::MegaCreeps { .. } => Self::default(),
            E::AttackLaunched {
                attacker: a,
                target: t,
            } => plain(None, Some(*a), *t, None),
            E::PositionDiscontinuity {
                entity: e,
                from,
                to,
                inflictor: i,
                ..
            } => plain(*i, None, Some(*e), to.or(*from)),
            E::ProjectileLaunched {
                source: s,
                target: t,
                inflictor: i,
                from,
                ..
            } => leveled(view, *i, deref(s), deref(t), Some(*from)),
            E::ProjectileEnded { at, target: t, .. } => plain(None, None, *t, Some(*at)),
            E::UnitSpawned {
                unit: u,
                source: s,
                inflictor: i,
                at,
                ..
            } => leveled(view, *i, deref(s), Some(*u), Some(*at)),
            E::UnitRespawned { unit: u, at, .. } => plain(None, None, Some(*u), Some(*at)),
            E::Paid {
                to,
                payment: p,
                from,
                ..
            } => plain(paid(*p), who(*to), *from, None),
            E::Proc {
                inflictor: i,
                carrier: c,
                target: t,
            } => leveled(view, Some(*i), *c, *t, None),
        }
    }
}

fn deref(id: &Option<Box<EntityId>>) -> Option<EntityId> {
    id.as_deref().copied()
}

fn cast(
    view: &WorldView,
    caster: EntityId,
    ability: AbilityId,
    point: Option<Vec2>,
    target: Option<EntityId>,
    level: Option<u8>,
) -> CueSubject {
    let of = Some(Inflictor::Ability(ability));
    let level = level.or_else(|| ability_level(view, Some(caster), of));
    CueSubject::new(of, Some(caster), target, point, level)
}

fn leveled(
    view: &WorldView,
    of: Option<Inflictor>,
    by: Option<EntityId>,
    on: Option<EntityId>,
    at: Option<Vec2>,
) -> CueSubject {
    CueSubject::new(of, by, on, at, ability_level(view, by, of))
}

fn caught(view: &WorldView, missile: Option<EntityId>) -> Option<EntityId> {
    let missile = missile?;
    view.tethers
        .iter()
        .find(|tether| tether.id == missile)
        .and_then(|tether| tether.head?.caught)
}

fn ability_level(view: &WorldView, caster: Option<EntityId>, of: Option<Inflictor>) -> Option<u8> {
    let Inflictor::Ability(ability) = of? else {
        return None;
    };
    view.unit(caster?)?
        .abilities
        .iter()
        .find(|held| held.id == ability)?
        .level
}

fn paid(payment: Payment) -> Option<Inflictor> {
    match payment {
        Payment::Gold { why, .. } => match why {
            GoldWhy::Ability(id) => Some(Inflictor::Ability(id)),
            GoldWhy::Item(id) => Some(Inflictor::Item(id)),
            GoldWhy::KillBounty
            | GoldWhy::FlagbearerBonus
            | GoldWhy::Assist
            | GoldWhy::Team
            | GoldWhy::Boss
            | GoldWhy::Rune => None,
        },
        Payment::Madstone { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{collections::BTreeSet, vec, vec::Vec};
    use dotaoss_proto::{
        AbilityView, Aim, Angle, DamageKind, DeathPose, Fixed, FlightEnd, HeroId, ItemId,
        LotusTier, ObjectiveKind, PlayerView, RelocationCause, RuneKind, SlotId, Team, TetherHead,
        TetherView, UnitKind, UnitUpgrades, UnitView,
    };

    fn test_unit(id: EntityId, ability: AbilityId, level: u8) -> UnitView {
        UnitView {
            id,
            kind: UnitKind::Hero,
            team: Team::Radiant,
            pos: Vec2::ZERO,
            facing: Angle::default(),
            hp: 1000,
            max_hp: 1000,
            mana: 500,
            max_mana: 500,
            move_speed: Fixed::from_int(300),
            attack_damage: 50,
            attack_range: Fixed::from_int(150),
            attack_time: dotaoss_proto::GameSpan::from_millis(1700),
            attack_point: dotaoss_proto::GameSpan::from_millis(300),
            attack_speed: Fixed::from_int(100),
            armor: Fixed::ZERO,
            magic_resist: Fixed::ZERO,
            collision: Fixed::from_int(24),
            bound: Fixed::from_int(24),
            statuses: dotaoss_proto::StatusFlags::default(),
            attributes: dotaoss_proto::Attributes::default(),
            primary: None,
            hero: Some(HeroId(0)),
            owner: None,
            level: 1,
            abilities: vec![AbilityView {
                id: ability,
                level: Some(level),
                max_level: 4,
                aim: Aim::Point,
                passive: false,
                on: false,
                own: None,
            }],
            items: Vec::new(),
            effects: Vec::new(),
            attack_damage_min: 50,
            attack_damage_max: 50,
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
            neutral: None,
            is_illusion: false,
            barriers: Vec::new(),
            activity: dotaoss_proto::ActivityView::default(),
            summoned_by: None,
            template: None,
            objective_ready: None,
            action: None,
            host: None,
            look: 0,
            upgrades: UnitUpgrades::default(),
            own: None,
        }
    }

    struct Fixture {
        view: WorldView,
        caster: EntityId,
        victim: EntityId,
        missile: EntityId,
        prop: EntityId,
        slot: SlotId,
        ability: AbilityId,
        item: ItemId,
        spot: Vec2,
        spot2: Vec2,
    }

    fn fixture() -> Fixture {
        let caster = EntityId::new(10, 1);
        let victim = EntityId::new(11, 1);
        let missile = EntityId::new(12, 1);
        let prop = EntityId::new(13, 1);
        let slot = SlotId::new(0).expect("slot 0");
        let ability = AbilityId(1);
        let item = ItemId(2);
        let view = WorldView {
            units: vec![test_unit(caster, ability, 3)],
            players: vec![PlayerView {
                slot,
                team: Team::Radiant,
                hero: HeroId(0),
                unit: Some(caster),
                level: 1,
                kills: 0,
                deaths: 0,
                assists: 0,
                respawn_left: dotaoss_proto::Ticks::ZERO,
                seen_at: None,
                bought_back_at: None,
                abandoned: false,
                connected: true,
                own: None,
            }],
            tethers: vec![TetherView {
                id: missile,
                viewer: Team::Radiant,
                source: Some(caster),
                inflictor: Inflictor::Ability(ability),
                spans: vec![],
                head: Some(TetherHead {
                    cast_direction: Angle::default(),
                    speed: Fixed::from_int(1450),
                    caught: Some(victim),
                    returning: true,
                    origin: None,
                }),
            }],
            ..WorldView::default()
        };
        Fixture {
            view,
            caster,
            victim,
            missile,
            prop,
            slot,
            ability,
            item,
            spot: Vec2::from_ints(120, 340),
            spot2: Vec2::from_ints(560, 780),
        }
    }

    /// Total number of `EventKind` variants mapped by [`variant_index`]; update alongside the
    /// match whenever a variant is added so the coverage test requires a matching case.
    const EVENT_KIND_COUNT: usize = 35;

    /// Exhaustive discriminant helper: adding a new `EventKind` fails to compile here until it
    /// receives an index, [`EVENT_KIND_COUNT`] is bumped, and a matching case is added to the test.
    fn variant_index(event: &EventKind) -> usize {
        use EventKind as E;
        match event {
            E::AbilityCast { .. } => 0,
            E::Damaged { .. } => 1,
            E::Healed { .. } => 2,
            E::Missed { .. } => 3,
            E::Died { .. } => 4,
            E::LevelUp { .. } => 5,
            E::ItemBought { .. } => 6,
            E::ItemTaken { .. } => 7,
            E::StructureDestroyed { .. } => 8,
            E::Teleported { .. } => 9,
            E::BoughtBack { .. } => 10,
            E::Landed { .. } => 11,
            E::Captured { .. } => 12,
            E::ShrineActivated { .. } => 13,
            E::TreeFelled { .. } => 14,
            E::TreeGrew { .. } => 15,
            E::ItemUsed { .. } => 16,
            E::RuneActivated { .. } => 17,
            E::RuneBottled { .. } => 18,
            E::RuneDenied { .. } => 19,
            E::LotusPlucked { .. } => 20,
            E::GateWarped { .. } => 21,
            E::BossFell { .. } => 22,
            E::ItemDestroyed { .. } => 23,
            E::ItemPlaced { .. } => 24,
            E::BossRoared { .. } => 25,
            E::MegaCreeps { .. } => 26,
            E::AttackLaunched { .. } => 27,
            E::PositionDiscontinuity { .. } => 28,
            E::ProjectileLaunched { .. } => 29,
            E::ProjectileEnded { .. } => 30,
            E::UnitSpawned { .. } => 31,
            E::UnitRespawned { .. } => 32,
            E::Paid { .. } => 33,
            E::Proc { .. } => 34,
        }
    }

    fn combat_cases(f: &Fixture) -> Vec<(EventKind, CueSubject)> {
        let ab = Some(Inflictor::Ability(f.ability));
        let it = Some(Inflictor::Item(f.item));
        vec![
            (
                EventKind::AbilityCast {
                    caster: f.caster,
                    ability: f.ability,
                    point: Some(f.spot),
                    aim_end: None,
                    target: Some(Box::new(f.victim)),
                    facing: None,
                    level: None,
                    audience: None,
                },
                CueSubject::new(ab, Some(f.caster), Some(f.victim), Some(f.spot), Some(3)),
            ),
            (
                EventKind::Damaged {
                    source: Some(f.caster),
                    target: f.victim,
                    amount: 50,
                    kind: DamageKind::Magical,
                    inflictor: ab,
                    removal: false,
                    critical: false,
                },
                CueSubject::new(ab, Some(f.caster), Some(f.victim), None, Some(3)),
            ),
            (
                EventKind::Healed {
                    source: Some(f.caster),
                    target: f.victim,
                    amount: 90,
                    mana: 30,
                    inflictor: ab,
                },
                CueSubject::new(ab, Some(f.caster), Some(f.victim), None, Some(3)),
            ),
            (
                EventKind::Missed {
                    source: Some(f.caster),
                    target: f.victim,
                },
                CueSubject::new(None, Some(f.caster), Some(f.victim), None, None),
            ),
            (
                EventKind::Died {
                    unit: f.victim,
                    killer: Some(f.caster),
                    denied: false,
                    assists: 0,
                    credited_hero: None,
                    pose: Some(DeathPose {
                        at: f.spot,
                        facing: Angle::default(),
                    }),
                    audience: None,
                },
                CueSubject::new(None, Some(f.caster), Some(f.victim), Some(f.spot), None),
            ),
            (
                EventKind::LevelUp {
                    unit: f.victim,
                    level: 7,
                },
                CueSubject::new(None, Some(f.victim), Some(f.victim), None, Some(7)),
            ),
            (
                EventKind::Landed {
                    inflictor: Inflictor::Ability(f.ability),
                    caster: Some(f.caster),
                    at: f.spot,
                    missile: Some(f.missile),
                },
                CueSubject::new(ab, Some(f.caster), Some(f.victim), Some(f.spot), Some(3)),
            ),
            (
                EventKind::AttackLaunched {
                    attacker: f.caster,
                    target: Some(f.victim),
                },
                CueSubject::new(None, Some(f.caster), Some(f.victim), None, None),
            ),
            (
                EventKind::PositionDiscontinuity {
                    entity: f.victim,
                    from: Some(f.spot),
                    to: Some(f.spot2),
                    cause: RelocationCause::Blink,
                    inflictor: it,
                },
                CueSubject::new(it, None, Some(f.victim), Some(f.spot2), None),
            ),
            (
                EventKind::ProjectileLaunched {
                    missile: f.missile,
                    team: Team::Radiant,
                    source: Some(Box::new(f.caster)),
                    target: Some(Box::new(f.victim)),
                    inflictor: ab,
                    from: f.spot,
                    facing: Angle::default(),
                    speed: Fixed::from_int(1200),
                    audience: None,
                },
                CueSubject::new(ab, Some(f.caster), Some(f.victim), Some(f.spot), Some(3)),
            ),
            (
                EventKind::ProjectileEnded {
                    missile: f.missile,
                    team: Team::Radiant,
                    at: f.spot,
                    target: Some(f.victim),
                    reason: FlightEnd::Impact,
                    audience: None,
                },
                CueSubject::new(None, None, Some(f.victim), Some(f.spot), None),
            ),
            (
                EventKind::UnitSpawned {
                    unit: f.victim,
                    kind: UnitKind::CreepMelee,
                    hero: None,
                    source: Some(Box::new(f.caster)),
                    inflictor: ab,
                    at: f.spot,
                    facing: Angle::default(),
                    audience: None,
                },
                CueSubject::new(ab, Some(f.caster), Some(f.victim), Some(f.spot), Some(3)),
            ),
            (
                EventKind::UnitRespawned {
                    unit: f.victim,
                    at: f.spot,
                    facing: Angle::default(),
                    audience: None,
                },
                CueSubject::new(None, None, Some(f.victim), Some(f.spot), None),
            ),
            (
                EventKind::Proc {
                    inflictor: Inflictor::Ability(f.ability),
                    carrier: Some(f.caster),
                    target: Some(f.victim),
                },
                CueSubject::new(ab, Some(f.caster), Some(f.victim), None, Some(3)),
            ),
        ]
    }

    fn item_and_seat_cases(f: &Fixture) -> Vec<(EventKind, CueSubject)> {
        let ab = Some(Inflictor::Ability(f.ability));
        let it = Some(Inflictor::Item(f.item));
        vec![
            (
                EventKind::ItemBought {
                    slot: f.slot,
                    item: f.item,
                },
                CueSubject::new(it, Some(f.caster), None, None, None),
            ),
            (
                EventKind::ItemTaken {
                    item: f.item,
                    by: f.slot,
                    team: Team::Radiant,
                },
                CueSubject::new(it, Some(f.caster), None, None, None),
            ),
            (
                EventKind::ItemUsed {
                    caster: Some(f.caster),
                    item: f.item,
                    at: Some(f.spot),
                    target: Some(f.victim),
                },
                CueSubject::new(it, Some(f.caster), Some(f.victim), Some(f.spot), None),
            ),
            (
                EventKind::ItemDestroyed {
                    item: f.item,
                    by: Some(f.slot),
                    team: Team::Radiant,
                },
                CueSubject::new(it, Some(f.caster), None, None, None),
            ),
            (
                EventKind::ItemPlaced {
                    item: f.item,
                    team: Team::Radiant,
                    at: f.spot,
                },
                CueSubject::new(it, None, None, Some(f.spot), None),
            ),
            (
                EventKind::Teleported {
                    slot: f.slot,
                    landed: true,
                },
                CueSubject::new(None, Some(f.caster), None, None, None),
            ),
            (
                EventKind::BoughtBack { slot: f.slot },
                CueSubject::new(None, Some(f.caster), None, None, None),
            ),
            (
                EventKind::Paid {
                    to: f.slot,
                    team: Team::Radiant,
                    payment: Payment::Gold {
                        amount: 100,
                        gross: 100,
                        why: GoldWhy::Ability(f.ability),
                    },
                    from: Some(f.victim),
                },
                CueSubject::new(ab, Some(f.caster), Some(f.victim), None, None),
            ),
        ]
    }

    fn world_and_objective_cases(f: &Fixture) -> Vec<(EventKind, CueSubject)> {
        vec![
            (
                EventKind::StructureDestroyed {
                    unit: f.prop,
                    team: Team::Dire,
                    kind: UnitKind::Tower,
                    lane: Some(0),
                    tier: Some(1),
                    ranged: None,
                },
                CueSubject::new(None, None, Some(f.prop), None, None),
            ),
            (
                EventKind::Captured {
                    unit: f.prop,
                    team: Team::Radiant,
                    by: Some(f.caster),
                },
                CueSubject::new(None, Some(f.caster), Some(f.prop), None, None),
            ),
            (
                EventKind::ShrineActivated {
                    unit: f.prop,
                    team: Team::Radiant,
                    xp: 280,
                    by: Some(f.caster),
                },
                CueSubject::new(None, Some(f.caster), Some(f.prop), None, None),
            ),
            (
                EventKind::TreeFelled {
                    at: f.spot,
                    by: Some(f.caster),
                },
                CueSubject::new(None, Some(f.caster), None, Some(f.spot), None),
            ),
            (
                EventKind::TreeGrew { at: f.spot },
                CueSubject::new(None, None, None, Some(f.spot), None),
            ),
            (
                EventKind::RuneActivated {
                    unit: f.caster,
                    kind: RuneKind::Haste,
                    bottled: false,
                    gold: None,
                },
                CueSubject::new(None, Some(f.caster), None, None, None),
            ),
            (
                EventKind::RuneBottled {
                    unit: f.caster,
                    kind: RuneKind::AmplifyDamage,
                },
                CueSubject::new(None, Some(f.caster), None, None, None),
            ),
            (
                EventKind::RuneDenied {
                    unit: f.caster,
                    kind: RuneKind::Regeneration,
                    at: f.spot,
                    team: Team::Radiant,
                },
                CueSubject::new(None, Some(f.caster), None, Some(f.spot), None),
            ),
            (
                EventKind::LotusPlucked {
                    pool: f.prop,
                    unit: Some(f.caster),
                    tier: LotusTier::Healing,
                },
                CueSubject::new(None, Some(f.caster), Some(f.prop), None, None),
            ),
            (
                EventKind::GateWarped {
                    from: f.prop,
                    to: f.missile,
                    unit: Some(f.caster),
                },
                CueSubject::new(None, Some(f.caster), Some(f.missile), None, None),
            ),
            (
                EventKind::BossFell {
                    objective: ObjectiveKind::Roshan,
                    team: Some(Team::Radiant),
                    killer: Some(f.caster),
                },
                CueSubject::new(None, Some(f.caster), None, None, None),
            ),
            (
                EventKind::BossRoared {
                    objective: ObjectiveKind::Roshan,
                    team: Team::Neutral,
                },
                CueSubject::default(),
            ),
            (
                EventKind::MegaCreeps {
                    team: Team::Radiant,
                },
                CueSubject::default(),
            ),
        ]
    }

    #[test]
    fn cue_subject_extracts_all_35_event_kinds_with_exact_roles() {
        let f = fixture();
        let mut cases = combat_cases(&f);
        cases.extend(item_and_seat_cases(&f));
        cases.extend(world_and_objective_cases(&f));

        let mut seen = BTreeSet::new();
        for (event, expected) in &cases {
            let idx = variant_index(event);
            assert!(
                idx < EVENT_KIND_COUNT,
                "EventKind index {idx} exceeds EVENT_KIND_COUNT ({EVENT_KIND_COUNT})"
            );
            assert!(
                seen.insert(idx),
                "duplicate EventKind test case index {idx}"
            );
            assert_eq!(
                CueSubject::of(event, &f.view),
                *expected,
                "CueSubject mismatch for EventKind index {idx}: {event:?}"
            );
        }
        assert_eq!(
            seen.len(),
            EVENT_KIND_COUNT,
            "expected all {EVENT_KIND_COUNT} EventKind variants covered"
        );
    }

    #[test]
    fn cue_subject_handles_optional_level_fallback_payment_and_discontinuity_edge_cases() {
        let f = fixture();

        // Explicit AbilityCast level takes precedence over unit's stored rank (3).
        let explicit_cast = EventKind::AbilityCast {
            caster: f.caster,
            ability: f.ability,
            point: None,
            aim_end: None,
            target: None,
            facing: None,
            level: Some(2),
            audience: None,
        };
        assert_eq!(
            CueSubject::of(&explicit_cast, &f.view),
            CueSubject::new(
                Some(Inflictor::Ability(f.ability)),
                Some(f.caster),
                None,
                None,
                Some(2)
            )
        );

        // PositionDiscontinuity falls back to `from` when `to` is withheld.
        let blink_into_fog = EventKind::PositionDiscontinuity {
            entity: f.victim,
            from: Some(f.spot),
            to: None,
            cause: RelocationCause::Blink,
            inflictor: Some(Inflictor::Item(f.item)),
        };
        assert_eq!(
            CueSubject::of(&blink_into_fog, &f.view),
            CueSubject::new(
                Some(Inflictor::Item(f.item)),
                None,
                Some(f.victim),
                Some(f.spot),
                None
            )
        );

        // Paid maps GoldWhy::Item to Item inflictor and KillBounty / Madstone to None.
        let paid_item = EventKind::Paid {
            to: f.slot,
            team: Team::Radiant,
            payment: Payment::Gold {
                amount: 160,
                gross: 160,
                why: GoldWhy::Item(f.item),
            },
            from: None,
        };
        assert_eq!(
            CueSubject::of(&paid_item, &f.view),
            CueSubject::new(
                Some(Inflictor::Item(f.item)),
                Some(f.caster),
                None,
                None,
                None
            )
        );
        let paid_bounty = EventKind::Paid {
            to: f.slot,
            team: Team::Radiant,
            payment: Payment::Gold {
                amount: 300,
                gross: 300,
                why: GoldWhy::KillBounty,
            },
            from: Some(f.victim),
        };
        assert_eq!(
            CueSubject::of(&paid_bounty, &f.view),
            CueSubject::new(None, Some(f.caster), Some(f.victim), None, None)
        );
        let paid_madstone = EventKind::Paid {
            to: f.slot,
            team: Team::Radiant,
            payment: Payment::Madstone { amount: 2 },
            from: Some(f.victim),
        };
        assert_eq!(
            CueSubject::of(&paid_madstone, &f.view),
            CueSubject::new(None, Some(f.caster), Some(f.victim), None, None)
        );

        // ItemDestroyed with `by: None` leaves `by` absent; Landed without missile leaves `on` absent.
        let destroyed_anon = EventKind::ItemDestroyed {
            item: f.item,
            by: None,
            team: Team::Dire,
        };
        assert_eq!(
            CueSubject::of(&destroyed_anon, &f.view),
            CueSubject::new(Some(Inflictor::Item(f.item)), None, None, None, None)
        );
        let landed_plain = EventKind::Landed {
            inflictor: Inflictor::Item(f.item),
            caster: Some(f.caster),
            at: f.spot,
            missile: None,
        };
        assert_eq!(
            CueSubject::of(&landed_plain, &f.view),
            CueSubject::new(
                Some(Inflictor::Item(f.item)),
                Some(f.caster),
                None,
                Some(f.spot),
                None
            )
        );
    }

    #[test]
    fn slot_events_match_enemy_body_by_owner_and_take_none_when_ambiguous() {
        let slot = SlotId::of::<5>();
        let hero = dotaoss_core::HEROES[0].id;
        let body_a = EntityId::new(40, 1);
        let body_b = EntityId::new(41, 1);
        let make_enemy = |id| UnitView {
            team: Team::Dire,
            hero: Some(hero),
            owner: Some(slot),
            ..test_unit(id, AbilityId(1), 1)
        };
        let enemy_player = PlayerView {
            slot,
            team: Team::Dire,
            hero,
            unit: None,
            level: 1,
            kills: 0,
            deaths: 0,
            assists: 0,
            respawn_left: dotaoss_proto::Ticks::ZERO,
            seen_at: None,
            bought_back_at: None,
            abandoned: false,
            connected: true,
            own: None,
        };
        let tp = EventKind::Teleported { slot, landed: true };
        let taken = EventKind::ItemTaken {
            item: ItemId::AEGIS,
            by: slot,
            team: Team::Dire,
        };

        let single = WorldView {
            viewer: Some(Team::Radiant),
            players: vec![enemy_player.clone()],
            units: vec![make_enemy(body_a)],
            ..WorldView::default()
        };
        assert_eq!(CueSubject::of(&tp, &single).by, Some(body_a));
        assert_eq!(CueSubject::of(&taken, &single).by, Some(body_a));

        let ambiguous = WorldView {
            viewer: Some(Team::Radiant),
            players: vec![enemy_player],
            units: vec![make_enemy(body_a), make_enemy(body_b)],
            ..WorldView::default()
        };
        assert_eq!(CueSubject::of(&tp, &ambiguous).by, None);
        assert_eq!(CueSubject::of(&taken, &ambiguous).by, None);
    }
}
