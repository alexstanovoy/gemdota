//! Key and HUD gestures share one pending aim. Commands retain the displayed
//! observation. Final admission still runs when the app consumes the input.
mod pointer;
use crate::api::{
    AbilityKeybind, AbilityPress, Action, Chord, Control, Hotkey, Input, InputError, Keys,
    MatchSnapshot, PauseRight, Picker, PlaybackKey, Presented, Tick, WorldFrame,
};
use crate::input::Binding;
use dotaoss_proto::{AbilitySlot, Aim, AlternateAction, Audience, EntityId, SlotId, Target, Vec2};
pub use pointer::{Gesture, Hover, PointerError, PointerInput};

#[must_use]
#[derive(Debug)]
pub enum KeyRoute {
    Ignored,
    Consumed,
    Cancelled,
    Chat(Audience),
    Scoreboard(bool),
    ShopToggle,
    PurchaseQuickbuy,
    PurchaseSticky,
    TalentTree,
    CenterHero,
    FocusWorld(Vec2),
    MinimapPing(Vec2),
    LeaveMatch,
    OpenSettings,
    ToggleScoreboard,
    HudStateChanged,
    Learn,
    Aim(Aim),
    Quick(Aim),
    Issue(Input),
    IssueBatch(alloc::vec::Vec<Input>),
}

#[derive(Clone, Copy)]
enum Intent {
    Scan,
    Move,
    Attack,
    Spell(Binding),
}

struct Pending {
    first: Presented,
    seat: SlotId,
    actor: Option<EntityId>,
    intent: Intent,
    shift: bool,
}

pub struct InputRouter {
    keys: Keys,
    captured: Option<(gemdota2_ui::Pointer, Hover)>,
    pending: Option<Pending>,
    learn: bool,
}

impl InputRouter {
    pub fn new(keys: Keys) -> Self {
        Self {
            keys,
            captured: None,
            pending: None,
            learn: false,
        }
    }

    pub fn cancel(&mut self) {
        self.pending = None;
        self.learn = false;
    }

    #[must_use]
    pub fn has_pending_or_learn(&self) -> bool {
        self.pending.is_some() || self.learn
    }

    #[must_use]
    pub fn keys(&self) -> &Keys {
        &self.keys
    }

    pub fn keys_mut(&mut self) -> &mut Keys {
        &mut self.keys
    }

    /// Mode-blind physical down edge routed through one `Keys` table and `MatchSnapshot`.
    /// OS key-repeat edges (`repeat == true`) are ignored for all bound hotkeys while still
    /// reporting `KeyRoute::Consumed` so browser hosts suppress default key actions.
    pub fn press_snapshot(
        &mut self,
        chord: Chord,
        repeat: bool,
        snap: &MatchSnapshot<'_>,
    ) -> Result<KeyRoute, InputError> {
        let Some((key, shift)) = self.keys.command(chord) else {
            return Ok(KeyRoute::Ignored);
        };
        if repeat {
            return Ok(KeyRoute::Consumed);
        }
        match key {
            Hotkey::Scoreboard => {
                if snap.authority.seat.is_some()
                    && snap.selected_units.len() > 1
                    && chord == "TAB".parse::<Chord>().expect("TAB chord")
                {
                    return Ok(KeyRoute::Issue(Input::CycleSelected));
                }
                return Ok(KeyRoute::Scoreboard(true));
            }
            Hotkey::CycleSelected | Hotkey::CycleSelectedPrev => {
                if snap.authority.seat.is_some() {
                    return if snap.selected_units.len() > 1 {
                        let input = if key == Hotkey::CycleSelectedPrev {
                            Input::CycleSelectedPrev
                        } else {
                            Input::CycleSelected
                        };
                        Ok(KeyRoute::Issue(input))
                    } else {
                        Ok(KeyRoute::Consumed)
                    };
                }
                return Ok(KeyRoute::Scoreboard(true));
            }
            Hotkey::ShopToggle => return Ok(KeyRoute::ShopToggle),
            Hotkey::TalentTree => return Ok(KeyRoute::TalentTree),
            Hotkey::TeamChat | Hotkey::AllChat if snap.authority.seek.is_none() => {
                self.cancel();
                let audience = if snap.authority.seat.is_none() {
                    Audience::Spectators
                } else if key == Hotkey::TeamChat {
                    Audience::Team
                } else {
                    Audience::All
                };
                return Ok(KeyRoute::Chat(audience));
            }
            Hotkey::Cancel => {
                self.cancel();
                return Ok(KeyRoute::Cancelled);
            }
            Hotkey::Pause => return Ok(self.route_pause(snap)),
            Hotkey::Playback(pb) => return Ok(self.route_playback(pb, snap)),
            _ => {}
        }
        let Some(seat) = snap.authority.seat else {
            // Observer / recording: if an imported profile shadowed a playback key (e.g. F1),
            // allow the fallback playback keybinding when unseated.
            if let Some(pb) = self.keys.lookup_playback(chord) {
                return Ok(self.route_playback(pb, snap));
            }
            return Ok(KeyRoute::Ignored);
        };
        let Some(frame) = snap.frame.as_ref() else {
            return Ok(KeyRoute::Ignored);
        };
        self.route_seated_key(key, shift, frame, seat, snap.selected_unit)
    }

