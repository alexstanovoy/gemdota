//! Single zero-float evaluator for ability and item values across tooltips, audio, FX, aim
//! preview, sight estimation, and latched unit offsets.

use alloc::vec::Vec;
use dotaoss_core::{
    AbilityData, AbilityValue, AoeBonus, AoeRead, Bonus, Dec, HERO_LEVELUP, Ms, SCEPTER_BONUS,
    SHARD_BONUS, upgrade_option,
};
use dotaoss_data::{ItemData, items as item_data};
use dotaoss_proto::{
    AbilityId, EntityId, Fixed, HeroId, Inflictor, ItemId, LaterFact, PlayerView, Talents, Team,
    UnitView, WorldView,
};

/// Scale factor converting whole world units to `dotaoss_core::Dec` thousandths.
const DEC_SCALE: i32 = 1_000;
/// Thousandths representing 100% when combining `Bonus::Percent` with `Bonus::HeroLevels`.
const PERCENT_DENOM: i64 = 100_000;

/// Imported item tables whose `affected_by_aoe_increase` list is non-empty, sorted by [`ItemId`].
const AREA_ITEMS: &[&ItemData] = &[
    &item_data::ITEM_MAGIC_STICK,
    &item_data::ITEM_MAGIC_WAND,
    &item_data::ITEM_BLOOD_GRENADE,
    &item_data::ITEM_BFURY,
    &item_data::ITEM_HEADDRESS,
    &item_data::ITEM_RING_OF_BASILIUS,
    &item_data::ITEM_BUCKLER,
    &item_data::ITEM_MEKANSM,
    &item_data::ITEM_ARCANE_BOOTS,
    &item_data::ITEM_ANCIENT_JANGGO,
    &item_data::ITEM_PIPE,
    &item_data::ITEM_GUARDIAN_GREAVES,
    &item_data::ITEM_ASSAULT,
    &item_data::ITEM_VLADMIR,
    &item_data::ITEM_RADIANCE,
    &item_data::ITEM_SHIVAS_GUARD,
    &item_data::ITEM_BOOTS_OF_BEARING,
    &item_data::ITEM_CRELLAS_CROZIER,
    &item_data::ITEM_SEEDS_OF_SERENITY,
    &item_data::ITEM_GUNPOWDER_GAUNTLETS,
    &item_data::ITEM_RATTLECAGE,
    &item_data::ITEM_STORMCRAFTER,
    &item_data::ITEM_CEREMONIAL_ROBE,
    &item_data::ITEM_FALLEN_SKY,
    &item_data::ITEM_HEAVY_BLADE,
    &item_data::ITEM_CONJURERS_CATALYST,
    &item_data::ITEM_GIANTS_RING,
    &item_data::ITEM_BLOODSTONE,
    &item_data::ITEM_RISTULS_DEVOTION,
    &item_data::ITEM_VEIL_OF_DISCORD,
    &item_data::ITEM_CRIMSON_GUARD,
    &item_data::ITEM_GUNGIR,
    &item_data::ITEM_OVERWHELMING_BLINK,
    &item_data::ITEM_DUST,
    &item_data::ITEM_GEM,
    &item_data::ITEM_SMOKE_OF_DECEIT,
    &item_data::ITEM_URN_OF_SHADOWS,
    &item_data::ITEM_SPIRIT_VESSEL,
    &item_data::ITEM_HOLY_LOCKET,
    &item_data::ITEM_BLOODSLINGER,
    &item_data::ITEM_ESSENCE_DISTILLER,
    &item_data::ITEM_METEOR_HAMMER,
    &item_data::ITEM_STARFORGE,
];

const _: () = {
    let mut i = 0;
    while i < AREA_ITEMS.len() {
        assert!(!AREA_ITEMS[i].aoe.is_empty());
        if i > 0 {
            assert!(AREA_ITEMS[i - 1].id.0 < AREA_ITEMS[i].id.0);
        }
        i += 1;
    }
};

/// Live progression and bonus state of one unit: hero identity, level, learned talents, Aghanim
/// upgrades and chosen numbered options, Invoker orb ranks, and active AoE bonus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Growth {
    pub hero: Option<HeroId>,
    pub hero_level: u8,
    pub learned_talents: Talents,
    pub has_scepter: bool,
    pub has_shard: bool,
    pub scepter_option: Option<u8>,
    pub shard_option: Option<u8>,
    pub orbs: [Option<(AbilityId, u8)>; 3],
    pub aoe: AoeBonus,
}

