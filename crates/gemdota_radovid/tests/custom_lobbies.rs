//! Custom lobbies from their creation to the match, over real protocol frames between sessions and
//! the service of the fixture.
#![cfg(feature = "fixture")]

use gemdota_coordinator::{
    Answer, Command, Connector, Coordinator, Event, Fault, FaultKind, LobbyEnd, LobbyId, LobbyRow,
    LobbyTerms, LobbyView, Mode, PlayerId, RequestId, SeatKey, Secret,
};
use gemdota_radovid::{
    RadovidConnector,
    fixture::{AccountKind, ConnId, ServerAction, TestCoordinator},
};
use radovid_proto::{AccountGameLimit, Audience, MAX_LOBBY_MEMBERS, RulesetId, RulesetInfo};
use std::time::Duration;

const FINGERPRINT: u64 = 0x1122_3344_5566_7788;
const COUNTDOWN: Duration = Duration::from_secs(5);

struct Player {
    login: &'static str,
    conn: ConnId,
    session: Box<dyn Coordinator>,
    /// What was told since the last look, but for answers.
    news: Vec<Event>,
    answers: Vec<(RequestId, Result<Answer, Fault>)>,
    token: Option<Secret>,
}

struct Table {
    server: TestCoordinator,
    players: Vec<Player>,
    requests: u32,
}

