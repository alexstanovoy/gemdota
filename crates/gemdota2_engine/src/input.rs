use dotaoss_proto::{
    AbilityId, AbilitySlot, Aim, AlternateAction, EntityId, Order, SlotId, TalentSlot, Target,
    UnitView, Vec2,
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

/// The full displayed identity. A repeated ability ID cannot erase a layout
/// change and a missing revision bump cannot hide a change in behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    pub seat: SlotId,
    pub actor: EntityId,
    pub slot: AbilitySlot,
    pub aim: Aim,
    pub alternate: Option<AlternateAction>,
    ability: AbilityId,
    layout: u32,
}

impl Binding {
    pub fn at(
        view: &dotaoss_proto::WorldView,
        actor: &UnitView,
        seat: SlotId,
        slot: AbilitySlot,
    ) -> Option<Self> {
        let ability = actor
            .abilities
            .get(usize::from(slot.0))
            .filter(|a| a.visible)?;
        Some(Self {
            seat,
            actor: actor.id,
            slot,
            aim: ability.aim,
            alternate: dotaoss_core::unit_ability_alternate_action(view, actor, ability),
            ability: ability.id,
            layout: actor.ability_layout_epoch,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Move(Vec2),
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
}

impl Action {
    pub fn order(self) -> Order {
        match self {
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
        }
    }

    /// The unit this is about, if it names one.
    #[must_use]
    pub fn target(self) -> Option<EntityId> {
        match self {
            Self::Follow(unit) => Some(unit),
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
    Unauthorized,
    StaleFrame,
    ChangedBinding,
    NoHero,
    NoCourier,
    Hidden,
    InvalidSlot,
    InvalidTarget,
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
