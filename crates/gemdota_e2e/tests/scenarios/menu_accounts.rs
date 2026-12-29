//! The page of the player: the matches they played, the services on which they look for more, and who they
//! are on each of them.
use super::{
    deterministic_capture::native_harness,
    hud_heroes::{expect_that, panel, place, place_of},
    menu_screens::menu_pack_dir,
    screen::Screen,
};
use gemdota_client::{Accounts, PLAIN_SERVER, plain_server};
use gemdota_coordinator::{
    AccountRules, Command as CoordinatorCommand, Connector, Descriptor, FaultKind, Features,
    TextRule, Unavailable,
    fixture::{RecordedCommand, ScriptHandle, Scripted},
};
use gemdota_engine::api::Gesture;
use gemdota_present::{Modifiers, api::HostCommand};
use gemdota_scratch::Scratch;
use gemdota_testkit::{Expected, capture::save_png, expect};
use std::fs;

const SCREEN: [u32; 2] = [1920, 1080];
const NOWHERE: [u32; 2] = [960, 1070];

fn admits_account_nickname(text: &str) -> bool {
    (3..=20).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn admits_account_login(text: &str) -> bool {
    (3..=20).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn admits_account_password(text: &str) -> bool {
    (8..=128).contains(&text.len())
}

static ACCOUNT_SERVICE: Descriptor = Descriptor {
    id: "radovid",
    offers: "DotaOSS_Services_OffersAccount",
    nickname: TextRule {
        longest: 20,
        admits: admits_account_nickname,
        fault: "DotaOSS_Accounts_BadNickname",
    },
    account: Some(AccountRules {
        login: TextRule {
            longest: 20,
            admits: admits_account_login,
            fault: "DotaOSS_Accounts_BadLogin",
        },
        password: TextRule {
            longest: 128,
            admits: admits_account_password,
            fault: "DotaOSS_Accounts_BadPassword",
        },
        has_avatar: true,
    }),
    features: Features {
        queues: true,
        ladder: true,
        lobbies: true,
    },
};

const TEST_DESCRIPTORS: [&Descriptor; 2] = [&PLAIN_SERVER, &ACCOUNT_SERVICE];

fn unavailable_coordinators() -> Vec<Box<dyn Connector>> {
    vec![plain_server(), Box::new(Unavailable(&ACCOUNT_SERVICE))]
}

fn scripted_coordinators() -> (Vec<Box<dyn Connector>>, ScriptHandle) {
    let (scripted, handle) = Scripted::new(&ACCOUNT_SERVICE);
    (vec![plain_server(), Box::new(scripted)], handle)
}

/// Two services and a profile on each, one of which has played.
const KEPT: &str = "gemdota accounts 1
service\tdotaoss\tLocal server\t127.0.0.1:7420
service\tradovid\tHome league\tplay.example.org:7070
profile\t0\tPlayer\t
profile\t1\tMidnight\tmidnight_01
match\tnpc_dota_hero_axe\tall_pick\twon\t2312 2025 12 24 21 0
match\tnpc_dota_hero_bane\tall_pick\tlost\t1874 2025 12 24 18 55
match\tnpc_dota_hero_batrider\tsolo_mid\twon\t61 2025 1 2 3 4
match\tnpc_dota_hero_alchemist\tcaptains_mode\tlost\t3725 2025 12 22 21 0
active\t1
";

fn rest(screen: &mut Screen) {
    screen.hand(Gesture::Move, NOWHERE);
    for _ in 0..30 {
        screen.settle();
    }
}

/// The page of the player on one of its tabs, with what a process before this one kept.
fn profile(kept: &str, tab: &str) -> Screen {
    profile_scripted(kept, tab).0
}

/// The page of the player backed by a scripted coordinator handle for inspecting submitted commands.
fn profile_scripted(kept: &str, tab: &str) -> (Screen, ScriptHandle) {
    let (coordinators, handle) = scripted_coordinators();
    let mut screen =
        Screen::with_coordinators(menu_pack_dir(native_harness()), SCREEN, coordinators);
    let is_taken = screen.presenter.restore_accounts(kept);
    expect(is_taken, Expected::contract("the text is whole", true));
    screen.click(&["FriendlistBottom"], 30);
    screen.click(&[tab], 0);
    rest(&mut screen);
    screen.presenter.drain_host_commands();
    drop(handle.take_recorded());
    (screen, handle)
}

/// The menu at home with what a process before this one kept.
fn home(kept: &str) -> Screen {
    let mut screen = Screen::with_coordinators(
        menu_pack_dir(native_harness()),
        SCREEN,
        unavailable_coordinators(),
    );
    let is_taken = screen.presenter.restore_accounts(kept);
    expect(is_taken, Expected::contract("the text is whole", true));
    rest(&mut screen);
    screen
}

fn is_shown(screen: &Screen, path: &[&str]) -> bool {
    let ui = screen.ui();
    ui.panel(panel(ui, path)).unwrap().geometry.visible
}

fn is_on(screen: &Screen, path: &[&str]) -> bool {
    let ui = screen.ui();
    !ui.panel(panel(ui, path)).unwrap().state.disabled
}

/// What the rows of a list say, and which of them is chosen.
fn rows(screen: &Screen, row: &str) -> (Vec<Vec<String>>, Option<usize>) {
    let ui = screen.ui();
    let shown = (0..8).filter(|n| is_shown(screen, &[&format!("{row}{n}")]));
    let shown: Vec<_> = shown.collect();
    let chosen = shown.iter().position(|n| {
        let button = panel(ui, &[&format!("{row}{n}"), "Use"]);
        ui.panel(button).unwrap().state.selected
    });
    let says = shown.iter().map(|n| screen.says(&[&format!("{row}{n}")]));
    (says.collect(), chosen)
}

fn texts_of(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// Types something else into a field.
fn fill(screen: &mut Screen, field: &str, text: &str) {
    screen.click(&[field], 2);
    screen.erase(130);
    screen.write(text);
}

/// What the player is told is wrong with a form.
fn problem(screen: &Screen, form: &str) -> Option<String> {
    screen.says(&[form]).into_iter().next()
}

/// Every command submitted to the scripted coordinator since the last check.
fn asked(handle: &ScriptHandle) -> Vec<RecordedCommand> {
    handle.take_recorded()
}

/// The text that the host is told to keep last.
fn kept(screen: &mut Screen) -> Option<String> {
    let mut commands = screen.presenter.drain_host_commands().into_iter().rev();
    commands.find_map(|command| match command {
        HostCommand::KeepAccounts(text) => Some(text),
        _ => None,
    })
}

// ---- the matches ----

/// The mean colour of the letters of a label, by the brightest pixels in it.
fn ink(screen: &Screen, id: gemdota_ui::PanelId) -> [u8; 3] {
    let colours = screen.colours(place_of(screen.ui(), id));
    let light = |colour: &[u8; 3]| colour.iter().map(|&part| u32::from(part)).sum::<u32>();
    colours.into_iter().max_by_key(light).expect("letters")
}

/// The columns are where build 7029 has them, and hold what it tells of a match: the hero, how it ended,
/// the day and the time, how long it took and what was played.
#[test]
fn matches_are_listed_as_in_the_game() {
    let _gpu = super::gpu_permit();
    let screen = profile(KEPT, "HistoryTab");
    screen.save("profile_recent_matches");
    let ui = screen.ui();
    let shown = (0..5).filter(|n| is_shown(&screen, &[&format!("Match{n}")]));
    let says = shown.map(|n| screen.says(&[&format!("Match{n}")]));
    expect(
        says.collect::<Vec<_>>(),
        Expected::contract(
            "the latest first",
            [
                ["Axe", "Win", "24/12/2025", "21:00", "38:32", "All Pick"],
                ["Bane", "Loss", "24/12/2025", "18:55", "31:14", "All Pick"],
                ["Batrider", "Win", "02/01/2025", "03:04", "1:01", "Solo Mid"],
                [
                    "Alchemist",
                    "Loss",
                    "22/12/2025",
                    "21:00",
                    "62:05",
                    "Captains Mode",
                ],
            ]
            .map(|row| texts_of(&row))
            .to_vec(),
        ),
    );
    // Left edges of the letters and the top of the first rows in the picture of the game.
    let row = panel(ui, &["Match0"]);
    let labels: Vec<_> = ui
        .descendants(row)
        .unwrap()
        .iter()
        .filter(|label| {
            label.geometry.visible && label.text.as_deref().is_some_and(|text| !text.is_empty())
        })
        .map(|label| label.id)
        .collect();
    let lefts: Vec<_> = labels.iter().map(|&label| place_of(ui, label)[0]).collect();
    let tops = [0, 1, 2].map(|n| place(ui, &[&format!("Match{n}")])[1]);
    expect_that(
        (&lefts, tops),
        tops[0].abs_diff(303) <= 2
            && tops.windows(2).all(|pair| pair[1] - pair[0] == 36)
            && [614, 864]
                .iter()
                .zip(&lefts[1..])
                .all(|(game, ours)| ours.abs_diff(*game) <= 2),
        "rows of 36 pixels from line 303 on",
    );
    let near = |colour: [u8; 3], wanted: [u8; 3]| {
        colour.iter().zip(wanted).all(|(&a, b)| a.abs_diff(b) <= 24)
    };
    let result = |n: usize| {
        let row = panel(ui, &[&format!("Match{n}")]);
        let mut within = ui.descendants(row).unwrap().iter();
        let label = within.find(|label| label.classes.iter().any(|class| class == "ResultColumn"));
        ink(&screen, label.expect("how it ended").id)
    };
    let [won, lost] = [result(0), result(1)];
    expect_that(
        (won, lost),
        near(won, [0x74, 0xb1, 0x4a]) && near(lost, [0xd8, 0x45, 0x35]),
        "a win is green and a loss is red, as in the game",
    );
}

/// The colours of a part of a picture, row by row: of the screen, or of a page that shows the same.
type Colours<'a> = &'a dyn Fn([usize; 4]) -> Vec<[u8; 3]>;

/// The box around everything in a part of a picture that is as bright as letters are: left, top, and the
/// first column and row after it.
fn letters(colours: Colours<'_>, part: [usize; 4]) -> [usize; 4] {
    const IS_LETTER: u8 = 110;
    let [left, top, width, _] = part;
    let is_letter = |colour: &[u8; 3]| colour.iter().any(|&bright| bright >= IS_LETTER);
    let lit = colours(part).iter().map(is_letter).collect::<Vec<_>>();
    let spots = lit.iter().enumerate().filter(|(_, lit)| **lit);
    let spots: Vec<_> = spots.map(|(at, _)| [at % width, at / width]).collect();
    let edge = |axis: usize| {
        let along = spots.iter().map(move |spot| spot[axis]);
        [along.clone().min(), along.max()].map(|edge| edge.expect("something is written there"))
    };
    let ([first, last], [upper, lower]) = (edge(0), edge(1));
    [left + first, top + upper, left + last + 1, top + lower + 1]
}

/// What is not where build 7029 has it in the header of the profile: the ratings at the right end of the
/// panel that begins with who the player is, one value over its name, and the matches under it from edge to
/// edge. There are more of those than in the game, which has its offers under them.
fn off_header(ui: &gemdota_ui::Ui, colours: Colours<'_>) -> Vec<String> {
    const HEADER: [usize; 4] = [264, 179, 1392, 81];
    const MATCHES: [usize; 3] = [264, 260, 1392];
    const AVATAR: [usize; 2] = [65, 65];
    /// Where the box of the rating ends, and the lines on which it and its name have their middle.
    const RATING_END: usize = 1616;
    const VALUE_LINE: usize = 209;
    const NAME_LINE: usize = 236;
    let at = |path: &[&str]| place(ui, path);
    let near = |ours: usize, game: usize| ours.abs_diff(game) <= 2;
    let is_there = |ours: &[usize], game: &[usize]| {
        ours.iter().zip(game).all(|(&ours, &game)| near(ours, game))
    };
    let page = |name| at(&["ProfilePage", name]);
    let avatar = page("@first:DOTAAvatarImage");
    let [solo, all] = ["RatingSoloMid", "RatingAllPick"].map(|name| {
        let [left, _, width, _] = page(name);
        [[VALUE_LINE, 11], [NAME_LINE, 11]].map(|[line, half]| {
            let [first, top, end, bottom] = letters(colours, [left, line - half, width, 2 * half]);
            [first, end, (top + bottom) / 2]
        })
    });
    let tabs = page("AccountsTab");
    let edge = avatar[0] + avatar[2];
    let name = letters(
        colours,
        [edge + 2, 184, page("HistoryTab")[0] - edge - 20, 50],
    );
    let checks = [
        ("the header", is_there(&page("Header"), &HEADER)),
        ("the matches", is_there(&page("RecentGames"), &MATCHES)),
        ("the avatar", is_there(&avatar[2..], &AVATAR)),
        ("the name beside the avatar", near(name[0] - edge, 10)),
        (
            "the ratings beside the tabs",
            solo[0][0] > tabs[0] + tabs[2],
        ),
        ("one rating beside the other", solo[0][1] < all[0][0]),
        (
            "the end of the last one",
            all[0][1].abs_diff(RATING_END) <= 4,
        ),
        (
            "the line of the values",
            near(solo[0][2], VALUE_LINE) && near(all[0][2], VALUE_LINE),
        ),
        (
            "the line of their names",
            near(solo[1][2], NAME_LINE) && near(all[1][2], NAME_LINE),
        ),
    ];
    let off = checks.into_iter().filter(|(_, is_right)| !is_right);
    off.map(|(what, _)| format!("{what}: {avatar:?}, {name:?}, {solo:?}, {all:?}"))
        .collect()
}

#[test]
fn the_ratings_stand_at_the_right_of_who_the_player_is_and_the_matches_under_both() {
    let _gpu = super::gpu_permit();
    let screen = profile(KEPT, "HistoryTab");
    screen.save("profile_ratings");
    expect(
        off_header(screen.ui(), &|part| screen.colours(part)),
        Expected::contract("build 7029: the header of a profile", vec![]),
    );
}

/// A name of capitals, which neither rise nor hang.
fn in_capitals() -> String {
    KEPT.replace("Midnight", "MIDNIGHT")
}

/// What is not right with the dock of the player at the lower left: it has the name alone, in the middle of
/// the avatar and as far from it as the game has it in its card of the player.
fn off_dock(screen: &Screen, colours: Colours<'_>) -> Vec<String> {
    /// From the avatar to the letters, in the card of the game.
    const GAP: usize = 17;
    let words = screen.says(&["FriendlistBottom"]);
    let ui = screen.ui();
    let [left, top, width, height] = place(ui, &["FriendlistBottom", "Header"]);
    let avatar = place(ui, &["FriendlistBottom", "@first:DOTAAvatarImage"]);
    let edge = avatar[0] + avatar[2];
    let rest = [edge + 2, top + 3, left + width - edge - 4, height - 6];
    let [first, upper, _, lower] = letters(colours, rest);
    let middle = |from: usize, to: usize| (from + to) as f32 / 2.0;
    let off = middle(upper, lower) - middle(avatar[1], avatar[1] + avatar[3]);
    let checks = [
        ("its words", words == ["MIDNIGHT"]),
        ("the gap", (first - edge).abs_diff(GAP) <= 1),
        ("the middle", off.abs() <= 1.0),
    ];
    let wrong = checks.into_iter().filter(|(_, is_right)| !is_right);
    wrong
        .map(|(what, _)| {
            format!(
                "{what}: {words:?} {} px beside, {off} px under",
                first - edge
            )
        })
        .collect()
}

#[test]
fn the_dock_has_the_name_alone_in_the_middle_beside_the_avatar() {
    let _gpu = super::gpu_permit();
    let screen = home(&in_capitals());
    screen.save("profile_dock");
    expect(
        off_dock(&screen, &|part| screen.colours(part)),
        Expected::contract("nothing is off", vec![]),
    );
}

#[test]
fn the_page_of_the_player_has_no_title_over_it_and_nothing_of_the_replays_on_it() {
    let _gpu = super::gpu_permit();
    let screen = profile(KEPT, "HistoryTab");
    let ui = screen.ui();
    let page = panel(ui, &["ProfilePage"]);
    let within = ui.descendants(page).unwrap();
    let named = |name: &str| within.iter().any(|row| row.name.as_deref() == Some(name));
    let gone = [
        "PageTitle",
        "OpenReplay",
        "RefreshHistory",
        "ReplayAction0",
        "Replay0",
    ];
    let words: Vec<_> = screen
        .says(&["ProfilePage"])
        .into_iter()
        .filter(|text| ["profile", "recordings", "replays"].contains(&text.to_lowercase().as_str()))
        .collect();
    expect(
        (gone.map(named), words),
        Expected::contract("none of them", ([false; 5], vec![])),
    );
    let tabs = ["HistoryTab", "ServicesTab", "AccountsTab"]
        .map(|tab| screen.says(&[tab]).concat().to_uppercase());
    expect(
        tabs,
        Expected::contract(
            "its three tabs",
            ["MATCH HISTORY", "SERVICES", "ACCOUNTS"].map(str::to_owned),
        ),
    );
}

// ---- the services ----

#[test]
fn services_have_a_name_an_address_and_a_type_and_nothing_else() {
    let _gpu = super::gpu_permit();
    let mut screen = profile(KEPT, "ServicesTab");
    screen.save("profile_services");
    let used_by = |who: &str| format!("Cannot be removed: used by {who}");
    let row = |[name, address, kind]: [&str; 3], reason: Option<String>| {
        let mut row = texts_of(&[name, address]);
        row.extend(reason);
        row.extend(texts_of(&[kind, "EDIT", "REMOVE"]));
        row
    };
    let local = row(
        ["Local server", "127.0.0.1:7420", "dotaoss"],
        Some(used_by("Player")),
    );
    let home = row(
        ["Home league", "play.example.org:7070", "radovid"],
        Some(used_by("Midnight")),
    );
    expect(
        screen.says(&["ProfileServices"]),
        Expected::contract(
            "the list with why a service stays, and the button that adds to it",
            [local.clone(), home.clone(), texts_of(&["ADD SERVICE"])].concat(),
        ),
    );
    expect(
        rows(&screen, "Service"),
        Expected::contract(
            "the one of the player who is active is chosen",
            (vec![local.clone(), home.clone()], Some(1)),
        ),
    );

    // A new one. It is told what is wrong before it is taken.
    screen.click(&["AddService"], 0);
    rest(&mut screen);
    let types = [
        "ServiceType0",
        "ServiceType1",
        "ServiceType2",
        "ServiceType3",
    ];
    let offered: Vec<_> = types
        .iter()
        .filter(|kind| is_shown(&screen, &[kind]))
        .map(|kind| screen.says(&[kind]).concat())
        .collect();
    screen.click(&["SaveService"], 2);
    let unnamed = problem(&screen, "ServiceProblem");
    screen.click(&["ServiceType0"], 2);
    fill(&mut screen, "ServiceName", "Friends");
    screen.click(&["SaveService"], 2);
    let without_address = problem(&screen, "ServiceProblem");
    fill(&mut screen, "ServiceAddress", "10.0.0.7 7420");
    screen.click(&["SaveService"], 2);
    let with_space = problem(&screen, "ServiceProblem");
    rest(&mut screen);
    screen.save("profile_service_problem");
    fill(&mut screen, "ServiceAddress", "10.0.0.7:7420");
    screen.click(&["SaveService"], 0);
    rest(&mut screen);
    let bad = Some("A service needs an address without spaces.".to_owned());
    expect(
        (offered, unnamed, without_address, with_space),
        Expected::contract(
            "two types, and what a service needs",
            (
                texts_of(&["DOTAOSS", "RADOVID"]),
                Some("A service needs a name.".to_owned()),
                bad.clone(),
                bad,
            ),
        ),
    );
    let friends = row(["Friends", "10.0.0.7:7420", "dotaoss"], None);
    expect(
        (
            rows(&screen, "Service"),
            is_shown(&screen, &["ServiceForm"]),
        ),
        Expected::contract(
            "it is in the list, and the form is gone",
            ((vec![local, home.clone(), friends], Some(1)), false),
        ),
    );

    // It becomes the active one, is called otherwise, and cannot go while a profile is of it.
    let removable =
        |screen: &Screen| [0, 1, 2].map(|n| is_on(screen, &[&format!("Service{n}"), "Remove"]));
    let before = removable(&screen);
    screen.click(&["Service2", "Use"], 5);
    let used = rows(&screen, "Service").1;
    expect(
        (before, used, removable(&screen)),
        Expected::contract(
            "one that nobody has a profile on can go",
            ([false, false, true], Some(2), [false; 3]),
        ),
    );
    screen.click(&["Service2", "Edit"], 5);
    fill(&mut screen, "ServiceName", "Office");
    screen.key("Escape", Modifiers::default(), true);
    screen.key("Escape", Modifiers::default(), false);
    screen.click(&["SaveService"], 5);
    let names = rows(&screen, "Service")
        .0
        .into_iter()
        .map(|row| row[0].clone());
    expect(
        names.collect::<Vec<_>>(),
        Expected::contract(
            "its new name",
            texts_of(&["Local server", "Home league", "Office"]),
        ),
    );
    // What the host keeps has all of it.
    let text = kept(&mut screen).expect("the host keeps the services");
    let again = profile(&text, "ServicesTab");
    expect(
        rows(&again, "Service"),
        Expected::contract(
            "the next start has the same services",
            rows(&screen, "Service"),
        ),
    );
}

/// A service of another type may not take the names that its profiles have. The player is told whose, and
/// what the names must be like, and nothing is lost.
#[test]
fn a_service_does_not_become_one_that_does_not_take_its_profiles() {
    let _gpu = super::gpu_permit();
    let kept_before = KEPT.replace(
        "profile\t1",
        "profile\t0\tNight owl\t\nprofile\t0\tab\t\nprofile\t1",
    );
    let kept_before = kept_before.replace("active\t1", "active\t3");
    let mut screen = profile(&kept_before, "ServicesTab");
    let before = screen.presenter.client().accounts().clone();
    screen.click(&["Service0", "Edit"], 5);
    screen.click(&["ServiceType1"], 5);
    screen.click(&["SaveService"], 5);
    rest(&mut screen);
    screen.save("profile_service_conflict");
    let told = ["ServiceProblem", "ServiceConflict"].map(|line| screen.says(&[line]).concat());
    expect(
        (told, is_shown(&screen, &["ServiceForm"])),
        Expected::contract(
            "the rule of a service with accounts, and those who do not meet it",
            (
                [
                    "A nickname has 3 to 20 letters, digits and underscores.".to_owned(),
                    "Rename first: Night owl, ab".to_owned(),
                ],
                true,
            ),
        ),
    );
    expect(
        (
            screen.presenter.client().accounts() == &before,
            kept(&mut screen),
        ),
        Expected::contract("nothing is changed, and nothing written", (true, None)),
    );
    // More names than the line has room for end before the type of the service.
    let reason = place(screen.ui(), &["Service0", "Reason"]);
    let kind = {
        let row = screen.ui().descendants(panel(screen.ui(), &["Service0"]));
        let mut labels = row.expect("the row of the service").iter();
        let kind = labels.find(|label| label.text.as_deref() == Some("dotaoss"));
        place_of(screen.ui(), kind.expect("the type of the service").id)
    };
    let [reason, kind] = [reason, kind].map(|part| letters(&|part| screen.colours(part), part));
    expect_that(
        (reason, kind),
        reason[2] + 12 <= kind[0],
        "the reason keeps its distance from the type",
    );
    // The type that it has is still good, and the line about the others goes with the problem.
    screen.click(&["ServiceType0"], 5);
    fill(&mut screen, "ServiceName", "Office");
    screen.click(&["SaveService"], 5);
    let text = kept(&mut screen).expect("the host keeps the services");
    let accounts =
        Accounts::from_text(&text, &TEST_DESCRIPTORS).expect("the next start can read it");
    let nicknames = accounts.profiles().iter();
    let nicknames: Vec<_> = nicknames.map(|one| one.nickname.as_str()).collect();
    expect(
        (accounts.services()[0].name.as_str(), nicknames),
        Expected::contract(
            "everybody is still there",
            ("Office", vec!["Player", "Night owl", "ab", "Midnight"]),
        ),
    );
    screen.click(&["Service1", "Edit"], 5);
    expect(
        ["ServiceProblem", "ServiceConflict"].map(|line| is_shown(&screen, &[line])),
        Expected::contract("another form begins without a problem", [false; 2]),
    );
}

/// How bright the letters of a button are and its ground is, from 0 to 1, as the eye sees them.
fn button_brightness(screen: &Screen, path: &[&str]) -> [f32; 2] {
    let [x, y, width, height] = place(screen.ui(), path);
    let colours = screen.colours([x + 4, y + 4, width - 8, height - 8]);
    let linear = |part: u8| (f32::from(part) / 255.0).powf(2.2);
    let bright = |[r, g, b]: [u8; 3]| 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
    let mut bright: Vec<f32> = colours.into_iter().map(bright).collect();
    bright.sort_by(f32::total_cmp);
    [bright[bright.len() - 6], bright[bright.len() / 2]]
}

/// The stock button that is off has dark letters on a dark ground.
#[test]
fn what_cannot_be_pressed_can_still_be_read() {
    let _gpu = super::gpu_permit();
    let screen = profile(KEPT, "ServicesTab");
    let [letters, ground] = button_brightness(&screen, &["Service0", "Remove"]);
    let [lit, _] = button_brightness(&screen, &["Service0", "Edit"]);
    let contrast = (letters + 0.05) / (ground + 0.05);
    expect_that(
        (letters, ground, lit, contrast),
        contrast >= 4.5 && lit > 1.5 * letters,
        "at least 4.5 to 1, and darker than what can be pressed",
    );
}

#[test]
fn a_service_goes_when_the_player_is_sure() {
    let _gpu = super::gpu_permit();
    let text = KEPT.replace("profile\t0", "service\tdotaoss\tOld one\told:1\nprofile\t0");
    let mut screen = profile(&text, "ServicesTab");
    let count = |screen: &Screen| rows(screen, "Service").0.len();
    screen.click(&["Service2", "Remove"], 5);
    let asked = screen.says(&["Service2", "Remove"]).concat();
    let still = count(&screen);
    screen.click(&["AddService"], 5);
    screen.click(&["CancelService"], 5);
    screen.click(&["Service2", "Remove"], 5);
    let forgotten = count(&screen);
    screen.click(&["Service2", "Remove"], 5);
    expect(
        (asked, still, forgotten, count(&screen)),
        Expected::contract(
            "the second click in a row takes it away",
            ("SURE?".to_owned(), 3, 3, 2),
        ),
    );
}

// ---- the profiles ----

/// The fields of the open form that one can see.
fn fields(screen: &Screen) -> Vec<&'static str> {
    let all = [
        "AvatarField",
        "NicknameEntry",
        "LoginEntry",
        "PasswordEntry",
        "NewPasswordEntry",
        "EnterAccount",
        "Register",
        "ChangePassword",
        "DeleteAccount",
    ];
    let shown = all
        .into_iter()
        .filter(|field| is_shown(screen, &["ProfileForm", field]));
    shown.collect()
}

#[test]
fn a_profile_has_the_fields_that_its_service_knows() {
    let _gpu = super::gpu_permit();
    let mut screen = profile(KEPT, "AccountsTab");
    screen.click(&["Profile0", "Edit"], 0);
    rest(&mut screen);
    let of_server = fields(&screen);
    screen.save("profile_account_of_server");
    screen.click(&["ServiceChoice1"], 0);
    rest(&mut screen);
    let moved = fields(&screen);
    screen.click(&["CancelProfile"], 5);
    screen.click(&["Profile1", "Edit"], 0);
    rest(&mut screen);
    screen.save("profile_accounts");
    let of_league = fields(&screen);
    let everything = vec![
        "AvatarField",
        "NicknameEntry",
        "LoginEntry",
        "PasswordEntry",
        "NewPasswordEntry",
        "EnterAccount",
        "Register",
        "ChangePassword",
        "DeleteAccount",
    ];
    expect(
        (of_server, moved, of_league),
        Expected::contract(
            "a name for a server, and an account for a service that has them",
            (vec!["NicknameEntry"], everything.clone(), everything),
        ),
    );
    // Nothing of the form hangs out of the page.
    let form = place(screen.ui(), &["ProfileForm"]);
    let page = place(screen.ui(), &["StatsContents"]);
    let last = place(screen.ui(), &["DeleteAccount"]);
    expect_that(
        (form, page, last),
        form[1] + form[3] <= page[1] + page[3]
            && form[0] + form[2] <= page[0] + page[2]
            && last[0] + last[2] <= form[0] + form[2]
            && last[1] + last[3] <= form[1] + form[3],
        "all of it is within the page",
    );
    // A row without room squeezes its last button, and the letters stay where they are.
    let ways = [
        "EnterAccount",
        "Register",
        "ChangePassword",
        "DeleteAccount",
    ];
    let sides = ways.map(|way| {
        let [left, top, width, height] = place(screen.ui(), &[way]);
        let within = [left + 3, top + 3, width - 6, height - 6];
        let [first, _, end, _] = letters(&|part| screen.colours(part), within);
        [first - left, left + width - end]
    });
    expect_that(
        sides,
        sides
            .iter()
            .all(|[before, behind]| before.abs_diff(*behind) <= 2 && *before >= 12),
        "the letters of each are in its middle",
    );
}

#[test]
fn profiles_are_added_chosen_and_removed() {
    let _gpu = super::gpu_permit();
    let mut screen = profile(KEPT, "AccountsTab");
    let buttons = ["EDIT", "REMOVE"];
    let player = texts_of(&[&["Player", "Local server"][..], &buttons].concat());
    let midnight = texts_of(&[&["Midnight", "midnight_01", "Home league"][..], &buttons].concat());
    expect(
        rows(&screen, "Profile"),
        Expected::contract(
            "each with its service",
            (vec![player.clone(), midnight.clone()], Some(1)),
        ),
    );
    screen.click(&["AddProfile"], 5);
    screen.click(&["ServiceChoice0"], 5);
    screen.click(&["SaveProfile"], 5);
    let nameless = problem(&screen, "ProfileProblem");
    fill(&mut screen, "NicknameEntry", "June");
    screen.click(&["SaveProfile"], 5);
    let june = texts_of(&[&["June", "Local server"][..], &buttons].concat());
    expect(
        (nameless, rows(&screen, "Profile")),
        Expected::contract(
            "a nickname is all that a server asks for",
            (
                Some("A server does not take this nickname.".to_owned()),
                (vec![player.clone(), midnight, june.clone()], Some(1)),
            ),
        ),
    );
    screen.click(&["Profile2", "Use"], 5);
    let (_, chosen) = rows(&screen, "Profile");
    screen.click(&["ServicesTab"], 5);
    let (_, service) = rows(&screen, "Service");
    screen.click(&["TopBarHome"], 40);
    let dock = screen.says(&["FriendlistBottom"])[0].clone();
    screen.click(&["FriendlistBottom"], 40);
    expect(
        (dock, chosen, service),
        Expected::contract(
            "June plays now, on the server of June",
            ("June".to_owned(), Some(2), Some(0)),
        ),
    );
    screen.click(&["AccountsTab"], 5);
    for _ in 0..2 {
        screen.click(&["Profile1", "Remove"], 5);
    }
    expect(
        rows(&screen, "Profile"),
        Expected::contract("June still plays", (vec![player, june], Some(1))),
    );
    for _ in 0..2 {
        screen.click(&["Profile1", "Remove"], 5);
    }
    expect(
        (
            rows(&screen, "Profile").1,
            is_on(&screen, &["Profile0", "Remove"]),
        ),
        Expected::contract("somebody always plays", (Some(0), false)),
    );
}

/// The same limits as the service has: a login of 3 to 20 small letters, digits and underscores, a
/// nickname that may have capitals too, and a password of 8 to 128 bytes.
#[test]
fn an_account_is_asked_for_only_with_what_the_service_takes() {
    let _gpu = super::gpu_permit();
    let (mut screen, handle) = profile_scripted(KEPT, "AccountsTab");
    screen.click(&["Profile1", "Edit"], 5);
    let mut told = Vec::new();
    for (field, text) in [
        ("NicknameEntry", "ab"),
        ("NicknameEntry", "with space"),
        ("NicknameEntry", "Night_Owl"),
        ("LoginEntry", "Midnight"),
        ("LoginEntry", "midnight_01"),
        ("PasswordEntry", "seven77"),
    ] {
        fill(&mut screen, field, text);
        screen.click(&["EnterAccount"], 2);
        told.push(problem(&screen, "ProfileProblem"));
    }
    screen.save("profile_account_problem");
    let nickname = Some("A nickname has 3 to 20 letters, digits and underscores.".to_owned());
    let login = Some("A login has 3 to 20 small letters, digits and underscores.".to_owned());
    let password = Some("A password has 8 to 128 bytes.".to_owned());
    expect(
        (told, asked(&handle)),
        Expected::contract(
            "each is told of until it is right, and the service hears nothing",
            (
                vec![
                    nickname.clone(),
                    nickname,
                    password.clone(),
                    login,
                    password.clone(),
                    password,
                ],
                vec![],
            ),
        ),
    );
    let mut requests = Vec::new();
    for (button, new) in [
        ("EnterAccount", None),
        ("Register", None),
        ("ChangePassword", Some("eight888")),
        ("DeleteAccount", None),
    ] {
        fill(&mut screen, "PasswordEntry", "correct horse");
        if let Some(new) = new {
            fill(&mut screen, "NewPasswordEntry", new);
        }
        let field = screen.says(&["PasswordEntry"]).concat();
        screen.click(&[button], 2);
        for rec in asked(&handle) {
            let secret = match &rec.command {
                CoordinatorCommand::LogIn { password, .. }
                | CoordinatorCommand::Register { password, .. }
                | CoordinatorCommand::DeleteAccount { password } => {
                    vec![password.expose().to_owned()]
                }
                CoordinatorCommand::ChangePassword { current, new } => {
                    vec![current.expose().to_owned(), new.expose().to_owned()]
                }
                _ => vec![],
            };
            let is_secret =
                !format!("{:?}", rec.command).contains("horse") && !field.contains("horse");
            requests.push((ACCOUNT_SERVICE.id, rec.address, secret, is_secret));
        }
        let left = screen.says(&["PasswordEntry"]).concat();
        expect(
            left,
            Expected::contract("the password does not stay in the form", String::new()),
        );
    }
    let to_league = |secrets: &[&str]| {
        (
            "radovid",
            "play.example.org:7070".to_owned(),
            texts_of(secrets),
            true,
        )
    };
    expect(
        requests,
        Expected::contract(
            "the service of the profile is asked, and no line and no field shows the password",
            vec![
                to_league(&["correct horse"]),
                to_league(&["correct horse"]),
                to_league(&["correct horse", "eight888"]),
                to_league(&["correct horse"]),
            ],
        ),
    );
    handle.queue_reply(Err(FaultKind::Unreachable.into()));
    fill(&mut screen, "PasswordEntry", "correct horse");
    screen.click(&["EnterAccount"], 2);
    let notice = problem(&screen, "AccountsNotice");
    expect(
        notice.is_some_and(|notice| notice.starts_with("This build cannot reach services")),
        Expected::contract("a service that cannot be reached says so", true),
    );
    let text = kept(&mut screen).unwrap_or_default();
    expect(
        text.contains("horse"),
        Expected::contract("nor is it kept", false),
    );
}

/// A file with a picture of one colour.
fn picture(scratch: &Scratch, side: u32, colour: [u8; 4]) -> Vec<u8> {
    let path = scratch.join("picture.png");
    let pixels = colour.repeat((side * side) as usize);
    save_png(&path, side, side, &pixels).expect("write a picture");
    fs::read(path).expect("read it")
}

#[test]
fn an_avatar_is_chosen_shown_kept_and_taken_away() {
    const ORANGE: [u8; 4] = [240, 120, 20, 255];
    let _gpu = super::gpu_permit();
    let scratch = Scratch::new("avatars");
    let (mut screen, handle) = profile_scripted(KEPT, "AccountsTab");
    let is_orange = |screen: &Screen, path: &[&str]| {
        let [x, y, width, height] = place(screen.ui(), path);
        let middle = screen.colours([x + width / 4, y + height / 4, width / 2, height / 2]);
        let near = |colour: &[u8; 3]| colour.iter().zip(ORANGE).all(|(&a, b)| a.abs_diff(b) <= 6);
        middle.iter().filter(|colour| near(colour)).count() * 10 > middle.len() * 9
    };
    screen.click(&["Profile1", "Edit"], 5);
    screen.click(&["ChooseAvatar"], 5);
    let is_asked = screen
        .presenter
        .drain_host_commands()
        .contains(&HostCommand::ChooseAvatar);
    screen
        .presenter
        .on_avatar_chosen(&picture(&scratch, 128, ORANGE));
    screen.settle();
    let small = problem(&screen, "ProfileProblem");
    screen.presenter.on_avatar_chosen(b"GIF89a");
    screen.settle();
    let foreign = problem(&screen, "ProfileProblem");
    screen
        .presenter
        .on_avatar_chosen(&picture(&scratch, 256, ORANGE));
    rest(&mut screen);
    screen.save("profile_avatar_chosen");
    let bad = Some("An avatar is a still PNG of 256 by 256 pixels, of 48 KiB at most.".to_owned());
    expect(
        (
            is_asked,
            small,
            foreign,
            problem(&screen, "ProfileProblem"),
            is_orange(&screen, &["AvatarPreview"]),
            is_orange(&screen, &["Profile1", "Avatar"]),
        ),
        Expected::contract(
            "only a picture that the service takes, and nothing is changed before it is saved",
            (true, bad.clone(), bad, None, true, false),
        ),
    );
    screen.click(&["SaveProfile"], 0);
    rest(&mut screen);
    screen.save("profile_avatar_saved");
    let commands = screen.presenter.drain_host_commands();
    let is_told = asked(&handle).iter().any(|rec| {
        matches!(
            &rec.command,
            CoordinatorCommand::SetAvatar(bytes) if bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        )
    });
    let text = commands.iter().find_map(|command| match command {
        HostCommand::KeepAccounts(text) => Some(text.clone()),
        _ => None,
    });
    let shown = |screen: &Screen| {
        [
            &["Profile1", "Avatar"][..],
            &["ProfilePage", "@first:DOTAAvatarImage"],
        ]
        .map(|place| is_orange(screen, place))
    };
    expect(
        (is_told, shown(&screen)),
        Expected::contract(
            "in the list and over the page, and the service is told",
            (true, [true; 2]),
        ),
    );
    screen.click(&["TopBarHome"], 0);
    rest(&mut screen);
    screen.save("profile_avatar_in_dock");
    expect(
        is_orange(&screen, &["FriendlistBottom", "@first:DOTAAvatarImage"]),
        Expected::contract("and in the dock of every other page", true),
    );
    let (mut again, again_handle) =
        profile_scripted(&text.expect("the host keeps it"), "AccountsTab");
    expect(
        shown(&again),
        Expected::contract("it is there at the next start", [true; 2]),
    );
    again.click(&["Profile1", "Edit"], 5);
    again.click(&["RemoveAvatar"], 5);
    again.click(&["SaveProfile"], 0);
    rest(&mut again);
    let is_told = asked(&again_handle)
        .iter()
        .any(|rec| rec.command == CoordinatorCommand::RemoveAvatar);
    expect(
        (is_told, shown(&again)),
        Expected::contract("and is gone when it is taken away", (true, [false; 2])),
    );
}

/// Nothing of a text that somebody else wrote or a disk damaged gets into the menu.
#[test]
fn a_damaged_text_is_left_alone() {
    let _gpu = super::gpu_permit();
    let mut screen = Screen::with_coordinators(
        menu_pack_dir(native_harness()),
        SCREEN,
        unavailable_coordinators(),
    );
    let before = screen.presenter.client().accounts().clone();
    let damaged = [
        String::new(),
        KEPT.replace("accounts 1", "accounts 2"),
        KEPT.replace("active\t1", "active\t2"),
        KEPT.replace("active\t1\n", ""),
        KEPT.replace("radovid", "other"),
        KEPT.replace("profile\t1", "profile\t7"),
        KEPT.replace("Midnight", "Mid night"),
        KEPT.replace("midnight_01", "Midnight"),
        KEPT.replace("won", "drawn"),
        KEPT.replace("2025 12 24 21 0", "2025 13 24 21 0"),
        KEPT.replace("active", "avatar\t00ff\nactive"),
        KEPT.replace("active", "what\tis this\nactive"),
        KEPT.replace("127.0.0.1:7420", "127.0.0.1 7420"),
        KEPT.replace("\nprofile\t0", &"\nservice\tdotaoss\tOne\tone:1".repeat(9)),
    ];
    let taken: Vec<_> = damaged
        .iter()
        .enumerate()
        .filter(|(_, text)| screen.presenter.restore_accounts(text))
        .map(|(number, _)| number)
        .collect();
    expect(
        (taken, screen.presenter.client().accounts() == &before),
        Expected::contract("none of them is taken", (vec![], true)),
    );
    let is_taken = screen.presenter.restore_accounts(KEPT);
    let text = screen.presenter.client().accounts().to_text();
    expect(
        (is_taken, text.as_str()),
        Expected::contract("a whole one is written as it was read", (true, KEPT)),
    );
}

/// Whatever a command line says, the next start can read what was kept of it.
#[test]
fn a_server_of_the_command_line_is_kept_with_a_name_that_it_takes() {
    let of = |address: &str, nickname: &str| {
        let mut accounts = Accounts::default();
        accounts.aim_at(address, nickname);
        let is_whole =
            Accounts::from_text(&accounts.to_text(), &TEST_DESCRIPTORS).as_ref() == Some(&accounts);
        let service = accounts.service().address.clone();
        (service, accounts.profile().nickname.clone(), is_whole)
    };
    let kept = |address: &str, nickname: &str| (address.to_owned(), nickname.to_owned(), true);
    let long = "a".repeat(400);
    expect(
        [
            of("10.0.0.7:7420", "June"),
            of("10.0.0.7:7420", "tab\there"),
            of("10.0.0.7:7420", &long),
            of("10.0.0.7:7420", ""),
            of("two words", "June"),
            of(&long, "June"),
        ],
        Expected::contract(
            "the server and the name, unless one of them is none",
            [
                kept("10.0.0.7:7420", "June"),
                kept("10.0.0.7:7420", "Player"),
                kept("10.0.0.7:7420", "Player"),
                kept("10.0.0.7:7420", "Player"),
                kept("127.0.0.1:7420", "Player"),
                kept("127.0.0.1:7420", "Player"),
            ],
        ),
    );
    let mut accounts = Accounts::from_text(KEPT, &TEST_DESCRIPTORS).expect("a whole text");
    accounts.aim_at("10.0.0.7:7420", "June");
    accounts.aim_at("127.0.0.1:7420", "Player");
    expect(
        (
            accounts.services().len(),
            accounts.profiles().len(),
            accounts.active(),
        ),
        Expected::contract(
            "nothing of the player's own is changed, or added twice",
            (3, 3, 0),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use crate::scenarios::{deterministic_capture::capture_out_dir, screen::look_at_page};
    use gemdota_testkit::capture::{PlayedPage, decode_png};

    /// The dock and the header of the profile are in a browser where they are on the desktop.
    #[test]
    fn a_page_shows_who_the_player_is_where_the_desktop_does() {
        let _gpu = super::super::gpu_permit();
        let pack = menu_pack_dir(native_harness());
        let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu in a browser");
        let keep = format!(
            "localStorage.setItem('gemdota.accounts', {:?})",
            in_capitals()
        );
        page.eval(&keep).expect("keep what a page before kept");
        page.reload().expect("load the page anew");
        let mut twin = home(&in_capitals());
        page.point(NOWHERE).expect("move the pointer away");
        page.frames(40).expect("let the menu come");
        let mut off = off_dock(&twin, &look_at_page(&mut page, "profile_dock", SCREEN));
        let button = twin.middle_of(&["FriendlistBottom"]);
        twin.click(&["FriendlistBottom"], 30);
        rest(&mut twin);
        page.click(button).expect("open the profile");
        page.point(NOWHERE).expect("move the pointer away");
        page.frames(60).expect("let the page come");
        let header = look_at_page(&mut page, "profile_ratings", SCREEN);
        off.extend(off_header(twin.ui(), &header));
        expect(
            (off, page.errors().expect("read the console")),
            Expected::contract("nothing is off", (vec![], vec![])),
        );
    }

    /// A page neither reads nor writes over what a newer one has kept, or what is damaged.
    #[test]
    fn a_page_sets_aside_what_it_cannot_read_of_who_the_player_is() {
        const KEY: &str = "localStorage.getItem('gemdota.accounts";
        let _gpu = super::super::gpu_permit();
        let pack = menu_pack_dir(native_harness());
        let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu in a browser");
        let mut twin = Screen::with_coordinators(pack, SCREEN, unavailable_coordinators());
        let mut seen = Vec::new();
        for (key, text) in [
            ("", KEPT.replace("accounts 1", "accounts 2")),
            ("-2", "a disk has eaten the rest".to_owned()),
        ] {
            let keep = format!("localStorage.setItem('gemdota.accounts', {text:?})");
            page.eval(&keep).expect("keep what another page kept");
            page.reload().expect("load the page anew");
            // Whoever adds a service has the page keep them all.
            for path in [&["FriendlistBottom"][..], &["ServicesTab"], &["AddService"]] {
                page.click(twin.middle_of(path)).expect("click");
                twin.click(path, 40);
                page.frames(40).expect("let the page change");
            }
            for (field, words) in [("ServiceName", "friends"), ("ServiceAddress", "friends:1")] {
                page.click(twin.middle_of(&[field])).expect("click");
                twin.click(&[field], 5);
                for letter in words.chars() {
                    let code = match letter {
                        ':' => "Semicolon".to_owned(),
                        '1' => "Digit1".to_owned(),
                        _ => format!("Key{}", letter.to_ascii_uppercase()),
                    };
                    page.key(&code, &letter.to_string()).expect("a letter");
                }
                twin.write(words);
            }
            page.click(twin.middle_of(&["SaveService"])).expect("click");
            page.frames(10).expect("let it be kept");
            let mut read = |key: &str| {
                let read = page.eval(&format!("{KEY}{key}')")).expect("ask for it");
                read.as_str().unwrap_or_default().to_owned()
            };
            let is_aside = read(&format!(".damaged{key}")) == text;
            let now = Accounts::from_text(&read(""), &TEST_DESCRIPTORS);
            let names = now.map(|now| now.services().iter().map(|one| one.name.clone()).collect());
            seen.push((is_aside, names));
            twin = Screen::with_coordinators(pack, SCREEN, unavailable_coordinators());
        }
        let first = ["Local server", "friends"].map(str::to_owned).to_vec();
        expect(
            seen,
            Expected::contract(
                "each is still there under another name, and the new one is kept",
                vec![(true, Some(first.clone())), (true, Some(first))],
            ),
        );
    }

    /// The page keeps the services and the profiles for the next one, and takes a picture for an avatar.
    #[test]
    fn a_page_keeps_who_the_player_is_and_takes_an_avatar() {
        const ORANGE: [u8; 4] = [240, 120, 20, 255];
        let _gpu = super::super::gpu_permit();
        let scratch = Scratch::new("avatars_of_a_page");
        picture(&scratch, 256, ORANGE);
        let pack = menu_pack_dir(native_harness());
        let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu in a browser");
        let keep = format!("localStorage.setItem('gemdota.accounts', {KEPT:?})");
        page.eval(&keep).expect("keep what a page before kept");
        page.reload().expect("load the page anew");
        // It is where the page is, and tells where everything is.
        let mut twin = Screen::with_coordinators(pack, SCREEN, unavailable_coordinators());
        twin.presenter.restore_accounts(KEPT);
        let mut click = |page: &mut PlayedPage, path: &[&str]| {
            page.click(twin.middle_of(path)).expect("click");
            twin.click(path, 40);
            page.frames(40).expect("let the page change");
        };
        click(&mut page, &["FriendlistBottom"]);
        click(&mut page, &["AccountsTab"]);
        click(&mut page, &["Profile1", "Edit"]);
        let file = scratch.join("picture.png");
        page.choose_file("avatar", &file).expect("choose a picture");
        page.frames(20).expect("let it be read");
        click(&mut page, &["SaveProfile"]);
        page.point(NOWHERE).expect("move the pointer away");
        page.reload().expect("load the page anew");
        let kept = page.eval("localStorage.getItem('gemdota.accounts')");
        let kept = kept.expect("ask for it").as_str().map(str::to_owned);
        let has_avatar = kept.is_some_and(|text| {
            text.contains("profile\t1\tMidnight\tmidnight_01\navatar\t89504e47")
        });
        let shown = page.picture().expect("a picture of the page");
        if let Some(out) = capture_out_dir() {
            let out = out.join("chromium");
            fs::create_dir_all(&out).expect("a directory for pictures");
            fs::write(out.join("profile_avatar.png"), &shown).expect("write the picture");
        }
        let shown = decode_png(&shown).expect("a sound picture");
        let home = Screen::with_menu(pack, SCREEN);
        let [x, y, width, height] =
            place(home.ui(), &["FriendlistBottom", "@first:DOTAAvatarImage"]);
        let middle = 4 * ((y + height / 2) * SCREEN[0] as usize + x + width / 2);
        let near = shown[middle..middle + 3]
            .iter()
            .zip(ORANGE)
            .all(|(&a, b)| a.abs_diff(b) <= 6);
        expect(
            (has_avatar, near, page.errors().expect("read the console")),
            Expected::contract(
                "the page after it has the avatar, and shows it in the dock",
                (true, true, vec![]),
            ),
        );
    }
}
