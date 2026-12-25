//! What an effect changes about whoever wears it, as the rules of the simulator have it, for the
//! texts that name such a change by a property of the game's modifiers.
use super::tooltip::effect_stat_hundredths;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use dotaoss_core::{
    Buff, EffectStat, ITEMS, ItemDef, Laying, NEUTRAL_ABILITIES, NeutralAbility, OnAttack, Stat,
    effect_stat, item_def, map_of, spell_buff, spell_effect, unit_definition_of_view,
};
use dotaoss_proto::{BarrierKind, EffectView, Fixed, Inflictor, MapId, UnitView};
use gemdota2_ui::SpecialValue;

/// One change, in hundredths, and the properties a text can name it by.
#[derive(Clone, Copy, Debug)]
struct Change {
    names: &'static [&'static str],
    hundredths: i64,
}

/// What an effect is worth. An effect without a table of its own is worth what the row of the item or
/// of the neutral spell that lays it says, and never what that item gives to its bearer.
#[derive(Default)]
pub(super) struct Worth {
    table: Option<EffectStat>,
    row: Vec<Change>,
}

impl Worth {
    /// `level` is that of the ability that laid it, counted from one.
    pub(super) fn of(
        effect: &EffectView,
        wearer: &UnitView,
        laying: &Laying<'_>,
        level: Option<u16>,
    ) -> Self {
        let mut worth = Self::of_rules(effect, wearer, laying, level);
        let shown = wearer.barriers.iter();
        let shown = shown.filter(|barrier| barrier.effect == Some(effect.id));
        worth.row.extend(shown.map(|barrier| Change {
            names: match barrier.kind {
                BarrierKind::All => &["INCOMING_DAMAGE_CONSTANT"],
                BarrierKind::Physical => &["INCOMING_PHYSICAL_DAMAGE_CONSTANT"],
                BarrierKind::Magical => &["INCOMING_SPELL_DAMAGE_CONSTANT"],
            },
            hundredths: i64::from(barrier.remaining) * 100,
        }));
        worth
    }

    fn of_rules(
        effect: &EffectView,
        wearer: &UnitView,
        laying: &Laying<'_>,
        level: Option<u16>,
    ) -> Self {
        if let Some(table) = effect_stat(effect.id, laying) {
            let row = Vec::new();
            return Self {
                table: Some(table),
                row,
            };
        }
        let ranged = is_ranged(wearer);
        if let Some(item) = laid_by_item(effect) {
            let modifier = item.modifiers.iter().find(|row| row.effect == effect.id);
            let Some(modifier) = modifier else {
                let laid = item.on_attack.filter(|laid| laid.effect == effect.id);
                let row = laid.map_or_else(Vec::new, |laid| of_attack(&laid, ranged));
                return Self { table: None, row };
            };
            let buff = modifier.ranged_buff.filter(|_| ranged);
            let mut buff = buff.unwrap_or(modifier.buff);
            if modifier.stacking {
                let stacks = effect.stacks.unwrap_or(1);
                buff = buff.scaled(i32::try_from(stacks).unwrap_or(i32::MAX));
            }
            return Self {
                table: modifier.delta.map(EffectStat::of),
                row: of_buff(&buff, 1),
            };
        }
        let level = level.and_then(|level| u8::try_from(level).ok());
        let spell = laid_by_spell(effect).and_then(spell_buff);
        let row = spell.map_or_else(Vec::new, |buff| of_buff(&buff, level.unwrap_or(1)));
        Self { table: None, row }
    }

    /// The change that `property` stands for in `text`, in hundredths.
    pub(super) fn told(&self, property: &str, text: &str) -> Option<i64> {
        match property {
            "TOOLTIP" | "TOOLTIP2" => self.left_by(text),
            _ => self.named(property),
        }
    }

    fn named(&self, property: &str) -> Option<i64> {
        let table = self.table.as_ref();
        if let Some(change) = table.and_then(|table| effect_stat_hundredths(property, table)) {
            return Some(change);
        }
        let named = self.row.iter().filter(|row| row.names.contains(&property));
        let sum = named.map(|row| row.hundredths).sum::<i64>();
        (sum != 0).then_some(sum)
    }

