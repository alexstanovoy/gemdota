//! What Gyrocopter shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Vec2};
use gemdota_audio::Decision;
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

struct Seen {
    tick: u32,
    mark: u32,
    burst: u32,
    fuse: Option<[f32; 3]>,
    missile: Option<[f32; 2]>,
    ground_z: Option<f32>,
}

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn clear_unheard(duel: &mut Duel) {
    let _ = duel.screen.presenter.client_mut().take_unheard();
}

#[track_caller]
fn expect_no_dropped_sounds(duel: &mut Duel) {
    let dropped: Vec<String> = duel
        .screen
        .presenter
        .client_mut()
        .take_unheard()
        .into_iter()
        .filter(|missed| {
            if missed.why == Decision::Repeat {
                return false;
            }
            let why = format!("{:?}", missed.why);
            !["calc_distant_dsp", "Hero_Axe.Footsteps.Automaton"]
                .iter()
                .any(|known| why.contains(known))
        })
        .map(|missed| format!("{} {:?}", missed.event, missed.why))
        .collect();
    expect(
        dropped,
        Expected::contract("no stock sound is dropped", Vec::<String>::new()),
    );
}

/// Counts changed pixels and changed orange rim pixels inside the Call Down target ring while
/// excluding both Gyrocopter's and Axe's bodies.
fn call_down_zone_pixels(
    idle: &[u8],
    cast: &[u8],
    [width, height]: [u32; 2],
    target_px: [u32; 2],
    caster_px: [u32; 2],
    radius: i32,
) -> (usize, usize) {
    let [tx, ty] = [target_px[0] as i32, target_px[1] as i32];
    let [cx, cy] = [caster_px[0] as i32, caster_px[1] as i32];
    let x0 = (tx - radius).max(0) as u32;
    let x1 = (tx + radius).min(width as i32) as u32;
    let y0 = (ty - radius).max(0) as u32;
    let y1 = (ty + radius).min(height as i32) as u32;
    let mut changed = 0usize;
    let mut orange = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let td2 = (x as i32 - tx).pow(2) + (y as i32 - ty).pow(2);
            if td2 > radius * radius || td2 < 80 * 80 {
                continue;
            }
            let cd2 = (x as i32 - cx).pow(2) + (y as i32 - cy).pow(2);
            if cd2 < 130 * 130 {
                continue;
            }
            let idx = 4 * (y as usize * width as usize + x as usize);
            if (0..3).any(|c| cast[idx + c].abs_diff(idle[idx + c]) > 24) {
                changed += 1;
            }
            let [r, g, b] = [cast[idx], cast[idx + 1], cast[idx + 2]];
            let diff: u32 = (0..3)
                .map(|c| u32::from(cast[idx + c].abs_diff(idle[idx + c])))
                .sum();
            if diff > 40
                && r >= 170
                && (25..=170).contains(&g)
                && b < 70
                && r.saturating_sub(g) > 60
                && r.saturating_sub(b) > 90
            {
                orange += 1;
            }
        }
    }
    (changed, orange)
}

fn against_still_axe(away: [i32; 2]) -> Duel {
    let mut duel = Duel::alone(HeroId::GYROCOPTER);
    let foe = duel.summon(HeroId::AXE, true, away);
    duel.foe = Some(foe);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3_000).expect("valid ticks"),
    });
    duel.screen.order(Action::Hold);
    duel.ticks(30);
    duel.screen.forget();
    clear_unheard(&mut duel);
    duel
}

fn see_missile(duel: &Duel) -> Seen {
    let fuse = duel
        .screen
        .effects("gyro_homing_missile_fuse")
        .into_iter()
        .find(|effect| effect_drawn(effect) > 0)
        .map(|effect| effect.points[0]);
    let missile_pos = duel
        .units(|unit| {
            unit.template
                .and_then(|template| template.key())
                .filter(|key| key.contains("homing_missile"))
                .map(|_| unit.pos)
        })
        .into_iter()
        .next();
    let ground_z = missile_pos.map(|pos| {
        duel.screen
            .presenter
            .client()
            .terrain()
            .height_at(pos)
            .to_f32()
    });
    Seen {
        tick: duel.screen.tick(),
        mark: duel.screen.drawn("gyro_guided_missile_target"),
        burst: duel.screen.drawn("gyro_guided_missile_explosion"),
        fuse,
        missile: missile_pos.map(|pos| [pos.x.to_f32(), pos.y.to_f32()]),
        ground_z,
    }
}

