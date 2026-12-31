//! The lobbies of a service from the list to the match, with a scripted service behind the menu.
use super::menu_coordinator::{
    click_panel_path, connect_addresses, deliver_msg, dial_links, dual_endpoint_assignment,
    league_client, midnight_me, panel_phys_rect, panel_text, panel_visible, pointer_event,
    send_key, step_frame, tick, type_at, type_letters,
};
use gemdota_client::{Client as PresentationClient, MenuCapabilities};
use gemdota_coordinator::{
    Answer, Command as CoordinatorCommand, Event, Fault, FaultKind, LinkEnd, LinkId, LobbyEnd,
    LobbyId, LobbyMember, LobbyRow, LobbyTerms, LobbyView, Mode, PlayerId, RequestId, Secret,
    fixture::{RecordedCommand, ScriptHandle},
};
use gemdota_engine::api::{Clock, Gesture, Phase};
use gemdota_testkit::{Expected, Manual, expect};
use std::time::Duration;

const FRIDAY: LobbyId = LobbyId(31);

fn listed_lobby(lobby: LobbyId, name: &str, mode: Mode, is_locked: bool) -> LobbyRow {
    LobbyRow {
        lobby,
        name: name.into(),
        owner: "Aurora".into(),
        mode,
        members: 3,
        seats: 10,
        is_locked,
    }
}

fn lobby_member(id: u64, nickname: &str, slot: Option<u8>, is_ready: bool) -> LobbyMember {
    LobbyMember {
        player: PlayerId(id),
        nickname: nickname.into(),
        is_bot: false,
        slot,
        is_ready,
    }
}

/// A lobby of the player, whose number is 1, or of player 7.
fn lobby_of(owner: u64, members: Vec<LobbyMember>) -> LobbyView {
    LobbyView {
        lobby: FRIDAY,
        owner: PlayerId(owner),
        terms: LobbyTerms {
            name: "Friday".into(),
            mode: Mode::AllPick,
            password: None,
            has_bots: true,
            has_cheats: false,
        },
        is_locked: false,
        has_cheat_option: true,
        teams: vec![5, 5],
        min_players: 2,
        members,
        starts_in: None,
    }
}

/// A client that is logged in on a scripted service, with its hands on the menu.
struct Visitor {
    client: PresentationClient,
    clock: Clock<Manual>,
    service: ScriptHandle,
    link: LinkId,
}

impl Visitor {
    /// On the page of the lobbies, which the service has told of.
    fn at_lobbies(doc: u32, caps: MenuCapabilities, rows: Vec<LobbyRow>) -> Self {
        let (client, clock, service, link) = league_client(doc, caps);
        let mut visitor = Self {
            client,
            clock,
            service,
            link,
        };
        visitor.click(&["TopBarCollection"], 40);
        visitor.answer_list(rows);
        visitor
    }

    fn click(&mut self, path: &[&str], frames: usize) {
        click_panel_path(&mut self.client, &mut self.clock, path, frames);
    }

    fn type_at(&mut self, path: &[&str], text: &str) {
        type_at(&mut self.client, &mut self.clock, path, text);
    }

    /// Types without a click on any field before.
    fn type_on(&mut self, text: &str) {
        type_letters(&mut self.client, &mut self.clock, text);
        self.wait(16);
    }

    fn press(&mut self, code: &str) {
        for down in [true, false] {
            send_key(&mut self.client, &mut self.clock, code, down);
        }
    }

    fn wait(&mut self, millis: u64) {
        step_frame(&mut self.client, &mut self.clock, millis * 1_000_000);
    }

    fn tell(&mut self, event: Event) {
        self.service.push_event(event);
        deliver_msg(&mut self.client, &mut self.clock, self.link, b"news");
        for _ in 0..30 {
            self.wait(16);
        }
    }

    /// What the service was asked about lobbies since the last look.
    fn asked(&self) -> Vec<RecordedCommand> {
        let asked = self.service.take_recorded().into_iter();
        let is_of_others = |command: &CoordinatorCommand| {
            matches!(
                command,
                CoordinatorCommand::Player(_) | CoordinatorCommand::Avatars(_)
            )
        };
        asked.filter(|one| !is_of_others(&one.command)).collect()
    }

    /// The one thing that the service was asked for.
    fn only_asked(&self) -> (RequestId, CoordinatorCommand) {
        match <[RecordedCommand; 1]>::try_from(self.asked()) {
            Ok([one]) => (one.request, one.command),
            Err(asked) => panic!("not one question: {asked:?}"),
        }
    }

    fn answer(&mut self, result: Result<Answer, FaultKind>) -> CoordinatorCommand {
        let (request, command) = self.only_asked();
        let result = result.map_err(Fault::from);
        self.tell(Event::Answered { request, result });
        command
    }

    /// The service does what it was asked, and tells how the lobby is now. A lobby that the player
    /// goes into is told of with the answer, and any other news follow it.
    fn agree(&mut self, room: LobbyView) -> CoordinatorCommand {
        let (request, command) = self.only_asked();
        let result = Ok(Answer::Done);
        let answer = Event::Answered { request, result };
        let news = Event::Lobby(room);
        let is_entry = matches!(
            command,
            CoordinatorCommand::CreateLobby(_) | CoordinatorCommand::JoinLobby { .. }
        );
        let [first, second] = if is_entry {
            [news, answer]
        } else {
            [answer, news]
        };
        self.service.push_event(first);
        self.tell(second);
        command
    }

    fn answer_list(&mut self, rows: Vec<LobbyRow>) -> CoordinatorCommand {
        self.answer(Ok(Answer::Lobbies(rows)))
    }

    fn lose_connection(&mut self) {
        let at = tick(&mut self.clock, 1_000_000);
        self.client
            .on_coordinator_closed(at, self.link, LinkEnd::Closed)
            .expect("the connection breaks");
        self.wait(16);
    }

    fn says(&self, path: &[&str]) -> String {
        panel_text(&self.client, path).join(" ")
    }

    fn sees(&self, path: &[&str]) -> bool {
        panel_visible(&self.client, path)
    }

