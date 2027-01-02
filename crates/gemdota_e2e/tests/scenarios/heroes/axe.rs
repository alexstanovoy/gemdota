//! What Axe shows and sounds like, and how a Coup de Grace throws blood away from its striker.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{
    Cheat, CheatHp, CheatVitals, ControlKind, EntityId, HeroId, ModifierTicks, Target, Vec2,
};
use gemdota_engine::api::Action;
use gemdota_particles::CpIndex;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

const KILL_EFFECTS: [&str; 3] = [
    "axe_culling_blade_kill",
    "axe_culling_blade_boost",
    "axe_cullingblade_sprint_axe",
];
const DISARM_TICKS: u32 = 3_000;

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

fn disarm(duel: &mut Duel, target: Target) {
    duel.cheat(Cheat::Control {
        target,
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(DISARM_TICKS).expect("valid disarm ticks"),
    });
}

fn culling_duel(foe_hp: Option<i32>) -> (Duel, EntityId) {
    let mut duel = Duel::against(HeroId::AXE, HeroId::LINA, [170, 0]);
    let foe = duel.foe.expect("a foe");
    disarm(&mut duel, Target::None);
    disarm(&mut duel, Target::Unit(foe));
    if let Some(hp) = foe_hp {
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(CheatHp::new(hp).expect("valid hp")),
        });
    }
    duel.ticks(6);
    duel.screen.forget();
    (duel, foe)
}

