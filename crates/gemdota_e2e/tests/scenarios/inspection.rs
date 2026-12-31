//! Whom a player looks at without a say over them. The units in hand stay there meanwhile: they take
//! the next order, and the HUD goes back to them with it. The same panels for whoever only watches.
use super::{
    hud_demo::{item, wait},
    hud_facts::Seated,
    hud_gameplay::{beside, find, pixel},
    hud_heroes::{self, demo_pack_dir, expect_that, panel},
    hud_states::{at_cursor, expect_refused, press_key},
    hud_watchers::{record_of, tell, watch},
    screen::{Screen, at},
    sounds::ear::Ear,
    squads::{
        BARE, CTRL, call_double, count, demo_of, distance, give, hand, looked_at, named, own_hero,
        row, take_all, tap,
    },
};
use dotaoss_proto::{
    AbilitySlot, AbilityView, Cheat, EntityId, HeroId, Role, SlotId, StatusFlags, Target, Team,
    UnitKind, UnitView, Vec2,
};
use gemdota_engine::api::{Action, AllyClick, Duration, Gesture, Input, Phase, WorldFrame};
use gemdota_testkit::{Client, Expected, Server, expect};

pub(super) fn with_frame<T>(screen: &Screen, tell: impl FnOnce(&WorldFrame<'_>) -> T) -> T {
    let seen = screen.presenter.match_snapshot(at(screen.now));
    tell(seen.frame.as_ref().expect("a match is on"))
}

fn place_of_unit(screen: &Screen, id: EntityId) -> Vec2 {
    with_frame(screen, |frame| {
        frame.unit(id).expect("the unit is in sight").position()
    })
}

fn is_enemy_tower(unit: &UnitView) -> bool {
    unit.kind == UnitKind::Tower && unit.team == Team::Dire
}

/// Goes to a tower of the enemy with the camera and clicks on it.
fn click_on_a_tower(screen: &mut Screen) -> EntityId {
    let (tower, place) = find(screen, is_enemy_tower).expect("a tower of the enemy");
    screen.presenter.focus_point(at(screen.now), place);
    wait(screen, 10);
    let on_it = pixel(screen, place, 100);
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, on_it);
        screen.settle();
    }
    wait(screen, 10);
    tower
}

/// Selects a unit as a click on it does.
fn look_at(screen: &mut Screen, id: EntityId) {
    let stamp = with_frame(screen, |frame| frame.presented());
    give(screen, Input::Select(stamp, id));
    wait(screen, 10);
}

/// What a label says.
fn text(screen: &Screen, path: &[&str]) -> String {
    let label = screen.ui().panel(panel(screen.ui(), path)).unwrap();
    label.text.clone().unwrap_or_default()
}

/// The name over the portrait.
fn name(screen: &Screen) -> String {
    text(screen, &["center_block", "UnitNameLabel"])
}

fn has_strip(screen: &Screen) -> bool {
    let strip = panel(screen.ui(), &["multiunit"]);
    screen.ui().panel(strip).unwrap().geometry.visible
}

#[test]
fn a_right_click_while_a_tower_is_looked_at_moves_all_in_hand_and_the_hud_goes_back_to_them() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_meepo");
    take_all(&mut screen);
    let all = hand(&screen);
    expect(
        (all.0.len(), has_strip(&screen)),
        Expected::contract("Meepo and his clones are in hand", (5, true)),
    );

    let tower = click_on_a_tower(&mut screen);
    screen.save("inspected_tower");
    expect(
        (hand(&screen), has_strip(&screen)),
        Expected::contract(
            "the HUD tells of the tower alone",
            ((vec![tower], Some(tower)), false),
        ),
    );

    let origin = place_of_unit(&screen, own_hero(&screen));
    screen.presenter.focus_point(at(screen.now), origin);
    wait(&mut screen, 10);
    let to = beside(origin, 600);
    let away = |screen: &Screen| -> Vec<i64> {
        let units = all.0.iter();
        units
            .map(|&id| distance(place_of_unit(screen, id), to))
            .collect()
    };
    let before = away(&screen);
    let ground = pixel(&screen, to, 0);
    screen.hand(Gesture::Move, ground);
    screen.settle();
    screen.hand(Gesture::Context(AllyClick::Follow), ground);
    wait(&mut screen, 60);
    screen.save("inspected_tower_then_ordered");
    let after = away(&screen);
    let came_nearer = before
        .iter()
        .zip(&after)
        .filter(|(was, is)| **was - **is > 150);
    expect(
        came_nearer.count(),
        Expected::contract("each of the five goes where the click was", 5),
    );
    expect(
        (hand(&screen), has_strip(&screen)),
        Expected::contract("the HUD tells of all in hand again", (all, true)),
    );
}

