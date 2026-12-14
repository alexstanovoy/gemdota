//! Retain the command identity independently of labels and cooldowns.
use crate::api::{CourierCommand, Input, Presented, WorldFrame};
use dotaoss_proto::{AbilityId, AbilitySlot, EntityId, PlayerView, UnitView};
use gemdota2_ui::{ActionId, Error, hud};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Glyph,
    Scan(dotaoss_proto::SlotId),
    Select(EntityId),
    Buyback(crate::input::BuybackQuote),
    Courier(EntityId, u32, CourierCommand, AbilitySlot, AbilityId),
}

#[derive(Default)]
struct Control {
    revision: u64,
    command: Option<Command>,
}

#[derive(Default)]
pub(super) struct Controls {
    controls: [Control; 7],
}

impl Controls {
    // Ability buttons use ascending keys. Native controls use descending keys.
    fn bind(&mut self, index: usize, command: Command) -> Result<ActionId, Error> {
        let entry = &mut self.controls[index];
        if entry.command != Some(command) {
            entry.revision = entry
                .revision
                .checked_add(1)
                .ok_or(Error::Limit("HUD control revision"))?;
            entry.command = Some(command);
        }
        Ok(ActionId::new(u32::MAX - index as u32, entry.revision))
    }
    pub fn resolve(&self, id: ActionId, stamp: Presented) -> Option<super::HudPress> {
        let entry = self.controls.get((u32::MAX - id.key()) as usize)?;
        if id.revision() != entry.revision {
            return None;
        }
        Some(super::HudPress::Command(match entry.command? {
            Command::Glyph => Input::Play(stamp, crate::api::Action::Glyph),
            Command::Scan(seat) => return Some(super::HudPress::Scan(stamp, seat)),
            Command::Buyback(_) => Input::Play(stamp, crate::api::Action::Buyback),
            Command::Select(unit) => Input::Select(stamp, unit),
            Command::Courier(_, _, command, ..) => Input::Courier(stamp, command),
        }))
    }

    pub fn clear(&mut self) {
        for entry in &mut self.controls {
            entry.command = None;
        }
    }

    fn courier_key(
        &mut self,
        index: usize,
        body: &UnitView,
        role: CourierCommand,
        hz: u32,
    ) -> Result<Option<hud::CourierAbility>, Error> {
        let Some((slot, ability)) = role.button(body) else {
            self.controls[index].command = None;
            return Ok(None);
        };
        let cooldown_seconds = ability
            .cooldown_left
            .div_ceil(hz)
            .try_into()
            .map_err(|_| Error::Limit("courier cooldown"))?;
        let action = if cooldown_seconds == 0 && ability.enabled != Some(false) {
            Some(self.bind(
                index,
                Command::Courier(body.id, body.ability_layout_epoch, role, slot, ability.id),
            )?)
        } else {
            self.controls[index].command = None;
            None
        };
        Ok(Some(hud::CourierAbility {
            action,
            cooldown_seconds,
        }))
    }

    pub fn glyph(&mut self, frame: &WorldFrame<'_>) -> Result<Option<hud::TeamAbility>, Error> {
        let glyph = frame.glyph();
        let action = if glyph.is_some_and(|v| v.ready_after == Some(0)) {
            Some(self.bind(5, Command::Glyph)?)
        } else {
            self.controls[5].command = None;
            None
        };
        Ok(glyph.map(|v| hud::TeamAbility {
            action,
            charges: v.charges.map(u16::from),
            active: v.active_for > 0,
            recharging: None,
        }))
    }

    pub fn scan(
        &mut self,
        frame: &WorldFrame<'_>,
        player: &PlayerView,
    ) -> Result<Option<hud::TeamAbility>, Error> {
        let scan = frame.scan();
        let action = if scan.is_some_and(|v| v.available) {
            Some(self.bind(6, Command::Scan(player.slot))?)
        } else {
            self.controls[6].command = None;
            None
        };
        Ok(scan.map(|v| hud::TeamAbility {
            action,
            charges: Some(u16::from(v.charges)),
            ..Default::default()
        }))
    }

