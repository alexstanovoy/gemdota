//! What the announcer has to say, one line at a time. The stock rules choose the words from the
//! same public facts for a player, a side and a spectator.
use super::{
    Part, Soundtrack, change,
    scene::{Digest, Seen},
};
use crate::api::{Fact, TickContext};
use alloc::collections::{BTreeMap, VecDeque};
use dotaoss_proto::{EntityId, EventKind, ObjectiveKind, SlotId, Team, UnitKind, WorldView};
use gemdota2_audio::{
    ANNOUNCER, Announcement, Audience, Building, Credit, Error, KillCredit, Lane, Participant,
    Perspective, Request, Side, Speaker, Time,
};

/// A line that waited longer than this is news to nobody.
const PATIENCE_SECONDS: i64 = 6;
const MAX_WAITING: usize = 8;
/// A building is under attack again only after this long without a hit.
const SIEGE_QUIET_SECONDS: i64 = 20;
/// Whole seconds before the horn the announcer calls out.
const COUNTDOWN: [u16; 2] = [30, 10];

#[derive(Default)]
pub(super) struct Queue {
    waiting: VecDeque<(i64, u64, Announcement)>,
    /// Heroes that have fallen in this epoch, to number public credits.
    deaths: u64,
    /// First blood has been told.
    blood: bool,
    /// Radars each side has looking.
    scans: BTreeMap<Team, usize>,
}

pub(super) fn side(team: Team) -> Option<Side> {
    match team {
        Team::Radiant => Some(Side::Radiant),
        Team::Dire => Some(Side::Dire),
        _ => None,
    }
}

impl Soundtrack {
    pub(super) fn viewer(&self) -> Option<Side> {
        match self.engine.perspective() {
            Perspective::Player { team: 0, .. } => Some(Side::Radiant),
            Perspective::Player { .. } => Some(Side::Dire),
            Perspective::Spectator => None,
        }
    }

    /// Something said to everyone at once.
    fn public(&self, occurrence: u64, at: Time) -> Request {
        Request {
            at,
            audience: Audience::Public,
            ..self.local(occurrence, Part::Announcer)
        }
    }

    pub(super) fn announce(
        &mut self,
        context: &TickContext<'_>,
        view: &WorldView,
        digest: &Digest,
        game_tick: i64,
    ) -> Result<(), Error> {
        let first = self.scene.game_tick.is_none();
        if first {
            let spotless = view.players.iter().all(|p| p.kills == 0 && p.deaths == 0);
            if spotless {
                self.engine.begin_kill_history();
            }
            if game_tick < 0 {
                self.call(game_tick, 0, Announcement::Pregame);
            }
        }
        for fact in context.facts() {
            if let Some(news) = self.news(&fact, view, digest, game_tick)? {
                self.call(game_tick, fact.occurrence().id(), news);
            }
        }
        self.clock_news(view, game_tick);
        self.say_next(game_tick)
    }

    fn call(&mut self, game_tick: i64, occurrence: u64, news: Announcement) {
        if self.announcer.waiting.len() < MAX_WAITING {
            let waiting = (game_tick, occurrence, news);
            self.announcer.waiting.push_back(waiting);
        }
    }

    /// What changes with the clock and the public state, not with an event.
    fn clock_news(&mut self, view: &WorldView, game_tick: i64) {
        // Each piece of news has a number of its own, for two may come at once.
        let numbered = |first: u32, side: Side| change(view.tick, first + side as u32);
        let second = i64::from(self.hz.get());
        if let Some(before) = self.scene.game_tick {
            let crossed = |seconds: u16| {
                let tick = -i64::from(seconds) * second;
                before < tick && tick <= game_tick
            };
            let count = COUNTDOWN.map(|seconds| (seconds, Announcement::Countdown(seconds)));
            let mut calls = count.into_iter().chain([(0, Announcement::GameStart)]);
            // A clock that jumps passes several at once. Only where it stands now is news.
            if let Some((seconds, news)) = calls.rfind(|(seconds, _)| crossed(*seconds)) {
                self.call(game_tick, change(view.tick, u32::from(seconds)), news);
            }
        }
        for glyph in &view.glyphs {
            let active = glyph.active_for.count() > 0;
            let fresh = active && !self.scene.glyphs.contains(&glyph.team);
            if active {
                self.scene.glyphs.insert(glyph.team);
            } else {
                self.scene.glyphs.remove(&glyph.team);
            }
            // The first tick shows a glyph that may have been used long before it.
            if fresh
                && self.scene.game_tick.is_some()
                && let Some(side) = side(glyph.team)
            {
                self.call(game_tick, numbered(100, side), Announcement::Glyph(side));
            }
        }
        // Stock tells a scan to spectators alone. A player's rules have no line for it.
        for scan in &view.scans {
            let looking = scan.radars.len();
            let before = self.announcer.scans.insert(scan.team, looking);
            if before.is_some_and(|before| before < looking)
                && let Some(side) = side(scan.team)
            {
                self.call(game_tick, numbered(200, side), Announcement::Scan(side));
            }
        }
    }

    fn news(
        &mut self,
        fact: &Fact<'_>,
        view: &WorldView,
        digest: &Digest,
        game_tick: i64,
    ) -> Result<Option<Announcement>, Error> {
        Ok(match fact.event() {
            EventKind::Damaged { target, amount, .. } if *amount > 0 => {
                self.siege(view, *target, digest, game_tick)
            }
            EventKind::StructureDestroyed {
                unit,
                team,
                kind,
                lane: number,
                ..
            } => side(*team)
                .zip(building(*kind))
                // The Ancient's fall is told as the result of the match.
                .filter(|(_, building)| *building != Building::Fort)
                .map(|(team, building)| Announcement::Structure {
                    team,
                    building,
                    lane: number.and_then(lane),
                    denied: Some(digest.denied.contains(unit)),
                    destroyed: true,
                }),
            EventKind::Died {
                unit,
                credited_hero,
                ..
            } => {
                let credited = credited_hero.as_deref().copied();
                let id = fact.occurrence().id();
                self.obituary(view, digest, *unit, credited, id, game_tick)?
            }
            EventKind::BossFell {
                objective: ObjectiveKind::Roshan,
                team: Some(team),
                ..
            } => side(*team).map(Announcement::RoshanKilled),
            EventKind::MegaCreeps { team } => side(*team).map(Announcement::MegaCreeps),
            _ => None,
        })
    }