    fn is_on(&self, path: &[&str]) -> bool {
        let ui = self.client.active_ui().expect("active ui");
        let found = path
            .iter()
            .try_fold(ui.root(), |node, name| ui.resolve(node, name));
        let panel = ui.panel(found.expect("a panel")).expect("its row");
        !panel.state.disabled
    }

    fn notice(&self) -> Option<&str> {
        self.client.menu_status_message()
    }

    /// The names in the list, from its top.
    fn listed(&self) -> Vec<String> {
        let rows = (0..16).map(|n| format!("LobbyRow{n}"));
        let shown = rows.filter(|row| self.sees(&[row]));
        shown.map(|row| self.says(&[&row])).collect()
    }

    /// What stands in the seats that somebody has.
    fn seated(&self) -> Vec<(usize, String)> {
        let rows = (0..10).map(|n| (n, self.says(&["Lobby", &format!("LobbySlot{n}")])));
        rows.filter(|(_, says)| !says.is_empty() && !says.eq_ignore_ascii_case("join"))
            .collect()
    }
}

fn search_for(search: &str) -> CoordinatorCommand {
    CoordinatorCommand::Lobbies {
        search: search.into(),
    }
}

fn join_lobby(lobby: LobbyId, password: Option<&str>) -> CoordinatorCommand {
    CoordinatorCommand::JoinLobby {
        lobby,
        password: password.map(|word| Secret::new(word.into())),
    }
}

/// The words of a row in the list, whose map and host are always the same here.
fn row_words(mode: &str, name: &str) -> String {
    format!("{mode} {name} 3 / 10 Dota Aurora")
}

/// An open lobby and a locked one of another mode.
fn two_lobbies() -> Vec<LobbyRow> {
    vec![
        listed_lobby(FRIDAY, "Friday", Mode::AllPick, false),
        listed_lobby(LobbyId(32), "Duel", Mode::SoloMid, true),
    ]
}

#[test]
fn the_lobbies_of_a_service_are_listed_with_their_hosts_and_locks() {
    let visitor = Visitor::at_lobbies(8200, MenuCapabilities::default(), two_lobbies());
    let locks = ["LobbyRow0", "LobbyRow1"].map(|row| {
        let ui = visitor.client.active_ui().expect("active ui");
        let row = ui.resolve(ui.root(), row).expect("a row");
        let classes = &ui.panel(row).expect("its panel").classes;
        classes.iter().any(|class| class == "LobbyPassworded")
    });
    expect(
        (visitor.listed(), visitor.says(&["RegionTitle"]), locks),
        Expected::contract(
            "each tells its mode, its name, its players and its host, and only one has a lock",
            (
                vec![
                    row_words("All Pick", "Friday"),
                    row_words("Solo Mid", "Duel"),
                ],
                "HOST".to_owned(),
                [false, true],
            ),
        ),
    );
}

#[test]
fn an_answer_to_an_older_search_for_lobbies_changes_nothing() {
    let rows = two_lobbies();
    let mut visitor = Visitor::at_lobbies(8205, MenuCapabilities::default(), rows.clone());
    visitor.click(&["LobbyListRefreshButton"], 1);
    let (old, _) = visitor.only_asked();
    visitor.type_at(&["LobbySearchTextEntry"], "du");
    let while_typing = visitor.asked().len();
    visitor.wait(200);
    let (new, command) = visitor.only_asked();
    for (request, rows) in [(new, &rows[1..]), (old, &rows[..1])] {
        let result = Ok(Answer::Lobbies(rows.to_vec()));
        visitor.tell(Event::Answered { request, result });
    }
    expect(
        (while_typing, command, visitor.listed()),
        Expected::contract(
            "the service is asked after a pause, and its last word on that stays",
            (0, search_for("du"), vec![row_words("Solo Mid", "Duel")]),
        ),
    );
}

#[test]
fn enter_searches_for_lobbies_at_once_and_an_empty_list_says_why() {
    let mut visitor = Visitor::at_lobbies(8210, MenuCapabilities::default(), Vec::new());
    let nobody_plays = visitor.says(&["LobbyListNotice"]);
    visitor.type_at(&["LobbySearchTextEntry"], "du");
    visitor.press("Enter");
    let asked = visitor.answer_list(Vec::new());
    expect(
        (
            nobody_plays,
            asked,
            visitor.listed(),
            visitor.says(&["LobbyListNotice"]),
        ),
        Expected::contract(
            "there is a word for no lobbies and one for none that match",
            (
                "No Lobbies Found".to_owned(),
                search_for("du"),
                Vec::new(),
                "No Lobbies that match your search".to_owned(),
            ),
        ),
    );
}

#[test]
fn the_list_of_modes_hides_other_lobbies_without_another_question() {
    let mut visitor = Visitor::at_lobbies(8215, MenuCapabilities::default(), two_lobbies());
    let mut listed = Vec::new();
    for mode in ["BrowserMode1", "AllGameModes"] {
        visitor.click(&["LobbyBrowser", "GameModeDropdown"], 20);
        visitor.click(&[mode], 20);
        listed.push(visitor.listed());
    }
    let (all_pick, solo_mid) = (
        row_words("All Pick", "Friday"),
        row_words("Solo Mid", "Duel"),
    );
    expect(
        (listed, visitor.asked().len()),
        Expected::contract(
            "one mode shows its own, and every mode all of them",
            (vec![vec![solo_mid.clone()], vec![all_pick, solo_mid]], 0),
        ),
    );
}

/// The dialog that asks for the password of the only lobby in the list is open.
fn at_locked_lobby(doc: u32) -> Visitor {
    let rows = vec![listed_lobby(FRIDAY, "Friday", Mode::AllPick, true)];
    let mut visitor = Visitor::at_lobbies(doc, MenuCapabilities::default(), rows);
    let before = visitor.is_on(&["LobbyBrowser", "ConnectButton"]);
    visitor.click(&["LobbyRow0"], 2);
    visitor.click(&["LobbyBrowser", "ConnectButton"], 20);
    expect(
        (
            before,
            visitor.sees(&["LobbyPassword"]),
            visitor.is_on(&["LobbyPassword", "OKButton"]),
            visitor.asked().len(),
        ),
        Expected::contract(
            "one that is chosen can be joined, and the locked one asks for its password first",
            (false, true, false, 0),
        ),
    );
    visitor
}

