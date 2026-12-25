//! What a player does in the menu with the mouse, frame by frame.
use super::{
    deterministic_capture::native_harness,
    menu_screens::menu_pack_dir,
    screen::{Screen, at},
};
use dotaoss_proto::HeroId;
use gemdota2_assets::CursorKind;
use gemdota2_engine::api::Gesture;
use gemdota2_present::api::HostCommand;
use gemdota2_testkit::{Expected, expect, hero_card};
use gemdota2_ui::{Panel, Ratio};
use gemdota2_video::{Film, Player};
use std::sync::Arc;

const SCREEN: [u32; 2] = [1920, 1080];
const NOWHERE: [u32; 2] = [960, 1070];

fn menu() -> Screen {
    Screen::with_menu(menu_pack_dir(native_harness()), SCREEN)
}

fn panel<'a>(screen: &'a Screen, path: &[&str]) -> &'a Panel {
    let ui = screen.ui();
    let found = path
        .iter()
        .try_fold(ui.root(), |parent, name| ui.resolve(parent, name));
    let found = found.unwrap_or_else(|error| panic!("{path:?}: {error}"));
    ui.panel(found).expect("a panel that was found")
}

/// Left, top, width and height of a panel in pixels.
fn rect(screen: &Screen, path: &[&str]) -> [f32; 4] {
    rect_of(screen, panel(screen, path))
}

fn rect_of(screen: &Screen, panel: &Panel) -> [f32; 4] {
    let physical = screen.ui().viewport().physical(panel.geometry.bounds());
    physical.map(|edge| edge.raw() as f32 / 64.0)
}

/// `#HeroCardTooltip` of the game grows from 0.9 of its size and fades in, in 0.1 s, over the card
/// that it belongs to. Filmed: the face of Axe is all there three frames of 50 ms after the pointer.
#[test]
fn the_hero_under_the_pointer_grows_out_of_the_grid_in_a_tenth_of_a_second() {
    const CARD: [&str; 2] = ["HeroCardTooltip", "DefaultContents"];
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.click(&["TopBarHeroes"], 30);
    let grid_card = ["HeroGrid", &hero_card(HeroId::AXE)];
    let pixel = screen.middle_of(&grid_card);
    screen.hand(Gesture::Move, pixel);
    let mut opacities = vec![0.0];
    let mut widths = Vec::new();
    for _ in 0..12 {
        screen.settle();
        let shown = panel(&screen, &CARD).geometry.opacity.raw();
        opacities.push(shown as f32 / Ratio::ONE.raw() as f32);
        widths.push(rect(&screen, &CARD)[2]);
    }
    let grows = |values: &[f32]| values.is_sorted() && values.first() < values.last();
    let is_soft = opacities.windows(2).all(|pair| pair[1] - pair[0] < 0.4);
    expect(
        (
            grows(&opacities),
            is_soft,
            opacities[8..].iter().all(|&opacity| opacity == 1.0),
        ),
        Expected::contract(
            "it fades in softly and is all there after 0.1 s",
            (true, true, true),
        ),
    );
    let first = widths[0] / 151.0;
    expect(
        (
            grows(&widths),
            (0.89..0.97).contains(&first),
            widths[11].round(),
        ),
        Expected::contract(
            "it grows from nine tenths to 151 pixels",
            (true, true, 151.0),
        ),
    );
    let [grid, pop] = [&grid_card[..], &CARD].map(|path| {
        let [x, y, width, height] = rect(&screen, path);
        [x + width / 2.0, y + height / 2.0]
    });
    let is_over = grid.iter().zip(pop).all(|(a, b)| (a - b).abs() <= 1.0);
    expect(
        is_over,
        Expected::contract("the middle of both is in one place, as in the game", true),
    );

    screen.hand(Gesture::Move, NOWHERE);
    for _ in 0..12 {
        screen.settle();
    }
    expect(
        panel(&screen, &CARD).geometry.opacity,
        Expected::contract("it goes with the pointer", Ratio::ZERO),
    );
}

/// The pictures of the film of a hero from the files of the game, as they look in a box of the
/// screen. The name of the hero is over the lowest quarter, and the edges are between two pixels.
struct Pictures {
    inside: [usize; 4],
    pictures: Vec<Vec<[u8; 3]>>,
}