impl Growth {
    /// Progression and bonus state of `unit` in `view`, or neutral defaults when `unit` is absent.
    #[must_use]
    pub fn of(view: &WorldView, unit: EntityId) -> Self {
        let Some(unit) = view.unit(unit) else {
            return Self::default();
        };
        Self::from_views(view, None, Some(unit))
    }

    /// Progression and known 1-based rank of the `team` unit holding `ability` in `view`,
    /// preferring a unit whose rank is disclosed when several teammates hold the ability.
    #[must_use]
    pub fn caster_in(view: &WorldView, team: Team, ability: AbilityId) -> (Self, Option<u8>) {
        let level_of = |unit: &UnitView| {
            unit.abilities
                .iter()
                .find(|held| held.id == ability)
                .and_then(|held| held.level)
        };
        let mut own = view.units.iter().filter(|unit| unit.team == team);
        let unit = own
            .clone()
            .find(|unit| level_of(unit).is_some())
            .or_else(|| own.find(|unit| unit.abilities.iter().any(|a| a.id == ability)));
        let Some(unit) = unit else {
            return (Self::default(), None);
        };
        (Self::of(view, unit.id), level_of(unit))
    }

    /// Progression and bonus state resolved from optional player and unit views inside `view`.
    #[must_use]
    pub(crate) fn from_views(
        view: &WorldView,
        player: Option<&PlayerView>,
        unit: Option<&UnitView>,
    ) -> Self {
        let owner_player = unit
            .and_then(|u| u.owner)
            .and_then(|slot| view.players.iter().find(|p| p.slot == slot))
            .or(player);
        let hero = unit
            .and_then(|u| u.hero)
            .or_else(|| owner_player.map(|p| p.hero));
        let hero_level = unit
            .map(|u| u.level)
            .or_else(|| owner_player.map(|p| p.level))
            .unwrap_or(0);
        let learned_talents = owner_player
            .and_then(|p| view.talents.iter().find(|t| t.slot == p.slot))
            .map_or(Talents::default(), |t| t.learned);
        let has_scepter = unit.is_some_and(|u| u.upgrades.scepter)
            || owner_player.is_some_and(|p| p.upgrades().is_some_and(|u| u.scepter_blessing));
        let has_shard = unit.is_some_and(|u| u.upgrades.shard)
            || owner_player.is_some_and(|p| p.upgrades().is_some_and(|u| u.shard));
        let scepter_option = owner_player
            .and_then(|p| p.upgrades())
            .and_then(|u| (u.scepter_option > 0).then_some(u.scepter_option));
        let shard_option = owner_player
            .and_then(|p| p.upgrades())
            .and_then(|u| (u.shard_option > 0).then_some(u.shard_option));
        let orbs = dotaoss_core::heroes::invoker::ORBS.map(|orb| {
            let level = unit?.abilities.iter().find(|held| held.id == orb)?.level?;
            Some((orb, level))
        });
        let aoe = unit.map_or_else(AoeBonus::default, |u| aoe_of(view, u.id));
        Self {
            hero,
            hero_level,
            learned_talents,
            has_scepter,
            has_shard,
            scepter_option,
            shard_option,
            orbs,
            aoe,
        }
    }

    /// Baseline hero progression with no learned talents, upgrades, orbs, or AoE bonus.
    #[must_use]
    pub fn of_hero(hero: HeroId) -> Self {
        Self {
            hero: Some(hero),
            hero_level: 1,
            ..Self::default()
        }
    }

    /// Whether the unit holds the bonus named by `key` (Scepter, Shard, numbered option, or talent).
    /// Numbered Scepter and Shard options require an explicit matching choice (`Some(opt)`),
    /// matching the live simulator.
    #[must_use]
    pub fn holds_bonus(&self, key: &str) -> bool {
        if key == HERO_LEVELUP {
            return false;
        }
        if let Some(opt) = upgrade_option(key, SCEPTER_BONUS) {
            return self.has_scepter && (opt == 0 || self.scepter_option == Some(opt));
        }
        if let Some(opt) = upgrade_option(key, SHARD_BONUS) {
            return self.has_shard && (opt == 0 || self.shard_option == Some(opt));
        }
        self.hero
            .is_some_and(|h| dotaoss_core::has_talent_key_of(h, self.learned_talents, key))
    }

    /// Whether `key` has an active zero-base Scepter unlock (requiring an explicitly chosen option
    /// when the upgrade is numbered, matching live cast-admission rules).
    #[must_use]
    pub(crate) fn has_scepter_unlock(&self, key: &str) -> bool {
        if !self.has_scepter {
            return false;
        }
        let Some(data) = dotaoss_core::ability_data(key) else {
            return false;
        };
        data.values.iter().any(|val| {
            val.levels.iter().all(|d| d.0 == 0)
                && val.bonuses.iter().any(|&(bonus_key, _)| {
                    upgrade_option(bonus_key, SCEPTER_BONUS)
                        .is_some_and(|opt| opt == 0 || self.scepter_option == Some(opt))
                })
        })
    }

