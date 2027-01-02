//! What a spell will reach, drawn on the ground while it waits for its aim, on the screen of a player.
//! Where and how the lines run was measured on the client of build 7029, which draws them at these
//! very places.
use super::{
    deterministic_capture::native_harness,
    gpu_permit,
    looks::looks_pack_dir,
    screen::{Screen, at},
};
use dotaoss_proto::{AbilityId, Cheat, HeroId, ItemSlot, Vec2};
use gemdota_engine::api::{Action, Gesture};
use gemdota_present::Modifiers;
use gemdota_testkit::{
    Expected,
    capture::looks::{AIM_STAGES, aim_places},
    expect,
};

mod high_ground;

const SIZE: [u32; 2] = [1920, 1080];
/// Where the cursor points, from the caster, as the game was filmed. It waits aside before.
const AIMED_AT: [[i32; 2]; 2] = [[801, 19], [757, 442]];
const ASIDE: [u32; 2] = [40, 360];
/// How far over the ground stock holds the lines.
const LINE_HEIGHT: i64 = 20;

/// How the ground looks: what is on it before the key is pressed, with the cursor at each of
/// [`AIMED_AT`] after, and once the cast is called off.
struct Film {
    screen: Screen,
    before: Vec<u8>,
    aimed: [Vec<u8>; 2],
    called_off: Vec<u8>,
}

/// A place on the ground by how far it is from the caster and how many degrees to the left of
/// where the cursor points.
type Polar = (f32, f32);

impl Film {
    fn of(ability: &str) -> Self {
        let mut stages = AIM_STAGES.iter();
        let stage = stages.find(|stage| stage.ability == ability);
        let stage = stage.expect("a stage of this ability");
        let _gpu = gpu_permit();
        let mut screen = demo_of(stage.hero);
        let [_, caster] = aim_places();
        let look = |screen: &mut Screen, name: &str| {
            for _ in 0..30 {
                screen.settle();
            }
            screen.save(&format!("aim_{ability}_{name}"));
            screen.picture()
        };
        screen.hand(Gesture::Move, ASIDE);
        let before = look(&mut screen, "before");
        press(&mut screen, stage.key);
        let aimed = [0, 1].map(|index| {
            let [x, y] = AIMED_AT[index];
            let cursor = pixel(&screen, caster + Vec2::from_ints(x, y), 0);
            screen.hand(Gesture::Move, cursor);
            look(&mut screen, &index.to_string())
        });
        press(&mut screen, "Escape");
        let called_off = look(&mut screen, "called_off");
        Self {
            screen,
            before,
            aimed,
            called_off,
        }
    }

    /// What red, green and blue gain within a few pixels of a place, by the pixel that turns
    /// greenest.
    fn greenest(&self, picture: &[u8], place: [u32; 2]) -> [i32; 3] {
        let gains = self.gains(picture, place, 5);
        gains
            .max_by_key(|[red, green, blue]| 2 * green - red - blue)
            .expect("a pixel")
    }

    fn mean(&self, picture: &[u8], place: [u32; 2]) -> [i32; 3] {
        let gains: Vec<_> = self.gains(picture, place, 3).collect();
        [0, 1, 2].map(|channel| {
            let sum: i32 = gains.iter().map(|gain| gain[channel]).sum();
            sum / gains.len() as i32
        })
    }

    fn gains(
        &self,
        picture: &[u8],
        [x, y]: [u32; 2],
        reach: u32,
    ) -> impl Iterator<Item = [i32; 3]> {
        let rows = y.saturating_sub(reach)..(y + reach + 1).min(SIZE[1]);
        rows.flat_map(move |row| {
            let columns = x.saturating_sub(reach)..(x + reach + 1).min(SIZE[0]);
            columns.map(move |column| {
                let first = ((row * SIZE[0] + column) * 4) as usize;
                [0, 1, 2].map(|channel| {
                    let at = first + channel;
                    i32::from(picture[at]) - i32::from(self.before[at])
                })
            })
        })
    }

