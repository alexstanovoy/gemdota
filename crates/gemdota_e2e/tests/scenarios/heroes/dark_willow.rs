//! What Dark Willow shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId, Vec2};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

const TERRORIZE: &str = "dark_willow_terrorize";

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

#[test]
#[ignore = "red: GD-G05-009: Cursed Crown plays neither its four countdown beats nor its stun sound"]
fn cursed_crown_is_heard_to_count_and_to_go_off() {
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [450, 0]);
    duel.cast("dark_willow_cursed_crown", Aim::Foe);

    let mut counter = 0;
    for _ in 0..160 {
        duel.ticks(1);
        counter = counter.max(duel.screen.drawn("dark_willow_leyconduit_start"));
    }

    expect(
        (counter > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "Cursed Crown counter draws over Axe and audio plays",
            (true, true),
        ),
    );
    let cast_ticks = duel.screen.heard_at("Hero_DarkWillow.Ley.Cast");
    expect(
        cast_ticks.len(),
        Expected::contract("Cursed Crown cast sounds once", 1),
    );
    let cast_tick = cast_ticks[0];
    let beats = duel.screen.heard_at("Hero_DarkWillow.Ley.Count");
    let stuns = duel.screen.heard_at("Hero_DarkWillow.Ley.Stun");
    let beats_on_time = beats.len() == 4
        && [30_u32, 60, 90, 120]
            .into_iter()
            .zip(&beats)
            .all(|(want, &tick)| tick.saturating_sub(cast_tick).abs_diff(want) <= 3);
    let stun_on_time = stuns.len() == 1 && stuns[0].saturating_sub(cast_tick).abs_diff(120) <= 3;
    expect(
        (beats.len(), beats_on_time, stuns.len(), stun_on_time),
        Expected::contract(
            "four countdown beats sound at 30, 60, 90, and 120 ticks and the stun sounds at 120 ticks",
            (4, true, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-014: Bramble Maze ground zones are not told, so only one center bramble draws instead of eight"]
fn bramble_maze_shows_each_of_its_eight_brambles() {
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [900, 400]);
    duel.cast("dark_willow_bramble_maze", Aim::Ground([400, 0]));
    duel.ticks(75);

    let mut spots: Vec<[i32; 2]> = duel
        .screen
        .effects("dark_willow_bramble_wraith")
        .into_iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .map(|effect| [effect.points[0][0] as i32, effect.points[0][1] as i32])
        .collect();
    spots.sort_unstable();
    spots.dedup();

    duel.expect_heard(&[("Hero_DarkWillow.Brambles.Cast", 1)]);
    expect(
        spots.len(),
        Expected::contract("all eight brambles draw at distinct positions", 8),
    );
}

#[test]
#[ignore = "red: GD-G05-013: Bedlam draws no orbiting wisp around Dark Willow"]
fn bedlam_shows_its_wisp_around_her() {
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [250, 0]);
    let own = duel.own();
    duel.cast("dark_willow_bedlam", Aim::Nobody);

    let mut offsets = Vec::new();
    for _ in 0..35 {
        duel.ticks(1);
        let hero = duel.read(own, |unit| unit.pos);
        for effect in duel.screen.effects("dark_willow_willowisp_ambient") {
            if effect_drawn(&effect) > 0 {
                let dx = effect.points[0][0] - hero.x.to_f32();
                let dy = effect.points[0][1] - hero.y.to_f32();
                offsets.push((dx, dy));
            }
        }
    }

    let worn = duel.read(own, |unit| {
        unit.effects.iter().any(|effect| {
            dotaoss_core::effect_def(effect.id)
                .is_some_and(|def| def.key == "modifier_dark_willow_bedlam")
        })
    });
    expect(
        worn,
        Expected::contract("Bedlam modifier is active on Dark Willow", true),
    );
    duel.expect_heard(&[("Hero_DarkWillow.WispStrike.Cast", 1)]);

    let in_ring = !offsets.is_empty()
        && offsets.iter().all(|&(dx, dy)| {
            let r = dx.hypot(dy);
            (80.0..=260.0).contains(&r)
        });
    let starts_west = offsets.first().is_some_and(|&(dx, _)| dx < 0.0);
    let clockwise = offsets.windows(2).any(|pair| {
        let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
        x0 * y1 - y0 * x1 < -100.0
    });
    expect(
        (!offsets.is_empty(), in_ring, starts_west, clockwise),
        Expected::contract(
            "the Bedlam wisp draws in orbit around her, starting west and circling clockwise",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-017: Terrorize draws neither its channel wisp near Dark Willow nor its marker at the aim during wind-up"]
fn terrorize_shows_its_wisp_while_she_casts_it() {
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [700, 0]);
    let own_pos = duel.read(duel.own(), |unit| unit.pos);
    let aimed = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);
    duel.cast(TERRORIZE, Aim::UnderFoe);

    let mut wisp_near_her = false;
    let mut marker_at_aim = false;
    for _ in 0..24 {
        duel.ticks(1);
        for effect in duel.screen.effects("dark_willow_wisp_spell_channel") {
            if effect_drawn(&effect) > 0 && distance(effect.points[0], own_pos) < 300.0 {
                wisp_near_her = true;
            }
        }
        for effect in duel.screen.effects("dark_willow_wisp_spell_marker") {
            if effect_drawn(&effect) > 0 && distance(effect.points[0], aimed) < 80.0 {
                marker_at_aim = true;
            }
        }
    }

    duel.expect_heard(&[("Hero_DarkWillow.Fear.Cast", 1)]);
    expect(
        (wisp_near_her, marker_at_aim),
        Expected::contract(
            "the wisp draws near Dark Willow and the spell marker draws at the aim while casting",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-018: a second Terrorize places its wind-up marker at the first cast's aim instead of the new aim"]
fn a_second_terrorize_shows_its_wisp_where_it_is_aimed_now() {
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [900, 300]);
    duel.cast(TERRORIZE, Aim::Ground([500, 0]));
    duel.ticks(120);
    duel.cheat(Cheat::Refresh);
    duel.ticks(10);
    duel.screen.forget();

    let second_offset = [-500, 0];
    let second_aim = duel.read(duel.own(), |unit| unit.pos)
        + Vec2::from_ints(second_offset[0], second_offset[1]);
    duel.cast(TERRORIZE, Aim::Ground(second_offset));

    let expected_spot = [second_aim.x.to_int(), second_aim.y.to_int()];
    let mut marker_spots = Vec::new();
    for _ in 0..24 {
        duel.ticks(1);
        for effect in duel.screen.effects("dark_willow_wisp_spell_marker") {
            if effect_drawn(&effect) > 0 {
                marker_spots.push([
                    effect.points[0][0].round() as i32,
                    effect.points[0][1].round() as i32,
                ]);
            }
        }
    }
    marker_spots.sort_unstable();
    marker_spots.dedup();

    duel.expect_heard(&[("Hero_DarkWillow.Fear.Cast", 1)]);
    expect(
        marker_spots,
        Expected::contract(
            "dark_willow_wisp_spell_marker draws only at the exact second Terrorize aim and never at the old aim",
            vec![expected_spot],
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-016: Terrorize fears enemies without playing Hero_DarkWillow.Fear.Target"]
fn terrorize_is_heard_as_it_frightens_a_foe() {
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [500, 0]);
    duel.cast(TERRORIZE, Aim::UnderFoe);

    let mut debuff = 0;
    for _ in 0..75 {
        duel.ticks(1);
        debuff = debuff.max(duel.screen.drawn("dark_willow_wisp_spell_debuff"));
    }

    expect(
        (debuff > 0, duel.screen.peak() > 0.05),
        Expected::contract("Terrorize fear debuff draws and audio plays", (true, true)),
    );
    let heard = duel.screen.heard("Hero_DarkWillow.Fear.Target");
    expect(
        (heard, heard >= 1),
        Expected::contract(
            "Hero_DarkWillow.Fear.Target sounds when Axe is feared",
            (heard, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G05-021: Bramble Maze brambles play neither Bramble.Spawn nor BrambleLoop"]
fn bramble_maze_is_heard_to_grow_and_to_stand() {
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [900, 400]);
    duel.cast("dark_willow_bramble_maze", Aim::Ground([400, 0]));
    duel.ticks(75);

    expect(
        duel.screen.drawn("dark_willow_bramble_wraith") > 0,
        Expected::contract("at least one bramble draws", true),
    );
    duel.expect_heard(&[
        ("Hero_DarkWillow.Brambles.Cast", 1),
        ("Hero_DarkWillow.Bramble.Spawn", 8),
        ("Hero_DarkWillow.BrambleLoop", 8),
    ]);
}

#[test]
#[ignore = "red: GD-G05-022: the Terrorize wisp plays no Hero_DarkWillow.Fear.Wisp hum"]
fn the_wisp_of_terrorize_hums_as_it_waits() {
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [500, 0]);
    duel.cast(TERRORIZE, Aim::UnderFoe);

    let mut drawn = 0;
    for _ in 0..60 {
        duel.ticks(1);
        drawn = drawn.max(duel.screen.drawn("dark_willow_wisp_spell"));
    }

    expect(
        drawn > 0,
        Expected::contract("the Terrorize wisp effect draws", true),
    );
    duel.expect_heard(&[
        ("Hero_DarkWillow.Fear.Cast", 1),
        ("Hero_DarkWillow.Fear.Wisp", 1),
    ]);
}

#[test]
fn shadow_realm_is_seen_and_heard() {
    let mut duel = Duel::against(HeroId::DARK_WILLOW, HeroId::AXE, [1500, 0]);
    duel.cast("dark_willow_shadow_realm", Aim::Nobody);
    let mut drawn = 0;
    for _ in 0..90 {
        duel.ticks(1);
        drawn = drawn.max(duel.screen.drawn("dark_willow_shadow_realm"));
    }
    expect(
        (drawn, drawn > 50),
        Expected::contract("Shadow Realm draws around Dark Willow", (drawn, true)),
    );
    duel.expect_heard(&[("Hero_DarkWillow.Shadow_Realm", 1)]);
}
