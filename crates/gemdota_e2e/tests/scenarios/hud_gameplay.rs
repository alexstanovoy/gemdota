//! What a player's hand does in a match: clicks, boxes and drags over the world and the HUD.
use super::{
    deterministic_capture::native_harness,
    duel::{Aim, Duel},
    hud_heroes::{
        expect_that, fresh_demo, hero, hover, panel, place, step_ticks, texts, unit_name,
    },
    hud_states::mean,
    menu_screens::menu_pack_dir,
    screen::{Screen, at},
};
use dotaoss_proto::{
    AbilitySlot, Cheat, EntityId, HeroId, ItemId, ItemSlot, SlotId, Target, UnitKind, Vec2,
};
use gemdota_engine::api::{Action, AllyClick, Gesture, Input};
use gemdota_present::Modifiers;
use gemdota_testkit::{Expected, expect};

const SIZE: [u32; 2] = [1920, 1080];

fn demo_of_axe() -> Screen {
    let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), SIZE);
    screen.play_demo(HeroId::AXE);
    screen
}

fn now(screen: &Screen) -> gemdota_engine::api::Instant {
    super::screen::at(screen.now)
}

/// Where the player's hero stands.
fn own_place(screen: &Screen) -> Vec2 {
    let seen = screen.presenter.match_snapshot(now(screen));
    let frame = seen.frame.as_ref().expect("a match is on");
    frame.hero(SlotId::of::<0>()).expect("the hero").position()
}

fn selected(screen: &Screen) -> Vec<EntityId> {
    let seen = screen.presenter.match_snapshot(now(screen));
    let mut units = seen.selected_units.to_vec();
    if units.is_empty() {
        units.extend(seen.selected_unit);
    }
    units
}

/// The first unit that `wanted` picks, and the pixel its body is drawn at.
pub(super) fn find(
    screen: &Screen,
    wanted: impl Fn(&dotaoss_proto::UnitView) -> bool,
) -> Option<(EntityId, Vec2)> {
    let seen = screen.presenter.match_snapshot(now(screen));
    let frame = seen.frame.as_ref()?;
    let unit = frame.units().find(|unit| wanted(unit.observation()))?;
    Some((unit.observation().id, unit.position()))
}

pub(super) fn pixel(screen: &Screen, place: Vec2, lift: i32) -> [u32; 2] {
    let client = screen.presenter.client();
    let hero = Some(own_place(screen));
    let camera = client
        .camera()
        .camera(now(screen), SIZE, client.terrain(), hero)
        .expect("a camera");
    let ground = client.terrain().height_at(place);
    let point = [
        i64::from(place.x.raw),
        i64::from(place.y.raw),
        i64::from(ground.raw) + (i64::from(lift) << 16),
    ];
    let ([x, y], _) = camera.project_screen_q6(point).expect("it is on screen");
    [x / 64, y / 64].map(|at| at as u32)
}

/// Presses at `from`, moves to `to` and lets go there.
fn drag(screen: &mut Screen, from: [u32; 2], to: [u32; 2]) {
    screen.hand(Gesture::Move, from);
    screen.settle();
    screen.hand(Gesture::Down, from);
    screen.settle();
    screen.hand(Gesture::Move, to);
    screen.settle();
    screen.hand(Gesture::Up, to);
    screen.settle();
}

pub(super) fn beside(place: Vec2, across: i32) -> Vec2 {
    Vec2 {
        x: dotaoss_proto::Fixed {
            raw: place.x.raw + (across << 16),
        },
        y: place.y,
    }
}

type IsWanted = fn(&dotaoss_proto::UnitView) -> bool;

/// A hand is seldom still while it clicks. A press on a unit that ends some pixels away is a click
/// on that unit, whether it is an enemy, a creep or a building.
#[test]
fn a_click_with_a_moving_mouse_still_selects_the_unit_it_began_on() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let own = own_place(&screen);
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::LINA,
        enemy: true,
        at: beside(own, 350),
    }));
    screen.act(Action::Setup(Cheat::CreateCreeps {
        enemy: true,
        at: beside(own, -900),
    }));
    let kinds: [(&str, IsWanted); 3] = [
        ("an enemy hero", |unit| unit.hero == Some(HeroId::LINA)),
        ("a creep", |unit| unit.kind == UnitKind::CreepRanged),
        ("a tower", |unit| unit.kind == UnitKind::Tower),
    ];
    for (what, wanted) in kinds {
        let (id, place) = find(&screen, wanted).expect(what);
        let moment = now(&screen);
        screen.presenter.focus_point(moment, place);
        screen.settle();
        let from = pixel(&screen, place, 60);
        let to = [from[0] + 14, from[1] + 9];
        drag(&mut screen, from, to);
        expect(
            selected(&screen),
            Expected::contract("the unit under the press is selected", vec![id]),
        );
    }
}

/// A box takes the player's own units. Over nothing of the player's it takes what else is in it,
/// and over bare ground it leaves the selection as it is.
#[test]
fn a_box_takes_own_units_first_and_otherwise_the_enemy_in_it() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let is_foe = |unit: &dotaoss_proto::UnitView| {
        unit.kind == UnitKind::Tower && unit.team == dotaoss_proto::Team::Dire
    };
    let foe = find(&screen, is_foe).expect("a tower of the other side");
    let me = find(&screen, |unit| unit.hero == Some(HeroId::AXE)).expect("the hero");
    screen.act(Action::Setup(Cheat::Invulnerable { on: true }));
    screen.act(Action::Setup(Cheat::Teleport {
        at: beside(foe.1, -450),
    }));
    let moment = now(&screen);
    screen.presenter.focus_point(moment, beside(foe.1, -220));
    screen.settle();
    let mine = pixel(&screen, own_place(&screen), 40);
    let its = pixel(&screen, foe.1, 120);
    let corner = |at: [u32; 2], by: i64| at.map(|at| (i64::from(at) + by) as u32);
    let bare = [mine[0], mine[1] + 200];
    // Whether the hero is taken, and whether the enemy is.
    let boxes = [
        (
            "the enemy alone",
            corner(its, -90),
            corner(its, 90),
            [false, true],
        ),
        ("bare ground", bare, corner(bare, 60), [false, true]),
        ("both", corner(mine, -90), corner(its, 90), [true, false]),
    ];
    for (what, from, to, wanted) in boxes {
        drag(&mut screen, from, to);
        let taken = selected(&screen);
        let taken = [me.0, foe.0].map(|id| taken.contains(&id));
        expect(
            (what, taken),
            Expected::contract("what the box takes", (what, wanted)),
        );
    }
}

/// Neither the dead nor a hidden body can be clicked, and a box takes the creep behind them.
#[test]
fn a_box_takes_neither_the_dead_nor_a_hidden_body() {
    use dotaoss_proto::StatusFlags;
    use gemdota_client::world_overlay::{Boxed, collect_marquee_units};
    use gemdota_engine::api::TickRate;
    use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};

    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let own = own_place(&screen);
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::LINA,
        enemy: true,
        at: beside(own, 350),
    }));
    screen.act(Action::Setup(Cheat::CreateCreeps {
        enemy: true,
        at: beside(own, 500),
    }));
    let seen = screen.presenter.match_snapshot(now(&screen));
    let view = seen.frame.as_ref().expect("a match is on").snapshot();
    let lina = view.units.iter();
    let mut lina = lina.filter(|unit| unit.hero == Some(HeroId::LINA));
    let lina = lina.next().expect("an enemy hero").id;
    let client = screen.presenter.client();
    let camera = client
        .camera()
        .camera(now(&screen), SIZE, client.terrain(), Some(own))
        .expect("a camera");
    let start = pixel(&screen, beside(own, 200), 200);
    let end = pixel(&screen, beside(own, 700), -250);
    let boxed = |change: &dyn Fn(&mut dotaoss_proto::UnitView)| {
        let mut view = view.clone();
        // With cheats on the player commands every unit.
        view.cheats = None;
        let changed = view.units.iter_mut().find(|unit| unit.id == lina);
        change(changed.expect("Lina"));
        let rate = TickRate::new(30).expect("a rate");
        let session = SyntheticSession::live_seat(rate, view.viewer.expect("a side"), 1);
        let mut app = start_app(session, now(&screen));
        ingest_tick(&mut app, now(&screen), view, Vec::new(), |_| {}).expect("a tick");
        let seen = app.snapshot(now(&screen));
        let frame = seen.frame.as_ref().expect("a match is on");
        let sizes = std::collections::BTreeMap::new();
        let terrain = client.terrain();
        let taken = collect_marquee_units(
            frame,
            &camera,
            terrain,
            &sizes,
            SlotId::of::<0>(),
            start,
            end,
        );
        match taken {
            Boxed::Other(id) if id == lina => "Lina",
            Boxed::Other(id) => {
                let taken = frame.unit(id).expect("a unit in sight");
                let is_creep = taken.observation().hero.is_none();
                if is_creep { "a creep" } else { "a hero" }
            }
            Boxed::Own(_) => "an own unit",
            Boxed::Nothing => "nothing",
        }
    };
    let taken = [
        boxed(&|_| {}),
        boxed(&|lina| lina.hp = 0),
        boxed(&|lina| lina.statuses.bits |= StatusFlags::HIDDEN_BODY),
        boxed(&|lina| lina.statuses.bits |= StatusFlags::OUT_OF_GAME),
    ];
    expect(
        taken,
        Expected::contract(
            "a hero before a creep, if there is one to look at",
            ["Lina", "a creep", "a creep", "a creep"],
        ),
    );
}

/// The first ability of the player's hero as the match tells it.
fn first_ability(screen: &Screen) -> dotaoss_proto::AbilityView {
    let seen = screen.presenter.match_snapshot(now(screen));
    let frame = seen.frame.as_ref().expect("a match is on");
    let hero = frame.hero(SlotId::of::<0>()).expect("the hero");
    hero.observation().abilities[0]
}

fn demo_that_knows(hero: HeroId) -> Screen {
    let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), SIZE);
    screen.play_demo(hero);
    screen.act(Action::Learn(AbilitySlot::of::<0>()));
    screen
}

/// How many pixels in and around the frame of the first ability `is_it` picks.
fn framed(screen: &Screen, is_it: impl Fn(&[u8; 3]) -> bool) -> usize {
    let ui = screen.ui();
    let button = ["Ability0", "AbilityButton"]
        .iter()
        .try_fold(ui.root(), |parent, name| ui.resolve(parent, name))
        .expect("the first ability");
    let bounds = ui.panel(button).expect("the button").geometry.bounds();
    let [x, y, width, height] = ui
        .viewport()
        .physical(bounds)
        .map(|edge| edge.raw() as usize / 64);
    let around = [
        x.saturating_sub(6),
        y.saturating_sub(6),
        width + 12,
        height + 12,
    ];
    screen
        .colours(around)
        .iter()
        .filter(|colour| is_it(colour))
        .count()
}

/// How much of that is the orange of an ability that casts by itself: some forty pixels of the lit
/// frame of build 7029, and none of a dim one.
fn orange(screen: &Screen) -> usize {
    framed(screen, |[r, g, _]| *r > 150 && r.saturating_sub(*g) > 50)
}

/// The right button on an ability that can cast by itself switches that, and so does its key with
/// Alt. The frame around it lights up as in the game.
#[test]
fn a_right_click_and_alt_with_the_key_switch_an_ability_that_casts_by_itself() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_that_knows(HeroId::DROW_RANGER);
    let before = (first_ability(&screen).on, orange(&screen));
    screen.save("autocast_off");
    let button = screen.middle_of(&["Ability0", "AbilityButton"]);
    screen.hand(Gesture::Move, button);
    screen.settle();
    screen.hand(Gesture::Context(AllyClick::Follow), button);
    screen.hand(Gesture::Move, [960, 400]);
    for _ in 0..40 {
        screen.settle();
    }
    let clicked = (first_ability(&screen).on, orange(&screen));
    screen.save("autocast_on");
    expect(
        [(before.0, before.1 < 8), (clicked.0, clicked.1 > 30)],
        Expected::contract(
            "a right click turns it on, and its frame orange",
            [(false, true), (true, true)],
        ),
    );
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    screen.key("KeyQ", alt, true);
    screen.key("KeyQ", alt, false);
    for _ in 0..40 {
        screen.settle();
    }
    expect(
        (first_ability(&screen).on, orange(&screen) < 8),
        Expected::contract("Alt with the key turns it off again", (false, true)),
    );
}

/// Verified against Dota 7029 (`autocast/drow_on_f0..f5.png`): enabling autocast instantiates the
/// stock `AutoCastingContents` (`scenes/hud/autocasting`) particle scene so bright golden sparks
/// and orange border glow visibly animate around the ability slot border across frames, and hides
/// again when disabled.
#[test]
fn autocast_enabled_renders_spinning_golden_glow_across_frames() {
    use super::hud_heroes::{demo_of, panel, place_of};
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::HUSKAR);
    screen.act(Action::Learn(AbilitySlot::of::<1>()));
    for _ in 0..8 {
        screen.settle();
    }
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };

    // Inspect Ability1 (Burning Spears) before enabling autocast.
    let has_autocasting_panel = |screen: &Screen| {
        let ui = screen.ui();
        let ab = panel(ui, &["Ability1"]);
        ui.resolve(ab, "AutoCasting")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .map(|p| p.geometry.visible)
    };
    let off_visible = has_autocasting_panel(&screen);

    // Enable autocast via Alt+W and let the UI particle scene hydrate and warm up.
    screen.key("KeyW", alt, true);
    screen.key("KeyW", alt, false);
    for _ in 0..24 {
        screen.settle();
    }
    let on_visible = has_autocasting_panel(&screen);
    let slot_rect = place_of(screen.ui(), panel(screen.ui(), &["Ability1", "ButtonWell"]));
    let ring_pixels = |screen: &Screen| -> Vec<[u8; 3]> {
        let [w, h] = [slot_rect[2], slot_rect[3]];
        let all = screen.colours(slot_rect);
        let mut ring = Vec::new();
        for y in 0..h {
            for x in 0..w {
                if x < 10 || x + 10 >= w || y < 10 || y + 10 >= h {
                    ring.push(all[y * w + x]);
                }
            }
        }
        ring
    };
    let golden_count = |pixels: &[[u8; 3]]| {
        pixels
            .iter()
            .filter(|&&[r, g, b]| r > 170 && g > 80 && r > b.saturating_add(45))
            .count()
    };

    let f0 = ring_pixels(&screen);
    screen.save("autocast_glow_f0");
    for _ in 0..15 {
        screen.settle();
    }
    let f15 = ring_pixels(&screen);
    screen.save("autocast_glow_f15");

    let changed = f0
        .iter()
        .zip(&f15)
        .filter(|(a, b)| {
            a[0].abs_diff(b[0]) > 12 || a[1].abs_diff(b[1]) > 12 || a[2].abs_diff(b[2]) > 12
        })
        .count();

    // Disable autocast again and verify the particle scene turns off.
    screen.key("KeyW", alt, true);
    screen.key("KeyW", alt, false);
    for _ in 0..15 {
        screen.settle();
    }
    let off_again_visible = has_autocasting_panel(&screen);

    expect(
        (
            off_visible,
            on_visible,
            golden_count(&f0) > 60,
            golden_count(&f15) > 60,
            changed > 60,
            off_again_visible,
        ),
        Expected::contract(
            "enabled autocast renders stock AutoCasting golden glow that animates between f0 and f15",
            (Some(false), Some(true), true, true, true, Some(false)),
        ),
    );
}

