//! The cursor tells what a click would do. Which one build 7029 shows was read off its client, and the
//! pictures with the pixel that points are those of the installed game.
use super::live::Player;
use dotaoss_proto::{AbilitySlot, HeroId, UnitView, Vec2};
use gemdota_assets::CursorKind::{self, *};
use gemdota_engine::api::{Action, AllyClick, Gesture};
use gemdota_testkit::{Expected, expect};
use gemdota_ui::LayoutUnit;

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
    player.ear.order(Action::Learn(AbilitySlot::of::<0>()));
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

/// Vector-targeted abilities that also target trees (e.g. Muerta Dead Shot) accept standing trees
/// as valid vector drag starts, show a valid spell cursor over them, preview the exact ricochet
/// direction the server takes (caster through tree), fell the tree, hit the hero behind the tree
/// rather than a hero to the side, and consume cooldown/mana.
#[test]
fn muerta_dead_shot_vector_drags_from_a_standing_tree_and_fells_it() {
    let mut player = Player::of(HeroId::MUERTA, &[]);
    player.ear.order(Action::Learn(AbilitySlot::of::<0>()));
    player.ear.frames(10);

    let hero = player.hero();
    let standing_tree = |player: &mut Player| -> (usize, Vec2) {
        let at = player.ear.now();
        let snap = player.ear.client.match_snapshot(at);
        let frame = snap.frame.as_ref().expect("frame");
        let terrain = dotaoss_core::terrain_of(dotaoss_core::map_of(frame.map_id()));
        let felled = frame.felled_trees();
        let trees = terrain.tree_positions();
        trees
            .iter()
            .enumerate()
            .filter(|(idx, _)| !felled.iter().any(|&f| f as usize == *idx))
            .min_by_key(|(_, pos)| pos.distance_squared(hero.pos))
            .map(|(idx, &pos)| (idx, pos))
            .expect("standing tree near Muerta")
    };

    let (tree_idx, tree_pos) = standing_tree(&mut player);
    let mid = Vec2::from_ints(
        (hero.pos.x.to_int() + tree_pos.x.to_int()) / 2,
        (hero.pos.y.to_int() + tree_pos.y.to_int()) / 2,
    );
    let at = player.ear.now();
    player.ear.client.focus_point(at, mid);
    player.ear.frames(15);

    // Place one enemy hero directly behind the tree along caster->tree and another to the side.
    let ax = (tree_pos.x.to_int() - hero.pos.x.to_int()) as f64;
    let ay = (tree_pos.y.to_int() - hero.pos.y.to_int()) as f64;
    let len = ax.hypot(ay).max(1.0);
    let (ux, uy) = (ax / len, ay / len);
    let off = |fx: f64, fy: f64| ((ax + fx * 350.0) as i32, (ay + fy * 350.0) as i32);
    let (sx, sy) = off(-uy, ux);
    let (bx, by) = off(ux, uy);
    let side_foe = player.enemy(sx, sy);
    let _ = player.enemy(bx, by);
    let behind_foe_id = {
        let at = player.ear.now();
        let snap = player.ear.client.match_snapshot(at);
        snap.frame
            .as_ref()
            .expect("frame")
            .units()
            .map(|u| u.observation())
            .find(|u| {
                u.team == dotaoss_proto::Team::Dire && u.hero.is_some() && u.id != side_foe.id
            })
            .expect("second enemy hero behind the tree")
            .id
    };
    player.ear.frames(20);
    let hp_of = |player: &mut Player, id: dotaoss_proto::EntityId| -> i32 {
        let at = player.ear.now();
        let snap = player.ear.client.match_snapshot(at);
        snap.frame
            .as_ref()
            .expect("frame")
            .units()
            .find(|u| u.observation().id == id)
            .expect("enemy unit")
            .observation()
            .hp
    };
    let side_hp_before = hp_of(&mut player, side_foe.id);
    let behind_hp_before = hp_of(&mut player, behind_foe_id);

    player.key("KeyQ", false);
    // Pressing on bare ground (neither unit nor tree) must not start a Dead Shot cast.
    player.point(
        Vec2::from_ints(hero.pos.x.to_int() + 120, hero.pos.y.to_int()),
        0,
    );
    player.ear.frame();
    player.hold(Gesture::Down);
    player.ear.frame();
    player.hold(Gesture::Up);
    player.ear.frames(10);
    let ground_cast_cd = player.hero().abilities[0].cooldown_left() > dotaoss_proto::Ticks::ZERO;

    // Now arm Q again, hover the standing tree, and drag sideways toward the side enemy.
    player.key("KeyQ", false);
    player.point(tree_pos, 40);
    player.ear.frame();
    let tree_cursor = player.cursor();

    player.hold(Gesture::Down);
    player.ear.frame();
    let drag_end = Vec2::from_ints(hero.pos.x.to_int() + sx, hero.pos.y.to_int() + sy);
    player.point(drag_end, 0);
    player.ear.frame();

    // While dragging sideways, the ground preview must still point along caster->tree (matching
    // the actual server ricochet), NOT sideways toward `drag_end`.
    let preview_matches_ricochet = player
        .ear
        .client
        .live_effects()
        .find(|effect| {
            effect
                .template
                .and_then(|t| t.strip_prefix("particles/ui_mouseactions/"))
                .is_some_and(|name| name.starts_with("range_finder"))
        })
        .is_some_and(|effect| {
            let cp1 = effect.points[gemdota_particles::CpIndex::new(1).unwrap()].pos;
            let cp2 = effect.points[gemdota_particles::CpIndex::new(2).unwrap()].pos;
            let px = f64::from(cp2.x - cp1.x);
            let py = f64::from(cp2.y - cp1.y);
            let plen = px.hypot(py);
            plen > 100.0 && ((px * ux + py * uy) / plen) > 0.99
        });

    player.hold(Gesture::Up);
    player.ear.frames(45);

    let after_hero = player.hero();
    let at = player.ear.now();
    let snap = player.ear.client.match_snapshot(at);
    let tree_felled = snap
        .frame
        .as_ref()
        .expect("frame")
        .felled_trees()
        .iter()
        .any(|&f| f as usize == tree_idx);
    let q_on_cd = after_hero.abilities[0].cooldown_left() > dotaoss_proto::Ticks::ZERO;
    let side_hp_after = hp_of(&mut player, side_foe.id);
    let behind_hp_after = hp_of(&mut player, behind_foe_id);

    expect(
        (
            ground_cast_cd,
            tree_cursor,
            preview_matches_ricochet,
            tree_felled,
            q_on_cd,
            behind_hp_after < behind_hp_before,
            side_hp_after == side_hp_before,
        ),
        Expected::contract(
            "Dead Shot refuses bare ground drag, shows valid cursor over standing tree, previews caster->tree ricochet, fells tree, hits the hero behind the tree, leaves the side hero unharmed, and starts cooldown",
            (false, Spell, true, true, true, true, true),
        ),
    );
}