    /// The one change that `text` names no property for, as it does when the game works the number out
    /// for the text alone.
    fn left_by(&self, text: &str) -> Option<i64> {
        let is_told = |names: &[&str]| names.iter().any(|name| text.contains(name));
        let mut left = self.row.iter().filter(|row| !is_told(row.names));
        let first = left.next()?;
        left.next().is_none().then_some(first.hundredths)
    }
}

/// Whether its attacks fly. What a definition holds that hangs on the map is of buildings alone, which
/// no slow of an attack reaches.
fn is_ranged(unit: &UnitView) -> bool {
    let definition = unit_definition_of_view(map_of(MapId::DOTA), unit);
    definition.is_some_and(|unit| unit.projectile_speed.is_some())
}

/// The item whose row says what the effect does: the one that is told to have laid it, or else the
/// first that lays it.
fn laid_by_item(effect: &EffectView) -> Option<&'static ItemDef> {
    let lays = |item: &&ItemDef| {
        let by_attack = item.on_attack.is_some_and(|laid| laid.effect == effect.id);
        by_attack || item.modifiers.iter().any(|row| row.effect == effect.id)
    };
    let told = match effect.inflictor {
        Some(Inflictor::Item(item)) => item_def(item).filter(lays),
        _ => None,
    };
    told.or_else(|| ITEMS.iter().find(lays))
}

fn laid_by_spell(effect: &EffectView) -> Option<NeutralAbility> {
    let lays = |spell: &NeutralAbility| spell_effect(*spell) == Some(effect.id);
    let told = match effect.inflictor {
        Some(Inflictor::Ability(ability)) => NeutralAbility::of(ability).filter(lays),
        _ => None,
    };
    let mut all = NEUTRAL_ABILITIES.iter().map(|row| row.ability);
    told.or_else(|| all.find(lays))
}

/// How a text can name a change of each stat, and how many hundredths one of it is.
const PROPERTIES: [(Stat, i64, &[&str]); 25] = [
    (Stat::MovePct, 100, &["MOVESPEED_BONUS_PERCENTAGE"]),
    (Stat::MoveFlat, 100, &["MOVESPEED_BONUS_CONSTANT"]),
    (Stat::AttackSpeed, 100, &["ATTACKSPEED_BONUS_CONSTANT"]),
    (Stat::Armor, 100, &["PHYSICAL_ARMOR_BONUS"]),
    (
        Stat::BaseArmorPct,
        100,
        &["PHYSICAL_ARMOR_TOTAL_PERCENTAGE"],
    ),
    (
        Stat::MagicResistPct,
        100,
        &[
            "MAGICAL_RESISTANCE_BONUS",
            "MAGICAL_RESISTANCE_DECREPIFY_UNIQUE",
        ],
    ),
    (Stat::DamagePct, 100, &["BASEDAMAGEOUTGOING_PERCENTAGE"]),
    (Stat::Damage, 100, &["PREATTACK_BONUS_DAMAGE"]),
    (
        Stat::OutgoingPct,
        100,
        &[
            "TOTALDAMAGEOUTGOING_PERCENTAGE",
            "DAMAGEOUTGOING_PERCENTAGE",
        ],
    ),
    (
        Stat::OutgoingAttackPct,
        100,
        &["DAMAGEOUTGOING_PERCENTAGE", "BASEDAMAGEOUTGOING_PERCENTAGE"],
    ),
    (Stat::HpRegen, 10, &["HEALTH_REGEN_CONSTANT"]),
    (Stat::ManaRegen, 1, &["MANA_REGEN_CONSTANT"]),
    (Stat::LifestealPct, 100, &[]),
    (Stat::SpellLifestealPct, 100, &["MAGICAL_LIFESTEAL"]),
    (Stat::MaxHpPct, 100, &["EXTRA_HEALTH_PERCENTAGE"]),
    (Stat::CooldownPct, 100, &["COOLDOWN_PERCENTAGE"]),
    (
        Stat::SlowResistPct,
        100,
        &["SLOW_RESISTANCE_STACKING", "SLOW_RESISTANCE"],
    ),
    (
        Stat::StatusResistPct,
        100,
        &["STATUS_RESISTANCE_STACKING", "STATUS_RESISTANCE"],
    ),
    (
        Stat::IncomingDamagePct,
        100,
        &["INCOMING_DAMAGE_PERCENTAGE"],
    ),
    (
        Stat::RestorationAmpPct,
        100,
        &[
            "RESTORATION_AMPLIFICATION",
            "HEAL_AMPLIFY_PERCENTAGE_TARGET",
        ],
    ),
    (
        Stat::RestorationCutPct,
        -100,
        &[
            "RESTORATION_AMPLIFICATION",
            "HEAL_AMPLIFY_PERCENTAGE_TARGET",
        ],
    ),
    (Stat::SpellAmpPct, 100, &["SPELL_AMPLIFY_PERCENTAGE"]),
    (Stat::AttackRange, 100, &["ATTACK_RANGE_BONUS"]),
    (Stat::EvasionPct, 100, &["EVASION_CONSTANT"]),
    (Stat::CastRangeBonus, 100, &["CAST_RANGE_BONUS"]),
];