/// An ability with another way to cast is switched to it by the same hand, and has the turquoise
/// frame of build 7029 while it is.
#[test]
fn alt_with_the_key_switches_an_ability_to_its_other_way_to_cast() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_that_knows(HeroId::GRIMSTROKE);
    let seen = |screen: &Screen| {
        let turquoise = framed(screen, |[r, g, b]| *r < 110 && *g > 170 && *b > 170);
        (first_ability(screen).on, turquoise > 100)
    };
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    let mut states = vec![seen(&screen)];
    for picture in ["alt_cast_on", "alt_cast_off"] {
        screen.key("KeyQ", alt, true);
        screen.key("KeyQ", alt, false);
        for _ in 0..40 {
            screen.settle();
        }
        states.push(seen(&screen));
        screen.save(picture);
    }
    expect(
        states,
        Expected::contract(
            "off, on and off again",
            vec![(false, false), (true, true), (false, false)],
        ),
    );
}

/// Presses the key of the first ability and drags from `from` to `to` with the left button held.
fn aim_by_drag(screen: &mut Screen, from: [u32; 2], to: [u32; 2]) {
    screen.hand(Gesture::Move, from);
    screen.settle();
    screen.key("KeyQ", Modifiers::default(), true);
    screen.key("KeyQ", Modifiers::default(), false);
    screen.settle();
    screen.hand(Gesture::Down, from);
    screen.settle();
    screen.hand(Gesture::Move, to);
    screen.settle();
}

fn facing(screen: &Screen) -> u16 {
    let seen = screen.presenter.match_snapshot(now(screen));
    let frame = seen.frame.as_ref().expect("a match is on");
    let hero = frame.hero(SlotId::of::<0>()).expect("the hero");
    hero.observation().facing.brads
}

/// A cast that starts on the ground: the press says where, and the drag which way it goes.
#[test]
fn a_drag_aims_a_cast_from_a_spot_and_the_right_button_or_escape_drops_it() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_that_knows(HeroId::PANGOLIER);
    let own = own_place(&screen);
    let spot = beside(own, 300);
    let up = Vec2 {
        x: spot.x,
        y: dotaoss_proto::Fixed {
            raw: spot.y.raw + (300 << 16),
        },
    };
    let [from, to] = [spot, up].map(|place| pixel(&screen, place, 0));

    for drops in ["the right button", "Escape"] {
        aim_by_drag(&mut screen, from, to);
        if drops == "Escape" {
            screen.key("Escape", Modifiers::default(), true);
            screen.key("Escape", Modifiers::default(), false);
        } else {
            screen.save("vector_spot");
            screen.hand(Gesture::Context(AllyClick::Follow), to);
        }
        screen.settle();
        screen.hand(Gesture::Up, to);
        for _ in 0..30 {
            screen.settle();
        }
        let ability = first_ability(&screen);
        expect(
            (
                drops,
                ability.cooldown_left().is_zero(),
                own_place(&screen) == own,
            ),
            Expected::contract(
                "a dropped drag casts nothing and moves nobody",
                (drops, true, true),
            ),
        );
    }

    aim_by_drag(&mut screen, from, to);
    screen.hand(Gesture::Up, to);
    for _ in 0..90 {
        screen.settle();
    }
    let turned = (i32::from(facing(&screen)) - 0x4000).unsigned_abs();
    expect(
        (
            !first_ability(&screen).cooldown_left().is_zero(),
            turned < 0x600,
        ),
        Expected::contract("it is cast, and goes the way of the drag", (true, true)),
    );
}

/// A cast that starts from a unit takes the one under the press, and refuses bare ground.
#[test]
fn a_drag_aims_a_cast_from_the_unit_under_the_press() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_that_knows(HeroId::MUERTA);
    let own = own_place(&screen);
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::LINA,
        enemy: true,
        at: beside(own, 400),
    }));
    let (_, foe) = find(&screen, |unit| unit.hero == Some(HeroId::LINA)).expect("the enemy");
    let ground = pixel(&screen, beside(own, -300), 0);
    aim_by_drag(&mut screen, ground, [ground[0], ground[1] - 120]);
    screen.hand(Gesture::Up, [ground[0], ground[1] - 120]);
    for _ in 0..60 {
        screen.settle();
    }
    let on_ground = first_ability(&screen).cooldown_left().is_zero();
    let from = pixel(&screen, foe, 60);
    let to = [from[0], from[1] - 160];
    aim_by_drag(&mut screen, from, to);
    screen.save("vector_unit");
    screen.hand(Gesture::Up, to);
    for _ in 0..60 {
        screen.settle();
    }
    let on_unit = !first_ability(&screen).cooldown_left().is_zero();
    expect(
        (on_ground, on_unit),
        Expected::contract("only a unit starts it", (true, true)),
    );
}

/// A drag with a cast, seen from its caster: what shows it and where that lies.
struct Drag {
    hero: HeroId,
    key: &'static str,
    /// Whether it begins at an enemy or an ally that stands there. Others begin on the ground.
    from: Option<bool>,
    /// The stock system, and its control points from the feet of the caster on.
    shown: (&'static str, &'static [(usize, [i32; 2])]),
    /// How wide it is at its two ends.
    radii: [i32; 2],
}

const DRAG_FROM: i32 = 400;
const DRAGS: [Drag; 4] = [
    Drag {
        hero: HeroId::PANGOLIER,
        key: "KeyQ",
        from: None,
        shown: ("range_finder_cone.vpcf", &[(1, [400, 0]), (2, [400, 850])]),
        radii: [155, 155],
    },
    Drag {
        hero: HeroId::MUERTA,
        key: "KeyQ",
        from: Some(true),
        shown: (
            "range_finder_cone_long.vpcf",
            &[(1, [400, 0]), (2, [400, 1500])],
        ),
        radii: [115, 115],
    },
    Drag {
        hero: HeroId::DARK_SEER,
        key: "KeyR",
        from: None,
        shown: (
            "range_finder_cone_dual.vpcf",
            &[(1, [400, 0]), (7, [-250, 0]), (8, [1050, 0])],
        ),
        radii: [125, 125],
    },
    Drag {
        hero: HeroId::MARCI,
        key: "KeyW",
        from: Some(false),
        shown: (
            "range_finder_generic_aoe_nocenter.vpcf",
            &[(0, [0, 0]), (1, [400, 0]), (2, [400, 300])],
        ),
        radii: [300, 0],
    },
];

/// The effect that shows what a drag covers: its system, and the control points of `places` from
/// the feet of the caster on, with its size at the end.
fn preview(screen: &Screen, places: &[(usize, [i32; 2])]) -> Option<(String, Vec<[i32; 2]>)> {
    let own = whole(own_place(screen));
    let client = screen.presenter.client();
    let mut shown = client.live_effects().filter_map(|effect| {
        let name = effect
            .template?
            .strip_prefix("particles/ui_mouseactions/")?;
        name.starts_with("range_finder").then_some((name, effect))
    });
    let (name, effect) = shown.next()?;
    // One drag has one preview.
    if shown.next().is_some() {
        return None;
    }
    let point = |number| {
        let index = gemdota_particles::CpIndex::new(number).expect("a control point");
        let at = effect.points[index].pos;
        [at.x.round() as i32, at.y.round() as i32]
    };
    let from_caster = |&(number, _): &(usize, _)| {
        let [x, y] = point(number);
        [x - own[0], y - own[1]]
    };
    let mut points: Vec<_> = places.iter().map(from_caster).collect();
    points.push(point(3));
    Some((name.to_owned(), points))
}

/// While the hand drags, the ground shows what the cast will cover, with the stock effect and the
/// sizes that the script of each ability gives. It goes with the cast and with Escape.
#[test]
fn a_drag_shows_on_the_ground_what_the_cast_will_cover() {
    let _gpu = super::gpu_permit();
    for drag in &DRAGS {
        let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), SIZE);
        screen.play_demo(drag.hero);
        screen.act(Action::Setup(Cheat::Levels { count: 24 }));
        screen.act(Action::Setup(Cheat::MaxAbilities));
        let spot = beside(own_place(&screen), DRAG_FROM);
        if let Some(enemy) = drag.from {
            let hero = HeroId::LINA;
            screen.act(Action::Setup(Cheat::CreateHero {
                hero,
                enemy,
                at: spot,
            }));
        }
        let lift = drag.from.map_or(0, |_| 60);
        let up = Vec2 {
            x: spot.x,
            y: dotaoss_proto::Fixed {
                raw: spot.y.raw + (300 << 16),
            },
        };
        let (from, to) = (pixel(&screen, spot, lift), pixel(&screen, up, 0));
        let ready = |screen: &Screen| {
            let seen = screen.presenter.match_snapshot(now(screen));
            let frame = seen.frame.as_ref().expect("a match is on");
            let hero = frame.hero(SlotId::of::<0>()).expect("the hero");
            let abilities = &hero.observation().abilities;
            let mut dragged = abilities
                .iter()
                .filter(|it| it.aim == dotaoss_proto::Aim::Vector);
            dragged
                .next()
                .expect("a cast by a drag")
                .cooldown_left()
                .is_zero()
        };
        let press = |screen: &mut Screen| {
            screen.hand(Gesture::Move, from);
            screen.settle();
            screen.key(drag.key, Modifiers::default(), true);
            screen.key(drag.key, Modifiers::default(), false);
            screen.settle();
        };
        let area = [100, 60, 1700, 700];
        press(&mut screen);
        for _ in 0..10 {
            screen.settle();
        }
        let (before, idle) = (screen.colours(area), preview(&screen, &[]).is_none());
        screen.hand(Gesture::Down, from);
        screen.settle();
        screen.hand(Gesture::Move, to);
        for _ in 0..10 {
            screen.settle();
        }
        let (system, points) = preview(&screen, drag.shown.1).expect("a preview");
        let wanted = drag.shown.1.iter().map(|&(_, at)| at).chain([drag.radii]);
        let is_there = points.len() == drag.shown.1.len() + 1
            && points
                .iter()
                .zip(wanted)
                .all(|(&at, wanted)| is_near(at, wanted, 25));
        let green = |[r, g, b]: [u8; 3]| i32::from(g) - (i32::from(r) + i32::from(b)) / 2;
        let after = screen.colours(area);
        let greener = before.iter().zip(&after);
        let greener = greener.filter(|(before, after)| green(**after) - green(**before) > 12);
        let greener = greener.count();
        println!("{system}: at {points:?}, {greener} pixels are greener");
        screen.save(&format!(
            "vector_{}",
            drag.shown.0.trim_end_matches(".vpcf")
        ));
        screen.key("Escape", Modifiers::default(), true);
        screen.key("Escape", Modifiers::default(), false);
        screen.settle();
        let dropped = preview(&screen, &[]).is_none();
        screen.hand(Gesture::Up, to);
        for _ in 0..30 {
            screen.settle();
        }
        let uncast = ready(&screen);
        press(&mut screen);
        screen.hand(Gesture::Down, from);
        screen.settle();
        screen.hand(Gesture::Move, to);
        screen.settle();
        screen.hand(Gesture::Up, to);
        for _ in 0..90 {
            screen.settle();
        }
        expect(
            (
                (idle, system.as_str(), is_there, greener > 1_000),
                (
                    dropped,
                    uncast,
                    !ready(&screen),
                    preview(&screen, &[]).is_none(),
                ),
            ),
            Expected::contract(
                "shown where and as wide as the script says, on the ground, and gone with Escape \
                 and with the cast",
                ((true, drag.shown.0, true, true), (true, true, true, true)),
            ),
        );
    }
}

/// The circle where a leap lands runs on over a slope, a ledge and a river bed alike.
#[test]
fn the_landing_circle_lies_on_the_ground_all_the_way_around() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_that_knows(HeroId::MARCI);
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::LINA,
        enemy: false,
        at: beside(own_place(&screen), DRAG_FROM),
    }));
    let is_lina = |unit: &dotaoss_proto::UnitView| unit.hero == Some(HeroId::LINA);
    let (_, spot) = find(&screen, is_lina).expect("an ally");
    let off = |by: [f64; 2]| {
        let [x, y] = by.map(|by| (by * 65536.0) as i32);
        let [x, y] = [spot.x.raw + x, spot.y.raw + y];
        Vec2 {
            x: dotaoss_proto::Fixed { raw: x },
            y: dotaoss_proto::Fixed { raw: y },
        }
    };
    let (from, to) = (
        pixel(&screen, spot, 60),
        pixel(&screen, off([0.0, 300.0]), 0),
    );
    screen.hand(Gesture::Move, from);
    screen.settle();
    screen.key("KeyW", Modifiers::default(), true);
    screen.key("KeyW", Modifiers::default(), false);
    wait(&mut screen, 10);
    let [width, height] = SIZE.map(|side| side as usize);
    let before = screen.colours([0, 0, width, height]);
    screen.hand(Gesture::Down, from);
    screen.settle();
    screen.hand(Gesture::Move, to);
    wait(&mut screen, 10);
    screen.save("vector_landing_uneven");
    let after = screen.colours([0, 0, width, height]);
    let (_, sizes) = preview(&screen, &[]).expect("a preview");
    let radius = f64::from(sizes[0][0]);
    let green = |[r, g, b]: [u8; 3]| i32::from(g) - (i32::from(r) + i32::from(b)) / 2;
    // The ring may be a few pixels off, and a tree or a unit stands before it here and there.
    let is_lit = |step: &u32| {
        let angle = f64::from(*step).to_radians();
        let at = off([radius * angle.cos(), 300.0 + radius * angle.sin()]);
        let [x, y] = pixel(&screen, at, 0).map(|side| side as usize);
        let lit = |index: usize| green(after[index]) - green(before[index]) > 12;
        (y - 9..=y + 9).any(|y| (x - 9..=x + 9).any(|x| lit(y * width + x)))
    };
    let lit = (0..360).filter(is_lit).count();
    println!("{lit} of 360 degrees are lit");
    expect(
        lit > 300,
        Expected::contract("there is hardly a gap in it", true),
    );
}