#[test]
fn stop_and_the_keys_that_select_go_back_to_the_hand_from_a_tower() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_meepo");
    take_all(&mut screen);
    tap(&mut screen, "Digit1", CTRL);
    let (all, first) = hand(&screen);
    let own = own_hero(&screen);
    let (tower, _) = find(&screen, is_enemy_tower).expect("a tower of the enemy");
    let after = ["KeyS", "Digit1", "Tab", "F1"].map(|key| {
        look_at(&mut screen, tower);
        expect(
            hand(&screen).1,
            Expected::contract("the tower is looked at", Some(tower)),
        );
        tap(&mut screen, key, BARE);
        let (units, active) = hand(&screen);
        (key, units, active == first)
    });
    expect(
        after,
        Expected::contract(
            "each key goes back, and does what it does without a tower",
            [
                ("KeyS", all.clone(), true),
                ("Digit1", all.clone(), true),
                ("Tab", all, false),
                ("F1", vec![own], true),
            ],
        ),
    );
}

/// What the open tree tells, talent by talent, and which of them are learned.
fn tree(screen: &Screen) -> (Vec<String>, Vec<u8>) {
    let ui = screen.ui();
    let told = |n: &u8| text(screen, &["StatBranchDrawer", &format!("UpgradeName{n}")]);
    let is_learned = |n: &u8| {
        let button = panel(ui, &["StatBranchDrawer", &format!("Upgrade{n}")]);
        let classes = &ui.panel(button).unwrap().classes;
        classes.iter().any(|class| class == "BranchChosen")
    };
    let talents = [1, 2, 3, 4, 5, 6, 7, 8];
    (
        talents.iter().map(told).collect(),
        talents.into_iter().filter(is_learned).collect(),
    )
}

/// Pointing at the icon shows the tree as well, but not as one that is open.
fn is_tree_open(screen: &Screen) -> bool {
    let tree = panel(screen.ui(), &["statbranchdialog"]);
    let classes = &screen.ui().panel(tree).expect("the tree").classes;
    classes.iter().any(|class| class == "ShowStatBranch")
}

/// Opens the tree or closes it, and takes the hand off its icon.
fn toggle_tree(screen: &mut Screen) {
    screen.click(&["StatBranch"], 5);
    screen.hand(Gesture::Move, [960, 400]);
    wait(screen, 40);
}

