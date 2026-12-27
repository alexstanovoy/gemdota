//! A lobby that the client hosts itself: who sits where, who picks what, and the match it ends in.
use dotaoss_proto::{Cheat, HeroId, SlotId, Team};
use gemdota2_engine::api::{Action, Clock, Input, Instant, Phase};
use gemdota2_feed::{LobbyMode, LobbySettings, LocalConfig, Match};
use gemdota2_testkit::{Expected, Manual, expect};
use std::collections::BTreeSet;

const SECOND: u64 = 1_000_000_000;

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().expect("a time")
}

/// A session with a lobby in it, and the time there.
struct Host {
    session: Match,
    now: u64,
}

impl Host {
    fn new(settings: LobbySettings) -> Self {
        let mut session = Match::network();
        let hosted = session.host_lobby(settings, "june".into(), at(0));
        hosted.expect("open a lobby");
        Self { session, now: 0 }
    }

    fn seat(&self) -> Option<SlotId> {
        self.session.app().lobby().slot
    }

    fn take(&mut self, seat: u8) {
        let taken = self
            .session
            .take_seat(SlotId::new(seat).expect("valid slot"), at(self.now));
        taken.expect("take a seat");
    }

    fn start(&mut self) {
        self.session.start_lobby(at(self.now)).expect("start");
        self.wait(1);
    }

    /// Let so many seconds go by, as a client that draws ten frames in each.
    fn wait(&mut self, seconds: u64) {
        for _ in 0..10 * seconds {
            self.now += SECOND / 10;
            let advanced = self.session.advance(at(self.now), |_| {});
            advanced.expect("go on");
        }
    }

    fn pick(&mut self, hero: HeroId) {
        let picked = self.session.input(at(self.now), Input::LockIn(hero));
        picked.expect("pick a hero");
        self.wait(1);
    }

    /// The match that comes of it, once everybody has a hero.
    fn drafted(&mut self) -> LocalConfig {
        self.wait(10);
        self.session.take_drafted().expect("the draft is over")
    }
}

fn settings(mode: LobbyMode) -> LobbySettings {
    LobbySettings {
        name: "Evening".into(),
        mode,
        ..LobbySettings::default()
    }
}

#[test]
fn a_player_takes_seats_and_keeps_their_side_when_the_mode_changes() {
    let mut host = Host::new(settings(LobbyMode::AllPick));
    let first = (host.session.app().phase(), host.seat());
    host.take(7);
    let taken = host.seat();
    host.session.swap_teams(at(0)).expect("swap the teams");
    let swapped = host.seat();
    host.session.swap_teams(at(0)).expect("swap them back");
    let changed = host
        .session
        .change_lobby(settings(LobbyMode::SoloMid), at(0));
    changed.expect("change the mode");
    let lobby = host.session.app().lobby();
    let sides: Vec<_> = lobby.seats.iter().map(|seat| seat.team).collect();
    expect(
        (first, [taken, swapped, lobby.slot], sides),
        Expected::contract(
            "the first seat, the eighth, the third, and the one of the Dire in a duel",
            (
                (Phase::Lobby, Some(SlotId::of::<0>())),
                [7, 2, 1].map(|seat| Some(SlotId::new(seat).expect("valid slot"))),
                vec![Team::Radiant, Team::Dire],
            ),
        ),
    );
    host.take(2);
    expect(
        host.seat(),
        Expected::contract("a duel has no third seat", Some(SlotId::of::<1>())),
    );
}

#[test]
fn a_lobby_without_bots_starts_with_the_player_alone() {
    let mut host = Host::new(settings(LobbyMode::AllPick));
    host.take(6);
    host.start();
    let phase = host.session.app().phase();
    host.pick(HeroId::AXE);
    let drafted = host.drafted();
    let picks: Vec<_> = drafted
        .picks
        .iter()
        .map(|pick| (pick.slot, pick.team, pick.hero))
        .collect();
    expect(
        (phase, drafted.seat, picks, drafted.gold_lost.clone()),
        Expected::contract(
            "one hero, on the side of its player, who was not late",
            (
                Phase::Selecting,
                SlotId::of::<6>(),
                vec![(SlotId::of::<6>(), Team::Dire, HeroId::AXE)],
                vec![(SlotId::of::<6>(), 0)],
            ),
        ),
    );
    let session = play(drafted);
    let shown = session.snapshot(at(SECOND));
    let frame = shown.frame.as_ref().expect("a frame");
    let hero = frame
        .hero(SlotId::of::<6>())
        .expect("the hero")
        .observation();
    expect(
        (hero.hero, hero.team),
        Expected::contract("they stand with the Dire", (Some(HeroId::AXE), Team::Dire)),
    );
}

