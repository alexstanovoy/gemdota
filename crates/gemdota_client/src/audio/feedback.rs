//! What the person at this client does and is told, as sound: the score of the screen, presses,
//! refusals, chat, pings and the answers of their own hero. Everything here only reads state the
//! client already shows, so Live and Replay sound the same.
use super::AudioStage;
use crate::{Client, ClientError, effects::HeardPing};
use dotaoss_proto::{
    Audience, Body, EntityId, HeroId, ItemSlot, Ping, PingAt, PingKind, RejectReason, Speaker,
    Target, Team, Vec2,
};
use gemdota_engine::api::{
    Action, ChatLine, Input, Instant, LobbyView, MatchSnapshot, Outcome, Perspective, Phase,
    SoundStage, Soundtrack, VoiceOrder,
};

/// What a player marks the map with.
const OWN_PING: PingKind = PingKind::Regular;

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
    /// The hero whose page is open.
    page: Option<HeroId>,
    /// The marks heard that the world is yet to show.
    pings: Vec<HeardPing>,
}

/// The part of an order a player hears at once, before the server has answered.
pub(crate) enum Spoken {
    Learn,
    /// Who obeys, and which unit the order is about.
    Order(EntityId, VoiceOrder<'static>, Option<EntityId>),
}

/// Whether the player is in the middle of something this frame.
#[derive(Clone, Copy)]
struct Busy {
    typing: bool,
    aiming: bool,
}

impl AudioStage {
    /// Have the soundtrack sound something. A failure is counted and never costs the frame it
    /// belongs to.
    pub(super) fn sound<T>(
        &mut self,
        start: impl FnOnce(&mut Soundtrack) -> Result<T, gemdota_audio::Error>,
    ) {
        let track = self.soundtrack.as_mut();
        let failed = track.is_some_and(|track| start(track).is_err());
        self.commit_errors = self.commit_errors.saturating_add(u64::from(failed));
    }

    /// An action of the interface, by its stock name.
    pub(crate) fn press(&mut self, action: &str) {
        self.sound(|track| track.press(action));
    }

    pub(crate) fn ping(&mut self, team: Team, heard: HeardPing) {
        self.sound(|track| track.ping(team, heard.ping.kind));
        self.heard.pings.push(heard);
    }

    /// The marks heard since the last call, for the world to show.
    pub(crate) fn take_pings(&mut self) -> Vec<HeardPing> {
        std::mem::take(&mut self.heard.pings)
    }

    fn follow_page(&mut self, page: Option<HeroId>) {
        let previous = core::mem::replace(&mut self.heard.page, page);
        if let Some(hero) = page.filter(|_| page != previous) {
            self.sound(|track| track.introduce(hero));
        }
    }

    /// The player's hero answers the order just sent.
    pub(crate) fn answer(&mut self, spoken: &Spoken) {
        match *spoken {
            Spoken::Learn => self.press("learn"),
            Spoken::Order(unit, order, target) => {
                self.sound(|track| track.acknowledge(unit, order, target));
            }
        }
    }

    /// Call for the announcer, and for the voice of each hero as soon as its place is settled.
    fn cast_draft(&mut self, lobby: LobbyView<'_>) {
        let Some(track) = &self.soundtrack else {
            return;
        };
        let name = |hero| dotaoss_core::hero_def(hero).map(|def| def.key);
        let mine = lobby
            .seats
            .iter()
            .find(|seat| Some(seat.slot) == lobby.slot);
        let own = mine.and_then(|seat| seat.hero);
        let own = own.filter(|hero| track.settled().contains(hero));
        let others = track.settled().iter().copied();
        self.library
            .cast(own.and_then(name), others.filter_map(name));
    }

    fn follow_input(&mut self, busy: Busy) {
        if busy.typing != std::mem::replace(&mut self.heard.typing, busy.typing) {
            self.press(if busy.typing {
                "chat_open"
            } else {
                "chat_close"
            });
        }
        let aimed = std::mem::replace(&mut self.heard.aiming, busy.aiming);
        if busy.aiming && !aimed {
            self.press("aim");
        }
    }

    /// Why the server refused an order, once for each one it `refused`.
    fn news_of_refusal(&mut self, refused: Option<(u32, RejectReason)>) -> Option<RejectReason> {
        let known = std::mem::replace(&mut self.heard.refused, refused);
        refused
            .filter(|_| refused != known)
            .map(|(_, reason)| reason)
    }

    pub(crate) fn refuse(&mut self, reason: RejectReason, item: bool, hero: Option<EntityId>) {
        self.sound(|track| track.refuse(reason, item, hero));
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
            if !known && fresh && !is_of_the_past(line, snap) {
                self.hear_line(line, snap);
            }
        }
    }

    fn hear_line(&mut self, line: &ChatLine, snap: &MatchSnapshot<'_>) {
        let from = match line.heard.from {
            Speaker::Seat(slot) => Some(slot),
            Speaker::Spectator(_) => None,
        };
        let is_own = from.is_some() && from == snap.authority.seat;
        match &line.heard.line.body {
            // It was shown as it was set.
            Body::Ping(ping) if ping.kind == OWN_PING && is_own => {}
            Body::Ping(ping) => {
                let seat = |slot| snap.lobby.seats.iter().find(move |s| s.slot == slot);
                let team = from.and_then(seat).map_or(Team::Neutral, |seat| seat.team);
                self.ping(
                    team,
                    HeardPing {
                        ping: *ping,
                        from,
                        tick: line.heard.tick,
                    },
                );
            }
            // One's own line is no news.
            _ if is_own || !self.sounds_chat => {}
            _ if line.heard.line.to == Audience::All => self.press("chat_all"),
            _ => self.press("chat_team"),
        }
    }
}

