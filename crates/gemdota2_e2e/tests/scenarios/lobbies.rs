//! A lobby that a player makes in the menu, from the button to the match, as they click through it.
use super::{
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    gpu_permit,
    hud_heroes::{self, expect_that},
    menu_screens::menu_pack_dir,
    screen::{Screen, at},
};
use dotaoss_proto::{HeroId, SlotId};
use gemdota2_engine::api::Phase;
use gemdota2_present::{
    Modifiers,
    api::{HostCommand, MenuCapabilities},
};
use gemdota2_testkit::{Expected, capture::decode_png, expect, hero_card};
use gemdota2_ui::{
    Panel, PanelId, PlayerText,
    menu::{LOBBY_MAPS, LOBBY_MODES, LobbyRow},
};

const SCREEN: [u32; 2] = [1920, 1080];
const NOWHERE: [u32; 2] = [960, 1070];

/// The lobbies of the menu, with nothing under the pointer.
fn lobbies(pack: &std::path::Path) -> Screen {
    let mut screen = Screen::with_menu(pack, SCREEN);
    screen.click(&["TopBarCollection"], 30);
    rest(&mut screen);
    screen
}

/// Take the pointer away and let everything come to a stop.
fn rest(screen: &mut Screen) {
    screen.hand(gemdota2_engine::api::Gesture::Move, NOWHERE);
    for _ in 0..40 {
        screen.settle();
    }
}

fn find(screen: &Screen, path: &[&str]) -> PanelId {
    let ui = screen.ui();
    let found = path
        .iter()
        .try_fold(ui.root(), |parent, name| ui.resolve(parent, name));
    found.unwrap_or_else(|error| panic!("{path:?}: {error}"))
}

fn panel<'a>(screen: &'a Screen, path: &[&str]) -> &'a Panel {
    let id = find(screen, path);
    screen.ui().panel(id).expect("a panel that was found")
}

fn is_shown(screen: &Screen, path: &[&str]) -> bool {
    panel(screen, path).geometry.visible
}

/// All that one can read within a panel.
fn letters(screen: &Screen, path: &[&str]) -> String {
    let within = screen.ui().descendants(find(screen, path));
    let within = within.expect("what is in the panel").iter();
    let all = std::iter::once(panel(screen, path)).chain(within);
    let shown = all.filter(|panel| panel.geometry.visible);
    let texts = shown.filter_map(|panel| panel.text.as_deref());
    texts.collect::<Vec<_>>().join(" ")
}

fn write(screen: &mut Screen, text: &str) {
    for letter in text.chars() {
        let code = match letter {
            ' ' => "Space".to_owned(),
            '0'..='9' => format!("Digit{letter}"),
            _ => format!("Key{}", letter.to_ascii_uppercase()),
        };
        let modifiers = Modifiers {
            shift: letter.is_ascii_uppercase(),
            ..Modifiers::default()
        };
        screen.key(&code, modifiers, true);
        screen.key(&code, modifiers, false);
    }
    screen.settle();
}

/// The seats of the room that somebody has, with their names.
fn seated(screen: &Screen) -> Vec<(usize, String)> {
    let row = |n| format!("LobbySlot{n}");
    let taken = (0..10).filter(|&n| {
        let classes = &panel(screen, &["Lobby", &row(n)]).classes;
        classes.iter().any(|class| class == "PlayerInSlot")
    });
    let name = |n| letters(screen, &["Lobby", &row(n), "LobbyPlayerName"]);
    taken.map(|n| (n, name(n))).collect()
}

/// Open the dialog of a new lobby and give it a name.
fn name_lobby(screen: &mut Screen, name: &str) {
    screen.click(&["CreateLobbyButton"], 0);
    rest(screen);
    screen.click(&["LobbySettings", "GameNameTextEntry"], 0);
    write(screen, name);
}

fn summary(screen: &Screen) -> String {
    letters(screen, &["Lobby", "SettingsContainer"])
}