/// With quick casts the key that is held aims the drag, and the cast goes off as it comes up.
#[test]
fn a_quick_cast_aims_its_drag_while_the_key_is_held() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_that_knows(HeroId::PANGOLIER);
    let quick = "DefaultAbilityQuickcastCheckBox";
    screen.presenter.client_mut().set_setting(quick, true);
    let own = own_place(&screen);
    let from = pixel(&screen, beside(own, 300), 0);
    let to = [from[0], from[1] - 160];
    screen.hand(Gesture::Move, from);
    screen.settle();
    screen.key("KeyQ", Modifiers::default(), true);
    screen.settle();
    screen.hand(Gesture::Move, to);
    screen.settle();
    let (shown, held) = (
        preview(&screen, &[]).is_some(),
        first_ability(&screen).cooldown_left().is_zero(),
    );
    screen.key("KeyQ", Modifiers::default(), false);
    for _ in 0..90 {
        screen.settle();
    }
    let turned = (i32::from(facing(&screen)) - 0x4000).unsigned_abs();
    expect(
        (
            shown,
            held,
            !first_ability(&screen).cooldown_left().is_zero(),
            turned < 0x600,
        ),
        Expected::contract(
            "the way shows while the key is down, and the cast goes that way when it is up",
            (true, true, true, true),
        ),
    );
}

fn wait(screen: &mut Screen, frames: usize) {
    for _ in 0..frames {
        screen.settle();
    }
}

fn casts_quickly(screen: &mut Screen) {
    let quick = "DefaultAbilityQuickcastCheckBox";
    screen.presenter.client_mut().set_setting(quick, true);
}

/// A click without a drag leaves the way of the cast open. It then goes on from where the hero
/// stands over the spot, and the preview says so before.
#[test]
fn a_click_without_a_drag_casts_on_away_from_the_hero_as_its_preview_shows() {
    let _gpu = super::gpu_permit();
    let mut seen = Vec::new();
    for (across, is_quick) in [(-300, false), (300, false), (-300, true)] {
        let mut screen = demo_that_knows(HeroId::PANGOLIER);
        let at = pixel(&screen, beside(own_place(&screen), across), 0);
        if is_quick {
            casts_quickly(&mut screen);
            screen.hand(Gesture::Move, at);
            screen.settle();
            screen.key("KeyQ", Modifiers::default(), true);
            screen.settle();
        } else {
            aim_by_drag(&mut screen, at, at);
        }
        let shown = preview(&screen, &[(1, [0; 2]), (2, [0; 2])])
            .expect("a preview")
            .1;
        let goes_on = (shown[1][0] - shown[0][0]).signum() == across.signum();
        if is_quick {
            screen.key("KeyQ", Modifiers::default(), false);
        } else {
            screen.hand(Gesture::Up, at);
        }
        wait(&mut screen, 25);
        let away = if across < 0 { 0x8000 } else { 0 };
        let turned = facing(&screen).wrapping_sub(away) as i16;
        let is_cast = !first_ability(&screen).cooldown_left().is_zero();
        seen.push((across, goes_on, turned.unsigned_abs() < 0x600, is_cast));
    }
    expect(
        seen,
        Expected::contract(
            "the preview and the hero go on to the side of the click",
            [-300, 300, -300]
                .map(|across| (across, true, true, true))
                .to_vec(),
        ),
    );
}

/// The key of a quick cast that is still down when another order is called up means nothing any
/// more: as it comes up nobody moves, and the new order still waits for its click.
#[test]
fn a_quick_key_that_comes_up_after_another_order_was_called_gives_none() {
    let _gpu = super::gpu_permit();
    for next in ["KeyA", "KeyM"] {
        let mut screen = demo_that_knows(HeroId::PANGOLIER);
        casts_quickly(&mut screen);
        let own = own_place(&screen);
        let there = pixel(&screen, beside(own, 500), 0);
        screen.hand(Gesture::Move, there);
        screen.settle();
        screen.key("KeyQ", Modifiers::default(), true);
        screen.settle();
        screen.key(next, Modifiers::default(), true);
        screen.key(next, Modifiers::default(), false);
        screen.settle();
        screen.key("KeyQ", Modifiers::default(), false);
        wait(&mut screen, 60);
        let stayed = own_place(&screen) == own;
        let is_cast = !first_ability(&screen).cooldown_left().is_zero();
        for gesture in [Gesture::Down, Gesture::Up] {
            screen.hand(gesture, there);
            screen.settle();
        }
        wait(&mut screen, 60);
        let went = own_place(&screen) != own;
        expect(
            (next, stayed, is_cast, went),
            Expected::contract("nobody moves before the click", (next, true, false, true)),
        );
    }
}

/// Fast hands press the button on an enemy, then a key, and let go: that casts at the enemy, and
/// does not look at it.
#[test]
fn a_cast_called_up_between_press_and_release_on_an_enemy_goes_off() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    screen.act(Action::Learn(AbilitySlot::of::<1>()));
    let me = selected(&screen);
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::LINA,
        enemy: true,
        at: beside(own_place(&screen), 350),
    }));
    let (_, foe) = find(&screen, |unit| unit.hero == Some(HeroId::LINA)).expect("the enemy");
    let at = pixel(&screen, foe, 60);
    screen.hand(Gesture::Move, at);
    screen.settle();
    screen.hand(Gesture::Down, at);
    screen.key("KeyW", Modifiers::default(), true);
    screen.key("KeyW", Modifiers::default(), false);
    screen.hand(Gesture::Up, at);
    wait(&mut screen, 60);
    let is_cast = {
        let seen = screen.presenter.match_snapshot(now(&screen));
        let frame = seen.frame.as_ref().expect("a match is on");
        let hero = frame
            .hero(SlotId::of::<0>())
            .expect("the hero")
            .observation();
        !hero.abilities[1].cooldown_left().is_zero()
    };
    expect(
        (is_cast, selected(&screen)),
        Expected::contract("it is cast, and the hero is still selected", (true, me)),
    );
}

/// What a panel of the HUD says, if it shows.
fn says(screen: &Screen, path: &[&str]) -> Option<String> {
    let ui = screen.ui();
    let id = path
        .iter()
        .try_fold(ui.root(), |parent, name| ui.resolve(parent, name))
        .unwrap_or_else(|error| panic!("{path:?}: {error}"));
    let panel = ui.panel(id).expect("a panel");
    let shown = panel.geometry.visible
        && !panel
            .geometry
            .bounds()
            .size
            .contains(&gemdota_ui::LayoutUnit::ZERO);
    panel.text.clone().filter(|text| shown && !text.is_empty())
}

/// Bonuses stand beside what a hero is worth by itself, in the green of the game.
#[test]
fn an_item_adds_green_damage_and_armour_beside_the_white() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let bonuses = |screen: &Screen| {
        ["DamageLabelModifier", "ArmorModifierLabel"].map(|label| says(screen, &["stats", label]))
    };
    let bare = bonuses(&screen);
    let white = says(&screen, &["stats", "DamageLabel"]);
    for item in [ItemId::BLADES_OF_ATTACK, ItemId::CHAINMAIL] {
        screen.act(Action::Setup(Cheat::Item { item }));
    }
    for _ in 0..20 {
        screen.settle();
    }
    screen.save("stats_with_items");
    expect(
        (
            bare,
            bonuses(&screen),
            says(&screen, &["stats", "DamageLabel"]) == white,
        ),
        Expected::contract(
            "both add to the green and leave the white as it is",
            (
                [None, None],
                [Some("+9".to_owned()), Some("+4".to_owned())],
                true,
            ),
        ),
    );
}

/// The pixels of a label of about this colour. Thin strokes are a little darker.
fn inked(screen: &Screen, path: &[&str], colour: [u8; 3]) -> usize {
    let ui = screen.ui();
    let label = path
        .iter()
        .try_fold(ui.root(), |parent, name| ui.resolve(parent, name));
    let bounds = ui
        .panel(label.expect("a label"))
        .expect("a panel")
        .geometry
        .bounds();
    let part = ui
        .viewport()
        .physical(bounds)
        .map(|edge| edge.raw() as usize / 64);
    let is_it = |found: &[u8; 3]| (0..3).all(|part| found[part].abs_diff(colour[part]) < 40);
    screen
        .colours(part)
        .iter()
        .filter(|found| is_it(found))
        .count()
}

/// A Mask of Madness adds to the damage and, while it works, takes seven of the armour: the one is
/// written in green and the other in red, in the colours of build 7029.
#[test]
fn what_a_hero_gains_is_green_and_what_it_loses_is_red() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let item = dotaoss_core::item_by_key("item_mask_of_madness").expect("the mask");
    screen.act(Action::Setup(Cheat::Item { item }));
    let (damage, armour) = (
        ["stats", "DamageLabelModifier"],
        ["stats", "ArmorModifierLabel"],
    );
    let before = says(&screen, &armour);
    screen.act(Action::Use(
        dotaoss_proto::ItemSlot::of::<0>(),
        dotaoss_proto::Target::None,
    ));
    for _ in 0..20 {
        screen.settle();
    }
    screen.save("stats_with_a_loss");
    let green = inked(&screen, &damage, [70, 221, 60]);
    let red = inked(&screen, &armour, [249, 51, 0]);
    println!("{green} green and {red} red pixels");
    expect(
        (
            before,
            says(&screen, &damage),
            says(&screen, &armour),
            green > 12,
            red > 3,
        ),
        Expected::contract(
            "fifteen more and seven less",
            (
                None,
                Some("+15".to_owned()),
                Some("-7".to_owned()),
                true,
                true,
            ),
        ),
    );
}

/// A tower is of the level of its tier.
#[test]
fn a_tower_of_the_first_tier_is_of_level_one() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let is_first = |unit: &dotaoss_proto::UnitView| {
        let key = unit.template.and_then(|template| template.key());
        key.is_some_and(|key| key.contains("tower1"))
    };
    let (id, place) = find(&screen, is_first).expect("a tower of the first tier");
    let moment = now(&screen);
    screen.presenter.focus_point(moment, place);
    screen.settle();
    let at = pixel(&screen, place, 120);
    drag(&mut screen, at, at);
    for _ in 0..10 {
        screen.settle();
    }
    screen.save("tower_level");
    expect(
        (selected(&screen), says(&screen, &["xp", "LevelLabel"])),
        Expected::contract("its level is one", (vec![id], Some("1".to_owned()))),
    );
}

/// Fog lies over the minimap cell by cell, as fine as sight itself: along a row it changes many
/// times and in steps of a pixel or two, not of sixteenths of the map.
#[test]
fn fog_on_the_minimap_is_as_fine_as_sight() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let ui = screen.ui();
    let id = ui.resolve(ui.root(), "minimap").expect("the minimap");
    let panel = ui.panel(id).expect("the minimap");
    let map = panel.map.as_ref().expect("a map").clone();
    let fog = map.fog.as_ref().expect("fog, as not all is seen");
    let cols = usize::from(fog.size()[0]);
    let narrow = fog
        .alpha()
        .chunks_exact(cols)
        .flat_map(|row| row.split(|&alpha| alpha == 0))
        .filter(|run| !run.is_empty() && run.len() < 16)
        .count();
    let dark = fog.alpha().iter().filter(|&&alpha| alpha > 0).count();
    expect(
        (
            fog.size(),
            narrow > 20,
            dark > 0 && dark < fog.alpha().len(),
        ),
        Expected::contract(
            "the grid of sight, with fine edges",
            ([256, 256], true, true),
        ),
    );
    let bounds = ui.viewport().physical(panel.geometry.bounds());
    let [x, y, ..] = bounds.map(|edge| edge.raw().max(0) as usize / 64);
    let side = 200;
    let foggy = screen.brightness([x, y, side, side]);
    screen.save("minimap_fog");
    let seen = |screen: &Screen| {
        let ui = screen.ui();
        let map = ui
            .panel(id)
            .expect("the minimap")
            .map
            .clone()
            .expect("a map");
        let fog = map.fog.as_ref().expect("fog");
        fog.alpha().iter().filter(|&&alpha| alpha == 0).count()
    };
    let by_day = seen(&screen);
    screen.act(Action::Setup(Cheat::TimeOfDay { night: true }));
    for _ in 0..60 {
        screen.settle();
    }
    let (by_night, dark) = (seen(&screen), screen.brightness([x, y, side, side]));
    screen.save("minimap_night");
    let same = foggy
        .iter()
        .zip(&dark)
        .filter(|(day, night)| (*day - *night).abs() < 3.0);
    let same = same.count() as f32 / dark.len() as f32;
    println!("{by_day} cells are seen by day and {by_night} by night, {same} looks the same");
    expect(
        (by_night * 5 < by_day * 4, by_night > 0, same > 0.7),
        Expected::contract(
            "less is seen by night, and what is seen or not looks as by day",
            (true, true, true),
        ),
    );
    screen.act(Action::Setup(Cheat::AllVision { on: true }));
    for _ in 0..30 {
        screen.settle();
    }
    let clear = screen.brightness([x, y, side, side]);
    screen.save("minimap_all_seen");
    // Stored numbers halve where 0.24 of the light is left.
    let halved = clear
        .iter()
        .zip(&foggy)
        .filter(|&(&clear, &foggy)| clear > 150.0 && (0.4..0.65).contains(&(foggy / clear)));
    let halved = halved.count();
    eprintln!("{halved} bright pixels are halved by fog");
    expect(
        halved > 1500,
        Expected::contract("fog leaves half of a bright place", true),
    );
}