fn of_buff(buff: &Buff, level: u8) -> Vec<Change> {
    let changes = PROPERTIES.iter().map(|&(stat, one, names)| Change {
        names,
        hundredths: i64::from(buff.get(stat, level)) * one,
    });
    changes.filter(|change| change.hundredths != 0).collect()
}

/// What the attacks of an item take off whoever they strike.
fn of_attack(laid: &OnAttack, ranged: bool) -> Vec<Change> {
    let by_reach = |near: i32, far: i32| i64::from(if ranged { far } else { near });
    let armor = (i64::from(laid.armor.raw) * 100) >> Fixed::FRAC_BITS;
    let slow = by_reach(laid.slow_pct, laid.ranged_slow_pct);
    let attack_slow = by_reach(laid.attack_slow, laid.ranged_attack_slow);
    let taken: [(&'static [&'static str], i64); 5] = [
        (&["PHYSICAL_ARMOR_BONUS"], armor),
        (&["MOVESPEED_BONUS_PERCENTAGE"], slow * 100),
        (&["ATTACKSPEED_BONUS_CONSTANT"], attack_slow * 100),
        (
            &["RESTORATION_AMPLIFICATION"],
            i64::from(laid.restoration_cut_pct) * 100,
        ),
        (
            &["SPELL_AMPLIFY_PERCENTAGE"],
            i64::from(laid.spell_amp_debuff_pct) * 100,
        ),
    ];
    let mut changes = taken.map(|(names, hundredths)| Change {
        names,
        hundredths: -hundredths,
    });
    let burn = Change {
        names: &[],
        hundredths: i64::from(laid.dps) * 100,
    };
    let told = changes.iter_mut().map(|change| *change).chain([burn]);
    told.filter(|change| change.hundredths != 0).collect()
}

/// A number that no table of the rules has, asked of the script of what laid the effect by the names
/// that a script gives to such numbers.
pub(super) struct Ask<'a> {
    pub change: &'a str,
    pub text: &'a str,
    /// Where the text has the number.
    pub at: usize,
    pub wearer: &'a UnitView,
    pub stacks: Option<u32>,
    pub harmful: bool,
    /// Of the ability that laid it, counted from one.
    pub level: Option<u16>,
}