    fn route_pause(&self, snap: &MatchSnapshot<'_>) -> KeyRoute {
        match snap.authority.pause {
            PauseRight::Local => {
                let paused = snap.playback.is_some_and(|p| p.paused);
                let ctl = if paused {
                    Control::Resume
                } else {
                    Control::Pause
                };
                KeyRoute::Issue(Input::Transport(ctl))
            }
            PauseRight::Request => {
                let ctl = if snap.pause.is_some() {
                    Control::Resume
                } else {
                    Control::Pause
                };
                KeyRoute::Issue(Input::Transport(ctl))
            }
            PauseRight::Denied => KeyRoute::Ignored,
        }
    }

    fn route_playback(&mut self, key: PlaybackKey, snap: &MatchSnapshot<'_>) -> KeyRoute {
        let auth = snap.authority;
        match key {
            PlaybackKey::CenterHero => KeyRoute::CenterHero,
            PlaybackKey::FocusSeat(idx) => {
                if snap.frame.is_some() {
                    KeyRoute::Issue(Input::Focus(Some(SlotId(idx))))
                } else {
                    KeyRoute::Ignored
                }
            }
            PlaybackKey::TogglePause if auth.pause == PauseRight::Local => {
                let paused = snap.playback.is_some_and(|p| p.paused);
                let ctl = if paused {
                    Control::Resume
                } else {
                    Control::Pause
                };
                KeyRoute::Issue(Input::Transport(ctl))
            }
            PlaybackKey::Slower if auth.rate => snap.playback.map_or(KeyRoute::Ignored, |pb| {
                KeyRoute::Issue(Input::Transport(Control::Rate(pb.speed.slower())))
            }),
            PlaybackKey::Faster if auth.rate => snap.playback.map_or(KeyRoute::Ignored, |pb| {
                KeyRoute::Issue(Input::Transport(Control::Rate(pb.speed.faster())))
            }),
            PlaybackKey::SeekBack => {
                let (Some((first, _)), Some(frame)) = (auth.seek, snap.frame.as_ref()) else {
                    return KeyRoute::Ignored;
                };
                let step = u32::from(frame.rate().per_second()) * 5;
                let target = frame.header().tick.saturating_sub(step).max(first.index());
                KeyRoute::Issue(Input::Transport(Control::Seek(Tick::new(target))))
            }
            PlaybackKey::SeekForward => {
                let (Some(_), Some(frame)) = (auth.seek, snap.frame.as_ref()) else {
                    return KeyRoute::Ignored;
                };
                let step = u32::from(frame.rate().per_second()) * 5;
                let target = frame.header().tick.saturating_add(step);
                KeyRoute::Issue(Input::Transport(Control::Seek(Tick::new(target))))
            }
            PlaybackKey::Perspective(perspective) if auth.perspectives.contains(perspective) => {
                KeyRoute::Issue(Input::Perspective(perspective))
            }
            _ => KeyRoute::Ignored,
        }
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
        self.route_seated_key(key, shift, frame, seat, None)
    }

