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
        let who = |slot| view.player(slot).and_then(|p| p.unit);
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
                source: s,
                target: t,
            } => plain(None, *s, Some(*t), None),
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
            E::Captured { unit: u, by, .. } | E::ShrineActivated { unit: u, by, .. } => {
                plain(None, *by, Some(*u), None)
            }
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
            E::LotusPlucked {
                pool: u, unit: by, ..
            }
            | E::GateWarped {
                to: u, unit: by, ..
            } => plain(None, *by, Some(*u), None),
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
    use alloc::{vec, vec::Vec};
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

    fn fixture() -> (WorldView, EntityId, EntityId, EntityId, EntityId, SlotId) {
        let caster = EntityId::new(10, 1);
        let victim = EntityId::new(11, 1);
        let missile = EntityId::new(12, 1);
        let prop = EntityId::new(13, 1);
        let slot = SlotId::new(0).expect("slot 0");
        let ability = AbilityId(1);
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
        (view, caster, victim, missile, prop, slot)
    }

    #[test]
    fn cue_subject_extracts_combat_cast_and_landed_tether_events() {
        let (view, caster, victim, missile, _, _) = fixture();
        let ability = AbilityId(1);
        let spot = Vec2::from_ints(120, 340);

        let cast_ev = EventKind::AbilityCast {
            caster,
            ability,
            point: Some(spot),
            aim_end: None,
            target: Some(Box::new(victim)),
            facing: None,
            level: None,
            audience: None,
        };
        assert_eq!(
            CueSubject::of(&cast_ev, &view),
            CueSubject::new(
                Some(Inflictor::Ability(ability)),
                Some(caster),
                Some(victim),
                Some(spot),
                Some(3)
            )
        );

        let landed = EventKind::Landed {
            inflictor: Inflictor::Ability(ability),
            caster: Some(caster),
            at: spot,
            missile: Some(missile),
        };
        assert_eq!(
            CueSubject::of(&landed, &view),
            CueSubject::new(
                Some(Inflictor::Ability(ability)),
                Some(caster),
                Some(victim),
                Some(spot),
                Some(3)
            )
        );

        let dmg = EventKind::Damaged {
            source: Some(caster),
            target: victim,
            amount: 50,
            kind: DamageKind::Magical,
            inflictor: Some(Inflictor::Ability(ability)),
            removal: false,
            critical: false,
        };
        assert_eq!(CueSubject::of(&dmg, &view).level, Some(3));

        let died = EventKind::Died {
            unit: victim,
            killer: Some(caster),
            denied: false,
            assists: 0,
            credited_hero: None,
            pose: Some(DeathPose {
                at: spot,
                facing: Angle::default(),
            }),
            audience: None,
        };
        assert_eq!(
            CueSubject::of(&died, &view),
            CueSubject::new(None, Some(caster), Some(victim), Some(spot), None)
        );
    }

    #[test]
    fn cue_subject_resolves_seats_world_objectives_and_global_events() {
        let (view, caster, victim, missile, prop, slot) = fixture();
        let ability = AbilityId(1);
        let item = ItemId(2);
        let spot = Vec2::from_ints(120, 340);

        let bought = CueSubject::of(&EventKind::ItemBought { slot, item }, &view);
        assert_eq!(
            bought,
            CueSubject::new(Some(Inflictor::Item(item)), Some(caster), None, None, None)
        );

        let paid_ev = EventKind::Paid {
            to: slot,
            team: Team::Radiant,
            payment: Payment::Gold {
                amount: 100,
                gross: 100,
                why: GoldWhy::Ability(ability),
            },
            from: Some(victim),
        };
        assert_eq!(
            CueSubject::of(&paid_ev, &view),
            CueSubject::new(
                Some(Inflictor::Ability(ability)),
                Some(caster),
                Some(victim),
                None,
                None
            )
        );

        let warped = EventKind::GateWarped {
            from: prop,
            to: missile,
            unit: Some(caster),
        };
        assert_eq!(
            CueSubject::of(&warped, &view),
            CueSubject::new(None, Some(caster), Some(missile), None, None)
        );

        let global = EventKind::BossRoared {
            objective: ObjectiveKind::Roshan,
            team: Team::Neutral,
        };
        assert_eq!(CueSubject::of(&global, &view), CueSubject::default());

        let tp = CueSubject::of(&EventKind::Teleported { slot, landed: true }, &view);
        let lotus = CueSubject::of(
            &EventKind::LotusPlucked {
                pool: prop,
                unit: Some(caster),
                tier: LotusTier::Healing,
            },
            &view,
        );
        let rune = CueSubject::of(
            &EventKind::RuneActivated {
                unit: caster,
                kind: RuneKind::Haste,
                bottled: false,
                gold: None,
            },
            &view,
        );
        let blink = CueSubject::of(
            &EventKind::PositionDiscontinuity {
                entity: caster,
                from: Some(spot),
                to: None,
                cause: RelocationCause::Blink,
                inflictor: Some(Inflictor::Item(item)),
            },
            &view,
        );
        let ended = CueSubject::of(
            &EventKind::ProjectileEnded {
                missile,
                team: Team::Radiant,
                at: spot,
                target: Some(victim),
                reason: FlightEnd::Impact,
                audience: None,
            },
            &view,
        );
        let spawn = CueSubject::of(
            &EventKind::UnitSpawned {
                unit: victim,
                kind: UnitKind::CreepMelee,
                hero: None,
                source: Some(Box::new(caster)),
                inflictor: Some(Inflictor::Ability(ability)),
                at: spot,
                facing: Angle::default(),
                audience: None,
            },
            &view,
        );
        let proc_ev = CueSubject::of(
            &EventKind::Proc {
                inflictor: Inflictor::Item(item),
                carrier: Some(caster),
                target: Some(victim),
            },
            &view,
        );
        assert_eq!(
            (
                tp.by,
                lotus.on,
                rune.by,
                blink.at,
                ended.on,
                spawn.level,
                proc_ev.of
            ),
            (
                Some(caster),
                Some(prop),
                Some(caster),
                Some(spot),
                Some(victim),
                Some(3),
                Some(Inflictor::Item(item))
            )
        );
    }
}
