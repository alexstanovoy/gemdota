//! The cards at home that look for a match, and the choice whether bots may play in it.
use super::{
    deterministic_capture::native_harness,
    hud_heroes::{expect_that, panel, place, place_of},
    menu_screens::menu_pack_dir,
    screen::Screen,
};
use gemdota2_engine::api::{Gesture, Phase};
use gemdota2_present::api::{HostCommand, QueueCard};
use gemdota2_testkit::{Expected, expect};

const SCREEN: [u32; 2] = [1920, 1080];
const NOWHERE: [u32; 2] = [960, 1070];

fn menu() -> Screen {
    Screen::with_menu(menu_pack_dir(native_harness()), SCREEN)
}

fn rest(screen: &mut Screen) {
    screen.hand(Gesture::Move, NOWHERE);
    for _ in 0..30 {
        screen.settle();
    }
}

fn card(number: usize) -> String {
    format!("QueueCard{number}")
}

/// What a card says from top to bottom, as it is written in the language and not as it is drawn.
fn says(screen: &Screen, number: usize) -> Vec<String> {
    screen.says(&[&card(number)])
}

fn allows_bots(screen: &Screen) -> [bool; 4] {
    core::array::from_fn(|number| {
        let toggle = panel(screen.ui(), &[&format!("QueueAllowBots{number}")]);
        screen.ui().panel(toggle).unwrap().state.selected
    })
}

/// How bright the middle of the box of the toggle is. The game fills it with light when it is on.
fn mark(screen: &Screen, number: usize) -> f32 {
    let ui = screen.ui();
    let toggle = panel(ui, &[&format!("QueueAllowBots{number}")]);
    let mut within = ui.descendants(toggle).unwrap().iter();
    let tick = within.find(|row| row.classes.iter().any(|class| class == "TickBox"));
    let [left, top, width, height] = place_of(ui, tick.expect("a box to tick").id);
    let [x, y] = [left + width / 2, top + height / 2];
    let middle = screen.brightness([x - 2, y - 2, 4, 4]);
    middle.iter().sum::<f32>() / middle.len() as f32
}

/// The rows with ink of letters: the first and the one after the last.
fn ink(screen: &Screen, path: &[&str]) -> [usize; 2] {
    let [x, y, width, height] = place(screen.ui(), path);
    let brightness = screen.brightness([x, y, width, height]);
    let bright = |row: &[f32]| row.iter().any(|&pixel| pixel > 600.0);
    let rows: Vec<bool> = brightness.chunks_exact(width).map(bright).collect();
    let first = rows.iter().position(|&row| row).expect("letters");
    let last = rows.iter().rposition(|&row| row).expect("letters");
    [y + first, y + last + 1]
}

#[test]
fn every_card_names_its_mode_and_offers_bots_right_over_the_button() {
    let _gpu = super::gpu_permit();
    let screen = menu();
    screen.save("queue_cards");
    let ui = screen.ui();
    let names = [0, 1, 2, 3].map(|number| says(&screen, number)[0].clone());
    expect(
        names,
        Expected::contract(
            "Solo Mid and All Pick, without ranks and with them",
            ["Solo Mid", "All Pick", "Solo Mid", "All Pick"].map(str::to_owned),
        ),
    );
    let gone = ["QueueKind", "QueueOptions", "QueueOptionsPopover"];
    let left = gone.map(|name| {
        ui.panels()
            .iter()
            .any(|row| row.name.as_deref() == Some(name))
    });
    expect(
        (says(&screen, 0).len(), left),
        Expected::contract(
            "a name, what it is, the bots and the button, with no list of options",
            (4, [false; 3]),
        ),
    );
    for number in 0..4 {
        let toggle = place(ui, &[&format!("QueueAllowBots{number}")]);
        let button = place(ui, &[&format!("QueueAction{number}")]);
        let gap = button[1] as i32 - (toggle[1] + toggle[3]) as i32;
        expect_that(
            (number, gap, toggle, button),
            (8..=30).contains(&gap) && toggle[0].abs_diff(button[0]) <= 4,
            "the toggle stands over the left end of the button",
        );
    }
}

