//! What the items of Aghanim do for a hero, by the script of the hero and the values of the rules.
use super::tooltip::{HeroBonusContext, ability_costs, opt_token, upgrade_specials_from_core};
use crate::api::TickRate;
use alloc::{collections::BTreeMap, format, vec::Vec};
use dotaoss_core::{SCEPTER_BONUS, SHARD_BONUS, ability_data, upgrade_option};
use dotaoss_proto::{AbilityId, HeroId, UnitView};
use gemdota_assets::{Aghanim, HeroScriptMeta, ScriptUpgrade};
use gemdota_ui::{Image, SpecialValue, Ui, hud};

/// The scripts of the heroes, and the art of their abilities.
pub(super) struct Upgrades<'a> {
    pub ui: &'a Ui,
    pub scripts: &'a BTreeMap<HeroId, HeroScriptMeta>,
    pub icons: &'a BTreeMap<AbilityId, Image>,
    pub rate: TickRate,
}

/// Whether `owner` shows the Scepter and the Shard as its own. A hero that chooses what an item does
/// has nothing of it until then.
pub(super) fn shown(
    scripts: &BTreeMap<HeroId, HeroScriptMeta>,
    owner: &HeroBonusContext,
) -> (bool, bool) {
    let script = owner.growth.hero.and_then(|hero| scripts.get(&hero));
    let upgrades = script.map_or(&[][..], |script| &script.upgrades);
    let chooses = |aghanim: Aghanim| {
        let mut upgrades = upgrades.iter();
        upgrades.any(|upgrade| upgrade.aghanim == aghanim && option_of(upgrade).is_some())
    };
    let scepter = owner.growth.scepter_option.is_some() || !chooses(Aghanim::Scepter);
    let shard = owner.growth.shard_option.is_some() || !chooses(Aghanim::Shard);
    (
        owner.growth.has_scepter && scepter,
        owner.growth.has_shard && shard,
    )
}

/// The key by which the values of the rules name what an item of Aghanim makes of them.
fn bonus_of(aghanim: Aghanim) -> &'static str {
    match aghanim {
        Aghanim::Scepter => SCEPTER_BONUS,
        Aghanim::Shard => SHARD_BONUS,
    }
}

/// Which of the numbered options brings an upgrade, for a hero that chooses one.
fn option_of(upgrade: &ScriptUpgrade) -> Option<u8> {
    let values = ability_data(&upgrade.ability).map_or(&[][..], |data| data.values);
    let mut bonuses = values.iter().flat_map(|value| value.bonuses);
    let bonus = bonus_of(upgrade.aghanim);
    bonuses.find_map(|(key, _)| upgrade_option(key, bonus).filter(|&option| option > 0))
}