    /// Learned rank of `orb` if carried in [`Self::orbs`].
    #[must_use]
    pub fn orb_level(&self, orb: AbilityId) -> Option<u8> {
        self.orbs
            .into_iter()
            .flatten()
            .find(|&(id, _)| id == orb)
            .map(|(_, level)| level)
    }

    /// Evaluate `val` at zero-based `level`, applying talents, Scepter, Shard, and hero-level scaling.
    #[must_use]
    pub fn eval_at(&self, val: &AbilityValue, level: usize) -> Dec {
        let mut out = val.talented(level, |k| self.holds_bonus(k));
        if self.hero_level > 0 {
            let pct: i64 = val
                .bonuses
                .iter()
                .filter_map(|&(k, bonus)| match bonus {
                    Bonus::Percent(p) if self.holds_bonus(k) => Some(i64::from(p.0)),
                    _ => None,
                })
                .sum();
            for &(_, bonus) in val.bonuses {
                if let Bonus::HeroLevels { add, every } = bonus
                    && every > 0
                {
                    let steps = i64::from(self.hero_level / every);
                    let added = i64::from(add.0) * steps * (PERCENT_DENOM + pct) / PERCENT_DENOM;
                    out = Dec(out.0.saturating_add(
                        added.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
                    ));
                }
            }
        }
        out
    }

    /// Evaluate `val` across all ranks declared by `val` or its active bonuses.
    #[must_use]
    pub fn eval_levels(&self, val: &AbilityValue) -> Vec<Dec> {
        let mut count = val.levels.len();
        for &(k, bonus) in val.bonuses {
            if self.holds_bonus(k) {
                match bonus {
                    Bonus::Add(lvls) | Bonus::Set(lvls) | Bonus::PercentLevels(lvls) => {
                        count = count.max(lvls.len());
                    }
                    _ => {}
                }
            }
        }
        (0..count).map(|lvl| self.eval_at(val, lvl)).collect()
    }

    /// Evaluate `val` at 1-based `level`, preferring the matching Invoker orb rank when `val` is
    /// orb-keyed.
    #[must_use]
    pub fn eval_value(&self, val: &AbilityValue, level: Option<u8>) -> Dec {
        let effective = dotaoss_core::heroes::invoker::orb_of(val.level_key)
            .and_then(|orb| self.orb_level(orb))
            .or(level);
        let idx = usize::from(effective.unwrap_or(1).max(1) - 1);
        self.eval_at(val, idx)
    }

    /// Whether `name` on `of` is marked `affected_by_aoe_increase` in the ability or item scripts.
    #[must_use]
    pub fn is_area(of: Inflictor, name: &str) -> bool {
        match of {
            Inflictor::Ability(ability) => ability
                .key()
                .is_some_and(|key| dotaoss_core::is_aoe_value(key, name)),
            Inflictor::Item(item) => item_area_data(item).is_some_and(|data| data.widened(name)),
            Inflictor::MapRule(_) => false,
        }
    }

    /// The value `name` of `of` at 1-based `level`, with talents, Scepter, Shard, hero level, and
    /// Invoker orb scaling applied.
    #[must_use]
    pub fn value(&self, of: Inflictor, name: &str, level: Option<u8>) -> Option<Dec> {
        match of {
            Inflictor::Ability(ability) => {
                let data = dotaoss_core::ability_data(ability.key()?)?;
                self.ability_value(data, name, level)
            }
            Inflictor::Item(item) => {
                let def = dotaoss_core::item_def(item)?;
                let values = def.value(name)?;
                let idx = pick_index(level, values.len())?;
                values.get(idx).copied()
            }
            Inflictor::MapRule(_) => None,
        }
    }

    /// The same number as a world-space width (`Fixed`), widened by [`Self::aoe`] via
    /// [`AoeBonus::widen`] when `of` is an ability or item whose script marks `name`
    /// `affected_by_aoe_increase` and its live AoE read mode is not [`AoeRead::OnAttach`].
    #[must_use]
    pub fn width(&self, of: Inflictor, name: &str, level: Option<u8>) -> Option<Fixed> {
        let dec = self.value(of, name, level)?;
        let widens = match of {
            Inflictor::Ability(ability) => {
                Self::is_area(of, name) && dotaoss_core::ability_read(ability) != AoeRead::OnAttach
            }
            Inflictor::Item(item) => {
                Self::is_area(of, name)
                    && !(is_passive_item_area(name)
                        && dotaoss_core::item_passive_read(item) == AoeRead::OnAttach)
            }
            Inflictor::MapRule(_) => false,
        };
        if widens && self.aoe != AoeBonus::default() {
            return Some(self.aoe.widen(dec.trunc()));
        }
        Some(Fixed::from_ratio(dec.0, DEC_SCALE))
    }

