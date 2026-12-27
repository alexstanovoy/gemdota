//! A lobby that this client hosts itself. It says what a server says, so the menu and the draft show
//! it as they show any other, and the simulation decides about every pick.
use crate::{LocalConfig, MatchError, Session, local};
use dotaoss_proto::{
    ClientMsg, DraftAction, LobbySlot, MapId, Pick, PickPhase, PlayerId, Role, RulePreset, SeatKey,
    ServerMsg, SlotId, Team, TickMode, TickRate,
};
use dotaoss_world::{
    DraftSetup, Match, MatchCommand, MatchConfig, MatchKits as _, MatchSecrets, MatchSetup,
    chat::SeatChat,
    draft::{AllPickTimings, DraftSeat, late_pick_gold_lost},
};
use gemdota2_engine::api::{ClientApp, Duration, Input, Instant, TickContext};
use std::fmt;

/// The longest name and password of a lobby, in letters.
pub const MAX_LOBBY_TEXT: usize = 32;
/// How long a bot takes to pick, one after the other: 0.7 s.
const BOT_THINKS_TICKS: u32 = 21;

fn ticks_a_second() -> u32 {
    u32::from(TickRate::DOTA.per_second())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LobbyMode {
    #[default]
    AllPick,
    SoloMid,
}

impl LobbyMode {
    pub const ALL: [Self; 2] = [Self::AllPick, Self::SoloMid];

    #[must_use]
    pub const fn rules(self) -> RulePreset {
        match self {
            Self::AllPick => RulePreset::Default,
            Self::SoloMid => RulePreset::SoloMid,
        }
    }

    /// How many play on each side.
    #[must_use]
    pub const fn side(self) -> u8 {
        match self {
            Self::AllPick => 5,
            Self::SoloMid => 1,
        }
    }

    /// The seats of both sides, those of the Radiant first.
    pub fn seats(self) -> impl Iterator<Item = (SlotId, Team)> {
        let side = self.side();
        SlotId::all().take(usize::from(2 * side)).map(move |slot| {
            let team = if slot.index() < side {
                Team::Radiant
            } else {
                Team::Dire
            };
            (slot, team)
        })
    }
}

/// What the host of a lobby decides.
#[derive(Clone, PartialEq, Eq)]
pub struct LobbySettings {
    pub name: String,
    /// Empty for a lobby that is open to everybody.
    pub password: String,
    pub mode: LobbyMode,
    pub map: MapId,
    /// Whether somebody who only stands there takes every seat that is left.
    pub has_bots: bool,
    pub has_cheats: bool,
}

/// The password is not told.
impl fmt::Debug for LobbySettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            name,
            password,
            mode,
            map,
            has_bots,
            has_cheats,
        } = self;
        let password = (!password.is_empty()).then_some(format_args!("hidden"));
        formatter
            .debug_struct("LobbySettings")
            .field("name", name)
            .field("password", &password)
            .field("mode", mode)
            .field("map", map)
            .field("has_bots", has_bots)
            .field("has_cheats", has_cheats)
            .finish()
    }
}

impl Default for LobbySettings {
    fn default() -> Self {
        Self {
            name: String::new(),
            password: String::new(),
            mode: LobbyMode::default(),
            map: dotaoss_core::DOTA_ID,
            has_bots: false,
            has_cheats: false,
        }
    }
}

struct Draft {
    game: Match,
    started: Instant,
    ticks: u32,
    /// For how long the player was late with a hero.
    late_ticks: u32,
    is_over: bool,
}

impl Draft {
    /// Run the clock, and let the bots pick, up to now.
    fn advance(&mut self, player: SlotId, bots: &[SlotId], seed: u64, at: Instant) {
        let elapsed = at.since(self.started).map_or(0, Duration::nanos);
        let due = elapsed.saturating_mul(u64::from(ticks_a_second())) / 1_000_000_000;
        let due = u32::try_from(due).unwrap_or(u32::MAX);
        // A client that slept through the draft has nothing to watch of it.
        while self.ticks < due && !self.game.draft_pending_start() {
            let has_hero = |slot| {
                let seat = self.game.draft_seat_state(slot);
                seat.is_some_and(|(hero, _)| hero.is_some())
            };
            let is_late = matches!(self.game.draft_pick_phase(), PickPhase::Late { .. });
            self.late_ticks += u32::from(is_late && !has_hero(player));
            if self.ticks % BOT_THINKS_TICKS == BOT_THINKS_TICKS - 1
                && let Some(&bot) = bots.iter().find(|&&slot| !has_hero(slot))
            {
                self.pick_for(bot, seed);
            }
            let _ = self.game.step_draft_tick();
            self.ticks += 1;
        }
    }

    /// Give a bot a hero that is still free.
    fn pick_for(&mut self, bot: SlotId, seed: u64) {
        let heroes = dotaoss_core::HEROES;
        let first = local::splitmix64(seed ^ u64::from(bot.index())) as usize % heroes.len();
        let mut free = heroes[first..].iter().chain(&heroes[..first]);
        let picked = free.any(|hero| self.submit(bot, DraftAction::PickHero(hero.id)));
        // The clock gives a hero to who could not have one.
        let _ = picked && self.submit(bot, DraftAction::SetReady(true));
    }