impl Upgrades<'_> {
    /// What the badge tells of `hero`, whose abilities `unit` has.
    pub fn status(
        &self,
        hero: HeroId,
        unit: Option<&UnitView>,
        owner: &HeroBonusContext,
    ) -> hud::AghanimStatus {
        let told = |aghanim| {
            let mut item = self.item(hero, unit, owner, aghanim);
            // The values of an option are told only where it is chosen.
            let options = item.sets.iter_mut().filter(|set| set.choice.is_some());
            for upgrade in options.flat_map(|set| &mut set.upgrades) {
                upgrade.listed.clear();
            }
            item
        };
        hud::AghanimStatus {
            scepter: told(Aghanim::Scepter),
            shard: told(Aghanim::Shard),
        }
    }

    /// What `unit` can choose from, by the numbers of the options.
    pub fn options(
        &self,
        unit: &UnitView,
        owner: &HeroBonusContext,
        aghanim: Aghanim,
    ) -> Vec<(u8, Vec<hud::Upgrade>)> {
        let sets = unit
            .hero
            .map(|hero| self.sets(hero, Some(unit), owner, aghanim));
        let options = sets.into_iter().flatten();
        options
            .filter_map(|(option, upgrades)| Some((option?, upgrades)))
            .collect()
    }

    /// What the shop tells a buyer, which leaves the numbers out. A hero that chooses learns of its options when it has the item.
    pub fn for_buyer(&self, hero: HeroId, aghanim: Aghanim) -> Vec<hud::Upgrade> {
        let owner = HeroBonusContext::of_hero(hero);
        let item = self.item(hero, None, &owner, aghanim);
        let mut upgrades = Vec::new();
        for set in item.sets {
            if set.choice.is_none() {
                upgrades = set.upgrades;
            }
        }
        for upgrade in &mut upgrades {
            upgrade.listed.clear();
            upgrade.mana.clear();
            upgrade.cooldown_tenths.clear();
        }
        upgrades
    }

    fn item(
        &self,
        hero: HeroId,
        unit: Option<&UnitView>,
        owner: &HeroBonusContext,
        aghanim: Aghanim,
    ) -> hud::AghanimItem {
        let (scepter, shard) = shown(self.scripts, owner);
        let (owned, chosen) = match aghanim {
            Aghanim::Scepter => (scepter, owner.growth.scepter_option),
            Aghanim::Shard => (shard, owner.growth.shard_option),
        };
        let sets = self.sets(hero, unit, owner, aghanim);
        let sets = sets.into_iter().map(|(option, upgrades)| hud::UpgradeSet {
            choice: option.map(|option| match chosen {
                None => hud::Choice::Open,
                Some(chosen) if chosen == option => hud::Choice::Chosen,
                Some(_) => hud::Choice::Declined,
            }),
            upgrades,
        });
        hud::AghanimItem {
            owned,
            sets: sets.collect(),
        }
    }

    /// The upgrades of an item by the number of the option that brings them, if it has any.
    fn sets(
        &self,
        hero: HeroId,
        unit: Option<&UnitView>,
        owner: &HeroBonusContext,
        aghanim: Aghanim,
    ) -> Vec<(Option<u8>, Vec<hud::Upgrade>)> {
        let script = self.scripts.get(&hero);
        let scripted = script.map_or(&[][..], |script| &script.upgrades);
        let mut sets: Vec<(Option<u8>, Vec<hud::Upgrade>)> = Vec::new();
        for upgrade in scripted.iter().filter(|upgrade| upgrade.aghanim == aghanim) {
            let Some(told) = self.upgrade(upgrade, unit, owner) else {
                continue;
            };
            let option = option_of(upgrade);
            match sets.iter_mut().find(|(other, _)| *other == option) {
                Some((_, set)) => set.push(told),
                None => sets.push((option, [told].into())),
            }
        }
        sets.sort_by_key(|&(option, _)| option);
        sets
    }

    fn upgrade(
        &self,
        upgrade: &ScriptUpgrade,
        unit: Option<&UnitView>,
        owner: &HeroBonusContext,
    ) -> Option<hud::Upgrade> {
        let key = upgrade.ability.as_str();
        let scepter = upgrade.aghanim == Aghanim::Scepter;
        let bonus = bonus_of(upgrade.aghanim);
        let text = if scepter {
            "scepter_description"
        } else {
            "shard_description"
        };
        // Its values are those of its own option, whichever the hero has chosen.
        let mut owner = *owner;
        let option = option_of(upgrade);
        if scepter {
            owner.growth.scepter_option = option;
        } else {
            owner.growth.shard_option = option;
        }
        let prefix = format!("DOTA_Tooltip_ability_{key}");
        let changed = opt_token(self.ui, &format!("{prefix}_{text}"));
        let changed = changed.filter(|_| !upgrade.granted);
        // An ability that comes with the item is told whole.
        let granted = changed.is_none();
        let description =
            changed.or_else(|| opt_token(self.ui, &format!("{prefix}_Description")))?;
        let specials = upgrade_specials_from_core(key, &owner, scepter);
        let id = AbilityId::from_key(key);
        let held = unit.and_then(|unit| unit.abilities.iter().find(|held| Some(held.id) == id));
        let def = id.and_then(dotaoss_core::ability_def).filter(|_| granted);
        let costs = def.map(|def| ability_costs(def, &owner, self.rate));
        let (mana, cooldown_tenths) = costs.unwrap_or_default();
        let listed = if granted {
            let own = specials.iter().filter(|value| !value.is_cost());
            own.cloned().collect()
        } else {
            changed_values(key, bonus, &specials)
        };
        Some(hud::Upgrade {
            icon: id.and_then(|id| self.icons.get(&id).cloned()),
            name: opt_token(self.ui, &prefix)?,
            description,
            // A spell that has yet to be mixed will be of the first level.
            level: match held {
                Some(held) => held.level.map(u16::from),
                None => option.map(|_| 1),
            },
            listed,
            specials,
            granted,
            mana,
            cooldown_tenths,
        })
    }
}

/// The values of an ability that `bonus` gives or changes.
fn changed_values(ability: &str, bonus: &str, specials: &[SpecialValue]) -> Vec<SpecialValue> {
    let values = ability_data(ability).map_or(&[][..], |data| data.values);
    let changed = values.iter().filter(|value| {
        let mut bonuses = value.bonuses.iter();
        bonuses.any(|(key, _)| upgrade_option(key, bonus).is_some())
    });
    changed
        .filter_map(|value| {
            let mut told = specials.iter();
            told.find(|told| told.name.eq_ignore_ascii_case(value.name))
        })
        .cloned()
        .collect()
}