/// Whether a line was said long before the tick on the screen, and only came along with the rest of
/// a recording on the way to that.
fn is_of_the_past(line: &ChatLine, snap: &MatchSnapshot<'_>) -> bool {
    let Some((said, frame)) = line.heard.tick.zip(snap.frame.as_ref()) else {
        return false;
    };
    let ago = frame.header().tick.saturating_sub(said.index());
    u64::from(ago) * 1_000_000_000 > NEWS_NANOS * u64::from(frame.rate().per_second())
}

/// The hero of the seat this client plays from.
pub(crate) fn own_hero(snap: &MatchSnapshot<'_>) -> Option<EntityId> {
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
        let (Input::Play(_, action) | Input::PlayByAll(_, action) | Input::QueueOrder(_, action)) =
            input
        else {
            return None;
        };
        let snap = self.session.snapshot(at);
        let unit = snap.frame.as_ref()?.unit(snap.squad.active()?)?;
        let unit = unit.observation();
        let order = match *action {
            Action::Learn(_) | Action::LearnTalent(_) | Action::LearnAttributeBonus => {
                return Some(Spoken::Learn);
            }
            Action::Move(_)
            | Action::MoveDirection(_)
            | Action::Patrol(_)
            | Action::Follow(_)
            | Action::Take(_) => VoiceOrder::Move,
            Action::Attack(Target::Pos(_) | Target::Unit(_)) => VoiceOrder::Attack,
            Action::Cast(slot, _) => {
                let ability = unit.abilities.get(usize::from(slot.index()))?;
                let ability = dotaoss_core::ability_def(ability.id)?.key;
                let item = false;
                VoiceOrder::Cast { ability, item }
            }
            Action::Use(slot, _) => {
                let id = match unit.neutral {
                    Some(neutral) if slot == ItemSlot::NEUTRAL => neutral.artifact?,
                    _ => dotaoss_core::admission::item_in(unit, slot)?.id,
                };
                let ability = dotaoss_core::item_def(id)?.key;
                let item = true;
                VoiceOrder::Cast { ability, item }
            }
            _ => return None,
        };
        Some(Spoken::Order(unit.id, order, action.target()))
    }

    /// The player marks a spot on the map for their side. They see it at once, and others once the
    /// server has told them.
    pub(crate) fn ping(&mut self, at: Instant, spot: Vec2) {
        let snap = self.session.snapshot(at);
        let team = match snap.viewpoint.perspective {
            Perspective::Team(team) => team,
            Perspective::Spectator => Team::Neutral,
        };
        let ping = Ping {
            kind: OWN_PING,
            at: PingAt::Spot(spot),
        };
        let from = snap.authority.seat;
        self.audio.ping(
            team,
            HeardPing {
                ping,
                from,
                tick: None,
            },
        );
        // The mark is theirs even where it cannot be sent on.
        if from.is_some()
            && self.phase() == Phase::Playing
            && let Err(cause) = self.input(at, Input::Ping(ping))
        {
            tracing::debug!(%cause, "a mark reaches nobody else");
        }
    }

    /// Sound everything up to `at`: the score, what was pressed or told, and the world on screen.
    pub(crate) fn sound_frame(&mut self, at: Instant) -> Result<(), ClientError> {
        self.unsounded = false;
        if let Some(reason) = self.audio.news_of_refusal(self.session.app().rejection()) {
            self.refuse(at, self.asked, reason);
        }
        let snap = self.session.snapshot(at);
        let stage = self.sound_stage(&snap);
        let typing = self.hud.match_hud().is_some_and(|hud| hud.chat_active())
            || self
                .menu
                .selection()
                .is_some_and(|draft| draft.chat_focused());
        let busy = Busy {
            typing,
            aiming: self.router.has_pending_or_learn(),
        };
        let inspected = self.menu.selection().and_then(|draft| draft.inspected());
        let app = self.session.app();
        let audio = &mut self.audio;
        audio.sounds_chat = self.menu.settings().on("chat_sound");
        let speech = self.menu.settings().unit_speech();
        for cue in self.menu.drain_cues().iter().chain(&self.hud.drain_cues()) {
            audio.sound(|track| track.panel(&cue.0));
        }
        if let Some(action) = self
            .hud
            .match_hud_mut()
            .and_then(gemdota_engine::api::MatchHud::take_interface_sound)
        {
            audio.press(action);
        }
        audio.follow_input(busy);
        audio.follow_chat(&snap);
        audio.follow_page(self.menu.shown_hero_page(snap.phase));
        let frame = snap.frame.as_ref();
        let hero = own_hero(&snap);
        audio.sound(|track| {
            track.select(snap.selected_unit);
            track.set_unit_speech(speech);
            track.set_stage(stage)?;
            if stage == SoundStage::Draft {
                track.follow_draft(snap.lobby, inspected)?;
            }
            match snap.phase {
                Phase::Ended(Outcome::Finished(winner)) => track.finish(winner, hero),
                _ => Ok(()),
            }
        });
        if stage == SoundStage::Draft {
            audio.cast_draft(snap.lobby);
        }
        if let Some(frame) = frame {
            audio.project_frame(frame, &self.terrain)?;
        }
        audio.pump(app.pack(), app.assets(), frame.map(|f| f.game_time()))?;
        if let Some(frame) = frame {
            audio.align(frame.game_time());
        }
        Ok(())
    }
}
