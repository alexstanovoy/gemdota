//! Key and HUD gestures share one pending aim. Commands retain the displayed
//! observation. Final admission still runs when the app consumes the input.
use crate::api::{
    AbilityKeybind, AbilityPress, Action, Chord, Hotkey, Input, InputError, Keys, Picker,
    Presented, WorldFrame,
};
use bota_proto::{AbilitySlot, Aim, AlternateAction, Audience, EntityId, SlotId, Target};

#[must_use]
#[derive(Debug)]
pub enum KeyRoute {
    Ignored,
    Cancelled,
    Chat(Audience),
    Scoreboard(bool),
    Learn,
    Aim(Aim),
    Quick(Aim),
    Issue(Input),
}

#[derive(Clone, Copy)]
enum Intent {
    Move,
    Attack,
    Spell(AbilitySlot),
}

struct Pending {
    first: Presented,
    seat: SlotId,
    actor: EntityId,
    layout: u32,
    intent: Intent,
    aim: Aim,
    shift: bool,
}

pub struct InputRouter {
    keys: Keys,
    pending: Option<Pending>,
    learn: bool,
}

impl InputRouter {
    pub fn new(keys: Keys) -> Self {
        Self {
            keys,
            pending: None,
            learn: false,
        }
    }

    pub fn cancel(&mut self) {
        self.pending = None;
        self.learn = false;
    }

    /// Physical down edge. A press with an explicit modified binding wins
    /// over the generic queue modifier.
    pub fn press(
        &mut self,
        chord: Chord,
        frame: &WorldFrame<'_>,
        seat: SlotId,
    ) -> Result<KeyRoute, InputError> {
        let Some((key, shift)) = self.keys.command(chord) else {
            return Ok(KeyRoute::Ignored);
        };
        match key {
            Hotkey::Scoreboard => return Ok(KeyRoute::Scoreboard(true)),
            Hotkey::Cancel => {
                self.cancel();
                return Ok(KeyRoute::Cancelled);
            }
            Hotkey::TeamChat | Hotkey::AllChat => {
                self.cancel();
                return Ok(KeyRoute::Chat(if key == Hotkey::TeamChat {
                    Audience::Team
                } else {
                    Audience::All
                }));
            }
            Hotkey::Learn => {
                self.cancel();
                self.learn = true;
                return Ok(KeyRoute::Learn);
            }
            _ => {}
        }
        self.pending = None;
        let hero = frame.hero(seat).ok_or(InputError::NoHero)?;
        let actor = hero.observation();
        let stamp = frame.presented();
        let mut pending = Pending {
            first: stamp,
            seat,
            actor: actor.id,
            layout: actor.ability_layout_epoch,
            intent: Intent::Move,
            aim: Aim::Point,
            shift,
        };
        let learn = core::mem::take(&mut self.learn);
        let immediate = |action| KeyRoute::Issue(order(stamp, action, shift));
        match key {
            Hotkey::Stop => return Ok(immediate(Action::Stop)),
            Hotkey::Hold => return Ok(immediate(Action::Hold)),
            Hotkey::Move => {}
            Hotkey::Attack => pending.intent = Intent::Attack,
            Hotkey::Cast(position) | Hotkey::Quick(position) | Hotkey::Alternate(position) => {
                let index = match position {
                    AbilityKeybind::Slot(n) => usize::from(n),
                    AbilityKeybind::Ultimate => actor
                        .abilities
                        .iter()
                        .position(|a| {
                            a.visible
                                && bota_core::ability_def(a.id).is_some_and(|def| def.ultimate)
                        })
                        .ok_or(InputError::InvalidSlot)?,
                };
                let slot = AbilitySlot(u8::try_from(index).map_err(|_| InputError::InvalidSlot)?);
                let ability = actor
                    .abilities
                    .get(index)
                    .filter(|a| a.visible)
                    .ok_or(InputError::InvalidSlot)?;
                if learn {
                    return Ok(immediate(Action::Learn(slot)));
                }
                if matches!(key, Hotkey::Alternate(_)) {
                    let action = match ability.alternate_action {
                        Some(AlternateAction::ToggleAuto) => Action::ToggleAuto(slot),
                        Some(AlternateAction::SelfUnit) => {
                            Action::Cast(slot, Target::Unit(actor.id))
                        }
                        Some(AlternateAction::SelfPosition) => {
                            Action::Cast(slot, Target::Pos(actor.pos))
                        }
                        _ => return Ok(KeyRoute::Ignored),
                    };
                    return Ok(immediate(action));
                }
                pending.intent = Intent::Spell(slot);
                pending.aim = ability.aim;
            }
            _ => unreachable!("local shortcuts already handled"),
        }
        Ok(self.arm(pending, matches!(key, Hotkey::Quick(_))))
    }