#[test]
fn the_open_tree_closes_with_another_unit_and_tells_the_talents_of_whoever_is_looked_at() {
    let _gpu = super::gpu_permit();
    let mut screen = Screen::with_menu(demo_pack_dir(), [1920, 1080]);
    screen.play_demo(HeroId::AXE);
    let own = own_hero(&screen);
    let place = place_of_unit(&screen, own);
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::LINA,
        enemy: true,
        at: beside(place, 300),
    }));
    wait(&mut screen, 20);
    let is_lina = |unit: &UnitView| unit.hero == Some(HeroId::LINA);
    let (lina, _) = find(&screen, is_lina).expect("the enemy");
    // Both learn one talent, each another one.
    look_at(&mut screen, lina);
    let levels = Cheat::Levels { count: 9 };
    for (unit, code) in [(lina, "Digit2"), (own, "Digit1")] {
        look_at(&mut screen, unit);
        screen.act(Action::UnitCheat {
            cheat: levels,
            skip_own_hero: false,
        });
        wait(&mut screen, 10);
        toggle_tree(&mut screen);
        tap(&mut screen, code, BARE);
        wait(&mut screen, 20);
        if is_tree_open(&screen) {
            toggle_tree(&mut screen);
        }
    }

    toggle_tree(&mut screen);
    screen.save("talents_of_the_own_hero");
    let of_axe = tree(&screen);
    let open = is_tree_open(&screen);
    look_at(&mut screen, lina);
    screen.save("talents_closed_by_the_enemy");
    let still_open = is_tree_open(&screen);
    toggle_tree(&mut screen);
    screen.save("talents_of_the_enemy");
    let of_lina = tree(&screen);
    expect(
        (open, still_open, is_tree_open(&screen)),
        Expected::contract(
            "the tree closes as the enemy is looked at, and opens for them",
            (true, false, true),
        ),
    );
    expect(
        (of_axe.1, of_lina.1),
        Expected::contract(
            "each tree marks what its own hero has learned",
            (vec![2], vec![1]),
        ),
    );
    let differ = of_axe.0.iter().zip(&of_lina.0).filter(|(a, b)| a != b);
    expect(
        differ.count(),
        Expected::contract("no talent of one is one of the other", 8),
    );
    let (tower, _) = find(&screen, is_enemy_tower).expect("a tower of the enemy");
    look_at(&mut screen, tower);
    screen.save("no_talents_of_a_tower");
    expect(
        is_tree_open(&screen),
        Expected::contract("a tower has no tree", false),
    );
}

/// A player learns nothing for an enemy, so the keys that would do it keep what they do without the
/// tree.
#[test]
fn the_open_tree_of_an_enemy_leaves_the_number_keys_to_the_groups() {
    let _gpu = super::gpu_permit();
    let mut screen = Seated::new().screen;
    let own = own_hero(&screen);
    tap(&mut screen, "Digit1", CTRL);
    let is_lina = |unit: &UnitView| unit.hero == Some(HeroId::LINA);
    let (lina, _) = find(&screen, is_lina).expect("the enemy");
    look_at(&mut screen, lina);
    toggle_tree(&mut screen);
    screen.save("talents_of_an_enemy_in_a_match");
    expect(
        (hand(&screen).1, is_tree_open(&screen)),
        Expected::contract("the talents of the enemy are told", (Some(lina), true)),
    );
    tap(&mut screen, "Digit1", BARE);
    wait(&mut screen, 10);
    expect(
        (hand(&screen).1, is_tree_open(&screen)),
        Expected::contract(
            "the group is in hand, and the tree gone",
            (Some(own), false),
        ),
    );
}

/// The key of the tree, which is not under its icon as that is hidden for a tower.
const TREE_KEY: &str = "KeyU";

#[test]
fn the_key_of_the_tree_opens_none_for_a_tower_and_none_for_the_hero_after_it() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_juggernaut");
    let own = own_hero(&screen);
    tap(&mut screen, "Digit1", CTRL);
    let (tower, _) = find(&screen, is_enemy_tower).expect("a tower of the enemy");
    look_at(&mut screen, tower);
    tap(&mut screen, TREE_KEY, BARE);
    wait(&mut screen, 10);
    tap(&mut screen, "Digit1", BARE);
    wait(&mut screen, 20);
    screen.save("no_talents_after_a_tower");
    let after_tower = (hand(&screen).1, is_tree_open(&screen));
    tap(&mut screen, TREE_KEY, BARE);
    wait(&mut screen, 20);
    expect(
        (after_tower, is_tree_open(&screen)),
        Expected::contract(
            "the key of the group takes the hero without a tree, and the key of the tree opens it then",
            ((Some(own), false), true),
        ),
    );
}