    /// The pixel of a place around the caster with the cursor at the one of [`AIMED_AT`].
    fn place(&self, cursor: usize, (distance, left): Polar, above: i64) -> [u32; 2] {
        let [x, y] = AIMED_AT[cursor].map(|side| side as f32);
        let angle = y.atan2(x) + left.to_radians();
        let [x, y] = [angle.cos(), angle.sin()].map(|side| (side * distance).round() as i32);
        let [_, caster] = aim_places();
        pixel(&self.screen, caster + Vec2::from_ints(x, y), above)
    }

    /// Whether a green line runs through a place.
    fn has_line(&self, cursor: usize, place: Polar) -> bool {
        let place = self.place(cursor, place, LINE_HEIGHT);
        let [red, green, blue] = self.greenest(&self.aimed[cursor], place);
        green > 30 && red.max(blue) < green / 2
    }

    /// Whether the ground is lit green there, with no line over it.
    fn is_lit(&self, cursor: usize, place: Polar) -> bool {
        let place = self.place(cursor, place, 0);
        let [red, green, blue] = self.mean(&self.aimed[cursor], place);
        green > 10 && green > 2 * red.abs().max(blue.abs())
    }

    fn is_plain(&self, picture: &[u8], place: [u32; 2]) -> bool {
        self.mean(picture, place).iter().all(|gain| gain.abs() < 5)
    }
}

/// A player who has all of a hero's abilities and stands where one of [`aim_places`] is.
pub(super) fn demo_of(hero: &str) -> Screen {
    let pack = looks_pack_dir(native_harness());
    let mut screen = Screen::new(pack, SIZE);
    let mut heroes = dotaoss_core::HEROES.iter();
    let hero: HeroId = heroes.find(|own| own.key == hero).expect("a hero").id;
    screen.play_demo(hero);
    let [middle, stands] = aim_places();
    screen.act(Action::Setup(Cheat::Levels { count: 24 }));
    screen.act(Action::Setup(Cheat::MaxAbilities));
    screen.act(Action::Setup(Cheat::Teleport { at: stands }));
    screen.presenter.focus_point(at(screen.now), middle);
    screen
}

pub(super) fn press(screen: &mut Screen, key: &str) {
    for down in [true, false] {
        screen.key(key, Modifiers::default(), down);
        screen.settle();
    }
}

/// The pixel of what is so far `above` the ground at a point of the map.
pub(super) fn pixel(screen: &Screen, spot: Vec2, above: i64) -> [u32; 2] {
    let pixel = screen
        .presenter
        .client()
        .pixel_of(at(screen.now), spot, above);
    pixel.expect("a place on the screen")
}

/// `aside` to the left of the way to the cursor, this far along it.
fn beside(along: f32, aside: f32) -> Polar {
    (along.hypot(aside), aside.atan2(along).to_degrees())
}

/// The hook takes who is within a hundred of its way.
#[test]
fn a_hook_is_aimed_along_a_lit_corridor_that_turns_with_the_cursor() {
    let film = Film::of("pudge_meat_hook");
    for cursor in [0, 1] {
        for along in [500.0, 750.0] {
            let lines = [100.0, -100.0].map(|side| film.has_line(cursor, beside(along, side)));
            let inside = [50.0, 0.0, -50.0].map(|side| film.is_lit(cursor, beside(along, side)));
            let outside = [180.0, -180.0].map(|side| {
                film.is_plain(
                    &film.aimed[cursor],
                    film.place(cursor, beside(along, side), 0),
                )
            });
            expect(
                (lines, inside, outside),
                Expected::contract(
                    "a green line on both sides of the way, the ground lit between them and no other",
                    ([true; 2], [true; 3], [true; 2]),
                ),
            );
        }
    }
}

/// It strikes 140 degrees of a circle.
#[test]
fn a_blow_is_aimed_by_the_wedge_it_strikes_within_the_ring_of_its_reach() {
    let film = Film::of("mars_gods_rebuke");
    for cursor in [0, 1] {
        let edges = [70.0, -70.0].map(|side| film.has_line(cursor, (400.0, side)));
        let inside = [45.0, 0.0, -45.0].map(|side| film.is_lit(cursor, (350.0, side)));
        let outside = [100.0, -100.0]
            .map(|side| film.is_plain(&film.aimed[cursor], film.place(cursor, (400.0, side), 0)));
        // The panel at the bottom covers the ring on the right.
        let ring = [90.0, 45.0, 0.0].map(|side| film.has_line(cursor, (575.0, side)));
        expect(
            (edges, inside, outside, ring),
            Expected::contract(
                "lines along its two edges, the ground lit between them, and the ring of its reach",
                ([true; 2], [true; 3], [true; 2], [true; 3]),
            ),
        );
    }
}

