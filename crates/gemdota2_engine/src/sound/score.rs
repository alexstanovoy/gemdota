//! Music and the sound of the place. The installed director chooses tracks by itself from a few
//! numbers about the match. They come only from what the viewer was told.
use super::{Part, Soundtrack, scene::Digest};
use crate::api::{Fact, TickContext};
use alloc::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
    vec::Vec,
};
use dotaoss_proto::{
    EntityId, EventKind, Fixed, Inflictor, MapId, ObjectiveKind, Team, UnitKind, UnitView,
    WorldView,
};
use gemdota2_audio::{Announcement, End, Error, Key, Point, Side, Trigger, VoiceEvent};

const UNIT: i64 = 1_000_000;
/// The director's own numbers for the state of a game.
const STATE_DRAFT: i64 = 2;
const STATE_PREGAME: i64 = 4;
const STATE_PLAYING: i64 = 5;

/// Hero blows older than this no longer make a fight.
const FIGHT_SECONDS: i64 = 4;
/// Two against two, the smallest exchange the score answers.
const FIGHT_HEROES: usize = 4;
/// The director's intensity runs to 25. Each hero in the exchange adds this much.
const HERO_INTENSITY: i64 = 4;
const MAX_INTENSITY: i64 = 25;
const FIGHT_REACH: i32 = 2000;
/// The battle track is not asked for again before this has passed.
const FIGHT_REST_SECONDS: i64 = 60;
/// Roshan left alone this long has seen the attackers off.
const ROSHAN_REST_SECONDS: i64 = 10;
const MAX_BLOWS: usize = 256;
/// Whoever is this near when smoke breaks is taken to have broken it.
const SMOKE_BREAK_REACH: i32 = 1200;
/// The director's numbers for what ended a smoke, if anything did.
const SMOKE_LEFT: i64 = 0;
const SMOKE_MET_CREEP: i64 = 1;
const SMOKE_MET_TOWER: i64 = 2;
const SMOKE_MET_HERO: i64 = 3;

/// What the person at this client is looking at, which decides the music.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Stage {
    #[default]
    Silent,
    Menu,
    Draft,
    Match,
}

#[derive(Default)]
pub(super) struct Score {
    stage: Stage,
    /// Tracks and beds this stage started, to fade when it ends.
    tracks: Vec<Key>,
    prelude: Option<Key>,
    opvars: BTreeMap<&'static str, i64>,
    blows: VecDeque<(i64, EntityId, EntityId)>,
    rest_until: i64,
    roshan_hit: Option<i64>,
    smoked: bool,
    bed: Option<(u16, bool, Key)>,
    zones: BTreeMap<usize, Key>,
    finished: bool,
    /// The result, until the announcer is free to tell it.
    verdict: Option<Announcement>,
}

impl Soundtrack {
    #[must_use]
    pub fn stage(&self) -> Stage {
        self.score.stage
    }

    /// Change the music with the screen. The old track fades as its stack authored.
    pub fn set_stage(&mut self, stage: Stage) -> Result<(), Error> {
        if self.score.stage == stage || self.desk.is_none() {
            return Ok(());
        }
        for key in core::mem::take(&mut self.score.tracks) {
            self.engine.cancel(key, End::Cancelled)?;
        }
        self.score.stage = stage;
        match stage {
            Stage::Silent => {}
            Stage::Menu => self.play("menu").map(drop)?,
            Stage::Draft => {
                self.draft = super::draft::Heard::default();
                self.opvar("music_game_state", STATE_DRAFT)?;
                self.expect_track("draft");
                self.play("draft")?;
            }
            Stage::Match => {
                self.expect_match();
                self.play("director")?;
            }
        }
        Ok(())
    }

