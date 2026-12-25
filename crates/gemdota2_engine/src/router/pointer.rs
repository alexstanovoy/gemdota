//! The retained UI gets first refusal. A primary press never falls through
//! to another owner when its panel or unit disappears during capture.
use super::{InputRouter, KeyRoute};
use crate::api::{Action, AllyClick, Input, InputError, Instant, MatchHud, PickError, Picker};
use dotaoss_proto::{EntityId, Target};
use gemdota2_ui::{PanelId, Pointer, PointerEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gesture {
    Move,
    Down,
    Up,
    Context(AllyClick),
}

#[derive(Clone, Copy, Debug)]
pub struct PointerInput {
    pub at: Instant,
    pub source: Pointer,
    pub gesture: Gesture,
    pub shift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hover {
    Panel(PanelId),
    Unit(EntityId),
    Ground,
}

#[derive(Debug)]
pub enum PointerError {
    StaleFrame,
    Viewport,
    Ui(gemdota2_ui::Error),
    Order(InputError),
    Pick(PickError),
}

/// The unit under the cursor that `holder` can hand an item to: another of its own side, with a
/// bag. Over anything else the item is laid down on the ground there.
fn item_taker(ray: &Picker<'_, '_>, holder: EntityId) -> Option<EntityId> {
    let taker = ray.frame().unit(ray.hit()?.id())?.observation();
    let giver = ray.frame().unit(holder)?.observation();
    let takes = taker.id != holder && taker.team == giver.team && !taker.items.is_empty();
    takes.then_some(taker.id)
}

impl InputRouter {
    pub fn pointer_lost(
        &mut self,
        hud: &mut MatchHud,
        at: Instant,
        source: Pointer,
    ) -> Result<(), PointerError> {
        if self.captured.is_some_and(|(owner, _)| owner != source) {
            return Ok(());
        }
        hud.pointer(at, source, PointerEvent::Lost)
            .map_err(PointerError::Ui)?;
        self.captured = None;
        self.cancel();
        Ok(())
    }

    /// Both surfaces consume a single cursor in the displayed safe rectangle.
    pub fn pointer(
        &mut self,
        hud: &mut MatchHud,
        input: PointerInput,
        ray: &Picker<'_, '_>,
    ) -> Result<(Option<Hover>, KeyRoute), PointerError> {
        if let Some((owner, hover)) = self.captured
            && owner != input.source
        {
            return Ok((Some(hover), KeyRoute::Ignored));
        }
        let displayed = hud.displayed().ok_or(PointerError::StaleFrame)?;
        if displayed.stamp != ray.frame().presented() {
            return Err(PointerError::StaleFrame);
        }
        let point = ray
            .hud_point(hud.ui().viewport())
            .ok_or(PointerError::Viewport)?;
        let event = match input.gesture {
            Gesture::Down => PointerEvent::Down(point),
            Gesture::Up => PointerEvent::Up(point),
            Gesture::Move | Gesture::Context(_) => PointerEvent::Move(point),
        };
        let carried = hud.is_carrying_item();
        let button = hud
            .pointer_with_modifiers(input.at, input.source, event, input.shift, false)
            .map_err(PointerError::Ui)?;
        // A carried item hovers no panel, but the panels still hide the world.
        let hides = carried || hud.is_carrying_item();
        let hidden = hides.then(|| hud.ui().hit_test(point)).flatten();
        let hover = if let Some(panel) = hud.ui().hovered().or(hidden) {
            Hover::Panel(panel)
        } else if let Some(id) = self.hovered_unit(ray) {
            Hover::Unit(id)
        } else {
            Hover::Ground
        };
        let shift = |command: crate::api::Input| {
            if input.shift {
                command.with_shift()
            } else {
                command
            }
        };
        let route = match input.gesture {
            Gesture::Down => {
                self.captured.get_or_insert((input.source, hover));
                match button {
                    Some(crate::api::HudPress::Command(command)) => {
                        self.cancel();
                        KeyRoute::Issue(command)
                    }
                    Some(crate::api::HudPress::Commands(commands)) => {
                        self.cancel();
                        KeyRoute::IssueBatch(commands)
                    }
                    Some(crate::api::HudPress::FocusWorld(pos)) => KeyRoute::FocusWorld(pos),
                    Some(crate::api::HudPress::MinimapPing(pos)) => KeyRoute::MinimapPing(pos),
                    Some(crate::api::HudPress::Portrait { held }) => KeyRoute::Portrait { held },
                    _ => {
                        if !matches!(hover, Hover::Panel(_))
                            && let Err(error) = self.begin_drag(ray)
                        {
                            self.captured = None;
                            return Err(PointerError::Order(error));
                        }
                        KeyRoute::Ignored
                    }
                }
            }
            Gesture::Move => match button {
                Some(crate::api::HudPress::Command(command)) => KeyRoute::Issue(command),
                Some(crate::api::HudPress::FocusWorld(pos)) => KeyRoute::FocusWorld(pos),
                _ => KeyRoute::Ignored,
            },
            Gesture::Up => match self.captured.take() {
                Some((_, Hover::Panel(_))) => {
                    button.map_or(KeyRoute::Ignored, |button| match button {
                        crate::api::HudPress::Scan(stamp, seat) => self.scan(stamp, seat),
                        crate::api::HudPress::Command(command) => {
                            self.cancel();
                            KeyRoute::Issue(command)
                        }
                        crate::api::HudPress::Commands(commands) => {
                            self.cancel();
                            KeyRoute::IssueBatch(commands)
                        }
                        crate::api::HudPress::Ability(ability) => {
                            self.ability(ability, input.shift, ray.frame(), input.at)
                        }
                        crate::api::HudPress::FocusWorld(pos) => KeyRoute::FocusWorld(pos),
                        crate::api::HudPress::MinimapPing(pos) => KeyRoute::MinimapPing(pos),
                        crate::api::HudPress::Portrait { held } => KeyRoute::Portrait { held },
                        crate::api::HudPress::PutItem { holder, slot } => {
                            self.cancel();
                            let unit = item_taker(ray, holder).map(Target::Unit);
                            let target = unit.or_else(|| ray.ground().ok().map(Target::Pos));
                            target.map_or(KeyRoute::Ignored, |target| {
                                let put = Action::Put(slot, target);
                                KeyRoute::Issue(shift(Input::Play(ray.frame().presented(), put)))
                            })
                        }
                        crate::api::HudPress::LeaveMatch => KeyRoute::LeaveMatch,
                        crate::api::HudPress::Disconnect => KeyRoute::Disconnect,
                        crate::api::HudPress::OpenSettings => KeyRoute::OpenSettings,
                        crate::api::HudPress::ToggleScoreboard => KeyRoute::ToggleScoreboard,
                        crate::api::HudPress::HudStateChanged => KeyRoute::HudStateChanged,
                    })
                }
                Some((_, origin)) if self.drag().is_some() || !matches!(hover, Hover::Panel(_)) => {
                    let down_unit = match origin {
                        Hover::Unit(id) => Some(id),
                        _ => None,
                    };
                    match self
                        .release_with_down(ray, down_unit)
                        .map_err(PointerError::Order)?
                    {
                        Some(command) => KeyRoute::Issue(shift(command)),
                        None if origin == hover => ray.hit().map_or(KeyRoute::Ignored, |hit| {
                            if input.shift {
                                KeyRoute::Issue(hit.toggle_select())
                            } else {
                                KeyRoute::Issue(hit.select())
                            }
                        }),
                        None => KeyRoute::Ignored,
                    }
                }
                _ => KeyRoute::Ignored,
            },
            Gesture::Context(_) if self.drag().is_some() => {
                self.cancel();
                KeyRoute::Cancelled
            }
            Gesture::Context(allies) if self.captured.is_none() => {
                if matches!(hover, Hover::Panel(_)) {
                    match hud.context_click(point, input.shift, input.at) {
                        Some(crate::api::HudPress::Command(cmd)) => {
                            self.cancel();
                            KeyRoute::Issue(cmd)
                        }
                        Some(crate::api::HudPress::HudStateChanged) => KeyRoute::HudStateChanged,
                        _ => KeyRoute::Ignored,
                    }
                } else if self.has_pending_or_learn() && !self.preferences.moves_after_cancel {
                    self.cancel();
                    KeyRoute::Cancelled
                } else if let Some(seat) = displayed.command_seat {
                    self.cancel();
                    let command = ray.context(seat, allies).map_err(PointerError::Pick)?;
                    let is_straight = self.preferences.alt_moves_straight && hud.is_alt_held();
                    let is_attacked = |ally| {
                        let ally = ray.frame().unit(ally);
                        ally.is_some_and(|ally| {
                            self.preferences.on_ally.attacks(ally.observation())
                        })
                    };
                    KeyRoute::Issue(shift(match command {
                        Input::Play(stamp, Action::Move(to)) if is_straight => {
                            Input::Play(stamp, Action::MoveDirection(to))
                        }
                        Input::Play(stamp, Action::Follow(ally)) if is_attacked(ally) => {
                            Input::Play(stamp, Action::Attack(Target::Unit(ally)))
                        }
                        command => command,
                    }))
                } else {
                    KeyRoute::Ignored
                }
            }
            _ => KeyRoute::Ignored,
        };
        let touching = matches!(
            (input.source, input.gesture),
            (Pointer::Touch(_), Gesture::Up)
        );
        Ok(((!touching).then_some(hover), route))
    }
}