impl Ask<'_> {
    pub(super) fn of_script(&self, script: &[SpecialValue]) -> Option<String> {
        let share = ["armor_pct_as_strength", "strength_per_armor"];
        let share = self.change.contains("STRENGTH_BONUS").then_some(&share);
        if let Some(share) = share.and_then(|names| self.value(script, names)) {
            let share = i64::from(share.parse::<i32>().ok()?);
            let armor = i64::from(self.wearer.armor.raw).max(0);
            return Some(((armor * share / 100 + 32768) >> Fixed::FRAC_BITS).to_string());
        }
        let is_text_alone = matches!(self.change, "TOOLTIP" | "TOOLTIP2");
        let names = if is_text_alone {
            self.names_by_clause()
        } else {
            let rows = NAMES.iter();
            let mut rows = rows.filter(|row| self.change.contains(row.change));
            let row = rows.find(|row| row.harmful.is_none_or(|harmful| harmful == self.harmful));
            row.map_or(&[][..], |row| row.names)
        };
        let is_counted = is_text_alone || self.change.starts_with("STATS_");
        let count = self.stacks.filter(|_| is_counted);
        let value = self.value(script, names);
        value.or_else(|| count.map(|count| count.to_string()))
    }

    /// What the words around the number are of, when the text names no property for it.
    fn names_by_clause(&self) -> &'static [&'static str] {
        let ends = ['.', ',', ';', '\n'];
        let from = self.text[..self.at].rfind(ends).map_or(0, |at| at + 1);
        let rest = &self.text[self.at..];
        let to = rest.find(ends).map_or(self.text.len(), |at| self.at + at);
        let clause = self.text[from..to].to_ascii_lowercase();
        let mut rows = CLAUSES.iter();
        let row = rows.find(|(words, _)| words.iter().all(|word| clause.contains(word)));
        row.map_or(&[], |(_, names)| names)
    }

    fn value(&self, script: &[SpecialValue], names: &[&str]) -> Option<String> {
        let level = self
            .level
            .and_then(|level| usize::from(level).checked_sub(1));
        let told = |name: &&str| {
            let mut script = script.iter().filter(|value| !is_of_the_cast(&value.name));
            script.find(|value| value.name.to_ascii_lowercase().contains(name))
        };
        let value = names.iter().find_map(told)?;
        let at_level = value.levels.get(level.unwrap_or(0));
        let number = at_level.or(value.levels.last())?;
        Some(number.as_ref().to_string())
    }
}

/// Whether a value is about casting the ability, and not about what it does.
fn is_of_the_cast(name: &str) -> bool {
    let of_the_cast = [
        "duration",
        "cast_point",
        "cast_range",
        "cooldown",
        "mana_cost",
        "should_stack",
        "linkedspecialbonus",
    ];
    let name = name.to_ascii_lowercase();
    name.starts_with("ability") || of_the_cast.contains(&name.as_str())
}

/// The names that scripts give to a change, the most telling first.
struct Names {
    change: &'static str,
    /// For debuffs or for buffs alone.
    harmful: Option<bool>,
    names: &'static [&'static str],
}

