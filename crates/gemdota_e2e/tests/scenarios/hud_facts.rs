//! What a server tells of a match and its players that the HUD has a place of its own for: that it
//! is paused, that a player is gone, what the shop is out of, and an item that cannot be used yet.
use super::{
    hud_demo::{cell, item, open_shop, point_at, take, wait},
    hud_heroes::{demo_of, demo_pack_dir, expect_that, panel, texts},
    inspection::with_frame,
    screen::{Screen, at},
    squads::{BARE, tap},
};
use dotaoss_proto::{
    Cheat, CheatGold, EventKind, HeroId, ItemSlot, PauseView, Role, RuneKind, ServerMsg,
    SideRecord, SlotId, Ticks, WorldView,
};
use gemdota_engine::api::{Action, Duration, Input, Phase, Tick};
use gemdota_testkit::{Client, Expected, ScriptedNetwork, Server, expect};

/// What is told over a match that stands still, or nothing.
fn banner(screen: &Screen) -> Vec<String> {
    let ui = screen.ui();
    let banner = panel(ui, &["PausedInfo"]);
    match ui.panel(banner).unwrap().geometry.visible {
        true => texts(ui, &["PausedInfo"]),
        false => Vec::new(),
    }
}

/// Whether the chat has a line with these words.
fn chat_has(screen: &Screen, words: &str) -> bool {
    let lines = texts(screen.ui(), &["HudChat"]);
    lines.iter().any(|line| line.contains(words))
}

fn has_class(screen: &Screen, path: &[&str], class: &str) -> bool {
    let classes = &screen.ui().panel(panel(screen.ui(), path)).unwrap().classes;
    classes.iter().any(|own| own == class)
}

/// What the server told the first of two players of a match, up to a tick of it.
fn seat_of_two() -> (ScriptedNetwork, WorldView) {
    let server = Server::demo();
    let heroes = [HeroId::AXE, HeroId::LINA];
    let [mut own, mut other] = server.playing_with(heroes, Client::record_network);
    let seen = own.frame().presented();
    let blink = Action::Setup(Cheat::Item {
        item: item("item_blink"),
    });
    own.act(Input::Play(seen, blink));
    for _ in 0..60 {
        Client::step(&mut own, &mut other);
    }
    // The picture gets to the last tick that was told a little later.
    own.elapse(Duration::from_nanos(500_000_000));
    let view = own.frame().snapshot().clone();
    expect(
        Some(view.tick),
        Expected::self_check("the last tick is shown", own.app().latest_tick()),
    );
    (own.take_network(), view)
}

/// The screen of a player of a match that a server runs.
pub(super) struct Seated {
    pub screen: Screen,
    view: WorldView,
}

impl Seated {
    pub fn new() -> Self {
        let (told, view) = seat_of_two();
        let mut screen = Screen::with_menu(demo_pack_dir(), [1920, 1080]);
        let connect = Input::Connect {
            name: "first".into(),
            role: Role::Player,
        };
        let connected = screen.presenter.input(at(screen.now), connect);
        connected.expect("connect as a player");
        let begun = screen.now;
        let mut first = None;
        for (due, bytes) in told.deliveries(|_| Duration::from_nanos(0)) {
            let first = *first.get_or_insert(due.nanos());
            while screen.now < begun + (due.nanos() - first) {
                screen.settle();
            }
            let heard = screen.presenter.on_server_frame(at(screen.now), bytes);
            heard.expect("a message of the server");
        }
        wait(&mut screen, 30);
        expect(
            screen.presenter.phase(),
            Expected::self_check("the match is on", Phase::Playing),
        );
        Self { screen, view }
    }

    /// The server tells of the next tick.
    fn go_on(&mut self, change: impl FnOnce(&mut WorldView)) {
        self.tell(|view| {
            view.tick = Tick::new(view.tick.index() + 1);
            view.clock.game += 1;
            change(view);
        });
    }

    /// This happens on the next tick.
    pub fn happens(&mut self, events: Vec<EventKind>) {
        self.view.tick = Tick::new(self.view.tick.index() + 1);
        self.view.clock.game += 1;
        self.send(events);
    }

    /// The server tells of the same tick once more, as it does while the match stands still.
    fn tell(&mut self, change: impl FnOnce(&mut WorldView)) {
        change(&mut self.view);
        self.send(Vec::new());
    }

    fn send(&mut self, events: Vec<EventKind>) {
        let team = self.view.viewer.expect("a side");
        let view = self.view.clone();
        let record = SideRecord::new(view.tick, team, view, events, Vec::new());
        let told = ServerMsg::Tick(Box::new(record));
        let heard = self
            .screen
            .presenter
            .on_server_msg(at(self.screen.now), told);
        heard.expect("a record of the same tick");
        wait(&mut self.screen, 30);
    }

