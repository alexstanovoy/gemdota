use crate::upgrade::{upgrade_of, waits_for_choice};
use dotaoss_core::admission::{Verdict, item_in, item_readiness, neutral_as_item};
use dotaoss_core::rules::INVENTORY_SLOTS;
use dotaoss_core::{AllyUse, item_def, item_view_alternate_action};
use dotaoss_proto::{
    AbilityId, AbilitySlot, Aim, AlternateAction, EntityId, ItemId, ItemSlot, ItemView, MapId,
    Order, PlayerView, RejectReason, SlotId, TalentSlot, Target, UnitView, UpgradeKind, Vec2,
};

/// A displayed revision, never reconstructed from the latest receipt.
/// The hit test and the command must refer to this same frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Presented {
    pub(crate) match_id: u64,
    pub(crate) viewer: Option<dotaoss_proto::Team>,
    pub(crate) epoch: u64,
    pub(crate) sequence: u64,
    pub(crate) tick: u32,
    pub(crate) fraction: u16,
}

impl Presented {
    /// The match this shows a moment of, and which run of it: a jump begins another.
    #[must_use]
    pub fn scope(&self) -> (u64, u64) {
        (self.match_id, self.epoch)
    }
}

/// Where on a unit a cast comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastSlot {
    Ability(AbilitySlot),
    Item(ItemSlot),
}

/// What is cast from a [`CastSlot`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Content {
    Ability(AbilityId),
    Item { id: ItemId, wards: bool },
}

/// The item `actor` of `seat` holds in `slot`. An equipped neutral item is one like any other.
pub(crate) fn item_at(actor: &UnitView, seat: SlotId, slot: ItemSlot) -> Option<ItemView> {
    if slot == ItemSlot::NEUTRAL {
        return neutral_as_item(actor.neutral?, seat);
    }
    item_in(actor, slot).copied()
}

/// The full displayed identity. A repeated ability ID cannot erase a layout
/// change and a missing revision bump cannot hide a change in behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    pub seat: SlotId,
    pub actor: EntityId,
    pub slot: CastSlot,
    /// Absent for an item that only works by itself.
    pub aim: Option<Aim>,
    pub alternate: Option<AlternateAction>,
    content: Content,
    layout: u32,
}

impl Binding {
    pub fn at(
        view: &dotaoss_proto::WorldView,
        actor: &UnitView,
        seat: SlotId,
        slot: CastSlot,
    ) -> Option<Self> {
        let (aim, alternate, content, layout) = match slot {
            CastSlot::Ability(slot) => {
                let ability = actor
                    .abilities
                    .get(usize::from(slot.0))
                    .filter(|a| a.visible)?;
                (
                    Some(ability.aim),
                    ability_alternate(view, actor, ability),
                    Content::Ability(ability.id),
                    actor.ability_layout_epoch,
                )
            }
            CastSlot::Item(slot) => {
                let item = item_at(actor, seat, slot)?;
                let (id, wards) = (item.id, item.dispenser.is_some());
                let content = Content::Item { id, wards };
                (item.aim, item_view_alternate_action(&item), content, 0)
            }
        };
        Some(Self {
            seat,
            actor: actor.id,
            slot,
            aim,
            alternate,
            content,
            layout,
        })
    }

    /// The upgrade that the item in this slot of `actor` stands for, while it waits for the choice of
    /// what it does. That is all such an item can be used for.
    pub fn upgrade_to_choose(
        &self,
        players: &[PlayerView],
        actor: &UnitView,
    ) -> Option<UpgradeKind> {
        let Content::Item { id, .. } = self.content else {
            return None;
        };
        let upgrade = upgrade_of(id)?;
        let player = players.iter().find(|player| player.slot == self.seat)?;
        let is_used =
            matches!(self.slot, CastSlot::Item(slot) if usize::from(slot.0) < INVENTORY_SLOTS);
        (is_used && waits_for_choice(player, actor, upgrade)).then_some(upgrade)
    }