#[test]
fn a_group_without_anyone_looks_at_those_in_hand_and_not_at_the_tower() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_juggernaut");
    let own = own_hero(&screen);
    let tower = click_on_a_tower(&mut screen);
    let [home, away] = [own, tower].map(|unit| place_of_unit(&screen, unit));
    let at_first = looked_at(&screen);
    for _ in 0..2 {
        tap(&mut screen, "Digit5", BARE);
    }
    wait(&mut screen, 10);
    let seen = looked_at(&screen);
    expect_that(
        [home, away, at_first, seen],
        distance(at_first, away) < 400 && distance(seen, home) < 400,
        "the camera goes from the tower to the hero in hand",
    );
}

/// The flags on the ground, which wait for those who are to come to them.
fn flags(screen: &Screen) -> usize {
    let shown = screen.presenter.effect_snapshots().into_iter();
    let flags = shown.filter(|effect| effect.root.ends_with("/waypoint_flag.vpcf"));
    flags.count()
}

/// The hero stays where it is, and would have its flag taken down at once.
#[test]
fn a_flag_put_up_while_a_tower_is_looked_at_waits_for_those_in_hand() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_meepo");
    let own = own_hero(&screen);
    let mut clones = named(&screen, "meepo");
    clones.retain(|&id| id != own);
    let home = place_of_unit(&screen, own);
    look_at(&mut screen, clones[0]);
    screen.act(Action::Move(beside(home, 3_000)));
    let (tower, _) = find(&screen, is_enemy_tower).expect("a tower of the enemy");
    look_at(&mut screen, tower);
    let stamp = with_frame(&screen, |frame| frame.presented());
    let later = Action::Move(beside(home, 300));
    give(&mut screen, Input::QueueOrder(stamp, later));
    let seen = [20, 150].map(|frames| {
        wait(&mut screen, frames);
        flags(&screen)
    });
    expect(
        seen,
        Expected::contract("it stands for as long as the clone is on its way", [1, 1]),
    );
}

/// The panels of whoever only watches: a tower, one hero and the other, each with its own name, and
/// the talents of the one that is looked at.
fn expect_to_watch_each(screen: &mut Screen, what: &'static str) {
    let heroes = [0, 1].map(|slot| {
        with_frame(screen, |frame| {
            let slot = SlotId::new(slot).expect("a seat");
            frame.hero(slot).expect("a hero").observation().id
        })
    });
    let (tower, _) = find(screen, is_enemy_tower).expect("a tower of the enemy");
    let mut names = Vec::new();
    for unit in [tower, heroes[1], heroes[0]] {
        look_at(screen, unit);
        names.push(name(screen));
        expect(
            hand(screen),
            Expected::contract(what, (vec![unit], Some(unit))),
        );
    }
    screen.save(&format!("inspected_{}", what.replace(' ', "_")));
    names.sort();
    names.dedup();
    expect_that(
        &names,
        names.len() == 3 && names.iter().all(|name| !name.is_empty()),
        "each of the three is told by a name of its own",
    );

    toggle_tree(screen);
    let first = tree(screen).0;
    look_at(screen, heroes[1]);
    let still_open = is_tree_open(screen);
    toggle_tree(screen);
    let second = tree(screen).0;
    screen.save(&format!("talents_{}", what.replace(' ', "_")));
    let differ = first.iter().zip(&second).filter(|(a, b)| a != b).count();
    expect(
        (still_open, differ),
        Expected::contract("the tree closes and tells the other's talents", (false, 8)),
    );

    // A key that picks a player leaves the tower for that player's hero.
    look_at(screen, tower);
    let of_tower = name(screen);
    tap(screen, "Digit1", BARE);
    wait(screen, 10);
    expect_that(
        (&of_tower, name(screen)),
        name(screen) != of_tower && hand(screen).1 != Some(tower),
        "the HUD turns to the player that is picked",
    );
}

#[test]
fn whoever_plays_a_recording_looks_at_any_unit() {
    let _gpu = super::gpu_permit();
    let heroes = [HeroId::AXE, HeroId::LINA];
    let (bytes, ()) = record_of("inspected_recording", heroes, |play| play.pass(120));
    let mut screen = watch(bytes);
    tell(&mut screen, Input::Focus(Some(SlotId::of::<1>())), 10);
    expect_to_watch_each(&mut screen, "of a recording");
}