#[test]
fn a_lobby_is_made_changed_and_played() {
    let _gpu = gpu_permit();
    let mut screen = lobbies(playable_showcase_pack_dir(native_harness()));
    name_lobby(&mut screen, "Friday Mid");
    screen.click(&["LobbySettings", "PasswordTextEntry"], 0);
    write(&mut screen, "secret");
    screen.click(&["LobbySettings", "LobbyModeDropdown"], 20);
    screen.click(&["LobbyMode1"], 20);
    screen.click(&["LobbySettings", "CheatsToggleButton"], 5);
    screen.click(&["LobbySettings", "AdvancedSettingsTitle"], 20);
    screen.click(&["LobbySettings", "FillWithBotsToggleButton"], 5);
    screen.click(&["LobbySettings", "CreateButton"], 0);
    rest(&mut screen);
    let title = letters(&screen, &["Lobby", "LobbyTitle"]);
    expect(
        (screen.presenter.phase(), title, seated(&screen)),
        Expected::contract(
            "the player has the first seat of the lobby",
            (
                Phase::Lobby,
                "Friday Mid".to_owned(),
                vec![(0, "Player".to_owned())],
            ),
        ),
    );
    expect(
        summary(&screen),
        Expected::contract(
            "it is as they asked for",
            [
                "LOBBY SETTINGS EDIT",
                "GAME MODE SOLO MID BOTS PASSIVE / PASSIVE PASSWORD YES SPECTATORS NO",
                "SERVER LOCAL HOST CHEATS YES VISIBILITY UNLISTED MAP DOTA",
            ]
            .join(" "),
        ),
    );

    screen.click(&["Lobby", "SettingsEditButton"], 0);
    rest(&mut screen);
    screen.click(&["LobbySettings", "AdvancedSettingsTitle"], 20);
    screen.click(&["LobbySettings", "FillWithBotsToggleButton"], 5);
    screen.click(&["LobbySettings", "OKButton"], 0);
    rest(&mut screen);
    expect(
        summary(&screen).contains("BOTS NONE / NONE"),
        Expected::contract("no bots after all", true),
    );

    screen.click(&["Lobby", "LobbySlot5", "LobbySlotBackground"], 20);
    let moved = seated(&screen);
    screen.click(&["Lobby", "SwapTeamsButton"], 20);
    expect(
        [moved, seated(&screen)],
        Expected::contract(
            "they go over to the Dire and back",
            [5, 0].map(|seat| vec![(seat, "Player".to_owned())]),
        ),
    );

    screen.click(&["LobbyPlayButton"], 60);
    expect(
        screen.presenter.phase(),
        Expected::contract("the draft is on", Phase::Selecting),
    );
    screen.click(&[&hero_card(HeroId::SHADOW_FIEND)], 20);
    screen.click(&["LockInButton"], 60);
    for _ in 0..400 {
        screen.settle();
        if screen.presenter.phase() == Phase::Playing {
            break;
        }
    }
    for _ in 0..30 {
        screen.settle();
    }
    screen.save("lobbies_playing");
    let shown = screen.presenter.match_snapshot(at(screen.now));
    let hero = shown.frame.as_ref().and_then(|frame| {
        let hero = frame.hero(SlotId::of::<0>())?;
        hero.observation().hero
    });
    expect(
        (screen.presenter.phase(), hero),
        Expected::contract(
            "the match is on with the hero they chose",
            (Phase::Playing, Some(HeroId::SHADOW_FIEND)),
        ),
    );
}

#[test]
fn a_lobby_needs_a_name_and_is_left_without_a_trace() {
    let _gpu = gpu_permit();
    let mut screen = lobbies(menu_pack_dir(native_harness()));
    let is_asking = |screen: &Screen| is_shown(screen, &["LobbySettings"]);
    screen.click(&["DirectConnectButton"], 20);
    screen.click(&["JoinServer"], 5);
    screen.presenter.drain_host_commands();
    let joining = screen.presenter.phase();
    screen.click(&["CloseDirectConnect"], 20);
    screen.click(&["CreateLobbyButton"], 20);
    let commands = screen.presenter.drain_host_commands();
    expect(
        (joining, commands.contains(&HostCommand::Disconnect)),
        Expected::contract(
            "nobody waits for a server while they make a lobby",
            (Phase::Connecting, true),
        ),
    );
    screen.click(&["LobbySettings", "CreateButton"], 20);
    let without_name = (is_asking(&screen), screen.presenter.phase());
    screen.key("Escape", Modifiers::default(), true);
    screen.key("Escape", Modifiers::default(), false);
    rest(&mut screen);
    expect(
        (without_name, is_asking(&screen)),
        Expected::contract(
            "the dialog stays until it has a name or is closed",
            ((true, Phase::Offline), false),
        ),
    );
    for leave in ["LeaveLobbyButton", "DestroyLobbyButton"] {
        name_lobby(&mut screen, "short");
        screen.click(&["LobbySettings", "CreateButton"], 30);
        let made = screen.presenter.phase();
        screen.click(&["Lobby", leave], 0);
        rest(&mut screen);
        expect(
            (
                made,
                screen.presenter.phase(),
                is_shown(&screen, &["LobbyBrowser"]),
                is_shown(&screen, &["Lobby"]),
            ),
            Expected::contract(
                "the lobbies are there again",
                (Phase::Lobby, Phase::Offline, true, false),
            ),
        );
    }
}