/// Fog on the minimap transitions smoothly across vision boundaries via a single GPU-filtered
/// overlay texture, without harsh binary staircase edges or per-cell solid quad explosions.
#[test]
fn minimap_fog_has_smooth_graduated_edges_without_blocky_staircases() {
    use gemdota_ui::ImageSource;
    use gemdota_ui::draw::Source;
    use std::collections::BTreeSet;

    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let ui = screen.ui();
    let id = ui.resolve(ui.root(), "minimap").expect("the minimap");
    let panel = ui.panel(id).expect("the minimap");
    let map = panel.map.as_ref().expect("a map").clone();
    let fog = map.fog.as_ref().expect("fog, as not all is seen");

    // 1. The minimap FoW mask itself must have smooth graduated intermediate opacity levels.
    let darkest = fog.alpha().iter().copied().max().unwrap_or(0);
    let mid_cells: Vec<u8> = fog
        .alpha()
        .iter()
        .copied()
        .filter(|&a| a > 0 && a < darkest)
        .collect();
    let distinct_mid: BTreeSet<u8> = mid_cells.iter().copied().collect();

    // 2. The UI DrawList for `#minimap` must attach `MINIMAP_FOG_LIVE` directly as the map quad's
    //    RGBA-modulating `opacity_mask`, with zero per-cell solid fog quads and zero separate fog quads.
    let draw_list = ui.draw_list();
    let solid_fog_quads = draw_list
        .quads()
        .iter()
        .filter(|q| q.panel == id && matches!(q.source, Source::Solid) && q.tint[0..3] == [0, 0, 0])
        .count();
    let separate_fog_quads = draw_list
        .quads()
        .iter()
        .filter(|q| {
            q.panel == id
                && matches!(
                    &q.source,
                    Source::Image(ImageSource::Live(name))
                        if name.as_ref() == gemdota_ui::hud::MINIMAP_FOG_LIVE
                )
        })
        .count();
    let masked_map_quads = draw_list
        .quads()
        .iter()
        .filter(|q| {
            q.panel == id
                && q.opacity_mask.as_ref().is_some_and(|mask| {
                    mask.modulate_rgba
                        && matches!(
                            &mask.source,
                            ImageSource::Live(name)
                                if name.as_ref() == gemdota_ui::hud::MINIMAP_FOG_LIVE
                        )
                })
        })
        .count();

    // 3. Compare rendered GPU pixels with FoW vs AllVision: bright terrain pixels along the vision
    //    boundary must show a smooth graduated transition band (ratios between 0.62 and 0.90), not
    //    purely binary lit (~1.0) vs fogged (~0.50).
    let bounds = ui.viewport().physical(panel.geometry.bounds());
    let [x, y, ..] = bounds.map(|edge| edge.raw().max(0) as usize / 64);
    let side = 220;
    let foggy = screen.brightness([x, y, side, side]);
    screen.save("minimap_smooth_fow");

    screen.act(Action::Setup(Cheat::AllVision { on: true }));
    for _ in 0..30 {
        screen.settle();
    }
    let clear = screen.brightness([x, y, side, side]);

    let mut fogged_px = 0usize;
    let mut hard_cliffs = 0usize;
    let mut grad_edges = 0usize;
    for row in 0..side {
        for col in 0..(side - 1) {
            let i0 = row * side + col;
            let i1 = i0 + 1;
            let (c0, c1) = (clear[i0], clear[i1]);
            let (f0, f1) = (foggy[i0], foggy[i1]);
            if c0 > 80.0 {
                let r0 = f0 / c0;
                if (0.40..=0.58).contains(&r0) {
                    fogged_px += 1;
                }
                if c1 > 80.0 {
                    let r1 = f1 / c1;
                    let (lo, hi) = if r0 < r1 { (r0, r1) } else { (r1, r0) };
                    if lo < 0.58 && hi > 0.92 {
                        hard_cliffs += 1;
                    } else if (hi - lo) > 0.04 && (0.58..=0.92).contains(&((lo + hi) * 0.5)) {
                        grad_edges += 1;
                    }
                }
            }
        }
    }
    println!(
        "minimap_smooth: darkest={darkest} mid_cells={} distinct_mid={} solid_quads={solid_fog_quads} separate_fog_quads={separate_fog_quads} masked_map_quads={masked_map_quads} fogged_px={fogged_px} grad_edges={grad_edges} hard_cliffs={hard_cliffs}",
        mid_cells.len(),
        distinct_mid.len(),
    );
    expect(
        (
            mid_cells.len() > 200,
            distinct_mid.len() >= 16,
            solid_fog_quads == 0,
            separate_fog_quads == 0,
            masked_map_quads == 1,
            fogged_px > 1000,
            grad_edges > hard_cliffs * 4 && grad_edges > 100,
        ),
        Expected::contract(
            "smooth graduated minimap FoW mask on the single map quad without staircase blocks",
            (true, true, true, true, true, true, true),
        ),
    );
}

/// In Hero Demo (default Simple mode), fogged empty ground around the island lets ~16% of
/// `#minimap_block`'s panel texture show through, rendering dark slate matching build 7029
/// (around `[15.6, 17.9, 19.2]` in the upper half and `[11.5, 13.0, 14.0]` across the full
/// interior gradient) rather than solid black `[0, 0, 0]`.
#[test]
fn hero_demo_fogged_empty_minimap_ground_shows_dark_slate_panel() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let ui = screen.ui();
    let block_id = ui
        .resolve(ui.root(), "minimap_block")
        .expect("minimap_block");
    let map_id = ui.resolve(ui.root(), "minimap").expect("the minimap");
    let block_bounds = ui
        .viewport()
        .physical(ui.panel(block_id).unwrap().geometry.bounds());
    let map_box = ui
        .viewport()
        .physical(ui.panel(map_id).unwrap().geometry.content_box);
    let fog = ui
        .panel(map_id)
        .unwrap()
        .map
        .as_ref()
        .expect("a map")
        .fog
        .clone()
        .expect("fog, as not all is seen");
    let px = |p: gemdota_ui::PhysicalPx| (p.raw() + 32).div_euclid(64);
    let x0 = px(block_bounds[0]).clamp(0, SIZE[0] as i32) as usize;
    let y0 = px(block_bounds[1]).clamp(0, SIZE[1] as i32) as usize;
    let w = (px(block_bounds[2]).max(0) as usize).min(SIZE[0] as usize - x0);
    let h = (px(block_bounds[3]).max(0) as usize).min(SIZE[1] as usize - y0);
    let map_x0 = px(map_box[0]) as f32;
    let map_y0 = px(map_box[1]) as f32;
    let map_w = px(map_box[2]).max(1) as f32;
    let map_h = px(map_box[3]).max(1) as f32;
    let cols = usize::from(fog.size()[0]);
    let rows = usize::from(fog.size()[1]);
    let darkest = fog.alpha().iter().copied().max().unwrap_or(0);

    let fow_px = screen.colours([x0, y0, w, h]);
    screen.save("demo_minimap_fow_slate");
    screen.act(Action::Setup(Cheat::AllVision { on: true }));
    for _ in 0..30 {
        screen.settle();
    }
    let allv_px = screen.colours([x0, y0, w, h]);

    // Sample interior empty-void pixels whose 3x3 neighborhood is pure black under All-Vision
    // (excluding 1px black marker outlines) and fully fogged under FoW, staying clear of
    // `#minimap_block`'s outer stone frame (`12px` inset).
    let is_void_interior = |lx: usize, ly: usize| -> bool {
        for dy in -1isize..=1 {
            for dx in -1isize..=1 {
                let nx = (lx as isize + dx) as usize;
                let ny = (ly as isize + dy) as usize;
                if allv_px[ny * w + nx] != [0, 0, 0] {
                    return false;
                }
            }
        }
        true
    };
    let mut full_sum = [0u64; 3];
    let mut full_count = 0usize;
    let mut upper_sum = [0u64; 3];
    let mut upper_count = 0usize;
    let mut upper_black = 0usize;
    for ly in 12..h.saturating_sub(12) {
        for lx in 12..w.saturating_sub(12) {
            if !is_void_interior(lx, ly) {
                continue;
            }
            let idx = ly * w + lx;
            let u = (((x0 + lx) as f32 + 0.5 - map_x0) / map_w).clamp(0.0, 0.9999);
            let v = (((y0 + ly) as f32 + 0.5 - map_y0) / map_h).clamp(0.0, 0.9999);
            let cx = (u * cols as f32) as usize;
            let cy = (v * rows as f32) as usize;
            if fog.alpha()[cy * cols + cx] != darkest {
                continue;
            }
            let rgb = fow_px[idx];
            for ch in 0..3 {
                full_sum[ch] += u64::from(rgb[ch]);
            }
            full_count += 1;
            if ly < h / 2 {
                if rgb == [0, 0, 0] {
                    upper_black += 1;
                }
                for ch in 0..3 {
                    upper_sum[ch] += u64::from(rgb[ch]);
                }
                upper_count += 1;
            }
        }
    }
    let full_mean = full_sum.map(|s| s as f32 / full_count.max(1) as f32);
    let upper_mean = upper_sum.map(|s| s as f32 / upper_count.max(1) as f32);
    println!(
        "demo_empty_ground ({w}x{h}): full(n={full_count}) mean={full_mean:.2?} | upper(n={upper_count}, black={upper_black}) mean={upper_mean:.2?}"
    );
    let full_is_slate = (9.5..=15.0).contains(&full_mean[0])
        && (11.0..=17.0).contains(&full_mean[1])
        && (12.0..=18.0).contains(&full_mean[2])
        && full_mean[2] > full_mean[0];
    let upper_is_slate = (14.0..=21.0).contains(&upper_mean[0])
        && (16.0..=24.0).contains(&upper_mean[1])
        && (17.5..=25.5).contains(&upper_mean[2])
        && upper_mean[2] > upper_mean[0];
    expect(
        (
            full_count > 10_000,
            full_is_slate,
            upper_count > 4_000,
            upper_black == 0,
            upper_is_slate,
        ),
        Expected::contract(
            "Hero Demo fogged empty ground shows dark slate panel matching build 7029, not black",
            (true, true, true, true, true),
        ),
    );
}

/// The middle of the pixels of the minimap that `is_it` picks, within `reach` of `around`.
fn middle_of_pixels(
    screen: &Screen,
    around: Option<([f32; 2], f32)>,
    is_it: impl Fn([u8; 3]) -> bool,
) -> Option<[f32; 2]> {
    let ui = screen.ui();
    let map = ui
        .panel(ui.resolve(ui.root(), "minimap").expect("the minimap"))
        .expect("a panel");
    let bounds = ui.viewport().physical(map.geometry.bounds());
    let [x, y, width, height] = bounds.map(|side| side.raw().max(0) as usize / 64);
    let height = height.min(SIZE[1] as usize - y);
    let colours = screen.colours([x, y, width, height]);
    let place = |at: usize| [(at % width) as f32, (at / width) as f32];
    let is_close = |[x, y]: [f32; 2]| {
        around.is_none_or(|([to_x, to_y], reach)| (x - to_x).hypot(y - to_y) <= reach)
    };
    let picked = colours
        .iter()
        .enumerate()
        .filter(|(_, colour)| is_it(**colour));
    let picked: Vec<_> = picked
        .map(|(at, _)| place(at))
        .filter(|&at| is_close(at))
        .collect();
    let count = picked.len() as f32;
    let sum = |axis: usize| picked.iter().map(|at| at[axis]).sum::<f32>();
    (count > 20.0).then(|| [sum(0) / count, sum(1) / count])
}

/// The player's own hero is a disc in its colour on the minimap, in a white ring that points where
/// the hero faces. With Alt its face is there instead.
#[test]
fn an_arrow_on_the_minimap_points_where_the_hero_faces() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    // The first player's own blue: the frame of the camera and the water are greener.
    let is_blue = |[red, green, blue]: [u8; 3]| {
        (30..60).contains(&red) && (78..112).contains(&green) && blue > 180
    };
    let is_white = |colour: [u8; 3]| colour.iter().all(|part| *part > 190);
    let off = |screen: &Screen| {
        let disc = middle_of_pixels(screen, None, is_blue).expect("a blue disc");
        let ring = middle_of_pixels(screen, Some((disc, 16.0)), is_white).expect("a ring");
        // Up is less on the screen and more in the world.
        let points = (disc[1] - ring[1]).atan2(ring[0] - disc[0]);
        let faces = f32::from(facing(screen)) / 65_536.0 * std::f32::consts::TAU;
        let turn = (points - faces).rem_euclid(std::f32::consts::TAU);
        turn.min(std::f32::consts::TAU - turn).to_degrees()
    };
    let first = (off(&screen), facing(&screen));
    screen.save("minimap_arrow");
    let up = Vec2 {
        x: own_place(&screen).x,
        y: dotaoss_proto::Fixed {
            raw: own_place(&screen).y.raw - (200 << 16),
        },
    };
    let ground = pixel(&screen, up, 0);
    screen.hand(Gesture::Move, ground);
    screen.hand(Gesture::Context(AllyClick::Follow), ground);
    for _ in 0..40 {
        screen.settle();
    }
    let second = (off(&screen), facing(&screen));
    println!("off by {first:?} and then {second:?}");
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    screen.key("AltLeft", alt, true);
    for _ in 0..4 {
        screen.settle();
    }
    screen.save("minimap_face");
    let blue_with_alt = middle_of_pixels(&screen, None, is_blue).is_some();
    expect(
        (
            first.0 < 25.0,
            second.0 < 25.0,
            first.1 != second.1,
            blue_with_alt,
        ),
        Expected::contract(
            "it points the same way as the hero, also after a turn, and gives way to the face",
            (true, true, true, false),
        ),
    );
}

/// Where the camera looks, in whole world units.
fn looks_at(screen: &Screen) -> [i32; 2] {
    let client = screen.presenter.client();
    let hero = Some(own_place(screen));
    let point = (client.camera()).focus_point(now(screen), client.terrain(), hero);
    [point.raw()[0], point.raw()[1]].map(|raw| (raw >> 16) as i32)
}

fn whole(place: Vec2) -> [i32; 2] {
    [place.x.to_int(), place.y.to_int()]
}

fn is_near(left: [i32; 2], right: [i32; 2], reach: i32) -> bool {
    (0..2).all(|axis| (left[axis] - right[axis]).abs() <= reach)
}

/// The camera goes where the minimap is pressed and on with the hand. A hand that leaves the map
/// keeps the camera at the nearest edge of it.
#[test]
fn a_drag_over_the_minimap_takes_the_camera_along_and_holds_it_at_the_edge() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let [x, y] = screen.middle_of(&["minimap"]);
    screen.hand(Gesture::Move, [x, y]);
    screen.settle();
    screen.hand(Gesture::Down, [x, y]);
    screen.settle();
    let mut seen = vec![looks_at(&screen)];
    for step in 1..=4 {
        screen.hand(Gesture::Move, [x + 10 * step, y - 8 * step]);
        screen.settle();
        seen.push(looks_at(&screen));
    }
    let strides = seen
        .windows(2)
        .map(|pair| [0, 1].map(|axis| pair[1][axis] - pair[0][axis]));
    let strides: Vec<[i32; 2]> = strides.collect();
    let first = strides[0];
    let even = strides.iter().all(|&stride| is_near(stride, first, 40));
    expect(
        (first[0] > 100, first[1] > 100, even),
        Expected::contract(
            "each step of the hand is one of the camera",
            (true, true, true),
        ),
    );
    screen.hand(Gesture::Move, [x + 40, 300]);
    screen.settle();
    let above = looks_at(&screen);
    screen.hand(Gesture::Move, [x + 40, 200]);
    screen.settle();
    let higher = looks_at(&screen);
    screen.hand(Gesture::Up, [x + 40, 200]);
    screen.settle();
    screen.hand(Gesture::Move, [x - 40, y]);
    screen.settle();
    let after = looks_at(&screen);
    let along = (above[0] - seen[4][0]).abs() < 40;
    expect(
        (
            along,
            above[1] > seen[4][1],
            higher == above,
            after == above,
        ),
        Expected::contract(
            "over the map it stays at the upper edge, and where it is once let go",
            (true, true, true, true),
        ),
    );
}

/// A press on the portrait goes to the unit. The camera stays over the unit until it is let go.
#[test]
fn the_portrait_goes_to_the_unit_and_keeps_over_it_while_it_is_held() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let own = own_place(&screen);
    let moment = now(&screen);
    screen.presenter.focus_point(moment, beside(own, 2500));
    screen.settle();
    let away = looks_at(&screen);
    let portrait = screen.middle_of(&["PortraitGroup"]);
    screen.hand(Gesture::Move, portrait);
    screen.settle();
    screen.hand(Gesture::Down, portrait);
    screen.settle();
    let pressed = looks_at(&screen);
    screen.act(Action::Setup(Cheat::Teleport {
        at: beside(own, 900),
    }));
    let (followed, went) = (looks_at(&screen), own_place(&screen));
    screen.hand(Gesture::Up, portrait);
    screen.settle();
    screen.act(Action::Setup(Cheat::Teleport { at: own }));
    let let_go = looks_at(&screen);
    expect(
        (
            is_near(away, whole(own), 1000),
            is_near(pressed, whole(own), 8),
            is_near(followed, whole(went), 8) && !is_near(whole(went), whole(own), 500),
            is_near(let_go, whole(went), 8),
        ),
        Expected::contract(
            "away, then over the hero, after it while held, and still once let go",
            (false, true, true, true),
        ),
    );
}