impl Table {
    /// A service with these players logged in.
    fn of(logins: &[&'static str]) -> Self {
        Self::at(TestCoordinator::new(FINGERPRINT), logins)
    }

    fn at(server: TestCoordinator, logins: &[&'static str]) -> Self {
        let mut table = Self {
            server,
            players: Vec::new(),
            requests: 0,
        };
        for login in logins {
            let kind = AccountKind::Human;
            table.server.seed_account(login, login, "password123", kind);
            table.connect(login);
            let who = table.players.len() - 1;
            let login = Command::LogIn {
                login: (*login).to_owned(),
                password: Secret::new("password123".into()),
            };
            assert_eq!(table.ask(who, login), Ok(Answer::Done));
            table.players[who].news.clear();
        }
        table
    }

    fn connect(&mut self, login: &'static str) {
        let connector = RadovidConnector::new(FINGERPRINT);
        let opened = connector.open("ws://127.0.0.1:4460", login);
        self.players.push(Player {
            login,
            conn: self.server.connect(),
            session: opened.expect("a session").session,
            news: Vec::new(),
            answers: Vec::new(),
            token: None,
        });
        self.settle(Vec::new());
    }

    /// Carries frames both ways until nobody has any more to say.
    fn settle(&mut self, mut actions: Vec<(ConnId, ServerAction)>) {
        loop {
            for player in &mut self.players {
                while let Some(frame) = player.session.next_outgoing() {
                    actions.extend(self.server.handle_frame(player.conn, &frame));
                }
            }
            if actions.is_empty() {
                break;
            }
            for (conn, action) in std::mem::take(&mut actions) {
                let player = self.players.iter_mut().find(|player| player.conn == conn);
                if let (Some(player), ServerAction::Send(frame)) = (player, action) {
                    player.session.receive(&frame).expect("a sound frame");
                }
            }
        }
        for player in &mut self.players {
            while let Some(event) = player.session.next_event() {
                match event {
                    Event::Answered { request, result } => player.answers.push((request, result)),
                    Event::LoggedIn { session, .. } => player.token = Some(session),
                    event => player.news.push(event),
                }
            }
        }
    }

    fn ask(&mut self, who: usize, command: Command) -> Result<Answer, Fault> {
        self.requests += 1;
        let request = RequestId(self.requests);
        let session = &mut self.players[who].session;
        session.submit(request, command).expect("submitted");
        self.settle(Vec::new());
        let mut answers = std::mem::take(&mut self.players[who].answers);
        assert_eq!(answers.len(), 1, "one answer to one request");
        let (answered, result) = answers.remove(0);
        assert_eq!(answered, request);
        result
    }

    fn does(&mut self, who: usize, command: Command) {
        assert_eq!(self.ask(who, command), Ok(Answer::Done));
    }

    fn refuses(&mut self, who: usize, command: Command) -> FaultKind {
        self.ask(who, command).expect_err("refused").kind
    }

    fn lobbies(&mut self, who: usize, search: &str) -> Vec<LobbyRow> {
        let search = search.to_owned();
        match self.ask(who, Command::Lobbies { search }) {
            Ok(Answer::Lobbies(rows)) => rows,
            other => panic!("no list of lobbies: {other:?}"),
        }
    }

    fn wait(&mut self, time: Duration) {
        let actions = self.server.advance(time.as_millis() as u64);
        self.settle(actions);
    }

    /// Breaks the connection of a player, who comes back with the session that they had.
    fn reconnect(&mut self, who: usize) {
        let gone = self.players.remove(who);
        let actions = self.server.disconnect(gone.conn);
        self.settle(actions);
        self.connect(gone.login);
        let back = self.players.pop().expect("who came back");
        self.players.insert(who, back);
        self.does(who, Command::Resume(gone.token.expect("a session")));
    }

    fn news(&mut self, who: usize) -> Vec<Event> {
        std::mem::take(&mut self.players[who].news)
    }

    /// The lobby as a player was told of it last.
    fn room(&mut self, who: usize) -> Option<LobbyView> {
        let last = self.news(who).into_iter().rev();
        let mut last = last.filter_map(|event| match event {
            Event::Lobby(view) => Some(Some(view)),
            Event::LobbyLeft(..) => Some(None),
            _ => None,
        });
        last.next().flatten()
    }

    fn player(&self, who: usize) -> PlayerId {
        let id = self.server.account_id_by_login(self.players[who].login);
        PlayerId(id.expect("an account").0)
    }
}

fn terms(name: &str) -> LobbyTerms {
    LobbyTerms {
        name: name.into(),
        mode: Mode::AllPick,
        password: None,
        has_bots: true,
        has_cheats: false,
    }
}

fn join(lobby: LobbyId, password: Option<&str>) -> Command {
    Command::JoinLobby {
        lobby,
        password: password.map(|word| Secret::new(word.into())),
    }
}

/// Who sits where, and whether they are ready.
fn seats(room: &LobbyView) -> Vec<(&str, Option<u8>, bool)> {
    let members = room.members.iter();
    members
        .map(|one| (one.nickname.as_str(), one.slot, one.is_ready))
        .collect()
}

/// The last news of a player: their lobby became a match, in which they have a seat of their own.
fn assert_started(news: &[Event], lobby: LobbyId, key: SeatKey) {
    let [.., left, awaited, Event::Assigned(assigned)] = news else {
        panic!("no match: {news:?}");
    };
    assert_eq!(*left, Event::LobbyLeft(lobby, LobbyEnd::Started));
    assert_eq!(*awaited, Event::AwaitingServer { ahead: 0 });
    assert_eq!(assigned.key, Some(key));
}

#[test]
fn a_locked_lobby_goes_from_its_creation_to_the_match() {
    let mut table = Table::of(&["host", "guest"]);
    let made = LobbyTerms {
        password: Some(Secret::new("sesame".into())),
        has_cheats: true,
        ..terms("Friday Mid")
    };
    table.does(0, Command::CreateLobby(made));
    let room = table.room(0).expect("the own lobby");
    assert_eq!(room.owner, table.player(0));
    assert_eq!(room.teams, [5, 5]);
    assert_eq!(room.min_players, 2);
    assert!(room.is_locked && room.terms.has_cheats && room.has_cheat_option);
    assert_eq!(room.terms.password, None);

    let rows = table.lobbies(1, "");
    assert_eq!(
        rows,
        [LobbyRow {
            lobby: room.lobby,
            name: "Friday Mid".into(),
            owner: "host".into(),
            mode: Mode::AllPick,
            members: 1,
            seats: 10,
            is_locked: true,
        }]
    );
    assert_eq!(table.lobbies(1, "friday"), rows);
    assert_eq!(table.lobbies(1, "saturday"), []);

    let wrong = join(room.lobby, Some("simsim"));
    assert_eq!(table.refuses(1, wrong), FaultKind::BadLobbyPassword);
    let none = join(room.lobby, None);
    assert_eq!(table.refuses(1, none), FaultKind::BadLobbyPassword);
    table.does(1, join(room.lobby, Some("sesame")));
    let room = table.room(1).expect("the lobby that was joined");
    assert_eq!(
        seats(&room),
        [("host", Some(0), false), ("guest", Some(5), false)]
    );
    table.does(1, Command::TakeSlot(Some(7)));
    table.does(1, Command::SetReady(true));
    let room = table.room(0).expect("the host is told");
    assert_eq!(
        seats(&room),
        [("host", Some(0), false), ("guest", Some(7), true)]
    );

    // The host starts the countdown, ends it, and starts it again.
    table.does(0, Command::SetReady(true));
    assert_eq!(table.room(1).expect("a lobby").starts_in, Some(COUNTDOWN));
    table.does(0, Command::SetReady(false));
    assert_eq!(table.room(1).expect("a lobby").starts_in, None);
    table.does(0, Command::SetReady(true));
    table.wait(COUNTDOWN - Duration::from_millis(1));
    assert!(table.room(1).is_some(), "the countdown still runs");
    table.wait(Duration::from_millis(1));
    for (who, key) in [(0, [1; 32]), (1, [2; 32])] {
        assert_started(&table.news(who), room.lobby, SeatKey(key));
    }
    assert_eq!(table.lobbies(1, ""), []);
}

#[test]
fn every_refusal_tells_what_is_wrong() {
    let mut table = Table::of(&["host", "guest", "third"]);
    for (name, password, kind) in [
        ("", None, FaultKind::BadLobbyName),
        ("two  spaces", None, FaultKind::BadLobbyName),
        ("fine", Some("x".repeat(33)), FaultKind::BadLobbyPassword),
    ] {
        let made = LobbyTerms {
            password: password.map(Secret::new),
            ..terms(name)
        };
        assert_eq!(table.refuses(0, Command::CreateLobby(made)), kind);
    }
    let too_long = "x".repeat(33);
    let search = Command::Lobbies { search: too_long };
    assert_eq!(table.refuses(0, search), FaultKind::BadLobbyName);
    // Whoever is in no lobby can do nothing in one.
    for command in [
        Command::TakeSlot(Some(1)),
        Command::SetReady(true),
        Command::SetCheats(true),
        Command::ChangeLobby(terms("none")),
        Command::LeaveLobby,
    ] {
        assert_eq!(table.refuses(1, command), FaultKind::NoSuchLobby);
    }
    let unknown = join(LobbyId(99), None);
    assert_eq!(table.refuses(1, unknown), FaultKind::NoSuchLobby);
    let not_a_number = join(LobbyId(u64::MAX), None);
    assert_eq!(table.refuses(1, not_a_number), FaultKind::NoSuchLobby);

    table.does(0, Command::CreateLobby(terms("Taken")));
    let lobby = table.room(0).expect("the lobby").lobby;
    // Not even a lobby that asks for none is sent a password that no lobby can have.
    for password in ["", &"x".repeat(33), &"x".repeat(1025), "line\nbreak"] {
        let impossible = join(lobby, Some(password));
        assert_eq!(table.refuses(1, impossible), FaultKind::BadLobbyPassword);
    }
    let again = Command::CreateLobby(terms("TAKEN"));
    assert_eq!(table.refuses(1, again), FaultKind::LobbyNameTaken);
    let start = || Command::SetReady(true);
    assert_eq!(table.refuses(0, start()), FaultKind::TooFewPlayers);
    table.does(1, join(lobby, None));
    assert_eq!(table.refuses(0, start()), FaultKind::NotAllReady);
    let host = table.player(0);
    for command in [
        Command::Kick(host),
        Command::SetCheats(true),
        Command::ChangeLobby(terms("Taken")),
    ] {
        assert_eq!(table.refuses(1, command), FaultKind::NotLobbyOwner);
    }
    let seat_of_host = Command::TakeSlot(Some(0));
    assert_eq!(table.refuses(1, seat_of_host), FaultKind::SeatTaken);
    let no_seat = Command::TakeSlot(Some(10));
    assert_eq!(table.refuses(1, no_seat), FaultKind::NotOffered);
    table.does(1, Command::SetReady(true));
    table.does(0, start());
    assert_eq!(
        table.refuses(1, Command::TakeSlot(None)),
        FaultKind::LobbyStarting
    );
    let late = join(lobby, None);
    assert_eq!(table.refuses(2, late), FaultKind::LobbyStarting);
}

#[test]
fn a_lobby_without_a_free_seat_is_full_and_not_listed() {
    let mut table = Table::of(&["host", "guest", "third"]);
    table.server.set_lobby_teams(vec![1, 1]);
    table.does(0, Command::CreateLobby(terms("Duel")));
    let lobby = table.room(0).expect("the lobby").lobby;
    table.does(1, join(lobby, None));
    assert_eq!(table.lobbies(2, ""), []);
    assert_eq!(table.refuses(2, join(lobby, None)), FaultKind::LobbyFull);
    // Who gets up makes room, and is still there.
    table.does(1, Command::TakeSlot(None));
    table.does(2, join(lobby, None));
    let room = table.room(2).expect("the lobby");
    assert_eq!(room.teams, [1, 1]);
    assert_eq!(
        seats(&room),
        [
            ("host", Some(0), false),
            ("guest", None, false),
            ("third", Some(1), false)
        ]
    );
}

#[test]
fn a_lobby_with_as_many_players_as_it_can_have_is_not_listed_though_seats_are_free() {
    const GUESTS: [&str; 33] = [
        "g_01", "g_02", "g_03", "g_04", "g_05", "g_06", "g_07", "g_08", "g_09", "g_10", "g_11",
        "g_12", "g_13", "g_14", "g_15", "g_16", "g_17", "g_18", "g_19", "g_20", "g_21", "g_22",
        "g_23", "g_24", "g_25", "g_26", "g_27", "g_28", "g_29", "g_30", "g_31", "g_32", "g_33",
    ];
    let mut table = Table::of(&GUESTS);
    table.does(0, Command::CreateLobby(terms("Crowd")));
    let lobby = table.room(0).expect("the lobby").lobby;
    let last = GUESTS.len() - 1;
    for guest in 1..last {
        assert_eq!(table.lobbies(last, "").len(), 1);
        table.does(guest, join(lobby, None));
        table.does(guest, Command::TakeSlot(None));
    }
    let room = table.room(0).expect("the lobby");
    assert_eq!(room.members.len(), MAX_LOBBY_MEMBERS);
    assert_eq!(table.lobbies(last, ""), []);
    let refused = table.refuses(last, join(lobby, None));
    assert_eq!(refused, FaultKind::LobbyFull);
}

#[test]
fn terms_change_together_and_cheats_follow_them() {
    let mut table = Table::of(&["host", "guest"]);
    let locked = LobbyTerms {
        password: Some(Secret::new("sesame".into())),
        ..terms("Terms")
    };
    table.does(0, Command::CreateLobby(locked));
    let lobby = table.room(0).expect("the lobby").lobby;
    table.does(1, join(lobby, Some("sesame")));
    table.does(1, Command::SetReady(true));
    let changed = LobbyTerms {
        mode: Mode::SoloMid,
        has_bots: false,
        has_cheats: true,
        ..terms("Another name")
    };
    table.does(0, Command::ChangeLobby(changed));
    let room = table.room(1).expect("the guest is told");
    assert_eq!(room.terms.name, "Terms", "the name stays");
    assert_eq!(room.terms.mode, Mode::SoloMid);
    assert!(room.terms.has_cheats && !room.terms.has_bots && !room.is_locked);
    assert!(room.members.iter().all(|one| !one.is_ready));
    table.does(0, Command::ChangeLobby(terms("Terms")));
    assert!(!table.room(1).expect("a lobby").terms.has_cheats);
    table.does(0, Command::SetCheats(true));
    assert!(table.room(1).expect("a lobby").terms.has_cheats);
}

#[test]
fn a_lobby_whose_rules_have_no_cheats_opens_without_them_and_says_so() {
    let mut table = Table::of(&["host"]);
    table.server.set_lobby_cheats(false);
    let made = LobbyTerms {
        has_cheats: true,
        ..terms("Fair")
    };
    assert_eq!(
        table.refuses(0, Command::CreateLobby(made)),
        FaultKind::NoCheats
    );
    let room = table.room(0).expect("the lobby is there");
    assert!(!room.terms.has_cheats && !room.has_cheat_option);
    table.does(0, Command::SetCheats(false));
}

#[test]
fn new_terms_hold_though_their_cheats_are_refused() {
    let mut table = Table::of(&["host", "guest"]);
    let locked = |word: &str| LobbyTerms {
        password: Some(Secret::new(word.into())),
        has_cheats: true,
        ..terms("Partly")
    };
    table.does(0, Command::CreateLobby(locked("alpha")));
    table.server.set_lobby_cheats(false);
    let changed = LobbyTerms {
        mode: Mode::SoloMid,
        ..locked("beta")
    };
    let refused = table.refuses(0, Command::ChangeLobby(changed));
    assert_eq!(refused, FaultKind::NoCheats);
    let room = table.room(0).expect("the lobby");
    assert_eq!(room.terms.mode, Mode::SoloMid);
    assert!(!room.terms.has_cheats && !room.has_cheat_option);
    let old = join(room.lobby, Some("alpha"));
    assert_eq!(table.refuses(1, old), FaultKind::BadLobbyPassword);
    table.does(1, join(room.lobby, Some("beta")));
}

/// A ruleset as the service announces it, with the teams of its games.
fn ruleset(id: &str, teams: &[u8], is_rated: bool) -> RulesetInfo {
    RulesetInfo {
        id: RulesetId(id.into()),
        name: id.into(),
        game: "dotaoss".into(),
        game_fingerprint: FINGERPRINT,
        teams: teams.to_vec(),
        rated: is_rated,
        info: Vec::new(),
        audience: Audience::Everyone,
        lobby_min_players: 1,
        lobby_default: false,
        games_per_account: AccountGameLimit::Limited(1),
        rating_ruleset: None,
        rating_window: None,
    }
}

fn table_with(rulesets: Vec<RulesetInfo>) -> Table {
    let mut server = TestCoordinator::new(FINGERPRINT);
    server.set_rulesets(rulesets);
    Table::at(server, &["host", "guest"])
}

/// The rulesets of a lobby that opens in one mode and changes to the other.
fn rulesets_of_lobby(table: &mut Table, modes: [Mode; 2]) -> [String; 2] {
    let [first, second] = modes.map(|mode| LobbyTerms {
        mode,
        ..terms("Friday")
    });
    let of_lobby = |table: &Table| {
        let ruleset = table.server.lobby_ruleset("Friday");
        ruleset.expect("a lobby of that name").0.clone()
    };
    table.does(0, Command::CreateLobby(first));
    let opened = of_lobby(table);
    table.does(0, Command::ChangeLobby(second));
    [opened, of_lobby(table)]
}

#[test]
fn a_solo_mid_lobby_is_no_hero_demo_and_all_pick_takes_the_default_of_the_service() {
    let full = RulesetInfo {
        lobby_default: true,
        ..ruleset("full", &[5, 5], true)
    };
    let demo = RulesetInfo {
        info: vec![1],
        audience: Audience::HumansOnly,
        ..ruleset("demo", &[1, 1], false)
    };
    let mut table = table_with(vec![
        full,
        ruleset("solo_mid", &[1, 1], true),
        demo,
        ruleset("full_unranked", &[5, 5], false),
        ruleset("solo_mid_unranked", &[1, 1], false),
    ]);
    let rulesets = rulesets_of_lobby(&mut table, [Mode::SoloMid, Mode::AllPick]);
    assert_eq!(rulesets, ["solo_mid_unranked", "full"]);
}

#[test]
fn a_service_with_only_rated_rulesets_plays_its_lobbies() {
    let mut table = table_with(vec![
        ruleset("full", &[5, 5], true),
        ruleset("solo_mid", &[1, 1], true),
    ]);
    let rulesets = rulesets_of_lobby(&mut table, [Mode::AllPick, Mode::SoloMid]);
    assert_eq!(rulesets, ["full", "solo_mid"]);
    let room = table.room(0).expect("the own lobby");
    assert_eq!(room.terms.mode, Mode::SoloMid);
    let listed = table.lobbies(1, "");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].mode, Mode::SoloMid);
    table.does(1, join(room.lobby, None));
    table.does(1, Command::SetReady(true));
    table.does(0, Command::SetReady(true));
    table.wait(COUNTDOWN);
    assert_started(&table.news(0), room.lobby, SeatKey([1; 32]));
}