/// The address of a server is asked for in a dialog of its own, which tells how the try goes.
#[test]
fn a_server_is_joined_by_its_address_in_a_dialog_and_nowhere_else() {
    let _gpu = gpu_permit();
    let mut screen = lobbies(menu_pack_dir(native_harness()));
    let is_up = |screen: &Screen| is_shown(screen, &["DirectConnect"]);
    let is_ready = |screen: &Screen| {
        !panel(screen, &["DirectConnect", "JoinServer"])
            .state
            .disabled
    };
    let status = |screen: &Screen| letters(screen, &["DirectConnect", "DirectConnectStatus"]);
    screen.save("lobbies_page");
    let named = |name: &str| {
        let mut panels = screen.ui().panels().iter();
        panels.any(|panel| panel.geometry.visible && panel.name.as_deref() == Some(name))
    };
    let before = [
        "DirectJoinPane",
        "ServerAddress",
        "JoinServer",
        "JoinLocalServer",
    ]
    .map(named);
    screen.click(&["DirectConnectButton"], 0);
    rest(&mut screen);
    screen.save("lobbies_direct_connect");
    let address = |screen: &Screen| letters(screen, &["DirectConnect", "ServerAddress"]);
    expect(
        (before, is_up(&screen), address(&screen), is_ready(&screen)),
        Expected::contract(
            "the button of the page opens it, with the address of the service in it",
            ([false; 4], true, "127.0.0.1:7420".to_owned(), true),
        ),
    );
    // Without a server on this computer there is no button for one.
    expect(
        is_shown(&screen, &["DirectConnect", "JoinLocalServer"]),
        Expected::contract("no local server to join", false),
    );
    screen.click(&["DirectConnect", "ServerAddress"], 2);
    screen.erase(20);
    let without_address = (address(&screen), is_ready(&screen));
    screen.write("play.example.org:7001");
    screen.presenter.drain_host_commands();
    screen.click(&["DirectConnect", "JoinServer"], 0);
    rest(&mut screen);
    screen.save("lobbies_direct_connecting");
    let is_dialed = screen.presenter.drain_host_commands().iter().any(|command| {
        matches!(command, HostCommand::Connect { address, .. } if address == "play.example.org:7001")
    });
    expect(
        (
            without_address,
            is_dialed,
            screen.presenter.phase(),
            status(&screen),
        ),
        Expected::contract(
            "it needs an address, and tells whom it asks",
            (
                (String::new(), false),
                true,
                Phase::Connecting,
                "Connecting to play.example.org:7001".to_owned(),
            ),
        ),
    );
    screen
        .presenter
        .on_transport_closed(Some("nobody answers there".to_owned()));
    rest(&mut screen);
    screen.save("lobbies_direct_error");
    let [x, y, width, height] = {
        let line = panel(&screen, &["DirectConnect", "DirectConnectStatus"]);
        let place = screen.ui().viewport().physical(line.geometry.bounds());
        place.map(|edge| (edge.raw() / 64) as usize)
    };
    let is_red = |colour: &[u8; 3]| colour[0] > 150 && colour[0] > colour[2] + 60;
    let red = screen
        .colours([x, y, width, height])
        .iter()
        .filter(|colour| is_red(colour))
        .count();
    expect(
        (
            is_up(&screen),
            status(&screen),
            red > 100,
            is_ready(&screen),
        ),
        Expected::contract(
            "the reason is told in red, and the player can try again",
            (
                true,
                "Disconnected: nobody answers there".to_owned(),
                true,
                true,
            ),
        ),
    );
    // Whoever closes the dialog, by the button or by Escape, asks no server any longer.
    for closes_by_key in [false, true] {
        if closes_by_key {
            screen.click(&["DirectConnectButton"], 20);
        }
        screen.click(&["DirectConnect", "JoinServer"], 5);
        screen.presenter.drain_host_commands();
        let asks = screen.presenter.phase();
        if closes_by_key {
            // The first press lets go of the field, if it has the letters.
            for _ in 0..2 {
                screen.key("Escape", Modifiers::default(), true);
                screen.key("Escape", Modifiers::default(), false);
            }
        } else {
            screen.click(&["CloseDirectConnect"], 0);
        }
        rest(&mut screen);
        let commands = screen.presenter.drain_host_commands();
        expect(
            (
                asks,
                screen.presenter.phase(),
                is_up(&screen),
                commands.contains(&HostCommand::Disconnect),
            ),
            Expected::contract(
                "the dialog is gone, and so is the try",
                (Phase::Connecting, Phase::Offline, false, true),
            ),
        );
    }
}