/// The way of the camera from the hero, in whole world units.
fn off_the_hero(screen: &Screen) -> [i32; 2] {
    let (at, own) = (looks_at(screen), whole(own_place(screen)));
    [at[0] - own[0], at[1] - own[1]]
}

/// Presses the middle of a panel and keeps it down.
fn hold(screen: &mut Screen, path: &[&str]) -> [u32; 2] {
    let at = screen.middle_of(path);
    screen.hand(Gesture::Move, at);
    screen.settle();
    screen.hand(Gesture::Down, at);
    screen.settle();
    at
}

/// A camera that was moved by hand while the portrait is held stays where it was moved to.
#[test]
fn letting_go_of_the_portrait_leaves_a_camera_that_was_moved_meanwhile() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let portrait = hold(&mut screen, &["PortraitGroup"]);
    screen.key("ArrowRight", Modifiers::default(), true);
    wait(&mut screen, 30);
    screen.key("ArrowRight", Modifiers::default(), false);
    screen.settle();
    let panned = off_the_hero(&screen);
    screen.hand(Gesture::Up, portrait);
    screen.settle();
    expect(
        (panned[0] > 500, off_the_hero(&screen) == panned),
        Expected::contract("it went, and it stays", (true, true)),
    );
}

/// What opens over a match while the button is down: the settings by Escape, or the dashboard.
fn open_over_match(screen: &mut Screen, what: &str) {
    if what == "the settings" {
        screen.key("Escape", Modifiers::default(), true);
        screen.key("Escape", Modifiers::default(), false);
    } else {
        let moment = now(screen);
        let client = screen.presenter.client_mut();
        client.open_dashboard_over_match(moment);
    }
    wait(screen, 10);
}

fn is_open(screen: &Screen, what: &str) -> bool {
    let client = screen.presenter.client();
    if what == "the settings" {
        client.settings_open()
    } else {
        client.is_dashboard_over_match()
    }
}

/// The settings and the dashboard take the pointer away from the match. What was held there is let
/// go, although the button comes up over them.
#[test]
fn what_opens_over_the_match_lets_go_of_the_portrait_and_of_a_carried_item() {
    let _gpu = super::gpu_permit();
    for what in ["the settings", "the dashboard"] {
        let mut screen = demo_of_axe();
        hold(&mut screen, &["PortraitGroup"]);
        open_over_match(&mut screen, what);
        let opened = is_open(&screen, what);
        let follows = screen.presenter.client().camera().following();
        expect(
            (what, opened, follows),
            Expected::contract("the camera is free again", (what, true, false)),
        );

        let mut screen = demo_of_axe();
        let item = ItemId::BLADES_OF_ATTACK;
        screen.act(Action::Setup(Cheat::Item { item }));
        hold(&mut screen, &["inventory_slot_0"]);
        let over = [960, 400];
        screen.hand(Gesture::Move, over);
        screen.settle();
        let hung = is_shown(&screen, &["CarriedItem"]);
        open_over_match(&mut screen, what);
        let opened = is_open(&screen, what);
        screen.hand(Gesture::Up, over);
        screen.key("Escape", Modifiers::default(), true);
        screen.key("Escape", Modifiers::default(), false);
        wait(&mut screen, 10);
        let closed = !is_open(&screen, what);
        let kept = bag(&screen)[0].is_some_and(|(id, _)| id == item);
        expect(
            (
                what,
                hung,
                (opened, closed),
                is_shown(&screen, &["CarriedItem"]),
                kept,
            ),
            Expected::contract(
                "it hangs at the pointer no more, and is still in the bag",
                (what, true, (true, true), false, true),
            ),
        );
    }
}

/// The bars over units on the screen: which kind each is, its name, and how big it is in pixels.
fn bars(screen: &Screen) -> Vec<(&'static str, Option<String>, [i32; 2])> {
    let overlay = screen.presenter.client().world_overlay();
    let bars = overlay.bars().expect("the bars are up");
    let shown = bars.shown_plates().map(|plate| {
        let size = plate.frame.geometry.rect.size.map(|side| side.raw() / 64);
        (plate.kind.class(), plate.name.map(str::to_owned), size)
    });
    shown.collect()
}

/// A unit the game treats as a hero has the bar of one: the bear with its face and its level and
/// without a name. A tower has a notched bar of its own size.
#[test]
fn a_spirit_bear_has_the_bar_of_a_hero_and_a_tower_a_notched_one() {
    let _gpu = super::gpu_permit();
    let mut screen = Screen::with_menu(menu_pack_dir(native_harness()), SIZE);
    screen.play_demo(HeroId::LONE_DRUID);
    screen.act(Action::Setup(Cheat::Levels { count: 11 }));
    screen.act(Action::Setup(Cheat::MaxAbilities));
    let summon = {
        let seen = screen.presenter.match_snapshot(now(&screen));
        let frame = seen.frame.as_ref().expect("a match is on");
        let hero = frame
            .hero(SlotId::of::<0>())
            .expect("the hero")
            .observation();
        let bear = |ability: &dotaoss_proto::AbilityView| {
            let def = dotaoss_core::ability_def(ability.id);
            def.is_some_and(|def| def.key == "lone_druid_spirit_bear")
        };
        hero.abilities.iter().position(bear).expect("the summon")
    };
    let slot = AbilitySlot::new(summon as u8).expect("valid slot");
    screen.act(Action::Cast(slot, dotaoss_proto::Target::None));
    for _ in 0..60 {
        screen.settle();
    }
    screen.save("plates_bear");
    let shown = bars(&screen);
    let bear = shown.iter().find(|(kind, ..)| *kind == "PlateAllyHero");
    expect(
        bear.map(|(_, name, size)| (name.clone(), *size)),
        Expected::contract(
            "the bear has the bar of an ally hero",
            Some((None, [102, 17])),
        ),
    );
    let is_mine = |unit: &dotaoss_proto::UnitView| {
        unit.kind == UnitKind::Tower && unit.team == dotaoss_proto::Team::Radiant
    };
    let (_, tower) = find(&screen, is_mine).expect("a tower");
    let moment = now(&screen);
    screen.presenter.focus_point(moment, tower);
    for _ in 0..4 {
        screen.settle();
    }
    screen.save("plates_tower");
    let shown = bars(&screen);
    let tower = shown.iter().find(|(kind, ..)| *kind == "PlateTowerAlly");
    expect(
        tower.map(|(.., size)| *size),
        Expected::contract("the bar of a tower", Some([112, 11])),
    );
}

/// What lies in the slots of the hero's bag, and whether it is locked against combining.
fn bag(screen: &Screen) -> Vec<Option<(ItemId, Option<bool>)>> {
    let seen = screen.presenter.match_snapshot(now(screen));
    let frame = seen.frame.as_ref().expect("a match is on");
    let hero = frame
        .hero(SlotId::of::<0>())
        .expect("the hero")
        .observation();
    let slots = hero.items.iter();
    slots
        .map(|item| item.map(|item| (item.id, item.locked())))
        .collect()
}

fn is_shown(screen: &Screen, path: &[&str]) -> bool {
    let ui = screen.ui();
    let id = path
        .iter()
        .try_fold(ui.root(), |parent, name| ui.resolve(parent, name))
        .unwrap_or_else(|error| panic!("{path:?}: {error}"));
    ui.panel(id).expect("a panel").geometry.visible
}

/// Carries what is at `from` to `to`, and tells whether it hung at the pointer on the way.
fn carry(screen: &mut Screen, from: [u32; 2], to: [u32; 2], picture: &str) -> bool {
    screen.hand(Gesture::Move, from);
    screen.settle();
    screen.hand(Gesture::Down, from);
    screen.settle();
    screen.hand(Gesture::Move, to);
    screen.settle();
    let hangs = is_shown(screen, &["CarriedItem"]);
    screen.save(picture);
    screen.hand(Gesture::Up, to);
    for _ in 0..12 {
        screen.settle();
    }
    hangs && !is_shown(screen, &["CarriedItem"])
}

/// An item goes with the hand: into another slot, where it changes places with what is there, or
/// out of the bag onto the ground.
#[test]
fn an_item_is_carried_to_another_slot_and_out_onto_the_ground() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let [claws, mail] = [ItemId::BLADES_OF_ATTACK, ItemId::CHAINMAIL];
    for item in [claws, mail] {
        screen.act(Action::Setup(Cheat::Item { item }));
    }
    let slot = |screen: &Screen, n: usize| screen.middle_of(&[&format!("inventory_slot_{n}")]);
    let place = |screen: &Screen, item| {
        let held = bag(screen);
        held.iter()
            .position(|held| held.is_some_and(|(id, _)| id == item))
    };
    let before = [place(&screen, claws), place(&screen, mail)];
    let (from, to) = (slot(&screen, 0), slot(&screen, 1));
    let swapped = carry(&mut screen, from, to, "item_carried");
    let after = [place(&screen, claws), place(&screen, mail)];
    let (from, to) = (slot(&screen, 1), slot(&screen, 7));
    let stowed = carry(&mut screen, from, to, "item_to_backpack");
    let in_backpack = place(&screen, claws);
    let ground = pixel(&screen, beside(own_place(&screen), 120), 0);
    let from = slot(&screen, 0);
    let dropped = carry(&mut screen, from, ground, "item_to_ground");
    for _ in 0..30 {
        screen.settle();
    }
    expect(
        (
            [swapped, stowed, dropped],
            before,
            after,
            in_backpack,
            place(&screen, mail),
        ),
        Expected::contract(
            "each hangs at the pointer; both change places, one goes to the backpack, one is laid \
             down",
            (
                [true; 3],
                [Some(0), Some(1)],
                [Some(1), Some(0)],
                Some(7),
                None,
            ),
        ),
    );
}

/// At home, with the shop open, the stash is beside it. An item is carried into the stash, and what
/// is let go over the shop is sold.
#[test]
fn at_home_an_item_is_carried_into_the_stash_and_sold_over_the_shop() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    // The courier would take it out of the stash.
    screen.keep_the_courier_waiting();
    let is_courier = |unit: &dotaoss_proto::UnitView| {
        unit.kind == UnitKind::Courier && unit.owner == Some(SlotId::of::<0>())
    };
    let (_, home) = find(&screen, is_courier).expect("the courier");
    screen.act(Action::Setup(Cheat::Teleport { at: home }));
    let mail = ItemId::CHAINMAIL;
    screen.act(Action::Setup(Cheat::Item { item: mail }));
    screen.click(&["quickbuy", "ShopButton"], 30);
    // Whether the bag has the item, whether the stash has it, and the gold of the player.
    let held = |screen: &Screen| {
        let seen = screen.presenter.match_snapshot(now(screen));
        let frame = seen.frame.as_ref().expect("a match is on");
        let player = frame
            .players()
            .iter()
            .find(|player| player.slot == SlotId::of::<0>());
        let player = player.expect("the player");
        let stash = player.stash().unwrap_or_default();
        let stashed = stash.iter().flatten().any(|item| item.id == mail);
        let carried = bag(screen).iter().flatten().any(|(id, _)| *id == mail);
        ([carried, stashed], player.gold().unwrap_or(0))
    };
    let first = held(&screen);
    let from = screen.middle_of(&["inventory_slot_0"]);
    let to = screen.middle_of(&["stash", "stash_slot_0"]);
    let stowed = carry(&mut screen, from, to, "item_to_stash");
    let second = held(&screen);
    let shop = screen.middle_of(&["shop", "SearchTextEntry"]);
    let sold = carry(&mut screen, to, shop, "item_to_shop");
    let third = held(&screen);
    println!("gold {} and then {}", second.1, third.1);
    expect(
        (
            [stowed, sold],
            [first.0, second.0, third.0],
            third.1 > second.1 + 100,
        ),
        Expected::contract(
            "from the bag into the stash, and from there it is sold",
            (
                [true; 2],
                [[true, false], [false, true], [false, false]],
                true,
            ),
        ),
    );
}

/// The right button asks for the menu of an item. It offers what can be done with it now, does
/// what is chosen, and closes.
#[test]
fn the_menu_of_an_item_offers_what_can_be_done_and_does_it() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let mail = ItemId::CHAINMAIL;
    screen.act(Action::Setup(Cheat::Item { item: mail }));
    let ask = |screen: &mut Screen| {
        let slot = screen.middle_of(&["inventory_slot_0"]);
        screen.hand(Gesture::Move, slot);
        screen.settle();
        screen.hand(Gesture::Context(AllyClick::Follow), slot);
        screen.settle();
        screen.settle();
    };
    let offers = |screen: &Screen| {
        let entries = [
            "ShowInShop",
            "CombineLock",
            "CombineUnlock",
            "DropFromStash",
        ];
        entries.map(|entry| is_shown(screen, &["ItemMenu", entry]))
    };
    let locked = |screen: &Screen| bag(screen)[0].and_then(|(_, locked)| locked);
    ask(&mut screen);
    screen.save("item_menu");
    let (first, open) = (offers(&screen), is_shown(&screen, &["ItemMenu"]));
    screen.click(&["ItemMenu", "CombineLock"], 12);
    let (now_locked, closed) = (locked(&screen), !is_shown(&screen, &["ItemMenu"]));
    ask(&mut screen);
    let second = offers(&screen);
    screen.key("Escape", Modifiers::default(), true);
    screen.key("Escape", Modifiers::default(), false);
    screen.settle();
    let escaped = !is_shown(&screen, &["ItemMenu"]);
    ask(&mut screen);
    let away = pixel(&screen, own_place(&screen), 300);
    drag(&mut screen, away, away);
    expect(
        (open, first, now_locked, closed, second, escaped),
        Expected::contract(
            "it can be locked, then unlocked, and Escape closes it",
            (
                true,
                [true, true, false, false],
                Some(true),
                true,
                [true, false, true, false],
                true,
            ),
        ),
    );
    expect(
        is_shown(&screen, &["ItemMenu"]),
        Expected::contract("a press elsewhere closes it", false),
    );
}