    pub(crate) fn ability_value(
        &self,
        data: &AbilityData,
        name: &str,
        level: Option<u8>,
    ) -> Option<Dec> {
        if let Some(val) = data.find(name) {
            return (!val.levels.is_empty()).then(|| self.eval_value(val, level));
        }
        match name {
            "AbilityCastRange" => {
                let idx = pick_index(level, data.cast_range.len())?;
                Some(Dec(data.cast_range[idx].saturating_mul(DEC_SCALE)))
            }
            "AbilityCastPoint" => {
                let idx = pick_index(level, data.cast_point.len())?;
                Some(Dec(data.cast_point[idx].0.min(i32::MAX as u32) as i32))
            }
            "AbilityChannelTime" => edda_ms(data.channel, level),
            "AbilityCooldown" => {
                let idx = pick_index(level, data.cooldown.len())?;
                Some(Dec(data.cooldown[idx].0.min(i32::MAX as u32) as i32))
            }
            "AbilityManaCost" => {
                let idx = pick_index(level, data.mana.len())?;
                Some(Dec(data.mana[idx].saturating_mul(DEC_SCALE)))
            }
            _ => None,
        }
    }
}

fn item_area_data(item: ItemId) -> Option<&'static ItemData> {
    let idx = AREA_ITEMS
        .binary_search_by_key(&item, |data| data.id)
        .ok()?;
    Some(AREA_ITEMS[idx])
}

/// Item area fields belonging to passive auras or cleave rather than active casts, gated by
/// `item_passive_read`. Drum of Endurance, Boots of Bearing, Crella's Crozier, and Gem passive
/// `radius` fields are plain-named `radius` and therefore widen here; none are read by any FX or
/// aim row today.
fn is_passive_item_area(name: &str) -> bool {
    matches!(
        name,
        "aura_radius"
            | "bonus_aoe_radius"
            | "charge_radius"
            | "cleave_starting_width"
            | "cleave_ending_width"
    )
}

fn pick_index(level: Option<u8>, len: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(usize::from(level.unwrap_or(1).max(1) - 1).min(last))
}

fn edda_ms(table: &[Ms], level: Option<u8>) -> Option<Dec> {
    if table.is_empty() {
        return None;
    }
    let rank = usize::from(level.unwrap_or(1).max(1) - 1);
    let last = table.len() - 1;
    let ms = dotaoss_core::edda_value(table.len(), rank, |r| i64::from(table[r.min(last)].0));
    Some(Dec(ms.clamp(0, i64::from(i32::MAX)) as i32))
}