/// A host that runs a server beside the game offers it without an address.
#[test]
fn a_server_on_this_computer_is_joined_without_an_address() {
    let _gpu = gpu_permit();
    let mut screen = lobbies(menu_pack_dir(native_harness()));
    screen.presenter.set_menu_capabilities(MenuCapabilities {
        local_server_address: Some("127.0.0.1:7999".to_owned()),
        ..MenuCapabilities::default()
    });
    screen.click(&["DirectConnectButton"], 0);
    rest(&mut screen);
    screen.save("lobbies_direct_local");
    let dialog = hud_heroes::place(screen.ui(), &["DirectConnect"]);
    let parts = [
        "ServerAddress",
        "JoinLocalServer",
        "JoinServer",
        "CloseDirectConnect",
    ];
    let parts = parts.map(|part| hud_heroes::place(screen.ui(), &["DirectConnect", part]));
    let [field, buttons @ ..] = parts;
    let end = |[left, _, width, _]: [usize; 4]| left + width;
    let bottom = |[_, top, _, height]: [usize; 4]| top + height;
    let [local, join, close] = buttons;
    let is_seen = |part: [usize; 4]| {
        let light = screen.brightness(part);
        light.iter().copied().fold(0.0, f32::max) > 600.0
    };
    expect(
        buttons.map(is_seen),
        Expected::contract("one can read all three of them", [true; 3]),
    );
    expect_that(
        (dialog, field, buttons),
        bottom(field) <= local[1]
            && bottom(local) <= join[1]
            && join[1] == close[1]
            && end(join) <= close[0]
            && dialog[1] < field[1]
            && bottom(close) <= bottom(dialog),
        "the local server has a row of its own under the field, and the two of the game are under it",
    );
    // Letters and edges end where the field does, and nothing hangs out into the margin of the dialog.
    let edges = [local, [join[0], join[1], end(close) - join[0], join[3]]];
    let edges = edges.map(|row| [row[0].abs_diff(field[0]), end(row).abs_diff(end(field))]);
    let margins = [field[0] - dialog[0], end(dialog) - end(field)];
    expect_that(
        (edges, margins),
        edges.iter().flatten().all(|&off| off <= 1) && margins[0].abs_diff(margins[1]) <= 1,
        "both rows are as wide as the field, in the middle of the dialog",
    );
    // The letters of a button that is too narrow for them shrink, and it with them.
    let heights = buttons.map(|[_, _, _, height]| height);
    expect(
        heights,
        Expected::contract("each has room for its letters", [heights[1]; 3]),
    );
    screen.presenter.drain_host_commands();
    screen.click(&["DirectConnect", "JoinLocalServer"], 5);
    let commands = screen.presenter.drain_host_commands();
    let is_dialed = commands.iter().any(
        |command| matches!(command, HostCommand::Connect { address, .. } if address == "127.0.0.1:7999"),
    );
    expect(
        (is_dialed, screen.presenter.phase()),
        Expected::contract(
            "the server of this computer is asked",
            (true, Phase::Connecting),
        ),
    );
}

/// A pixel, and its colour in build 7029 (the list of the arcade and the dialog) or in build 6997,
/// which has the same sheets for the room, but without a connection does not let one in.
type Spot = ([usize; 2], [u8; 3]);

