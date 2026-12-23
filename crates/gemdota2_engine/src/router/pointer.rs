//! The retained UI gets first refusal. A primary press never falls through
//! to another owner when its panel or unit disappears during capture.
use super::{InputRouter, KeyRoute};
use crate::api::{AllyClick, InputError, Instant, MatchHud, PickError, Picker};
use dotaoss_proto::EntityId;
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
        let button = hud
            .pointer_with_modifiers(input.at, input.source, event, input.shift, false)
            .map_err(PointerError::Ui)?;
        let hover = if let Some(panel) = hud.ui().hovered() {
            Hover::Panel(panel)
        } else if let Some(hit) = ray.hit() {
            Hover::Unit(hit.id())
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
                    _ => KeyRoute::Ignored,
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
                        crate::api::HudPress::LeaveMatch => KeyRoute::LeaveMatch,
                        crate::api::HudPress::OpenSettings => KeyRoute::OpenSettings,
                        crate::api::HudPress::ToggleScoreboard => KeyRoute::ToggleScoreboard,
                        crate::api::HudPress::HudStateChanged => KeyRoute::HudStateChanged,
                    })
                }
                Some((_, origin)) if !matches!(hover, Hover::Panel(_)) => {
                    match self.release(ray).map_err(PointerError::Order)? {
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
            Gesture::Context(allies) if self.captured.is_none() => {
                if matches!(hover, Hover::Panel(_)) {
                    match hud.context_click(point, input.shift) {
                        Some(crate::api::HudPress::Command(cmd)) => {
                            self.cancel();
                            KeyRoute::Issue(cmd)
                        }
                        _ => KeyRoute::Ignored,
                    }
                } else if self.pending.is_some() || self.learn {
                    self.cancel();
                    KeyRoute::Cancelled
                } else if let Some(seat) = displayed.command_seat {
                    KeyRoute::Issue(shift(
                        ray.context(seat, allies).map_err(PointerError::Pick)?,
                    ))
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