#[test]
fn a_wrong_password_of_a_lobby_can_be_typed_again() {
    let mut visitor = at_locked_lobby(8220);
    visitor.type_at(&["LobbyPassword", "PasswordTextEntry"], "simsim");
    let typed = visitor.says(&["LobbyPassword", "PasswordTextEntry"]);
    visitor.click(&["LobbyPassword", "OKButton"], 2);
    let is_waiting = !visitor.is_on(&["LobbyPassword", "OKButton"]);
    let asked = visitor.answer(Err(FaultKind::BadLobbyPassword));
    // The list is as old as the refusal, so it is asked for again behind the dialog.
    let refreshed = visitor.answer_list(two_lobbies());
    expect(
        (typed, is_waiting, asked, refreshed),
        Expected::contract(
            "the letters are hidden, and are sent once",
            (
                "\u{25cf}".repeat(6),
                true,
                join_lobby(FRIDAY, Some("simsim")),
                search_for(""),
            ),
        ),
    );
    expect(
        (
            visitor.sees(&["LobbyPassword"]),
            visitor.says(&["LobbyPasswordStatus"]),
            visitor.says(&["LobbyPassword", "PasswordTextEntry"]),
        ),
        Expected::contract(
            "the dialog says what was wrong and waits for another word",
            (true, "Wrong lobby password.".to_owned(), String::new()),
        ),
    );
}

#[test]
fn the_password_of_a_lobby_is_typed_and_corrected_without_a_click() {
    let mut visitor = at_locked_lobby(8340);
    visitor.press("Enter");
    visitor.wait(16);
    let of_nothing = visitor.asked().len();
    visitor.type_on("simsim");
    visitor.press("Enter");
    let wrong = visitor.answer(Err(FaultKind::BadLobbyPassword));
    visitor.answer_list(two_lobbies());
    visitor.type_on("sesame");
    visitor.press("Enter");
    let right = visitor.only_asked().1;
    let join = |word| join_lobby(FRIDAY, Some(word));
    expect(
        (of_nothing, wrong, right),
        Expected::contract(
            "the field has the focus when the dialog opens, and has it again after each Enter",
            (0, join("simsim"), join("sesame")),
        ),
    );
}

#[test]
fn a_click_on_ok_leaves_the_field_ready_for_another_password() {
    let mut visitor = at_locked_lobby(8345);
    visitor.type_on("simsim");
    visitor.click(&["LobbyPassword", "OKButton"], 2);
    visitor.answer(Err(FaultKind::BadLobbyPassword));
    visitor.answer_list(two_lobbies());
    visitor.type_on("sesame");
    visitor.press("Enter");
    expect(
        visitor.only_asked().1,
        Expected::contract(
            "the button does not keep the focus",
            join_lobby(FRIDAY, Some("sesame")),
        ),
    );
}

#[test]
fn a_press_on_a_lobby_chooses_no_other_one_that_slides_under_the_pointer() {
    let mut visitor = Visitor::at_lobbies(8350, MenuCapabilities::default(), two_lobbies());
    let mut can_join = Vec::new();
    for rows in [vec![two_lobbies().remove(1)], two_lobbies(), two_lobbies()] {
        visitor.click(&["LobbyListRefreshButton"], 1);
        let [x, y, width, height] = panel_phys_rect(&visitor.client, &["LobbyRow0"]);
        let pixel = [x + width / 2, y + height / 2];
        for gesture in [Gesture::Move, Gesture::Down] {
            pointer_event(&mut visitor.client, &mut visitor.clock, gesture, pixel);
        }
        visitor.answer_list(rows);
        pointer_event(&mut visitor.client, &mut visitor.clock, Gesture::Up, pixel);
        visitor.wait(16);
        can_join.push(visitor.is_on(&["LobbyBrowser", "ConnectButton"]));
    }
    expect(
        can_join,
        Expected::contract(
            "another lobby takes no click, and the same one takes it though the list is new",
            vec![false, false, true],
        ),
    );
}

#[test]
fn the_right_password_leads_into_the_room_of_a_locked_lobby() {
    let mut visitor = at_locked_lobby(8225);
    visitor.type_at(&["LobbyPassword", "PasswordTextEntry"], "sesame");
    visitor.press("Enter");
    let mut room = room_of_aurora(Some(5), false);
    room.is_locked = true;
    let asked = visitor.agree(room);
    expect(
        (
            asked,
            visitor.sees(&["LobbyPassword"]),
            visitor.sees(&["LobbyBrowser"]),
            visitor.says(&["Lobby", "LobbyTitle"]),
            visitor.seated(),
        ),
        Expected::contract(
            "the player is in it, and the dialog and the list are gone",
            (
                join_lobby(FRIDAY, Some("sesame")),
                false,
                false,
                "Friday".to_owned(),
                vec![(0, "Aurora HOST".to_owned()), (5, "Midnight".to_owned())],
            ),
        ),
    );
}

/// The lobby of player 7, with the player on a seat or beside them.
fn room_of_aurora(slot: Option<u8>, is_ready: bool) -> LobbyView {
    let members = vec![
        lobby_member(7, "Aurora", Some(0), false),
        lobby_member(1, "Midnight", slot, is_ready),
        lobby_member(9, "Comet", None, false),
    ];
    lobby_of(7, members)
}

/// A lobby is chosen that was open when the service told of it.
fn at_open_lobby(doc: u32, caps: MenuCapabilities) -> Visitor {
    let rows = vec![listed_lobby(FRIDAY, "Friday", Mode::AllPick, false)];
    let mut visitor = Visitor::at_lobbies(doc, caps, rows);
    visitor.click(&["LobbyRow0"], 2);
    visitor
}