/// The bar over the table with a line between two of its columns, the edges of the table, the field to
/// search in, the grey button beside it, the one to join a lobby, which is off, and the arrows to
/// refresh. What the ground shows through is left out, as the game has another one there.
const BROWSER: [Spot; 13] = [
    ([1400, 197], [0, 0, 0]),
    ([552, 207], [56, 56, 56]),
    ([266, 500], [0, 0, 0]),
    ([1653, 500], [0, 0, 0]),
    ([900, 803], [0, 0, 0]),
    ([300, 818], [20, 20, 20]),
    ([300, 846], [33, 33, 33]),
    ([264, 830], [71, 71, 71]),
    ([800, 819], [59, 66, 74]),
    ([900, 850], [76, 86, 94]),
    ([1530, 820], [21, 23, 27]),
    ([1530, 850], [31, 33, 37]),
    ([1640, 162], [129, 129, 131]),
];
/// What the page is like behind the dialog, which darkens it and leaves it sharp: its ground, the white
/// arrow of a list, and black. That is how build 6997 darkens the same colours.
const BEHIND: [Spot; 3] = [
    ([1205, 150], [7, 7, 7]),
    ([1059, 167], [45, 45, 45]),
    ([1400, 197], [6, 6, 6]),
];
/// The ground of the dialog, what is right behind its heading, its fields, the arrow of a list, a
/// ticked box, the mark of what is missing, and the buttons, of which one cannot be used yet.
const DIALOG: [Spot; 12] = [
    ([310, 300], [35, 35, 38]),
    ([679, 331], [34, 34, 37]),
    ([310, 780], [29, 30, 33]),
    ([500, 415], [20, 20, 20]),
    ([500, 445], [33, 33, 33]),
    ([1000, 415], [40, 45, 45]),
    ([1112, 434], [255, 255, 255]),
    ([1179, 469], [198, 230, 230]),
    ([560, 391], [52, 0, 0]),
    ([820, 725], [31, 33, 36]),
    ([1000, 755], [43, 47, 52]),
    ([1500, 755], [65, 73, 79]),
];
/// The end of the open list of modes, which is not as wide as its button, and what is behind it.
const MODES: [Spot; 2] = [([1080, 480], [62, 69, 73]), ([1100, 480], [29, 30, 33])];
/// The ground of the room, the edges of the seats and of who has none, the settings, and the buttons
/// to leave and to start.
const ROOM: [Spot; 12] = [
    ([1205, 150], [27, 30, 33]),
    ([1205, 800], [7, 7, 8]),
    ([1217, 420], [0, 0, 0]),
    ([1220, 420], [8, 9, 11]),
    ([1240, 480], [24, 26, 30]),
    ([1552, 250], [32, 35, 39]),
    ([1221, 585], [7, 8, 10]),
    ([1240, 690], [18, 18, 19]),
    ([1240, 780], [22, 24, 26]),
    ([1550, 985], [68, 44, 45]),
    ([1545, 1012], [42, 66, 116]),
    ([1545, 1055], [55, 83, 130]),
];

/// The spots of a picture that are not of the colour that they have in the game.
fn off_spots(picture: &[u8], spots: &[Spot]) -> Vec<String> {
    const NEAR: u8 = 4;
    let seen = |[x, y]: [usize; 2]| {
        let at = 4 * (y * SCREEN[0] as usize + x);
        [picture[at], picture[at + 1], picture[at + 2]]
    };
    let is_off = |seen: [u8; 3], wanted: [u8; 3]| {
        let mut pairs = seen.into_iter().zip(wanted);
        pairs.any(|(a, b)| a.abs_diff(b) > NEAR)
    };
    let off = spots
        .iter()
        .map(|&(spot, wanted)| (spot, seen(spot), wanted));
    let off = off.filter(|&(_, seen, wanted)| is_off(seen, wanted));
    off.map(|(spot, seen, wanted)| format!("{spot:?} is {seen:?} and not {wanted:?}"))
        .collect()
}

