//! What Death Prophet shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, HeroId, Target, UnitKind, Vec2};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

fn changed_world_pixels(before: &[u8], after: &[u8], [width, height]: [u32; 2]) -> usize {
    let (x0, x1) = (width / 6, width * 99 / 100);
    let (y0, y1) = (height / 18, height * 3 / 4);
    before
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
        .enumerate()
        .filter(|&(index, (a, b))| {
            let (x, y) = (index as u32 % width, index as u32 / width);
            (x0..x1).contains(&x)
                && (y0..y1).contains(&y)
                && (0..3).map(|c| u32::from(a[c].abs_diff(b[c]))).sum::<u32>() > 60
        })
        .count()
}

fn rest(duel: &mut Duel) {
    duel.cheat(Cheat::Refresh);
    if let Some(foe) = duel.foe {
        let max_hp = duel.read(foe, |unit| unit.max_hp);
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(CheatHp::new(max_hp).expect("valid hp")),
        });
    }
    duel.ticks(45);
    duel.screen.forget();
}

fn death_prophet_duel() -> Duel {
    let mut duel = Duel::against(HeroId::DEATH_PROPHET, HeroId::AXE, [450, 0]);
    duel.screen.order(Action::Hold);
    rest(&mut duel);
    duel
}

#[test]
fn death_prophet_casts_are_seen_and_heard() {
    let sample_ticks = [4usize, 12, 16, 24, 90];
    let idle_frames: Vec<Vec<u8>> = {
        let mut idle = death_prophet_duel();
        let mut frames = Vec::with_capacity(sample_ticks.len());
        for tick in 1..=90 {
            idle.ticks(1);
            if sample_ticks.contains(&tick) {
                frames.push(idle.screen.picture());
            }
        }
        frames
    };

    let casts = [
        (
            "death_prophet_carrion_swarm",
            Aim::UnderFoe,
            "death_prophet_carrion_swarm",
            "Hero_DeathProphet.CarrionSwarm",
        ),
        (
            "death_prophet_silence",
            Aim::UnderFoe,
            "death_prophet_silence",
            "Hero_DeathProphet.Silence",
        ),
        (
            "death_prophet_spirit_siphon",
            Aim::Foe,
            "death_prophet_spiritsiphon",
            "Hero_DeathProphet.SpiritSiphon.Cast",
        ),
    ];
    for (ability, aim, system, sound) in casts {
        let mut duel = death_prophet_duel();
        duel.cast(ability, aim);
        let mut peak_drawn = 0;
        let mut peak_changed = 0;
        let mut sample_idx = 0;
        for tick in 1..=90 {
            duel.ticks(1);
            peak_drawn = peak_drawn.max(duel.screen.drawn(system));
            if sample_ticks.contains(&tick) {
                let now = duel.screen.picture();
                peak_changed = peak_changed.max(changed_world_pixels(
                    &idle_frames[sample_idx],
                    &now,
                    duel.screen.size,
                ));
                sample_idx += 1;
            }
        }
        expect(
            (ability, peak_drawn > 20, peak_changed > 2_000),
            Expected::contract(
                "the spell draws its particle system visibly on screen relative to an identical no-cast baseline",
                (ability, true, true),
            ),
        );
        duel.expect_heard(&[(sound, 1)]);
    }
}