/// It covers a circle around the cursor, which build 7029 draws blue.
#[test]
fn an_eclipse_is_aimed_by_the_circle_it_covers_around_the_cursor() {
    let film = Film::of("obsidian_destroyer_sanity_eclipse");
    let [_, caster] = aim_places();
    let around = |cursor: usize, distance: f32, angle: f32| {
        let [x, y] = AIMED_AT[cursor];
        let [aside, up] = [angle.to_radians().cos(), angle.to_radians().sin()];
        let [aside, up] = [aside, up].map(|side| (side * distance).round() as i32);
        pixel(&film.screen, caster + Vec2::from_ints(x + aside, y + up), 0)
    };
    for cursor in [0, 1] {
        let ring = [150.0, 180.0, 210.0].map(|angle| {
            let gains = film.gains(&film.aimed[cursor], around(cursor, 550.0, angle), 8);
            gains
                .map(|[_, _, blue]| blue)
                .max()
                .is_some_and(|blue| blue > 25)
        });
        let outside = [225.0, 240.0]
            .map(|angle| film.is_plain(&film.aimed[cursor], around(cursor, 700.0, angle)));
        expect(
            (ring, outside),
            Expected::contract("a blue ring and nothing beyond", ([true; 3], [true; 2])),
        );
    }
}

#[test]
fn an_aim_that_is_called_off_leaves_nothing_on_the_ground() {
    let film = Film::of("mars_gods_rebuke");
    let places = [(400.0, 70.0), (350.0, 0.0), (575.0, 90.0)];
    let plain = places.map(|place| film.is_plain(&film.called_off, film.place(1, place, 0)));
    expect(
        plain,
        Expected::owner("the ground as it was before the key", [true; 3]),
    );
}