/// What a server tells a spectator of a match between Axe and Lina.
fn spectated() -> gemdota_testkit::ScriptedNetwork {
    let server = Server::demo_with_spectators();
    let mut own = server.connect("left");
    own.until("the first player is seated", |app| {
        app.lobby().slot.is_some()
    });
    let mut spectator = server.connect_spectator("observer");
    spectator.record_network();
    spectator.until("the lobby", |app| app.phase() == Phase::Lobby);
    let mut other = server.connect("right");
    for (client, hero) in [(&mut own, HeroId::AXE), (&mut other, HeroId::LINA)] {
        client.until("the draft", |app| app.phase() == Phase::Selecting);
        client.act(Input::LockIn(hero));
    }
    for client in [&mut own, &mut other, &mut spectator] {
        client.until("the match", |app| app.phase() == Phase::Playing);
    }
    for _ in 0..90 {
        Client::step(&mut own, &mut other);
        let told = own.app().latest_tick().expect("a tick");
        spectator.until("the spectator caught up", |app| {
            app.latest_tick().is_some_and(|tick| tick >= told)
        });
    }
    spectator.take_network()
}

#[test]
fn a_spectator_of_a_live_match_looks_at_any_unit() {
    let _gpu = super::gpu_permit();
    let told = spectated();
    let mut screen = Screen::with_menu(demo_pack_dir(), [1920, 1080]);
    let connect = Input::Connect {
        name: "observer".into(),
        role: Role::Spectator,
    };
    let connected = screen.presenter.input(at(screen.now), connect);
    connected.expect("connect as a spectator");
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
    expect_to_watch_each(&mut screen, "of a live match");
}

#[test]
fn another_hero_of_the_player_has_no_rows_of_the_bodies_of_the_one_before() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of("npc_dota_hero_arc_warden");
    call_double(&mut screen);
    let rows = |screen: &Screen| count(screen, row, 6);
    expect(
        (named(&screen, "arc_warden").len(), rows(&screen)),
        Expected::contract("the hero and its double have a row each", (2, 2)),
    );
    screen.save("bodies_before_the_change");
    let to_hero = |screen: &mut Screen, key: &str| {
        let hero = dotaoss_core::HEROES.iter().find(|hero| hero.key == key);
        let hero = hero.expect("a known hero").id;
        screen.act(Action::Setup(Cheat::DemoChangeHero { hero }));
        wait(screen, 60);
    };
    to_hero(&mut screen, "npc_dota_hero_juggernaut");
    screen.save("bodies_after_the_change");
    let own = own_hero(&screen);
    expect(
        (rows(&screen), hand(&screen)),
        Expected::contract("the new hero is alone", (0, (vec![own], Some(own)))),
    );
}

#[test]
fn what_is_not_ready_says_so_while_a_tower_is_looked_at_and_leaves_it_looked_at() {
    let _gpu = super::gpu_permit();
    let mut screen = hud_heroes::demo_of(HeroId::AXE);
    screen.act(Action::Setup(Cheat::Levels { count: 5 }));
    screen.act(Action::Learn(AbilitySlot::of::<0>()));
    screen.act(Action::Setup(Cheat::Item {
        item: item("item_phase_boots"),
    }));
    for key in ["KeyQ", "KeyZ"] {
        press_key(&mut screen, key, 30);
    }
    let own = own_hero(&screen);
    let (tower, _) = find(&screen, is_enemy_tower).expect("a tower of the enemy");
    look_at(&mut screen, tower);
    screen.hand(Gesture::Move, [960, 500]);
    let before = at_cursor(&screen);
    let looked_at = |screen: &Screen| (hand(screen).1, name(screen));
    let at_first = looked_at(&screen);
    expect(
        at_first.0,
        Expected::contract("the tower is looked at", Some(tower)),
    );
    expect_refused(&mut screen, "KeyQ", "OnCooldown");
    wait(&mut screen, 10);
    screen.save("inspected_tower_and_not_ready");
    let left = at_cursor(&screen);
    let after_spell = looked_at(&screen);
    expect_refused(&mut screen, "KeyZ", "OnCooldown");
    wait(&mut screen, 10);
    expect(
        [after_spell, looked_at(&screen)],
        Expected::contract(
            "neither a spell nor an item that is turned down takes the HUD off the tower",
            [at_first.clone(), at_first],
        ),
    );
    // One that is carried out does.
    tap(&mut screen, "KeyS", BARE);
    wait(&mut screen, 10);
    expect(
        hand(&screen).1,
        Expected::contract("an order that is given goes back to the hand", Some(own)),
    );
    let seconds = left.as_deref().and_then(|left| left.parse::<f32>().ok());
    expect_that(
        (&before, &left),
        before.is_none() && seconds.is_some_and(|left| left > 1.0),
        "the cursor tells how long the spell of the unit in hand takes",
    );
}