    /// Start one named piece for this client alone.
    fn play(&mut self, name: &str) -> Result<Option<Key>, Error> {
        let Some(desk) = &self.desk else {
            return Ok(None);
        };
        let Some(hook) = desk.hooks.lookup(Trigger::Music, name) else {
            return Ok(None);
        };
        self.presses += 1;
        let request = self.local(self.presses, Part::Score);
        desk.hooks.fire(&mut self.engine, hook, request)?;
        self.score.tracks.push(request.key);
        Ok(Some(request.key))
    }

    /// Tell the director one number, if it changed.
    fn opvar(&mut self, name: &'static str, value: i64) -> Result<(), Error> {
        if self.score.opvars.insert(name, value) == Some(value) {
            return Ok(());
        }
        self.request(name, value)
    }

    /// Tell the director a number it clears itself once it has acted on it.
    fn request(&mut self, name: &str, value: i64) -> Result<(), Error> {
        let control = self.catalog.control("dota_music_opvars", "opvars", name);
        let Some(control) = control else {
            return Ok(());
        };
        self.presses += 1;
        let request = self.local(self.presses, Part::Score);
        self.engine
            .set_control(request, control, value.saturating_mul(UNIT))
    }

    pub(super) fn follow_score(
        &mut self,
        context: &TickContext<'_>,
        view: &WorldView,
        digest: &Digest,
        game_tick: i64,
    ) -> Result<(), Error> {
        if self.score.stage != Stage::Match || self.score.finished {
            return Ok(());
        }
        self.opening(game_tick)?;
        let night = self.scene.night.unwrap_or(false);
        self.opvar("music_is_daytime", i64::from(!night))?;
        for fact in context.facts() {
            self.cue(&fact, view, digest, game_tick)?;
        }
        self.fight(view, game_tick)?;
        self.smoke(view)?;
        self.roshan(view, digest, game_tick)
    }

    /// The prelude runs until the horn, which cuts it.
    fn opening(&mut self, game_tick: i64) -> Result<(), Error> {
        if game_tick < 0 {
            self.opvar("music_game_state", STATE_PREGAME)?;
            if self.scene.game_tick.is_none() {
                self.score.prelude = self.play("pregame")?;
            }
            return Ok(());
        }
        if let Some(prelude) = self.score.prelude.take() {
            self.engine.cancel(prelude, End::Cancelled)?;
        }
        self.opvar("music_game_state", STATE_PLAYING)
    }

