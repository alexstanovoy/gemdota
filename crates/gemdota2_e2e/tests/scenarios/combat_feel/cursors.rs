//! The cursor tells what a click would do. Which one build 7029 shows was read off its client, and the
//! pictures with the pixel that points are those of the installed game.
use super::live::Player;
use dotaoss_proto::{AbilitySlot, HeroId, UnitView, Vec2};
use gemdota2_assets::CursorKind::{self, *};
use gemdota2_engine::api::{Action, AllyClick, Gesture};
use gemdota2_testkit::{Expected, expect};
use gemdota2_ui::LayoutUnit;

/// The cursor after this many steps to the side of a unit, or over its waist.
fn over(player: &mut Player, unit: &UnitView, aside: i32) -> CursorKind {
    let [x, y] = [unit.pos.x, unit.pos.y].map(|v| v.to_int());
    let waist = if aside == 0 { 64 } else { 0 };
    player.point(Vec2::from_ints(x + aside, y), waist);
    player.ear.frame();
    player.cursor()
}

#[test]
fn the_cursor_tells_an_ally_an_enemy_and_the_ground_apart() {
    let mut player = Player::with(&["blink"]);
    let enemy = player.enemy(300, 200);
    let hero = player.hero();
    let seen = [(&hero, 250), (&hero, 0), (&enemy, 0), (&enemy, 250)]
        .map(|(unit, aside)| over(&mut player, unit, aside));
    expect(
        seen,
        Expected::contract(
            "the plain arrow over the ground, green over the hero, red over the enemy",
            [Default, Ally, Enemy, Default],
        ),
    );
}

#[test]
fn an_attack_is_aimed_with_a_cursor_for_each_kind_of_target() {
    let mut player = Player::with(&["blink"]);
    let enemy = player.enemy(300, 200);
    let hero = player.hero();
    player.key("KeyA", false);
    let seen =
        [(&hero, 250), (&enemy, 0), (&hero, 0)].map(|(unit, aside)| over(&mut player, unit, aside));
    player.key("Escape", false);
    let after = over(&mut player, &hero, 250);
    expect(
        (seen, after),
        Expected::contract(
            "ground, an enemy, and oneself, whom nobody can attack; then the plain arrow",
            ([Attack, AttackEnemy, AttackIllegal], Default),
        ),
    );
}

#[test]
fn a_spell_is_aimed_with_a_cursor_that_tells_what_stops_it() {
    let mut player = Player::with(&["orchid"]);
    let near = player.enemy(300, 200);
    let hero = player.hero();
    player.key("KeyZ", false);
    let seen = [(&hero, 250), (&near, 0), (&hero, 0), (&hero, 900)]
        .map(|(unit, aside)| over(&mut player, unit, aside));
    expect(
        seen,
        Expected::contract(
            "over the ground, over an enemy in reach, over oneself, and out of reach",
            [Spell, SpellEnemy, SpellIllegal, SpellWalk],
        ),
    );
}

/// Swashbuckle begins where the button goes down and flies the way it is dragged. Who stands under
/// the pointer is no target of it, and how far the hand drags is no way to walk.
#[test]
fn a_cast_that_a_drag_aims_is_judged_by_where_the_drag_begins() {
    let mut player = Player::of(HeroId::PANGOLIER, &[]);
    // The panel of the demo stands on the side of the minimap, and would lie over what is out of
    // reach.
    player.ear.client.set_up_as_filmed();
    player.ear.order(Action::Learn(AbilitySlot(0)));
    player.ear.frames(10);
    let enemy = player.enemy(300, 200);
    let hero = player.hero();
    player.key("KeyQ", false);
    let aimed = [(&hero, 250), (&enemy, 0), (&hero, 900)]
        .map(|(unit, aside)| over(&mut player, unit, aside));
    let mut drag_from = |aside| {
        over(&mut player, &hero, aside);
        player.hold(Gesture::Down);
        let dragged = [900, 250].map(|aside| over(&mut player, &hero, aside));
        player.hold(Gesture::Context(AllyClick::Follow));
        player.hold(Gesture::Up);
        player.key("KeyQ", false);
        dragged
    };
    let dragged = [250, 900].map(&mut drag_from);
    expect(
        (aimed, dragged),
        Expected::contract(
            "over the ground, an enemy and out of reach; then from near to far, and from far to near",
            ([Spell, SpellEnemy, SpellWalk], [[Spell; 2], [SpellWalk; 2]]),
        ),
    );
}

/// A carried item hovers no panel, but the panels still hide the world.
#[test]
fn a_carried_item_tells_who_it_is_over_but_not_who_is_behind_a_panel() {
    let mut player = Player::with(&["blink"]);
    let slot = player.ear.panel(&["inventory_slot_0"]);
    let hero = player.hero();
    let [x, y] = [hero.pos.x, hero.pos.y].map(|v| v.to_int());
    // Further ahead the hero is at the edge of the screen, where the pointer moves the camera.
    let seen = [0, 520].map(|ahead| {
        let at = player.ear.now();
        let looked_at = Vec2::from_ints(x, y + ahead);
        player.ear.client.focus_point(at, looked_at);
        player.ear.frames(30);
        let free = over(&mut player, &hero, 0);
        player.ear.pointer(Gesture::Move, slot);
        player.ear.pointer(Gesture::Down, slot);
        let carried = over(&mut player, &hero, 0);
        player.ear.pointer(Gesture::Up, slot);
        [free, carried]
    });
    expect(
        seen,
        Expected::contract(
            "the hero in the open, and behind the panels at the bottom, without and with an item",
            [[Ally; 2], [Default; 2]],
        ),
    );
}

