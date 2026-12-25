//! What a player sees on the ground at once of what they do: the marks they set, and the ring around
//! whom they have chosen.
use super::{
    aims::{demo_of, pixel, press},
    gpu_permit,
    looks::hold,
    screen::{Screen, at},
};
use dotaoss_proto::{EntityId, Vec2};
use gemdota2_assets::dota_7029_constants::SELECTION_SELECTED_RING_PARTICLE;
use gemdota2_client::effects::LiveEffect;
use gemdota2_engine::api::Gesture;
use gemdota2_present::Modifiers;
use gemdota2_testkit::{
    Expected,
    capture::{looks::aim_places, world_actors::on_map},
    expect,
};

fn effects<'a>(screen: &'a Screen, system: &'a str) -> impl Iterator<Item = &'a LiveEffect> {
    let effects = screen.presenter.client().live_effects();
    effects.filter(move |effect| &*effect.tree.definition.path == system)
}

fn pixels_near(screen: &Screen, [x, y]: [u32; 2], is_it: impl Fn([i32; 3]) -> bool) -> usize {
    const REACH: usize = 40;
    let corner = [x, y].map(|side| (side as usize).saturating_sub(REACH));
    let part = [corner[0], corner[1], 2 * REACH, 2 * REACH];
    let colours = screen.colours(part).into_iter();
    colours
        .filter(|colour| is_it(colour.map(i32::from)))
        .count()
}

/// The middle of the minimap is the middle of the map.
#[test]
fn a_mark_set_on_the_minimap_with_alt_stands_on_the_ground_at_once() {
    const SYSTEM: &str = "particles/ui_mouseactions/ping_world.vpcf";
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_pudge");
    let [x, y] = on_map([0, 0]);
    let middle = Vec2::from_ints(x, y);
    screen.presenter.focus_point(at(screen.now), middle);
    for _ in 0..20 {
        screen.settle();
    }
    let is_blue = |[red, _, blue]: [i32; 3]| blue - red > 90;
    let place = pixel(&screen, middle, 0);
    let before = (
        effects(&screen, SYSTEM).count(),
        pixels_near(&screen, place, is_blue),
    );
    let alt = Modifiers {
        alt: true,
        ..Modifiers::default()
    };
    let minimap = screen.middle_of(&["minimap"]);
    screen.key("AltLeft", alt, true);
    screen.hand(Gesture::Move, minimap);
    // For the first fifth of a second the minimap takes no press.
    for _ in 0..15 {
        screen.settle();
    }
    for gesture in [Gesture::Down, Gesture::Up] {
        screen.hand(gesture, minimap);
    }
    screen.key("AltLeft", Modifiers::default(), false);
    for _ in 0..12 {
        screen.settle();
    }
    screen.save("mark_by_hand");
    let marks: Vec<_> = effects(&screen, SYSTEM).collect();
    let [mark] = marks[..] else {
        panic!("one mark, not {}", marks.len());
    };
    let set = mark.points[gemdota2_particles::CpIndex::ORIGIN].pos;
    let off = [set.x - x as f32, set.y - y as f32].map(f32::abs);
    let shown = pixels_near(&screen, place, is_blue);
    expect(
        before,
        Expected::contract("no mark, nothing of its colour", (0, 0)),
    );
    let is_there = off.iter().all(|side| *side < 250.0);
    hold("the mark is where the minimap was pressed", is_there, set);
    hold("the mark is seen", shown > 300, shown);
}

fn hero(screen: &Screen) -> EntityId {
    let shown = screen.presenter.match_snapshot(at(screen.now));
    shown.selected_unit.expect("a hero is chosen")
}

/// Nothing on the ground may tell where one has gone.
#[test]
fn the_ring_around_a_hero_goes_with_the_body_and_comes_back_with_it() {
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_riki");
    for _ in 0..20 {
        screen.settle();
    }
    let has = |screen: &Screen| {
        let shown = screen.presenter.match_snapshot(at(screen.now));
        let frame = shown.frame.as_ref().expect("the match is on");
        let is_there = frame
            .unit(hero(screen))
            .is_some_and(|unit| unit.observation().has_world_body());
        let rings = effects(screen, SELECTION_SELECTED_RING_PARTICLE);
        (is_there, rings.filter(|ring| !ring.is_let_go()).count())
    };
    let before = has(&screen);
    let [_, stands] = aim_places();
    press(&mut screen, "KeyE");
    let target = pixel(&screen, stands + Vec2::from_ints(150, 0), 0);
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        screen.hand(gesture, target);
    }
    let mut seen = vec![before];
    for _ in 0..400 {
        screen.settle();
        let now = has(&screen);
        if seen.last() != Some(&now) {
            seen.push(now);
        }
    }
    expect(
        seen,
        Expected::contract(
            "a ring for as long as there is a body, before and after",
            vec![(true, 1), (false, 0), (true, 1)],
        ),
    );
}