impl Pictures {
    fn of(hero: &str, [left, top, width, height]: [f32; 4]) -> Self {
        const EDGE: usize = 2;
        let films = gemdota2_testkit::resolve_dota_dir().join("panorama/videos/heroes");
        let film = std::fs::read(films.join(format!("npc_dota_hero_{hero}.webm")));
        let film = Arc::new(Film::read(film.expect("a film").into()).expect("a sound film"));
        let first = [left, top].map(|edge| edge.ceil() as usize + EDGE);
        let last = [left + width, top + 0.75 * height].map(|edge| edge as usize - EDGE);
        let inside = [first[0], first[1], last[0] - first[0], last[1] - first[1]];
        let mut player = Player::new(Arc::clone(&film));
        let pictures = (0..film.len()).filter_map(|number| {
            let since_start = number as u64 * 1_000_000 / 30 + 10_000;
            let picture = player.show(since_start).expect("a sound film")?;
            let [columns, rows] = picture.size;
            let colours = picture.rgba();
            let places = (first[1]..last[1]).flat_map(|y| (first[0]..last[0]).map(move |x| [x, y]));
            let seen = places.map(|[x, y]| {
                let along = (x as f32 + 0.5 - left) / width * columns as f32;
                let down = (y as f32 + 0.5 - top) / height * rows as f32;
                let at = 4 * (down as usize * columns + along as usize);
                [colours[at], colours[at + 1], colours[at + 2]]
            });
            Some(seen.collect())
        });
        Self {
            inside,
            pictures: pictures.collect(),
        }
    }

    /// The number of the picture that the screen shows, and by how much of 255 its colours differ.
    fn shown(&self, screen: &Screen) -> (usize, u32) {
        let ours = screen.colours(self.inside);
        let differences = self.pictures.iter().map(|picture| {
            let pairs = ours.as_flattened().iter().zip(picture.as_flattened());
            pairs.map(|(a, b)| u32::from(a.abs_diff(*b))).sum::<u32>()
        });
        let nearest = differences.enumerate().min_by_key(|(_, differ)| *differ);
        let (number, differ) = nearest.expect("a film with pictures");
        (number, differ / (3 * ours.len()) as u32)
    }
}

/// How far the film over a card is from where it should be, a third of a second after the pointer
/// has come and at every third after that.
fn film_lag(screen: &mut Screen, id: HeroId, hero: &str) -> Vec<(i64, u32)> {
    const STEP: usize = 20;
    let pixel = screen.middle_of(&["HeroGrid", &hero_card(id)]);
    screen.hand(Gesture::Move, pixel);
    let mut pictures = None;
    let watched = (1..=6).map(|step| {
        for _ in 0..STEP {
            screen.settle();
        }
        let place = rect(screen, &["HeroCardTooltip", "HeroMovie"]);
        let pictures = pictures.get_or_insert_with(|| Pictures::of(hero, place));
        let (number, differ) = pictures.shown(screen);
        // Thirty pictures a second, sixty frames.
        (number as i64 - (step * STEP / 2) as i64, differ)
    });
    watched.collect()
}

/// Over the card of a hero under the pointer the film of the hero from the files of the game plays
/// from its start, thirty pictures a second, among all heroes and in the draft alike.
#[test]
fn the_film_of_the_hero_under_the_pointer_plays_from_its_start() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.click(&["TopBarHeroes"], 30);
    let among_all = film_lag(&mut screen, HeroId::AXE, "axe");
    screen.save("heroes_pointed");
    let mut screen = menu();
    screen.join_draft();
    let in_draft = film_lag(&mut screen, HeroId::ALCHEMIST, "alchemist");
    screen.save("draft_pointed");
    // Pictures and lag of the film against the clock of the game, where it is not as in the game.
    let wrong = [among_all, in_draft].map(|lag| {
        let is_wrong = |&(by, differ): &(i64, _)| differ >= 6 || !(-3..=1).contains(&by);
        lag.into_iter().filter(is_wrong).collect::<Vec<_>>()
    });
    expect(
        wrong,
        Expected::contract(
            "the film of the hero from its start, on time",
            [vec![], vec![]],
        ),
    );
}

