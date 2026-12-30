//! Single zero-float evaluator for ability and item values across tooltips, audio, FX, aim
//! preview, sight estimation, and latched unit offsets.

use alloc::vec::Vec;
use dotaoss_core::{
    AbilityData, AbilityValue, AoeBonus, AoeRead, Bonus, Dec, HERO_LEVELUP, SCEPTER_BONUS,
    SHARD_BONUS, upgrade_option,
};
use dotaoss_proto::{
    AbilityId, EntityId, Fixed, HeroId, Inflictor, LaterFact, PlayerView, Talents, UnitView,
    WorldView,
};

/// Scale factor converting whole world units to `dotaoss_core::Dec` thousandths.
const DEC_SCALE: i32 = 1_000;
/// Thousandths representing 100% when combining `Bonus::Percent` with `Bonus::HeroLevels`.
const PERCENT_DENOM: i64 = 100_000;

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
    #[must_use]
    pub fn holds_bonus(&self, key: &str) -> bool {
        if key == HERO_LEVELUP {
            return false;
        }
        if let Some(opt) = upgrade_option(key, SCEPTER_BONUS) {
            return self.has_scepter
                && (opt == 0 || self.scepter_option.is_none_or(|chosen| chosen == opt));
        }
        if let Some(opt) = upgrade_option(key, SHARD_BONUS) {
            return self.has_shard
                && (opt == 0 || self.shard_option.is_none_or(|chosen| chosen == opt));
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

    /// Whether `name` on `of` is marked `affected_by_aoe_increase` in the ability scripts.
    #[must_use]
    pub fn is_area(of: Inflictor, name: &str) -> bool {
        let Inflictor::Ability(ability) = of else {
            return false;
        };
        ability
            .key()
            .is_some_and(|key| dotaoss_core::is_aoe_value(key, name))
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
    /// [`AoeBonus::widen`] when the script marks the value `affected_by_aoe_increase` and its
    /// [`AoeRead`] is not [`AoeRead::OnAttach`].
    #[must_use]
    pub fn width(&self, of: Inflictor, name: &str, level: Option<u8>) -> Option<Fixed> {
        let dec = self.value(of, name, level)?;
        if let Inflictor::Ability(ability) = of
            && Self::is_area(of, name)
            && dotaoss_core::ability_read(ability) != AoeRead::OnAttach
            && self.aoe != AoeBonus::default()
        {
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
            "AbilityChannelTime" => {
                let idx = pick_index(level, data.channel.len())?;
                Some(Dec(data.channel[idx].0.min(i32::MAX as u32) as i32))
            }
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

fn pick_index(level: Option<u8>, len: usize) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(usize::from(level.unwrap_or(1).max(1) - 1).min(last))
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
    use crate::ui::HeroBonusContext;
    use alloc::vec;
    use dotaoss_proto::{
        AbilityView, Aim, HeroUpgrades, OwnPlayerView, PlayerView, SlotId, TalentView, Team,
        UnitKind, UnitUpgrades,
    };

    fn ability_slot(id: AbilityId, level: u8) -> AbilityView {
        AbilityView {
            id,
            level: Some(level),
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

    #[derive(Default)]
    struct SweepCounts {
        talents: usize,
        scepter: usize,
        shard: usize,
        aoe: usize,
        on_attach: usize,
    }

    fn check_ability_values(
        ab_key: &str,
        bonus_ctx: &HeroBonusContext,
        growth: &Growth,
        counts: &mut SweepCounts,
    ) {
        let (Some(ab_id), Some(ab_data)) = (
            AbilityId::from_key(ab_key),
            dotaoss_core::ability_data(ab_key),
        ) else {
            return;
        };
        let inf = Inflictor::Ability(ab_id);
        for val in ab_data.values {
            if val.levels.is_empty() {
                continue;
            }
            let got = growth
                .value(inf, val.name, Some(1))
                .expect("value present in Growth");
            assert_eq!(
                got,
                bonus_ctx.value(val, 0),
                "{ab_key}.{} tooltip vs Growth",
                val.name
            );
            for &(bkey, _) in val.bonuses {
                if upgrade_option(bkey, SCEPTER_BONUS).is_some() {
                    counts.scepter += 1;
                } else if upgrade_option(bkey, SHARD_BONUS).is_some() {
                    counts.shard += 1;
                } else if bkey != HERO_LEVELUP {
                    counts.talents += 1;
                }
            }
            if val.aoe {
                let width = growth.width(inf, val.name, Some(1)).expect("width");
                if dotaoss_core::ability_read(ab_id) == AoeRead::OnAttach {
                    assert_eq!(width, Fixed::from_ratio(got.0, DEC_SCALE));
                    counts.on_attach += 1;
                } else {
                    assert_eq!(width, growth.aoe.widen(got.trunc()));
                    counts.aoe += 1;
                }
            }
        }
    }

    fn verify_all_heroes_match_tooltip_and_aoe() {
        let mut counts = SweepCounts::default();
        let aoe = AoeBonus {
            units: 40,
            fraction: Fixed::ZERO,
            pct: 10,
        };
        for hdef in &dotaoss_core::HEROES {
            let Some(hdata) = dotaoss_core::hero_data(hdef.id) else {
                continue;
            };
            let bonus_ctx = HeroBonusContext {
                hero: Some(hdef.id),
                hero_level: 25,
                learned_talents: Talents { bits: u8::MAX },
                has_scepter: true,
                has_shard: true,
                scepter_option: None,
                shard_option: None,
                cast_rates: None,
            };
            let growth = Growth {
                aoe,
                ..bonus_ctx.growth()
            };
            for &ab_key in hdata.abilities.iter() {
                check_ability_values(ab_key, &bonus_ctx, &growth, &mut counts);
            }
        }
        assert!(counts.talents > 100);
        assert!(counts.scepter > 50);
        assert!(counts.shard > 50);
        assert!(counts.aoe > 30);
        assert!(counts.on_attach > 0);
    }

    fn invoker_id() -> HeroId {
        dotaoss_core::HEROES
            .iter()
            .find(|h| h.key.ends_with("_invoker"))
            .expect("invoker hero")
            .id
    }

    fn verify_invoker_orbs_and_aoe() {
        let [quas, wex, exort] = dotaoss_core::heroes::invoker::ORBS;
        let meteor = Inflictor::Ability(AbilityId::from_key("invoker_chaos_meteor").expect("id"));
        let ice_wall = Inflictor::Ability(AbilityId::from_key("invoker_ice_wall").expect("id"));
        let unit_id = EntityId::new(1, 1);
        let view = hero_view(
            unit_id,
            invoker_id(),
            18,
            Talents::default(),
            HeroUpgrades {
                scepter_blessing: true,
                scepter_option: 0,
                ..HeroUpgrades::default()
            },
            vec![
                ability_slot(quas, 7),
                ability_slot(wex, 7),
                ability_slot(exort, 5),
            ],
            vec![LaterFact::AoeBonus {
                unit: unit_id,
                team: Team::Radiant,
                units: Fixed::from_int(75) + Fixed::from_ratio(1, 2),
                pct: 10,
            }],
        );
        let growth = Growth::of(&view, unit_id);
        assert!(!growth.has_scepter_unlock("invoker_sun_strike"));
        assert_eq!(
            growth.value(meteor, "travel_distance", Some(1)),
            Some(Dec(1_410_000))
        );
        assert_eq!(
            growth.value(ice_wall, "duration", Some(1)),
            Some(Dec(9_000))
        );
        assert_eq!(growth.aoe.units, 75);
        assert_eq!(growth.aoe.fraction, Fixed::from_ratio(1, 2));
        assert_eq!(growth.aoe.pct, 10);
    }

    fn verify_invoker_scepter_options() {
        let [quas, wex, exort] = dotaoss_core::heroes::invoker::ORBS;
        let ice_wall = Inflictor::Ability(AbilityId::from_key("invoker_ice_wall").expect("id"));
        let sun_strike = "invoker_sun_strike";
        let unit_id = EntityId::new(1, 1);
        let with_opt = |opt| {
            let view = hero_view(
                unit_id,
                invoker_id(),
                18,
                Talents::default(),
                HeroUpgrades {
                    scepter_blessing: true,
                    scepter_option: opt,
                    ..HeroUpgrades::default()
                },
                vec![
                    ability_slot(quas, 1),
                    ability_slot(wex, 1),
                    ability_slot(exort, 1),
                ],
                Vec::new(),
            );
            Growth::of(&view, unit_id)
        };
        let g_opt3 = with_opt(3);
        assert!(g_opt3.has_scepter_unlock(sun_strike));
        // Option 3 (Exort) must NOT activate Option 1 (Quas) Ice Wall width bonus (+45).
        assert_eq!(
            g_opt3.value(ice_wall, "wall_width", Some(1)),
            Some(Dec(105_000))
        );

        let g_opt1 = with_opt(1);
        assert!(!g_opt1.has_scepter_unlock(sun_strike));
        assert_eq!(
            g_opt1.value(ice_wall, "wall_width", Some(1)),
            Some(Dec(150_000))
        );
    }

    /// Permanent verification that tooltips, audio, FX, and aim evaluate identical values across
    /// talents, Aghanim's Scepter, Aghanim's Shard, numbered options, Invoker orbs, and AoE bonus.
    #[test]
    fn values_grow_alike() {
        verify_all_heroes_match_tooltip_and_aoe();
        verify_invoker_orbs_and_aoe();
        verify_invoker_scepter_options();
    }
}