/// The letters of the name are as far from the upper edge of the card as from the left one, and the text
/// under them is nearer to them than the edge is.
#[test]
fn the_name_of_a_mode_stands_as_far_from_the_top_as_from_the_side() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    let [left, top, ..] = place(screen.ui(), &[&card(0)]);
    let [name_left, ..] = place(screen.ui(), &[&card(0), "QueueName"]);
    let name = ink(&screen, &[&card(0), "QueueName"]);
    let summary = ink(&screen, &[&card(0), "QueueSummary"]);
    let [side, over, under] = [name_left - left, name[0] - top, summary[0] - name[1]];
    expect_that(
        (side, over, under),
        side.abs_diff(over) <= 8 && under < over && under >= over / 2,
        "even room around the name",
    );
    screen.click(&["QueueAction0"], 0);
    rest(&mut screen);
    screen.save("queue_searching");
    let elapsed = ink(&screen, &["QueueElapsed0"]);
    let name = ink(&screen, &[&card(0), "QueueName"]);
    let [elapsed, name] = [elapsed, name].map(|rows| (rows[0] + rows[1]) as i32);
    expect_that(
        (elapsed, name),
        (elapsed - name).abs() <= 6,
        "the time is on the line of the name",
    );
    let [x, _, width, _] = place(screen.ui(), &["QueueElapsed0"]);
    let button = place(screen.ui(), &["QueueAction0"]);
    expect(
        (x + width).abs_diff(button[0] + button[2]) <= 2,
        Expected::contract("it ends where the button does", true),
    );
}

/// The choice is each card's own. It goes with the search, and is there again after one.
#[test]
fn bots_are_allowed_until_the_player_says_no_and_the_search_says_what_they_chose() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    let lit = [0, 1, 2, 3].map(|number| mark(&screen, number) > 500.0);
    expect(
        (allows_bots(&screen), lit),
        Expected::contract("bots may play at first", ([true; 4], [true; 4])),
    );
    let look_for = |screen: &mut Screen, number: usize| {
        screen.click(&[&format!("QueueAction{number}")], 5);
        let search = screen.presenter.client_mut().search().expect("a search");
        let asked = screen.presenter.drain_host_commands();
        let is_asked = asked
            .iter()
            .any(|command| matches!(command, HostCommand::Connect { .. }));
        let phase = screen.presenter.phase();
        // The same button takes it back.
        screen.click(&[&format!("QueueAction{number}")], 5);
        let after = (
            screen.presenter.client_mut().search().is_none(),
            screen.presenter.phase(),
        );
        ((search.card, search.allows_bots, is_asked, phase), after)
    };
    let done = (true, Phase::Offline);
    expect(
        look_for(&mut screen, 1),
        Expected::contract(
            "a search with bots",
            (
                (QueueCard::AllPickUnranked, true, true, Phase::Connecting),
                done,
            ),
        ),
    );
    screen.click(&["QueueAllowBots1"], 0);
    rest(&mut screen);
    screen.save("queue_without_bots");
    let lit = [0, 1, 2, 3].map(|number| mark(&screen, number) > 500.0);
    let others = [true, false, true, true];
    expect(
        (allows_bots(&screen), lit),
        Expected::contract(
            "no bots on this card, and as before on the others",
            (others, others),
        ),
    );
    screen.click(&["QueueAction0"], 0);
    rest(&mut screen);
    screen.save("queue_searching_without_bots");
    let marks = [0, 1, 2, 3].map(|number| mark(&screen, number));
    let empty = marks[1];
    expect_that(
        marks,
        [0, 2, 3]
            .iter()
            .all(|&number| marks[number] > empty + 150.0),
        "each choice can still be read while a match is looked for",
    );
    screen.click(&["QueueAction0"], 0);
    rest(&mut screen);
    expect(
        [1, 3].map(|number| look_for(&mut screen, number)),
        Expected::contract(
            "one search without bots and one with them",
            [
                (
                    (QueueCard::AllPickUnranked, false, true, Phase::Connecting),
                    done,
                ),
                (
                    (QueueCard::AllPickRanked, true, true, Phase::Connecting),
                    done,
                ),
            ],
        ),
    );
    screen.click(&["TopBarHeroes"], 30);
    screen.click(&["TopBarHome"], 30);
    let kept = allows_bots(&screen);
    screen.click(&["QueueAllowBots1"], 5);
    expect(
        (kept, allows_bots(&screen)),
        Expected::contract(
            "it stays as they left it until they click again",
            (others, [true; 4]),
        ),
    );
}