/// Ground-targeted AoE items (such as Starforge, 400-unit radius) project their blue ring cleanly
/// across both flat ground and sloped ramps without clipping, and clear on Escape.
#[test]
fn a_ground_targeted_item_shows_its_blue_circle_on_flat_and_sloped_ground() {
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_obsidian_destroyer");
    screen.act(Action::Setup(Cheat::AllVision { on: true }));
    let starforge = dotaoss_core::item_by_key("item_starforge").expect("item_starforge");
    screen.act(Action::Setup(Cheat::Item { item: starforge }));
    let settle = |screen: &mut Screen, name: &str| {
        for _ in 0..30 {
            screen.settle();
        }
        screen.save(name);
        screen.picture()
    };
    let check_spot = |screen: &mut Screen,
                      tag: &str,
                      focus: Vec2,
                      caster: Vec2,
                      cursor_at: Vec2,
                      angles: [f32; 4]| {
        screen.act(Action::Setup(Cheat::Teleport { at: caster }));
        screen.presenter.focus_point(at(screen.now), focus);
        screen.hand(Gesture::Move, ASIDE);
        let before = settle(screen, &format!("aim_item_starforge_{tag}_before"));
        press(screen, "KeyZ");
        let cursor_px = pixel(screen, cursor_at, 0);
        screen.hand(Gesture::Move, cursor_px);
        let aimed = settle(screen, &format!("aim_item_starforge_{tag}_aimed"));
        press(screen, "Escape");
        let cleared = settle(screen, &format!("aim_item_starforge_{tag}_cleared"));

        let before_ref = before.as_slice();
        let max_blue_gain = |picture: &[u8], [x, y]: [u32; 2], reach: u32| -> i32 {
            let mut best = i32::MIN;
            for row in y.saturating_sub(reach)..(y + reach + 1).min(SIZE[1]) {
                for col in x.saturating_sub(reach)..(x + reach + 1).min(SIZE[0]) {
                    let first = ((row * SIZE[0] + col) * 4) as usize;
                    best =
                        best.max(i32::from(picture[first + 2]) - i32::from(before_ref[first + 2]));
                }
            }
            best
        };
        let mean_blue_gain = |picture: &[u8], [x, y]: [u32; 2], reach: u32| -> i32 {
            let (mut sum, mut count) = (0_i32, 0_i32);
            for row in y.saturating_sub(reach)..(y + reach + 1).min(SIZE[1]) {
                for col in x.saturating_sub(reach)..(x + reach + 1).min(SIZE[0]) {
                    let first = ((row * SIZE[0] + col) * 4) as usize;
                    sum += i32::from(picture[first + 2]) - i32::from(before_ref[first + 2]);
                    count += 1;
                }
            }
            sum / count.max(1)
        };
        let ring_at = |angle: f32, dist: f32| {
            let [dx, dy] = [
                (angle.to_radians().cos() * dist).round() as i32,
                (angle.to_radians().sin() * dist).round() as i32,
            ];
            pixel(screen, cursor_at + Vec2::from_ints(dx, dy), 0)
        };
        let ring = angles.map(|angle| max_blue_gain(&aimed, ring_at(angle, 400.0), 10) > 25);
        let outside =
            [210.0, 240.0].map(|angle| mean_blue_gain(&aimed, ring_at(angle, 560.0), 4).abs() < 8);
        let gone = angles.map(|angle| mean_blue_gain(&cleared, ring_at(angle, 400.0), 4).abs() < 8);
        expect(
            (tag, ring, outside, gone),
            Expected::contract(
                "a 400-unit blue ring on flat and sloped ground, nothing outside, and cleared on Escape",
                (tag, [true; 4], [true; 2], [true; 4]),
            ),
        );
    };

    let [flat_focus, flat_caster] = aim_places();
    check_spot(
        &mut screen,
        "flat",
        flat_focus,
        flat_caster,
        flat_caster + Vec2::from_ints(360, 40),
        [45.0, 135.0, 225.0, 315.0],
    );
    let [rx, ry] = gemdota_testkit::capture::world_actors::on_map([-550, -550]);
    let ramp = Vec2::from_ints(rx, ry);
    check_spot(
        &mut screen,
        "ramp",
        ramp,
        ramp + Vec2::from_ints(-280, -80),
        ramp,
        [45.0, 135.0, 225.0, 315.0],
    );
}

fn peak_blue_gain(before: &[u8], after: &[u8], [px, py]: [u32; 2], reach: u32) -> i32 {
    let mut best = i32::MIN;
    for row in py.saturating_sub(reach)..(py + reach + 1).min(SIZE[1]) {
        for col in px.saturating_sub(reach)..(px + reach + 1).min(SIZE[0]) {
            let first = ((row * SIZE[0] + col) * 4) as usize;
            best = best.max(i32::from(after[first + 2]) - i32::from(before[first + 2]));
        }
    }
    best
}

fn ring_pixel(screen: &Screen, center: Vec2, dist: f32, angle: f32) -> [u32; 2] {
    let [dx, dy] = [
        (angle.to_radians().cos() * dist).round() as i32,
        (angle.to_radians().sin() * dist).round() as i32,
    ];
    pixel(screen, center + Vec2::from_ints(dx, dy), 0)
}

fn mean_blue_gain(before: &[u8], after: &[u8], [px, py]: [u32; 2], reach: u32) -> i32 {
    let (mut sum, mut count) = (0_i32, 0_i32);
    for row in py.saturating_sub(reach)..(py + reach + 1).min(SIZE[1]) {
        for col in px.saturating_sub(reach)..(px + reach + 1).min(SIZE[0]) {
            let first = ((row * SIZE[0] + col) * 4) as usize;
            sum += i32::from(after[first + 2]) - i32::from(before[first + 2]);
            count += 1;
        }
    }
    sum / count.max(1)
}

