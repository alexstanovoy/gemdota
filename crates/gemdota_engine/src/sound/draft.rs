//! The draft, heard before the match has a clock: heroes shown, taken and banned, and the
//! announcer counting the time left to choose.
use super::{Soundtrack, announcer::side};
use crate::api::LobbyView;
use alloc::{
    collections::{BTreeSet, VecDeque},
    vec::Vec,
};
use dotaoss_proto::{CaptainsModePhase, HeroId, PickPhase, Team};
use gemdota_audio::{Announcement, Error, Trigger};

/// Whole seconds left to choose that the announcer has a line for.
const CALLS: [u32; 2] = [10, 5];

/// One turn of a captains' draft. Two in a row by the same side differ in their number.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Turn {
    index: u8,
    team: Team,
    ban: bool,
}

/// What of the draft has been heard.
#[derive(Default)]
pub(super) struct Heard {
    opened: bool,
    seconds: Option<u32>,
    turn: Option<Turn>,
    shown: Option<HeroId>,
    /// The heroes that are to play the match for certain.
    settled: BTreeSet<HeroId>,
    taken: BTreeSet<HeroId>,
    banned: BTreeSet<HeroId>,
    /// What the announcer still has to say.
    calls: VecDeque<Announcement>,
}

/// Seconds left to choose. Between choices the announcer has nothing to count.
fn seconds_left(pick: &PickPhase) -> Option<u32> {
    let left = match pick {
        PickPhase::Selecting { left } | PickPhase::Late { left } => *left,
        PickPhase::CaptainsMode(cm) => cm.phase_left,
        PickPhase::AbilityDraft(draft) => draft.left,
        PickPhase::Waiting | PickPhase::Tactical { .. } => return None,
    };
    Some(left.millis().div_ceil(1000))
}

fn turn(pick: &PickPhase) -> Option<Turn> {
    let PickPhase::CaptainsMode(cm) = pick else {
        return None;
    };
    let (index, team, ban) = match cm.phase {
        CaptainsModePhase::Ban { index, team } => (index, team, true),
        CaptainsModePhase::Pick { index, team } => (index, team, false),
        _ => return None,
    };
    Some(Turn { index, team, ban })
}

fn taken(lobby: LobbyView<'_>) -> BTreeSet<HeroId> {
    if let PickPhase::CaptainsMode(cm) = lobby.pick {
        return cm
            .radiant_picks
            .iter()
            .chain(&cm.dire_picks)
            .copied()
            .collect();
    }
    let locked = lobby.seats.iter().filter(|seat| seat.ready);
    locked.filter_map(|seat| seat.hero).collect()
}

fn banned(lobby: LobbyView<'_>) -> BTreeSet<HeroId> {
    match lobby.pick {
        PickPhase::CaptainsMode(cm) => cm.bans.iter().copied().collect(),
        _ => BTreeSet::new(),
    }
}

/// The heroes that nobody can exchange for others any more. In an ability draft that is each hero from
/// the moment it is chosen, and its seat is ready only once it has all of its abilities.
fn settled(lobby: LobbyView<'_>) -> BTreeSet<HeroId> {
    let mut heroes = taken(lobby);
    if matches!(lobby.pick, PickPhase::AbilityDraft(_)) {
        heroes.extend(lobby.seats.iter().filter_map(|seat| seat.hero));
    }
    heroes
}

impl Heard {
    /// Whose turn it is now, or how little of it is left.
    fn news(&mut self, pick: &PickPhase) -> Option<Announcement> {
        let (turn, seconds) = (turn(pick), seconds_left(pick));
        let was = core::mem::replace(&mut self.turn, turn);
        let before = core::mem::replace(&mut self.seconds, seconds);
        if let Some(turn) = turn.filter(|turn| was != Some(*turn)) {
            let ban = turn.ban;
            return side(turn.team).map(|team| Announcement::DraftTurn { team, ban });
        }
        let reached = |mark| before.is_some_and(|before| before > mark) && seconds == Some(mark);
        if turn.is_some() && reached(0) {
            return Some(Announcement::ReserveTime);
        }
        let call = CALLS.into_iter().find(|call| reached(*call))?;
        Some(Announcement::PickTime(call as u16))
    }
}

impl Soundtrack {
    /// Sound what changed in the draft since the last call. `shown` is the hero on display here.
    pub fn follow_draft(
        &mut self,
        lobby: LobbyView<'_>,
        shown: Option<HeroId>,
    ) -> Result<(), Error> {
        let settled = settled(lobby);
        if settled != self.draft.settled {
            self.expect_cast(&settled);
            self.draft.settled = settled;
        }
        let opened = core::mem::replace(&mut self.draft.opened, true);
        let taken = core::mem::replace(&mut self.draft.taken, taken(lobby));
        let banned = core::mem::replace(&mut self.draft.banned, banned(lobby));
        let looked = core::mem::replace(&mut self.draft.shown, shown);
        if !opened {
            self.press("match_ready")?;
            let captains = matches!(lobby.pick, PickPhase::CaptainsMode(_));
            let mode = if captains {
                Announcement::CAPTAINS_MODE
            } else {
                Announcement::ALL_PICK
            };
            let calls = &mut self.draft.calls;
            calls.push_back(Announcement::GameMode(mode));
            calls.extend((!captains).then_some(Announcement::SelectHero));
        }
        let news = self.draft.news(lobby.pick);
        if opened && news.is_some() {
            // What still waits is about a moment that has passed.
            self.draft.calls.clear();
        }
        self.draft.calls.extend(news);
        self.say_all(|track| {
            let news = track.draft.calls.pop_front()?;
            Some(track.said_now(news))
        })?;
        if !opened {
            return Ok(());
        }
        if shown.is_some() && shown != looked {
            self.press("hero_inspect")?;
        }
        let fresh = |now: &BTreeSet<HeroId>, then| now.difference(then).copied().collect();
        let (taken, banned): (Vec<_>, Vec<_>) = (
            fresh(&self.draft.taken, &taken),
            fresh(&self.draft.banned, &banned),
        );
        for hero in taken {
            self.press("hero_pick")?;
            self.draft_hero(Trigger::HeroSelected, hero)?;
            self.draft_hero(Trigger::Pick, hero)?;
        }
        for hero in banned {
            self.draft_hero(Trigger::Ban, hero)?;
        }
        Ok(())
    }

    /// The heroes that are to play the match for certain, as the draft was last followed.
    #[must_use]
    pub fn settled(&self) -> &BTreeSet<HeroId> {
        &self.draft.settled
    }

    /// A hero whose page was opened says what it says when picked.
    pub fn introduce(&mut self, hero: HeroId) -> Result<(), Error> {
        self.draft_hero(Trigger::Pick, hero)
    }

    fn draft_hero(&mut self, role: Trigger, hero: HeroId) -> Result<(), Error> {
        let Some(def) = dotaoss_core::hero_def(hero) else {
            return Ok(());
        };
        let hooks = self.desk.as_ref().map(|desk| &desk.hooks);
        let hook = hooks.and_then(|hooks| hooks.lookup(role, def.key));
        self.here(hook).map(drop)
    }
}
