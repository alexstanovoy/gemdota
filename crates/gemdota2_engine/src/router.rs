//! Key and HUD gestures share one pending aim. Commands retain the displayed
//! observation. Final admission still runs when the app consumes the input.
mod cursor;
mod pointer;
use crate::api::{
    AbilityKeybind, AbilityPress, Action, CastSlot, Chord, Control, Duration, Hotkey, Input,
    InputError, Instant, Keys, MatchSnapshot, PauseRight, Picker, PlaybackKey, Presented, Tick,
    WorldFrame,
};
use crate::input::{Binding, item_at};
use dotaoss_proto::{
    AbilitySlot, Aim, AlternateAction, Audience, EntityId, RejectReason, SlotId, Target, Vec2,
};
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
    /// What was pressed cannot be used now, wherever it would be aimed. There is no slot if the
    /// unit that would use it is gone.
    Refused(Option<CastSlot>, RejectReason),
    Issue(Input),
    IssueBatch(alloc::vec::Vec<Input>),
}

/// How the player wants abilities and items to be cast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CastPreferences {
    /// Cast at the cursor as soon as the key is pressed.
    pub quick_abilities: bool,
    pub quick_items: bool,
    /// Pressing twice casts on oneself.
    pub double_tap_abilities: bool,
    pub double_tap_items: bool,
    /// The longest time between the two.
    pub double_tap: Duration,
    /// ALT with the key does at once what pressing it twice does.
    pub alt_double_tap: bool,
}

impl Default for CastPreferences {
    fn default() -> Self {
        Self {
            quick_abilities: false,
            quick_items: false,
            double_tap_abilities: true,
            double_tap_items: true,
            double_tap: Duration::from_nanos(600_000_000),
            alt_double_tap: true,
        }
    }
}

/// How a button that casts was pressed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Press {
    Aimed,
    Quick,
    Alternate,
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
    /// The button pressed last, while a second press of it can still be a double tap.
    tap: Option<(Instant, Binding)>,
    learn: bool,
    preferences: CastPreferences,
}

impl InputRouter {
    pub fn new(keys: Keys) -> Self {
        Self {
            keys,
            captured: None,
            pending: None,
            tap: None,
            learn: false,
            preferences: CastPreferences::default(),
        }
    }

    pub fn set_preferences(&mut self, preferences: CastPreferences) {
        self.preferences = preferences;
    }

    pub fn cancel(&mut self) {
        self.pending = None;
        self.tap = None;
        self.learn = false;
    }

    #[must_use]
    pub fn has_pending_or_learn(&self) -> bool {
        self.pending.is_some() || self.learn
    }

    /// Stop aiming for a unit that fell or is no longer the player's to command.
    pub fn keep_up(&mut self, frame: &WorldFrame<'_>) {
        let Some(Pending {
            seat,
            actor: Some(actor),
            ..
        }) = self.pending
        else {
            return;
        };
        let obeys = frame.unit(actor).is_some_and(|unit| {
            let unit = unit.observation();
            unit.hp > 0 && frame.unit_controllable_by(unit, seat)
        });
        if !obeys {
            self.cancel();
        }
    }

    /// Whether the next click says what an order is aimed at.
    #[must_use]
    pub fn aims(&self) -> bool {
        self.pending.is_some()
    }

    /// The unit whose cast waits for an aim, and how far it reaches, in whole world units.
    #[must_use]
    pub fn reach(&self, frame: &WorldFrame<'_>) -> Option<(EntityId, i32)> {
        let Intent::Spell(binding) = self.pending.as_ref()?.intent else {
            return None;
        };
        let actor = frame.unit(binding.actor)?.observation();
        let range = match binding.slot {
            CastSlot::Ability(slot) => actor.abilities.get(usize::from(slot.0))?.range?,
            CastSlot::Item(slot) => item_at(actor, binding.seat, slot)?.range,
        };
        (range > 0).then_some((actor.id, range))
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
        self.route_seated_key(key, shift, frame, seat, snap.selected_unit, Some(snap.at))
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
        self.route_seated_key(key, shift, frame, seat, None, None)
    }