    /// Only the first hit after a quiet spell is news.
    fn siege(
        &mut self,
        view: &WorldView,
        target: EntityId,
        digest: &Digest,
        game_tick: i64,
    ) -> Option<Announcement> {
        let seen = self.scene.seen(view, target).filter(Seen::building)?;
        if digest.fallen.contains(&target) {
            return None;
        }
        let quiet = i64::from(self.hz.get()) * SIEGE_QUIET_SECONDS;
        let last = self.scene.sieges.insert(target, game_tick);
        if last.is_some_and(|last| game_tick - last < quiet) {
            return None;
        }
        Some(Announcement::Structure {
            team: side(seen.team)?,
            building: building(seen.kind)?,
            lane: seen.name.and_then(|name| lane_of(name, seen.team)),
            denied: None,
            destroyed: false,
        })
    }

    /// A courier, or a real hero's public credit folded into the streaks it extends or ends.
    fn obituary(
        &mut self,
        view: &WorldView,
        digest: &Digest,
        unit: EntityId,
        credited: Option<EntityId>,
        occurrence: u64,
        game_tick: i64,
    ) -> Result<Option<Announcement>, Error> {
        let seen = self.scene.seen(view, unit);
        if let Some(courier) = seen.filter(|seen| seen.kind == UnitKind::Courier) {
            return Ok(side(courier.team).map(Announcement::CourierLost));
        }
        let participant = |(slot, team): (SlotId, Team)| {
            Some(Participant {
                seat: u16::from(slot.index()),
                team: side(team)?,
            })
        };
        let Some(&fallen) = digest.heroes.get(&unit) else {
            return Ok(None);
        };
        let Some(victim) = participant(fallen) else {
            return Ok(None);
        };
        let killer = credited
            .and_then(|id| self.scene.seat_of(view, id))
            .or_else(|| self.scene.scorer(view, fallen.1));
        let credit = killer.and_then(participant);
        let first = credit.is_some() && !self.announcer.blood && self.scene.bloodless(view);
        self.announcer.blood |= first;
        self.announcer.deaths += 1;
        let request = self.public(occurrence, self.game(game_tick));
        let summary = self.engine.record_kill(
            request,
            KillCredit {
                ordinal: self.announcer.deaths,
                victim,
                credit: credit.map_or(Credit::Uncredited, Credit::Individual),
                first_blood: Some(first),
            },
        )?;
        Ok(summary.map(Announcement::Kill))
    }

    /// Whether the announcer can say something now. Its own voice may still be on its way.
    fn announcer_free(&self) -> bool {
        !self.voices.books(ANNOUNCER).is_empty() && !self.engine.speaking(Speaker::Announcer)
    }

    fn say_next(&mut self, game_tick: i64) -> Result<(), Error> {
        let patience = i64::from(self.hz.get()) * PATIENCE_SECONDS;
        let waiting = &mut self.announcer.waiting;
        waiting.retain(|(since, ..)| game_tick - since <= patience);
        self.say_all(|track| {
            let (since, occurrence, news) = track.announcer.waiting.pop_front()?;
            // A line that waited starts whole. One on time keeps the game time of its fact.
            let at = if since == game_tick {
                track.game(game_tick)
            } else {
                track.now()
            };
            Some((occurrence, at, news))
        })
    }

    /// Say one thing after another for as long as the announcer is free, each from the first of
    /// its books that has a line. The stock rules may have none.
    pub(super) fn say_all(
        &mut self,
        mut next: impl FnMut(&mut Self) -> Option<(u64, Time, Announcement)>,
    ) -> Result<(), Error> {
        while self.announcer_free() {
            let Some((occurrence, at, news)) = next(self) else {
                return Ok(());
            };
            let viewer = self.viewer();
            let request = self.public(occurrence, at);
            for &book in self.voices.books(ANNOUNCER) {
                if self.engine.announce(request, book, viewer, news)?.is_some() {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Something to say now that no fact of the match tells.
    pub(super) fn said_now(&mut self, news: Announcement) -> (u64, Time, Announcement) {
        self.presses += 1;
        (self.presses, self.now(), news)
    }
}

fn building(kind: UnitKind) -> Option<Building> {
    match kind {
        UnitKind::Tower => Some(Building::Tower),
        UnitKind::Barracks => Some(Building::Barracks),
        UnitKind::Ancient => Some(Building::Fort),
        _ => None,
    }
}

/// The simulator counts lanes from the middle one.
fn lane(number: u8) -> Option<Lane> {
    [Lane::Mid, Lane::Top, Lane::Bottom]
        .get(usize::from(number))
        .copied()
}

/// The lane a standing building guards. Its template is one of the registry's own.
fn lane_of(name: &str, team: Team) -> Option<Lane> {
    let guards = |number: &u8| {
        let tower = |tier| dotaoss_core::tower_key(team, *number, tier) == Some(name);
        let barracks = |ranged| dotaoss_core::barracks_key(team, *number, ranged) == Some(name);
        (1..=3).any(tower) || [false, true].into_iter().any(barracks)
    };
    lane((0..3).find(guards)?)
}
