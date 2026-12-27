//! The icon of an item as it is now. Which of them have more than one is in the pack. A state that no
//! view tells is not guessed at: the item has the icon of the shop then.
use super::MatchHud;
use alloc::collections::BTreeMap;
use dotaoss_core::UseSpec;
use dotaoss_proto::{Attribute, Inflictor, ItemId, ItemView, RuneKind, UnitView};
use gemdota2_assets::ItemFace;
use gemdota2_ui::Image;

pub type ItemFaces = BTreeMap<(ItemId, ItemFace), Image>;

/// The icons of what one unit carries.
#[derive(Clone, Copy)]
pub(super) struct ItemArt<'a> {
    pub icons: &'a BTreeMap<ItemId, Image>,
    pub faces: &'a ItemFaces,
    /// Absent for a hero that is not in the world.
    pub bearer: Option<&'a UnitView>,
    pub colorblind: bool,
}

impl MatchHud {
    /// The icons of what `bearer` carries.
    pub(super) fn item_art<'a>(&'a self, bearer: Option<&'a UnitView>) -> ItemArt<'a> {
        ItemArt {
            icons: &self.item_icons,
            faces: &self.item_faces,
            bearer,
            colorblind: self.colorblind,
        }
    }
}

impl<'a> ItemArt<'a> {
    pub fn icon_of(&self, item: &ItemView) -> Option<&'a Image> {
        let cooling = item
            .own
            .and_then(|own| own.cooldown)
            .is_some_and(|cd| !cd.left.is_zero());
        let states = [
            item.rune.map(face_of_rune),
            item.charges.and_then(face_of_charges),
            item.dispenser
                .filter(|wards| wards.sentry_active)
                .map(|_| ItemFace::Sentries),
            item.mode
                .filter(|&mode| self.colorblind && mode == Attribute::Agility)
                .map(|_| ItemFace::AgilityForColorblind),
            item.mode.map(face_of_attribute),
            self.is_on(item).then_some(ItemFace::SwitchedOn),
            cooling.then_some(ItemFace::Cooling),
        ];
        let mut states = states.into_iter().flatten();
        states
            .find_map(|face| self.faces.get(&(item.id, face)))
            .or_else(|| self.icons.get(&item.id))
    }

    /// Whether the view tells that an item is switched on: from `item.on` when the wire
    /// discloses it (Radiance, Armlet, Berserker's Sabatons), an Armlet by its effect on the
    /// bearer, or a Divine Rapier by its level.
    fn is_on(&self, item: &ItemView) -> bool {
        if let Some(on) = item.on {
            return on;
        }
        let Some(def) = dotaoss_core::item_def(item.id) else {
            return false;
        };
        match def.effect {
            UseSpec::UnholyToggle => self.bearer.is_some_and(|unit| {
                let by_item = Some(Inflictor::Item(item.id));
                unit.effects.iter().any(|held| held.inflictor == by_item)
            }),
            UseSpec::RapierToggle => item.level > 1,
            _ => false,
        }
    }
}

fn face_of_attribute(attribute: Attribute) -> ItemFace {
    match attribute {
        Attribute::Strength => ItemFace::Strength,
        Attribute::Agility => ItemFace::Agility,
        Attribute::Intelligence => ItemFace::Intelligence,
    }
}

fn face_of_charges(charges: u8) -> Option<ItemFace> {
    match charges {
        0 => Some(ItemFace::Empty),
        1 => Some(ItemFace::OneCharge),
        2 => Some(ItemFace::TwoCharges),
        _ => None,
    }
}

fn face_of_rune(rune: RuneKind) -> ItemFace {
    match rune {
        RuneKind::Water => ItemFace::WaterRune,
        RuneKind::Bounty => ItemFace::BountyRune,
        RuneKind::Haste => ItemFace::HasteRune,
        RuneKind::AmplifyDamage => ItemFace::DamageRune,
        RuneKind::Arcane => ItemFace::ArcaneRune,
        RuneKind::Regeneration => ItemFace::RegenerationRune,
        RuneKind::Illusion => ItemFace::IllusionRune,
        RuneKind::Invisibility => ItemFace::InvisibilityRune,
        RuneKind::Shield => ItemFace::ShieldRune,
    }
}