    fn route_seated_key(
        &mut self,
        key: Hotkey,
        shift: bool,
        frame: &WorldFrame<'_>,
        seat: SlotId,
        selected_unit: Option<EntityId>,
        at: Option<Instant>,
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
        let Some(actor) = selected_unit
            .and_then(|id| frame.unit(id))
            .filter(|u| frame.unit_controllable_by(u.observation(), seat))
            .or_else(|| frame.hero(seat))
        else {
            self.cancel();
            let own = frame.players().iter().find(|player| player.slot == seat);
            return if own.is_some_and(|player| !player.respawn_left.is_zero()) {
                Ok(KeyRoute::Refused(None, RejectReason::HeroDead))
            } else {
                Err(InputError::NoHero)
            };
        };
        let actor = actor.observation();
        let stamp = frame.presented();
        let intent = match key {
            Hotkey::Move => Intent::Move,
            Hotkey::Attack => Intent::Attack,
            Hotkey::Hold | Hotkey::Stop => {
                self.cancel();
                let action = if key == Hotkey::Stop {
                    Action::Stop
                } else {
                    Action::Hold
                };
                return Ok(KeyRoute::Issue(order(stamp, action, shift)));
            }
            Hotkey::Cast(place) | Hotkey::Quick(place) | Hotkey::Alternate(place) => {
                let slot = place.resolve(actor)?;
                let press = match key {
                    Hotkey::Alternate(_) => Press::Alternate,
                    Hotkey::Quick(_) => Press::Quick,
                    _ if self.preferences.quick(slot) => Press::Quick,
                    _ => Press::Aimed,
                };
                let Some(binding) = Binding::at(frame.shop_view(), actor, seat, slot) else {
                    return match slot {
                        CastSlot::Item(_) => {
                            Ok(KeyRoute::Refused(Some(slot), RejectReason::EmptySlot))
                        }
                        CastSlot::Ability(_) => Err(InputError::InvalidSlot),
                    };
                };
                let button = AbilityPress { stamp, binding };
                return Ok(self.arm(button, press, shift, frame, at));
            }
            _ => unreachable!("local shortcuts already handled"),
        };
        self.learn = false;
        self.tap = None;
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

    fn ability(
        &mut self,
        button: AbilityPress,
        shift: bool,
        frame: &WorldFrame<'_>,
        at: Instant,
    ) -> KeyRoute {
        self.arm(button, Press::Aimed, shift, frame, Some(at))
    }

    fn arm(
        &mut self,
        button: AbilityPress,
        press: Press,
        shift: bool,
        frame: &WorldFrame<'_>,
        at: Option<Instant>,
    ) -> KeyRoute {
        let AbilityPress { stamp, binding } = button;
        if self.learn
            && press != Press::Alternate
            && let CastSlot::Ability(slot) = binding.slot
        {
            self.cancel();
            return KeyRoute::Issue(Input::Play(stamp, Action::Learn(slot)));
        }
        let Some(actor) = frame.unit(binding.actor).map(|unit| unit.observation()) else {
            self.cancel();
            return KeyRoute::Ignored;
        };
        let toggles = binding.alternate == Some(AlternateAction::ToggleAuto);
        let alternate = press == Press::Alternate && (self.preferences.alt_double_tap || toggles);
        // Two presses do not switch how an ability casts by itself, which only ALT does.
        let twice = !toggles && self.preferences.is_double_tap(binding, self.tap, at);
        let action = if alternate || twice {
            binding.alternate(actor, frame.map_id())
        } else {
            None
        };
        if let Some(reason) = binding.refusal(actor, action) {
            // Nothing came of the press, so what is being aimed still is. A dispenser that is out
            // of one ward switches to the other all the same when it is pressed again.
            if binding.alternate == Some(AlternateAction::SwitchMode) {
                self.tap = at.map(|at| (at, binding));
            }
            return KeyRoute::Refused(Some(binding.slot), reason);
        }
        self.cancel();
        if let Some(action) = action {
            return KeyRoute::Issue(order(stamp, action, shift));
        }
        let Some(aim) = binding.aim else {
            return KeyRoute::Refused(Some(binding.slot), RejectReason::NotCastable);
        };
        if aim == Aim::Own {
            return KeyRoute::Issue(order(stamp, binding.slot.cast(Target::None), shift));
        }
        self.tap = at.map(|at| (at, binding));
        self.pending = Some(Pending {
            first: stamp,
            seat: binding.seat,
            actor: Some(binding.actor),
            intent: Intent::Spell(binding),
            shift,
        });
        if press == Press::Quick {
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
                let aim = binding.aim.ok_or(InputError::InvalidTarget)?;
                let aim = match (aim, target) {
                    (Aim::Unit | Aim::Building, Some(unit)) => unit,
                    (Aim::Point | Aim::Building, _) => Target::Pos(ground()?),
                    (Aim::Tree, unit) => match (ray.tree(), unit) {
                        (Some(tree), _) => Target::Pos(tree),
                        (None, Some(unit)) if binding.is_given() => unit,
                        _ => return Err(InputError::NoTree),
                    },
                    _ => return Err(InputError::InvalidTarget),
                };
                binding.slot.cast(aim)
            }
        };
        self.tap = None;
        Ok(Some(order(stamp, action, pending.shift)))
    }
}

fn order(stamp: Presented, action: Action, shift: bool) -> Input {
    let input = Input::Play(stamp, action);
    if shift { input.with_shift() } else { input }
}

impl CastPreferences {
    fn quick(&self, slot: CastSlot) -> bool {
        match slot {
            CastSlot::Ability(_) => self.quick_abilities,
            CastSlot::Item(_) => self.quick_items,
        }
    }

    /// Whether pressing `button` at `at` is the second of two presses in a row.
    fn is_double_tap(
        &self,
        button: Binding,
        earlier: Option<(Instant, Binding)>,
        at: Option<Instant>,
    ) -> bool {
        let wanted = match button.slot {
            CastSlot::Ability(_) => self.double_tap_abilities,
            CastSlot::Item(_) => self.double_tap_items,
        };
        let (Some((first, pressed)), Some(at)) = (earlier, at) else {
            return false;
        };
        let close = at.since(first).is_ok_and(|gap| gap <= self.double_tap);
        wanted && close && pressed == button
    }
}

impl AbilityKeybind {
    fn resolve(self, actor: &dotaoss_proto::UnitView) -> Result<CastSlot, InputError> {
        match self {
            Self::Item(slot) => Ok(CastSlot::Item(slot)),
            Self::Slot(index) => Ok(CastSlot::Ability(AbilitySlot(index))),
            Self::Ultimate => actor
                .abilities
                .iter()
                .position(|a| {
                    a.visible && dotaoss_core::ability_def(a.id).is_some_and(|def| def.ultimate)
                })
                .and_then(|i| u8::try_from(i).ok())
                .map(|slot| CastSlot::Ability(AbilitySlot(slot)))
                .ok_or(InputError::InvalidSlot),
        }
    }
}