fn in_open_lobby(doc: u32, caps: MenuCapabilities) -> Visitor {
    let mut visitor = at_open_lobby(doc, caps);
    visitor.click(&["LobbyBrowser", "ConnectButton"], 1);
    let asked = visitor.agree(room_of_aurora(Some(5), false));
    expect(
        asked,
        Expected::contract("an open one takes no password", join_lobby(FRIDAY, None)),
    );
    visitor
}

#[test]
fn a_lobby_that_got_a_password_since_it_was_listed_asks_for_it() {
    let mut visitor = at_open_lobby(8230, MenuCapabilities::default());
    visitor.click(&["LobbyBrowser", "ConnectButton"], 1);
    let asked = visitor.answer(Err(FaultKind::BadLobbyPassword));
    visitor.answer_list(two_lobbies());
    let dialog = (
        visitor.sees(&["LobbyPassword"]),
        visitor.says(&["LobbyPasswordStatus"]),
    );
    visitor.press("Escape");
    visitor.wait(500);
    expect(
        (asked, dialog, visitor.sees(&["LobbyPassword"])),
        Expected::contract(
            "nobody typed a wrong one, so nothing says that, and Escape closes the dialog",
            (join_lobby(FRIDAY, None), (true, String::new()), false),
        ),
    );
}

#[test]
fn a_lobby_that_is_gone_says_so_and_leaves_the_list() {
    let mut visitor = at_open_lobby(8235, MenuCapabilities::default());
    visitor.click(&["LobbyBrowser", "ConnectButton"], 1);
    visitor.answer(Err(FaultKind::NoSuchLobby));
    let notice = visitor.notice().map(str::to_owned);
    visitor.answer_list(Vec::new());
    expect(
        (notice, visitor.listed()),
        Expected::contract(
            "the player reads why, and sees the list as it is now",
            (Some("That lobby no longer exists.".to_owned()), Vec::new()),
        ),
    );
}

#[test]
fn a_silent_service_gives_the_button_to_join_back_after_ten_seconds() {
    let mut visitor = at_open_lobby(8240, MenuCapabilities::default());
    visitor.click(&["LobbyBrowser", "ConnectButton"], 1);
    let (request, _) = visitor.only_asked();
    let is_waiting = !visitor.is_on(&["LobbyBrowser", "ConnectButton"]);
    visitor.wait(10_000);
    visitor.wait(16);
    let given_up = visitor.notice().map(str::to_owned);
    let result = Err(FaultKind::LobbyFull.into());
    visitor.tell(Event::Answered { request, result });
    let words = Some("Could not reach the service.".to_owned());
    expect(
        (
            is_waiting,
            given_up,
            visitor.is_on(&["LobbyBrowser", "ConnectButton"]),
            visitor.notice().map(str::to_owned),
        ),
        Expected::contract(
            "the player can try again, and the answer that came too late is for nobody",
            (true, words.clone(), true, words),
        ),
    );
}

#[test]
fn a_guest_of_a_lobby_has_none_of_the_controls_of_its_host() {
    let visitor = in_open_lobby(8245, MenuCapabilities::default());
    let is_host = [
        "SettingsEditButton",
        "SwapTeamsButton",
        "DestroyLobbyButton",
    ]
    .map(|button| visitor.sees(&["Lobby", button]));
    let crosses = ["LobbySlot0", "LobbySlot5", "Unseated0"]
        .map(|row| visitor.sees(&["Lobby", row, "LobbyPlayerRemove"]));
    expect(
        (
            visitor.seated(),
            visitor.says(&["Lobby", "Unseated0", "LobbyPlayerName"]),
            is_host,
            crosses,
            visitor.says(&["LobbyPlayButton"]),
        ),
        Expected::contract(
            "a guest sees who is there, and can only get up and get ready",
            (
                vec![(0, "Aurora HOST".to_owned()), (5, "Midnight".to_owned())],
                "Comet".to_owned(),
                [false; 3],
                [false, true, false],
                "READY".to_owned(),
            ),
        ),
    );
}

#[test]
fn a_seat_in_a_lobby_is_taken_left_and_taken_again() {
    let mut visitor = in_open_lobby(8250, MenuCapabilities::default());
    let mut steps = Vec::new();
    for (row, panel, slot) in [
        ("LobbySlot7", "LobbySlotBackground", Some(7)),
        ("LobbySlot7", "LobbyPlayerRemove", None),
        ("LobbySlot1", "LobbySlotBackground", Some(1)),
    ] {
        visitor.click(&["Lobby", row, panel], 1);
        steps.push((
            visitor.agree(room_of_aurora(slot, false)),
            visitor.seated().into_iter().map(|(row, _)| row).collect(),
            visitor.says(&["LobbyPlayButton"]),
        ));
    }
    let step = |slot, rows: &[usize], button: &str| {
        let command = CoordinatorCommand::TakeSlot(slot);
        (command, rows.to_vec(), button.to_owned())
    };
    expect(
        steps,
        Expected::contract(
            "the player is where the service put them, and needs a seat to be ready",
            vec![
                step(Some(7), &[0, 7], "READY"),
                step(None, &[0], "TAKE A SEAT"),
                step(Some(1), &[0, 1], "READY"),
            ],
        ),
    );
}

#[test]
fn a_guest_of_a_lobby_gets_ready_and_takes_it_back() {
    let mut visitor = in_open_lobby(8255, MenuCapabilities::default());
    let mut steps = Vec::new();
    for is_ready in [true, false] {
        visitor.click(&["LobbyPlayButton"], 1);
        steps.push((
            visitor.agree(room_of_aurora(Some(5), is_ready)),
            visitor.says(&["LobbyPlayButton"]),
            visitor.seated()[1].1.clone(),
        ));
    }
    let step = |is_ready, button: &str, seat: &str| {
        let command = CoordinatorCommand::SetReady(is_ready);
        (command, button.to_owned(), seat.to_owned())
    };
    expect(
        steps,
        Expected::contract(
            "the button turns with the word in the seat",
            vec![
                step(true, "NOT READY", "Midnight READY"),
                step(false, "READY", "Midnight"),
            ],
        ),
    );
}