    pub fn key_up(&self, chord: Chord) -> KeyRoute {
        if self.keys.lookup(chord) == Some(Hotkey::Scoreboard) {
            KeyRoute::Scoreboard(false)
        } else {
            KeyRoute::Ignored
        }
    }

    pub fn ability(&mut self, button: AbilityPress, shift: bool) -> KeyRoute {
        self.pending = None;
        let (first, seat, actor, layout, slot, aim) = button.parts();
        if core::mem::take(&mut self.learn) {
            return KeyRoute::Issue(Input::Play(first, Action::Learn(slot)));
        }
        self.arm(
            Pending {
                first,
                seat,
                actor,
                layout,
                intent: Intent::Spell(slot),
                aim,
                shift,
            },
            false,
        )
    }

    fn arm(&mut self, intent: Pending, quick: bool) -> KeyRoute {
        if let Intent::Spell(slot) = intent.intent
            && intent.aim == Aim::Own
        {
            return KeyRoute::Issue(order(
                intent.first,
                Action::Cast(slot, Target::None),
                intent.shift,
            ));
        }
        let aim = intent.aim;
        self.pending = Some(intent);
        if quick {
            KeyRoute::Quick(aim)
        } else {
            KeyRoute::Aim(aim)
        }
    }

    /// Validate the origin against the release cut. A stale aim is consumed,
    /// including when the same ability ID is back in the slot after a swap.
    pub fn release(&mut self, ray: &Picker<'_, '_>) -> Result<Option<Input>, InputError> {
        let Some(pending) = self.pending.take() else {
            return Ok(None);
        };
        let frame = ray.frame();
        let stamp = frame.presented();
        let first = pending.first;
        if (first.match_id, first.viewer, first.epoch)
            != (stamp.match_id, stamp.viewer, stamp.epoch)
            || first.sequence > stamp.sequence
        {
            return Err(InputError::StaleFrame);
        }
        let actor = frame
            .hero(pending.seat)
            .ok_or(InputError::NoHero)?
            .observation();
        if actor.id != pending.actor {
            return Err(InputError::ChangedBinding);
        }
        let ground = || ray.ground().map_err(|_| InputError::InvalidTarget);
        let target = ray.hit().map(|h| Target::Unit(h.id()));
        let action = match pending.intent {
            Intent::Move => Action::Move(ground()?),
            Intent::Attack => Action::Attack(match target {
                Some(unit) => unit,
                None => Target::Pos(ground()?),
            }),
            Intent::Spell(slot) => {
                if actor.ability_layout_epoch != pending.layout
                    || actor
                        .abilities
                        .get(usize::from(slot.0))
                        .is_none_or(|a| !a.visible || a.aim != pending.aim)
                {
                    return Err(InputError::ChangedBinding);
                }
                let aim = match pending.aim {
                    Aim::Unit => target.ok_or(InputError::InvalidTarget)?,
                    Aim::Building if target.is_some() => target.ok_or(InputError::InvalidTarget)?,
                    Aim::Point | Aim::Building | Aim::Tree => Target::Pos(ground()?),
                    Aim::Vector | Aim::Own => return Err(InputError::InvalidTarget),
                };
                Action::Cast(slot, aim)
            }
        };
        Ok(Some(order(stamp, action, pending.shift)))
    }
}

fn order(stamp: Presented, action: Action, shift: bool) -> Input {
    let input = Input::Play(stamp, action);
    if shift { input.with_shift() } else { input }
}
