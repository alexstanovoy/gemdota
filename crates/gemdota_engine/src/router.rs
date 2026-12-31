//! Key and HUD gestures share one pending aim. Commands retain the displayed
//! observation. Final admission still runs when the app consumes the input.
mod aim;
mod cursor;
mod pointer;
mod preview;
use crate::api::{
    AbilityKeybind, AbilityPress, Action, CastSlot, Chord, Control, Duration, Hotkey, Input,
    InputError, Instant, Keys, MatchSnapshot, PauseRight, Picker, PlaybackKey, Presented, Tick,
    WorldFrame,
};
use crate::input::{Binding, item_at};
use crate::keys::SquadCommand;
use aim::Drag;
pub use aim::{AimShape, CastAim};
use dotaoss_core::{AlternateAction, ability_aimed_right, admission::TargetingContext};
use dotaoss_proto::{
    AbilitySlot, Aim, Audience, EntityId, RejectReason, SlotId, Target, UnitView, UpgradeKind, Vec2,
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
    /// The camera goes one step nearer, or one away.
    Zoom {
        is_nearer: bool,
    },
    FocusWorld(Vec2),
    MinimapPing(Vec2),
    /// The portrait of the selected unit is held, or was let go.
    Portrait {
        held: bool,
    },
    LeaveMatch,
    Disconnect,
    OpenSettings,
    ToggleScoreboard,
    HudStateChanged,
    /// A Scepter or a Shard was used that waits for the choice of what it does.
    ChooseUpgrade(UpgradeKind),
    Learn,
    Aim(Aim),
    Quick(Aim),
    /// What was pressed cannot be used now, wherever it would be aimed. There is no slot if the
    /// unit that would use it is gone.
    Refused(Option<CastSlot>, RejectReason),
    /// The other side paused the match, and it is too early to go on without it.
    StillPaused,
    Issue(Input),
    IssueBatch(alloc::vec::Vec<Input>),
}

/// How the player wants what a key calls to be aimed.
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
    /// What is cast at the cursor goes off as its key goes down, and not as it comes up.
    pub quick_on_press: bool,
    pub quick_attack: bool,
    pub quick_move: bool,
    /// ALT with a click on the ground walks straight there.
    pub alt_moves_straight: bool,
    /// The click of the right button that calls off an aim is an order as well.
    pub moves_after_cancel: bool,
    pub on_ally: OnAlly,
}

/// What of the right button on an ally is meant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnAlly {
    #[default]
    Follow,
    Attack,
    /// Attack one that may be denied, and follow any other.
    Deny,
}

impl OnAlly {
    fn attacks(self, ally: &UnitView) -> bool {
        match self {
            Self::Follow => false,
            Self::Attack => true,
            Self::Deny => dotaoss_core::is_deniable(ally.kind, ally.hp, ally.max_hp),
        }
    }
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
            quick_on_press: true,
            quick_attack: false,
            quick_move: false,
            alt_moves_straight: false,
            moves_after_cancel: true,
            on_ally: OnAlly::Follow,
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
    MoveDirection,
    Patrol,
    Attack,
    Spell(Binding),
}

/// Where a cast that is aimed by a drag begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragStart {
    Spot(Vec2),
    Unit(EntityId),
    Tree(Vec2),
}

struct Pending {
    first: Presented,
    seat: SlotId,
    actor: Option<EntityId>,
    intent: Intent,
    shift: bool,
    /// Set once the drag that aims a vector has begun.
    drag: Option<Drag>,
}

impl Pending {
    /// The button of a cast that a drag aims: first where it begins, then which way it goes.
    fn dragged(&self) -> Option<Binding> {
        match self.intent {
            Intent::Spell(binding) if binding.aim == Some(Aim::Vector) => Some(binding),
            _ => None,
        }
    }
}