fn aim_key_pair(screen: &mut Screen, key: &str, center: Vec2) -> (Vec<u8>, Vec<u8>) {
    let settle_pic = |screen: &mut Screen| {
        for _ in 0..30 {
            screen.settle();
        }
        screen.picture()
    };
    screen.hand(Gesture::Move, ASIDE);
    let before = settle_pic(screen);
    press(screen, key);
    screen.hand(Gesture::Move, pixel(screen, center, 0));
    let aimed = settle_pic(screen);
    press(screen, "Escape");
    (before, aimed)
}

fn eclipse_ring_matches(
    screen: &Screen,
    pair: &(Vec<u8>, Vec<u8>),
    center: Vec2,
    radius: f32,
    angles: &[f32],
    present: bool,
) -> bool {
    angles.iter().all(|&angle| {
        let px = ring_pixel(screen, center, radius, angle);
        if present {
            peak_blue_gain(&pair.0, &pair.1, px, 8) > 25
        } else {
            mean_blue_gain(&pair.0, &pair.1, px, 3).abs() < 8
        }
    })
}

#[test]
fn aoe_bonus_widens_sanity_eclipse_aim_circle_to_match_growth() {
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_obsidian_destroyer");
    let gungir = dotaoss_core::item_by_key("item_gungir").expect("item_gungir");
    let bonus = dotaoss_core::item_def(gungir)
        .expect("def")
        .carried
        .aoe_bonus;
    let [_, caster] = aim_places();
    let [x, y] = AIMED_AT[0];
    let center = caster + Vec2::from_ints(x, y);
    let ring_angles = [150.0, 180.0, 210.0];
    let widened_radius = 550 + bonus;

    let base = aim_key_pair(&mut screen, "KeyR", center);
    let base_at_550 = eclipse_ring_matches(&screen, &base, center, 550.0, &ring_angles, true);
    let base_plain_at_wide = eclipse_ring_matches(
        &screen,
        &base,
        center,
        widened_radius as f32,
        &ring_angles,
        false,
    );

    screen.act(Action::Setup(Cheat::Item { item: gungir }));
    let wide = aim_key_pair(&mut screen, "KeyR", center);
    let snap = screen.presenter.match_snapshot(at(screen.now));
    let frame = snap.frame.as_ref().expect("match frame");
    let od = frame
        .units()
        .find(|u| u.observation().hero == Some(HeroId::OBSIDIAN_DESTROYER))
        .expect("obsidian destroyer");
    let eclipse = dotaoss_proto::AbilityId::from_key("obsidian_destroyer_sanity_eclipse")
        .expect("sanity eclipse");
    let growth_radius = frame
        .growth(od.observation().id)
        .width(
            dotaoss_proto::Inflictor::Ability(eclipse),
            "radius",
            Some(3),
        )
        .expect("eclipse radius")
        .to_int();

    let widened_ring = eclipse_ring_matches(
        &screen,
        &wide,
        center,
        widened_radius as f32,
        &ring_angles,
        true,
    );
    let outside_plain = eclipse_ring_matches(
        &screen,
        &wide,
        center,
        (widened_radius + 150) as f32,
        &[150.0, 210.0],
        false,
    );
    expect(
        (
            bonus > 0,
            growth_radius,
            base_at_550,
            base_plain_at_wide,
            widened_ring,
            outside_plain,
        ),
        Expected::contract(
            "carried AoE bonus widens Growth radius and moves the rendered Sanity's Eclipse aim circle out to match",
            (true, widened_radius, true, true, true, true),
        ),
    );
}