const fn names(change: &'static str, names: &'static [&'static str]) -> Names {
    let harmful = None;
    Names {
        change,
        harmful,
        names,
    }
}

const fn of_debuffs(change: &'static str, names: &'static [&'static str]) -> Names {
    let harmful = Some(true);
    Names {
        change,
        harmful,
        names,
    }
}

const NAMES: [Names; 39] = [
    names("STRENGTH_BONUS_PERCENTAGE", &["str_percentage"]),
    names("INTELLECT_BONUS_PERCENTAGE", &["int_bonus_pct"]),
    names("PHYSICAL_ARMOR_PIERCING", &["armor_piercing"]),
    names("BASE_ATTACK_TIME", &["base_attack_time"]),
    names(
        "CAST_RANGE_BONUS_PERCENTAGE",
        &["cast_reduction", "cast_range_pct"],
    ),
    names("CONSTANT_BLOCK", &["damage_block", "block"]),
    names("GOLD_RATE", &["gold_bonus"]),
    names("KNOCKBACK", &["knockback"]),
    names("MISS_PERCENTAGE", &["miss", "blind"]),
    names("PSEUDORANDOM", &["chance_reduce"]),
    names(
        "RESTORATION_AMPLIFICATION",
        &[
            "health_rest",
            "heal_reduction",
            "regen_reduction",
            "heal_amp",
        ],
    ),
    names(
        "HEAL_AMPLIFY",
        &["heal_reduction", "regen_reduction", "heal_amp"],
    ),
    names("TURN_RATE", &["turn_rate"]),
    names(
        "STRENGTH_BONUS",
        &["bonus_strength", "strength_bonus", "strength", "all_stats"],
    ),
    names(
        "AGILITY_BONUS",
        &["bonus_agility", "agi_active", "agility", "all_stats"],
    ),
    names(
        "INTELLECT_BONUS",
        &[
            "bonus_intellect",
            "bonus_intelligence",
            "intellect",
            "all_stats",
        ],
    ),
    names(
        "PHYSICAL_ARMOR_BONUS",
        &[
            "armor_reduction",
            "bonus_armor",
            "armor_bonus",
            "armor_debuff",
            "armor",
        ],
    ),
    names(
        "HEALTH_REGEN_CONSTANT",
        &["bonus_hp_regen", "health_regen", "hp_regen", "regen"],
    ),
    names(
        "HEALTH_REGEN_PERCENTAGE",
        &["hp_regen_pct", "health_regen_pct", "regen_pct", "heal_pct"],
    ),
    names("MANA_REGEN", &["mana_regen_pct", "mana_regen"]),
    of_debuffs(
        "MOVESPEED",
        &[
            "movespeed_slow",
            "movement_slow",
            "move_speed_slow",
            "slow",
            "move_speed",
            "movespeed",
            "ms_steal",
            "speed",
        ],
    ),
    names(
        "MOVESPEED",
        &[
            "bonus_move_speed",
            "bonus_movespeed",
            "bonus_speed",
            "movespeed_bonus",
            "move_speed",
            "movespeed",
            "bonus_movement",
            "haste",
            "speed",
        ],
    ),
    of_debuffs(
        "ATTACKSPEED",
        &[
            "attack_speed_slow",
            "attackspeed_slow",
            "attack_slow",
            "attack_speed",
            "attackspeed",
        ],
    ),
    names(
        "ATTACKSPEED",
        &[
            "bonus_attack_speed",
            "bonus_attackspeed",
            "attack_speed",
            "attackspeed",
            "bonus_as",
        ],
    ),
    names("SPELL_AMPLIFY", &["spell_amp", "bonus_spell_amp"]),
    names("INCOMING_DAMAGE_CONSTANT", &["barrier", "shield"]),
    of_debuffs(
        "INCOMING_DAMAGE_PERCENTAGE",
        &[
            "incoming_damage",
            "spell_vulnerability",
            "spell_amp",
            "damage_reduction",
            "bonus_damage",
            "damage_pct",
            "damage",
        ],
    ),
    names("INCOMING_SPELL_DAMAGE_CONSTANT", &["barrier", "shield"]),
    names("INCOMING_PHYSICAL_DAMAGE_CONSTANT", &["barrier", "shield"]),
    names(
        "DAMAGE",
        &[
            "incoming_damage",
            "damage_reduction",
            "bonus_damage",
            "damage_pct",
            "damage",
        ],
    ),
    names(
        "MAGICAL_RESISTANCE",
        &["magic_resist", "magical_resist", "bonus_magic"],
    ),
    names("STATUS_RESISTANCE_CASTER", &["debuff_amp"]),
    names("STATUS_RESISTANCE", &["status_resist"]),
    names("SLOW_RESISTANCE", &["slow_resist"]),
    names("EVASION", &["evasion"]),
    names("RANGE", &["range"]),
    names("COOLDOWN", &["cooldown"]),
    names("HEALTH", &["health", "hp"]),
    names("MANA", &["mana"]),
];

/// The names to ask by when a clause has all of the words.
const CLAUSES: [(&[&str], &[&str]); 19] = [
    (&["less spell damage"], &["spell_amp_debuff"]),
    (&["magic", "resistance"], &["magic_resistance_pct"]),
    (&["chance"], &["chance_pct"]),
    (&["stunned"], &["stun_duration"]),
    (&["within", "range"], &["visibility_radius"]),
    (
        &["damage", "per second"],
        &["damage_per_second", "burn_damage", "dps", "damage"],
    ),
    (
        &["damage"],
        &["damage_per_second", "bonus_damage", "damage"],
    ),
    (&["armor"], &["bonus_armor", "armor_reduction", "armor"]),
    (&["slow"], &["slow", "move_speed", "movespeed", "speed"]),
    (
        &["movement speed"],
        &["slow", "move_speed", "movespeed", "speed"],
    ),
    (
        &["move speed"],
        &["slow", "move_speed", "movespeed", "speed"],
    ),
    (&["attack speed"], &["attack_speed", "attackspeed"]),
    (&["block"], &["block", "barrier", "shield"]),
    (&["barrier"], &["block", "barrier", "shield"]),
    (&["shield"], &["block", "barrier", "shield"]),
    (&["health"], &["hp_regen", "health_regen", "heal", "health"]),
    (&["regen"], &["hp_regen", "health_regen", "heal", "health"]),
    (&["heal"], &["hp_regen", "health_regen", "heal", "health"]),
    (&["mana"], &["mana_regen", "mana"]),
];