/// Aghanim's Scepter self-cast via both double-tap and Alt+key dispatches cleanly without router
/// rejection for Invoker Cataclysm (Sun Strike) and Earthshaker Enchant Totem.
#[test]
fn scepter_self_cast_works_by_double_tap_and_alt_key_for_cataclysm_and_enchant_totem() {
    use dotaoss_proto::Cheat;
    // 1. Earthshaker Aghs Enchant Totem: double-tap W and Alt+W self-cast in place without leaping.
    let mut shaker = Player::of(HeroId::EARTHSHAKER, &["ultimate_scepter"]);
    shaker.ear.order(Action::Learn(AbilitySlot::of::<1>()));
    shaker.ear.frames(10);
    let start_pos = shaker.hero().pos;

    shaker.key("KeyW", false);
    shaker.key("KeyW", false);
    shaker.ear.frames(45);
    let es_dt_cd = shaker.hero().abilities[1].cooldown_left() > dotaoss_proto::Ticks::ZERO;
    let es_dt_stayed = shaker.hero().pos == start_pos;

    shaker.ear.cheat(Cheat::Refresh);
    shaker.ear.frames(10);
    shaker.key("KeyW", true);
    shaker.ear.frames(45);
    let es_alt_cd = shaker.hero().abilities[1].cooldown_left() > dotaoss_proto::Ticks::ZERO;
    let es_alt_stayed = shaker.hero().pos == start_pos;

    // 2. Invoker Aghs Sun Strike (Cataclysm): choose Exort Scepter (option 3), then double-tap D
    // and Alt+D trigger Cataclysm cooldown (>60s).
    let mut invoker = Player::of(HeroId::INVOKER, &["ultimate_scepter"]);
    let _foe = invoker.enemy(400, 0);
    invoker.ear.order(Action::ChooseUpgrade(
        dotaoss_proto::UpgradeKind::Scepter,
        3,
    ));
    for _ in 0..3 {
        invoker.ear.order(Action::Learn(AbilitySlot::of::<2>()));
    }
    invoker.ear.frames(10);
    for key in ["KeyE", "KeyE", "KeyE", "KeyR"] {
        invoker.key(key, false);
        invoker.ear.frames(4);
    }
    invoker.ear.frames(10);
    let has_sun_strike = invoker
        .hero()
        .abilities
        .get(3)
        .is_some_and(|ab| ab.id == dotaoss_proto::AbilityId::SUN_STRIKE);

    invoker.key("KeyD", false);
    invoker.key("KeyD", false);
    invoker.ear.frames(25);
    let inv_dt_cataclysm =
        invoker.hero().abilities[3].cooldown_left() > dotaoss_proto::Ticks::new(60 * 30);

    invoker.ear.cheat(Cheat::Refresh);
    invoker.ear.frames(10);
    invoker.key("KeyD", true);
    invoker.ear.frames(25);
    let inv_alt_cataclysm =
        invoker.hero().abilities[3].cooldown_left() > dotaoss_proto::Ticks::new(60 * 30);

    expect(
        (
            es_dt_cd,
            es_dt_stayed,
            es_alt_cd,
            es_alt_stayed,
            has_sun_strike,
            inv_dt_cataclysm,
            inv_alt_cataclysm,
        ),
        Expected::contract(
            "Earthshaker Aghs Enchant Totem and Invoker Aghs Cataclysm both self-cast via double-tap and Alt+key",
            (true, true, true, true, true, true, true),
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
    use gemdota_testkit::capture::PlayedPage;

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

#[test]
fn an_aim_is_drawn_told_by_the_cursor_and_an_illegal_click_is_heard() {
    use super::super::{duel::Duel, hud_heroes::hero, screen::at};
    use gemdota_present::Modifiers;

    let mut duel = Duel::alone(hero("death_prophet"));
    duel.screen.order(Action::Hold);
    duel.ticks(20);
    duel.screen.forget();
    duel.screen.presenter.client_mut().drain_host_commands();
    for down in [true, false] {
        duel.screen.key("KeyE", Modifiers::default(), down);
        duel.screen.settle();
    }
    let me = duel.read(duel.own(), |u| u.pos);
    let own_px = duel
        .screen
        .presenter
        .client()
        .pixel_of(at(duel.screen.now), me, 40)
        .expect("own hero on screen");
    duel.screen.hand(Gesture::Move, own_px);
    duel.ticks(3);
    let cursor = duel
        .screen
        .presenter
        .client_mut()
        .drain_host_commands()
        .into_iter()
        .filter_map(|cmd| match cmd {
            gemdota_present::HostCommand::SetCursor(kind) => Some(kind),
            _ => None,
        })
        .next_back();
    duel.screen.hand(Gesture::Down, own_px);
    duel.screen.hand(Gesture::Up, own_px);
    duel.ticks(20);
    expect(
        (
            cursor,
            duel.screen.heard("General.Cancel"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "casting Spirit Siphon on oneself shows CursorKind::SpellIllegal and plays General.Cancel once",
            (Some(CursorKind::SpellIllegal), 1, true),
        ),
    );
}
