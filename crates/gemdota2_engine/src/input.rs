use bota_proto::{AbilitySlot, EntityId, Order, Target, Vec2};

/// A displayed revision, never reconstructed from the latest receipt.
/// The hit test and the command must refer to this same frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Presented {
    pub(crate) match_id: u64,
    pub(crate) viewer: bota_proto::Team,
    pub(crate) epoch: u64,
    pub(crate) sequence: u64,
    pub(crate) tick: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Move(Vec2),
    Attack(Target),
    Learn(AbilitySlot),
    Cast(AbilitySlot, Target),
}

impl Action {
    pub fn order(self) -> Order {
        match self {
            Self::Move(pos) => Order::Move {
                target: Target::Pos(pos),
            },
            Self::Attack(target) => Order::Attack { target },
            Self::Learn(slot) => Order::Learn { slot },
            Self::Cast(slot, target) => Order::Cast { slot, target },
        }
    }

    pub(crate) fn target(self) -> Option<EntityId> {
        match self {
            Self::Attack(target) | Self::Cast(_, target) => match target {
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
    StaleFrame,
    ChangedBinding,
    NoHero,
    Hidden,
    InvalidSlot,
    InvalidText,
}

/// Only the world router can bind a player intent to an observation.
/// Session admission is still required before this becomes a wire message.
#[derive(Debug)]
pub struct RoutedOrder {
    pub(crate) seen: u32,
    pub(crate) order: Order,
}

impl RoutedOrder {
    pub fn seen(&self) -> u32 {
        self.seen
    }
    pub fn order(&self) -> Order {
        self.order
    }
}
