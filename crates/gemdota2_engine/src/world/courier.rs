//! Resolve the advertised role on the observed body, then validate that same
//! slot at issue. A cursor cannot retarget an automatically respawned unit.
use super::{UnitSample, World, WorldFrame};
use crate::api::{InputError, Presented, RoutedOrder};
use bota_proto::{
    AbilitySlot, CourierAbilityRole as Role, Order, SlotId, Target, Team, UnitKind, UnitView,
    WorldView,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CourierCommand {
    Deliver,
    Retrieve,
    Return,
    SpeedBurst,
    Shield,
}

impl CourierCommand {
    pub(crate) fn role(self) -> Role {
        match self {
            Self::Deliver => Role::Deliver,
            Self::Retrieve => Role::RetrieveAndDeliver,
            Self::Return => Role::ReturnToBase,
            Self::SpeedBurst => Role::SpeedBurst,
            Self::Shield => Role::Shield,
        }
    }
}

fn owned(unit: &UnitView, team: Team, seat: SlotId) -> bool {
    unit.kind == UnitKind::Courier && unit.owner == Some(seat) && unit.team == team && unit.hp > 0
}

impl<'a> WorldFrame<'a> {
    pub fn courier(&self, seat: SlotId) -> Option<UnitSample<'a>> {
        let unit = self
            .earlier
            .units
            .iter()
            .find(|unit| owned(unit, self.scope.viewer, seat))?;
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
        let observed = &self.records[self.displayed(stamp)?].view;
        let body = observed
            .units
            .iter()
            .find(|unit| owned(unit, self.scope.viewer, seat))
            .ok_or(InputError::NoCourier)?;
        self.confirm_target(stamp, body.id)?;
        let mut candidates = body
            .abilities
            .iter()
            .enumerate()
            .filter(|(_, a)| a.courier_role == Some(command.role()));
        let (slot, _) = candidates.next().ok_or(InputError::InvalidSlot)?;
        if candidates.next().is_some() {
            return Err(InputError::InvalidSlot);
        }
        let binding = |view: &WorldView| {
            let actor = view.unit(body.id)?;
            let button = actor.abilities.get(slot)?;
            if !owned(actor, self.scope.viewer, seat) || button.level.unwrap_or(0) == 0 {
                return None;
            }
            Some((
                actor.ability_layout_epoch,
                button.id,
                button.courier_role,
                button.aim,
            ))
        };
        let shown = binding(observed).ok_or(InputError::InvalidSlot)?;
        let latest = &self.records.back().ok_or(InputError::StaleFrame)?.view;
        if binding(latest) != Some(shown) {
            return Err(InputError::ChangedBinding);
        }
        let slot = AbilitySlot(u8::try_from(slot).map_err(|_| InputError::InvalidSlot)?);
        Ok(RoutedOrder {
            unit: Some(body.id),
            seen: stamp.tick,
            queued: false,
            order: Order::Cast {
                slot,
                target: Target::None,
            },
        })
    }
}