#[test]
fn the_lobbies_look_as_in_the_game() {
    let _gpu = gpu_permit();
    let mut screen = lobbies(menu_pack_dir(native_harness()));
    screen.save("lobbies_browser");
    let mut off = off_spots(&screen.picture(), &BROWSER);
    screen.click(&["CreateLobbyButton"], 0);
    rest(&mut screen);
    screen.save("lobbies_create");
    off.extend(off_spots(&screen.picture(), &DIALOG));
    off.extend(off_spots(&screen.picture(), &BEHIND));
    screen.click(&["LobbySettings", "GameNameTextEntry"], 0);
    write(&mut screen, "practice");
    screen.click(&["LobbySettings", "PasswordTextEntry"], 0);
    write(&mut screen, "secret");
    screen.click(&["LobbySettings", "LobbyModeDropdown"], 0);
    rest(&mut screen);
    screen.save("lobbies_create_modes");
    off.extend(off_spots(&screen.picture(), &MODES));
    screen.click(&["LobbyMode1"], 0);
    rest(&mut screen);
    screen.save("lobbies_create_named");
    screen.click(&["LobbySettings", "AdvancedSettingsTitle"], 0);
    rest(&mut screen);
    screen.save("lobbies_create_advanced");
    screen.click(&["LobbySettings", "CreateButton"], 0);
    rest(&mut screen);
    screen.save("lobbies_room");
    off.extend(off_spots(&screen.picture(), &ROOM));
    expect(
        off,
        Expected::contract(
            "every spot has the colour of the game",
            Vec::<String>::new(),
        ),
    );
}

/// Where a panel is: left, top, width and height in pixels.
fn place(screen: &Screen, path: &[&str]) -> [i32; 4] {
    let bounds = panel(screen, path).geometry.bounds();
    let bounds = screen.ui().viewport().physical(bounds);
    bounds.map(|edge| edge.raw().div_euclid(64))
}