#[test]
fn whoever_is_removed_or_loses_the_host_is_told_why() {
    let mut table = Table::of(&["host", "guest", "third"]);
    table.does(0, Command::CreateLobby(terms("Short")));
    let lobby = table.room(0).expect("the lobby").lobby;
    table.does(1, join(lobby, None));
    table.does(2, join(lobby, None));
    let guest = table.player(1);
    drop(table.news(1));
    table.does(0, Command::Kick(guest));
    assert_eq!(table.news(1), [Event::LobbyLeft(lobby, LobbyEnd::Kicked)]);
    // Who has gone already is as good as removed.
    table.does(0, Command::Kick(guest));
    table.does(2, Command::LeaveLobby);
    assert_eq!(
        table.news(2).last(),
        Some(&Event::LobbyLeft(lobby, LobbyEnd::Left))
    );
    table.does(1, join(lobby, None));
    drop(table.news(1));
    drop(table.news(0));
    table.does(0, Command::LeaveLobby);
    assert_eq!(table.news(1), [Event::LobbyLeft(lobby, LobbyEnd::Closed)]);
    let left = [Event::LobbyLeft(lobby, LobbyEnd::Left)];
    assert_eq!(table.news(0), left, "and it is told once");
    assert_eq!(table.lobbies(1, ""), []);
}