    fn route_seated_key(
        &mut self,
        key: Hotkey,
        shift: bool,
        frame: &WorldFrame<'_>,
        seat: SlotId,
        selected_unit: Option<EntityId>,
    ) -> Result<KeyRoute, InputError> {
        match key {
            Hotkey::Scoreboard => return Ok(KeyRoute::Scoreboard(true)),
            Hotkey::ShopToggle => return Ok(KeyRoute::ShopToggle),
            Hotkey::PurchaseQuickbuy => return Ok(KeyRoute::PurchaseQuickbuy),
            Hotkey::PurchaseSticky => return Ok(KeyRoute::PurchaseSticky),
            Hotkey::TalentTree => return Ok(KeyRoute::TalentTree),
            Hotkey::Cancel => {
                self.cancel();
                return Ok(KeyRoute::Cancelled);
            }
            Hotkey::Pause | Hotkey::Playback(_) => return Ok(KeyRoute::Ignored),
            Hotkey::TeamChat | Hotkey::AllChat => {
                self.cancel();
                return Ok(KeyRoute::Chat(if key == Hotkey::TeamChat {
                    Audience::Team
                } else {
                    Audience::All
                }));
            }
            Hotkey::Glyph => {
                self.cancel();
                return Ok(KeyRoute::Issue(Input::Play(
                    frame.presented(),
                    Action::Glyph,
                )));
            }
            Hotkey::Scan => return Ok(self.scan(frame.presented(), seat)),
            Hotkey::Courier(command) => {
                self.cancel();
                return Ok(KeyRoute::Issue(Input::Courier(frame.presented(), command)));
            }
            Hotkey::SelectHero | Hotkey::SelectCourier => {
                self.cancel();
                let unit = if key == Hotkey::SelectHero {
                    frame.hero(seat).ok_or(InputError::NoHero)?
                } else {
                    frame.courier(seat).ok_or(InputError::NoCourier)?
                };
                return Ok(KeyRoute::Issue(Input::Select(
                    frame.presented(),
                    unit.observation().id,
                )));
            }
            Hotkey::CycleSelected => {
                self.cancel();
                return Ok(KeyRoute::Issue(Input::CycleSelected));
            }
            Hotkey::CycleSelectedPrev => {
                self.cancel();
                return Ok(KeyRoute::Issue(Input::CycleSelectedPrev));
            }
            Hotkey::Learn => {
                self.cancel();
                self.learn = true;
                return Ok(KeyRoute::Learn);
            }
            _ => {}
        }
        self.pending = None;
        let actor_sample = selected_unit
            .and_then(|id| frame.unit(id))
            .filter(|u| frame.unit_controllable_by(u.observation(), seat))
            .or_else(|| frame.hero(seat))
            .ok_or(InputError::NoHero)?;
        let actor = actor_sample.observation();
        let stamp = frame.presented();
        let intent = match key {
            Hotkey::Move => Intent::Move,
            Hotkey::Attack => Intent::Attack,
            Hotkey::Hold | Hotkey::Stop => {
                self.learn = false;
                let action = if key == Hotkey::Stop {
                    Action::Stop
                } else {
                    Action::Hold
                };
                return Ok(KeyRoute::Issue(order(stamp, action, shift)));
            }
            Hotkey::Cast(position) | Hotkey::Quick(position) | Hotkey::Alternate(position) => {
                let slot = position.resolve(actor)?;
                let binding = Binding::at(frame.shop_view(), actor, seat, slot)
                    .ok_or(InputError::InvalidSlot)?;
                if matches!(key, Hotkey::Alternate(_)) {
                    self.learn = false;
                    let action = match binding.alternate {
                        Some(AlternateAction::ToggleAuto) => Action::ToggleAuto(slot),
                        Some(AlternateAction::SelfUnit) => {
                            Action::Cast(slot, Target::Unit(actor.id))
                        }
                        Some(AlternateAction::SelfPosition) => {
                            Action::Cast(slot, Target::Pos(actor.pos))
                        }
                        _ => return Ok(KeyRoute::Ignored),
                    };
                    return Ok(KeyRoute::Issue(order(stamp, action, shift)));
                }
                return Ok(self.arm(
                    AbilityPress { stamp, binding },
                    shift,
                    matches!(key, Hotkey::Quick(_)),
                ));
            }
            _ => unreachable!("local shortcuts already handled"),
        };
        self.learn = false;
        self.pending = Some(Pending {
            first: stamp,
            seat,
            actor: Some(actor.id),
            intent,
            shift,
        });
        Ok(KeyRoute::Aim(Aim::Point))
    }