/// No service lists lobbies yet. This is how those would look that one told of.
#[test]
fn listed_lobbies_stand_in_rows_under_the_headings_of_their_columns() {
    let _gpu = gpu_permit();
    let mut screen = lobbies(menu_pack_dir(native_harness()));
    let token = |name: &str| screen.ui().token(name).expect("a text of the game");
    let row = |name: &str, players, locked| LobbyRow {
        name: PlayerText::new(name).expect("a name"),
        players,
        capacity: 10,
        mode: token(LOBBY_MODES[0]),
        map: token(LOBBY_MAPS[0]),
        // The pack has no names of regions, as nothing tells of one.
        region: token("DOTA_Custom_Lobby_List_Region_Header"),
        locked,
    };
    let rows = vec![
        row("Friday inhouse", 7, false),
        row("Practice with friends", 2, true),
        row("One against one", 1, false),
    ];
    screen.presenter.client_mut().list_lobbies(rows);
    rest(&mut screen);
    screen.save("lobbies_listed");
    let rows = ["LobbyRow0", "LobbyRow1", "LobbyRow2", "LobbyRow3"];
    let shown = rows.map(|row| is_shown(&screen, &[row]));
    expect(
        shown,
        Expected::contract("a row for each of them", [true, true, true, false]),
    );
    let read = rows[..3].iter().map(|row| letters(&screen, &[row]));
    expect(
        read.collect::<Vec<_>>(),
        Expected::contract(
            "what is told of each",
            vec![
                "All Pick Friday inhouse 7 / 10 Dota Region".to_owned(),
                "All Pick Practice with friends 2 / 10 Dota Region".to_owned(),
                "All Pick One against one 1 / 10 Dota Region".to_owned(),
            ],
        ),
    );
    // Where a column begins, in the headings and in each row.
    let lefts = |column: &str| {
        let panels = screen.ui().panels().iter();
        let cells = panels.filter(|panel| {
            let is_of_column = panel.classes.iter().any(|class| class == column);
            is_of_column && panel.geometry.visible
        });
        let bounds = cells.map(|panel| screen.ui().viewport().physical(panel.geometry.bounds()));
        let lefts = bounds.map(|bounds| bounds[0].raw().div_euclid(64));
        lefts.collect::<Vec<_>>()
    };
    let columns = [
        "GameColumn",
        "LobbyNameColumn",
        "PlayersColumn",
        "MapColumn",
        "RegionColumn",
    ];
    let lefts = columns.map(lefts);
    let is_straight =
        |lefts: &Vec<i32>| lefts.len() == 4 && lefts.iter().all(|x| x.abs_diff(lefts[0]) <= 2);
    expect_that(
        &lefts,
        lefts.iter().all(is_straight),
        "each stands under its heading",
    );
    let tops = [0, 1, 2].map(|row| place(&screen, &[rows[row]])[1]);
    expect(
        [tops[1] - tops[0], tops[2] - tops[1]],
        Expected::contract("rows of 37 pixels", [37, 37]),
    );
    // The lock is as grey as steel, and stands before the name of the game.
    let is_locked = [0, 1, 2].map(|row| {
        let [x, y, _, height] = place(&screen, &[rows[row]]).map(|edge| edge as usize);
        let icon = screen.colours([x, y, 30, height]);
        icon.iter().filter(|[r, _, b]| *b > 110 && b > r).count() > 40
    });
    expect(
        is_locked,
        Expected::contract(
            "only the one with a password has a lock",
            [false, true, false],
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use crate::scenarios::deterministic_capture::capture_out_dir;
    use gemdota2_testkit::capture::PlayedPage;
    use std::fs;

    /// The page and a twin of it that knows where everything is.
    struct Pair {
        page: PlayedPage,
        twin: Screen,
    }

    impl Pair {
        fn click(&mut self, path: &[&str]) {
            let pixel = self.twin.middle_of(path);
            self.twin.click(path, 40);
            self.page.click(pixel).expect("click");
            self.page.frames(40).expect("let the page change");
        }

        fn write(&mut self, text: &str) {
            write(&mut self.twin, text);
            for letter in text.chars() {
                let code = format!("Key{}", letter.to_ascii_uppercase());
                let key = self.page.key(&code, &letter.to_string());
                key.expect("press a key");
            }
        }

        fn rest(&mut self) {
            rest(&mut self.twin);
            self.page.point(NOWHERE).expect("move the pointer away");
            self.page.frames(40).expect("let the page come to a stop");
        }

        /// The spots that are off on the page, whose picture is kept.
        fn off_spots(&mut self, name: &str, spots: &[Spot]) -> Vec<String> {
            let file = self.page.picture().expect("a picture of the page");
            if let Some(out) = capture_out_dir() {
                let out = out.join("chromium");
                fs::create_dir_all(&out).expect("a directory for pictures");
                let kept = fs::write(out.join(format!("{name}.png")), &file);
                kept.expect("write the picture");
            }
            off_spots(&decode_png(&file).expect("a sound picture"), spots)
        }
    }

    #[test]
    fn a_page_makes_a_lobby_and_plays_in_it() {
        let _gpu = gpu_permit();
        let pack = playable_showcase_pack_dir(native_harness());
        let mut pair = Pair {
            page: PlayedPage::open(pack, "", SCREEN).expect("open the menu"),
            twin: Screen::with_menu(pack, SCREEN),
        };
        pair.click(&["TopBarCollection"]);
        pair.rest();
        let mut off = pair.off_spots("lobbies_browser", &BROWSER);
        pair.click(&["CreateLobbyButton"]);
        pair.rest();
        let dialog = [DIALOG.as_slice(), &BEHIND].concat();
        off.extend(pair.off_spots("lobbies_create", &dialog));
        pair.click(&["LobbySettings", "GameNameTextEntry"]);
        pair.write("practice");
        pair.click(&["LobbySettings", "PasswordTextEntry"]);
        pair.write("secret");
        pair.click(&["LobbySettings", "LobbyModeDropdown"]);
        off.extend(pair.off_spots("lobbies_create_modes", &MODES));
        pair.click(&["LobbyMode1"]);
        pair.click(&["LobbySettings", "CreateButton"]);
        pair.rest();
        off.extend(pair.off_spots("lobbies_room", &ROOM));
        let made = pair.page.phase().expect("the phase");
        pair.click(&["Lobby", "LobbySlot5", "LobbySlotBackground"]);
        pair.click(&["LobbyPlayButton"]);
        let started = pair.page.phase().expect("the phase");
        pair.click(&[&hero_card(HeroId::SHADOW_FIEND)]);
        pair.click(&["LockInButton"]);
        let ready = "window.__client.phase() === 'Playing' && window.__client.is_screen_ready()";
        pair.page.wait_for(ready).expect("the match begins");
        pair.page.frames(20).expect("draw it");
        pair.off_spots("lobbies_playing", &[]);
        expect(
            (made, started, off, pair.page.errors().expect("the console")),
            Expected::contract(
                "a lobby, a draft, and the colours of the game on the way",
                (
                    "Lobby".to_owned(),
                    "Selecting".to_owned(),
                    Vec::new(),
                    Vec::new(),
                ),
            ),
        );
    }
}