    pub fn death(
        &mut self,
        frame: &WorldFrame<'_>,
        player: &PlayerView,
    ) -> Result<Option<hud::Death>, Error> {
        if player.respawn_left == 0 {
            self.controls[4].command = None;
            return Ok(None);
        }
        let tick = frame.header().tick;
        let seconds = |ticks: u32| {
            ticks
                .div_ceil(u32::from(frame.rate().hz()))
                .try_into()
                .map_err(|_| Error::Limit("death timer"))
        };
        let mut buyback = None;
        if let Some(quote) = crate::input::BuybackQuote::read(player) {
            let affordable = player.gold.is_some_and(|gold| {
                dotaoss_core::buyback_refusal(true, gold, quote.cost, tick, quote.ready_at, false)
                    .is_ok()
            });
            let action = affordable
                .then(|| self.bind(4, Command::Buyback(quote)))
                .transpose()?;
            buyback = Some(hud::Buyback {
                cost: quote
                    .cost
                    .try_into()
                    .map_err(|_| Error::InvalidBinding("negative buyback cost"))?,
                cooldown_seconds: seconds(quote.ready_at.saturating_sub(tick))?,
                action,
            });
        }
        if buyback.is_none_or(|b| b.action.is_none()) {
            self.controls[4].command = None;
        }
        Ok(Some(hud::Death {
            respawn_seconds: seconds(player.respawn_left)?,
            buyback,
        }))
    }

    pub fn courier(
        &mut self,
        frame: &WorldFrame<'_>,
        player: &PlayerView,
        can_command: bool,
    ) -> Result<Option<hud::Courier>, Error> {
        let hz = u32::from(frame.rate().hz());
        let Some(body) = frame.courier(player.slot) else {
            for slot in &mut self.controls[..4] {
                slot.command = None;
            }
            let Some(left) = player.courier_respawn_left else {
                return Ok(None);
            };
            let items = player
                .courier_bag
                .as_ref()
                .map_or(0, |bag| bag.iter().flatten().count() as u16);
            return Ok(Some(hud::Courier {
                respawn_seconds: Some(
                    left.div_ceil(hz)
                        .try_into()
                        .map_err(|_| Error::Limit("courier respawn"))?,
                ),
                items,
                state: hud::CourierState::Idle,
                ..Default::default()
            }));
        };
        let body = body.observation();
        let state = infer_courier_state(frame, player, body);
        let items = body.items.iter().flatten().count() as u16;
        if !can_command {
            for slot in &mut self.controls[..4] {
                slot.command = None;
            }
            let burst =
                CourierCommand::SpeedBurst
                    .button(body)
                    .map(|(_, ab)| hud::CourierAbility {
                        action: None,
                        cooldown_seconds: ab.cooldown_left.div_ceil(hz).min(u32::from(u16::MAX))
                            as u16,
                    });
            let shield = CourierCommand::Shield
                .button(body)
                .map(|(_, ab)| hud::CourierAbility {
                    action: None,
                    cooldown_seconds: ab.cooldown_left.div_ceil(hz).min(u32::from(u16::MAX)) as u16,
                });
            return Ok(Some(hud::Courier {
                select: None,
                deliver: None,
                burst,
                shield,
                items,
                respawn_seconds: None,
                state,
            }));
        }
        Ok(Some(hud::Courier {
            select: Some(self.bind(0, Command::Select(body.id))?),
            deliver: self
                .courier_key(1, body, CourierCommand::Deliver, hz)?
                .and_then(|a| a.action),
            burst: self.courier_key(2, body, CourierCommand::SpeedBurst, hz)?,
            shield: self.courier_key(3, body, CourierCommand::Shield, hz)?,
            items,
            respawn_seconds: None,
            state,
        }))
    }
}

fn infer_courier_state(
    frame: &WorldFrame<'_>,
    player: &PlayerView,
    courier: &UnitView,
) -> hud::CourierState {
    if let Some(order) = courier.queue.first() {
        match order {
            dotaoss_proto::Order::Move {
                target: dotaoss_proto::Target::Unit(id),
            } if player.unit == Some(*id) => return hud::CourierState::DeliveringToHero,
            dotaoss_proto::Order::Cast { slot, .. } => {
                if let Some(ab) = courier.abilities.get(usize::from(slot.0)) {
                    match ab.courier_role {
                        Some(
                            dotaoss_proto::CourierAbilityRole::Deliver
                            | dotaoss_proto::CourierAbilityRole::RetrieveAndDeliver,
                        ) => return hud::CourierState::DeliveringToHero,
                        Some(dotaoss_proto::CourierAbilityRole::ReturnToBase) => {
                            return hud::CourierState::GoingToFountain;
                        }
                        Some(dotaoss_proto::CourierAbilityRole::GoToSecretShop) => {
                            return hud::CourierState::GoingToSecretShop;
                        }
                        _ => {}
                    }
                }
            }
            dotaoss_proto::Order::Move {
                target: dotaoss_proto::Target::Pos(_),
            } => return hud::CourierState::Moving,
            _ => {}
        }
    }
    if courier.items.iter().any(Option::is_some)
        && frame
            .hero(player.slot)
            .is_some_and(|h| h.observation().pos != courier.pos)
    {
        return hud::CourierState::Moving;
    }
    hud::CourierState::Idle
}