    /// Why a press comes to nothing, whatever it would be aimed at. `alternate` is what it does
    /// if it is a second one or one with ALT. An ability that can be cast is judged when it is.
    pub fn refusal(&self, actor: &UnitView, alternate: Option<Action>) -> Option<RejectReason> {
        // Neither of these uses what it is asked of.
        if let Some(Action::ToggleAuto(_) | Action::SwitchWard(_)) = alternate {
            return None;
        }
        let slot = match self.slot {
            CastSlot::Item(slot) => slot,
            CastSlot::Ability(slot) => {
                let ability = actor.abilities.get(usize::from(slot.0))?;
                return ability.passive.then_some(RejectReason::NotCastable);
            }
        };
        let item = item_at(actor, self.seat, slot)?;
        let Verdict::Illegal(reason) = item_readiness(actor, slot, &item) else {
            return self.aim.is_none().then_some(RejectReason::NotCastable);
        };
        // One given to an ally costs no mana and does not wait. None is given to oneself.
        let resting = matches!(
            reason,
            RejectReason::OnCooldown | RejectReason::NotEnoughMana
        );
        let can_be_given = resting && alternate.is_none() && self.is_given();
        (!can_be_given).then_some(reason)
    }

    /// Whether using it on an ally hands one over.
    pub fn is_given(&self) -> bool {
        let Content::Item { id, .. } = self.content else {
            return false;
        };
        item_def(id).is_some_and(|def| matches!(def.ally, Some(AllyUse::Give { .. })))
    }

    /// What pressing twice, or with ALT, does.
    pub fn alternate(&self, actor: &UnitView, map: MapId) -> Option<Action> {
        let target = match self.alternate? {
            AlternateAction::ToggleAuto => {
                let CastSlot::Ability(slot) = self.slot else {
                    return None;
                };
                return Some(Action::ToggleAuto(slot));
            }
            AlternateAction::SwitchMode => match (self.slot, self.content) {
                (CastSlot::Item(slot), Content::Item { wards: true, .. }) => {
                    return Some(Action::SwitchWard(slot));
                }
                _ => Target::None,
            },
            AlternateAction::NoneTarget => Target::None,
            AlternateAction::SelfUnit => Target::Unit(actor.id),
            AlternateAction::SelfPosition => Target::Pos(actor.pos),
            // A scroll that names no target goes to the fountain.
            AlternateAction::Fountain if self.aim == Some(Aim::Building) => Target::None,
            AlternateAction::Fountain => {
                let map = dotaoss_core::map_of(map);
                Target::Pos(dotaoss_core::fountain_pos(map, actor.team))
            }
        };
        Some(self.slot.cast(target))
    }
}

/// Resolves an ability's double-tap / Alt+key action, upgrading Scepter overrides whose
/// `NO_TARGET` flag is superseded by self-unit targeting (e.g. Scepter Enchant Totem) and
/// Scepter-unlocked self-unit casts on dual point/unit spells (e.g. Exort Scepter Cataclysm).
fn ability_alternate(
    view: &dotaoss_proto::WorldView,
    actor: &UnitView,
    ability: &dotaoss_proto::AbilityView,
) -> Option<AlternateAction> {
    let base = dotaoss_core::unit_ability_alternate_action(view, actor, ability);
    let Some(def) = dotaoss_core::ability_def(ability.id) else {
        return base;
    };
    let effective =
        dotaoss_core::admission::TargetingContext::observed(actor, view).targeting(def, ability.on);
    let promoted_from_no_target = def.aim == Aim::Own && effective.aim != Aim::Own;
    if (base == Some(AlternateAction::NoneTarget)
        && !dotaoss_core::ability_aimed_right(&effective, &Target::None))
        || (base.is_none() && !ability.passive && promoted_from_no_target)
    {
        let allows_self_unit =
            dotaoss_core::ability_aimed_right(&effective, &Target::Unit(actor.id))
                && effective.target_team != Some(dotaoss_core::TargetTeam::Enemy);
        return if allows_self_unit {
            Some(AlternateAction::SelfUnit)
        } else if dotaoss_core::ability_aimed_right(&effective, &Target::Pos(actor.pos)) {
            Some(AlternateAction::SelfPosition)
        } else {
            None
        };
    }
    if base.is_none()
        && !ability.passive
        && effective.aim == Aim::Point
        && effective.unit_targeted()
        && effective.target_team.is_none()
        && dotaoss_core::cast_unit_refusal(
            effective.id,
            true,
            true,
            dotaoss_proto::StatusFlags::default(),
        )
        .is_none()
        && has_active_scepter_unlock(view, actor, def.key)
    {
        return Some(AlternateAction::SelfUnit);
    }
    base
}