#[test]
fn a_lobby_is_there_again_after_a_reconnect_if_the_player_is_still_in_it() {
    let mut table = Table::of(&["host", "guest"]);
    let locked = LobbyTerms {
        password: Some(Secret::new("sesame".into())),
        ..terms("Lasting")
    };
    table.does(0, Command::CreateLobby(locked));
    let lobby = table.room(0).expect("the lobby").lobby;
    table.does(1, join(lobby, Some("sesame")));
    table.does(1, Command::TakeSlot(Some(3)));

    let elsewhere = table.server.connect_elsewhere("guest");
    table.reconnect(1);
    let room = table.room(1).expect("nobody has to ask for it");
    assert_eq!(room.lobby, lobby);
    assert_eq!(
        seats(&room),
        [("host", Some(0), false), ("guest", Some(3), false)]
    );
    table.does(1, Command::SetReady(true));

    // Without another connection the place is lost with the last one.
    let actions = table.server.disconnect(elsewhere.expect("another device"));
    table.settle(actions);
    drop(table.room(0));
    table.reconnect(1);
    assert_eq!(table.room(1), None);
    let room = table.room(0).expect("the host is told");
    assert_eq!(seats(&room), [("host", Some(0), false)]);
}

#[test]
fn news_of_another_lobby_of_the_account_does_not_replace_the_own_one() {
    let mut table = Table::of(&["host", "guest", "guest"]);
    table.does(0, Command::CreateLobby(terms("First")));
    let first = table.room(0).expect("the lobby").lobby;
    table.does(1, join(first, None));
    // The same account sits in a second lobby from its other connection.
    table.does(2, Command::CreateLobby(terms("Second")));
    let second = table.room(2).expect("the lobby").lobby;
    drop(table.news(1));
    table.does(2, Command::SetCheats(true));
    assert_eq!(table.room(1), None, "nothing of the second one");
    table.does(0, Command::SetCheats(true));
    assert_eq!(table.room(1).expect("the first one").lobby, first);
    assert_ne!(first, second);
}