/// The first second of a drafted match.
fn play(drafted: LocalConfig) -> Match {
    let mut session = Match::local(drafted, at(0)).expect("begin the match");
    session.advance(at(SECOND), |_| {}).expect("go on");
    session
}

/// The gold of the player.
fn gold(session: &mut Match, now: u64) -> Option<i32> {
    let shown = session.snapshot(at(now));
    let frame = shown.frame.as_ref()?;
    frame.players().iter().find_map(|player| player.gold())
}

#[test]
fn bots_take_the_seats_that_are_left_with_a_hero_each() {
    for (mode, seats) in [(LobbyMode::AllPick, 10), (LobbyMode::SoloMid, 2)] {
        let mut host = Host::new(LobbySettings {
            has_bots: true,
            ..settings(mode)
        });
        let sits = |host: &Host| {
            let seats = host.session.app().lobby().seats.iter();
            seats.filter(|seat| seat.role.is_some()).count()
        };
        let before = sits(&host);
        host.start();
        let after = sits(&host);
        host.pick(HeroId::AXE);
        let drafted = host.drafted();
        let heroes: BTreeSet<_> = drafted.all_heroes().into_iter().collect();
        expect(
            (
                before,
                after,
                drafted.picks.len(),
                heroes.len(),
                drafted.hero(),
            ),
            Expected::contract(
                "they come when the lobby starts, and nobody has the hero of another",
                (1, seats, seats, seats, HeroId::AXE),
            ),
        );
        let session = play(drafted);
        expect(
            session.app().phase(),
            Expected::contract("the match goes on", Phase::Playing),
        );
    }
}

#[test]
fn a_player_who_picks_late_starts_with_less_gold() {
    let [in_time, late] = [10, 85].map(|seconds| {
        let mut host = Host::new(settings(LobbyMode::AllPick));
        host.start();
        host.wait(seconds);
        host.pick(HeroId::AXE);
        let mut session = play(host.drafted());
        gold(&mut session, SECOND).expect("the gold of the player")
    });
    expect(
        (in_time - late).clamp(1, 100),
        Expected::contract("some gold is gone", in_time - late),
    );
}

#[test]
fn cheats_work_only_in_a_lobby_that_has_them() {
    let richer = [false, true].map(|has_cheats| {
        let mut host = Host::new(LobbySettings {
            has_cheats,
            map: dotaoss_core::DEMO_ID,
            ..settings(LobbyMode::SoloMid)
        });
        host.start();
        host.pick(HeroId::AXE);
        let mut session = play(host.drafted());
        let before = gold(&mut session, SECOND);
        let shown = session.snapshot(at(SECOND));
        let seen = shown.frame.as_ref().expect("a frame").presented();
        let cheat = Action::Setup(Cheat::Gold {
            amount: dotaoss_proto::CheatGold::of::<5000>(),
        });
        let given = session.input(at(SECOND), Input::Play(seen, cheat));
        session.advance(at(2 * SECOND), |_| {}).expect("go on");
        let is_richer = gold(&mut session, 2 * SECOND) >= before.map(|gold| gold + 5000);
        (given.is_ok(), is_richer)
    });
    expect(
        richer,
        Expected::contract(
            "gold is given in a lobby with cheats and refused in the other",
            [(false, false), (true, true)],
        ),
    );
}

#[test]
fn leaving_a_lobby_ends_it() {
    let mut host = Host::new(settings(LobbyMode::AllPick));
    host.start();
    let left = host.session.input(at(host.now), Input::Leave);
    left.expect("leave");
    host.wait(120);
    expect(
        (
            host.session.app().phase(),
            host.session.hosted_lobby().is_none(),
            host.session.take_drafted(),
        ),
        Expected::contract("nothing of it goes on", (Phase::Offline, true, None)),
    );
}