    pub fn key_up(&self, chord: Chord) -> KeyRoute {
        if matches!(
            self.keys.lookup(chord),
            Some(Hotkey::Scoreboard | Hotkey::CycleSelected | Hotkey::CycleSelectedPrev)
        ) {
            KeyRoute::Scoreboard(false)
        } else {
            KeyRoute::Ignored
        }
    }

    fn scan(&mut self, first: Presented, seat: SlotId) -> KeyRoute {
        self.cancel();
        self.pending = Some(Pending {
            first,
            seat,
            actor: None,
            intent: Intent::Scan,
            shift: false,
        });
        KeyRoute::Aim(Aim::Point)
    }
    pub fn ability(&mut self, button: AbilityPress, shift: bool) -> KeyRoute {
        self.arm(button, shift, false)
    }

    fn arm(&mut self, button: AbilityPress, shift: bool, quick: bool) -> KeyRoute {
        self.pending = None;
        let AbilityPress { stamp, binding } = button;
        if core::mem::take(&mut self.learn) {
            return KeyRoute::Issue(Input::Play(stamp, Action::Learn(binding.slot)));
        }
        if binding.aim == Aim::Own {
            return KeyRoute::Issue(order(
                stamp,
                Action::Cast(binding.slot, Target::None),
                shift,
            ));
        }
        self.pending = Some(Pending {
            first: stamp,
            seat: binding.seat,
            actor: Some(binding.actor),
            intent: Intent::Spell(binding),
            shift,
        });
        if quick {
            KeyRoute::Quick(binding.aim)
        } else {
            KeyRoute::Aim(binding.aim)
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
        let ground = || ray.ground().map_err(|_| InputError::InvalidTarget);
        if matches!(pending.intent, Intent::Scan) {
            return Ok(Some(Input::Play(stamp, Action::Scan(ground()?))));
        }
        let actor = pending
            .actor
            .and_then(|id| frame.unit(id))
            .filter(|u| frame.unit_controllable_by(u.observation(), pending.seat))
            .or_else(|| frame.hero(pending.seat))
            .ok_or(InputError::NoHero)?
            .observation();
        if Some(actor.id) != pending.actor {
            return Err(InputError::ChangedBinding);
        }
        let target = ray.hit().map(|h| Target::Unit(h.id()));
        let action = match pending.intent {
            Intent::Scan => unreachable!("team scan does not require a body"),
            Intent::Move => Action::Move(ground()?),
            Intent::Attack => Action::Attack(match target {
                Some(unit) => unit,
                None => Target::Pos(ground()?),
            }),
            Intent::Spell(binding) => {
                if Binding::at(frame.shop_view(), actor, pending.seat, binding.slot)
                    != Some(binding)
                {
                    return Err(InputError::ChangedBinding);
                }
                let aim = match (binding.aim, target) {
                    (Aim::Unit | Aim::Building, Some(unit)) => unit,
                    (Aim::Point | Aim::Building | Aim::Tree, _) => Target::Pos(ground()?),
                    _ => return Err(InputError::InvalidTarget),
                };
                Action::Cast(binding.slot, aim)
            }
        };
        Ok(Some(order(stamp, action, pending.shift)))
    }
}

fn order(stamp: Presented, action: Action, shift: bool) -> Input {
    let input = Input::Play(stamp, action);
    if shift { input.with_shift() } else { input }
}

impl AbilityKeybind {
    fn resolve(self, actor: &dotaoss_proto::UnitView) -> Result<AbilitySlot, InputError> {
        match self {
            Self::Slot(index) => Ok(AbilitySlot(index)),
            Self::Ultimate => actor
                .abilities
                .iter()
                .position(|a| {
                    a.visible && dotaoss_core::ability_def(a.id).is_some_and(|def| def.ultimate)
                })
                .and_then(|i| u8::try_from(i).ok())
                .map(AbilitySlot)
                .ok_or(InputError::InvalidSlot),
        }
    }
}
