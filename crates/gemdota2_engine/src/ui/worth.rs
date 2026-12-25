//! What an effect changes about whoever wears it, as the rules of the simulator have it, for the
//! texts that name such a change by a property of the game's modifiers.
use super::tooltip::effect_stat_hundredths;
use alloc::string::String;
use alloc::vec::Vec;
use dotaoss_core::{
    Buff, EffectStat, ITEMS, ItemDef, Laying, NEUTRAL_ABILITIES, NeutralAbility, OnAttack, Stat,
    effect_stat, item_def, map_of, spell_buff, spell_effect, unit_definition_of_view,
};
use dotaoss_proto::{
    Attribute, Attributes, BarrierKind, EffectView, Fixed, Inflictor, MapId, UnitView,
};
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
    /// The table of the same effect at its fullest: whatever is nought here the effect never changes.
    fullest: Option<EffectStat>,
    row: Vec<Change>,
}

/// What the rules know of one change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Told {
    Hundredths(i64),
    /// The effect can change it, and now does not.
    Nought,
    /// The rules know the effect, and nothing of it changing this.
    Never,
    Unknown,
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
                fullest: effect_stat(effect.id, &fullest(laying)),
                row,
            };
        }
        let ranged = is_ranged(wearer);
        if let Some(item) = laid_by_item(effect) {
            let modifier = item.modifiers.iter().find(|row| row.effect == effect.id);
            let Some(modifier) = modifier else {
                let laid = item.on_attack.filter(|laid| laid.effect == effect.id);
                let row = laid.map_or_else(Vec::new, |laid| of_attack(&laid, ranged));
                return Self {
                    row,
                    ..Self::default()
                };
            };
            let buff = modifier.ranged_buff.filter(|_| ranged);
            let mut buff = buff.unwrap_or(modifier.buff);
            if modifier.stacking {
                let stacks = effect.stacks.unwrap_or(1);
                buff = buff.scaled(i32::try_from(stacks).unwrap_or(i32::MAX));
            }
            return Self {
                table: modifier.delta.map(EffectStat::of),
                fullest: None,
                row: of_buff(&buff, 1),
            };
        }
        let level = level.and_then(|level| u8::try_from(level).ok());
        let spell = laid_by_spell(effect).and_then(spell_buff);
        let row = spell.map_or_else(Vec::new, |buff| of_buff(&buff, level.unwrap_or(1)));
        Self {
            row,
            ..Self::default()
        }
    }

    /// The change that `property` stands for in `text`.
    pub(super) fn told(&self, property: &str, text: &str) -> Told {
        let named = match property {
            "TOOLTIP" | "TOOLTIP2" => {
                return self.left_by(text).map_or(Told::Unknown, Told::Hundredths);
            }
            _ => self.named(property),
        };
        let of = |table: &Option<EffectStat>| {
            let table = table.as_ref()?;
            effect_stat_hundredths(property, table)
        };
        match (named, of(&self.table), of(&self.fullest)) {
            (Some(change), ..) => Told::Hundredths(change),
            (None, Some(_), Some(fullest)) if fullest != 0 => Told::Nought,
            (None, Some(_), _) => Told::Never,
            _ => Told::Unknown,
        }
    }

    fn named(&self, property: &str) -> Option<i64> {
        let table = self.table.as_ref();
        let change = table.and_then(|table| effect_stat_hundredths(property, table));
        if let Some(change) = change.filter(|&change| change != 0) {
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

/// The same laying with everything a change can grow with at its most.
fn fullest<'a>(laying: &Laying<'a>) -> Laying<'a> {
    let plenty = Fixed::from_int(100);
    let of_each = Attributes {
        strength: plenty,
        agility: plenty,
        intelligence: plenty,
    };
    laying
        .with_stacks(laying.stacks.max(20))
        .with_wearer_mana(Fixed::ONE, plenty)
        .with_wearer_health(Fixed::from_ratio(1, 2))
        .with_wearer_attributes(of_each, Some(Attribute::Strength))
        .with_age(0, 0)
        .with_wearer_strength(1000)
        .with_wearer_base_agility(plenty)
        .with_wearer_armor(plenty)
        .with_caster_agility(100)
        .with_caster_level(30)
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
        (
            &["ATTACKSPEED_BONUS_CONSTANT", "ATTACKSPEED_PERCENTAGE"],
            attack_slow * 100,
        ),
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

/// A number that the rules do not have, asked of the script of what laid the effect. Only a value whose
/// whole name says that it is this very change is taken: a script has the times, the reaches and the
/// paces of the same ability under names much alike.
pub(super) struct Ask<'a> {
    pub change: &'a str,
    /// The text up to the number, and after it.
    pub around: (&'a str, &'a str),
    /// The words of the name of the effect, which a script can put before its own.
    pub effect: &'a str,
    pub harmful: bool,
    /// Whether the text has the number whole.
    pub is_whole: bool,
    /// Whether the effect wears a count, by which its script gives what one of them is worth.
    pub is_counted: bool,
    /// Of the ability that laid it, counted from one.
    pub level: Option<u16>,
}

