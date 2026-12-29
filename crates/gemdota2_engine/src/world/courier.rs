//! Resolve the advertised role on the observed body, then validate that same
//! slot at issue. A cursor cannot retarget an automatically respawned unit.
use super::{UnitSample, World, WorldFrame};
use crate::api::{InputError, Presented, RoutedOrder};
use dotaoss_core::CourierAbilityRole as Role;
use dotaoss_proto::{
    AbilitySlot, Order, QueueMode, RecordedOrder, SlotId, Target, Team, UnitKind, UnitView,
    WorldView,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CourierCommand {
    Deliver,
    Retrieve,
    Return,
    SecretShop,
    SpeedBurst,
    Shield,
    /// Turns its own deliveries on, or off.
    AutoDeliver,
}

impl CourierCommand {
    pub(crate) fn button(
        self,
        actor: &UnitView,
    ) -> Option<(AbilitySlot, &dotaoss_proto::AbilityView)> {
        self.place(actor)
            .filter(|(_, button)| button.level.unwrap_or(0) > 0)
    }

    /// The same, also before the courier has learned it.
    pub(crate) fn place(
        self,
        actor: &UnitView,
    ) -> Option<(AbilitySlot, &dotaoss_proto::AbilityView)> {
        let mut matches = actor
            .abilities
            .iter()
            .enumerate()
            .filter(|(_, a)| self.matches_role(dotaoss_core::courier_ability_role(a.id)));
        let (index, button) = matches.next()?;
        if matches.next().is_some() {
            return None;
        }
        Some((AbilitySlot::new(u8::try_from(index).ok()?)?, button))
    }

    /// Whether the courier does this by itself, once it has learned how to.
    #[must_use]
    pub fn is_on(self, actor: &UnitView) -> Option<bool> {
        self.button(actor).map(|(_, button)| button.on)
    }

    fn matches_role(self, role: Option<Role>) -> bool {
        match self {
            Self::Return => matches!(role, Some(Role::ReturnStash | Role::ReturnToBase)),
            _ => role == Some(self.role()),
        }
    }

    fn role(self) -> Role {
        match self {
            Self::Deliver => Role::Deliver,
            Self::Retrieve => Role::RetrieveAndDeliver,
            Self::Return => Role::ReturnStash,
            Self::SecretShop => Role::GoToSecretShop,
            Self::SpeedBurst => Role::SpeedBurst,
            Self::Shield => Role::Shield,
            Self::AutoDeliver => Role::AutoDeliver,
        }
    }
}

fn owned(unit: &UnitView, team: Team, seat: SlotId) -> bool {
    unit.kind == UnitKind::Courier && unit.owner == Some(seat) && unit.team == team && unit.hp > 0
}

impl<'a> WorldFrame<'a> {
    pub fn courier(&self, seat: SlotId) -> Option<UnitSample<'a>> {
        let team = self.scope.viewer.or_else(|| {
            self.earlier
                .players
                .iter()
                .find(|p| p.slot == seat)
                .map(|p| p.team)
        })?;
        let unit = self
            .earlier
            .units
            .iter()
            .find(|unit| owned(unit, team, seat))?;
        self.unit(unit.id)
    }
}

impl World {
    pub fn route_courier(
        &self,
        stamp: Presented,
        seat: SlotId,
        command: CourierCommand,
    ) -> Result<RoutedOrder, InputError> {
        let team = self.scope.viewer.ok_or(InputError::WrongPhase)?;
        let observed = &self.records[self.displayed(stamp)?].view;
        let body = observed
            .units
            .iter()
            .find(|unit| owned(unit, team, seat))
            .ok_or(InputError::NoCourier)?;
        self.confirm_target(stamp, body.id)?;
        let binding = |view: &WorldView| {
            let actor = view.unit(body.id)?;
            if !owned(actor, team, seat) {
                return None;
            }
            let (slot, button) = command.button(actor)?;
            Some((slot, actor.ability_layout_epoch(), button.id, button.aim))
        };
        let shown = binding(observed).ok_or(InputError::InvalidSlot)?;
        let latest = &self.records.back().ok_or(InputError::StaleFrame)?.view;
        if binding(latest) != Some(shown) {
            return Err(InputError::ChangedBinding);
        }
        let slot = shown.0;
        Ok(RoutedOrder {
            seen: stamp.tick,
            order: RecordedOrder::unit(
                Some(body.id),
                Order::Cast {
                    slot,
                    target: Target::None,
                },
                QueueMode::Now,
            ),
        })
    }
}
