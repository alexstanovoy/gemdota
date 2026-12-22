//! What the person at this client does and is told, as sound: the score of the screen, presses,
//! refusals, chat, pings and the answers of their own hero. Everything here only reads state the
//! client already shows, so Live and Replay sound the same.
use super::AudioStage;
use crate::{Client, ClientError};
use dotaoss_proto::{Audience, Body, EntityId, PingKind, RejectReason, Speaker, Target, Team};
use gemdota2_engine::api::{
    Action, AppError, ChatLine, Input, Instant, MatchSnapshot, Outcome, Perspective, Phase,
    SoundStage, VoiceOrder,
};
use gemdota2_feed::{Fault, MatchError};
use gemdota2_ui::Cue;

/// A chat line older than this when it is first seen is history.
const NEWS_NANOS: u64 = 1_000_000_000;

/// What of the session has been sounded.
#[derive(Default)]
pub(super) struct Heard {
    /// When the newest line arrived, and how many arrived with it.
    chat: Option<(Instant, usize)>,
    refused: Option<(u32, RejectReason)>,
    typing: bool,
    aiming: bool,
}

/// The part of an order a player hears at once, before the server has answered.
pub(crate) enum Spoken {
    Learn,
    Move(EntityId),
    Attack(EntityId),
    Cast(EntityId, &'static str),
}

/// Whether the player is in the middle of something this frame.
#[derive(Clone, Copy)]
struct Busy {
    typing: bool,
    aiming: bool,
    /// A button was just heard, so what it started needs no sound of its own.
    pressed: bool,
}

impl AudioStage {
    /// A sound that fails is counted and never costs the frame it belongs to.
    pub(super) fn count<T>(&mut self, result: Result<T, gemdota2_audio::Error>) {
        if result.is_err() {
            self.commit_errors = self.commit_errors.saturating_add(1);
        }
    }

    /// An action of the interface, by its stock name.
    pub(crate) fn press(&mut self, action: &str) {
        if let Some(track) = &mut self.soundtrack {
            let result = track.press(action);
            self.count(result);
        }
    }

    pub(crate) fn ping(&mut self, team: Team, kind: PingKind) {
        if let Some(track) = &mut self.soundtrack {
            let result = track.ping(team, kind);
            self.count(result);
        }
    }

    fn cue(&mut self, cue: &Cue) {
        match cue {
            Cue::Hover => self.press("hover"),
            Cue::Press => self.press("click"),
            Cue::Release => self.press("release"),
            Cue::Style(name) => {
                if let Some(track) = &mut self.soundtrack {
                    let result = track.panel(name);
                    self.count(result);
                }
            }
        }
    }

    /// The player's hero answers the order just sent.
    pub(crate) fn answer(&mut self, spoken: &Spoken) {
        let (unit, order) = match *spoken {
            Spoken::Learn => return self.press("learn"),
            Spoken::Move(unit) => (unit, VoiceOrder::Move),
            Spoken::Attack(unit) => (unit, VoiceOrder::Attack),
            Spoken::Cast(unit, ability) => {
                let item = false;
                (unit, VoiceOrder::Cast { ability, item })
            }
        };
        if let Some(track) = &mut self.soundtrack {
            let result = track.acknowledge(unit, order);
            self.count(result);
        }
    }

    fn follow_input(&mut self, busy: Busy) {
        if busy.typing != std::mem::replace(&mut self.heard.typing, busy.typing) {
            self.press(if busy.typing {
                "chat_open"
            } else {
                "chat_close"
            });
        }
        let aimed = busy.aiming && !self.heard.aiming;
        self.heard.aiming = busy.aiming;
        if aimed && !busy.pressed {
            self.press("aim");
        }
    }

    fn follow_refusals(&mut self, refused: Option<(u32, RejectReason)>, hero: Option<EntityId>) {
        if refused == std::mem::replace(&mut self.heard.refused, refused) {
            return;
        }
        if let Some((_, reason)) = refused {
            self.refuse(reason, hero);
        }
    }

    fn refuse(&mut self, reason: RejectReason, hero: Option<EntityId>) {
        if let Some(track) = &mut self.soundtrack {
            let result = track.refuse(reason, hero);
            self.count(result);
        }
    }

    fn follow_chat(&mut self, snap: &MatchSnapshot<'_>) {
        let seen = self.heard.chat;
        let newest = snap.chat.back().map(|line| line.at);
        self.heard.chat = newest.map(|at| {
            let together = snap.chat.iter().rev().take_while(|line| line.at == at);
            (at, together.count())
        });
        let mut old = seen.map_or(0, |(_, together)| together);
        for line in snap.chat {
            let known = match seen {
                Some((at, _)) if line.at < at => true,
                Some((at, _)) if line.at == at && old > 0 => {
                    old -= 1;
                    true
                }
                _ => false,
            };
            let fresh = snap
                .at
                .since(line.at)
                .is_ok_and(|age| age.nanos() <= NEWS_NANOS);
            if !known && fresh {
                self.hear_line(line, snap);
            }
        }
    }