#[test]
fn a_point_to_spend_is_offered_with_its_own_cursor() {
    let mut player = Player::with(&["blink"]);
    let hero = player.hero();
    let before = over(&mut player, &hero, 250);
    player.key("KeyO", false);
    let learning = over(&mut player, &hero, 200);
    expect(
        [before, learning],
        Expected::contract("the cursor of a skill point", [Default, LearnAbility]),
    );
}

/// Build 7029 has these two pictures but shows them nowhere.
#[test]
fn an_item_of_the_shop_tells_whether_it_can_be_bought() {
    let mut player = Player::with(&[]);
    let at = player.ear.now();
    let is_open = player.ear.client.toggle_shop(at).expect("open the shop");
    expect(is_open, Expected::self_check("the shop is open", true));
    player.ear.frames(30);
    let ui = player.ear.client.active_ui().expect("the HUD");
    let items = ui.panels().iter().filter(|panel| {
        let is_item = panel.kind == "DOTAShopItem" && panel.geometry.visible;
        is_item
            && panel
                .geometry
                .bounds()
                .size
                .iter()
                .all(|side| side.raw() > 0)
    });
    let items = items.map(|panel| {
        let rect = panel.geometry.bounds();
        let middle = [0, 1].map(|axis| rect.origin[axis].raw() + rect.size[axis].raw() / 2);
        let is_offered = panel.classes.iter().any(|class| class == "CanPurchase");
        let pixel = middle.map(|v| ui.viewport().scale(LayoutUnit::from_raw(v)).raw() / 64);
        (pixel.map(|v| v as u32), is_offered)
    });
    let items: Vec<_> = items.collect();
    let mut wrong = Vec::new();
    for &(pixel, is_offered) in &items {
        player.ear.pointer(Gesture::Move, pixel);
        player.ear.frame();
        let shown = player.cursor();
        if shown != if is_offered { Buy } else { CannotBuy } {
            wrong.push((pixel, is_offered, shown));
        }
    }
    let kinds = [true, false].map(|is_offered| items.iter().any(|item| item.1 == is_offered));
    player.ear.pointer(Gesture::Move, [400, 690]);
    player.ear.frame();
    expect(
        (kinds, wrong, player.cursor()),
        Expected::contract(
            "gold for what can be bought and copper for the rest, and none of them elsewhere",
            ([true, true], Vec::new(), Default),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::super::super::{
        deterministic_capture::{native_harness, playable_showcase_pack_dir},
        gpu_permit,
        sounds::ear::Ear,
    };
    use super::*;
    use gemdota2_testkit::capture::PlayedPage;

    const SCREEN: [u32; 2] = [1280, 720];
    /// Somewhere on the HUD, and on the ground beside the hero.
    const PORTRAIT: [u32; 2] = [400, 690];

    /// The name of the cursor, for a style that shows a picture of the game and where it points: a
    /// spell with its middle, everything else with its tip.
    fn shown(page: &mut PlayedPage) -> String {
        let [name, style] = page.cursor().expect("read the style of the canvas");
        let is_picture = style.starts_with("url(\"data:image/png;base64,");
        let spot = if name.starts_with("spell") { 16 } else { 0 };
        let points = style.ends_with(&format!(" {spot} {spot}, auto"));
        expect(
            (name.as_str(), is_picture, points),
            Expected::contract("a picture and where it points", (name.as_str(), true, true)),
        );
        name
    }

    #[test]
    fn a_page_shows_the_cursors_of_the_game_and_changes_them_with_what_the_pointer_does() {
        let mut twin = Ear::in_demo(HeroId::LINA);
        twin.frames(10);
        let hero = twin.hero();
        let at = twin.now();
        let pixel = |aside: i32, up| {
            let [x, y] = [hero.pos.x, hero.pos.y].map(|v| v.to_int());
            let spot = Vec2::from_ints(x + aside, y);
            twin.client.pixel_of(at, spot, up).expect("on screen")
        };
        let [body, ground] = [pixel(0, 64), pixel(300, 0)];
        let pack = playable_showcase_pack_dir(native_harness());
        let _gpu = gpu_permit();
        let query = "&mode=demo&hero=lina";
        let mut page = PlayedPage::open(pack, query, SCREEN).expect("open the demo in a browser");
        let mut seen = Vec::new();
        for spot in [ground, body, PORTRAIT] {
            page.point(spot).expect("move the pointer");
            seen.push(shown(&mut page));
        }
        page.key("KeyA", "a").expect("aim an attack");
        for spot in [ground, body] {
            page.point(spot).expect("move the pointer");
            seen.push(shown(&mut page));
        }
        page.key("Escape", "Escape").expect("call it off");
        page.key("KeyO", "o").expect("spend a point");
        page.point(ground).expect("move the pointer");
        seen.push(shown(&mut page));
        page.key("KeyQ", "q").expect("learn Dragon Slave");
        page.frames(20).expect("let it be learned");
        page.key("KeyQ", "q").expect("aim it");
        page.point(ground).expect("move the pointer");
        seen.push(shown(&mut page));
        let wanted = [
            "default",
            "default_team",
            "default",
            "attack_default",
            "attack_illegal",
            "learn_ability",
            "spell_default",
        ];
        expect(
            (seen, page.errors().expect("read the console")),
            Expected::contract(
                "ground, hero, HUD, an attack aimed at both, a point to spend, and a spell",
                (wanted.map(str::to_owned).to_vec(), Vec::new()),
            ),
        );
    }
}