#[test]
fn aoe_bonus_widens_gem_aim_circle_to_match_growth() {
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_obsidian_destroyer");
    let gem = dotaoss_core::item_by_key("item_gem").expect("item_gem");
    let gungir = dotaoss_core::item_by_key("item_gungir").expect("item_gungir");
    let bonus = dotaoss_core::item_def(gungir)
        .expect("def")
        .carried
        .aoe_bonus;
    let [_, caster] = aim_places();
    let center = caster + Vec2::from_ints(500, 19);
    let ring_angles = [150.0, 180.0, 210.0];
    let widened_radius = 300 + bonus;

    screen.act(Action::Setup(Cheat::Item { item: gem }));
    let base = aim_key_pair(&mut screen, "KeyZ", center);
    let base_at_300 = eclipse_ring_matches(&screen, &base, center, 300.0, &ring_angles, true);
    let base_plain_at_wide = eclipse_ring_matches(
        &screen,
        &base,
        center,
        widened_radius as f32,
        &ring_angles,
        false,
    );

    screen.act(Action::Setup(Cheat::Item { item: gungir }));
    let wide = aim_key_pair(&mut screen, "KeyZ", center);
    let snap = screen.presenter.match_snapshot(at(screen.now));
    let frame = snap.frame.as_ref().expect("match frame");
    let od = frame
        .units()
        .find(|u| u.observation().hero == Some(HeroId::OBSIDIAN_DESTROYER))
        .expect("obsidian destroyer");
    let growth_radius = frame
        .growth(od.observation().id)
        .width(
            dotaoss_proto::Inflictor::Item(gem),
            "active_radius",
            Some(1),
        )
        .expect("gem active_radius")
        .to_int();

    let widened_ring = eclipse_ring_matches(
        &screen,
        &wide,
        center,
        widened_radius as f32,
        &ring_angles,
        true,
    );
    let outside_plain = eclipse_ring_matches(
        &screen,
        &wide,
        center,
        (widened_radius + 150) as f32,
        &[150.0, 210.0],
        false,
    );
    expect(
        (
            bonus > 0,
            growth_radius,
            base_at_300,
            base_plain_at_wide,
            widened_ring,
            outside_plain,
        ),
        Expected::contract(
            "carried AoE bonus widens Growth item width and moves the rendered Gem aim circle out to match",
            (true, widened_radius, true, true, true, true),
        ),
    );
}

#[test]
fn carried_gleipnir_aim_circle_matches_strike_radius_without_double_bonus() {
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_obsidian_destroyer");
    let gungir = dotaoss_core::item_by_key("item_gungir").expect("item_gungir");
    let bonus = dotaoss_core::item_def(gungir)
        .expect("def")
        .carried
        .aoe_bonus;
    let [_, caster] = aim_places();
    let [x, y] = AIMED_AT[0];
    let center = caster + Vec2::from_ints(x, y);
    let ring_angles = [150.0, 180.0, 210.0];

    screen.act(Action::Setup(Cheat::Item { item: gungir }));
    let aimed = aim_key_pair(&mut screen, "KeyZ", center);
    let snap = screen.presenter.match_snapshot(at(screen.now));
    let frame = snap.frame.as_ref().expect("match frame");
    let od = frame
        .units()
        .find(|u| u.observation().hero == Some(HeroId::OBSIDIAN_DESTROYER))
        .expect("obsidian destroyer");
    let growth_radius = frame
        .growth(od.observation().id)
        .width(dotaoss_proto::Inflictor::Item(gungir), "radius", Some(1))
        .expect("gleipnir radius")
        .to_int();

    let ring_at_400 = eclipse_ring_matches(&screen, &aimed, center, 400.0, &ring_angles, true);
    let nothing_at_460 = eclipse_ring_matches(
        &screen,
        &aimed,
        center,
        (400 + bonus) as f32,
        &ring_angles,
        false,
    );
    expect(
        (bonus, growth_radius, ring_at_400, nothing_at_460),
        Expected::contract(
            "carried Gleipnir widens its base radius once to 400 and renders its aim ring at 400 with nothing at 460",
            (60, 400, true, true),
        ),
    );
}

/// How much its splash covers around whoever the spell is aimed at.
const FINGER_SPLASH: f32 = 325.0;
/// How far an Observer Ward sees, and how far a Sentry Ward sees what is unseen.
const OBSERVER_REACH: f32 = 1600.0;
const SENTRY_REACH: f32 = 1050.0;

