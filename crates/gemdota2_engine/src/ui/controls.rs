//! Retain the command identity independently of labels and cooldowns.
use crate::api::{CourierCommand, Input, Perspective, Presented, WorldFrame};
use dotaoss_proto::{
    AbilityId, AbilitySlot, EntityId, ItemId, ObjectiveKind, PlayerView, UnitKind, UnitView,
};
use gemdota2_ui::{ActionId, Error, Image, Ratio, hud};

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
    controls: [Control; 9],
    /// Whether the player has asked for the other places the courier can go to.
    pub courier_menu: bool,
}

/// The controls of the courier and its menu.
const OF_COURIER: [usize; 6] = [0, 1, 2, 3, 7, 8];

/// A key of the courier that cannot be pressed: dim before the courier has learned it.
fn shown_key(role: CourierCommand, body: &UnitView, hz: u32) -> Option<hud::CourierAbility> {
    let (_, ability) = role.place(body)?;
    let seconds = ability
        .own
        .and_then(|own| own.cooldown)
        .map_or(0, |cd| cd.left.count())
        .div_ceil(hz);
    Some(hud::CourierAbility {
        action: None,
        learned: ability.level.unwrap_or(0) > 0,
        cooldown_seconds: seconds.min(u32::from(u16::MAX)) as u16,
    })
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

    fn drop_courier(&mut self) {
        for control in OF_COURIER {
            self.controls[control].command = None;
        }
        self.courier_menu = false;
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
            return Ok(shown_key(role, body, hz));
        };
        let cooldown_seconds = ability
            .own
            .and_then(|own| own.cooldown)
            .map_or(0, |cd| cd.left.count())
            .div_ceil(hz)
            .try_into()
            .map_err(|_| Error::Limit("courier cooldown"))?;
        let enabled = ability.own.is_none_or(|own| own.enabled);
        let epoch = body.own.as_ref().map_or(0, |own| own.ability_layout_epoch);
        let action = if cooldown_seconds == 0 && enabled {
            Some(self.bind(
                index,
                Command::Courier(body.id, epoch, role, slot, ability.id),
            )?)
        } else {
            self.controls[index].command = None;
            None
        };
        Ok(Some(hud::CourierAbility {
            action,
            learned: true,
            cooldown_seconds,
        }))
    }

    pub fn glyph(&mut self, frame: &WorldFrame<'_>) -> Result<Option<hud::TeamAbility>, Error> {
        let glyph = frame.glyph();
        let action = if glyph.is_some_and(|v| v.ready_after.is_some_and(|t| t.is_zero())) {
            Some(self.bind(5, Command::Glyph)?)
        } else {
            self.controls[5].command = None;
            None
        };
        Ok(glyph.map(|v| hud::TeamAbility {
            action,
            charges: v.charges.map(u16::from),
            active: !v.active_for.is_zero(),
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
        can_command: bool,
    ) -> Result<Option<hud::Death>, Error> {
        if player.respawn_left.is_zero() {
            self.controls[4].command = None;
            return Ok(None);
        }
        let tick = frame.header().tick;
        let seconds = |ticks: u32| {
            ticks
                .div_ceil(u32::from(frame.rate().per_second()))
                .try_into()
                .map_err(|_| Error::Limit("death timer"))
        };
        let mut buyback = None;
        if let Some(quote) = crate::input::BuybackQuote::read(player)
            && let Some(bb) =
                super::buyback_state(player, tick, u32::from(frame.rate().per_second()))
        {
            let action = (can_command && bb.ready)
                .then(|| self.bind(4, Command::Buyback(quote)))
                .transpose()?;
            buyback = Some(hud::Buyback {
                cost: bb
                    .cost
                    .try_into()
                    .map_err(|_| Error::InvalidBinding("negative buyback cost"))?,
                cooldown_seconds: bb.cooldown_seconds,
                not_enough_gold: bb.not_enough_gold,
                action,
            });
        }
        if buyback.is_none_or(|b| b.action.is_none()) {
            self.controls[4].command = None;
        }
        Ok(Some(hud::Death {
            respawn_seconds: seconds(player.respawn_left.count())?,
            buyback,
        }))
    }

    pub fn courier(
        &mut self,
        frame: &WorldFrame<'_>,
        player: &PlayerView,
        can_command: bool,
        hero_portrait: Option<Image>,
        keys: Option<&crate::keys::Keys>,
        paused: bool,
    ) -> Result<Option<hud::Courier>, Error> {
        let hz = u32::from(frame.rate().per_second());
        let key_for = |action: &str| -> Option<alloc::string::String> {
            keys?.chord_for_action(action).map(|c| c.display())
        };
        let select_hotkey = key_for("CourierSelect");
        let deliver_hotkey = key_for("CourierDeliver");
        let burst_hotkey = key_for("CourierBurst").or_else(|| key_for("CourierHaste"));
        let shield_hotkey = key_for("CourierShield");

        let Some(body) = frame.courier(player.slot) else {
            self.drop_courier();
            let Some(left) = player.courier_respawn_left() else {
                return Ok(None);
            };
            let items = player
                .courier_bag()
                .map_or(0, |bag| bag.iter().flatten().count() as u16);
            return Ok(Some(hud::Courier {
                respawn_seconds: Some(
                    left.count()
                        .div_ceil(hz)
                        .try_into()
                        .map_err(|_| Error::Limit("courier respawn"))?,
                ),
                select_hotkey,
                deliver_hotkey,
                burst_hotkey,
                shield_hotkey,
                items,
                state: hud::CourierState::Idle,
                hero_portrait,
                paused,
                ..Default::default()
            }));
        };
        let body = body.observation();
        let state = infer_courier_state(frame, player, body);
        let items = body.items.iter().flatten().count() as u16;
        let map = dotaoss_core::map_of(frame.map_id());
        let map_shop = dotaoss_core::MapShop::new(map, &dotaoss_core::default_rules(map));
        let at_secret_shop = dotaoss_core::at_secret_shop(&map_shop, body.pos, body.bound);
        let manual_order = matches!(
            body.queue().first(),
            Some(dotaoss_proto::Order::Move {
                target: dotaoss_proto::NavTarget::Pos(_),
            })
        );
        if !can_command {
            self.drop_courier();
            let burst = shown_key(CourierCommand::SpeedBurst, body, hz);
            let shield = shown_key(CourierCommand::Shield, body, hz);
            return Ok(Some(hud::Courier {
                select: None,
                deliver: None,
                menu: false,
                home: None,
                secret_shop: None,
                burst,
                shield,
                select_hotkey,
                deliver_hotkey,
                burst_hotkey,
                shield_hotkey,
                items,
                respawn_seconds: None,
                state,
                hero_portrait,
                auto_mode: false,
                manual_order,
                has_other_hero_items: false,
                at_secret_shop,
                paused,
            }));
        }
        Ok(Some(hud::Courier {
            select: Some(self.bind(0, Command::Select(body.id))?),
            deliver: self
                .courier_key(1, body, CourierCommand::Deliver, hz)?
                .and_then(|a| a.action),
            menu: self.courier_menu,
            home: self
                .courier_key(7, body, CourierCommand::Return, hz)?
                .and_then(|a| a.action),
            secret_shop: self
                .courier_key(8, body, CourierCommand::SecretShop, hz)?
                .and_then(|a| a.action),
            burst: self.courier_key(2, body, CourierCommand::SpeedBurst, hz)?,
            shield: self.courier_key(3, body, CourierCommand::Shield, hz)?,
            select_hotkey,
            deliver_hotkey,
            burst_hotkey,
            shield_hotkey,
            items,
            respawn_seconds: None,
            state,
            hero_portrait,
            auto_mode: false,
            manual_order,
            has_other_hero_items: false,
            at_secret_shop,
            paused,
        }))
    }
}

/// Derive stock Roshan & Tormentor timer states cleanly from `dotaoss_core` map/lair rules,
/// match tick rate, day/night schedule, Aegis carriers, and what is known of their falls.
pub(crate) fn compute_boss_timers(frame: &WorldFrame<'_>) -> hud::BossTimers {
    let map = dotaoss_core::map_of(frame.map_id());
    let hz = u32::from(frame.rate().per_second()).max(1);
    let now = frame.raw_game_tick();
    let pregame = frame.pregame_ticks();
    let falls = frame.boss_falls();
    let spectator = frame.perspective() == Perspective::Spectator;

    let roshan = if let Some(lair) = map
        .lairs
        .iter()
        .find(|l| l.objective == ObjectiveKind::Roshan)
    {
        let aegis_unit = frame.shop_view().units.iter().find(|u| {
            u.items
                .iter()
                .flatten()
                .any(|item| item.id == ItemId::AEGIS)
        });
        let aegis_held = aegis_unit.is_some();
        let aegis_holder = aegis_unit
            .and_then(|u| {
                u.hero.or_else(|| {
                    u.owner.and_then(|slot| {
                        frame
                            .players()
                            .iter()
                            .find(|p| p.slot == slot)
                            .map(|p| p.hero)
                    })
                })
            })
            .and_then(|hero| dotaoss_core::hero_def(hero).map(|def| def.key));
        let home = lair.home_at(frame.day_tick(), dotaoss_core::rules::Schedule::of(pregame));
        let other = if home == lair.day {
            lair.night
        } else {
            lair.day
        };
        let pit = if home.y >= other.y {
            hud::RoshanPit::Top
        } else {
            hud::RoshanPit::Bottom
        };
        let is_in_sight = |u: &dotaoss_proto::UnitView| u.kind == UnitKind::Roshan && u.hp > 0;
        let seen_alive = falls.is_roshan_back || frame.shop_view().units.iter().any(is_in_sight);
        let (status, seconds, progress) = match falls.roshan {
            Some((fell, count)) if !seen_alive || now <= fell => {
                let [base_secs, late_secs] = lair.respawn_bounds(count);
                let base = fell.saturating_add(base_secs.saturating_mul(hz));
                let late = fell.saturating_add(late_secs.saturating_mul(hz));
                if aegis_held && now < base {
                    let rem = base.saturating_sub(now).div_ceil(hz);
                    (
                        hud::RoshanStatus::AegisHeld,
                        Some(rem.min(u32::from(u16::MAX)) as u16),
                        Ratio::fraction(now.saturating_sub(fell), base.saturating_sub(fell)),
                    )
                } else if now < base {
                    let rem = base.saturating_sub(now).div_ceil(hz);
                    (
                        hud::RoshanStatus::BaseTimer,
                        Some(rem.min(u32::from(u16::MAX)) as u16),
                        Ratio::fraction(now.saturating_sub(fell), base.saturating_sub(fell)),
                    )
                } else if now < late {
                    let rem = late.saturating_sub(now).div_ceil(hz);
                    (
                        hud::RoshanStatus::VariableTimer,
                        Some(rem.min(u32::from(u16::MAX)) as u16),
                        Ratio::fraction(now.saturating_sub(base), late.saturating_sub(base)),
                    )
                } else {
                    (hud::RoshanStatus::Alive, None, None)
                }
            }
            _ if aegis_held => (hud::RoshanStatus::AegisHeld, None, None),
            _ => (hud::RoshanStatus::Alive, None, None),
        };
        Some(hud::RoshanTimer {
            status,
            spectator,
            pit,
            aegis_holder,
            exact_seconds: seconds.filter(|_| spectator),
            seconds,
            progress,
        })
    } else {
        None
    };

    let tormentor = if map.tormentor_chasms.is_some() || roshan.is_some() {
        let night =
            dotaoss_core::time_of_day(frame.day_tick(), dotaoss_core::rules::Schedule::of(pregame))
                .night;
        let side = Some(
            if let Some([day_chasm, night_chasm]) = map.tormentor_chasms {
                let (chasm, other) = if night {
                    (night_chasm, day_chasm)
                } else {
                    (day_chasm, night_chasm)
                };
                if chasm.y > other.y {
                    hud::TormentorSide::Top
                } else {
                    hud::TormentorSide::Bottom
                }
            } else if night {
                hud::TormentorSide::Top
            } else {
                hud::TormentorSide::Bottom
            },
        );
        let spawn_ticks =
            ((u64::from(dotaoss_core::TORMENTOR_SPAWN.millis()) * u64::from(hz)) / 1000) as u32;
        let respawn_ticks =
            ((u64::from(dotaoss_core::TORMENTOR_RESPAWN.millis()) * u64::from(hz)) / 1000) as u32;
        let horn = now.saturating_sub(pregame);
        let seconds_to = |tick: u32| {
            let left = tick.saturating_sub(now).div_ceil(hz);
            Some(left.min(u32::from(u16::MAX)) as u16)
        };
        let (status, seconds, progress) = match falls.tormentor {
            Some(fell) if now < fell.saturating_add(respawn_ticks) => (
                hud::TormentorStatus::Respawning,
                seconds_to(fell.saturating_add(respawn_ticks)),
                Ratio::fraction(now.saturating_sub(fell), respawn_ticks),
            ),
            _ if horn < spawn_ticks => (
                hud::TormentorStatus::NotSpawned,
                seconds_to(pregame.saturating_add(spawn_ticks)),
                Ratio::fraction(horn, spawn_ticks),
            ),
            _ => (hud::TormentorStatus::Alive, None, None),
        };
        Some(hud::TormentorTimer {
            status,
            side,
            seconds,
            progress,
        })
    } else {
        None
    };

    hud::BossTimers { roshan, tormentor }
}

fn infer_courier_state(
    frame: &WorldFrame<'_>,
    player: &PlayerView,
    courier: &UnitView,
) -> hud::CourierState {
    if let Some(order) = courier.queue().first() {
        match order {
            dotaoss_proto::Order::Move {
                target: dotaoss_proto::NavTarget::Unit(id),
            } if player.unit == Some(*id) => return hud::CourierState::DeliveringToHero,
            dotaoss_proto::Order::Cast { slot, .. } => {
                if let Some(ab) = courier.abilities.get(usize::from(slot.index())) {
                    match dotaoss_core::courier_ability_role(ab.id) {
                        Some(
                            dotaoss_core::CourierAbilityRole::Deliver
                            | dotaoss_core::CourierAbilityRole::RetrieveAndDeliver,
                        ) => return hud::CourierState::DeliveringToHero,
                        Some(
                            dotaoss_core::CourierAbilityRole::ReturnToBase
                            | dotaoss_core::CourierAbilityRole::ReturnStash,
                        ) => {
                            return hud::CourierState::GoingToFountain;
                        }
                        Some(dotaoss_core::CourierAbilityRole::GoToSecretShop) => {
                            return hud::CourierState::GoingToSecretShop;
                        }
                        _ => {}
                    }
                }
            }
            dotaoss_proto::Order::Move {
                target: dotaoss_proto::NavTarget::Pos(_),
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