/// A picture that does not load must not take the rest of its page along. The text of the biography
/// is drawn through a mask, which is a picture itself.
#[test]
fn the_page_of_a_hero_is_there_without_the_backdrop_that_does_not_load() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.click(&["TopBarHeroes"], 30);
    screen.is_cut_off = true;
    screen.click(&["HeroGrid", &hero_card(HeroId::AXE)], 30);
    screen.click(&["HeroesSecondaryNav", "HeroesAbout"], 60);
    screen.save("about_axe_cut_off");
    let missing = ["HeroOverview", "HeroLore"].into_iter().filter(|text| {
        let [x, y, width, _] = rect(&screen, &["AboutTabContents", text]).map(|edge| edge as usize);
        let brightness = screen.brightness([x, y, width, 60]);
        let brightest = brightness.iter().copied().fold(0.0, f32::max);
        brightest < 250.0
    });
    expect(
        missing.collect::<Vec<_>>(),
        Expected::contract("texts of the page can be read", Vec::new()),
    );
}

/// How many pixels around the logo are bright orange, and the middle of them. The logo itself and the
/// golden edge of its tab are left out.
fn sparks(screen: &Screen) -> (usize, [usize; 2]) {
    const AROUND: [usize; 4] = [205, 0, 175, 130];
    let [left, _, width, _] = AROUND;
    let is_logo = |[x, y]: [usize; 2]| (262..320).contains(&x) && (8..64).contains(&y);
    let is_edge = |[_, y]: [usize; 2]| (66..76).contains(&y);
    let colours = screen.colours(AROUND).into_iter().enumerate();
    let bright = colours.filter(|(_, [r, _, b])| *r > 170 && *r > b.saturating_add(100));
    let places = bright.map(|(at, _)| [left + at % width, at / width]);
    let places: Vec<_> = places.filter(|&at| !is_logo(at) && !is_edge(at)).collect();
    let middle = [0, 1].map(|axis| {
        let sum: usize = places.iter().map(|place| place[axis]).sum();
        sum / places.len().max(1)
    });
    (places.len(), middle)
}

/// The tab with the logo starts the embers of its scene when it is chosen, and stops them when
/// another one is. Filmed: 218 to 327 bright pixels around (305, 53) at home, and none elsewhere.
#[test]
fn embers_fly_around_the_logo_at_home_and_nowhere_else() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.save("dashboard");
    // They start on one side of it and take two seconds to be all around it.
    for _ in 0..180 {
        screen.settle();
    }
    let (count, [x, y]) = sparks(&screen);
    expect(
        (count > 100, x.abs_diff(305) <= 20, y.abs_diff(53) <= 20),
        Expected::contract("they fly up from the logo", (true, true, true)),
    );
    screen.click(&["TopBarHeroes"], 180);
    expect(
        sparks(&screen).0,
        Expected::contract("they have gone out", 0),
    );
    screen.click(&["TopBarHome"], 180);
    expect(
        sparks(&screen).0 > 100,
        Expected::contract("and are lit again", true),
    );
}

/// The roles of a hero are in two columns: a name and three bars in each line.
#[test]
fn the_roles_of_a_hero_stand_in_two_columns_that_do_not_touch() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.click(&["TopBarHeroes"], 30);
    screen.click(&["HeroGrid", &hero_card(HeroId::AXE)], 30);
    screen.click(&["HeroesSecondaryNav", "HeroesAbout"], 60);
    let ui = screen.ui();
    let page = panel(&screen, &["AboutTabContents"]).id;
    let within = ui.descendants(page).expect("what is on the page");
    let is_a = |panel: &&Panel, class: &str| panel.classes.iter().any(|name| name == class);
    let lines = within
        .iter()
        .filter(|panel| is_a(panel, "RoleRow"))
        .map(|line| {
            let within = ui.descendants(line.id).expect("what is in the line");
            let name = within.iter().find(|panel| panel.kind == "Label");
            let name = rect_of(&screen, name.expect("a line with a name"));
            let bars = within.iter().filter(|panel| is_a(panel, "RowPip"));
            let bars: Vec<_> = bars.map(|bar| rect_of(&screen, bar)).collect();
            (name, bars)
        });
    let lines: Vec<_> = lines.collect();
    let (left, right) = lines.split_at(4);
    let end = |[x, _, width, _]: [f32; 4]| x + width;
    let is_apart = lines.iter().all(|(name, bars)| end(*name) <= bars[0][0])
        && left
            .iter()
            .zip(right)
            .all(|((_, bars), (name, _))| end(bars[2]) <= name[0]);
    let places = |lines: &[([f32; 4], Vec<[f32; 4]>)]| {
        let first = lines[0].0[0];
        let bars = lines.iter().flat_map(|(_, bars)| bars);
        bars.map(|[x, y, width, height]| [x - first, *y, *width, *height])
            .collect::<Vec<_>>()
    };
    expect(
        (lines.len(), is_apart, places(left) == places(right)),
        Expected::contract(
            "bars stand clear of names, in one place in each column",
            (8, true, true),
        ),
    );
}