    fn pause(&mut self, by: u8, [countdown, lock]: [u32; 2]) {
        self.tell(|view| {
            view.pause = Some(PauseView {
                paused_by: SlotId::new(by),
                resume_countdown: Ticks::new(countdown),
                unpause_lock: Ticks::new(lock),
            });
        });
    }
}

#[test]
fn a_match_that_is_paused_says_so_until_it_goes_on() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let before = banner(&screen);
    tap(&mut screen, "F9", BARE);
    wait(&mut screen, 40);
    screen.save("paused");
    let paused = (banner(&screen), chat_has(&screen, "(Axe) paused the game."));
    tap(&mut screen, "F9", BARE);
    wait(&mut screen, 40);
    screen.save("paused_no_more");
    let nothing: Vec<String> = Vec::new();
    expect(
        (before, paused, banner(&screen)),
        Expected::contract(
            "a banner while it stands still, and a line that tells who did it",
            (
                nothing.clone(),
                (vec!["GAME IS PAUSED".to_owned()], true),
                nothing,
            ),
        ),
    );
}

#[test]
fn a_pause_of_the_other_side_counts_down_and_cannot_be_ended_at_once() {
    let _gpu = super::gpu_permit();
    let mut seat = Seated::new();
    let refusal = |screen: &Screen| {
        let ui = screen.ui();
        let notice = panel(ui, &["ErrorMessages"]);
        let is_shown = ui.panel(notice).unwrap().geometry.visible;
        is_shown.then(|| texts(ui, &["ErrorMessages"]).concat())
    };
    seat.pause(1, [0, 150]);
    seat.screen.save("paused_by_the_enemy");
    let paused = (
        banner(&seat.screen),
        chat_has(&seat.screen, "(Lina) paused the game."),
    );
    tap(&mut seat.screen, "F9", BARE);
    wait(&mut seat.screen, 10);
    seat.screen.save("paused_and_locked");
    expect(
        (paused, refusal(&seat.screen)),
        Expected::contract(
            "the key tells that it is too early to go on",
            (
                (vec!["GAME IS PAUSED".to_owned()], true),
                Some("You cannot resume the game on this team yet.".to_owned()),
            ),
        ),
    );

    let counted = [90, 60, 30].map(|left| {
        seat.pause(1, [left, 0]);
        if left == 60 {
            seat.screen.save("paused_and_resuming");
        }
        banner(&seat.screen)
    });
    let told = ["3", "2", "1"].map(|left| vec!["GAME IS UNPAUSING".to_owned(), left.to_owned()]);
    expect(
        counted,
        Expected::contract("the seconds until the match goes on", told),
    );
    seat.tell(|view| view.pause = None);
    expect(
        banner(&seat.screen),
        Expected::contract("no banner over a match that goes on", Vec::new()),
    );
}

#[test]
fn a_player_who_is_gone_has_the_mark_of_it_over_the_match() {
    let _gpu = super::gpu_permit();
    let mut seat = Seated::new();
    let marked = |screen: &Screen| {
        let rows = screen.ui().panels().iter();
        let marked = rows.filter(|row| row.classes.iter().any(|class| class == "Disconnected"));
        marked
            .filter_map(|row| row.name.clone())
            .collect::<Vec<_>>()
    };
    let before = marked(&seat.screen);
    seat.screen.save("both_connected");
    seat.go_on(|view| view.players[1].connected = false);
    seat.screen.save("one_disconnected");
    let gone = marked(&seat.screen);
    seat.go_on(|view| view.players[1].connected = true);
    expect(
        (before, gone, marked(&seat.screen)),
        Expected::contract(
            "the first of Dire has the mark for as long as they are gone",
            (Vec::new(), vec!["DirePlayer0".to_owned()], Vec::new()),
        ),
    );
}

/// The tooltip of the item that is pointed at.
fn tooltip(screen: &Screen) -> Vec<String> {
    let path = ["Tooltips", "@first:DOTATooltipAbility", "Contents"];
    texts(screen.ui(), &path)
}