#[test]
fn the_countdown_of_a_lobby_runs_down_and_shuts_its_seats() {
    let mut visitor = in_open_lobby(8260, MenuCapabilities::default());
    let mut starting = room_of_aurora(Some(5), true);
    starting.starts_in = Some(Duration::from_secs(5));
    visitor.tell(Event::Lobby(starting));
    let first = visitor.says(&["LobbyPlayButton"]);
    visitor.wait(2_000);
    visitor.wait(16);
    expect(
        (
            first,
            visitor.says(&["LobbyPlayButton"]),
            visitor.is_on(&["LobbyPlayButton"]),
            visitor.is_on(&["Lobby", "LobbySlot2", "LobbySlotBackground"]),
        ),
        Expected::contract(
            "it goes on without news, and a guest can only wait",
            (
                "STARTING IN 5".to_owned(),
                "STARTING IN 3".to_owned(),
                false,
                false,
            ),
        ),
    );
}

/// The way from the countdown into the match, for a client that dials one kind of address.
fn lobby_plays(doc: u32, caps: MenuCapabilities, address: &str) {
    let mut visitor = in_open_lobby(doc, caps);
    let mut starting = room_of_aurora(Some(5), true);
    starting.starts_in = Some(Duration::from_secs(5));
    visitor.tell(Event::Lobby(starting));
    visitor.tell(Event::LobbyLeft(FRIDAY, LobbyEnd::Started));
    visitor.tell(Event::AwaitingServer { ahead: 1 });
    let waiting = (
        visitor.says(&["LobbyPlayButton"]),
        visitor.sees(&["Lobby"]),
        visitor.notice().map(str::to_owned),
    );
    drop(visitor.client.drain_host_commands());
    visitor.tell(Event::Assigned(dual_endpoint_assignment()));
    let commands = visitor.client.drain_host_commands();
    expect(
        (
            waiting,
            connect_addresses(&commands),
            visitor.client.phase(),
        ),
        Expected::contract(
            "the room stays until there is a server, and the match begins where the service says",
            (
                ("WAITING FOR SERVER".to_owned(), true, None),
                vec![address.to_owned()],
                Phase::Connecting,
            ),
        ),
    );
}

#[test]
fn a_lobby_becomes_a_match_that_a_native_client_joins() {
    let caps = MenuCapabilities::default();
    lobby_plays(8265, caps, "tls://game.example.org:20003");
}

#[test]
fn a_lobby_becomes_a_match_that_a_page_joins() {
    let caps = MenuCapabilities::web();
    lobby_plays(8270, caps, "wss://game.example.org:20004/m42");
}

/// The dialog of a new lobby is filled in and handed on.
fn at_new_lobby(doc: u32) -> Visitor {
    let mut visitor = Visitor::at_lobbies(doc, MenuCapabilities::default(), Vec::new());
    visitor.click(&["CreateLobbyButton"], 30);
    visitor.type_at(&["LobbySettings", "GameNameTextEntry"], "Friday");
    visitor.type_at(&["LobbySettings", "PasswordTextEntry"], "sesame");
    visitor.click(&["LobbySettings", "CheatsToggleButton"], 2);
    visitor.click(&["LobbySettings", "CreateButton"], 2);
    visitor
}

fn terms_with_password(name: &str) -> LobbyTerms {
    LobbyTerms {
        name: name.into(),
        mode: Mode::AllPick,
        password: Some(Secret::new("sesame".into())),
        has_bots: true,
        has_cheats: true,
    }
}

#[test]
fn a_refused_lobby_leaves_its_dialog_open_with_the_reason() {
    let mut visitor = at_new_lobby(8275);
    let is_waiting = !visitor.is_on(&["LobbySettings", "CreateButton"]);
    let asked = visitor.answer(Err(FaultKind::LobbyNameTaken));
    expect(
        (
            is_waiting,
            asked,
            visitor.sees(&["LobbySettings"]),
            visitor.says(&["LobbySettings", "LobbyProblem"]),
            visitor.says(&["LobbySettings", "GameNameTextEntry"]),
        ),
        Expected::contract(
            "what was filled in is still there",
            (
                true,
                CoordinatorCommand::CreateLobby(terms_with_password("Friday")),
                true,
                "Another lobby has that name.".to_owned(),
                "Friday".to_owned(),
            ),
        ),
    );
    visitor.type_at(&["LobbySettings", "GameNameTextEntry"], "Saturday");
    visitor.click(&["LobbySettings", "CreateButton"], 2);
    expect(
        visitor.only_asked().1,
        Expected::contract(
            "another name is all that it takes",
            CoordinatorCommand::CreateLobby(terms_with_password("Saturday")),
        ),
    );
}

#[test]
fn a_new_lobby_opens_its_room_with_what_the_service_took() {
    let mut visitor = at_new_lobby(8280);
    let mut room = lobby_of(1, vec![lobby_member(1, "Midnight", Some(0), false)]);
    room.terms.has_cheats = true;
    room.is_locked = true;
    visitor.agree(room);
    let settings = [
        "LOBBY SETTINGS EDIT",
        "GAME MODE ALL PICK BOTS YES / YES PASSWORD YES SPECTATORS NO",
        "SERVER HOME LEAGUE CHEATS YES VISIBILITY PUBLIC MAP DOTA",
    ];
    expect(
        (
            visitor.sees(&["LobbySettings"]),
            visitor.says(&["Lobby", "LobbyTitle"]),
            visitor.says(&["Lobby", "SettingsContainer"]),
            visitor.says(&["LobbyPlayButton"]),
        ),
        Expected::contract(
            "the dialog is gone, and one player is too few to start",
            (
                false,
                "Friday".to_owned(),
                settings.join(" "),
                "WAITING FOR PLAYERS".to_owned(),
            ),
        ),
    );
}

/// The own lobby, with a guest on a seat and one beside them.
fn own_room(is_guest_ready: bool) -> LobbyView {
    let members = vec![
        lobby_member(1, "Midnight", Some(0), false),
        lobby_member(7, "Aurora", Some(5), is_guest_ready),
        lobby_member(9, "Comet", None, false),
    ];
    lobby_of(1, members)
}