    fn submit(&mut self, slot: SlotId, action: DraftAction) -> bool {
        let action = MatchCommand::Draft(action);
        self.game.submit(slot, 0, None, action).is_ok()
    }
}

pub(crate) struct HostedLobby {
    settings: LobbySettings,
    seat: SlotId,
    player_name: String,
    seed: u64,
    draft: Option<Draft>,
    /// The seats as the client knows them, and the second of the clock it was told last.
    told: Option<(Vec<LobbySlot>, u32)>,
    drafted: Option<LocalConfig>,
}

impl HostedLobby {
    pub(crate) fn open(
        app: &mut ClientApp<Session>,
        settings: LobbySettings,
        player_name: String,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<Self, MatchError> {
        let mut lobby = Self {
            settings,
            seat: SlotId::of::<0>(),
            player_name,
            seed: local::seed_at(at),
            draft: None,
            told: None,
            drafted: None,
        };
        lobby.seat_player(app, at, on_tick)?;
        Ok(lobby)
    }

    pub(crate) fn settings(&self) -> &LobbySettings {
        &self.settings
    }

    /// The same place on the other side.
    pub(crate) fn opposite_seat(&self) -> SlotId {
        let side = self.settings.mode.side();
        SlotId::new((self.seat.index() + side) % (2 * side)).unwrap_or(self.seat)
    }

    /// The match that everybody has picked for, once.
    pub(crate) fn take_drafted(&mut self) -> Option<LocalConfig> {
        self.drafted.take()
    }

    /// Welcome the player to the seat. A session keeps the one it was given, so it begins anew.
    fn seat_player(
        &mut self,
        app: &mut ClientApp<Session>,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        app.reset_session(Session::network());
        let connect = Input::Connect {
            name: self.player_name.clone(),
            role: Role::Player,
        };
        app.push_input(at, connect)?;
        app.advance_to(at, &mut *on_tick)?;
        while app.send_next(|_| Ok::<(), MatchError>(()))?.is_some() {}
        let welcome = ServerMsg::Welcome {
            player_id: PlayerId(1),
            slot: Some(self.seat),
            tick_rate: TickRate::DOTA.per_second(),
            mode: TickMode::Realtime,
            rejoin: SeatKey([0; 32]),
        };
        app.push_server(at, welcome)?;
        self.told = None;
        self.tell(app, at, on_tick)
    }

    /// Who sits there, if anybody does. Bots come once the lobby is closed.
    fn role(&self, slot: SlotId) -> Option<Role> {
        if slot == self.seat {
            return Some(Role::Player);
        }
        let has_bots = self.settings.has_bots && self.draft.is_some();
        has_bots.then_some(Role::Bot)
    }

    fn slots(&self) -> Vec<LobbySlot> {
        let slots = self.settings.mode.seats().map(|(slot, team)| {
            let role = self.role(slot);
            let draft = self.draft.as_ref();
            let picked = draft.and_then(|draft| draft.game.draft_seat_state(slot));
            let (hero, ready) = picked.unwrap_or_default();
            LobbySlot {
                slot,
                team,
                name: match role {
                    Some(Role::Bot) => format!("Bot {}", slot.index() + 1),
                    Some(_) => self.player_name.clone(),
                    None => String::new(),
                },
                role,
                hero,
                ready,
            }
        });
        slots.collect()
    }

    /// Tell the client of the seats and the clock if there is anything new.
    fn tell(
        &mut self,
        app: &mut ClientApp<Session>,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        let draft = self.draft.as_ref();
        let pick = draft.map_or(PickPhase::Waiting, |draft| draft.game.draft_pick_phase());
        let second = draft.map_or(0, |draft| 1 + draft.ticks / ticks_a_second());
        let news = (self.slots(), second);
        if self.told.as_ref() == Some(&news) {
            return Ok(());
        }
        let state = ServerMsg::LobbyState {
            slots: news.0.clone(),
            heroes: dotaoss_core::HEROES.iter().map(|hero| hero.id).collect(),
            same_heroes: self.has_same_heroes(),
            pick: Box::new(pick),
        };
        app.push_server(at, state)?;
        app.advance_to(at, on_tick)?;
        self.told = Some(news);
        Ok(())
    }

    /// Whether two may play the same hero, as the rules of a duel have it.
    fn has_same_heroes(&self) -> bool {
        self.settings.mode == LobbyMode::SoloMid
    }

    /// Take other settings. The player keeps their side.
    pub(crate) fn change(
        &mut self,
        app: &mut ClientApp<Session>,
        settings: LobbySettings,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        if self.draft.is_some() {
            return Ok(());
        }
        let is_dire = self.seat.index() >= self.settings.mode.side();
        if self.settings.mode != settings.mode {
            let next = if is_dire { settings.mode.side() } else { 0 };
            self.seat = SlotId::new(next).unwrap_or(SlotId::of::<0>());
        }
        self.settings = settings;
        self.seat_player(app, at, on_tick)
    }

    /// Move the player to a seat of this mode.
    pub(crate) fn take_seat(
        &mut self,
        app: &mut ClientApp<Session>,
        seat: SlotId,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        let is_there = seat.index() < 2 * self.settings.mode.side();
        if self.draft.is_some() || !is_there || seat == self.seat {
            return Ok(());
        }
        self.seat = seat;
        self.seat_player(app, at, on_tick)
    }

    /// Close the lobby and let everybody pick.
    pub(crate) fn start(&mut self, at: Instant) -> Result<(), MatchError> {
        if self.draft.is_some() {
            return Ok(());
        }
        let seats = self.settings.mode.seats();
        let seats = seats.filter_map(|(slot, team)| {
            if slot == self.seat {
                return Some(DraftSeat::player(slot, team));
            }
            let has_bots = self.settings.has_bots;
            has_bots.then(|| DraftSeat::bot(slot, team))
        });
        let timings = AllPickTimings {
            same_heroes: self.has_same_heroes(),
            // Nobody has anything to plan with somebody who only stands there.
            strategy_ticks: 0,
            ..AllPickTimings::standard(seats.collect())
        };
        let (map, preset) = (self.settings.map, self.settings.mode.rules());
        let setup = MatchSetup {
            map,
            rules: dotaoss_core::rules_for_rate(map, preset, TickRate::DOTA),
            mode: TickMode::Realtime,
            ack_timeout_ticks: 0,
            draft: DraftSetup::AllPick(timings),
            delays: Vec::new(),
            starting_gold_lost: Vec::new(),
            neutral_items: MatchConfig::default_neutral_items(map, preset),
            catalogue: dotaoss_core::Catalogue::FULL,
            sandbox: None,
            chat: SeatChat::Pings,
            disconnect_grace_ticks: None,
        };
        let game = Match::new(&setup, &MatchSecrets::seeded(self.seed));
        let game = game.map_err(|error| MatchError::Local(error.to_string()))?;
        self.draft = Some(Draft {
            game,
            started: at,
            ticks: 0,
            late_ticks: 0,
            is_over: false,
        });
        Ok(())
    }

    /// Hand on what the player picks.
    pub(crate) fn drain_outgoing(&mut self, app: &mut ClientApp<Session>) {
        let mut sent = Vec::new();
        while let Ok(Some(())) = app.send_next(|out| {
            if let ClientMsg::Draft(action) = out.message() {
                sent.push(*action);
            }
            Ok::<(), ()>(())
        }) {}
        if let Some(draft) = &mut self.draft {
            for action in sent {
                // A hero that somebody else took in the meantime changes nothing.
                let _ = draft.submit(self.seat, action);
            }
        }
    }

    pub(crate) fn advance(
        &mut self,
        app: &mut ClientApp<Session>,
        at: Instant,
        on_tick: &mut impl FnMut(TickContext<'_>),
    ) -> Result<(), MatchError> {
        self.drain_outgoing(app);
        let bots = self.settings.mode.seats().map(|(slot, _)| slot);
        let bots: Vec<_> = bots
            .filter(|slot| self.role(*slot) == Some(Role::Bot))
            .collect();
        if let Some(draft) = &mut self.draft
            && !draft.is_over
        {
            draft.advance(self.seat, &bots, self.seed, at);
            draft.is_over = draft.game.draft_pending_start();
            if draft.is_over {
                self.drafted = Some(self.drafted_match());
            }
        }
        self.tell(app, at, on_tick)
    }

    /// The match of everybody who is here, with the heroes they have.
    fn drafted_match(&self) -> LocalConfig {
        let draft = self.draft.as_ref();
        let hero = |slot| draft?.game.draft_seat_state(slot)?.0;
        let picks = self.settings.mode.seats().filter_map(|(slot, team)| {
            self.role(slot)?;
            let hero = hero(slot)?;
            Some(Pick { slot, team, hero })
        });
        let late = draft.map_or(0, |draft| draft.late_ticks) / ticks_a_second();
        LocalConfig {
            map: self.settings.map,
            preset: self.settings.mode.rules(),
            picks: picks.collect(),
            seat: self.seat,
            has_cheats: self.settings.has_cheats,
            gold_lost: vec![(self.seat, late_pick_gold_lost(late))],
            player_name: self.player_name.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_of_the_settings_does_not_tell_the_password() {
        let open = LobbySettings::default();
        let locked = LobbySettings {
            name: "Friday".to_owned(),
            password: "swordfish".to_owned(),
            ..LobbySettings::default()
        };
        let [open, locked] = [open, locked].map(|settings| format!("{settings:?}"));
        assert!(!locked.contains("swordfish"), "{locked}");
        assert!(locked.contains("Friday"), "{locked}");
        assert!(locked.contains("password: Some(hidden)"), "{locked}");
        assert!(open.contains("password: None"), "{open}");
    }
}