    fn hear_line(&mut self, line: &ChatLine, snap: &MatchSnapshot<'_>) {
        let from = match line.heard.from {
            Speaker::Seat(slot) => Some(slot),
            Speaker::Spectator(_) => None,
        };
        match &line.heard.line.body {
            Body::Ping(ping) => {
                let seat = |slot| snap.lobby.seats.iter().find(move |s| s.slot == slot);
                let team = from.and_then(seat).map_or(Team::Neutral, |seat| seat.team);
                self.ping(team, ping.kind);
            }
            // One's own line is no news.
            _ if from.is_some() && from == snap.authority.seat => {}
            _ if line.heard.line.to == Audience::All => self.press("chat_all"),
            _ => self.press("chat_team"),
        }
    }
}

/// The hero of the seat this client plays from.
fn own_hero(snap: &MatchSnapshot<'_>) -> Option<EntityId> {
    let (frame, seat) = (snap.frame.as_ref()?, snap.authority.seat?);
    frame.players().iter().find(|p| p.slot == seat)?.unit
}

impl Client {
    /// Which score goes with the screen. While a match is prepared behind it, the old one fades.
    fn sound_stage(&self, snap: &MatchSnapshot<'_>) -> SoundStage {
        if self.pending_transition.is_some() {
            return SoundStage::Silent;
        }
        let track = self.audio.soundtrack.as_ref();
        let drafting = track.is_some_and(|track| track.stage() == SoundStage::Draft);
        match snap.phase {
            Phase::Selecting => SoundStage::Draft,
            Phase::Starting | Phase::Playing | Phase::Ended(_) if snap.frame.is_some() => {
                SoundStage::Match
            }
            // The last pick starts the match, and is heard like the others.
            Phase::Starting if drafting => SoundStage::Draft,
            Phase::Offline | Phase::Connecting | Phase::Lobby | Phase::Disconnected
                if self.menu.has_dashboard() =>
            {
                SoundStage::Menu
            }
            _ => SoundStage::Silent,
        }
    }

    /// The order in `input` that is heard as soon as it is given, from the unit that will obey.
    pub(crate) fn spoken(&self, at: Instant, input: &Input) -> Option<Spoken> {
        let (Input::Play(_, action) | Input::QueueOrder(_, action)) = input else {
            return None;
        };
        let snap = self.session.snapshot(at);
        let unit = snap.frame.as_ref()?.unit(snap.selected_unit?)?;
        let unit = unit.observation();
        match *action {
            Action::Learn(_) | Action::LearnTalent(_) | Action::LearnAttributeBonus => {
                Some(Spoken::Learn)
            }
            Action::Move(_) | Action::Follow(_) => Some(Spoken::Move(unit.id)),
            Action::Attack(Target::Pos(_) | Target::Unit(_)) => Some(Spoken::Attack(unit.id)),
            Action::Cast(slot, _) => {
                let ability = unit.abilities.get(usize::from(slot.0))?;
                let def = dotaoss_core::ability_def(ability.id)?;
                Some(Spoken::Cast(unit.id, def.key))
            }
            _ => None,
        }
    }

    /// The client turned an order down before any server saw it. That is heard like a refusal.
    pub(crate) fn deny(&mut self, at: Instant, error: &MatchError) {
        match error {
            MatchError::App(AppError::Session(Fault::Illegal(reason))) => {
                let hero = own_hero(&self.session.snapshot(at));
                self.audio.refuse(*reason, hero);
            }
            // The order named something the player cannot act on or no longer sees.
            MatchError::App(AppError::Input(_)) => self.audio.press("cancel"),
            _ => {}
        }
    }

    /// The player marked the minimap. No server repeats that to them.
    pub(crate) fn sound_own_ping(&mut self, at: Instant) {
        let team = match self.session.snapshot(at).viewpoint.perspective {
            Perspective::Team(team) => team,
            Perspective::Spectator => Team::Neutral,
        };
        self.audio.ping(team, PingKind::Regular);
    }

    /// Sound everything up to `at`: the score, what was pressed or told, and the world on screen.
    pub(crate) fn sound_frame(&mut self, at: Instant) -> Result<(), ClientError> {
        self.unsounded = false;
        let snap = self.session.snapshot(at);
        let stage = self.sound_stage(&snap);
        let typing = self.hud.match_hud().is_some_and(|hud| hud.chat_active())
            || self
                .menu
                .selection()
                .is_some_and(|draft| draft.chat_focused());
        let mut busy = Busy {
            typing,
            aiming: self.router.has_pending_or_learn(),
            pressed: false,
        };
        let inspected = self.menu.selection().and_then(|draft| draft.inspected());
        let app = self.session.app();
        let audio = &mut self.audio;
        for cue in self.menu.drain_cues() {
            audio.cue(&cue);
        }
        // The interface of the match answers a pointer with a tooltip, not a sound.
        for cue in self.hud.drain_cues() {
            if cue != Cue::Hover {
                busy.pressed = true;
                audio.cue(&cue);
            }
        }
        audio.follow_input(busy);
        audio.follow_chat(&snap);
        let frame = snap.frame.as_ref();
        let hero = own_hero(&snap);
        audio.follow_refusals(app.rejection(), hero);
        if let Some(track) = &mut audio.soundtrack {
            track.select(snap.selected_unit);
            let mut told = track.set_stage(stage);
            if stage == SoundStage::Draft {
                audio.library.cast(None, std::iter::empty());
                told = told.and_then(|()| track.follow_draft(snap.lobby, inspected));
            }
            if let Phase::Ended(Outcome::Finished(winner)) = snap.phase {
                told = told.and_then(|()| track.finish(winner, hero));
            }
            audio.count(told);
        }
        if let Some(frame) = frame {
            audio.project_frame(frame, &self.terrain)?;
        }
        audio.pump(app.pack(), app.assets())?;
        if let Some(frame) = frame {
            audio.align(frame.game_time());
        }
        Ok(())
    }
}
