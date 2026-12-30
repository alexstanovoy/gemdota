//! The ladder: which of the players it shows, in which order, and how one looks for a name in it.
use super::{
    deterministic_capture::native_harness,
    hud_heroes::{expect_that, panel, place},
    menu_screens::menu_pack_dir,
    screen::Screen,
};
use gemdota_engine::api::Gesture;
use gemdota_testkit::{Expected, expect};
use gemdota_ui::{
    PlayerText,
    menu::{LadderRow, MAX_LADDER_ROWS},
};

const SCREEN: [u32; 2] = [1920, 1080];
const NOWHERE: [u32; 2] = [960, 1070];

fn rest(screen: &mut Screen) {
    screen.hand(Gesture::Move, NOWHERE);
    for _ in 0..30 {
        screen.settle();
    }
}

/// The ladder with so many players, the best one first.
fn ladder(players: u32) -> Screen {
    let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), SCREEN);
    let rows = (1..=players).map(|rank| LadderRow {
        rank,
        player: PlayerText::new(&format!("Player_{rank:03}")).expect("a name"),
        avatar: None,
        rating: 3000 - rank as i32,
        confidence: 60,
        games: 100 + rank,
        wins: 60,
        losses: 40 + rank,
    });
    screen.presenter.client_mut().list_ladder(rows.collect());
    screen.click(&["TopBarLearn"], 0);
    rest(&mut screen);
    screen
}

/// The names of the players that one can see without scrolling.
fn players(screen: &Screen) -> Vec<String> {
    let ui = screen.ui();
    let [_, top, _, height] = place(ui, &["LadderRows"]);
    let rows = (0..MAX_LADDER_ROWS).filter_map(|row| {
        let row = format!("LadderRow{row}");
        let line = ui.panel(panel(ui, &[&row])).unwrap();
        if !line.geometry.visible {
            return None;
        }
        let [_, y, _, high] = place(ui, &[&row]);
        (y + high / 2 >= top && y + high / 2 < top + height)
            .then(|| screen.says(&[&row])[1].clone())
    });
    rows.collect()
}

#[test]
fn the_modes_the_kinds_of_players_and_the_search_stand_on_one_line_over_the_table() {
    let _gpu = super::gpu_permit();
    let screen = ladder(100);
    screen.save("ladder");
    let ui = screen.ui();
    let named = |name: &str| {
        ui.panels()
            .iter()
            .any(|row| row.name.as_deref() == Some(name))
    };
    let gone = ["PageTitle", "LadderService", "LadderPrevious", "LadderNext"];
    expect(
        gone.map(named),
        Expected::contract("no second title, no address and no pages", [false; 4]),
    );
    let controls = [
        "LadderMode0",
        "LadderMode1",
        "HumansTab",
        "BotsTab",
        "LadderSearch",
    ];
    let words = controls[..4]
        .iter()
        .map(|control| screen.says(&[control])[0].to_uppercase());
    expect(
        words.collect::<Vec<_>>(),
        Expected::contract(
            "from left to right",
            ["SOLO MID", "ALL PICK", "HUMANS", "BOTS"]
                .map(str::to_owned)
                .to_vec(),
        ),
    );
    let places = controls.map(|control| place(ui, &[control]));
    let middle = |[_, y, _, height]: [usize; 4]| y + height / 2;
    let is_in_order = places
        .windows(2)
        .all(|pair| pair[0][0] + pair[0][2] <= pair[1][0]);
    let is_level = places
        .iter()
        .all(|&at| middle(at).abs_diff(middle(places[4])) <= 1);
    let table = place(ui, &["LadderTable"]);
    let search = places[4];
    expect_that(
        (places, table),
        is_in_order && is_level && (search[0] + search[2]).abs_diff(table[0] + table[2]) <= 1,
        "one after the other on one line, which ends where the table does",
    );
    let dock = place(ui, &["FriendlistBottom"]);
    expect_that(
        (table, dock),
        table[1] + table[3] <= dock[1],
        "the table ends over the dock of the player",
    );
}

#[test]
fn a_hundred_players_are_in_one_list_that_scrolls_from_the_first_to_the_last() {
    let _gpu = super::gpu_permit();
    let mut screen = ladder(130);
    let first = players(&screen);
    let pixel = screen.middle_of(&["LadderRows"]);
    screen.hand(Gesture::Move, pixel);
    let before = screen.colours([320, 300, 700, 500]);
    screen.wheel(-200);
    for _ in 0..20 {
        screen.settle();
    }
    screen.save("ladder_scrolled");
    let last = players(&screen);
    let after = screen.colours([320, 300, 700, 500]);
    expect_that(
        (&first, &last),
        first.len() >= 10 && last.len() >= 10 && before != after,
        "a page full of players at either end",
    );
    expect(
        (first[0].as_str(), last[last.len() - 1].as_str()),
        Expected::contract("the best and the hundredth", ("Player_001", "Player_100")),
    );
    screen.wheel(200);
    rest(&mut screen);
    expect(
        players(&screen),
        Expected::contract("and back to the start", first),
    );
}

#[test]
fn the_list_follows_what_is_typed_letter_by_letter() {
    let _gpu = super::gpu_permit();
    let mut screen = ladder(100);
    let whole = players(&screen);
    screen.click(&["LadderSearch"], 2);
    screen.write("r_09");
    let tens = players(&screen);
    screen.write("7");
    rest(&mut screen);
    screen.save("ladder_search");
    let one = players(&screen);
    screen.write("x");
    let nobody = players(&screen);
    let notice = screen.says(&["LadderPage"]);
    screen.erase(6);
    let ten: Vec<_> = (90..100).map(|rank| format!("Player_{rank:03}")).collect();
    expect(
        (tens, one, nobody, players(&screen)),
        Expected::contract(
            "ten, then one, then nobody, and everybody again",
            (ten, vec!["Player_097".to_owned()], vec![], whole),
        ),
    );
    expect(
        notice.contains(&"No player has such a nickname.".to_owned()),
        Expected::contract("an empty list says why", true),
    );
}

#[test]
fn a_ladder_that_nobody_told_of_says_so() {
    let _gpu = super::gpu_permit();
    let mut screen = ladder(0);
    let chosen = |screen: &Screen| {
        ["LadderMode0", "LadderMode1", "HumansTab", "BotsTab"].map(|tab| {
            let tab = panel(screen.ui(), &[tab]);
            screen.ui().panel(tab).unwrap().state.selected
        })
    };
    let at_first = chosen(&screen);
    screen.click(&["LadderMode1"], 2);
    screen.click(&["BotsTab"], 2);
    let said = screen.says(&["LadderPage"]);
    expect(
        (
            at_first,
            chosen(&screen),
            said.iter()
                .any(|line| line.starts_with("Connect to a matchmaking service")),
        ),
        Expected::contract(
            "humans of Solo Mid at first, bots of All Pick after two clicks, and why the list is empty",
            ([true, false, true, false], [false, true, false, true], true),
        ),
    );
}