#[test]
#[ignore = "red: GD-G02-001: a failing Culling Blade still draws kill effects"]
fn a_culling_blade_that_does_not_kill_shows_and_sounds_as_a_failure() {
    let (mut duel, foe) = culling_duel(None);
    duel.cast("axe_culling_blade", Aim::Foe);

    let mut failed_drawn = 0;
    let mut kill_seen = Vec::new();
    for _ in 0..30 {
        duel.ticks(1);
        failed_drawn = failed_drawn.max(duel.screen.drawn("axe_culling_blade.vpcf"));
        for &effect in &KILL_EFFECTS {
            if duel.screen.drawn(effect) > 0 {
                kill_seen.push(effect);
            }
        }
    }
    kill_seen.sort_unstable();
    kill_seen.dedup();

    let foe_alive = !duel
        .units(|unit| (unit.id == foe && unit.hp > 0).then_some(unit.id))
        .is_empty();
    expect(
        foe_alive,
        Expected::contract("Lina survives the failing Culling Blade", true),
    );
    duel.expect_heard(&[
        ("Hero_Axe.Culling_Blade_Fail", 1),
        ("Hero_Axe.Culling_Blade_Success", 0),
    ]);
    expect(
        (failed_drawn, failed_drawn > 0),
        Expected::contract("the failing blade effect is drawn", (failed_drawn, true)),
    );
    expect(
        kill_seen,
        Expected::contract(
            "no kill-only effect draws on a failing Culling Blade",
            Vec::<&str>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G02-006: Culling Blade speed boost ring draws around the victim instead of Axe and each boosted ally"]
fn a_culling_blade_that_kills_spreads_its_speed_around_axe_and_shows_no_failure() {
    let (mut duel, _) = culling_duel(Some(100));
    let ally = duel.summon(HeroId::CRYSTAL_MAIDEN, false, [-180, 0]);
    duel.friend = Some(ally);
    disarm(&mut duel, Target::Unit(ally));
    duel.ticks(6);
    duel.screen.forget();

    let own_pos = duel.read(duel.own(), |unit| unit.pos);
    let ally_pos = duel.read(ally, |unit| unit.pos);
    duel.cast("axe_culling_blade", Aim::Foe);

    let mut failed_drawn = false;
    let mut boost_rings: Vec<(i64, [f32; 3])> = Vec::new();
    for _ in 0..30 {
        duel.ticks(1);
        failed_drawn |= duel.screen.drawn("axe_culling_blade.vpcf") > 0;
        let mut matched = vec![false; boost_rings.len()];
        for effect in duel.screen.effects("axe_culling_blade_boost.vpcf") {
            if effect_drawn(&effect) > 0 {
                let spot = effect.points[1];
                if let Some(idx) =
                    boost_rings
                        .iter()
                        .enumerate()
                        .position(|(i, &(started, prev))| {
                            !matched[i]
                                && started == effect.started_micros
                                && (prev[0] - spot[0]).hypot(prev[1] - spot[1]) < 32.0
                        })
                {
                    matched[idx] = true;
                } else {
                    boost_rings.push((effect.started_micros, spot));
                    matched.push(true);
                }
            }
        }
    }

    duel.expect_heard(&[
        ("Hero_Axe.Culling_Blade_Success", 1),
        ("Hero_Axe.Culling_Blade_Fail", 0),
    ]);
    let rings_near_axe = boost_rings
        .iter()
        .filter(|&&(_, spot)| distance(spot, own_pos) < 60.0)
        .count();
    let rings_near_ally = boost_rings
        .iter()
        .filter(|&&(_, spot)| distance(spot, ally_pos) < 60.0)
        .count();
    expect(
        (
            failed_drawn,
            boost_rings.len(),
            [rings_near_axe, rings_near_ally],
        ),
        Expected::contract(
            "no failure burst draws, and exactly two boost rings draw: one around Axe, one around his nearby ally, and none around the victim",
            (false, 2, [1, 1]),
        ),
    );
}

#[test]
#[ignore = "red: GD-G02-014: Counter Helix proc raises no sound, axe trail, or spin animation"]
fn a_counter_helix_is_seen_and_heard() {
    let mut duel = Duel::against(HeroId::AXE, HeroId::SVEN, [150, 0]);
    let foe = duel.foe.expect("a foe");
    let own = duel.own();
    disarm(&mut duel, Target::None);
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    duel.cheat(Cheat::SetVitals {
        target: Target::Unit(foe),
        vitals: CheatVitals::Hp(CheatHp::new(max_hp).expect("valid hp")),
    });
    let own_max = duel.read(own, |unit| unit.max_hp);
    duel.cheat(Cheat::SetVitals {
        target: Target::Unit(own),
        vitals: CheatVitals::Hp(CheatHp::new(own_max).expect("valid hp")),
    });
    duel.ticks(6);
    duel.screen.forget();

    let whole = duel.read(foe, |unit| unit.hp);
    let mut prev_hp = whole;
    let mut damage_ticks = Vec::new();
    let mut trails = 0;
    let mut ripples = 0;
    let mut spun = false;

    for tick in 0..600 {
        if duel.screen.heard("Hero_Sven.Attack") >= 8 && !damage_ticks.is_empty() {
            break;
        }
        if tick % 90 == 0 {
            duel.cast("axe_berserkers_call", Aim::Nobody);
        }
        duel.ticks(1);
        let hp = duel.read(foe, |unit| unit.hp);
        if prev_hp - hp >= 100 {
            damage_ticks.push(duel.screen.tick());
        }
        prev_hp = hp;
        trails += usize::from(duel.screen.drawn("axe_attack_blur_counterhelix") > 0);
        ripples += usize::from(duel.screen.drawn("hero_axe/axe_counterhelix.vpcf") > 0);
        if duel
            .screen
            .presenter
            .client()
            .cast()
            .sequence(own)
            .is_some_and(|seq| seq.contains("helix"))
        {
            spun = true;
        }
    }

    let attacks = duel.screen.heard("Hero_Sven.Attack");
    let left = duel.read(foe, |unit| unit.hp);
    expect(
        (
            attacks >= 6,
            duel.screen.peak() > 0.05,
            !damage_ticks.is_empty(),
            left < whole - 100,
        ),
        Expected::contract(
            "Sven attacks at least six times and Counter Helix damages him",
            (true, true, true, true),
        ),
    );
    let sound_ticks = duel.screen.heard_at("Hero_Axe.CounterHelix");
    let heard_on_damage = !damage_ticks.is_empty()
        && damage_ticks.iter().all(|&dmg_tick| {
            sound_ticks
                .iter()
                .any(|&snd_tick| snd_tick.abs_diff(dmg_tick) <= 1)
        });
    expect(
        (heard_on_damage, trails > 0, ripples > 0, spun),
        Expected::contract(
            "Counter Helix sounds on its damage tick, draws its axe trail and ripple, and plays its spin",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-018: Coup de Grace impact leaves CP1 unset so blood sprays back toward Phantom Assassin"]
fn coup_de_grace_throws_the_blood_away_from_her() {
    let mut duel = Duel::against(HeroId::PHANTOM_ASSASSIN, HeroId::AXE, [300, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    duel.cast("phantom_assassin_stifling_dagger", Aim::Foe);
    duel.ticks(25);
    duel.screen.order(Action::Attack(Target::Unit(foe)));

    for _ in 0..400 {
        if duel.screen.heard("Hero_PhantomAssassin.CoupDeGrace") > 0 {
            break;
        }
        duel.ticks(1);
    }
    expect(
        (
            duel.screen.heard("Hero_PhantomAssassin.CoupDeGrace") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("Coup de Grace is heard aloud", (true, true)),
    );

    let cp1_index = CpIndex::new(1).expect("cp1");
    let mut drawn_crit = false;
    let mut cp1_pos_at_victim = false;
    let mut cp1_faces_attacker = false;
    let mut observed_cp1 = None;

    for _ in 0..12 {
        if duel.screen.drawn("phantom_assassin_crit_impact.vpcf") > 0 {
            drawn_crit = true;
        }
        let pa_pos = duel.read(own, |unit| unit.pos);
        let axe_pos = duel.read(foe, |unit| unit.pos);
        let to_attacker = [
            pa_pos.x.to_f32() - axe_pos.x.to_f32(),
            pa_pos.y.to_f32() - axe_pos.y.to_f32(),
        ];
        let norm = to_attacker[0].hypot(to_attacker[1]).max(1e-3);
        let dir = [to_attacker[0] / norm, to_attacker[1] / norm];

        for effect in duel.screen.presenter.client().live_effects() {
            if effect
                .tree
                .definition
                .path
                .ends_with("phantom_assassin_crit_impact.vpcf")
            {
                let cp1 = &effect.points[cp1_index];
                let pos = [cp1.pos.x, cp1.pos.y, cp1.pos.z];
                let fwd = [cp1.forward.x, cp1.forward.y, cp1.forward.z];
                observed_cp1 = Some((pos, fwd));
                if distance(pos, axe_pos) < 80.0 {
                    cp1_pos_at_victim = true;
                }
                if fwd[0] * dir[0] + fwd[1] * dir[1] > 0.5 {
                    cp1_faces_attacker = true;
                }
            }
        }
        duel.ticks(1);
    }

    expect(
        drawn_crit,
        Expected::contract("phantom_assassin_crit_impact is drawn", true),
    );
    expect(
        (cp1_pos_at_victim, cp1_faces_attacker, observed_cp1),
        Expected::contract(
            "CP1 sits on the victim facing the attacker so -X arterial blood sprays past the victim",
            (true, true, observed_cp1),
        ),
    );
}