/// How far the column with the biography is scrolled, in pixels of 1080p.
fn scrolled(screen: &Screen) -> i32 {
    let lore = panel(screen, &["AboutTabContents", "HeroLore"]);
    let column = lore.parent.expect("the biography is in a column");
    let column = screen.ui().panel(column).expect("the column");
    column.geometry.scroll[1].raw() / 64
}

/// The column scrolls without showing a bar, as in the game: by steps of the wheel, and with the
/// pointer that holds it. Its last lines are only to be read that way.
#[test]
fn the_biography_of_a_hero_scrolls_by_the_wheel_and_by_dragging_it() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.click(&["TopBarHeroes"], 30);
    screen.click(&["HeroGrid", &hero_card(HeroId::AXE)], 30);
    screen.click(&["HeroesSecondaryNav", "HeroesAbout"], 60);
    let zoom = screen.presenter.camera().distance();
    let pixel = screen.middle_of(&["AboutTabContents", "HeroOverview"]);
    screen.hand(Gesture::Move, pixel);
    screen.settle();
    let bottom = |screen: &Screen| {
        let [_, top, _, height] = rect(screen, &["AboutTabContents", "HeroLore"]);
        top + height
    };
    let [_, top, _, height] = rect(&screen, &["AboutTabContents"]);
    expect(
        bottom(&screen) > top + height,
        Expected::contract("the biography is longer than there is room for", true),
    );

    screen.wheel(-2);
    screen.settle();
    expect(
        scrolled(&screen),
        Expected::contract("two steps of 72 pixels down", 144),
    );
    screen.wheel(-40);
    screen.settle();
    screen.save("about_axe_scrolled");
    expect(
        bottom(&screen) <= top + height,
        Expected::contract("its last line is on the screen", true),
    );
    screen.wheel(40);
    screen.settle();
    expect(
        scrolled(&screen),
        Expected::contract("and back to the start", 0),
    );
    expect(
        screen.presenter.camera().distance(),
        Expected::contract("the camera of a match is left alone", zoom),
    );

    let [x, y] = pixel;
    screen.hand(Gesture::Down, pixel);
    screen.settle();
    screen.hand(Gesture::Move, [x, y - 100]);
    screen.settle();
    let held = scrolled(&screen);
    screen.hand(Gesture::Up, [x, y - 100]);
    screen.hand(Gesture::Move, [x, y]);
    screen.settle();
    expect(
        [held, scrolled(&screen)],
        Expected::contract("it moves with the pointer until that lets go", [100, 100]),
    );
}

/// Five steps of the wheel bring the biography of Batrider to where it was filmed in the game.
#[test]
fn five_steps_of_the_wheel_bring_a_biography_where_the_game_has_it() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.click(&["TopBarHeroes"], 30);
    screen.click(&["HeroGrid", &hero_card(HeroId::BATRIDER)], 30);
    screen.click(&["HeroesSecondaryNav", "HeroesAbout"], 60);
    let pixel = screen.middle_of(&["AboutTabContents", "HeroOverview"]);
    screen.hand(Gesture::Move, pixel);
    screen.wheel(-5);
    screen.hand(Gesture::Move, [960, 1070]);
    for _ in 0..20 {
        screen.settle();
    }
    screen.save("about_batrider");
    let [_, top, ..] = rect(&screen, &["AboutTabContents", "HeroLore"]);
    expect(
        (top - 343.0).abs() <= 1.0,
        Expected::contract("it starts 343 pixels down", true),
    );
}

/// The large buttons at home.
const HOME: [&str; 4] = [
    "QueueAction0",
    "QueueAction1",
    "QueueAction2",
    "QueueAction3",
];