impl Ask<'_> {
    pub(super) fn of_script(&self, script: &[SpecialValue]) -> Option<String> {
        let is_most = |value: &SpecialValue| {
            let mut names = self.without_own_words(&value.name);
            names.any(|name| name == "max_stacks") && !is_nought(value)
        };
        if self.is_counted || script.iter().any(is_most) {
            return None;
        }
        let number = match self.change {
            "TOOLTIP" | "TOOLTIP2" => self.by_words(script),
            change => {
                let rows = NAMES.iter().filter(|row| row.change == change);
                let mut rows = rows.filter(|row| row.harmful.is_none_or(|of| of == self.harmful));
                rows.find_map(|row| self.value(script, row.names))
            }
        }??;
        let is_broken = number.contains('.');
        // A part of a whole is not what the script means by a number that the text has whole, and a
        // speed that the text has in tenths is one that comes back while the effect lasts.
        let is_worked_out = match self.is_whole {
            true => is_broken,
            false => self.change.contains("SPEED") && !is_broken,
        };
        (!is_worked_out).then_some(number)
    }

    /// Whether a number of the rules is that of the stacks alone, where the script has one to begin with
    /// as well (`base_armor` beside `armor_per_stack`), which the rules know nothing of.
    pub(super) fn is_of_stacks_alone(
        &self,
        hundredths: i64,
        stacks: i64,
        script: &[SpecialValue],
    ) -> bool {
        let with_base = |value: &&SpecialValue| {
            let of = value.name.strip_suffix("_per_stack");
            let is_base =
                |other: &SpecialValue| other.name.strip_prefix("base_") == of && !is_nought(other);
            of.is_some() && script.iter().any(is_base)
        };
        let mut shares = script.iter().filter(with_base);
        shares.any(|share| {
            let share = self.at_level(share);
            // What cannot be weighed for want of the level is in doubt as well.
            let share = share.and_then(|number| in_hundredths(&number));
            share.is_none_or(|share| share * stacks == hundredths.abs())
        })
    }

    /// For a text that names no property, by the words on both sides of the number.
    fn by_words(&self, script: &[SpecialValue]) -> Option<Option<String>> {
        let (before, after) = self.around;
        let after = after.trim_start_matches(['%', ' ']);
        let is_said = |row: &&Clause| before.ends_with(row.before) && after.starts_with(row.after);
        let mut rows = CLAUSES.iter().filter(is_said);
        rows.find_map(|row| self.value(script, row.names))
    }

    /// The number under any of the names. Nothing stands inside when they do not agree on one.
    fn value(&self, script: &[SpecialValue], names: &[&str]) -> Option<Option<String>> {
        let is_share = self.around.1.starts_with("%%");
        let is_named = |value: &&SpecialValue| {
            let is_of_share = without_unit(&value.name) != value.name.as_ref();
            let mut own = self.without_own_words(&value.name);
            (is_share || !is_of_share)
                && own.any(|name| names.contains(&name))
                && !is_per_stack(script, value)
        };
        let mut found = script
            .iter()
            .filter(is_named)
            .map(|value| self.at_level(value));
        let first = found.next()?;
        let is_one = found.all(|other| other == first);
        Some(first.filter(|_| is_one))
    }

    /// The name of a value, without its unit, and then without each more of the words before it that
    /// are of the name of the effect.
    fn without_own_words<'n>(&self, name: &'n str) -> impl Iterator<Item = &'n str> {
        let is_own = |word: &str| self.effect.split('_').any(|own| own == word);
        core::iter::successors(Some(without_unit(name)), move |name| {
            let (word, rest) = name.split_once('_')?;
            is_own(word).then_some(rest)
        })
    }

    /// The number at the level of what laid the effect: for a level that is not known, only the number
    /// that all of them share. Its sign is the script's own business.
    fn at_level(&self, value: &SpecialValue) -> Option<String> {
        let (first, rest) = value.levels.split_first()?;
        let level = self
            .level
            .and_then(|level| usize::from(level).checked_sub(1));
        let number = match level {
            Some(level) => value.levels.get(level).or(rest.last()).unwrap_or(first),
            None if rest.iter().all(|other| other == first) => first,
            None => return None,
        };
        Some(number.trim_start_matches('-').into())
    }
}

