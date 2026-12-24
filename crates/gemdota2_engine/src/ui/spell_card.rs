//! The card of the spells that a hero mixes from its orbs.
use super::{HudPress, MatchHud, tooltip::opt_token};
use crate::api::AbilityKeybind;
use alloc::{format, vec::Vec};
use dotaoss_core::draft_bundle;
use dotaoss_core::heroes::invoker::{ORBS, recipe};
use dotaoss_proto::{AbilityId, UnitView};
use gemdota2_ui::{ActionId, PlayerText, UiText, hud};

const TOGGLE_KEY: u32 = (1 << 18) + 448;
const TOGGLE_NAMES_KEY: u32 = TOGGLE_KEY + 1;
/// The column of a spell with an orb of each kind.
const MIDDLE: usize = hud::ORB_KINDS / 2;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct SpellCard {
    open: bool,
    shows_names: bool,
}

/// The spells that an ability makes of orbs, with how many of each kind they take.
fn recipes_of(ability: AbilityId) -> impl Iterator<Item = (AbilityId, [u8; hud::ORB_KINDS])> {
    let made = draft_bundle(ability).iter();
    made.filter_map(|&spell| Some((spell, recipe(spell)?)))
}

/// Whether the button of the card stands over this ability.
pub(super) fn has_recipes(ability: AbilityId) -> bool {
    recipes_of(ability).next().is_some()
}

pub(super) fn toggle_action() -> ActionId {
    ActionId::new(TOGGLE_KEY, 1)
}

/// The orbs of a recipe, the ones it has the most of first.
fn orbs_of(counts: [u8; hud::ORB_KINDS]) -> [usize; hud::ORBS_OF_SPELL] {
    let mut orbs = [0; hud::ORBS_OF_SPELL];
    let mut kinds: [usize; hud::ORB_KINDS] = core::array::from_fn(|kind| kind);
    kinds.sort_by_key(|&kind| core::cmp::Reverse(counts[kind]));
    let taken = kinds
        .into_iter()
        .flat_map(|kind| core::iter::repeat_n(kind, usize::from(counts[kind])));
    for (place, orb) in orbs.iter_mut().zip(taken) {
        *place = orb;
    }
    orbs
}

/// The column of a spell, and what it is sorted by there: those of a single kind come first, and
/// the one with a kind each last.
fn place_of(orbs: [usize; hud::ORBS_OF_SPELL]) -> (usize, (usize, usize)) {
    let [first, second, third] = orbs;
    if first != second {
        return (MIDDLE, (2, 0));
    }
    (first, (usize::from(second != third), third))
}

impl MatchHud {
    /// The card of a unit that has one.
    pub(super) fn build_spell_card(&self, unit: Option<&UnitView>) -> Option<hud::SpellCard> {
        let kit = &unit?.abilities;
        let mixer = kit.iter().find(|ability| has_recipes(ability.id))?;
        let mut columns: [Vec<_>; hud::ORB_KINDS] = Default::default();
        for (spell, counts) in recipes_of(mixer.id).filter(|_| self.spell_card.open) {
            let key = dotaoss_core::ability_def(spell)?.key;
            let orbs = orbs_of(counts);
            let (column, order) = place_of(orbs);
            let recipe = hud::SpellRecipe {
                name: opt_token(&self.hud.ui, &format!("DOTA_Tooltip_ability_{key}"))?,
                icon: self.ability_icons.get(&spell).cloned(),
                orbs,
            };
            columns[column].push((order, recipe));
        }
        let columns = columns.map(|mut spells| {
            spells.sort_by_key(|&(order, _)| order);
            spells.into_iter().map(|(_, spell)| spell).collect()
        });
        Some(hud::SpellCard {
            open: self.spell_card.open,
            shows_names: self.spell_card.shows_names,
            columns,
            keys: ORBS.map(|orb| {
                let slot = kit.iter().position(|ability| ability.id == orb);
                self.orb_key(slot)
            }),
            toggle: toggle_action(),
            toggle_names: ActionId::new(TOGGLE_NAMES_KEY, 1),
        })
    }

    fn orb_key(&self, slot: Option<usize>) -> hud::OrbKey {
        let place = slot.and_then(|slot| u8::try_from(slot).ok());
        let chord = place.and_then(|slot| {
            let keys = self.keys.as_ref()?;
            keys.chord_for_cast(AbilityKeybind::Slot(slot))
        });
        let Some(chord) = chord else {
            return hud::OrbKey::default();
        };
        let text = |text: &str| PlayerText::new(text).ok().map(UiText::Player);
        let label = chord.display();
        match label.rsplit_once('+') {
            Some((modifier, key)) => hud::OrbKey {
                key: text(key),
                modifier: text(modifier),
            },
            None => hud::OrbKey {
                key: text(&label),
                modifier: None,
            },
        }
    }

    pub(super) fn press_spell_card(&mut self, action: ActionId) -> Option<HudPress> {
        let card = &mut self.spell_card;
        match action.key() {
            TOGGLE_KEY => card.open = !card.open,
            TOGGLE_NAMES_KEY => card.shows_names = !card.shows_names,
            _ => return None,
        }
        Some(HudPress::HudStateChanged)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spell_has_a_place_of_its_own_under_the_orb_that_prevails_in_it() {
        let mut columns = [const { Vec::new() }; hud::ORB_KINDS];
        let mixer = AbilityId::from_key("invoker_invoke").expect("a known ability");
        for (_, counts) in recipes_of(mixer) {
            let orbs = orbs_of(counts);
            let (column, order) = place_of(orbs);
            columns[column].push((order, orbs));
        }
        let columns = columns.map(|mut spells| {
            spells.sort_unstable();
            spells.into_iter().map(|(_, orbs)| orbs).collect::<Vec<_>>()
        });
        assert_eq!(columns[0], [[0, 0, 0], [0, 0, 1], [0, 0, 2]]);
        assert_eq!(columns[1], [[1, 1, 1], [1, 1, 0], [1, 1, 2], [0, 1, 2]]);
        assert_eq!(columns[2], [[2, 2, 2], [2, 2, 0], [2, 2, 1]]);
    }
}