/// The brightness of a part of a picture, row by row. The picture is that of the screen or of a page which
/// shows the same.
type Look<'a> = &'a dyn Fn([usize; 4]) -> Vec<f32>;

/// The rows of pixels with ink of a label, from the first to the one after the last.
fn ink(screen: &Screen, look: Look<'_>, label: &Panel) -> [f32; 2] {
    const IS_INK: f32 = 210.0;
    let [x, y, width, height] = rect_of(screen, label).map(|edge| edge.round() as usize);
    let brightness = look([x, y, width, height]);
    let mut sorted = brightness.clone();
    sorted.sort_by(f32::total_cmp);
    let ground = sorted[sorted.len() / 2];
    let has_ink = |row: &[f32]| row.iter().any(|pixel| (pixel - ground).abs() > IS_INK);
    let rows: Vec<bool> = brightness.chunks_exact(width).map(has_ink).collect();
    let first = rows.iter().position(|&row| row).expect("a label with ink");
    let last = rows.iter().rposition(|&row| row).expect("a label with ink");
    [(y + first) as f32, (y + last + 1) as f32]
}

/// The first label that one can read on a panel or within it.
fn label_of<'a>(screen: &'a Screen, path: &[&str]) -> &'a Panel {
    let control = panel(screen, path);
    let within = screen.ui().descendants(control.id);
    let within = within.expect("what is in the control").iter();
    let mut labels = std::iter::once(control).chain(within).filter(|panel| {
        let text = panel.text.as_deref().unwrap_or_default();
        panel.geometry.visible && !text.is_empty()
    });
    labels
        .next()
        .unwrap_or_else(|| panic!("{path:?} has no letters"))
}

/// Where the ink of a label has its centre of mass, in lines of the screen.
fn weight(screen: &Screen, look: Look<'_>, label: &Panel) -> f32 {
    let [x, y, width, height] = rect_of(screen, label).map(|edge| edge.round() as usize);
    let brightness = look([x, y, width, height]);
    let ink = brightness.chunks_exact(width).map(|row| {
        let mut sorted = row.to_vec();
        sorted.sort_by(f32::total_cmp);
        let ground = sorted[width / 2];
        let apart = row.iter().map(|pixel| (pixel - ground).abs());
        apart.filter(|&apart| apart > 60.0).sum::<f32>()
    });
    let ink: Vec<f32> = ink.collect();
    let rows = ink.iter().enumerate();
    let moment: f32 = rows.map(|(row, ink)| (row as f32 + 0.5) * ink).sum();
    y as f32 + moment / ink.iter().sum::<f32>()
}

/// How far the letters of a control are from its middle. Capitals neither rise nor hang.
fn off_middle(screen: &Screen, look: Look<'_>, control: &str) -> f32 {
    let name = control;
    let control = panel(screen, &[control]);
    let within = screen
        .ui()
        .descendants(control.id)
        .expect("what is in the control");
    let has_letters = |panel: &&Panel| {
        let text = panel.text.as_deref().unwrap_or_default();
        panel.geometry.visible && !text.is_empty()
    };
    let label = within.iter().find(has_letters);
    let label = label.unwrap_or_else(|| panic!("{name} has no letters"));
    let [_, top, _, height] = rect_of(screen, control);
    let [first, last] = ink(screen, look, label);
    (first + last) / 2.0 - (top + height / 2.0)
}

/// The names of those of the controls whose letters are more than a pixel off their middle.
fn off_controls(screen: &Screen, controls: &[&str]) -> Vec<String> {
    off_controls_in(screen, &|part| screen.brightness(part), controls)
}

fn off_controls_in(screen: &Screen, look: Look<'_>, controls: &[&str]) -> Vec<String> {
    let off = controls
        .iter()
        .map(|control| (control, off_middle(screen, look, control)));
    let off = off.filter(|(_, by)| by.abs() > 1.0);
    off.map(|(control, by)| format!("{control} by {by}"))
        .collect()
}