/// Verified against Dota 7029 (`item_rmb_hover_y978.png`): hovering an entry in the inventory
/// item RMB context menu renders an opaque grey-blue highlight (~#484f5c) over the dark
/// `#Contents` backdrop rather than turning transparent to the world behind it.
#[test]
fn hovering_inventory_context_menu_entry_shows_opaque_highlight() {
    use crate::scenarios::hud_heroes::{expect_that, panel, place_of};
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    screen.act(Action::Setup(Cheat::Item {
        item: ItemId::CHAINMAIL,
    }));
    let slot = screen.middle_of(&["inventory_slot_0"]);
    screen.hand(Gesture::Move, slot);
    screen.settle();
    screen.hand(Gesture::Context(AllyClick::Follow), slot);
    screen.settle();
    screen.settle();

    // Hover the `Sell` entry and sample its right-hand empty area (clear of the label text)
    // alongside the unhovered `ShowInShop` row.
    let sell_mid = screen.middle_of(&["ItemMenu", "Sell"]);
    screen.hand(Gesture::Move, sell_mid);
    screen.settle();
    screen.settle();
    screen.save("item_rmb_hover");

    let ui = screen.ui();
    let sell_rect = place_of(ui, panel(ui, &["ItemMenu", "Sell"]));
    let shop_rect = place_of(ui, panel(ui, &["ItemMenu", "ShowInShop"]));
    let stats = |rect: [usize; 4]| -> ([f32; 3], u8) {
        // Sample the full interior strip to the right of the entry label (clear of text & borders).
        // When transparent, the circular neutral slot and HUD bevels leak through with high variance.
        let sample = [
            rect[0] + 76,
            rect[1] + 6,
            rect[2].saturating_sub(84),
            rect[3].saturating_sub(12),
        ];
        let pixels = screen.colours(sample);
        let n = pixels.len().max(1) as f32;
        let mut sum = [0.0f32; 3];
        let mut lo = [255u8; 3];
        let mut hi = [0u8; 3];
        for [r, g, b] in pixels {
            for (c, v) in [r, g, b].into_iter().enumerate() {
                sum[c] += f32::from(v);
                lo[c] = lo[c].min(v);
                hi[c] = hi[c].max(v);
            }
        }
        let max_spread = (0..3)
            .map(|c| hi[c].saturating_sub(lo[c]))
            .max()
            .unwrap_or(0);
        ([sum[0] / n, sum[1] / n, sum[2] / n], max_spread)
    };
    let (hovered, hover_spread) = stats(sell_rect);
    let (unhovered, _) = stats(shop_rect);
    // Dota 7029 measured: unhovered #192229 (25, 34, 41), hovered #484f5c (72, 79, 92), uniform opaque.
    expect_that(
        (hovered, hover_spread, unhovered),
        hover_spread <= 10
            && (62.0..=84.0).contains(&hovered[0])
            && (68.0..=90.0).contains(&hovered[1])
            && (80.0..=104.0).contains(&hovered[2])
            && hovered[2] > hovered[0] + 10.0
            && hovered[0] > unhovered[0] + 35.0
            && unhovered[0] < 38.0,
        "hovered Sell row renders uniform opaque Dota 7029 highlight (#484f5c) with no HUD/world bleed-through",
    );
}

/// Verified against Dota 7029 (`barrier_physical.png`, `barrier_magical.png`, `barrier_all.png`,
/// `barrier_all_three_true.png`): Physical (`#ae2f28`), Magical (`#5b93d1`), and All-damage
/// (`#d8ae53`) barriers render both individually and combined on BOTH the HUD health bar
/// (`#AllBarrierContainer`, `#PhysicalBarrierContainer`, `#MagicBarrierContainer`) AND the
/// overhead hero healthbar (`#BarrierContainer`).
#[test]
fn barriers_render_on_overhead_hp_bar_and_hud_health_bar() {
    use crate::scenarios::hud_heroes::{expect_that, panel, place_of};
    let item = |key: &str| {
        dotaoss_core::ITEMS
            .iter()
            .find(|it| it.key == key)
            .expect(key)
            .id
    };
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    screen.act(Action::Setup(Cheat::Levels { count: 24 }));
    screen.act(Action::Setup(Cheat::Item {
        item: item("item_pavise"),
    }));
    screen.act(Action::Setup(Cheat::Item {
        item: item("item_pipe"),
    }));
    for _ in 0..10 {
        screen.settle();
    }
    let (own, _) = find(&screen, |u| u.hero == Some(HeroId::AXE)).expect("own Axe");

    let count_colors = |screen: &Screen, rect: [usize; 4]| -> (usize, usize, usize) {
        let mut gold = 0usize;
        let mut red = 0usize;
        let mut blue = 0usize;
        for [r, g, b] in screen.colours(rect) {
            // Dota 7029 Pure/All (#d8ae53..#ffe39b)
            if r > 170 && g > 130 && b < 130 && r > g.saturating_add(15) {
                gold += 1;
            }
            // Dota 7029 Physical (#ae2f28..#fc6a62)
            if r > 140 && g < 110 && b < 110 && r > g.saturating_add(60) {
                red += 1;
            }
            // Dota 7029 Magical (#5b93d1..#80bdff)
            if b > 150 && g > 100 && r < 145 && b > r.saturating_add(40) {
                blue += 1;
            }
        }
        (gold, red, blue)
    };

    // 1. Cast Pavise -> Physical barrier alone on HUD + overhead plate.
    screen.act(Action::Use(
        dotaoss_proto::ItemSlot::of::<0>(),
        dotaoss_proto::Target::Unit(own),
    ));
    for _ in 0..15 {
        screen.settle();
    }
    let phys_hud_shown = is_shown(&screen, &["health_mana", "PhysicalBarrierContainer"]);
    let phys_hud_rect = place_of(
        screen.ui(),
        panel(screen.ui(), &["health_mana", "BarrierContainer"]),
    );
    let (_, hud_red_alone, _) = count_colors(&screen, phys_hud_rect);

    // 2. Cast Pipe of Insight -> Magical barrier added alongside Physical.
    screen.act(Action::Use(
        dotaoss_proto::ItemSlot::of::<1>(),
        dotaoss_proto::Target::None,
    ));
    for _ in 0..15 {
        screen.settle();
    }
    // 3. Equip Safety Bubble (Tier 2 neutral artifact -> BarrierKind::All) -> ALL THREE active!
    screen.act(Action::Setup(Cheat::EquipNeutral {
        tier: Some(dotaoss_proto::CheatNeutralTier::of::<2>()),
        artifact: Some(item("item_safety_bubble")),
        enchantment: None,
        curio_boost: false,
    }));
    // Wait until Safety Bubble finishes its initial restore_time (5s = 150 ticks) while refreshing Pavise/Pipe.
    for step in 0..180 {
        if step == 150 {
            screen.act(Action::Setup(Cheat::Refresh));
            screen.act(Action::Use(
                dotaoss_proto::ItemSlot::of::<0>(),
                dotaoss_proto::Target::Unit(own),
            ));
            screen.act(Action::Use(
                dotaoss_proto::ItemSlot::of::<1>(),
                dotaoss_proto::Target::None,
            ));
        }
        screen.settle();
    }
    screen.save("barriers_phys_mag_all");

    let seen = screen.presenter.match_snapshot(now(&screen));
    let axe = seen
        .frame
        .as_ref()
        .expect("frame")
        .units()
        .find(|u| u.observation().id == own)
        .expect("axe")
        .observation();
    let has_all_three_sim = [
        dotaoss_proto::BarrierKind::All,
        dotaoss_proto::BarrierKind::Physical,
        dotaoss_proto::BarrierKind::Magical,
    ]
    .into_iter()
    .all(|k| axe.barriers.iter().any(|b| b.kind == k && b.remaining > 0));
    expect(
        has_all_three_sim,
        Expected::self_check(
            "simulator reports active All, Physical, and Magical barriers on Axe",
            true,
        ),
    );

    let ui = screen.ui();
    let all_bar = place_of(ui, panel(ui, &["health_mana", "AllBarrierContainer"]));
    let phys_bar = place_of(ui, panel(ui, &["health_mana", "PhysicalBarrierContainer"]));
    let mag_bar = place_of(ui, panel(ui, &["health_mana", "MagicBarrierContainer"]));
    let hud_container = place_of(ui, panel(ui, &["health_mana", "BarrierContainer"]));
    let (hud_gold, hud_red, hud_blue) = count_colors(&screen, hud_container);

    // Overhead plate barrier region directly above Axe's overhead health bar (center of screen).
    let plate_box = [860, 420, 220, 160];
    let (plate_gold, plate_red, plate_blue) = count_colors(&screen, plate_box);

    // Dota 7029 prints no stack badge over Pavise / Pipe barrier buff icons.
    let buffs_root = panel(ui, &["buffs"]);
    let any_barrier_buff_has_stacks = ui.descendants(buffs_root).unwrap().iter().any(|p| {
        p.kind == "DOTABuff" && p.geometry.visible && p.classes.iter().any(|c| c == "has_stacks")
    });

    expect_that(
        (
            phys_hud_shown,
            hud_red_alone,
            all_bar[2],
            phys_bar[2],
            mag_bar[2],
            (hud_gold, hud_red, hud_blue),
            (plate_gold, plate_red, plate_blue),
            any_barrier_buff_has_stacks,
        ),
        phys_hud_shown
            && hud_red_alone > 100
            && all_bar[2] > 20
            && phys_bar[2] > 20
            && mag_bar[2] > 20
            && all_bar[0] < phys_bar[0]
            && phys_bar[0] < mag_bar[0]
            && hud_gold > 40
            && hud_red > 40
            && hud_blue > 40
            && plate_gold > 20
            && plate_red > 20
            && plate_blue > 20
            && !any_barrier_buff_has_stacks,
        "Physical, Magical, and All-damage barriers all render side-by-side in gold/red/blue on both HUD health bar and overhead unit plate without stack badges over barrier buffs",
    );

    // 4. Partially damage Physical and Magical barriers (matching Dota 7029 `barrier_all_three_damaged.png`):
    //    remaining < capacity shrinks the active coloured fill proportionally while keeping total
    //    segment containers ordered and visible.
    let full_phys_red = count_colors(&screen, phys_bar).1;
    let full_mag_blue = count_colors(&screen, mag_bar).2;
    for (amount, kind) in [
        (100, dotaoss_proto::DamageKind::Physical),
        (180, dotaoss_proto::DamageKind::Magical),
    ] {
        screen.act(Action::Setup(Cheat::Hit {
            target: dotaoss_proto::Target::Unit(own),
            amount: dotaoss_proto::CheatHitDamage::new(amount).expect("hit damage"),
            kind,
            attributed: false,
        }));
    }
    for _ in 0..12 {
        screen.settle();
    }
    screen.save("barriers_damaged");

    let seen_dmg = screen.presenter.match_snapshot(now(&screen));
    let axe_dmg = seen_dmg
        .frame
        .as_ref()
        .expect("frame")
        .units()
        .find(|u| u.observation().id == own)
        .expect("axe")
        .observation();
    let damaged_barriers_ok = [
        dotaoss_proto::BarrierKind::Physical,
        dotaoss_proto::BarrierKind::Magical,
    ]
    .into_iter()
    .all(|k| {
        axe_dmg
            .barriers
            .iter()
            .any(|b| b.kind == k && b.remaining > 0 && b.remaining < b.maximum)
    }) && axe_dmg
        .barriers
        .iter()
        .any(|b| b.kind == dotaoss_proto::BarrierKind::All && b.remaining > 0);
    let ui_dmg = screen.ui();
    let phys_bar_dmg = place_of(
        ui_dmg,
        panel(ui_dmg, &["health_mana", "PhysicalBarrierContainer"]),
    );
    let mag_bar_dmg = place_of(
        ui_dmg,
        panel(ui_dmg, &["health_mana", "MagicBarrierContainer"]),
    );
    let dmg_phys_red = count_colors(&screen, phys_bar_dmg).1;
    let dmg_mag_blue = count_colors(&screen, mag_bar_dmg).2;
    let (dmg_plate_gold, dmg_plate_red, dmg_plate_blue) = count_colors(&screen, plate_box);
    expect_that(
        (
            damaged_barriers_ok,
            (full_phys_red, dmg_phys_red),
            (full_mag_blue, dmg_mag_blue),
            (dmg_plate_gold, dmg_plate_red, dmg_plate_blue),
        ),
        damaged_barriers_ok
            && dmg_phys_red > 15
            && dmg_phys_red < full_phys_red
            && dmg_mag_blue > 15
            && dmg_mag_blue < full_mag_blue
            && dmg_plate_gold > 10
            && dmg_plate_red > 10
            && dmg_plate_blue > 10,
        "damaged Physical and Magical barriers shrink their filled HUD segments proportionally while keeping all three barrier colors visible on both HUD and overhead plate",
    );
}

/// The buttons of the courier stand beside the shop from the start: those it has yet to learn are
/// dim. One selects it, and the menu of the one that sends it takes it home.
#[test]
fn the_buttons_of_the_courier_select_it_and_send_it_home() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let keys = ["CourierBurstButton", "CourierShieldButton"];
    let bright = |screen: &Screen| {
        keys.map(|key| {
            let middle = screen
                .middle_of(&["courier", key])
                .map(|side| side as usize);
            let around = [middle[0] - 14, middle[1] - 14, 28, 28];
            let light = screen.brightness(around);
            light.iter().sum::<f32>() / light.len() as f32
        })
    };
    let shown = keys.map(|key| is_shown(&screen, &["courier", key]));
    let dim = bright(&screen);
    screen.save("courier_first");
    screen.act(Action::Setup(Cheat::Levels { count: 24 }));
    for _ in 0..20 {
        screen.settle();
    }
    let lit = bright(&screen);
    screen.save("courier_learned");
    println!("dim {dim:?}, lit {lit:?}");

    let place = |screen: &Screen| {
        let found = find(screen, |unit| {
            unit.kind == UnitKind::Courier && unit.owner == Some(SlotId::of::<0>())
        });
        found.expect("the courier")
    };
    let (courier, home) = place(&screen);
    screen.click(&["courier", "SelectCourierButton"], 12);
    let taken = selected(&screen) == vec![courier];
    screen.act(Action::Move(beside(home, 500)));
    for _ in 0..90 {
        screen.settle();
    }
    let gone = !is_near(whole(place(&screen).1), whole(home), 200);
    let button = screen.middle_of(&["courier", "DeliverItemsButton"]);
    screen.hand(Gesture::Move, button);
    screen.settle();
    screen.hand(Gesture::Context(AllyClick::Follow), button);
    screen.settle();
    screen.settle();
    let entries = ["ToggleAutoDeliver", "Home", "SecretShop"];
    let offered = entries.map(|entry| is_shown(&screen, &["CourierMenu", entry]));
    screen.save("courier_menu");
    screen.click(&["CourierMenu", "Home"], 12);
    let closed = !is_shown(&screen, &["CourierMenu"]);
    for _ in 0..240 {
        screen.settle();
    }
    let back = is_near(whole(place(&screen).1), whole(home), 200);
    expect(
        (
            shown,
            dim.iter().zip(&lit).all(|(dim, lit)| dim * 1.3 < *lit),
            (taken, gone),
            (&offered[..2], closed, back),
        ),
        Expected::contract(
            "dim until learned; selected and moved; its menu takes it home and closes",
            (
                [true; 2],
                true,
                (true, true),
                (&[false, true][..], true, true),
            ),
        ),
    );
}