/// A number without a sign, as a script writes it.
fn in_hundredths(number: &str) -> Option<i64> {
    let (whole, part) = number.split_once('.').unwrap_or((number, ""));
    let part = part.bytes().chain(*b"00").take(2);
    let part = part.map(|digit| i64::from(digit.wrapping_sub(b'0')));
    let whole: i64 = whole.parse().ok()?;
    Some(part.fold(whole, |number, digit| number * 10 + digit))
}

fn without_unit(name: &str) -> &str {
    let units = ["_pct", "_percent", "_percentage"];
    let bare = units.iter().find_map(|unit| name.strip_suffix(unit));
    bare.unwrap_or(name)
}

/// Whether the script has another number for each stack of the same thing, as with the armor of Culling
/// Blade: which of the two an effect is of, their names do not say.
fn is_per_stack(script: &[SpecialValue], value: &SpecialValue) -> bool {
    script.iter().any(|other| {
        let of = other.name.strip_suffix("_per_stack");
        let is_same = of.is_some_and(|of| value.name.split('_').any(|word| word == of));
        is_same && !is_nought(other)
    })
}

fn is_nought(value: &SpecialValue) -> bool {
    value.levels.iter().all(|number| number.as_ref() == "0")
}

/// The names that a script gives to one change. Each is here because build 7029 was seen to print the
/// value under it for that change, and none stands for what only sounds like it.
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