#[test]
fn letters_stand_in_the_middle_of_the_controls_they_are_on() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    let mut off = off_controls(&screen, &HOME);
    screen.click(&["TopBarCollection"], 30);
    off.extend(off_controls(
        &screen,
        &["SubmitButton", "DirectConnectButton"],
    ));
    // The game has these letters over the middle.
    expect(
        off_middle(
            &screen,
            &|part| screen.brightness(part),
            "CreateLobbyButton",
        ),
        Expected::contract("CREATE LOBBY stands 3 px higher", -3.0),
    );
    screen.click(&["DirectConnectButton"], 30);
    off.extend(off_controls(&screen, &["JoinServer", "CloseDirectConnect"]));
    screen.click(&["CloseDirectConnect"], 30);
    screen.click(&["TopBarReplays"], 30);
    off.extend(off_controls(&screen, &["OpenReplay", "RefreshReplays"]));
    screen.click(&["FriendlistBottom"], 30);
    let profile = ["HistoryTab", "ServicesTab", "AccountsTab"];
    off.extend(off_controls(&screen, &profile));
    screen.click(&["TopBarLearn"], 30);
    let ladder = ["LadderMode0", "LadderMode1", "HumansTab", "BotsTab"];
    off.extend(off_controls(&screen, &ladder));
    screen.play_demo(HeroId::AXE);
    let now = at(screen.now);
    screen.presenter.client_mut().open_dashboard_over_match(now);
    screen.hand(Gesture::Move, NOWHERE);
    for _ in 0..30 {
        screen.settle();
    }
    screen.save("match_dock");
    off.extend(off_controls(
        &screen,
        &["ReturnToGameButton", "DisconnectButton"],
    ));
    let mut screen = menu();
    screen.join_draft();
    screen.presenter.on_transport_closed(None);
    for _ in 0..30 {
        screen.settle();
    }
    screen.save("lost_match_dock");
    off.extend(off_controls(&screen, &["ReconnectButton", "AbandonButton"]));
    expect(
        off,
        Expected::contract("no more than a pixel off", Vec::<String>::new()),
    );
}

/// The game gives the lists over the lobbies 41 pixels. A lower one squeezes them, and their words keep
/// their distance from the top. Words with small letters are weighed: some of them rise and some hang.
#[test]
fn the_words_of_the_filters_stand_on_one_line_in_the_middle_of_the_lists() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.click(&["TopBarCollection"], 30);
    screen.hand(Gesture::Move, NOWHERE);
    for _ in 0..30 {
        screen.settle();
    }
    screen.save("vertical_centering_filters");
    expect(
        off_filters(&screen, &|part| screen.brightness(part)),
        Expected::contract(
            "both lists have their height, their words and their names in the middle",
            vec![],
        ),
    );
}

/// The bar at the top shows 61 lines, and the game has the letters of its tabs in the middle of them.
#[test]
fn the_words_of_the_tabs_stand_on_one_line_in_the_middle_of_the_bar() {
    let _gpu = super::gpu_permit();
    let screen = menu();
    expect(
        off_tabs(&screen, &|part| screen.brightness(part)),
        Expected::contract("all four within a pixel", vec![]),
    );
}

/// The tabs that are not chosen whose words are not in the middle of the bar, with how far they are.
fn off_tabs(screen: &Screen, look: Look<'_>) -> Vec<String> {
    const MIDDLE: f32 = 30.5;
    let tabs = [
        "TopBarHeroes",
        "TopBarCollection",
        "TopBarLearn",
        "TopBarReplays",
    ];
    let off = tabs.map(|tab| (tab, weight(screen, look, label_of(screen, &[tab])) - MIDDLE));
    let off = off.into_iter().filter(|(_, by)| by.abs() > 1.0);
    off.map(|(tab, by)| format!("{tab} by {by}")).collect()
}

/// The filters over the lobbies whose list is not as high as in the game, or whose words are not in the
/// middle of it.
fn off_filters(screen: &Screen, look: Look<'_>) -> Vec<(f32, f32, f32)> {
    let filters = [
        ["RegionDropdownContainer", "RegionDropdown"],
        ["GameModeDropdownContainer", "GameModeDropdown"],
    ];
    let seen = filters.map(|[filter, list]| {
        let [_, top, _, height] = rect(screen, &["LobbyFilters", filter, list]);
        let words = label_of(screen, &["LobbyFilters", filter, list]);
        let name = label_of(screen, &["LobbyFilters", filter]);
        let middle = top + height / 2.0;
        let off = |label| weight(screen, look, label) - middle;
        (height, off(words), off(name))
    });
    let is_even = |(height, words, name): &(f32, f32, f32)| {
        (height - 41.0).abs() < 0.5 && words.abs() <= 1.5 && (words - name).abs() <= 1.0
    };
    seen.into_iter().filter(|filter| !is_even(filter)).collect()
}