#[test]
fn what_the_shop_is_out_of_tells_when_there_is_more() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    screen.act(Action::Setup(Cheat::Gold {
        amount: CheatGold::of::<50_000>(),
    }));
    let smoke = "item_smoke_of_deceit";
    open_shop(&mut screen, "GridBasicsTab");
    let shelf = cell(&screen, smoke, None);
    let told = |screen: &mut Screen| {
        point_at(screen, shelf);
        let lines = tooltip(screen).into_iter();
        let of_stock = |line: &String| line.contains("tock");
        lines.filter(of_stock).collect::<Vec<_>>()
    };
    let whole = told(&mut screen);
    screen.save("stock_whole");
    for _ in 0..2 {
        take(&mut screen, smoke, None);
    }
    let gone = told(&mut screen);
    screen.save("stock_gone");
    expect(
        whole,
        Expected::contract("how many there are", vec!["Stock: 2".to_owned()]),
    );
    expect_that(
        &gone,
        gone.len() == 1 && gone[0].starts_with("Restock in: 5:"),
        "how long it takes until there is one more, in place of the number",
    );
}

/// Whether the slot of an item is grey, and whether it waits, as one that has left the backpack.
fn marks(screen: &Screen, slot: usize) -> [bool; 2] {
    let slot = format!("inventory_slot_{slot}");
    ["inactive_item", "muted"].map(|class| has_class(screen, &["inventory", &slot], class))
}

#[test]
fn an_item_in_the_backpack_is_grey_until_it_is_taken_out() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    for key in ["item_blink", "item_force_staff"] {
        screen.act(Action::Setup(Cheat::Item { item: item(key) }));
    }
    let [first, pack] = [0, 6].map(|slot| ItemSlot::new(slot).expect("a slot"));
    let seen = [(first, pack), (pack, first)].map(|(from, to)| {
        screen.act(Action::MoveItem(from, to));
        wait(&mut screen, 20);
        if to == pack {
            screen.save("backpack_holds_an_item");
        }
        [0, 6].map(|slot| marks(&screen, slot))
    });
    expect(
        seen,
        Expected::contract(
            "whatever lies in the backpack is grey, and at a shop nothing waits",
            [
                [[false, false], [true, false]],
                [[false, false], [false, false]],
            ],
        ),
    );
}

#[test]
fn an_item_just_out_of_the_backpack_waits_with_a_clock_of_its_own() {
    let _gpu = super::gpu_permit();
    let mut seat = Seated::new();
    let clock = |seat: &Seated| {
        let path = ["inventory", "inventory_slot_0"];
        let lines = texts(seat.screen.ui(), &path);
        lines.iter().any(|line| line == "4")
    };
    let mut told = |left: u32| {
        seat.go_on(|view| {
            let mut heroes = view.units.iter_mut();
            let own = heroes.find(|unit| unit.hero == Some(HeroId::AXE));
            let item = own.expect("the own hero").items[0].as_mut();
            item.expect("an item").set_mute_left(Ticks::new(left));
        });
        seat.screen.save(&format!("backpack_item_waits_{left}"));
        (marks(&seat.screen, 0), clock(&seat))
    };
    let rate = 30;
    expect(
        [0, 4 * rate, 0].map(&mut told),
        Expected::contract(
            "it waits for as long as the server says",
            [
                ([false, false], false),
                ([false, true], true),
                ([false, false], false),
            ],
        ),
    );
}

#[test]
fn a_bottle_tells_which_rune_it_keeps_and_for_how_long() {
    const PRICE: &str = "675";
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    screen.act(Action::Setup(Cheat::Item {
        item: item("item_bottle"),
    }));
    let kind = RuneKind::Haste;
    screen.act(Action::Setup(Cheat::DemoRune { kind }));
    wait(&mut screen, 20);
    // The line under the name of the bottle: its rune or its price.
    let told = |screen: &mut Screen| {
        let slot = panel(screen.ui(), &["inventory", "inventory_slot_0"]);
        point_at(screen, slot);
        let is_told = |line: &String| line.starts_with("Rune: ") || line == PRICE;
        let lines = tooltip(screen).into_iter();
        lines.filter(is_told).collect::<Vec<_>>()
    };
    let empty = told(&mut screen);
    let rune = with_frame(&screen, |frame| {
        let mut runes = frame.runes().iter();
        let rune = runes.find(|rune| rune.kind == kind);
        rune.expect("the rune of the demo").id
    });
    screen.order(Action::Take(rune));
    wait(&mut screen, 90);
    let kept = told(&mut screen);
    screen.save("bottle_with_a_rune");
    expect(
        empty,
        Expected::contract("the price of an empty one", vec![PRICE.to_owned()]),
    );
    let is_timed = |line: &String| line.starts_with("Rune: Haste ( 1:2") && line.ends_with(" )");
    expect_that(
        &kept,
        kept.len() == 1 && kept.iter().all(is_timed),
        "the rune in its place, and what is left of a minute and a half",
    );
}