/// While the courier is dead a red clock tells how long, in the place of its buttons.
#[test]
fn a_dead_courier_leaves_a_red_clock_in_the_place_of_its_buttons() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    let is_mine = |unit: &dotaoss_proto::UnitView| {
        unit.kind == UnitKind::Courier && unit.owner == Some(SlotId::of::<0>())
    };
    let (courier, _) = find(&screen, is_mine).expect("the courier");
    let shown = |screen: &Screen| {
        let button = is_shown(screen, &["courier", "SelectCourierButton"]);
        (
            button,
            says(screen, &["courier", "CourierRespawnTimer"]).is_some(),
        )
    };
    let alive = shown(&screen);
    let target = dotaoss_proto::Target::Unit(courier);
    screen.act(Action::Setup(Cheat::Destroy { target }));
    for _ in 0..20 {
        screen.settle();
    }
    screen.save("courier_dead");
    let red = inked(&screen, &["courier", "CourierRespawnTimer"], [220, 54, 54]);
    println!("{red} red pixels");
    expect(
        (alive, shown(&screen), red > 20),
        Expected::contract(
            "its buttons, and then only the clock",
            ((true, false), (false, true), true),
        ),
    );
}

/// What Mekansm gives back of health rises green from the bar of the hero, and what Arcane Boots
/// give of mana stands blue under it, in the colours of the game.
#[test]
fn health_rises_green_and_mana_stands_blue_by_the_bar() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();
    for key in ["item_mekansm", "item_arcane_boots"] {
        let item = dotaoss_core::item_by_key(key).expect(key);
        screen.act(Action::Setup(Cheat::Item { item }));
    }
    // How many pixels of a colour there are, and how far right of the middle of the bar on average.
    let inked = |screen: &Screen, colour: [u8; 3]| {
        let head = pixel(screen, own_place(screen), 250).map(|side| side as usize);
        // Not down to the body, which the item lights in much the same colour.
        let around = [head[0] - 100, head[1] - 130, 200, 165];
        let is_it = |found: &[u8; 3]| (0..3).all(|part| found[part].abs_diff(colour[part]) < 20);
        let found = screen.colours(around);
        let columns = (0..found.len()).filter(|&index| is_it(&found[index]));
        let columns: Vec<_> = columns.map(|index| (index % 200) as i32 - 100).collect();
        let count = columns.len();
        (count, columns.iter().sum::<i32>() / count.max(1) as i32)
    };
    let (green, blue) = ([70, 251, 58], [105, 220, 255]);
    let mut seen = Vec::new();
    for (slot, colour, picture) in [(0, green, "number_health"), (1, blue, "number_mana")] {
        screen.act(Action::Setup(Cheat::SetPools {
            health: dotaoss_proto::CheatHealthPct::of::<30>(),
            mana: dotaoss_proto::CheatManaPct::of::<85>(),
        }));
        let (before, _) = inked(&screen, colour);
        let used = Action::Use(
            dotaoss_proto::ItemSlot::new(slot).expect("valid slot"),
            dotaoss_proto::Target::None,
        );
        screen.order(used);
        for _ in 0..14 {
            screen.settle();
        }
        let (during, right) = inked(&screen, colour);
        screen.save(picture);
        for _ in 0..150 {
            screen.settle();
        }
        let (after, _) = inked(&screen, colour);
        println!("{picture}: {before}, {during} at {right}, {after}");
        let place = match right {
            -8..=8 => "in the middle",
            -45..=-20 => "on the left",
            _ => "elsewhere",
        };
        seen.push((before < 5, during > 40, after < 5, place));
    }
    expect(
        seen,
        Expected::contract(
            "there while it moves, and gone",
            vec![
                (true, true, true, "in the middle"),
                (true, true, true, "on the left"),
            ],
        ),
    );
}

/// Verified against Dota 7029 (`neutral_slot_unbound_active_item.png`, `neutral_slot_aiming.png`,
/// `neutral_slot_passive_bound_G.png`): when `InventoryNeutral` is bound, an active neutral item
/// shows its hotkey badge and highlights with `.is_active` when aiming, while a passive neutral
/// item carries `.is_passive` and hides the hotkey badge.
#[test]
fn neutral_slot_shows_bound_hotkey_hides_when_passive_and_highlights_when_aiming() {
    use super::hud_heroes::{panel, place_of};
    use super::settings::{bring, field, press_at};
    let _gpu = super::gpu_permit();
    let mut screen = demo_of_axe();

    // Bind InventoryNeutral to KeyG through the Settings UI, preserving fresh 7029 defaults.
    let neutral_field = field(&screen, "InventoryNeutral");
    screen.presenter.open_settings(true);
    screen.settle();
    screen.settle();
    bring(&mut screen, neutral_field.panel);
    let ui = screen.ui();
    let button = ui
        .resolve(neutral_field.panel, "value")
        .unwrap_or(neutral_field.panel);
    let [bx, by, bw, bh] = place_of(ui, button);
    press_at(&mut screen, [(bx + bw / 2) as u32, (by + bh / 2) as u32]);
    screen.key("KeyG", Modifiers::default(), true);
    screen.key("KeyG", Modifiers::default(), false);
    screen.presenter.open_settings(false);
    for _ in 0..10 {
        screen.settle();
    }

    // Equip an active targeted neutral item (Psychic Headband).
    let headband = dotaoss_core::item_by_key("item_psychic_headband").expect("psychic headband");
    screen.act(Action::Setup(Cheat::EquipNeutral {
        tier: dotaoss_proto::CheatNeutralTier::new(
            dotaoss_core::neutral_artifact_tier(headband).expect("tier"),
        ),
        artifact: Some(headband),
        enchantment: None,
        curio_boost: false,
    }));
    for _ in 0..8 {
        screen.settle();
    }

    let has_class = |screen: &Screen, path: &[&str], cls: &str| {
        let ui = screen.ui();
        ui.panel(panel(ui, path))
            .unwrap()
            .classes
            .iter()
            .any(|c| c.as_str() == cls)
    };
    let hotkey_visible = |screen: &Screen| {
        let ui = screen.ui();
        ui.panel(panel(ui, &["inventory_neutral_slot_HotkeyContainer"]))
            .unwrap()
            .geometry
            .visible
    };
    let hotkey_text = |screen: &Screen| {
        let ui = screen.ui();
        ui.panel(panel(
            ui,
            &["inventory_neutral_slot_HotkeyContainer", "HotkeyText"],
        ))
        .unwrap()
        .text
        .clone()
    };

    let active_idle_hotkey = (hotkey_visible(&screen), hotkey_text(&screen));
    let active_idle_passive =
        has_class(&screen, &["inventory_neutral_slot_container"], "is_passive");
    let active_idle_selected = has_class(&screen, &["inventory_neutral_slot"], "is_active");
    let slot_rect = place_of(screen.ui(), panel(screen.ui(), &["inventory_neutral_slot"]));
    let idle_pixels = screen.colours(slot_rect);

    // Press G to begin aiming Psychic Headband.
    screen.key("KeyG", Modifiers::default(), true);
    screen.key("KeyG", Modifiers::default(), false);
    for _ in 0..8 {
        screen.settle();
    }
    screen.save("neutral_slot_hotkey");
    let aiming_active_class = has_class(&screen, &["inventory_neutral_slot"], "is_active");
    let aiming_pixels = screen.colours(slot_rect);
    let aiming_diff = idle_pixels
        .iter()
        .zip(&aiming_pixels)
        .filter(|(a, b)| {
            a[0].abs_diff(b[0]) > 8 || a[1].abs_diff(b[1]) > 8 || a[2].abs_diff(b[2]) > 8
        })
        .count();

    // Cancel aiming and swap to a passive neutral item (Safety Bubble).
    screen.key("Escape", Modifiers::default(), true);
    screen.key("Escape", Modifiers::default(), false);
    for _ in 0..4 {
        screen.settle();
    }
    let bubble = dotaoss_core::item_by_key("item_safety_bubble").expect("safety bubble");
    screen.act(Action::Setup(Cheat::EquipNeutral {
        tier: dotaoss_proto::CheatNeutralTier::new(
            dotaoss_core::neutral_artifact_tier(bubble).expect("tier"),
        ),
        artifact: Some(bubble),
        enchantment: None,
        curio_boost: false,
    }));
    for _ in 0..8 {
        screen.settle();
    }
    let passive_container = has_class(&screen, &["inventory_neutral_slot_container"], "is_passive");
    let passive_slot = has_class(&screen, &["inventory_neutral_slot"], "is_passive");
    let passive_hotkey_shown = hotkey_visible(&screen);

    expect(
        (
            active_idle_hotkey,
            active_idle_passive,
            active_idle_selected,
            aiming_active_class,
            aiming_diff > 20,
            passive_container,
            passive_slot,
            passive_hotkey_shown,
        ),
        Expected::contract(
            "bound neutral slot shows G badge on active item, highlights with .is_active when aiming, and hides badge with .is_passive on passive item",
            (
                (true, Some("G".to_owned())),
                false,
                false,
                true,
                true,
                true,
                true,
                false,
            ),
        ),
    );
}

fn told_after(told: &[String], label: &str) -> Vec<String> {
    told.iter()
        .skip_while(|text| *text != label)
        .skip(1)
        .take_while(|text| !text.ends_with(':'))
        .cloned()
        .collect()
}

fn pixel_share(colours: &[[u8; 3]], holds: impl Fn([u8; 3]) -> bool) -> f32 {
    let count = colours.iter().filter(|&&c| holds(c)).count();
    count as f32 / colours.len().max(1) as f32
}