/// The game takes a hand to point with in its menu, and a bar where one can type.
#[test]
fn a_field_to_type_in_has_a_cursor_of_its_own() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    let told = |screen: &mut Screen| {
        let commands = screen.presenter.drain_host_commands().into_iter();
        let cursors = commands.filter_map(|command| match command {
            HostCommand::SetCursor(kind) => Some(kind),
            _ => None,
        });
        cursors.collect::<Vec<_>>()
    };
    screen.click(&["TopBarCollection"], 30);
    screen.click(&["DirectConnectButton"], 30);
    let before = told(&mut screen);
    let field = screen.middle_of(&["ServerAddress"]);
    let seen = [field, NOWHERE, field, field].map(|pixel| {
        screen.hand(Gesture::Move, pixel);
        screen.settle();
        told(&mut screen)
    });
    let [text, usual] = [CursorKind::Text, CursorKind::Dashboard].map(|kind| vec![kind]);
    expect(
        (before, seen),
        Expected::contract(
            "the host is told once of every change, and of nothing else",
            (usual.clone(), [text.clone(), usual, text, Vec::new()]),
        ),
    );
}

/// The biography of a hero is the one text of the menu that is longer than its place.
#[test]
fn a_text_that_is_dragged_is_held_by_a_closed_hand() {
    let _gpu = super::gpu_permit();
    let mut screen = menu();
    screen.click(&["TopBarHeroes"], 30);
    screen.click(&["HeroGrid", &hero_card(HeroId::AXE)], 30);
    screen.click(&["HeroesSecondaryNav", "HeroesAbout"], 60);
    let [x, y] = screen.middle_of(&["AboutTabContents", "HeroOverview"]);
    screen.presenter.drain_host_commands();
    let steps = [
        (Gesture::Move, [x, y]),
        (Gesture::Down, [x, y]),
        (Gesture::Move, [x, y - 40]),
        (Gesture::Up, [x, y - 40]),
    ];
    let told = steps.map(|(gesture, pixel)| {
        screen.hand(gesture, pixel);
        screen.settle();
        screen.presenter.drain_host_commands()
    });
    let [closed, usual] = [CursorKind::HandClosed, CursorKind::Dashboard]
        .map(|kind| vec![HostCommand::SetCursor(kind)]);
    expect(
        told,
        Expected::contract(
            "the hand closes with the button, and opens with it",
            [Vec::new(), closed, Vec::new(), usual],
        ),
    );
}

#[test]
fn the_pack_has_a_picture_for_every_cursor() {
    let _gpu = super::gpu_permit();
    let screen = menu();
    let mut missing = Vec::from(CursorKind::FILES);
    missing.retain(|&(kind, _)| screen.presenter.cursor_image(kind, 32).is_none());
    expect(
        missing,
        Expected::contract("no cursor falls back to the one of the system", Vec::new()),
    );
}

