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

#[test]
fn death_prophet_casts_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::DEATH_PROPHET, HeroId::AXE, [450, 0]);
    duel.screen.order(Action::Hold);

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
        rest(&mut duel);
        let before = duel.screen.picture();
        duel.cast(ability, aim);
        let mut peak_drawn = 0;
        let mut peak_changed = 0;
        for tick in 1..=90 {
            duel.ticks(1);
            peak_drawn = peak_drawn.max(duel.screen.drawn(system));
            if [4, 12, 16, 24, 90].contains(&tick) {
                let now = duel.screen.picture();
                peak_changed =
                    peak_changed.max(changed_world_pixels(&before, &now, duel.screen.size));
            }
        }
        expect(
            (ability, peak_drawn > 20, peak_changed > 2_000),
            Expected::contract(
                "the spell draws its particle system visibly on screen",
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
    duel.cast("death_prophet_exorcism", Aim::Nobody);

    let mut checkpoints = Vec::new();
    let mut spots_by_check = Vec::new();
    for tick in 1..=120 {
        duel.ticks(1);
        if [45, 70, 120].contains(&tick) {
            let spirits: Vec<_> = duel
                .screen
                .effects("spirit_")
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
    let all_have_spirits = checkpoints.iter().all(|&count| count >= 8);
    let spirits_moved = spots_by_check.len() >= 2
        && !spots_by_check[0].is_empty()
        && spots_by_check[0] != spots_by_check[1];
    expect(
        (
            is_on,
            all_have_spirits,
            spirits_moved,
            duel.screen.heard("Hero_DeathProphet.Exorcism.Cast"),
            duel.screen.heard("Hero_DeathProphet.Exorcism"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Exorcism is active, its spirits draw and move across frames, and cast and loop both sound once",
            (true, true, true, 1, 1, true),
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