#[test]
fn a_spell_that_splashes_shows_its_circle_around_whom_it_is_aimed_at() {
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_lion");
    let scepter = dotaoss_core::item_by_key("item_ultimate_scepter").expect("a Scepter");
    screen.act(Action::Setup(Cheat::Item { item: scepter }));
    let [_, caster] = aim_places();
    screen.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::DRAGON_KNIGHT,
        enemy: true,
        at: caster + Vec2::from_ints(420, 60),
    }));
    screen.act(Action::Setup(Cheat::Teleport { at: caster }));
    let foe = {
        let seen = screen.presenter.match_snapshot(at(screen.now));
        let frame = seen.frame.as_ref().expect("a match is on");
        let mut units = frame.units();
        let foe = units.find(|unit| unit.observation().hero == Some(HeroId::DRAGON_KNIGHT));
        foe.expect("the enemy").position()
    };
    // On the side away from the hero, whose blows light the ground around them.
    let angles = [-60.0, -30.0, 0.0];
    let aimed = aim_key_pair(&mut screen, "KeyR", foe);
    press(&mut screen, "KeyR");
    screen.save("aim_lion_finger_of_death");
    press(&mut screen, "Escape");
    let beside_it = aim_key_pair(&mut screen, "KeyR", foe + Vec2::from_ints(800, 0));
    let has_ring = |pair: &(Vec<u8>, Vec<u8>), present| {
        eclipse_ring_matches(&screen, pair, foe, FINGER_SPLASH, &angles, present)
    };
    expect(
        (has_ring(&aimed, true), has_ring(&beside_it, false)),
        Expected::contract(
            "the circle is around the enemy under the cursor, and goes with the cursor",
            (true, true),
        ),
    );
}

#[test]
fn a_pair_of_wards_shows_how_far_the_one_that_is_next_sees() {
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_lion");
    for key in ["item_ward_observer", "item_ward_sentry"] {
        let item = dotaoss_core::item_by_key(key).expect(key);
        screen.act(Action::Setup(Cheat::Item { item }));
    }
    let [_, caster] = aim_places();
    let center = caster + Vec2::from_ints(-450, 0);
    // Trees and the panel of the demo stand over the rest of both.
    let [far, near] = [[8.0, 16.0, 24.0], [352.0, 344.0, 336.0]];
    let [observer, sentry] = ["observer", "sentry"].map(|kind| {
        let aimed = aim_key_pair(&mut screen, "KeyZ", center);
        press(&mut screen, "KeyZ");
        screen.save(&format!("aim_item_ward_dispenser_{kind}"));
        press(&mut screen, "Escape");
        screen.act(Action::SwitchWard(ItemSlot::of::<0>()));
        aimed
    });
    let ring = |aimed, reach, angles: [f32; 3], present| {
        eclipse_ring_matches(&screen, aimed, center, reach, &angles, present)
    };
    // The larger ring has fainter ones within it, one of them where the smaller would be.
    expect(
        [
            ring(&observer, OBSERVER_REACH, far, true),
            ring(&sentry, OBSERVER_REACH, far, false),
            ring(&sentry, SENTRY_REACH, near, true),
        ],
        Expected::contract(
            "a ring at 1600 for an Observer Ward, and none there but one at 1050 for a Sentry Ward",
            [true; 3],
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-037: the pointer over an ability draws no ring of its range"]
fn an_ability_under_the_pointer_draws_how_far_it_reaches() {
    use super::{
        duel::Duel,
        hud_heroes::{expect_that, hero, hover, texts},
    };
    let mut duel = Duel::alone(hero("ogre_magi"));
    hover(
        &mut duel.screen,
        &["abilities", "Ability0", "AbilityButton"],
    );
    let said = texts(duel.screen.ui(), &["Tooltips"])
        .join(" ")
        .to_ascii_lowercase();
    expect_that(
        &said,
        said.contains("fireblast"),
        "Fireblast tooltip is open",
    );
    let fireblast = dotaoss_core::ability_def(AbilityId::FIREBLAST).expect("Fireblast");
    let expected_range = fireblast.range as f32;
    let rings = duel.screen.effects("range_display");
    let drawn = duel.screen.drawn("range_display");
    let radii: Vec<f32> = rings.iter().map(|ring| ring.points[1][0]).collect();
    let matches_fireblast_range = radii
        .iter()
        .any(|&radius| (radius - expected_range).abs() <= 1.0);
    expect_that(
        (drawn, expected_range, &radii),
        drawn > 0 && matches_fireblast_range,
        "hovering Fireblast draws range_display at Fireblast's cast range from ability data",
    );
}