#[test]
fn a_cursor_has_as_many_pixels_as_the_display_wants() {
    let _gpu = super::gpu_permit();
    let screen = menu();
    let sides = [1.0, 1.25, 1.5, 2.0, 9.0].map(|density| {
        let side = screen.presenter.cursor_side(density);
        let image = screen.presenter.cursor_image(CursorKind::Default, side);
        (side, image.expect("the pack has it").side)
    });
    expect(
        sides,
        Expected::contract(
            "32 for each of a usual display, up to the largest there can be",
            [32, 40, 48, 64, 128].map(|side| (side, side)),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;
    use crate::scenarios::deterministic_capture::capture_out_dir;
    use gemdota2_testkit::capture::{PlayedPage, decode_png};

    /// What the browser draws has its letters where the screen beside it has them.
    #[test]
    fn letters_stand_in_the_middle_of_the_controls_of_a_page_too() {
        let _gpu = super::super::gpu_permit();
        let mut twin = menu();
        let pack = menu_pack_dir(native_harness());
        let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu in a browser");
        let mut off = Vec::new();
        let profile = ["HistoryTab", "ServicesTab", "AccountsTab"];
        let ladder = ["LadderMode0", "LadderMode1", "HumansTab", "BotsTab"];
        let steps: [(&str, &[&str]); 6] = [
            ("TopBarHome", &HOME),
            ("FriendlistBottom", &profile),
            ("TopBarLearn", &ladder),
            ("TopBarReplays", &["OpenReplay", "RefreshReplays"]),
            ("TopBarCollection", &["SubmitButton", "DirectConnectButton"]),
            ("DirectConnectButton", &["JoinServer", "CloseDirectConnect"]),
        ];
        for (press, controls) in steps {
            page.click(twin.middle_of(&[press])).expect("click");
            page.point(NOWHERE).expect("move the pointer away");
            twin.click(&[press], 30);
            twin.hand(Gesture::Move, NOWHERE);
            for _ in 0..30 {
                twin.settle();
            }
            page.frames(60).expect("let the page change");
            let file = page.picture().expect("a picture of the page");
            if let Some(out) = capture_out_dir() {
                let out = out.join("chromium");
                std::fs::create_dir_all(&out).expect("a directory for pictures");
                let kept = std::fs::write(out.join(format!("letters_{press}.png")), &file);
                kept.expect("write the picture");
            }
            let picture = decode_png(&file).expect("a sound picture");
            let look = |[x, y, width, height]: [usize; 4]| {
                let row = |y: usize| &picture[4 * (y * SCREEN[0] as usize + x)..][..4 * width];
                let pixels = (y..y + height).flat_map(|y| row(y).as_chunks::<4>().0);
                let light = |&[r, g, b, _]: &[u8; 4]| f32::from(r) + f32::from(g) + f32::from(b);
                pixels.map(light).collect::<Vec<_>>()
            };
            off.extend(off_controls_in(&twin, &look, controls));
            if press == "TopBarHome" {
                off.extend(off_tabs(&twin, &look));
            }
            if press == "TopBarCollection" {
                let filters = off_filters(&twin, &look);
                off.extend(
                    filters
                        .iter()
                        .map(|filter| format!("a filter by {filter:?}")),
                );
            }
        }
        expect(
            (off, page.errors().expect("read the console")),
            Expected::contract("no more than a pixel off", (vec![], vec![])),
        );
    }

    #[test]
    fn a_page_shows_a_bar_over_a_field_and_the_hand_of_the_menu_elsewhere() {
        let _gpu = super::super::gpu_permit();
        let mut twin = menu();
        let pack = menu_pack_dir(native_harness());
        let mut page = PlayedPage::open(pack, "", SCREEN).expect("open the menu in a browser");
        let lobbies = twin.middle_of(&["TopBarCollection"]);
        twin.click(&["TopBarCollection"], 30);
        page.click(lobbies).expect("click");
        page.frames(40).expect("let the page change");
        let button = twin.middle_of(&["DirectConnectButton"]);
        twin.click(&["DirectConnectButton"], 30);
        page.click(button).expect("open the dialog");
        page.frames(30).expect("let the dialog come");
        let field = twin.middle_of(&["ServerAddress"]);
        let shown = [NOWHERE, field, NOWHERE].map(|pixel| {
            page.point(pixel).expect("move the pointer");
            let [name, style] = page.cursor().expect("read the style of the canvas");
            (name, style.starts_with("url(\"data:image/png;base64,"))
        });
        let wanted = ["db_default", "db_ibeam", "db_default"];
        // Nobody moves the pointer when the page comes to another display.
        let densities = [1.25, 2.0, 1.0].map(|density| {
            page.set_display(SCREEN, density)
                .expect("change the display");
            page.wait_for(&format!("devicePixelRatio === {density}"))
                .expect("the page sees it");
            page.frames(3).expect("let the page answer");
            let [_, style] = page.cursor().expect("read the style of the canvas");
            style.rsplit_once(')').map(|(picture, _)| {
                let set = picture
                    .rsplit_once(' ')
                    .filter(|_| picture.starts_with("image-set("));
                set.map(|(_, density)| density.to_owned())
            })
        });
        let dense = |density: &str| Some(Some(density.to_owned()));
        expect(
            (shown, densities, page.errors().expect("read the console")),
            Expected::contract(
                "pictures of the game, of a hand and of a bar, as sharp as the display is",
                (
                    wanted.map(|name| (name.to_owned(), true)),
                    [dense("1.25dppx"), dense("2dppx"), Some(None)],
                    Vec::new(),
                ),
            ),
        );
    }
}