fn in_own_lobby(doc: u32, room: LobbyView) -> Visitor {
    let mut visitor = Visitor::at_lobbies(doc, MenuCapabilities::default(), Vec::new());
    visitor.tell(Event::Lobby(room));
    visitor
}

#[test]
fn a_host_who_changes_only_cheats_keeps_a_password_that_only_the_service_knows() {
    let mut room = own_room(false);
    room.is_locked = true;
    let mut visitor = in_own_lobby(8285, room.clone());
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    let can_rename = visitor.is_on(&["LobbySettings", "GameNameTextEntry"]);
    let hint = visitor.says(&["LobbySettings", "LobbyProblem"]);
    visitor.click(&["LobbySettings", "CheatsToggleButton"], 2);
    visitor.click(&["LobbySettings", "OKButton"], 2);
    room.terms.has_cheats = true;
    let asked = visitor.agree(room);
    expect(
        (can_rename, hint, asked, visitor.sees(&["LobbySettings"])),
        Expected::contract(
            "all terms together would open the lobby, and its name is for good",
            (
                false,
                "Type the password again to keep it.".to_owned(),
                CoordinatorCommand::SetCheats(true),
                false,
            ),
        ),
    );
}

#[test]
fn the_dialog_of_the_own_lobby_waits_until_the_service_took_its_terms() {
    let mut visitor = in_own_lobby(8290, own_room(false));
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    visitor.type_at(&["LobbySettings", "PasswordTextEntry"], "sesame");
    visitor.click(&["LobbySettings", "OKButton"], 2);
    let refused = visitor.answer(Err(FaultKind::Busy));
    let problem = visitor.says(&["LobbySettings", "LobbyProblem"]);
    visitor.click(&["LobbySettings", "OKButton"], 2);
    let mut room = own_room(false);
    room.is_locked = true;
    let agreed = visitor.agree(room);
    let command = CoordinatorCommand::ChangeLobby(LobbyTerms {
        has_cheats: false,
        ..terms_with_password("Friday")
    });
    expect(
        (refused, problem, agreed, visitor.sees(&["LobbySettings"])),
        Expected::contract(
            "a refusal is told in the dialog, which goes when it is done",
            (
                command.clone(),
                "The service is busy. Try again shortly.".to_owned(),
                command,
                false,
            ),
        ),
    );
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    let password = visitor.says(&["LobbySettings", "PasswordTextEntry"]);
    visitor.click(&["LobbySettings", "OKButton"], 30);
    expect(
        (
            password,
            visitor.asked().len(),
            visitor.sees(&["LobbySettings"]),
        ),
        Expected::contract(
            "the own password is still known, and nothing is asked when nothing is changed",
            ("\u{25cf}".repeat(6), 0, false),
        ),
    );
}

/// The own lobby after it was made with the password `sesame`.
fn in_own_locked_lobby(doc: u32) -> (Visitor, LobbyView) {
    let mut visitor = at_new_lobby(doc);
    let mut room = own_room(false);
    room.terms.has_cheats = true;
    room.is_locked = true;
    visitor.agree(room.clone());
    (visitor, room)
}

#[test]
fn a_new_password_is_kept_though_the_cheats_beside_it_are_refused() {
    let (mut visitor, mut room) = in_own_locked_lobby(8355);
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    visitor.click(&["LobbySettings", "LobbyModeDropdown"], 20);
    visitor.click(&["LobbyMode1"], 20);
    visitor.type_at(&["LobbySettings", "PasswordTextEntry"], "beta");
    visitor.click(&["LobbySettings", "OKButton"], 2);
    // The service takes the terms before it is asked for the cheats, which these rules do not have.
    room.terms.mode = Mode::SoloMid;
    room.terms.has_cheats = false;
    room.has_cheat_option = false;
    visitor.service.push_event(Event::Lobby(room));
    let asked = visitor.answer(Err(FaultKind::NoCheats));
    let terms = |has_bots, has_cheats| {
        CoordinatorCommand::ChangeLobby(LobbyTerms {
            name: "Friday".into(),
            mode: Mode::SoloMid,
            password: Some(Secret::new("beta".into())),
            has_bots,
            has_cheats,
        })
    };
    expect(
        (
            asked,
            visitor.says(&["LobbySettings", "LobbyProblem"]),
            visitor.is_on(&["LobbySettings", "CheatsToggleButton"]),
        ),
        Expected::contract(
            "the player is told, and cannot ask for these cheats again",
            (
                terms(true, true),
                "This service has no cheats for that lobby.".to_owned(),
                false,
            ),
        ),
    );
    visitor.click(&["LobbySettings", "CancelButton"], 30);
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    visitor.click(&["LobbySettings", "AdvancedSettingsTitle"], 20);
    visitor.click(&["LobbySettings", "FillWithBotsToggleButton"], 5);
    visitor.click(&["LobbySettings", "OKButton"], 2);
    expect(
        visitor.only_asked().1,
        Expected::contract(
            "the next change does not bring the old password back",
            terms(false, false),
        ),
    );
}

#[test]
fn the_password_of_a_lobby_that_was_opened_is_forgotten() {
    let (mut visitor, mut room) = in_own_locked_lobby(8360);
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    let password = ["LobbySettings", "PasswordTextEntry"];
    let known = visitor.says(&password);
    visitor.type_at(&password, "");
    visitor.click(&["LobbySettings", "OKButton"], 2);
    room.is_locked = false;
    let asked = visitor.agree(room.clone());
    let opened = CoordinatorCommand::ChangeLobby(LobbyTerms {
        password: None,
        ..terms_with_password("Friday")
    });
    // Another device of the host locks it again.
    room.is_locked = true;
    visitor.tell(Event::Lobby(room));
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    expect(
        (
            known,
            asked,
            visitor.says(&password),
            visitor.says(&["LobbySettings", "LobbyProblem"]),
        ),
        Expected::contract(
            "nobody is made to believe that the first one still holds",
            (
                "\u{25cf}".repeat(6),
                opened,
                String::new(),
                "Type the password again to keep it.".to_owned(),
            ),
        ),
    );
}