#[test]
#[ignore = "red: GD-G06-001: Exorcism draws none of its spirits and plays no looping howl"]
fn exorcism_shows_its_spirits_and_keeps_their_loop_going() {
    let mut duel = Duel::alone(HeroId::DEATH_PROPHET);
    duel.ticks(30);
    duel.screen.order(Action::Hold);
    duel.screen.forget();

    let own = duel.own();
    let rank = duel
        .read(own, |unit| {
            unit.abilities
                .iter()
                .find(|ability| ability.id.key() == Some("death_prophet_exorcism"))
                .and_then(|ability| ability.level)
        })
        .expect("Exorcism is learned");
    let spirits_value = dotaoss_core::ability_data("death_prophet_exorcism")
        .expect("Exorcism ability data")
        .value("spirits");
    let expected_spirits = spirits_value.levels[(rank as usize)
        .saturating_sub(1)
        .min(spirits_value.levels.len() - 1)]
    .int() as usize;

    duel.cast("death_prophet_exorcism", Aim::Nobody);

    let mut checkpoints = Vec::new();
    let mut spots_by_check = Vec::new();
    for tick in 1..=300 {
        duel.ticks(1);
        if [240, 270, 300].contains(&tick) {
            let spirits: Vec<_> = duel
                .screen
                .effects("death_prophet_spirit_model.vpcf")
                .into_iter()
                .filter(|effect| effect_drawn(effect) > 0)
                .collect();
            checkpoints.push(spirits.len());
            let positions: Vec<[i32; 2]> = spirits
                .iter()
                .map(|effect| [effect.points[0][0] as i32, effect.points[0][1] as i32])
                .collect();
            spots_by_check.push(positions);
        }
    }

    let is_on = duel.read(own, |unit| {
        unit.effects.iter().any(|effect| {
            dotaoss_core::effect_def(effect.id)
                .is_some_and(|def| def.key == "modifier_death_prophet_exorcism")
        })
    });
    let all_have_spirits = checkpoints.iter().all(|&count| count == expected_spirits);
    let spirits_moved = spots_by_check.len() >= 2
        && !spots_by_check[0].is_empty()
        && spots_by_check[0] != spots_by_check[1];
    expect(
        (
            is_on,
            expected_spirits,
            checkpoints,
            all_have_spirits,
            spirits_moved,
            duel.screen.heard("Hero_DeathProphet.Exorcism.Cast"),
            duel.screen.heard("Hero_DeathProphet.Exorcism"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Exorcism is active, all script-level spirits draw and move across frames, and cast and loop both sound once",
            (
                true,
                expected_spirits,
                vec![expected_spirits; 3],
                true,
                true,
                1,
                1,
                true,
            ),
        ),
    );

    let mut ended = false;
    let mut extra_ticks = 0usize;
    for _ in 0..130 {
        let still_on = duel.read(own, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_death_prophet_exorcism")
            })
        });
        if !still_on {
            ended = true;
            break;
        }
        duel.ticks(10);
        extra_ticks += 10;
    }
    // Wait past the 2.0 s (60-tick) stock volume_fade_out of Hero_DeathProphet.Exorcism.
    let fade_ticks = 75;
    duel.ticks(fade_ticks);
    duel.screen.forget();
    duel.ticks(30);
    let after_peak = duel.screen.peak();
    drop(duel);
    let no_cast_peak = {
        let mut idle = Duel::alone(HeroId::DEATH_PROPHET);
        idle.ticks(30);
        idle.screen.order(Action::Hold);
        idle.ticks(300 + extra_ticks + fade_ticks);
        idle.screen.forget();
        idle.ticks(30);
        idle.screen.peak()
    };
    expect(
        (
            ended,
            after_peak,
            no_cast_peak,
            after_peak <= no_cast_peak + 0.015,
        ),
        Expected::contract(
            "the Exorcism loop ends when modifier_death_prophet_exorcism ends",
            (true, after_peak, no_cast_peak, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-003: Witchcraft spirit attacks break building masonry off heroes"]
fn a_witchcraft_spirit_breaks_no_masonry_off_a_hero() {
    let mut duel = Duel::against(HeroId::DEATH_PROPHET, HeroId::AXE, [300, 0]);
    let foe = duel.foe.expect("a foe");
    let own_team = duel.read(duel.own(), |unit| unit.team);
    duel.screen.order(Action::Attack(Target::Unit(foe)));

    let mut hero_masonry = 0;
    for _ in 0..50 {
        duel.ticks(1);
        hero_masonry =
            hero_masonry.max(duel.screen.drawn("death_prophet_exorcism_attack_building"));
    }
    let hero_spirit_heard = duel.screen.heard("Hero_DeathProphet.Exorcism.Damage") > 0;
    let hero_loud = duel.screen.peak() > 0.05;

    let tower = duel
        .units(|unit| {
            (unit.kind == UnitKind::Tower && unit.team != own_team).then_some((unit.id, unit.pos))
        })
        .into_iter()
        .next()
        .expect("an enemy tower on the demo map");
    duel.cheat(Cheat::Teleport {
        at: tower.1 + Vec2::from_ints(-300, 0),
    });
    duel.ticks(4);
    duel.screen.presenter.center_on_hero(at(duel.screen.now));
    duel.ticks(4);
    duel.screen.order(Action::Attack(Target::Unit(tower.0)));
    let mut tower_masonry = 0;
    for _ in 0..50 {
        duel.ticks(1);
        tower_masonry =
            tower_masonry.max(duel.screen.drawn("death_prophet_exorcism_attack_building"));
    }

    expect(
        (
            hero_masonry,
            tower_masonry > 0,
            hero_spirit_heard,
            hero_loud,
        ),
        Expected::contract(
            "spirit blows break no masonry off Axe, do break masonry off a tower, and sound aloud",
            (0, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-015: Silence opens at cast time instead of where its projectile lands and leaves ground glow"]
fn a_silence_closes_where_its_missile_lands() {
    let mut duel = Duel::against(HeroId::DEATH_PROPHET, HeroId::AXE, [600, 0]);
    duel.screen.order(Action::Hold);
    let aimed = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);
    duel.cast("death_prophet_silence", Aim::UnderFoe);

    let mut opened = None;
    let mut opened_at_aim = false;
    let mut landed = None;
    let mut lingering_parent = false;
    for _ in 1..=70 {
        duel.ticks(1);
        let tick = duel.screen.tick();
        if landed.is_none() && duel.screen.heard("Hero_DeathProphet.Silence") > 0 {
            landed = Some(tick);
        }
        if opened.is_none() {
            for effect in duel.screen.effects("death_prophet_silence.vpcf") {
                if effect_drawn(&effect) > 0 {
                    opened = Some(tick);
                    opened_at_aim = distance(effect.points[0], aimed) < 64.0;
                    break;
                }
            }
        }
        if let Some(hit_tick) = landed
            && tick >= hit_tick + 24
            && !duel
                .screen
                .effects("death_prophet_silence_projectile_parent")
                .is_empty()
        {
            lingering_parent = true;
        }
    }

    let opened = opened.expect("the Silence sphere drew");
    let landed = landed.expect("Hero_DeathProphet.Silence sounded");
    expect(
        (
            opened.abs_diff(landed) <= 4,
            opened_at_aim,
            !lingering_parent,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Silence opens at the aim within four ticks of its landing sound, with no lingering projectile endcap",
            (true, true, true, true),
        ),
    );
}