    fn cue(
        &mut self,
        fact: &Fact<'_>,
        view: &WorldView,
        digest: &Digest,
        game_tick: i64,
    ) -> Result<(), Error> {
        let own = self.seat();
        let hero = own.and_then(|seat| view.player(seat)?.unit);
        match fact.event() {
            EventKind::Died { unit, .. } if Some(*unit) == hero => {
                self.request("state_death_music_request", 1)
            }
            EventKind::UnitRespawned { unit, .. } if Some(*unit) == hero => {
                // A return that was paid for has a stinger of its own.
                if own.is_some_and(|seat| digest.returned.contains(&seat)) {
                    return Ok(());
                }
                self.play("respawn").map(drop)
            }
            EventKind::BoughtBack { slot } if Some(*slot) == own => {
                self.play("buyback_own").map(drop)
            }
            EventKind::BoughtBack { .. } => self.play("buyback").map(drop),
            EventKind::BossFell {
                objective: ObjectiveKind::Roshan,
                team,
                ..
            } if team.is_some() && *team == view.viewer => {
                self.score.roshan_hit = None;
                // A last blow may take him from any health.
                self.opvar("music_roshan_health_state", 0)?;
                self.opvar("music_roshan_attack_state", 2)
            }
            EventKind::Damaged {
                source: Some(source),
                target,
                amount,
                ..
            } if *amount > 0 => {
                self.blow(view, *source, *target, game_tick);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Remember a blow between heroes of two sides, both in sight and near the player.
    fn blow(&mut self, view: &WorldView, source: EntityId, target: EntityId, game_tick: i64) {
        let (Some(a), Some(b)) = (view.unit(source), view.unit(target)) else {
            return;
        };
        if b.kind == UnitKind::Roshan && (view.viewer.is_none() || view.viewer == Some(a.team)) {
            self.score.roshan_hit = Some(game_tick);
        }
        if a.hero.is_none() || b.hero.is_none() || a.team == b.team {
            return;
        }
        let hero = self.seat().and_then(|seat| view.player(seat)?.unit);
        let near = hero
            .and_then(|id| view.unit(id))
            .is_none_or(|own| own.pos.within(b.pos, Fixed::from_int(FIGHT_REACH)));
        if near {
            if self.score.blows.len() == MAX_BLOWS {
                self.score.blows.pop_front();
            }
            self.score.blows.push_back((game_tick, source, target));
        }
    }

    fn fight(&mut self, view: &WorldView, game_tick: i64) -> Result<(), Error> {
        let second = i64::from(self.hz.get());
        let since = game_tick - FIGHT_SECONDS * second;
        while self.score.blows.front().is_some_and(|b| b.0 < since) {
            self.score.blows.pop_front();
        }
        let fighters: BTreeSet<EntityId> = self
            .score
            .blows
            .iter()
            .flat_map(|&(_, source, target)| [source, target])
            .collect();
        let intensity = (fighters.len() as i64 * HERO_INTENSITY).min(MAX_INTENSITY);
        self.opvar("music_intensity", intensity)?;
        // A spectator has no fight of their own. The director follows the intensity alone.
        let playing = self.seat().is_some_and(|seat| view.player(seat).is_some());
        if playing && fighters.len() >= FIGHT_HEROES && game_tick >= self.score.rest_until {
            self.score.rest_until = game_tick + FIGHT_REST_SECONDS * second;
            self.request("state_battle_music_request", 1)?;
        }
        Ok(())
    }

    /// The score follows a smoked hero until something breaks the smoke. The director asks what.
    fn smoke(&mut self, view: &WorldView) -> Result<(), Error> {
        let hero = self.seat().and_then(|seat| view.player(seat)?.unit);
        let Some(hero) = hero.and_then(|id| view.unit(id)) else {
            // Whoever falls under smoke hears of that instead.
            return self.smoke_turns(false, SMOKE_LEFT);
        };
        let smoked = hero.effects.iter().any(|effect| {
            let Some(Inflictor::Item(item)) = effect.inflictor else {
                return false;
            };
            dotaoss_core::item_def(item)
                .is_some_and(|def| matches!(def.effect, dotaoss_core::UseSpec::Smoke { .. }))
        });
        if smoked || smoked == self.score.smoked {
            return self.smoke_turns(smoked, SMOKE_LEFT);
        }
        let reach = Fixed::from_int(SMOKE_BREAK_REACH);
        let near = |hunter: &dyn Fn(&UnitView) -> bool| {
            view.units
                .iter()
                .any(|u| u.team != hero.team && hunter(u) && u.pos.within(hero.pos, reach))
        };
        let end = if near(&|u| u.hero.is_some()) {
            SMOKE_MET_HERO
        } else if near(&|u| u.kind == UnitKind::Tower) {
            SMOKE_MET_TOWER
        } else {
            SMOKE_MET_CREEP
        };
        self.smoke_turns(false, end)
    }

    /// The director looks at what ended a smoke only in the moment its request turns.
    fn smoke_turns(&mut self, on: bool, end: i64) -> Result<(), Error> {
        self.score.smoked = on;
        self.opvar("music_smoke_end_state", end)?;
        self.opvar("music_smoke_request", i64::from(on))
    }

    fn roshan(&mut self, view: &WorldView, digest: &Digest, game_tick: i64) -> Result<(), Error> {
        let Some(hit) = self.score.roshan_hit else {
            return Ok(());
        };
        let boss = view.units.iter().find(|u| u.kind == UnitKind::Roshan);
        let rested = game_tick - hit > ROSHAN_REST_SECONDS * i64::from(self.hz.get());
        let Some(boss) = boss.filter(|boss| !rested && !digest.fallen.contains(&boss.id)) else {
            self.score.roshan_hit = None;
            return self.opvar("music_roshan_attack_state", 0);
        };
        let health = i64::from(boss.hp.max(0)) * 100 / i64::from(boss.max_hp.max(1));
        self.opvar("music_roshan_health_state", health)?;
        // The director starts his track on this turn, and only for a Roshan already hurt.
        if health >= 100 {
            return Ok(());
        }
        self.opvar("music_roshan_attack_state", 1)
    }

    /// The match is over: the winner's stinger, the announcer's verdict and the hero's own. Call
    /// it for as long as the result stands, for the announcer may be in the middle of a line.
    pub fn finish(&mut self, winner: Team, hero: Option<EntityId>) -> Result<(), Error> {
        if let Some(side) = super::announcer::side(winner)
            && !core::mem::replace(&mut self.score.finished, true)
        {
            self.conclude(winner, side, hero)?;
        }
        if self.announcer_free()
            && let Some(verdict) = self.score.verdict.take()
        {
            self.presses += 1;
            self.deliver(self.presses, self.now(), verdict)?;
        }
        Ok(())
    }

    fn conclude(&mut self, winner: Team, side: Side, hero: Option<EntityId>) -> Result<(), Error> {
        self.score.verdict = Some(Announcement::Winner(side));
        for key in core::mem::take(&mut self.score.tracks) {
            self.engine.cancel(key, End::Cancelled)?;
        }
        // The loser's side hears its own defeat. A spectator hears the winner.
        let lost = self.viewer().is_some_and(|viewer| viewer != side);
        self.play(match (winner, lost) {
            (Team::Radiant, false) => "radiant_win",
            (Team::Dire, false) => "dire_win",
            (Team::Radiant, true) => "dire_lose",
            _ => "radiant_lose",
        })?;
        let Some(hero) = hero else {
            return Ok(());
        };
        let event = if lost {
            VoiceEvent::Defeat
        } else {
            VoiceEvent::Victory
        };
        self.presses += 1;
        self.verdict(hero, self.presses, event)
    }

    /// Lay the bed of the map by its time of day, and add the places the listener stands in.
    pub fn set_place(&mut self, map: MapId, listener: Point) -> Result<(), Error> {
        let Some(night) = self.scene.night else {
            return Ok(());
        };
        let laid = self.score.bed.map(|(map, night, _)| (map, night));
        if laid.is_some_and(|(laid, _)| laid != map.0) {
            self.clear_place()?;
        }
        let ambience = Arc::clone(&self.ambience);
        let Some(place) = ambience.get(&map.0) else {
            return Ok(());
        };
        if laid != Some((map.0, night)) {
            if let Some((.., key)) = self.score.bed.take() {
                self.engine.cancel(key, End::Cancelled)?;
            }
            let bed = if night { &place.night } else { &place.day };
            let key = self.enter(bed)?;
            self.score.bed = Some((map.0, night, key));
        }
        for (index, zone) in place.zones.iter().enumerate() {
            match (zone.holds(listener), self.score.zones.contains_key(&index)) {
                (true, false) => {
                    let key = self.enter(&zone.program)?;
                    self.score.zones.insert(index, key);
                }
                (false, true) => {
                    if let Some(key) = self.score.zones.remove(&index) {
                        self.engine.cancel(key, End::Cancelled)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Another map has places of its own, though they are numbered like these.
    fn clear_place(&mut self) -> Result<(), Error> {
        let bed = self.score.bed.take().map(|(.., key)| key);
        let zones = core::mem::take(&mut self.score.zones).into_values();
        for key in bed.into_iter().chain(zones) {
            self.engine.cancel(key, End::Cancelled)?;
        }
        Ok(())
    }

    fn enter(&mut self, program: &gemdota2_audio::Ambience) -> Result<Key, Error> {
        self.presses += 1;
        let request = self.local(self.presses, Part::Ambience);
        self.engine.enter(request, program)?;
        Ok(request.key)
    }
}