pub struct InputRouter {
    keys: Keys,
    captured: Option<(gemdota_ui::Pointer, Hover)>,
    pending: Option<Pending>,
    /// The button pressed last, while a second press of it can still be a double tap.
    tap: Option<(Instant, Binding)>,
    /// The key that is held to aim a quick cast by a drag, and casts when it comes up.
    held: Option<Chord>,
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
            held: None,
            learn: false,
            preferences: CastPreferences::default(),
        }
    }

    pub fn set_preferences(&mut self, preferences: CastPreferences) {
        self.preferences = preferences;
    }

    pub fn cancel(&mut self) {
        // The button that is still held for a drag has nothing left to end when it comes up.
        if self.drag().is_some() {
            self.captured = None;
        }
        self.held = None;
        self.pending = None;
        self.tap = None;
        self.learn = false;
    }

    /// Where the drag that aims a cast began, while it goes on.
    #[must_use]
    pub fn drag(&self) -> Option<DragStart> {
        Some(self.pending.as_ref()?.drag?.start)
    }

    /// Begin the drag that aims a cast: at the unit under the cursor if the cast starts from one,
    /// and on the ground otherwise. Any other aim takes no drag, and nothing happens.
    pub fn begin_drag(&mut self, ray: &Picker<'_, '_>) -> Result<(), InputError> {
        let Some(binding) = self.pending.as_ref().and_then(Pending::dragged) else {
            return Ok(());
        };
        let drag = binding.drag(ray);
        if drag.is_err() {
            self.cancel();
        }
        let drag = drag?;
        if let Some(pending) = &mut self.pending {
            pending.drag = Some(drag);
        }
        Ok(())
    }

    #[must_use]
    pub fn has_pending_or_learn(&self) -> bool {
        self.pending.is_some() || self.learn
    }

    /// Whether a pointer button is currently captured by a HUD control or world drag.
    #[must_use]
    pub fn has_captured_pointer(&self) -> bool {
        self.captured.is_some()
    }

    /// The actor and cast slot currently armed for targeting, if any.
    #[must_use]
    pub fn pending_slot(&self) -> Option<(Option<EntityId>, CastSlot)> {
        let pending = self.pending.as_ref()?;
        let Intent::Spell(binding) = pending.intent else {
            return None;
        };
        Some((pending.actor, binding.slot))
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

    /// The unit directly under the cursor ray for hover highlights, cursors, and cast previews.
    #[must_use]
    pub fn hovered_unit(&self, ray: &Picker<'_, '_>) -> Option<EntityId> {
        ray.hit().map(|hit| hit.id())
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
            CastSlot::Ability(slot) => actor.abilities.get(usize::from(slot.index()))?.range()?,
            CastSlot::Item(slot) => item_at(actor, binding.seat, slot)?.range()?,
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
        if snap.authority.seat.is_some()
            && let Some(command) = self.keys.squad_command(chord)
        {
            if repeat {
                return Ok(KeyRoute::Consumed);
            }
            let input = match command {
                SquadCommand::Group(number, act) => Input::Group { number, act },
                SquadCommand::StepBack => Input::CycleSelectedPrev,
            };
            self.cancel();
            return Ok(KeyRoute::Issue(input));
        }
        let Some((key, shift)) = self.keys.command(chord) else {
            return Ok(KeyRoute::Ignored);
        };
        if repeat {
            return Ok(KeyRoute::Consumed);
        }
        // Whoever watches has keys of their own, and those of a player only where these leave room.
        if snap.authority.seat.is_none()
            && let Some(key) = self.keys.lookup_playback(chord)
        {
            return Ok(self.route_playback(key, snap));
        }
        match key {
            Hotkey::Scoreboard if snap.authority.seat.is_some() => {
                return Ok(KeyRoute::Scoreboard(true));
            }
            Hotkey::CycleSelected | Hotkey::CycleSelectedPrev => {
                if snap.authority.seat.is_some() {
                    self.cancel();
                    return Ok(KeyRoute::Issue(if key == Hotkey::CycleSelectedPrev {
                        Input::CycleSelectedPrev
                    } else {
                        Input::CycleSelected
                    }));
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
            Hotkey::Zoom { is_nearer } => return Ok(KeyRoute::Zoom { is_nearer }),
            Hotkey::Pause => return Ok(self.route_pause(snap)),
            Hotkey::Playback(pb) => return Ok(self.route_playback(pb, snap)),
            _ => {}
        }
        let Some(seat) = snap.authority.seat else {
            return Ok(KeyRoute::Ignored);
        };
        let Some(frame) = snap.frame.as_ref() else {
            return Ok(KeyRoute::Ignored);
        };
        let route =
            self.route_seated_key(key, shift, frame, seat, snap.squad.active(), Some(snap.at));
        if let Ok(KeyRoute::Quick(aim)) = route {
            let waits = aim != Aim::Vector && !self.preferences.quick_on_press;
            if waits || aim == Aim::Vector {
                self.held = Some(chord);
            }
            if waits {
                return Ok(KeyRoute::Aim(aim));
            }
        }
        route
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
            PauseRight::Request if is_held_by_the_other_side(snap) => KeyRoute::StillPaused,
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
            PlaybackKey::Scoreboard => KeyRoute::Scoreboard(true),
            // A player with a seat looks through it alone. The same keys pick control groups there.
            PlaybackKey::FocusSeat(idx) => {
                if snap.frame.is_some()
                    && auth.seat.is_none()
                    && let Some(slot) = SlotId::new(idx)
                {
                    KeyRoute::Issue(Input::Focus(Some(slot)))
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
        active_unit: Option<EntityId>,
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
            // Taken before a seat is asked for, by whoever watches as well.
            Hotkey::Pause
            | Hotkey::Playback(_)
            | Hotkey::Talent(_)
            | Hotkey::Pan(_)
            | Hotkey::Zoom { .. }
            | Hotkey::Group(_)
            | Hotkey::CycleSelected
            | Hotkey::CycleSelectedPrev => {
                return Ok(KeyRoute::Ignored);
            }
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
            Hotkey::SelectAll { with_hero } => {
                self.cancel();
                return Ok(KeyRoute::Issue(Input::SelectAll { with_hero }));
            }
            Hotkey::SelectAlly(place) => {
                self.cancel();
                let side = frame.players().iter().find(|player| player.slot == seat);
                let side = side.ok_or(InputError::NoHero)?.team;
                // By their places in the top bar, where the player has one as well.
                let mut allies = frame.players().iter().filter(|ally| ally.team == side);
                let ally = allies.nth(usize::from(place)).ok_or(InputError::NoHero)?;
                let ally = frame.hero(ally.slot).ok_or(InputError::NoHero)?;
                let ally = ally.observation().id;
                return Ok(KeyRoute::Issue(Input::Select(frame.presented(), ally)));
            }
            Hotkey::Learn => {
                self.cancel();
                self.learn = true;
                return Ok(KeyRoute::Learn);
            }
            _ => {}
        }
        let Some(actor) = active_unit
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
            Hotkey::MoveDirection => Intent::MoveDirection,
            Hotkey::Patrol => Intent::Patrol,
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
        self.cancel();
        self.pending = Some(Pending {
            first: stamp,
            seat,
            actor: Some(actor.id),
            intent,
            shift,
            drag: None,
        });
        let is_quick = match intent {
            Intent::Move => self.preferences.quick_move,
            Intent::Attack => self.preferences.quick_attack,
            _ => false,
        };
        Ok(if is_quick {
            KeyRoute::Quick(Aim::Point)
        } else {
            KeyRoute::Aim(Aim::Point)
        })
    }

    pub fn key_up(&mut self, chord: Chord) -> KeyRoute {
        if self.held.is_some_and(|held| held.is_same_key(chord)) {
            self.held = None;
            return KeyRoute::Quick(Aim::Vector);
        }
        let of_a_watcher = self.keys.lookup_playback(chord);
        if of_a_watcher == Some(PlaybackKey::Scoreboard)
            || matches!(
                self.keys.lookup(chord),
                Some(Hotkey::Scoreboard | Hotkey::CycleSelected | Hotkey::CycleSelectedPrev)
            )
        {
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
            drag: None,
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
        if let Some(upgrade) = binding.upgrade_to_choose(frame.players(), actor) {
            self.cancel();
            return KeyRoute::ChooseUpgrade(upgrade);
        }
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
            drag: None,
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
        // The key that is still down has nothing left to end when it comes up.
        self.held = None;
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
            Intent::MoveDirection => Action::MoveDirection(ground()?),
            Intent::Patrol => Action::Patrol(ground()?),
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
                    (Aim::Vector, _) => pending.vector(binding, ray)?.1,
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

/// Whether the side that did not pause the match has to wait before it may go on with it.
fn is_held_by_the_other_side(snap: &MatchSnapshot<'_>) -> bool {
    let Some((pause, frame)) = snap.pause.zip(snap.frame.as_ref()) else {
        return false;
    };
    let side = |seat: Option<SlotId>| {
        let player = frame
            .players()
            .iter()
            .find(|player| Some(player.slot) == seat);
        player.map(|player| player.team)
    };
    let theirs = side(pause.paused_by);
    !pause.unpause_lock.is_zero() && theirs.is_some() && theirs != side(snap.authority.seat)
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

impl Binding {
    /// A drag that begins under the cursor of `ray`, from where this cast can start by what it takes.
    fn drag(&self, ray: &Picker<'_, '_>) -> Result<Drag, InputError> {
        let press = ray.ground().map_err(|_| InputError::InvalidTarget)?;
        let press = dotaoss_core::clamp_to_map(press);
        let takes = |target| self.takes(ray.frame(), target);
        let unit = ray
            .hit()
            .map(|hit| hit.id())
            .filter(|&unit| takes(Target::VectorUnit { unit, end: press }));
        let tree = || {
            let tree = ray.tree()?;
            if !self.targets_trees(ray.frame()) {
                return None;
            }
            let vector = Target::Vector {
                start: tree,
                end: tree,
            };
            if takes(vector) {
                Some(DragStart::Spot(tree))
            } else {
                Some(DragStart::Tree(tree))
            }
        };
        let spot = Target::Vector {
            start: press,
            end: press,
        };
        let spot = || takes(spot).then_some(DragStart::Spot(press));
        let start = unit.map(DragStart::Unit).or_else(tree).or_else(spot);
        let start = start.ok_or(InputError::InvalidTarget)?;
        Ok(Drag { start, press })
    }

    /// Whether the ability in this slot accepts standing trees as targets.
    fn targets_trees(&self, frame: &WorldFrame<'_>) -> bool {
        let (CastSlot::Ability(slot), Some(actor)) = (self.slot, frame.unit(self.actor)) else {
            return false;
        };
        let actor = actor.observation();
        let ability = actor.abilities.get(usize::from(slot.index()));
        ability.is_some_and(|ability| {
            dotaoss_core::ability_def(ability.id).is_some_and(|def| {
                let context = TargetingContext::observed(actor, frame.shop_view());
                context
                    .targeting(def, ability.on)
                    .target_types
                    .has(dotaoss_core::UnitTargets::TREE)
            })
        })
    }

    /// Whether the ability in this slot can be given a target of this shape.
    fn takes(&self, frame: &WorldFrame<'_>, target: Target) -> bool {
        let (CastSlot::Ability(slot), Some(actor)) = (self.slot, frame.unit(self.actor)) else {
            return false;
        };
        let actor = actor.observation();
        let ability = actor.abilities.get(usize::from(slot.index()));
        ability.is_some_and(|ability| {
            dotaoss_core::ability_def(ability.id).is_some_and(|def| {
                let context = TargetingContext::observed(actor, frame.shop_view());
                ability_aimed_right(&context.targeting(def, ability.on), &target)
            })
        })
    }
}

impl AbilityKeybind {
    fn resolve(self, actor: &dotaoss_proto::UnitView) -> Result<CastSlot, InputError> {
        match self {
            Self::Item(slot) => Ok(CastSlot::Item(slot)),
            Self::Slot(index) => AbilitySlot::new(index)
                .map(CastSlot::Ability)
                .ok_or(InputError::InvalidSlot),
            Self::Ultimate => actor
                .abilities
                .iter()
                .position(|a| dotaoss_core::ability_def(a.id).is_some_and(|def| def.ultimate))
                .and_then(|i| u8::try_from(i).ok())
                .and_then(AbilitySlot::new)
                .map(CastSlot::Ability)
                .ok_or(InputError::InvalidSlot),
        }
    }
}
