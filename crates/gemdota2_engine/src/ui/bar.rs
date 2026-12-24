//! Which entries of a unit's kit have a button on its bar, and which of its effects an icon over it.
use crate::world::Orbs;
use alloc::vec::Vec;
use dotaoss_core::Behavior;
use dotaoss_proto::{AbilityId, AbilityView, EffectView, HeroId, Inflictor, UnitView};

/// The buttons of a bar in their order, each with the slot of the kit it stands for.
pub(super) fn buttons(
    hero: Option<HeroId>,
    kit: &[AbilityView],
) -> impl Iterator<Item = (usize, &AbilityView)> {
    kit.iter().enumerate().filter(move |&(slot, ability)| {
        if is_empty(ability) {
            placeholder(hero, slot).is_some()
        } else {
            ability.visible && !told_by_badge(ability.id)
        }
    })
}

/// Whether a slot waits for an ability: the rules know of none that it holds.
pub(super) fn is_empty(slot: &AbilityView) -> bool {
    dotaoss_core::ability_def(slot.id).is_none()
}

/// Whether the innate badge alone tells of an ability. An innate that works by itself has no button,
/// unless its script asks for a key or keeps it out of the badge.
pub fn told_by_badge(ability: AbilityId) -> bool {
    let Some(def) = dotaoss_core::ability_def(ability) else {
        return false;
    };
    dotaoss_core::is_hero_innate(ability)
        && def.behavior.has(Behavior::PASSIVE)
        && !def.behavior.has(Behavior::FORCE_KEYBIND)
        && !def.behavior.has(Behavior::FORCE_NO_INNATE_UI)
}

/// The ability that the script of `hero` keeps in `slot` until a match puts another there. It does
/// nothing, so that the rules have none of its name.
pub fn placeholder(hero: Option<HeroId>, slot: usize) -> Option<&'static str> {
    let scripted = dotaoss_core::hero_data(hero?)?.abilities;
    let key = *scripted.get(slot)?;
    AbilityId::from_key(key).is_none().then_some(key)
}

/// What the innate badge of a hero tells of, by the script where the rules deal the ability as
/// another one.
pub(super) fn innate_of(hero: HeroId) -> Option<AbilityId> {
    let dealt = dotaoss_core::hero_def(hero)?.innate;
    dealt.or_else(|| {
        let mut scripted = dotaoss_core::hero_data(hero)?.abilities.iter();
        let innate = |key: &&&str| dotaoss_core::ability_data(key).is_some_and(|data| data.innate);
        AbilityId::from_key(scripted.find(innate)?)
    })
}

/// The effects of a unit that have an icon, in their order. The first of its orbs makes room for all
/// that are around it.
pub(super) fn effects<'a>(unit: &'a UnitView, orbs: &Orbs) -> Vec<&'a EffectView> {
    let mut shown = Vec::new();
    let mut around = orbs.around(unit.id);
    for effect in &unit.effects {
        if dotaoss_core::effect_def(effect.id).is_none_or(|def| def.hidden) {
            continue;
        }
        if orb_of(effect).is_none() {
            shown.push(effect);
            continue;
        }
        for &orb in core::mem::take(&mut around) {
            let mut kinds = unit.effects.iter();
            shown.extend(kinds.find(|kind| orb_of(kind) == Some(orb)));
        }
    }
    shown
}

fn orb_of(effect: &EffectView) -> Option<AbilityId> {
    match effect.inflictor {
        Some(Inflictor::Ability(ability)) if Orbs::is_orb(ability) => Some(ability),
        _ => None,
    }
}