/// For a change with several rows the first that a script has a name of tells it: one ability can slow
/// others and hasten its owner.
const NAMES: [Names; 33] = [
    of_debuffs(
        "MOVESPEED_BONUS_PERCENTAGE",
        &[
            "slow",
            "move_slow",
            "strike_move_slow",
            "movement_slow",
            "movespeed_slow",
            "slow_movement_speed",
            "movement_speed_reduction",
        ],
    ),
    names(
        "MOVESPEED_BONUS_PERCENTAGE",
        &[
            "haste",
            "bonus_movement",
            "bonus_movement_speed",
            "bonus_movement_speeed",
            "bonus_movespeed",
            "bonus_move_speed",
            "speed_bonus",
            "movespeed",
            "move_speed",
            "movement_speed",
            "movement_speed_reduction",
            "active_move_speed_penalty",
        ],
    ),
    names("MOVESPEED_BONUS_CONSTANT", &["ms_steal"]),
    names("MOVESPEED_ABSOLUTE_MIN", &["speed_boost"]),
    of_debuffs("ATTACKSPEED_BONUS_CONSTANT", &["attack_slow"]),
    names(
        "ATTACKSPEED_BONUS_CONSTANT",
        &["attack_speed", "bonus_attack_speed"],
    ),
    names(
        "PHYSICAL_ARMOR_BONUS",
        &[
            "bonus_armor",
            "armor_bonus",
            "armor_reduction",
            "negative_armor",
        ],
    ),
    names("HEALTH_REGEN_CONSTANT", &["aura_health_regen"]),
    names(
        "HEALTH_REGEN_CONSTANT",
        &[
            "health_regen",
            "bonus_health_regen",
            "bonus_regen",
            "regen_steal",
            "soul_heal_amount",
        ],
    ),
    names("HEALTH_REGEN_PERCENTAGE", &["health_regen"]),
    names("MANA_REGEN_TOTAL_PERCENTAGE", &["mana_regen"]),
    names("STATS_STRENGTH_BONUS", &["bonus_strength"]),
    names("STATS_STRENGTH_BONUS_PERCENTAGE", &["str"]),
    names("STATS_AGILITY_BONUS", &["bonus_agi_active"]),
    names("EXTRA_HEALTH_BONUS", &["bonus_hp", "health_gain"]),
    names("PREATTACK_BONUS_DAMAGE", &["bonus_damage"]),
    of_debuffs("BASEDAMAGEOUTGOING_PERCENTAGE", &["damage_reduction"]),
    names("BASEDAMAGEOUTGOING_PERCENTAGE", &["damage"]),
    names("DAMAGEOUTGOING_PERCENTAGE", &["damage_reduction"]),
    names(
        "INCOMING_DAMAGE_PERCENTAGE",
        &["spell_vulnerability", "spell_amp", "target_damage_amp"],
    ),
    names(
        "INCOMING_PHYSICAL_DAMAGE_PERCENTAGE",
        &["bonus_physical_damage"],
    ),
    names("MISS_PERCENTAGE", &["miss_chance", "miss_rate", "blind"]),
    names("SLOW_RESISTANCE_STACKING", &["bonus_slow_resistance"]),
    names("STATUS_RESISTANCE_STACKING", &["status_resistance"]),
    names("STATUS_RESISTANCE_CASTER", &["debuff_amp"]),
    names(
        "MAGICAL_RESISTANCE_DECREPIFY_UNIQUE",
        &["extra_spell_damage"],
    ),
    names("SPELL_AMPLIFY_PERCENTAGE", &["spell_amp"]),
    names("RESTORATION_AMPLIFICATION", &["health_rest_steal"]),
    names(
        "CAST_RANGE_BONUS_PERCENTAGE",
        &["cast_reduction", "range_reduction"],
    ),
    names("ATTACK_RANGE_BONUS_PERCENTAGE", &["range_reduction"]),
    names("BASE_ATTACK_TIME_CONSTANT", &["base_attack_time"]),
    names("MANACOST_PERCENTAGE_STACKING", &["mana_cost_reduction"]),
    names("PSEUDORANDOM_BONUS", &["chance_reduce"]),
];

/// The words that a text without a property has around its number, and the names a script has for it.
/// A language that has other words shows the name of the effect alone.
struct Clause {
    before: &'static str,
    after: &'static str,
    names: &'static [&'static str],
}