/// Whose voices are heard after an order to go, with the first unit like this looked at.
fn voices_with(ear: &mut Ear, is_one: impl Fn(&UnitView) -> bool) -> Vec<String> {
    /// The role that the engine knows a voice by.
    const SPEECH: u16 = 13;
    let at = ear.now();
    let look = {
        let seen = ear.client.match_snapshot(at);
        let frame = seen.frame.as_ref().expect("a match is on");
        let mut units = frame.units();
        let unit = units.find(|unit| is_one(unit.observation()));
        let unit = unit.expect("the unit is in sight").observation().id;
        Input::Select(frame.presented(), unit)
    };
    ear.client.input(at, look).expect("look at the unit");
    // A hero that is looked at may say so.
    ear.seconds(4);
    ear.forget();
    let home = ear.hero().pos;
    ear.order(Action::Move(beside(home, -300)));
    ear.frames(30);
    let spoken = ear.heard.iter();
    let spoken = spoken.filter(|(_, sound)| sound.key.role == SPEECH);
    let voices = spoken.map(|(_, sound)| sound.event.split('_').next().unwrap_or_default());
    voices.map(str::to_owned).collect()
}

#[test]
fn whoever_obeys_answers_an_order_given_while_a_tower_is_looked_at() {
    let mut ear = Ear::in_demo(HeroId::SHADOW_FIEND);
    // The greeting is over.
    ear.seconds(12);
    let voices = voices_with(&mut ear, is_enemy_tower);
    expect(
        voices,
        Expected::contract("the hero in hand answers", vec!["nevermore".to_owned()]),
    );
}

/// The settings keep the order from a hero that channels, and so the HUD stays with the enemy.
#[test]
fn an_enemy_who_is_looked_at_never_answers_an_order_that_a_channel_holds_back() {
    let mut ear = Ear::in_demo(HeroId::CRYSTAL_MAIDEN);
    ear.seconds(12);
    ear.client
        .choose_setting("dota_player_channels_require_stop", "1");
    ear.cheat(Cheat::Levels { count: 29 });
    ear.cheat(Cheat::MaxAbilities);
    let at = beside(ear.hero().pos, 1_200);
    ear.cheat(Cheat::CreateHero {
        hero: HeroId::LINA,
        enemy: true,
        at,
    });
    let is_channel = |ability: &AbilityView| {
        let key = dotaoss_core::ability_def(ability.id).map(|def| def.key);
        key == Some("crystal_maiden_freezing_field")
    };
    let slot = ear.hero().abilities.iter().position(is_channel);
    let slot = AbilitySlot::new(slot.expect("the channel") as u8).expect("a slot");
    ear.order(Action::Cast(slot, Target::None));
    ear.seconds(1);
    let is_lina = |unit: &UnitView| unit.hero == Some(HeroId::LINA);
    let voices = voices_with(&mut ear, is_lina);
    let is_channelling = ear.hero().statuses.bits & StatusFlags::CHANNELLING != 0;
    expect(
        is_channelling,
        Expected::self_check("the channel goes on after the order", true),
    );
    expect_that(
        &voices,
        voices.iter().all(|voice| voice != "lina"),
        "the enemy says nothing",
    );
}
