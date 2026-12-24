//! The icon of an item as it is now. Which of them have more than one is in the pack.
use super::MatchHud;
use crate::api::WorldFrame;
use crate::world::Switches;
use alloc::collections::BTreeMap;
use dotaoss_core::UseSpec;
use dotaoss_proto::{
    Attribute, Inflictor, ItemId, ItemView, NeutralEquipmentView, RuneKind, SlotId, Team, UnitView,
};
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
    pub switches: &'a Switches,
    /// Absent for who sees both sides.
    pub viewer: Option<Team>,
    pub colorblind: bool,
}

impl MatchHud {
    /// The icons of what `bearer` carries.
    pub(super) fn item_art<'a>(
        &'a self,
        frame: &'a WorldFrame<'_>,
        bearer: Option<&'a UnitView>,
    ) -> ItemArt<'a> {
        ItemArt {
            icons: &self.item_icons,
            faces: &self.item_faces,
            bearer,
            switches: frame.switches(),
            viewer: frame.perspective().viewer(),
            colorblind: self.colorblind,
        }
    }
}

impl<'a> ItemArt<'a> {
    pub fn icon_of(&self, item: &ItemView) -> Option<&'a Image> {
        self.icon_in(item, self.is_on(item))
    }

    /// Of a neutral item the view tells whether it is on, but not to the other side.
    pub fn icon_of_neutral(&self, neutral: &NeutralEquipmentView) -> Option<&'a Image> {
        let item = dotaoss_core::admission::neutral_as_item(*neutral, SlotId(0))?;
        let is_told = self
            .viewer
            .is_none_or(|side| self.bearer.is_some_and(|unit| unit.team == side));
        let is_on = match dotaoss_core::item_def(item.id)?.effect {
            UseSpec::Toggle => is_told.then_some(neutral.active),
            _ => self.is_on(&item),
        };
        self.icon_in(&item, is_on)
    }

    fn icon_in(&self, item: &ItemView, is_on: Option<bool>) -> Option<&'a Image> {
        let states = [
            item.rune.map(|rune| face_of_rune(rune.kind)),
            item.charges.and_then(face_of_charges),
            item.dispenser
                .filter(|wards| wards.sentry_active)
                .map(|_| ItemFace::Sentries),
            item.mode
                .filter(|&mode| self.colorblind && mode == Attribute::Agility)
                .map(|_| ItemFace::AgilityForColorblind),
            item.mode.map(face_of_attribute),
            is_on.map(|is_on| match is_on {
                true => ItemFace::SwitchedOn,
                false => ItemFace::SwitchedOff,
            }),
            (!item.cooldown_left.is_zero()).then_some(ItemFace::Cooling),
        ];
        let mut states = states.into_iter().flatten();
        states
            .find_map(|face| self.faces.get(&(item.id, face)))
            .or_else(|| self.icons.get(&item.id))
    }

    /// Whether an item that is switched is on now, if that is known. An illusion has a copy of its
    /// own, of which nothing is told.
    fn is_on(&self, item: &ItemView) -> Option<bool> {
        match dotaoss_core::item_def(item.id)?.effect {
            UseSpec::Toggle => {
                let is_copy = self.bearer.is_some_and(|unit| unit.is_illusion);
                self.switches.is_on(item).filter(|_| !is_copy)
            }
            UseSpec::UnholyToggle => {
                let by_item = Some(Inflictor::Item(item.id));
                let mut effects = self.bearer?.effects.iter();
                Some(effects.any(|effect| effect.inflictor == by_item))
            }
            UseSpec::RapierToggle => Some(item.level > 1),
            _ => None,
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