const fn after(after: &'static str, names: &'static [&'static str]) -> Clause {
    let before = "";
    Clause {
        before,
        after,
        names,
    }
}

const fn before(before: &'static str, names: &'static [&'static str]) -> Clause {
    let after = "";
    Clause {
        before,
        after,
        names,
    }
}

const CLAUSES: [Clause; 15] = [
    after("damage per second", &["damage_per_second"]),
    after("damage every second", &["burn_per_second"]),
    after("mana per second", &["mana_per_second"]),
    after("health per second", &["health_drain_per_second"]),
    after("bonus damage, disable", &["bonus_damage"]),
    after("less spell damage", &["spell_amp_debuff"]),
    after("reduced damage", &["damage_reduction"]),
    after("cleave damage", &["cleave_damage"]),
    after("range of an enemy", &["visibility_radius"]),
    after("of all damage to linked units", &["damage_share"]),
    before("lifestealing ", &["lifesteal"]),
    before("Reducing base armor by ", &["armor_reduction"]),
    before("Slowed by ", &["slow"]),
    before("Stunned for ", &["stun_duration"]),
    before("chance at ", &["chance"]),
];

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{string::ToString, sync::Arc};

    fn script(values: &[(&str, &str)]) -> Vec<SpecialValue> {
        let values = values.iter().map(|&(name, levels)| SpecialValue {
            name: Arc::from(name),
            levels: levels.split(' ').map(Arc::from).collect(),
        });
        values.collect()
    }

    /// The number of `change` in a text that says `%d…%` before `after`, for a debuff.
    fn told(change: &str, after: &str, level: Option<u16>, values: &[(&str, &str)]) -> String {
        let ask = Ask {
            change,
            around: ("", after),
            effect: "item_test_blade_slow",
            harmful: true,
            is_whole: true,
            is_counted: false,
            level,
        };
        let number = ask.of_script(&script(values));
        number.unwrap_or_else(|| "alone".to_string())
    }

    const SLOWED: &str = "MOVESPEED_BONUS_PERCENTAGE";

    #[test]
    fn a_value_that_only_sounds_like_the_change_is_never_its_number() {
        for name in [
            "slow_duration",
            "movement_slow_duration",
            "slow_radius",
            "slow_aoe",
            "slow_rate",
            "slow_interval",
            "slow_resistance",
            "slow_per_stack",
            "speed",
            "projectile_speed",
            "missile_speed",
            "gush_movement_speed",
            "attack_speed",
            "movespeed_slow_min",
            "movement_slow_tooltip",
        ] {
            let number = told(SLOWED, "%%.", Some(1), &[(name, "7")]);
            assert_eq!(number, "alone", "{name}");
        }
    }

    #[test]
    fn the_value_named_for_the_change_is_its_number_without_a_sign() {
        let gush = [
            ("movement_speed", "-40"),
            ("projectile_speed", "2500"),
            ("negative_armor", "3 4 5 6"),
        ];
        assert_eq!(told(SLOWED, "%%.", Some(1), &gush), "40");
        assert_eq!(told("PHYSICAL_ARMOR_BONUS", ".", Some(3), &gush), "5");
        assert_eq!(told(SLOWED, "%%.", Some(1), &[("move_slow_pct", "0")]), "0");
        assert_eq!(told(SLOWED, "%%.", Some(1), &[("blade_slow", "9")]), "9");
    }

    #[test]
    fn a_number_that_is_in_doubt_is_not_told() {
        let two = [("move_slow", "10"), ("movespeed_slow", "20")];
        assert_eq!(told(SLOWED, "%%.", Some(1), &two), "alone");
        let by_level = [("slow", "10 20")];
        assert_eq!(told(SLOWED, "%%.", None, &by_level), "alone");
        assert_eq!(told(SLOWED, "%%.", None, &[("slow", "10")]), "10");
        let counted = [("slow", "10"), ("max_stacks", "5")];
        assert_eq!(told(SLOWED, "%%.", Some(1), &counted), "alone");
        // The text has it whole, so it is not the half of a point that the script has.
        assert_eq!(told(SLOWED, "%%.", Some(1), &[("slow", "0.5")]), "alone");
        // A share is not told where the text has points.
        assert_eq!(told(SLOWED, ".", Some(1), &[("slow_pct", "10")]), "alone");
    }

    #[test]
    fn a_number_of_the_stacks_alone_is_in_doubt_where_the_script_has_one_to_begin_with() {
        let ask = Ask {
            change: "PHYSICAL_ARMOR_BONUS",
            around: ("", "."),
            effect: "test_goo",
            harmful: true,
            is_whole: true,
            is_counted: true,
            level: Some(2),
        };
        let goo = script(&[("base_armor", "1"), ("armor_per_stack", "1.5 2.5")]);
        assert!(ask.is_of_stacks_alone(-750, 3, &goo));
        // This one has the first as well.
        assert!(!ask.is_of_stacks_alone(-850, 3, &goo));
        let without = script(&[("armor_per_stack", "1.5 2.5")]);
        assert!(!ask.is_of_stacks_alone(-750, 3, &without));
    }
}