fn has_active_scepter_unlock(view: &dotaoss_proto::WorldView, actor: &UnitView, key: &str) -> bool {
    let Some(owner) = actor
        .owner
        .and_then(|slot| view.players.iter().find(|p| p.slot == slot))
    else {
        return false;
    };
    let has_scepter =
        owner.scepter_active.unwrap_or(false) || owner.upgrades.is_some_and(|u| u.scepter_blessing);
    if !has_scepter {
        return false;
    }
    let chosen = owner
        .upgrades
        .and_then(|u| (u.scepter_option > 0).then_some(u.scepter_option));
    let Some(data) = dotaoss_core::ability_data(key) else {
        return false;
    };
    data.values.iter().any(|val| {
        val.levels.iter().all(|d| d.0 == 0)
            && val.bonuses.iter().any(|&(bonus_key, _)| {
                dotaoss_core::upgrade_option(bonus_key, dotaoss_core::SCEPTER_BONUS)
                    .is_some_and(|opt| opt == 0 || chosen == Some(opt))
            })
    })
}

impl CastSlot {
    pub fn cast(self, target: Target) -> Action {
        match self {
            Self::Ability(slot) => Action::Cast(slot, target),
            Self::Item(slot) => Action::Use(slot, target),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Move(Vec2),
    /// Straight that way, around nothing.
    MoveDirection(Vec2),
    /// To there and back, over and over.
    Patrol(Vec2),
    Follow(EntityId),
    Stop,
    Buyback,
    Glyph,
    Scan(Vec2),
    Cheat(dotaoss_proto::Cheat),
    /// Entity-scoped cheat dispatched to selected controllable units (derived from addon
    /// metadata via `dotaoss_client::hero_demo::hero_demo_acts_on_entity`).
    UnitCheat {
        cheat: dotaoss_proto::Cheat,
        skip_own_hero: bool,
    },
    #[cfg(feature = "snapshot")]
    Setup(dotaoss_proto::Cheat),
    Hold,
    ToggleAuto(AbilitySlot),
    Attack(Target),
    Learn(AbilitySlot),
    LearnTalent(TalentSlot),
    LearnAttributeBonus,
    Cast(AbilitySlot, Target),
    Use(ItemSlot, Target),
    SwitchWard(ItemSlot),
    /// Lay an item on the ground, or hand it to a unit.
    Put(ItemSlot, Target),
    /// Move an item to another slot. What lies there comes back in its place.
    MoveItem(ItemSlot, ItemSlot),
    /// Sell an item, or away from a shop mark it to be sold there, or take the mark off.
    Sell(ItemSlot),
    Disassemble(ItemSlot),
    /// Keep an item from being built into another, or no longer.
    LockCombining(ItemSlot, bool),
    DropFromStash(ItemSlot),
    /// Choose for good which numbered option of a Scepter or a Shard the hero has.
    ChooseUpgrade(UpgradeKind, u8),
}

impl Action {
    pub fn order(self) -> Order {
        match self {
            Self::ChooseUpgrade(upgrade, option) => Order::ChooseUpgrade { upgrade, option },
            Self::Glyph => Order::Glyph,
            Self::Scan(at) => Order::Scan { at },
            Self::Buyback => Order::Buyback,
            Self::Cheat(cheat) | Self::UnitCheat { cheat, .. } => Order::Cheat {
                cheat: alloc::boxed::Box::new(cheat),
            },
            #[cfg(feature = "snapshot")]
            Self::Setup(cheat) => Order::Cheat {
                cheat: alloc::boxed::Box::new(cheat),
            },
            Self::Move(pos) => Order::Move {
                target: Target::Pos(pos),
            },
            Self::MoveDirection(toward) => Order::MoveDirection { toward },
            Self::Patrol(to) => Order::Patrol { to },
            Self::Follow(unit) => Order::Move {
                target: Target::Unit(unit),
            },
            Self::Stop => Order::Move {
                target: Target::None,
            },
            Self::Hold => Order::Attack {
                target: Target::None,
            },
            Self::ToggleAuto(slot) => Order::ToggleAuto { slot },
            Self::Attack(target) => Order::Attack { target },
            Self::Learn(slot) => Order::Learn { slot },
            Self::LearnTalent(talent) => Order::LearnTalent { talent },
            Self::LearnAttributeBonus => Order::LearnAttributeBonus,
            Self::Cast(slot, target) => Order::Cast { slot, target },
            Self::Use(slot, target) => Order::Use { slot, target },
            Self::SwitchWard(slot) => Order::SwitchWard { slot },
            Self::Put(slot, target) => Order::Put { slot, target },
            Self::MoveItem(from, to) => Order::Swap { from, to },
            Self::Sell(slot) => Order::Sell { slot },
            Self::Disassemble(slot) => Order::Disassemble { slot },
            Self::LockCombining(slot, locked) => Order::SetCombineLock { slot, locked },
            Self::DropFromStash(slot) => Order::EjectFromStash { slot },
        }
    }

    /// The button whose content this order relies on.
    #[must_use]
    pub fn slot(self) -> Option<CastSlot> {
        match self {
            Self::Learn(slot) | Self::Cast(slot, _) | Self::ToggleAuto(slot) => {
                Some(CastSlot::Ability(slot))
            }
            Self::Use(slot, _) | Self::SwitchWard(slot) => Some(CastSlot::Item(slot)),
            _ => None,
        }
    }

    /// The unit this is about, if it names one.
    #[must_use]
    pub fn target(self) -> Option<EntityId> {
        match self {
            Self::Follow(unit) => Some(unit),
            Self::Attack(target)
            | Self::Cast(_, target)
            | Self::Use(_, target)
            | Self::Put(_, target) => match target {
                Target::Unit(unit) | Target::VectorUnit { unit, .. } => Some(unit),
                _ => None,
            },
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputError {
    WrongPhase,
    /// The connection broke and is being made again. Nobody would hear of it.
    LinkLost,
    Unauthorized,
    StaleFrame,
    ChangedBinding,
    NoHero,
    NoCourier,
    Hidden,
    InvalidSlot,
    InvalidTarget,
    /// Only a tree would do.
    NoTree,
    InvalidText,
}

/// Only the world router can bind a player intent to an observation.
/// Session admission is still required before this becomes a wire message.
#[derive(Debug)]
pub struct RoutedOrder {
    pub(crate) unit: Option<EntityId>,
    pub(crate) seen: u32,
    pub(crate) queued: bool,
    pub(crate) order: Order,
}

impl RoutedOrder {
    pub fn unit(&self) -> Option<EntityId> {
        self.unit
    }
    pub fn seen(&self) -> u32 {
        self.seen
    }
    pub fn queued(&self) -> bool {
        self.queued
    }
    pub fn order(&self) -> &Order {
        &self.order
    }
    pub fn into_order(self) -> Order {
        self.order
    }
}

/// Spending is scoped to this fall and the price the player actually saw.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct BuybackQuote {
    hero: EntityId,
    fell_at: u32,
    pub cost: i32,
    pub ready_at: u32,
}

impl BuybackQuote {
    pub fn read(player: &dotaoss_proto::PlayerView) -> Option<Self> {
        let kit = player.kit.as_ref()?;
        let terms = player.buyback?;
        if player.respawn_left.is_zero() || kit.reincarnating {
            return None;
        }
        Some(Self {
            hero: player.unit?,
            fell_at: kit.recap.as_ref()?.fell_at.index(),
            cost: terms.cost,
            ready_at: terms.ready_at.index(),
        })
    }
}