#[test]
fn the_password_is_forgotten_when_another_device_of_the_host_opens_the_lobby() {
    let (mut visitor, mut room) = in_own_locked_lobby(8361);
    for is_locked in [false, true] {
        room.is_locked = is_locked;
        visitor.tell(Event::Lobby(room.clone()));
    }
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    expect(
        (
            visitor.says(&["LobbySettings", "PasswordTextEntry"]),
            visitor.says(&["LobbySettings", "LobbyProblem"]),
        ),
        Expected::contract(
            "the lock that is on it now may have another one",
            (
                String::new(),
                "Type the password again to keep it.".to_owned(),
            ),
        ),
    );
}

#[test]
fn a_change_of_only_the_cheats_leaves_the_password_known() {
    let (mut visitor, mut room) = in_own_locked_lobby(8366);
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    visitor.click(&["LobbySettings", "CheatsToggleButton"], 2);
    visitor.click(&["LobbySettings", "OKButton"], 2);
    room.terms.has_cheats = false;
    let asked = visitor.agree(room);
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    expect(
        (
            asked,
            visitor.says(&["LobbySettings", "PasswordTextEntry"]),
            visitor.says(&["LobbySettings", "LobbyProblem"]),
        ),
        Expected::contract(
            "the request had no password in it, so the lock is as it was",
            (
                CoordinatorCommand::SetCheats(false),
                "\u{25cf}".repeat(6),
                String::new(),
            ),
        ),
    );
}

#[test]
fn a_password_that_nobody_knows_the_fate_of_is_asked_for_again() {
    let (mut visitor, _) = in_own_locked_lobby(8365);
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    let password = ["LobbySettings", "PasswordTextEntry"];
    visitor.type_at(&password, "beta");
    visitor.click(&["LobbySettings", "OKButton"], 2);
    visitor.answer(Err(FaultKind::Throttled));
    visitor.click(&["LobbySettings", "CancelButton"], 30);
    visitor.click(&["Lobby", "SettingsEditButton"], 30);
    expect(
        (
            visitor.says(&password),
            visitor.says(&["LobbySettings", "LobbyProblem"]),
        ),
        Expected::contract(
            "neither the old nor the new one is taken for granted",
            (
                String::new(),
                "Type the password again to keep it.".to_owned(),
            ),
        ),
    );
}

#[test]
fn the_host_of_a_lobby_removes_a_player() {
    let mut visitor = in_own_lobby(8295, own_room(false));
    visitor.click(&["Lobby", "Unseated0", "LobbyPlayerRemove"], 1);
    let mut room = own_room(false);
    room.members.truncate(2);
    let asked = visitor.agree(room);
    expect(
        (asked, visitor.sees(&["Lobby", "Unseated0"])),
        Expected::contract(
            "the cross beside a name asks for that one",
            (CoordinatorCommand::Kick(PlayerId(9)), false),
        ),
    );
}

#[test]
fn the_host_of_a_lobby_starts_it_when_all_are_ready_and_can_take_it_back() {
    let mut visitor = in_own_lobby(8300, own_room(false));
    let before = visitor.says(&["LobbyPlayButton"]);
    visitor.tell(Event::Lobby(own_room(true)));
    let after = visitor.says(&["LobbyPlayButton"]);
    visitor.click(&["LobbyPlayButton"], 1);
    let mut starting = own_room(true);
    starting.starts_in = Some(Duration::from_secs(5));
    let started = visitor.agree(starting);
    let running = visitor.says(&["LobbyPlayButton"]);
    let can_edit = visitor.sees(&["Lobby", "SettingsEditButton"]);
    visitor.click(&["LobbyPlayButton"], 1);
    let cancelled = visitor.agree(own_room(true));
    expect(
        (before, after, started, running, can_edit, cancelled),
        Expected::contract(
            "the button says what there is to wait for, and turns into the way back",
            (
                "WAITING FOR READY".to_owned(),
                "START GAME".to_owned(),
                CoordinatorCommand::SetReady(true),
                "CANCEL START (5)".to_owned(),
                false,
                CoordinatorCommand::SetReady(false),
            ),
        ),
    );
}

#[test]
fn whoever_leaves_a_lobby_is_back_at_a_new_list() {
    let mut visitor = in_open_lobby(8305, MenuCapabilities::default());
    visitor.click(&["Lobby", "LeaveLobbyButton"], 1);
    let left = Event::LobbyLeft(FRIDAY, LobbyEnd::Left);
    visitor.service.push_event(left);
    let asked = visitor.answer(Ok(Answer::Done));
    let list = visitor.answer_list(two_lobbies());
    expect(
        (asked, list, visitor.listed().len(), visitor.notice()),
        Expected::contract(
            "nobody has to be told what they did themselves",
            (CoordinatorCommand::LeaveLobby, search_for(""), 2, None),
        ),
    );
}

#[test]
fn whoever_cannot_leave_a_lobby_just_now_stays_in_its_room() {
    let mut visitor = in_open_lobby(8370, MenuCapabilities::default());
    let mut seen = Vec::new();
    for kind in [
        FaultKind::Throttled,
        FaultKind::Busy,
        FaultKind::ServiceFault,
        FaultKind::LobbyStarting,
        FaultKind::Unreachable,
    ] {
        visitor.click(&["Lobby", "LeaveLobbyButton"], 1);
        visitor.answer(Err(kind));
        seen.push((visitor.sees(&["Lobby"]), visitor.notice().is_some()));
    }
    let (stays, leaves) = ((true, true), (false, true));
    expect(
        seen,
        Expected::contract(
            "only a service that is gone lets nobody try again, and each reason is told",
            vec![stays, stays, stays, stays, leaves],
        ),
    );
}

#[test]
fn whoever_has_no_seat_when_the_match_starts_is_told_that() {
    let mut told = Vec::new();
    for (doc, waited) in [(8375, 5_000), (8380, 1_000)] {
        let mut visitor = in_open_lobby(doc, MenuCapabilities::default());
        let mut starting = room_of_aurora(None, false);
        starting.starts_in = Some(Duration::from_secs(5));
        visitor.tell(Event::Lobby(starting));
        visitor.wait(waited);
        visitor.tell(Event::LobbyLeft(FRIDAY, LobbyEnd::Closed));
        told.push(visitor.notice().map(str::to_owned));
    }
    expect(
        told,
        Expected::contract(
            "a host who goes before that has closed it",
            vec![
                Some("The match started without you, as you had no seat.".to_owned()),
                Some("The host closed the lobby.".to_owned()),
            ],
        ),
    );
}