#[test]
#[ignore = "red: GD-G04-033: attributes are cut down to whole numbers, not rounded"]
fn attributes_of_chen_are_rounded_as_in_the_game() {
    let mut duel = Duel::alone(HeroId::CHEN);
    duel.screen.forget();
    duel.cast("chen_divine_favor", Aim::Own);
    duel.ticks(30);
    expect_that(
        (
            duel.screen.heard("Hero_Chen.DivineFavor.Cast"),
            duel.screen.peak(),
        ),
        duel.screen.heard("Hero_Chen.DivineFavor.Cast") > 0 && duel.screen.peak() > 0.05,
        "Divine Favor is heard",
    );
    expect(
        texts(duel.screen.ui(), &["stragiint"]),
        Expected::contract(
            "Chen's level-30 attributes round to 101, 90, 126",
            vec!["101".to_owned(), "90".to_owned(), "126".to_owned()],
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-008: the scenes HealthBurner and ManaBurner of the stock bars are not drawn"]
fn the_bars_of_health_and_mana_glow_at_their_left_ends() {
    let mut duel = Duel::alone(HeroId::JUGGERNAUT);
    duel.screen.forget();
    duel.screen.click(&["ShopButton"], 10);
    duel.expect_heard(&[("Shop.PanelUp", 1)]);
    let [hx, hy, hw, hh] = place(duel.screen.ui(), &["health_mana", "HealthProgress"]);
    let eighth = hw / 8;
    let h_end = mean(&duel.screen.colours([hx + 2, hy + hh / 4, eighth, hh / 2]));
    let h_mid = mean(
        &duel
            .screen
            .colours([hx + 2 * eighth, hy + hh / 4, eighth, hh / 2]),
    );
    expect_that(h_mid, h_mid[1] > 100.0, "the health bar is green");
    expect_that(
        (h_end, h_mid),
        h_end[1] > h_mid[1] + 30.0,
        "HealthBurner brightens the left end of the health bar",
    );
    let [mx, my, mw, mh] = place(duel.screen.ui(), &["health_mana", "ManaProgress"]);
    let m_eighth = mw / 8;
    let m_end = mean(&duel.screen.colours([mx + 2, my + mh / 4, m_eighth, mh / 2]));
    let m_mid = mean(
        &duel
            .screen
            .colours([mx + 2 * m_eighth, my + mh / 4, m_eighth, mh / 2]),
    );
    expect_that(
        (m_end, m_mid),
        m_end[2] > m_mid[2] + 30.0,
        "ManaBurner brightens the left end of the mana bar",
    );

    // Second case: ManaBurner animates over frames while a hero attacks without spending mana.
    let mut wr = Duel::against(HeroId::WINDRUNNER, HeroId::AXE, [450, 0]);
    let [bx, by] = wr
        .screen
        .middle_of(&["ManaBurner"])
        .map(|side| side as usize);
    let foe = wr.foe.expect("foe");
    wr.screen.order(Action::Attack(Target::Unit(foe)));
    let frames: Vec<Vec<[u8; 3]>> = (0..4)
        .map(|_| {
            wr.ticks(15);
            wr.screen.colours([bx.saturating_sub(90), by, 50, 1])
        })
        .collect();
    expect_that(
        (wr.screen.heard("Hero_Windrunner.Attack"), wr.screen.peak()),
        wr.screen.heard("Hero_Windrunner.Attack") > 0 && wr.screen.peak() > 0.05,
        "Windrunner attacks aloud",
    );
    expect(
        frames.windows(2).any(|pair| pair[0] != pair[1]),
        Expected::contract("ManaBurner animates across frames over the mana bar", true),
    );
}

#[test]
#[ignore = "red: GD-G09-025: the row that the game leaves where Huskar or a courier has no mana is not laid out"]
fn the_health_of_huskar_stands_as_high_as_that_of_others() {
    let top = |hero_id: HeroId, select_courier: bool| {
        let mut duel = Duel::alone(hero_id);
        duel.give("item_branches");
        if select_courier {
            let courier = duel
                .units(|u| {
                    (u.kind == UnitKind::Courier && u.owner == Some(SlotId::of::<0>()))
                        .then_some(u.id)
                })
                .into_iter()
                .next()
                .expect("own courier");
            let now = at(duel.screen.now);
            let stamp = duel
                .screen
                .presenter
                .match_snapshot(now)
                .frame
                .expect("frame")
                .presented();
            duel.screen
                .presenter
                .input(now, Input::Select(stamp, courier))
                .expect("select courier");
            duel.ticks(10);
        }
        expect_that(
            duel.screen.peak(),
            duel.screen.peak() > 0.05,
            "match audio is heard",
        );
        place(duel.screen.ui(), &["health_mana", "HealthProgress"])[1]
    };
    let juggernaut = top(HeroId::JUGGERNAUT, false);
    let huskar = top(HeroId::HUSKAR, false);
    let courier = top(HeroId::JUGGERNAUT, true);
    expect(
        [huskar, courier],
        Expected::contract(
            "units without mana keep their health bar at the same y as heroes with mana",
            [juggernaut, juggernaut],
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-039: attributes are cut to whole numbers, and the game rounds them"]
fn attributes_are_rounded_to_the_nearest() {
    let mut duel = Duel::alone(HeroId::HUSKAR);
    duel.screen.forget();
    duel.give("item_branches");
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(20);
    duel.expect_heard(&[("hud.equip.agh_shard", 1)]);
    let has = duel.read(duel.own(), |u| u.attributes);
    let nearest = [has.strength, has.agility, has.intelligence]
        .map(|part| ((part.raw + (1 << 15)) >> 16).to_string());
    let told = texts(duel.screen.ui(), &["stragiint"]);
    expect(
        told,
        Expected::contract(
            "Huskar's attributes round to nearest whole numbers",
            nearest.to_vec(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-044: armour is rounded and resistance is cut, and the game does it the other way round"]
fn armour_is_cut_and_resistance_and_attack_speed_are_rounded() {
    let mut duel = Duel::alone(hero("jakiro"));
    duel.screen.forget();
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(20);
    duel.expect_heard(&[("hud.equip.agh_shard", 1)]);
    let (armour, speed, resistance) = duel.read(duel.own(), |own| {
        let armour = own.armor.raw >> 16;
        let speed = (own.attack_speed.raw + (1 << 15)) >> 16;
        let resistance = (dotaoss_core::magic_resist_bp(own.magic_resist) + 50) / 100;
        (
            format!("{armour}"),
            format!("{speed}"),
            format!("{resistance}%"),
        )
    });
    let told = texts(duel.screen.ui(), &["stats"]);
    let missing: Vec<_> = [speed, armour, resistance]
        .into_iter()
        .filter(|wanted| !told.contains(wanted))
        .collect();
    expect(
        (missing, &told),
        Expected::contract(
            "armour is truncated while attack speed and magic resistance are rounded",
            (Vec::<String>::new(), &told),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-010: the window of a hero's numbers never tells what items add"]
fn the_window_of_numbers_tells_apart_what_items_add() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::QUEEN_OF_PAIN);
    screen.forget();
    for key in ["item_reaver", "item_butterfly", "item_platemail"] {
        let item = ItemId::from_key(key).expect("stock item");
        screen.order(Action::Setup(Cheat::Item { item }));
    }
    step_ticks(&mut screen, 12);
    expect_that(
        (screen.heard("General.Buy"), screen.peak()),
        screen.heard("General.Buy") > 0 && screen.peak() > 0.05,
        "items are heard",
    );
    hover(&mut screen, &["stats_tooltip_region"]);
    let bar = texts(screen.ui(), &["stats"]);
    expect_that(
        &bar,
        bar.iter().any(|text| text.starts_with('+')),
        "the stat bar shows item bonuses",
    );
    let told = texts(screen.ui(), &["Tooltips"]);
    let plain: Vec<_> = ["Damage:", "Armor:", "Health Regen:"]
        .into_iter()
        .map(|label| (label, told_after(&told, label)))
        .filter(|(_, values)| !values.iter().any(|value| value.starts_with('+')))
        .collect();
    expect(
        plain,
        Expected::contract(
            "stats tooltip separates item bonus values with '+' for Damage, Armor, and Health Regen",
            Vec::<(&str, Vec<String>)>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-011: the window of a hero's numbers has no spell amplification, whatever they carry"]
fn the_window_of_numbers_tells_of_spell_amplification() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::QUEEN_OF_PAIN);
    screen.forget();
    let item = ItemId::from_key("item_kaya").expect("kaya");
    screen.order(Action::Setup(Cheat::Item { item }));
    step_ticks(&mut screen, 12);
    expect_that(
        (screen.heard("General.Buy"), screen.peak()),
        screen.heard("General.Buy") > 0 && screen.peak() > 0.05,
        "Kaya is heard",
    );
    hover(&mut screen, &["stats_tooltip_region"]);
    let told = texts(screen.ui(), &["Tooltips"]);
    let amp = told_after(&told, "Spell Amp:");
    expect_that(
        &amp,
        !amp.is_empty() && amp != ["0.0%"],
        "stats tooltip shows non-zero Spell Amp when holding Kaya",
    );
}

#[test]
#[ignore = "red: GD-G17-045: the window of a hero's numbers has fewer digits than the game's"]
fn the_window_of_numbers_has_the_digits_of_the_game() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::QUEEN_OF_PAIN);
    screen.forget();
    let item = ItemId::from_key("item_reaver").expect("reaver");
    screen.order(Action::Setup(Cheat::Item { item }));
    step_ticks(&mut screen, 12);
    expect_that(
        (screen.heard("General.Buy"), screen.peak()),
        screen.heard("General.Buy") > 0 && screen.peak() > 0.05,
        "Reaver is heard",
    );
    hover(&mut screen, &["stats_tooltip_region"]);
    let told = texts(screen.ui(), &["Tooltips"]);
    let digits = ["Status Resist:", "Slow Resist:", "Health Regen:"]
        .map(|label| told_after(&told, label).first().cloned());
    expect(
        digits,
        Expected::contract(
            "stats tooltip uses stock decimal precision (0.0%, 0.0%, 4.75)",
            [
                Some("0.0%".to_owned()),
                Some("0.0%".to_owned()),
                Some("4.75".to_owned()),
            ],
        ),
    );
}

#[test]
fn a_talent_is_heard_as_it_is_learned_from_the_open_tree() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::PUGNA);
    screen.order(Action::Setup(Cheat::Levels { count: 9 }));
    step_ticks(&mut screen, 10);
    screen.click(&["StatBranch"], 20);
    let tree = texts(screen.ui(), &["statbranchdialog"]);
    expect_that(
        &tree,
        tree.iter().any(|t| t == "+200 Health"),
        "Pugna's talent tree lists +200 Health",
    );
    screen.forget();
    let choice = ["statbranchdialog", "StatBranchColumn", "Upgrade1"];
    screen.click(&choice, 20);
    let chosen = screen
        .ui()
        .panel(panel(screen.ui(), &choice))
        .expect("talent option")
        .classes
        .iter()
        .any(|c| c == "BranchChosen");
    expect(
        (
            screen.heard("General.AbilityLearned"),
            screen.peak() > 0.05,
            chosen,
        ),
        Expected::contract(
            "learning a talent from the open tree plays General.AbilityLearned and marks BranchChosen",
            (1, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-018: armour is rounded and resistance cut down, and the game has it the other way round"]
fn the_bar_writes_armour_and_resistance_as_the_game_does() {
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::PUCK);
    screen.forget();
    let pos = own_place(&screen);
    screen.order(Action::Move(pos + Vec2::from_ints(150, 0)));
    step_ticks(&mut screen, 30);
    expect_that(screen.peak(), screen.peak() > 0.05, "hero move is heard");
    let bar = texts(screen.ui(), &["stats"]);
    expect(
        bar.get(2..4).map(<[String]>::to_vec),
        Expected::contract(
            "Puck level 1 shows truncated armour 2 and rounded magic resistance 28%",
            Some(vec!["2".to_owned(), "28%".to_owned()]),
        ),
    );
}

#[test]
fn a_loss_of_armour_is_red_on_the_bar() {
    let mut duel = Duel::alone(HeroId::SVEN);
    duel.give("item_mask_of_madness");
    duel.screen.forget();
    duel.screen
        .order(Action::Use(ItemSlot::of::<0>(), Target::None));
    duel.ticks(20);
    duel.expect_heard(&[("DOTA_Item.MaskOfMadness.Activate", 1)]);
    let bar = texts(duel.screen.ui(), &["stats"]);
    expect_that(
        &bar,
        bar.iter().any(|text| text.starts_with('-')),
        "Mask of Madness shows negative armour modifier",
    );
    let stats_rect = place(duel.screen.ui(), &["stats"]);
    let red = pixel_share(&duel.screen.colours(stats_rect), |[r, g, b]| {
        r > 130 && u32::from(r) > 2 * u32::from(g.max(b))
    });
    expect_that(
        red,
        red > 0.002,
        "negative armour number is rendered in red",
    );
}

#[test]
#[ignore = "red: GD-G17-032: the health of an enemy in hand is green, as that of a friend"]
fn an_enemy_in_hand_has_a_red_bar_of_health() {
    let mut duel = Duel::against(HeroId::PUDGE, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("foe");
    let now = at(duel.screen.now);
    let stamp = duel
        .screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("frame")
        .presented();
    duel.screen
        .presenter
        .input(now, Input::Select(stamp, foe))
        .expect("select enemy");
    duel.ticks(15);
    let health = duel.read(foe, |u| u.hp).to_string();
    let told = texts(duel.screen.ui(), &["health_mana"]);
    expect_that(
        (&told, &health),
        told.iter().any(|text| text.contains(&health)),
        "enemy health bar displays the enemy's HP",
    );
    let bar_rect = place(duel.screen.ui(), &["health_mana", "HealthProgress"]);
    let red = pixel_share(&duel.screen.colours(bar_rect), |[r, g, b]| {
        r > 80 && u32::from(r) * 2 > 3 * u32::from(g.max(b))
    });
    let ui = duel.screen.ui();
    let regen_id = panel(ui, &["health_mana", "HealthRegenLabel"]);
    let regen_color = ui
        .panel(regen_id)
        .expect("HealthRegenLabel")
        .style
        .text
        .color;
    let regen_is_red = regen_color[0] > 180
        && u32::from(regen_color[0]) > 2 * u32::from(regen_color[1].max(regen_color[2]));
    let inspect_shown = ui
        .resolve(panel(ui, &["PortraitContainer"]), "InspectButton")
        .ok()
        .and_then(|id| ui.panel(id).ok())
        .is_some_and(|p| p.geometry.visible && p.style.opacity.raw() > 32_768);
    let abilities = panel(ui, &["abilities"]);
    let enemy_pips = ui
        .descendants(abilities)
        .expect("abilities")
        .iter()
        .filter(|row| {
            row.geometry.visible
                && row
                    .name
                    .as_deref()
                    .and_then(|n| n.strip_prefix("Level"))
                    .is_some_and(|n| n.parse::<u8>().is_ok())
        })
        .count();
    expect_that(
        (red, regen_color, regen_is_red, inspect_shown, enemy_pips),
        red > 0.4 && regen_is_red && inspect_shown && enemy_pips == 0,
        "an inspected enemy has a red health bar, red regeneration, portrait magnifier, and no level pips under spells",
    );
}

#[test]
#[ignore = "red: GD-G17-043: attributes and attack speed are cut down, and the game rounds them"]
fn the_bar_rounds_attributes_and_attack_speed_as_the_game_does() {
    // Level-4 Pugna has 25.0 STR, 20.5 AGI, 42.5 INT: banker's rounding gives 25, 20, 42,
    // while attack speed 120.5 rounds half-up to 121.
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::PUGNA);
    screen.forget();
    screen.order(Action::Setup(Cheat::Levels { count: 3 }));
    step_ticks(&mut screen, 15);
    expect_that(screen.peak(), screen.peak() > 0.05, "level-up is heard");
    let attributes = texts(screen.ui(), &["stragiint"]);
    let attack_speed = texts(screen.ui(), &["stats"]).get(1).cloned();
    expect(
        (attributes, attack_speed),
        Expected::contract(
            "level-4 Pugna attributes round half-to-even (25, 20, 42) and attack speed rounds half-up (121)",
            (
                vec!["25".to_owned(), "20".to_owned(), "42".to_owned()],
                Some("121".to_owned()),
            ),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-044: the numbers beside the portrait stand up to six pixels too high"]
fn the_numbers_beside_the_portrait_stand_where_the_game_has_them() {
    let mut duel = Duel::against(HeroId::QUEEN_OF_PAIN, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("foe");
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    duel.ticks(45);
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "attack is heard",
    );
    let ui = duel.screen.ui();
    let stats_root = panel(ui, &["stats"]);
    // Filmed 1080p bottom ink y of all five stat rows beside the portrait (spacings 23, 20, 23, 23,
    // ending at y=1045): Damage, AttackSpeed, Armor, MagicResistance, MoveSpeed.
    const FILMED_ROWS: [i32; 5] = [956, 979, 999, 1022, 1045];
    let mut row_ink_bottoms: Vec<(String, i32)> = ui
        .descendants(stats_root)
        .expect("stats descendants")
        .iter()
        .filter(|row| {
            row.geometry.visible && row.text.as_deref().is_some_and(|t| !t.trim().is_empty())
        })
        .filter_map(|row| {
            let mut ink = row.label.as_ref()?.ink?;
            for axis in 0..2 {
                ink.origin[axis] += row.geometry.content_box.origin[axis];
            }
            let bounds = row.geometry.transform.bounds(ink);
            let bottom = (bounds.origin[1].raw() + bounds.size[1].raw() + 32) / 64;
            Some((row.text.clone().unwrap_or_default(), bottom))
        })
        .collect();
    row_ink_bottoms.sort_by_key(|&(_, y)| y);
    let mut distinct_rows: Vec<i32> = Vec::new();
    for &(_, y) in &row_ink_bottoms {
        if distinct_rows
            .last()
            .is_none_or(|&prev| y.abs_diff(prev) > 6)
        {
            distinct_rows.push(y);
        }
    }
    let all_five_match = distinct_rows.len() == FILMED_ROWS.len()
        && distinct_rows
            .iter()
            .zip(FILMED_ROWS)
            .all(|(&got, want)| got.abs_diff(want) <= 2);
    expect_that(
        (&distinct_rows, FILMED_ROWS, &row_ink_bottoms),
        all_five_match,
        "all five stat rows beside the portrait stand at their filmed 1080p y positions",
    );
}

/// Right-clicking the ground while inspecting a non-controllable unit returns the HUD
/// selection to the player's own hero and orders the own hero to move there.
#[test]
fn right_clicking_the_ground_while_inspecting_another_unit_returns_to_own_hero_and_moves() {
    let mut duel = Duel::alone(HeroId::AXE);
    let own = duel.own();
    let before_pos = duel.read(own, |u| u.pos);

    let now = at(duel.screen.now);
    let (stamp, dire_tower) = {
        let snap = duel.screen.presenter.match_snapshot(now);
        let frame = snap.frame.as_ref().expect("frame");
        let tower = frame
            .units()
            .find(|u| {
                u.observation().kind == UnitKind::Tower
                    && !frame.unit_controllable_by(u.observation(), SlotId::of::<0>())
            })
            .expect("non-controllable Dire tower")
            .observation()
            .id;
        (frame.presented(), tower)
    };
    duel.screen
        .presenter
        .input(now, Input::Select(stamp, dire_tower))
        .expect("inspect non-controllable Dire tower");
    duel.ticks(6);
    let inspecting = duel
        .screen
        .presenter
        .match_snapshot(at(duel.screen.now))
        .selected_unit;
    expect(
        inspecting,
        Expected::contract(
            "HUD selects the inspected non-controllable tower",
            Some(dire_tower),
        ),
    );

    let target_spot = before_pos + Vec2::from_ints(-300, 150);
    let target_px = pixel(&duel.screen, target_spot, 0);
    duel.screen.hand(Gesture::Move, target_px);
    duel.screen.settle();
    duel.screen
        .hand(Gesture::Context(AllyClick::Follow), target_px);
    duel.ticks(30);

    let after_selected = duel
        .screen
        .presenter
        .match_snapshot(at(duel.screen.now))
        .selected_unit;
    let after_name = unit_name(duel.screen.ui());
    let after_pos = duel.read(own, |u| u.pos);
    let moved = ((after_pos.x.to_f32() - before_pos.x.to_f32())
        .hypot(after_pos.y.to_f32() - before_pos.y.to_f32()))
        > 50.0;
    expect(
        (after_selected, after_name.to_ascii_lowercase(), moved),
        Expected::contract(
            "right-clicking the ground returns HUD to own hero and moves own hero",
            (Some(own), "axe".to_owned(), true),
        ),
    );
}