fn aoe_of(view: &WorldView, unit: EntityId) -> AoeBonus {
    view.later
        .iter()
        .find_map(|fact| match *fact {
            LaterFact::AoeBonus {
                unit: bearer,
                units,
                pct,
                ..
            } if bearer == unit => {
                let whole = units.to_int();
                let fraction = Fixed {
                    raw: units.raw.wrapping_sub(whole.wrapping_shl(Fixed::FRAC_BITS)),
                };
                Some(AoeBonus {
                    units: whole,
                    fraction,
                    pct,
                })
            }
            _ => None,
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{HeroBonusContext, ability_specials_from_core};
    use alloc::{boxed::Box, string::ToString, vec};
    use dotaoss_proto::{
        AbilityView, Aim, HeroUpgrades, OwnPlayerView, PlayerView, SlotId, TalentView, UnitKind,
        UnitUpgrades,
    };

    fn ability_slot(id: AbilityId, level: Option<u8>) -> AbilityView {
        AbilityView {
            id,
            level,
            max_level: 8,
            aim: Aim::Point,
            passive: false,
            on: false,
            own: None,
        }
    }

    fn hero_unit(
        id: EntityId,
        slot: SlotId,
        hero: HeroId,
        hero_level: u8,
        upgrades: HeroUpgrades,
        abilities: Vec<AbilityView>,
    ) -> UnitView {
        UnitView {
            id,
            kind: UnitKind::Hero,
            team: Team::Radiant,
            pos: dotaoss_proto::Vec2::ZERO,
            facing: dotaoss_proto::Angle::default(),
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
            hero: Some(hero),
            owner: Some(slot),
            level: hero_level,
            abilities,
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
            upgrades: UnitUpgrades {
                scepter: upgrades.scepter_blessing,
                shard: upgrades.shard,
            },
            own: None,
        }
    }

    fn hero_view(
        id: EntityId,
        hero: HeroId,
        hero_level: u8,
        talents: Talents,
        upgrades: HeroUpgrades,
        abilities: Vec<AbilityView>,
        later: Vec<LaterFact>,
    ) -> WorldView {
        let slot = SlotId::of::<0>();
        let player = PlayerView {
            slot,
            team: Team::Radiant,
            hero,
            unit: Some(id),
            level: hero_level,
            kills: 0,
            deaths: 0,
            assists: 0,
            respawn_left: dotaoss_proto::Ticks::ZERO,
            seen_at: None,
            bought_back_at: None,
            abandoned: false,
            connected: true,
            own: Some(OwnPlayerView {
                upgrades,
                ..OwnPlayerView::default()
            }),
        };
        let unit = hero_unit(id, slot, hero, hero_level, upgrades, abilities);
        WorldView {
            units: vec![unit],
            players: vec![player],
            talents: vec![TalentView {
                slot,
                learned: talents,
                attribute_bonus: 0,
                may_learn: None,
                may_learn_attribute_bonus: None,
            }],
            later,
            ..WorldView::default()
        }
    }

    fn hero_by_suffix(suffix: &str) -> HeroId {
        dotaoss_core::HEROES
            .iter()
            .find(|h| h.key.ends_with(suffix))
            .unwrap_or_else(|| panic!("missing hero {suffix}"))
            .id
    }

    /// Independent `dotaoss_core` oracle that never calls `Growth::holds_bonus` or `Growth::eval_at`.
    fn independent_eval(
        val: &'static AbilityValue,
        hero: HeroId,
        hero_level: u8,
        talents: Talents,
        scepter: bool,
        shard: bool,
    ) -> Dec {
        let holds = |key: &str| {
            if key == HERO_LEVELUP {
                return false;
            }
            if let Some(opt) = upgrade_option(key, SCEPTER_BONUS) {
                return scepter && opt == 0;
            }
            if let Some(opt) = upgrade_option(key, SHARD_BONUS) {
                return shard && opt == 0;
            }
            dotaoss_core::has_talent_key_of(hero, talents, key)
        };
        let has_hero_levels = val
            .bonuses
            .iter()
            .any(|&(_, b)| matches!(b, Bonus::HeroLevels { every, .. } if every > 0));
        if !has_hero_levels {
            return val.talented(0, holds);
        }
        let refs: &'static [dotaoss_core::BonusRef] = Box::leak(
            val.bonuses
                .iter()
                .map(|&(k, _)| {
                    if k == HERO_LEVELUP {
                        dotaoss_core::BonusRef::HeroLevel
                    } else if let Some(opt) = upgrade_option(k, SCEPTER_BONUS) {
                        if opt == 0 {
                            dotaoss_core::BonusRef::Scepter
                        } else {
                            dotaoss_core::BonusRef::scepter_choice(opt)
                        }
                    } else if let Some(opt) = upgrade_option(k, SHARD_BONUS) {
                        if opt == 0 {
                            dotaoss_core::BonusRef::Shard
                        } else {
                            dotaoss_core::BonusRef::shard_choice(opt)
                        }
                    } else {
                        dotaoss_core::BonusRef::talent(dotaoss_core::BonusRef::NO_SLOT, k)
                    }
                })
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        );
        dotaoss_core::Lv::new(val, refs).held_at_hero_level(
            0,
            hero_level,
            |grantor| match grantor {
                dotaoss_core::BonusRef::Talent { key, .. } => {
                    dotaoss_core::has_talent_key_of(hero, talents, key)
                }
                dotaoss_core::BonusRef::Scepter => scepter,
                dotaoss_core::BonusRef::Shard => shard,
                dotaoss_core::BonusRef::ScepterChoice(_)
                | dotaoss_core::BonusRef::ShardChoice(_)
                | dotaoss_core::BonusRef::HeroLevel => false,
            },
        )
    }

    #[derive(Default)]
    struct ChangedCounts {
        talents: usize,
        scepter: usize,
        shard: usize,
        aoe: usize,
        on_attach: usize,
    }

    fn check_ability_against_oracle(
        hero: HeroId,
        ab_key: &str,
        aoe: AoeBonus,
        counts: &mut ChangedCounts,
    ) {
        let (Some(ab_id), Some(ab_data)) = (
            AbilityId::from_key(ab_key),
            dotaoss_core::ability_data(ab_key),
        ) else {
            return;
        };
        let inf = Inflictor::Ability(ab_id);
        let all_t = Talents { bits: u8::MAX };
        let g_tal = Growth {
            hero: Some(hero),
            learned_talents: all_t,
            ..Growth::default()
        };
        let g_scep = Growth {
            hero: Some(hero),
            has_scepter: true,
            ..Growth::default()
        };
        let g_shd = Growth {
            hero: Some(hero),
            has_shard: true,
            ..Growth::default()
        };
        let g_all = Growth {
            hero_level: 25,
            has_scepter: true,
            has_shard: true,
            aoe,
            ..g_tal
        };
        for val in ab_data.values.iter().filter(|v| !v.levels.is_empty()) {
            let base = val.at(0);
            let check = |g: &Growth, lv: u8, t: Talents, sc: bool, sh: bool| {
                let got = g.value(inf, val.name, Some(1)).expect("value");
                assert_eq!(
                    got,
                    independent_eval(val, hero, lv, t, sc, sh),
                    "{ab_key}.{}",
                    val.name
                );
                got
            };
            counts.talents += usize::from(check(&g_tal, 0, all_t, false, false) != base);
            counts.scepter +=
                usize::from(check(&g_scep, 0, Talents::default(), true, false) != base);
            counts.shard += usize::from(check(&g_shd, 0, Talents::default(), false, true) != base);
            let got_all = check(&g_all, 25, all_t, true, true);
            if val.aoe {
                let width = g_all.width(inf, val.name, Some(1)).expect("width");
                let plain = Fixed::from_ratio(got_all.0, DEC_SCALE);
                if dotaoss_core::ability_read(ab_id) == AoeRead::OnAttach {
                    assert_eq!(width, plain, "{ab_key}.{} OnAttach unwidened", val.name);
                    counts.on_attach += 1;
                } else {
                    assert_ne!(width, plain, "{ab_key}.{} AoE widened", val.name);
                    assert_eq!(width, aoe.widen(got_all.trunc()));
                    counts.aoe += 1;
                }
            }
        }
    }

    fn verify_independent_roster_sweep() {
        let mut counts = ChangedCounts::default();
        let aoe = AoeBonus {
            units: 40,
            fraction: Fixed::ZERO,
            pct: 10,
        };
        for hdef in &dotaoss_core::HEROES {
            let Some(hdata) = dotaoss_core::hero_data(hdef.id) else {
                continue;
            };
            for &ab_key in hdata.abilities.iter() {
                check_ability_against_oracle(hdef.id, ab_key, aoe, &mut counts);
            }
        }
        assert!(counts.talents > 100, "talents changed {}", counts.talents);
        assert!(counts.scepter > 50, "scepter changed {}", counts.scepter);
        assert!(counts.shard > 40, "shard changed {}", counts.shard);
        assert!(counts.aoe > 30, "aoe changed {}", counts.aoe);
        assert!(counts.on_attach > 0, "on_attach count {}", counts.on_attach);
    }

    fn tooltip_last(ab_key: &str, name: &str, growth: Growth) -> alloc::string::String {
        let ctx = HeroBonusContext::of_growth(growth);
        ability_specials_from_core(ab_key, &ctx, &[], &[])
            .into_iter()
            .find(|s| s.name.eq_ignore_ascii_case(name))
            .and_then(|s| s.levels.last().map(ToString::to_string))
            .unwrap_or_else(|| panic!("missing tooltip special {ab_key}.{name}"))
    }

    fn verify_pinned_upgrades_and_tooltip_agreement() {
        let check = |ab: &str, key: &str, lvl: u8, base_g: Growth, up_g: Growth, b: i32, u: i32| {
            let inf = Inflictor::Ability(AbilityId::from_key(ab).expect(ab));
            assert_ne!(b, u);
            assert_eq!(base_g.value(inf, key, Some(lvl)), Some(Dec(b * DEC_SCALE)));
            assert_eq!(up_g.value(inf, key, Some(lvl)), Some(Dec(u * DEC_SCALE)));
            assert_eq!(tooltip_last(ab, key, base_g), b.to_string());
            assert_eq!(tooltip_last(ab, key, up_g), u.to_string());
        };
        let axe = Growth::of_hero(hero_by_suffix("_axe"));
        let axe_tal = Growth {
            learned_talents: Talents { bits: 1 << 7 },
            ..axe
        };
        check("axe_berserkers_call", "radius", 4, axe, axe_tal, 315, 385);

        let pudge = Growth::of_hero(hero_by_suffix("_pudge"));
        check(
            "pudge_rot",
            "rot_radius",
            4,
            pudge,
            Growth {
                has_scepter: true,
                ..pudge
            },
            250,
            450,
        );

        let lc = Growth::of_hero(hero_by_suffix("_legion_commander"));
        check(
            "legion_commander_overwhelming_odds",
            "radius",
            4,
            lc,
            Growth {
                has_shard: true,
                ..lc
            },
            600,
            700,
        );

        let od = Growth::of_hero(hero_by_suffix("_obsidian_destroyer"));
        let eclipse = Inflictor::Ability(
            AbilityId::from_key("obsidian_destroyer_sanity_eclipse").expect("eclipse"),
        );
        let od_aoe = Growth {
            aoe: AoeBonus {
                units: 60,
                fraction: Fixed::ZERO,
                pct: 0,
            },
            ..od
        };
        assert_eq!(
            od.width(eclipse, "radius", Some(3)),
            Some(Fixed::from_int(550))
        );
        assert_eq!(
            od_aoe.width(eclipse, "radius", Some(3)),
            Some(Fixed::from_int(610))
        );
    }

    fn invoker_none_growth() -> Growth {
        let [quas, wex, exort] = dotaoss_core::heroes::invoker::ORBS;
        let unit_id = EntityId::new(1, 1);
        let view = hero_view(
            unit_id,
            hero_by_suffix("_invoker"),
            18,
            Talents::default(),
            HeroUpgrades {
                scepter_blessing: true,
                shard: true,
                ..HeroUpgrades::default()
            },
            vec![
                ability_slot(quas, Some(7)),
                ability_slot(wex, Some(7)),
                ability_slot(exort, Some(5)),
            ],
            vec![LaterFact::AoeBonus {
                unit: unit_id,
                team: Team::Radiant,
                units: Fixed::from_int(75) + Fixed::from_ratio(1, 2),
                pct: 10,
            }],
        );
        Growth::of(&view, unit_id)
    }

    fn verify_invoker_orbs_and_strict_options() {
        let meteor = Inflictor::Ability(AbilityId::from_key("invoker_chaos_meteor").expect("id"));
        let ice_wall = Inflictor::Ability(AbilityId::from_key("invoker_ice_wall").expect("id"));
        let sun_strike = Inflictor::Ability(AbilityId::from_key("invoker_sun_strike").expect("id"));
        let emp = Inflictor::Ability(AbilityId::from_key("invoker_emp").expect("id"));

        // Enemy or unselected Invoker (scepter_option = None) unlocks NO numbered option.
        let g_none = invoker_none_growth();
        assert_eq!((g_none.scepter_option, g_none.shard_option), (None, None));
        assert!(!g_none.has_scepter_unlock("invoker_sun_strike"));
        assert_eq!(
            g_none.value(ice_wall, "wall_width", Some(1)),
            Some(Dec(105_000))
        );
        assert_eq!(
            g_none.value(sun_strike, "cataclysm_count", Some(1)),
            Some(Dec(0))
        );
        assert_eq!(g_none.value(emp, "drag_speed", Some(1)), Some(Dec(0)));
        assert_eq!(
            g_none.value(meteor, "travel_distance", Some(1)),
            Some(Dec(1_410_000))
        );
        assert_eq!(
            g_none.value(ice_wall, "duration", Some(1)),
            Some(Dec(9_000))
        );
        assert_eq!(
            (g_none.aoe.units, g_none.aoe.fraction, g_none.aoe.pct),
            (75, Fixed::from_ratio(1, 2), 10)
        );

        // Rubick with Scepter (scepter_option = None) must not unlock Invoker Scepter options.
        let rubick = Growth {
            hero: Some(hero_by_suffix("_rubick")),
            has_scepter: true,
            has_shard: true,
            ..Growth::default()
        };
        assert_eq!(
            rubick.value(ice_wall, "wall_width", Some(1)),
            Some(Dec(105_000))
        );
        assert_eq!(
            rubick.value(sun_strike, "cataclysm_count", Some(1)),
            Some(Dec(0))
        );
        assert_eq!(rubick.value(emp, "drag_speed", Some(1)), Some(Dec(0)));

        // Choosing an explicit option unlocks only that option.
        let g_opt1 = Growth {
            scepter_option: Some(1),
            ..g_none
        };
        assert!(!g_opt1.has_scepter_unlock("invoker_sun_strike"));
        assert_eq!(
            g_opt1.value(ice_wall, "wall_width", Some(1)),
            Some(Dec(150_000))
        );
        let g_opt3 = Growth {
            scepter_option: Some(3),
            ..g_none
        };
        assert!(g_opt3.has_scepter_unlock("invoker_sun_strike"));
        assert_eq!(
            g_opt3.value(ice_wall, "wall_width", Some(1)),
            Some(Dec(105_000))
        );
        assert_eq!(
            g_opt3.value(sun_strike, "cataclysm_count", Some(1)),
            Some(Dec(2_000))
        );
        let g_shard2 = Growth {
            shard_option: Some(2),
            ..g_none
        };
        assert_eq!(
            g_shard2.value(emp, "drag_speed", Some(1)),
            Some(Dec(125_000))
        );
    }

    fn verify_item_aoe_widening() {
        let item = |key: &str| Inflictor::Item(dotaoss_core::item_by_key(key).expect(key));
        let smoke = item("item_smoke_of_deceit");
        let gem = item("item_gem");
        let starforge = item("item_starforge");
        let dust = item("item_dust");
        let banner = item("item_roshans_banner");
        let stick = item("item_magic_stick");
        let radiance = item("item_radiance");

        assert!(Growth::is_area(smoke, "application_radius"));
        assert!(!Growth::is_area(smoke, "visibility_radius"));
        assert!(Growth::is_area(gem, "active_radius"));
        assert!(!Growth::is_area(gem, "duration"));
        assert!(Growth::is_area(starforge, "impact_radius"));
        assert!(Growth::is_area(dust, "radius"));
        assert!(!Growth::is_area(banner, "radius"));
        assert!(Growth::is_area(stick, "charge_radius"));
        assert!(Growth::is_area(radiance, "aura_radius"));

        let base = Growth::default();
        let wide = Growth {
            aoe: AoeBonus {
                units: 60,
                fraction: Fixed::ZERO,
                pct: 0,
            },
            ..base
        };
        let eq_int = |g: &Growth, of: Inflictor, key: &str, want: i32| {
            assert_eq!(g.width(of, key, Some(1)), Some(Fixed::from_int(want)));
        };
        eq_int(&base, smoke, "application_radius", 1200);
        eq_int(&wide, smoke, "application_radius", 1260);
        eq_int(&base, gem, "active_radius", 300);
        eq_int(&wide, gem, "active_radius", 360);
        eq_int(&base, starforge, "impact_radius", 400);
        eq_int(&wide, starforge, "impact_radius", 460);
        eq_int(&wide, dust, "radius", 1110);
        eq_int(&wide, banner, "radius", 600);
        // OnAttach passive item stays unwidened; Live passive aura widens.
        eq_int(&wide, stick, "charge_radius", 1200);
        eq_int(&wide, radiance, "aura_radius", 710);
    }

    fn verify_caster_in_and_edda_channel() {
        let hammer = AbilityId::from_key("dawnbreaker_celestial_hammer").expect("hammer");
        let db = hero_by_suffix("_dawnbreaker");
        let hidden = hero_unit(
            EntityId::new(10, 1),
            SlotId::of::<0>(),
            db,
            10,
            HeroUpgrades::default(),
            vec![ability_slot(hammer, None)],
        );
        let ranked = hero_unit(
            EntityId::new(11, 1),
            SlotId::of::<1>(),
            db,
            18,
            HeroUpgrades::default(),
            vec![ability_slot(hammer, Some(4))],
        );
        let view = WorldView {
            units: vec![hidden, ranked],
            ..WorldView::default()
        };
        let (growth, level) = Growth::caster_in(&view, Team::Radiant, hammer);
        assert_eq!(level, Some(4));
        assert_eq!(
            growth.value(Inflictor::Ability(hammer), "flare_debuff_duration", level),
            Some(Dec(4_000))
        );

        let base = Growth::default();
        let upheaval =
            Inflictor::Ability(AbilityId::from_key("warlock_upheaval").expect("upheaval"));
        assert_eq!(
            base.value(upheaval, "AbilityChannelTime", Some(4)),
            Some(Dec(16_000))
        );
        assert_eq!(
            base.value(upheaval, "AbilityChannelTime", Some(5)),
            Some(Dec(17_000))
        );
    }

    /// Permanent verification that `Growth` (and `ability_specials_from_core`) matches independent
    /// `dotaoss_core` evaluation across talents, Aghanim's Scepter, Aghanim's Shard, strict numbered
    /// Invoker options, Invoker orbs, ability and item AoE widening, `OnAttach` preservation,
    /// `caster_in` rank preference, and Eldwurm's Edda channel scaling. (Downstream FX, audio
    /// sequel, and rendered aim-circle parity are verified by `gemdota_client` and `gemdota_e2e`.)
    #[test]
    fn values_grow_alike() {
        verify_independent_roster_sweep();
        verify_pinned_upgrades_and_tooltip_agreement();
        verify_invoker_orbs_and_strict_options();
        verify_item_aoe_widening();
        verify_caster_in_and_edda_channel();
    }
}