#[test]
fn whoever_is_put_out_of_a_lobby_is_told_why() {
    let mut visitor = in_open_lobby(8310, MenuCapabilities::default());
    let mut told = Vec::new();
    for why in [LobbyEnd::Kicked, LobbyEnd::Closed] {
        visitor.tell(Event::Lobby(room_of_aurora(Some(5), false)));
        let was_in = visitor.sees(&["Lobby"]);
        visitor.tell(Event::LobbyLeft(FRIDAY, why));
        visitor.answer_list(Vec::new());
        let notice = visitor.notice().map(str::to_owned);
        told.push((was_in, visitor.sees(&["LobbyBrowser"]), notice));
    }
    let words = |words: &str| (true, true, Some(words.to_owned()));
    expect(
        told,
        Expected::contract(
            "the list is back, with the reason above it",
            vec![
                words("The host removed you from the lobby."),
                words("The host closed the lobby."),
            ],
        ),
    );
}

#[test]
fn whoever_is_in_a_lobby_looks_around_but_for_no_other_match() {
    let mut visitor = in_open_lobby(8315, MenuCapabilities::default());
    visitor.click(&["TopBarHome"], 40);
    let can_queue = visitor.is_on(&["QueueAction0"]);
    visitor.click(&["TopBarCollection"], 40);
    expect(
        (can_queue, visitor.sees(&["Lobby"]), visitor.asked().len()),
        Expected::contract("the room is where it was", (false, true, 0)),
    );
}

#[test]
fn a_click_on_a_queue_that_crosses_the_news_of_a_lobby_searches_nothing() {
    let mut visitor = Visitor::at_lobbies(8335, MenuCapabilities::default(), Vec::new());
    visitor.click(&["TopBarHome"], 40);
    let [x, y, width, height] = panel_phys_rect(&visitor.client, &["QueueAction0"]);
    let pixel = [x + width / 2, y + height / 2];
    for gesture in [Gesture::Move, Gesture::Down] {
        pointer_event(&mut visitor.client, &mut visitor.clock, gesture, pixel);
    }
    // They come before a frame that could turn the button off.
    let news = Event::Lobby(room_of_aurora(Some(5), false));
    visitor.service.push_event(news);
    let at = tick(&mut visitor.clock, 1_000_000);
    let taken = visitor
        .client
        .on_coordinator_message(at, visitor.link, b"news");
    taken.expect("the menu takes the news");
    pointer_event(&mut visitor.client, &mut visitor.clock, Gesture::Up, pixel);
    visitor.wait(500);
    expect(
        (visitor.asked().len(), visitor.sees(&["Lobby"])),
        Expected::contract("the player plays in the lobby next", (0, true)),
    );
}

#[test]
fn a_lobby_is_gone_with_the_connection() {
    let mut visitor = in_open_lobby(8320, MenuCapabilities::default());
    visitor.click(&["TopBarHome"], 40);
    visitor.lose_connection();
    let notice = visitor.notice().map(str::to_owned);
    visitor.click(&["TopBarCollection"], 40);
    expect(
        (
            notice,
            visitor.sees(&["Lobby"]),
            visitor.sees(&["LobbyBrowser"]),
        ),
        Expected::contract(
            "nobody waits in a room that is not there",
            (
                Some("Connection to the service was lost.".to_owned()),
                false,
                true,
            ),
        ),
    );
}

#[test]
fn a_player_who_connects_again_is_back_in_the_lobby_without_a_click() {
    let mut visitor = in_open_lobby(8325, MenuCapabilities::default());
    visitor.click(&["TopBarHome"], 40);
    drop(visitor.client.drain_host_commands());
    visitor.lose_connection();
    visitor.wait(2_000);
    visitor.link = dial_links(&visitor.client.drain_host_commands())[0];
    visitor.service.push_event(Event::Welcome {
        name: "League".into(),
        queues: vec![],
    });
    visitor.service.push_event(Event::LoggedIn {
        me: midnight_me(),
        session: Secret::new("tok_midnight".into()),
    });
    visitor.tell(Event::Lobby(room_of_aurora(Some(5), true)));
    let seated = vec![
        (0, "Aurora HOST".to_owned()),
        (5, "Midnight READY".to_owned()),
    ];
    expect(
        (visitor.sees(&["Lobby"]), visitor.seated(), visitor.notice()),
        Expected::contract("the service still had the seat", (true, seated, None)),
    );
}

#[test]
fn a_lobby_that_comes_back_closes_the_dialog_for_another_server() {
    let mut visitor = Visitor::at_lobbies(8385, MenuCapabilities::default(), Vec::new());
    visitor.click(&["DirectConnectButton"], 30);
    let was_up = visitor.sees(&["DirectConnect"]);
    visitor.tell(Event::Lobby(room_of_aurora(Some(5), false)));
    expect(
        (
            was_up,
            visitor.sees(&["DirectConnect"]),
            visitor.sees(&["Lobby"]),
        ),
        Expected::contract("nothing lies over the room", (true, false, true)),
    );
}

#[test]
fn logging_out_ends_the_stay_in_a_lobby() {
    let mut visitor = in_open_lobby(8330, MenuCapabilities::default());
    let at = tick(&mut visitor.clock, 1_000_000);
    let request = visitor
        .client
        .coordinator_ask(at, CoordinatorCommand::LogOut)
        .expect("log out");
    let result = Ok(Answer::Done);
    visitor.tell(Event::Answered { request, result });
    expect(
        (
            visitor.sees(&["Lobby"]),
            visitor.sees(&["LobbyBrowser"]),
            visitor.client.coordinator_me().is_some(),
        ),
        Expected::contract("nothing of it stays", (false, true, false)),
    );
}
