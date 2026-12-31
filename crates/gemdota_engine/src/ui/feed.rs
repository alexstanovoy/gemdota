//! The feed: who fell to whom, and what else the game tells of a match in words of its own.
use super::{CHAT_EXPIRE_NANOS, MatchHud, minimap, ui_time};
use crate::api::{
    AegisFate, KillParty, KillPartyKind, KillRecord, MatchSnapshot, News, NewsRecord, Perspective,
    RuneFate, WorldFrame,
};
use alloc::{format, vec::Vec};
use dotaoss_proto::{HeroId, RuneKind, Team};
use gemdota_ui::{
    Error, LocKey, PlayerText, UiText,
    hud::{self, Deed, LineValue, NewsLook, Side},
};

/// The two words that the names of the lines for one of the sides differ by.
fn of_side(team: Team, [radiant, dire]: [&'static str; 2]) -> Option<&'static str> {
    match team {
        Team::Radiant => Some(radiant),
        Team::Dire => Some(dire),
        Team::Neutral | Team::Demo => None,
    }
}

const fn team_token(team: Team) -> &'static str {
    match team {
        Team::Radiant => "DOTA_GoodGuysShort",
        Team::Dire => "DOTA_BadGuysShort",
        Team::Neutral | Team::Demo => "DOTA_Location_Name_Neutral",
    }
}

/// What a rune is called, and what it is called where it was denied.
const fn rune_tokens(kind: RuneKind) -> [&'static str; 2] {
    match kind {
        RuneKind::AmplifyDamage => [
            "DOTA_HUD_Rune_DoubleDamage",
            "DOTA_HUD_Rune_DenyDoubleDamage",
        ],
        RuneKind::Haste => ["DOTA_HUD_Rune_Haste", "DOTA_HUD_Rune_DenyHaste"],
        RuneKind::Illusion => ["DOTA_HUD_Rune_Illusion", "DOTA_HUD_Rune_DenyIllusion"],
        RuneKind::Invisibility => [
            "DOTA_HUD_Rune_Invisibility",
            "DOTA_HUD_Rune_DenyInvisibility",
        ],
        RuneKind::Regeneration => [
            "DOTA_HUD_Rune_Regeneration",
            "DOTA_HUD_Rune_DenyRegeneration",
        ],
        RuneKind::Arcane => ["DOTA_HUD_Rune_Arcane", "DOTA_HUD_Rune_DenyArcane"],
        RuneKind::Water => ["DOTA_HUD_Rune_Water", "DOTA_HUD_Rune_DenyWater"],
        RuneKind::Bounty => ["DOTA_HUD_Rune_Bounty", "DOTA_HUD_Rune_DenyBounty"],
        RuneKind::Shield => ["DOTA_HUD_Rune_Shield", "DOTA_HUD_Rune_DenyShield"],
    }
}

/// A line of the game, whose doing it was, and what stands in its places.
struct Said {
    line: &'static str,
    by: Option<Team>,
    values: Vec<(&'static str, LineValue)>,
}

impl Said {
    fn plain(line: &'static str, by: Team) -> Self {
        Self {
            line,
            by: Some(by),
            values: Vec::new(),
        }
    }
}

impl MatchHud {
    /// Reads what the feed tells of now.
    pub(super) fn read_feed(
        &mut self,
        snap: &MatchSnapshot<'_>,
        frame: &WorldFrame<'_>,
    ) -> Result<(), Error> {
        let viewer = viewer_team(snap, frame);
        let is_player = snap.authority.seat.is_some();
        self.kills.clear();
        for record in snap.kills.iter().filter(|record| record.at <= snap.at) {
            let kill = self.kill(frame, viewer, record)?;
            self.kills.push(kill);
        }
        self.news.clear();
        for record in snap.news.iter().filter(|record| record.at <= snap.at) {
            let news = self.news_line(frame, viewer, is_player, record)?;
            self.news.extend(news);
        }
        Ok(())
    }

    /// Reads what the chat tells of now: what was said, and what the game says of the players.
    pub(super) fn read_chat(
        &mut self,
        snap: &MatchSnapshot<'_>,
        frame: &WorldFrame<'_>,
    ) -> Result<(), Error> {
        let said = snap.chat.iter().filter(|line| line.heard.tick.is_some());
        let said = said.filter_map(|line| Some((line.at, line.message()?.clone())));
        let mut lines: Vec<_> = said.collect();
        for record in snap.deeds {
            let line = self.deed_line(frame, &record.news)?;
            lines.extend(line.map(|line| (record.at, line)));
        }
        lines.retain(|(at, _)| *at <= snap.at);
        lines.sort_by_key(|(at, _)| *at);
        let first = lines.len().saturating_sub(self.hud.chat_capacity());
        self.messages.clear();
        for (at, mut message) in lines.drain(first..) {
            let age = snap.at.nanos().saturating_sub(at.nanos());
            message.expired = age >= CHAT_EXPIRE_NANOS;
            self.messages.push(message);
        }
        Ok(())
    }

    /// What the chat tells of a deed, with the hero of whoever did it beside the name.
    fn deed_line(
        &self,
        frame: &WorldFrame<'_>,
        news: &News,
    ) -> Result<Option<hud::Message>, Error> {
        let (by, deed) = match news {
            News::BoughtBack(by) => (by, Deed::BoughtBack),
            News::Paused(by) => (by, Deed::Paused),
            _ => return Ok(None),
        };
        let KillPartyKind::Hero { name } = &by.kind else {
            return Ok(None);
        };
        let hero = by.hero.and_then(|hero| self.hero_name(hero));
        let sender = hero.map_or_else(|| name.clone(), |hero| format!("{name} ({hero})"));
        let seat = by.seat;
        let seat = seat.and_then(|seat| minimap::place_of(frame.players(), seat));
        Ok(Some(hud::Message {
            channel: hud::Channel::All,
            sender: PlayerText::new(&sender)?,
            body: PlayerText::default(),
            expired: false,
            deed: Some((deed, seat)),
        }))
    }

    /// What a hero is called in the language of the player.
    fn hero_name(&self, hero: HeroId) -> Option<&str> {
        let name = self.token(dotaoss_core::hero_def(hero)?.key).ok()?;
        self.hud.ui.locale().get(&name)
    }

    fn token(&self, name: &str) -> Result<LocKey, Error> {
        self.hud.ui.token(name)
    }

    /// Who or what of a side fell or struck, by its name.
    fn party(&self, frame: &WorldFrame<'_>, party: &KillParty) -> Result<hud::Participant, Error> {
        let icon = party.hero.and_then(|hero| {
            let small = self.minimap_icons.get(&hero);
            small.or_else(|| self.hero_portraits.get(&hero)).cloned()
        });
        let (team, name) = match &party.kind {
            KillPartyKind::Hero { name } => {
                let name = UiText::Player(PlayerText::new(name)?);
                let seat = party.seat;
                return Ok(hud::Participant {
                    seat: seat.and_then(|seat| minimap::place_of(frame.players(), seat)),
                    team_prefix: None,
                    name,
                    icon,
                });
            }
            KillPartyKind::Team(team) => (None, team_token(*team)),
            KillPartyKind::Courier(team) => (Some(*team), "DOTA_Glossary_Items_Courier"),
            KillPartyKind::Roshan => (None, "dota_page_match_details_kill_info_roshan"),
            KillPartyKind::Tower { team, .. } => {
                (Some(*team), "dota_page_match_details_kill_info_tower")
            }
            KillPartyKind::Barracks(team) => {
                (Some(*team), "dota_page_match_details_kill_info_barracks")
            }
            KillPartyKind::Ancient(team) => (Some(*team), "DOTA_Location_Name_Ancient"),
            KillPartyKind::Outpost(team) => (Some(*team), "DOTA_OutpostName_Default"),
            KillPartyKind::Ward { team, template } => {
                // A language that has no word for it has one for whose it was.
                let name = template.key().filter(|name| self.token(name).is_ok());
                (None, name.unwrap_or(team_token(*team)))
            }
        };
        Ok(hud::Participant {
            seat: None,
            team_prefix: team.and_then(|team| self.token(team_token(team)).ok()),
            name: UiText::Token(self.token(name)?),
            icon,
        })
    }

    fn kill(
        &self,
        frame: &WorldFrame<'_>,
        viewer: Option<Team>,
        record: &KillRecord,
    ) -> Result<hud::Kill, Error> {
        let killer = record.killer.as_ref();
        // Whatever falls is good news for the other side, and what is of no side for its killer's.
        let side = match (viewer, record.victim.team, killer.and_then(|k| k.team)) {
            (Some(viewer), Some(fallen @ (Team::Radiant | Team::Dire)), _) => {
                side_of(viewer != fallen)
            }
            (Some(viewer), _, Some(by @ (Team::Radiant | Team::Dire))) => side_of(viewer == by),
            _ => Side::Neutral,
        };
        let streak = match record.streak {
            0 | 1 => None,
            2 => Some("TE_MK_DOUBLE_KILL"),
            3 => Some("TE_MK_TRIPLE_KILL"),
            4 => Some("TE_MK_QUAD_KILL"),
            _ => Some("TE_MK_QUINTUPLE_KILL"),
        };
        let streak = streak.filter(|_| killer.is_some());
        Ok(hud::Kill {
            at: ui_time(record.at),
            hero: matches!(record.victim.kind, KillPartyKind::Hero { .. }),
            killer: killer.map(|killer| self.party(frame, killer)).transpose()?,
            victim: self.party(frame, &record.victim)?,
            bounty: record.bounty,
            streak: streak.and_then(|streak| self.token(streak).ok()),
            side,
        })
    }

    /// None of what a side of its own has no line for.
    fn news_line(
        &self,
        frame: &WorldFrame<'_>,
        viewer: Option<Team>,
        is_player: bool,
        record: &NewsRecord,
    ) -> Result<Option<hud::News>, Error> {
        let said = match &record.news {
            News::Rune { .. } | News::Wisdom { .. } | News::Aegis { .. } => {
                Some(self.prize(frame, &record.news)?)
            }
            News::BoughtBack(by) => Some(Said {
                line: "DOTA_HUD_BoughtBack",
                by: by.team,
                values: Vec::from([("player_name", LineValue::Player(self.party(frame, by)?))]),
            }),
            News::Denied { by, fallen } => Some(self.denial(frame, by.as_ref(), fallen)?),
            News::OutpostCaptured(team) => Some(self.outpost(viewer, is_player, *team)?),
            news => self.deed(news)?,
        };
        let Some(said) = said else {
            return Ok(None);
        };
        let side = match (viewer, said.by) {
            (Some(viewer), Some(by @ (Team::Radiant | Team::Dire))) => side_of(viewer == by),
            _ => Side::Neutral,
        };
        Ok(Some(hud::News {
            at: ui_time(record.at),
            side,
            look: match record.news {
                News::BoughtBack(_) => NewsLook::Buyback,
                _ => NewsLook::Plain,
            },
            line: self.token(said.line)?,
            values: said.values,
        }))
    }

    /// What a side did as one.
    fn deed(&self, news: &News) -> Result<Option<Said>, Error> {
        let (team, lines) = match *news {
            News::Scan(team) => {
                let sides = ["DOTA_GoodGuys", "DOTA_BadGuys"];
                let name = of_side(team, sides).unwrap_or(team_token(team));
                let name = LineValue::Line(self.token(name)?);
                return Ok(Some(Said {
                    values: Vec::from([("team", name)]),
                    ..Said::plain("DOTA_HUD_ScanUsed", team)
                }));
            }
            News::Glyph(team) => (
                team,
                ["DOTA_HUD_RadiantGlyphUsed", "DOTA_HUD_DireGlyphUsed"],
            ),
            News::TormentorFell(team) => (
                team,
                [
                    "DOTA_HUD_KilledMinibossFirstGood",
                    "DOTA_HUD_KilledMinibossFirstBad",
                ],
            ),
            News::RoshanRoared(team) => (
                team,
                ["DOTA_HUD_RadiantRoshanRoar", "DOTA_HUD_DireRoshanRoar"],
            ),
            News::BannerPlanted(team) => (
                team,
                [
                    "DOTA_HUD_RadiantBannerPlanted",
                    "DOTA_HUD_DireBannerPlanted",
                ],
            ),
            News::CourierBack(team) => (
                team,
                [
                    "DOTA_HUD_RadiantCourierRespawned",
                    "DOTA_HUD_DireCourierRespawned",
                ],
            ),
            _ => return Ok(None),
        };
        Ok(of_side(team, lines).map(|line| Said::plain(line, team)))
    }

    /// The picture of a rune in a line, by the name that the minimap knows it by.
    fn rune_icon(&self, name: &str) -> Option<(&'static str, LineValue)> {
        let picture = self.minimap_marks.icons.get(name).cloned()?;
        Some(("rune_icon", LineValue::Picture(picture)))
    }

    /// What a player got, or kept from the others.
    fn prize(&self, frame: &WorldFrame<'_>, news: &News) -> Result<Said, Error> {
        let (by, line, mut values) = match news {
            News::Rune {
                by,
                kind,
                fate,
                gold,
            } => {
                let [name, denied] = rune_tokens(*kind);
                let (line, name) = match fate {
                    RuneFate::Activated => ("DOTA_HUD_ActivatedRune", name),
                    RuneFate::Bottled => ("DOTA_HUD_BottledRune", name),
                    RuneFate::Denied => ("DOTA_HUD_DenyRune", denied),
                };
                let mut values = Vec::from([("rune_name", LineValue::Line(self.token(name)?))]);
                if let Some(gold) = *gold {
                    let each = self.token("DOTA_HUD_Gold_Each")?;
                    values.push(("gold", LineValue::Gold(gold, Some(each))));
                }
                values.extend(self.rune_icon(minimap::of_rune(*kind)));
                (by, line, values)
            }
            News::Wisdom { by, experience } => {
                let name = LineValue::Line(self.token("DOTA_HUD_Rune_XP")?);
                let mut values =
                    Vec::from([("rune_name", name), ("xp", LineValue::Number(*experience))]);
                values.extend(self.rune_icon(minimap::OF_WISDOM));
                (by, "DOTA_HUD_ActivatedRune", values)
            }
            News::Aegis { by, fate } => {
                let line = match fate {
                    AegisFate::Taken => "DOTA_HUD_PickedUpAegis",
                    AegisFate::Snatched => "DOTA_HUD_AegisStolen",
                    AegisFate::Denied => "DOTA_HUD_DeniedAegis",
                };
                (by, line, Vec::new())
            }
            _ => return Err(Error::InvalidBinding("news of no prize")),
        };
        values.push(("player_name", LineValue::Player(self.party(frame, by)?)));
        Ok(Said {
            line,
            by: by.team,
            values,
        })
    }

    fn denial(
        &self,
        frame: &WorldFrame<'_>,
        by: Option<&KillParty>,
        fallen: &KillParty,
    ) -> Result<Said, Error> {
        let named = |party| Ok::<_, Error>(LineValue::Player(self.party(frame, party)?));
        let is_hero = matches!(fallen.kind, KillPartyKind::Hero { .. });
        let mut values = Vec::new();
        if let Some(by) = by {
            let place = if is_hero { "killer_name" } else { "killer" };
            values.push((place, named(by)?));
        }
        let place = if is_hero { "victim_name" } else { "tower_name" };
        values.push((place, named(fallen)?));
        let line = match (is_hero, by) {
            (true, Some(_)) => "DOTA_HUD_PlayerDenied",
            (true, None) => "DOTA_HUD_PlayerDeniedSelf",
            (false, _) => "DOTA_HUD_Tower_Denied",
        };
        Ok(Said {
            line,
            by: fallen.team,
            values,
        })
    }

    /// Whoever plays is told by which side it is, and a spectator by its name.
    fn outpost(&self, viewer: Option<Team>, is_player: bool, team: Team) -> Result<Said, Error> {
        let line = match (is_player, viewer == Some(team)) {
            (false, _) => "DOTA_HUD_OutpostCaptured_Spectator",
            (true, true) => "DOTA_HUD_OutpostCaptured",
            (true, false) => "DOTA_HUD_OutpostLost",
        };
        let line_of = |name| Ok::<_, Error>(LineValue::Line(self.token(name)?));
        Ok(Said {
            values: Vec::from([
                ("outpost_name", line_of("DOTA_OutpostName_Default")?),
                ("team_name", line_of(team_token(team))?),
            ]),
            ..Said::plain(line, team)
        })
    }
}

const fn side_of(is_ally: bool) -> Side {
    if is_ally { Side::Ally } else { Side::Enemy }
}

/// The side whose good news is told as good. A spectator keeps the Radiant for it, whichever hero is
/// followed and whatever fog is shown.
fn viewer_team(snap: &MatchSnapshot<'_>, frame: &WorldFrame<'_>) -> Option<Team> {
    let Some(own) = snap.authority.seat else {
        return Some(Team::Radiant);
    };
    let player = frame.players().iter().find(|player| player.slot == own);
    player
        .map(|player| player.team)
        .or(match snap.viewpoint.perspective {
            Perspective::Team(team) => Some(team),
            Perspective::Spectator => None,
        })
}
