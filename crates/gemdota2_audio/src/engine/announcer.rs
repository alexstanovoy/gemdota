//! Fold only public credit records, never score changes, adjacent deaths or
//! inferred attackers. A joined feed has no streak history until re-anchored.
use super::*;
use crate::{Audience, BookId, Choice, Query, Speaker};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Side {
    Radiant,
    Dire,
}
impl Side {
    fn team(self) -> &'static str {
        match self {
            Self::Radiant => "radiant",
            Self::Dire => "dire",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Radiant => "good",
            Self::Dire => "bad",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Participant {
    pub seat: u16,
    pub team: Side,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credit {
    Individual(Participant),
    Shared(Side),
    Uncredited,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KillCredit {
    /// Public monotone event ordinal, including multiple deaths in the same tick.
    pub ordinal: u64,
    pub victim: Participant,
    pub credit: Credit,
    pub first_blood: Option<bool>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KillSummary {
    pub victim: Participant,
    pub first_blood: Option<bool>,
    pub streak: Option<u32>,
    pub victim_streak: Option<u32>,
    pub team_streak: Option<u32>,
    pub multiple: Option<u32>,
}
#[derive(Clone, Copy, Default)]
struct Counters {
    streak: Option<u32>,
    multiple: Option<u32>,
    last: Option<AudioTime>,
}
#[derive(Clone, Default)]
pub(super) struct KillHistory {
    complete: bool,
    latest: Option<(u64, AudioTime)>,
    players: BTreeMap<u16, Counters>,
    teams: BTreeMap<Side, Option<u32>>,
}
impl KillHistory {
    fn fold(&mut self, at: AudioTime, event: KillCredit) -> Result<Option<KillSummary>, Error> {
        if let Some((ordinal, time)) = self.latest {
            if event.ordinal <= ordinal {
                return Ok(None);
            }
            if at < time {
                return Err(Error::TimeReversed);
            }
        }
        let zero = self.complete.then_some(0);
        let default = Counters {
            streak: zero,
            multiple: zero,
            last: None,
        };
        self.latest = Some((event.ordinal, at));
        let victim = self.players.entry(event.victim.seat).or_insert(default);
        let victim_streak = victim.streak;
        *victim = Counters {
            streak: Some(0),
            multiple: Some(0),
            last: None,
        };
        let mut result = KillSummary {
            victim: event.victim,
            first_blood: event.first_blood,
            streak: None,
            victim_streak,
            team_streak: None,
            multiple: None,
        };
        let team = match event.credit {
            Credit::Uncredited => return Ok(Some(result)),
            Credit::Shared(team) => team,
            Credit::Individual(killer) => {
                let player = self.players.entry(killer.seat).or_insert(default);
                player.streak = player.streak.map(|n| n.saturating_add(1));
                // Build 6997 dota_kill_streak_expire_time, in unpaused game time.
                if player
                    .last
                    .is_some_and(|t| at.0 - t.0 >= AudioTime::micros(6_000_000).0)
                {
                    player.multiple = Some(0);
                }
                player.multiple = player.multiple.map(|n| n.saturating_add(1));
                player.last = Some(at);
                result.streak = player.streak;
                result.multiple = player.multiple;
                killer.team
            }
        };
        let previous = self.teams.entry(team).or_insert(zero);
        *previous = previous.map(|n| n.saturating_add(1));
        result.team_streak = *previous;
        self.teams.insert(
            match team {
                Side::Dire => Side::Radiant,
                Side::Radiant => Side::Dire,
            },
            Some(0),
        );
        Ok(Some(result))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Building {
    Tower,
    Barracks,
    Shrine,
    /// The Ancient. Its fall is told as [`Announcement::Winner`].
    Fort,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Top,
    Mid,
    Bottom,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Announcement {
    Pregame,
    Countdown(u16),
    GameStart,
    Kill(KillSummary),
    Structure {
        team: Side,
        building: Building,
        lane: Option<Lane>,
        denied: Option<bool>,
        destroyed: bool,
    },
    MegaCreeps(Side),
    CourierLost(Side),
    RoshanKilled(Side),
    Winner(Side),
    Glyph(Side),
    Scan(Side),
    /// The draft opens under this `DOTA_GAMEMODE` number.
    GameMode(u8),
    SelectHero,
    /// A side's turn to ban a hero or to pick one.
    DraftTurn {
        team: Side,
        ban: bool,
    },
    /// The side to choose ran out of its turn and spends its reserve.
    ReserveTime,
    /// Whole seconds left to pick.
    PickTime(u16),
}
impl Announcement {
    /// `DOTA_GAMEMODE_AP` (`1`) value carried by [`Self::GameMode`].
    pub const ALL_PICK: u8 = 1;
    /// `DOTA_GAMEMODE_CM` (`2`) value carried by [`Self::GameMode`].
    pub const CAPTAINS_MODE: u8 = 2;

    /// The line a draft asks for by name. The rules of a match infer theirs from an event.
    fn line(self, viewer: Option<Side>) -> Option<String> {
        let name = match self {
            // The captains' modes open only with the line that stands for the start of a draft.
            Self::GameMode(_) => "type_capt_mode".to_owned(),
            Self::SelectHero => "now_select".to_owned(),
            Self::ReserveTime => "time_reserve".to_owned(),
            Self::PickTime(seconds) => format!("count_pick_{seconds}"),
            Self::DraftTurn { team, ban } => {
                let act = if ban { "ban" } else { "pick" };
                let whose = match team {
                    _ if viewer == Some(team) => "yr",
                    Side::Radiant => "rad",
                    Side::Dire => "dire",
                };
                format!("{act}_{whose}")
            }
            _ => return None,
        };
        Some(format!("announcer_announcer_{name}"))
    }

    fn facts(self, viewer: Option<Side>) -> Vec<(&'static str, String)> {
        let mut out = vec![
            (
                "player_team",
                viewer.map_or("spectator", Side::team).to_owned(),
            ),
            ("spectator", u8::from(viewer.is_none()).to_string()),
        ];
        out.extend(self.line(viewer).map(|line| ("line", line)));
        let event = match self {
            Self::Pregame => "pre_game".into(),
            Self::GameStart => crate::dialogue::GAME_START.1.into(),
            Self::Countdown(seconds) => {
                out.push(("game_start_time", seconds.to_string()));
                return out;
            }
            Self::Winner(team) => {
                out.push(("winning_team", team.label().into()));
                return out;
            }
            Self::Kill(summary) => {
                out.push(("victim_team", summary.victim.team.team().into()));
                for (key, value) in [
                    ("firstblood", summary.first_blood.map(u32::from)),
                    ("streak", summary.streak),
                    ("multiplekillcount", summary.multiple),
                    ("victim_kill_streak", summary.victim_streak),
                    ("team_kill_streak", summary.team_streak),
                ] {
                    if let Some(value) = value {
                        out.push((key, value.to_string()));
                    }
                }
                "hero_kill".into()
            }
            Self::GameMode(mode) => {
                out.push(("announce_gamemode", mode.to_string()));
                return out;
            }
            Self::SelectHero | Self::DraftTurn { .. } | Self::ReserveTime | Self::PickTime(_) => {
                return out;
            }
            Self::Glyph(team) => format!("glyph_used_{}", team.label()),
            Self::Scan(team) => format!("{}_scan", team.label()),
            Self::CourierLost(team) => format!("courier_lost_{}", team.label()),
            Self::RoshanKilled(team) => format!("roshan_killed_{}", team.label()),
            Self::MegaCreeps(team) => match viewer {
                None => format!("{}_mega_creeps", team.label()),
                Some(side) if side == team => "enemy_mega_creeps".into(),
                Some(_) => "mega_creeps".into(),
            },
            Self::Structure {
                team,
                building,
                lane,
                denied,
                destroyed,
            } => {
                if let Some(lane) = lane {
                    out.push((
                        "lane",
                        match lane {
                            Lane::Top => "top",
                            Lane::Mid => "mid",
                            Lane::Bottom => "bot",
                        }
                        .into(),
                    ));
                }
                if let Some(deny) = denied {
                    out.push(("deny", u8::from(deny).to_string()));
                }
                let noun = match building {
                    Building::Tower => "tower",
                    Building::Barracks => "barracks",
                    Building::Shrine => "shrine",
                    Building::Fort => "fort",
                };
                // An attack names its side in a separate fact, a fall in the event itself.
                let prefix = match viewer {
                    Some(v) if v == team => String::new(),
                    Some(_) => "enemy_".into(),
                    None if destroyed => format!("{}_", team.label()),
                    None => String::new(),
                };
                if !destroyed {
                    out.push(("team_attacked", team.label().into()));
                }
                let action = if destroyed { "killed" } else { "attacked" };
                format!("{prefix}{noun}_{action}")
            }
        };
        out.push(("announce_event", event));
        out
    }
}
impl AudioEngine {
    /// Call only for a feed containing the complete ordered history since match start.
    pub fn begin_kill_history(&mut self) {
        self.kills = KillHistory {
            complete: true,
            ..Default::default()
        };
    }
    /// Supply one credit record per publicly announced real hero death.
    pub fn record_kill(
        &mut self,
        request: Request,
        credit: KillCredit,
    ) -> Result<Option<KillSummary>, Error> {
        if self.authorize(request)? != Some(Source::Listener)
            || request.audience != Audience::Public
        {
            return Ok(None);
        }
        let Time::Game(at) = request.at else {
            return Err(Error::WrongBoundary);
        };
        self.kills.fold(at, credit)
    }
    /// How many heroes this seat has felled in quick succession, as the last one counted it.
    pub fn quick_kills(&self, seat: u16) -> Option<u32> {
        self.kills.players.get(&seat)?.multiple
    }
    pub fn announce(
        &mut self,
        request: Request,
        book: BookId,
        viewer: Option<Side>,
        announcement: Announcement,
    ) -> Result<Option<Choice>, Error> {
        if self.authorize(request)? != Some(Source::Listener) {
            return Ok(None);
        }
        if viewer.is_some() != matches!(self.perspective, Perspective::Player { .. }) {
            return Ok(None);
        }
        let mut values = announcement.facts(viewer);
        let source = self
            .dialogue
            .books
            .get(book.index())
            .ok_or(Error::UnknownAsset)?;
        if let Some(class) = &source.classname {
            values.push(("classname", class.clone()));
        }
        let facts: Vec<_> = values.iter().map(|(k, v)| (*k, v.as_str())).collect();
        self.respond(
            request,
            Query {
                book,
                speaker: Speaker::Announcer,
                concept: "TLK_DOTA_CUSTOM",
                facts: &facts,
                muted: false,
                interrupt: false,
            },
        )
    }
}