fn send_missile() -> (Vec<Seen>, u32) {
    let mut duel = against_still_axe([400, 0]);
    duel.cast("gyrocopter_homing_missile", Aim::Foe);
    let mut seen = Vec::with_capacity(165);
    for _ in 0..165 {
        duel.ticks(1);
        seen.push(see_missile(&duel));
    }
    let hits = duel.screen.heard_at("Hero_Gyrocopter.HomingMissile.Target");
    expect(
        (hits.len(), duel.screen.peak() > 0.05),
        Expected::contract("Homing Missile hits Axe once aloud", (1, true)),
    );
    expect_no_dropped_sounds(&mut duel);
    (seen, hits[0])
}

#[test]
#[ignore = "red: GD-G08-006: Homing Missile crosshair lingers long after the missile hits"]
fn gyrocopter_homing_missile_mark_goes_with_its_hit() {
    let (seen, hit) = send_missile();
    let last = seen
        .iter()
        .filter(|frame| frame.mark > 0)
        .map(|frame| frame.tick)
        .max()
        .expect("a crosshair drew over Axe");
    expect(
        (hit, last, last < hit + 30),
        Expected::contract(
            "the Homing Missile crosshair disappears within 30 ticks of impact",
            (hit, last, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-007: Homing Missile explosion does not draw at hit time"]
fn gyrocopter_homing_missile_bursts_as_it_hits() {
    let (seen, hit) = send_missile();
    let burst: Vec<u32> = seen
        .iter()
        .filter(|frame| frame.tick.abs_diff(hit) < 12)
        .map(|frame| frame.burst)
        .collect();
    let exploded = burst.iter().any(|&drawn| drawn > 0);
    expect(
        (exploded, &burst),
        Expected::contract(
            "gyro_guided_missile_explosion draws within 12 ticks of impact",
            (true, &burst),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-008: Homing Missile fuse draws on the target and at ground height instead of the missile's tail"]
fn gyrocopter_homing_missile_fuse_burns_on_the_missile() {
    let (seen, _) = send_missile();
    let pairs: Vec<([f32; 3], [f32; 2], f32)> = seen
        .iter()
        .filter_map(|frame| Some((frame.fuse?, frame.missile?, frame.ground_z?)))
        .collect();
    expect(
        !pairs.is_empty(),
        Expected::contract("the missile and its fuse sparks appear together", true),
    );
    let widest = pairs
        .iter()
        .map(|(fuse, missile, _)| (fuse[0] - missile[0]).hypot(fuse[1] - missile[1]))
        .fold(0.0_f32, f32::max);
    let min_above_ground = pairs
        .iter()
        .map(|(fuse, _, ground_z)| fuse[2] - *ground_z)
        .fold(f32::INFINITY, f32::min);
    expect(
        (
            widest,
            widest < 120.0,
            min_above_ground,
            min_above_ground > 80.0,
        ),
        Expected::contract(
            "fuse sparks stay within 120 units of the missile and continuously elevated at its tail above ground",
            (widest, true, min_above_ground, true),
        ),
    );
}

#[test]
fn gyrocopter_dies_in_an_explosion() {
    let mut duel = Duel::alone(HeroId::GYROCOPTER);
    duel.ticks(30);
    duel.screen.forget();
    clear_unheard(&mut duel);

    duel.cheat(Cheat::Suicide);
    let mut bursts = 0;
    for _ in 0..70 {
        duel.ticks(1);
        bursts = bursts.max(duel.screen.drawn("gyro_death"));
    }

    expect(
        (
            bursts > 0,
            duel.screen.heard("Hero_Gyrocopter.Death") >= 1,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Gyrocopter dies in a drawn explosion and sounds aloud",
            (true, true, true),
        ),
    );
    expect_no_dropped_sounds(&mut duel);
}

#[test]
fn gyrocopter_rockets_and_flak_are_seen_and_heard() {
    let mut duel = against_still_axe([300, 0]);
    let foe = duel.foe.expect("a foe");

    duel.cast("gyrocopter_rocket_barrage", Aim::Nobody);
    let mut rockets = 0;
    for _ in 0..40 {
        duel.ticks(1);
        rockets = rockets.max(duel.screen.drawn("gyro_rocket_barrage"));
    }

    duel.cast("gyrocopter_flak_cannon", Aim::Nobody);
    duel.ticks(5);
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut flak = 0;
    for _ in 0..70 {
        duel.ticks(1);
        flak = flak.max(duel.screen.drawn("gyro_flak_cannon_overhead"));
    }

    expect(
        (
            rockets > 0,
            flak > 0,
            duel.screen.heard("Hero_Gyrocopter.FlackCannon") >= 1,
        ),
        Expected::contract(
            "Rocket Barrage and Flak Cannon both draw and Flak Cannon fires aloud",
            (true, true, true),
        ),
    );
    duel.expect_heard(&[
        ("Hero_Gyrocopter.Rocket_Barrage", 1),
        ("Hero_Gyrocopter.FlackCannon.Activate", 1),
    ]);
    expect_no_dropped_sounds(&mut duel);
}

#[test]
#[ignore = "red: GD-G08-001: Call Down draws only the first of its three strikes and lacks its orange marker rim"]
fn gyrocopter_call_down_shows_each_of_its_strikes() {
    let idle_at_35 = {
        let mut idle = against_still_axe([350, 0]);
        idle.ticks(35);
        idle.screen.picture()
    };

    let mut duel = against_still_axe([350, 0]);
    let origin = duel.read(duel.own(), |unit| unit.pos);
    let first_aim = origin + Vec2::from_ints(350, 0);

    duel.cast("gyrocopter_call_down", Aim::Ground([350, 0]));
    let mut first_phase_markers = 0;
    let mut changed_in_zone = 0;
    let mut orange_rim = 0;
    let mut struck = Vec::new();
    for phase in 0..4 {
        for step in 1..=35 {
            duel.ticks(1);
            if phase == 0 {
                first_phase_markers =
                    first_phase_markers.max(duel.screen.drawn("gyro_calldown_marker"));
                if step == 35
                    && let (Some(target_px), Some(caster_px)) = (
                        duel.screen
                            .presenter
                            .client()
                            .pixel_of(at(duel.screen.now), first_aim, 0),
                        duel.screen
                            .presenter
                            .client()
                            .pixel_of(at(duel.screen.now), origin, 0),
                    )
                {
                    let now = duel.screen.picture();
                    let (changed, orange) = call_down_zone_pixels(
                        &idle_at_35,
                        &now,
                        duel.screen.size,
                        target_px,
                        caster_px,
                        360,
                    );
                    changed_in_zone = changed;
                    orange_rim = orange;
                }
            }
        }
        for effect in duel.screen.effects("gyro_calldown") {
            if effect_drawn(&effect) > 0 {
                struck.push(effect.points);
            }
        }
    }

    expect(
        (first_phase_markers > 0, changed_in_zone > 1_000),
        Expected::contract(
            "Call Down draws its initial marker and changes the Call Down target area relative to idle",
            (true, true),
        ),
    );
    duel.expect_heard(&[("Hero_Gyrocopter.CallDown.Fire", 3)]);
    expect_no_dropped_sounds(&mut duel);

    let mut places: Vec<i32> = struck.iter().map(|points| points[0][0] as i32).collect();
    places.extend(struck.iter().map(|points| points[1][0] as i32));
    let strikes = (0..3)
        .filter(|strike| {
            let wanted = (origin.x.to_f32() + (350 + 500 * strike) as f32) as i32;
            places.iter().any(|place| place.abs_diff(wanted) < 60)
        })
        .count();
    expect(
        (strikes, orange_rim, orange_rim > 200),
        Expected::contract(
            "all three Call Down strikes draw at their spots and the marker rim shows orange after tick 15",
            (3, orange_rim, true),
        ),
    );
}
