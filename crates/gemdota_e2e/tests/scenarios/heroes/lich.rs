//! What Lich shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, UnitView, Vec2};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

const ON_IT: f32 = 100.0;

fn against_axe(away: i32) -> Duel {
    let mut duel = Duel::against(HeroId::LICH, HeroId::AXE, [away, 0]);
    let own = duel.own();
    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(9000).expect("valid disarm ticks"),
    });
    duel.cheat(Cheat::Invulnerable { on: true });
    duel.ticks(6);
    duel.screen.forget();
    duel
}

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn apart(point: [f32; 3], unit: &UnitView) -> f32 {
    let dx = point[0] - unit.pos.x.to_f32();
    let dy = point[1] - unit.pos.y.to_f32();
    (dx * dx + dy * dy).sqrt()
}

fn watch_started(duel: &mut Duel, file: &str, ticks: usize) -> Vec<EffectSnapshot> {
    let mut seen: BTreeMap<(i64, usize), EffectSnapshot> = BTreeMap::new();
    for _ in 0..ticks {
        duel.ticks(1);
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects(file) {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let key = (effect.started_micros, *turn);
            let best = seen.entry(key).or_insert_with(|| effect.clone());
            if drawn(&effect) > drawn(best) {
                *best = effect;
            }
        }
    }
    seen.into_values().collect()
}

#[test]
#[ignore = "red: GD-G11-019: Frost Shield pulse beat sound and repeated damage wave never fire"]
fn each_beat_of_a_frost_shield_is_seen_and_heard() {
    let mut duel = against_axe(300);
    let ally = duel.summon(HeroId::LINA, false, [0, 250]);
    duel.friend = Some(ally);
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("lich_frost_shield", Aim::Friend);
    let mut shields: BTreeMap<(i64, usize), EffectSnapshot> = BTreeMap::new();
    let mut waves: BTreeMap<(i64, usize), EffectSnapshot> = BTreeMap::new();
    for _ in 0..195 {
        duel.ticks(1);
        for (file, map) in [
            ("/lich_ice_age.vpcf", &mut shields),
            ("/lich_ice_age_dmg.vpcf", &mut waves),
        ] {
            let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
            for effect in duel.screen.effects(file) {
                let turn = turns.entry(effect.started_micros).or_default();
                *turn += 1;
                let key = (effect.started_micros, *turn);
                let best = map.entry(key).or_insert_with(|| effect.clone());
                if drawn(&effect) > drawn(best) {
                    *best = effect;
                }
            }
        }
    }
    expect(
        shields.len(),
        Expected::contract("one Frost Shield stands on the ally", 1),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Lich.IceAge.Damage") > 0,
        ),
        Expected::contract("Frost Shield damage is heard aloud", (true, true)),
    );
    let beats = duel.screen.heard("Hero_Lich.IceAge.Tick");
    let wave_count = waves.values().filter(|wave| drawn(wave) > 0).count();
    expect(
        (
            beats,
            wave_count,
            (5..=6).contains(&beats) && (5..=6).contains(&wave_count),
        ),
        Expected::contract(
            "five to six pulse beats are heard and draw a damage wave each second",
            (beats, wave_count, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-004: Chain Frost ball flies unseen and impact sounds are missing"]
fn each_blow_of_chain_frost_is_seen_and_heard() {
    let mut duel = against_axe(450);
    let foe = duel.foe.expect("a foe");
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    let creep_spot = duel.read(foe, |unit| unit.pos) + Vec2::from_ints(120, 0);
    duel.cheat(Cheat::CreateCreeps {
        enemy: true,
        at: creep_spot,
    });
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("lich_chain_frost", Aim::Foe);
    let mut ball_drawn = 0;
    let mut blows: BTreeMap<(i64, usize), EffectSnapshot> = BTreeMap::new();
    for _ in 0..90 {
        duel.ticks(1);
        ball_drawn = ball_drawn.max(duel.screen.drawn("/lich_chain_frost.vpcf"));
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects("/lich_chain_frost_frostbound.vpcf") {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let key = (effect.started_micros, *turn);
            let best = blows.entry(key).or_insert_with(|| effect.clone());
            if drawn(&effect) > drawn(best) {
                *best = effect;
            }
        }
    }
    expect(
        !blows.is_empty(),
        Expected::contract("Chain Frost freezes whom it strikes", true),
    );
    expect(
        duel.read(foe, |unit| unit.hp) < max_hp,
        Expected::contract("Chain Frost damages the enemy hero", true),
    );
    duel.expect_heard(&[("Hero_Lich.ChainFrost", 1)]);
    let hero_hits = duel.screen.heard("Hero_Lich.ChainFrostImpact.Hero");
    let creep_hits = duel.screen.heard("Hero_Lich.ChainFrostImpact.Creep");
    expect(
        (
            hero_hits > 0,
            creep_hits > 0,
            hero_hits + creep_hits >= blows.len(),
            ball_drawn > 0,
        ),
        Expected::contract(
            "Chain Frost ball is drawn in flight and every hero and creep impact is heard",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-001: Frost Nova bursts on Lich instead of its target"]
fn frost_nova_bursts_on_its_target_where_it_is_heard() {
    let mut duel = against_axe(450);
    let foe = duel.foe.expect("a foe");
    let enemy = duel.read(foe, |unit| unit.clone());
    duel.cast("lich_frost_nova", Aim::Foe);
    let bursts = watch_started(&mut duel, "/lich_frost_nova.vpcf", 30);
    duel.expect_heard(&[("Ability.FrostNova", 1)]);
    expect(bursts.len(), Expected::contract("one Frost Nova burst", 1));
    let burst_drawn = drawn(&bursts[0]);
    expect(
        (burst_drawn, burst_drawn > 20),
        Expected::contract("Frost Nova draws its burst", (burst_drawn, true)),
    );
    let off = apart(bursts[0].points[0], &enemy);
    expect(
        (off, off < ON_IT),
        Expected::contract("Frost Nova bursts on its target", (off, true)),
    );
}

#[test]
fn lich_is_seen_and_heard_to_shield_himself() {
    let mut duel = against_axe(300);
    duel.cheat(Cheat::Invulnerable { on: false });
    duel.ticks(3);
    duel.screen.forget();
    duel.cast("lich_frost_shield", Aim::Own);
    let shields = watch_started(&mut duel, "/lich_ice_age.vpcf", 30);
    expect(
        duel.screen.heard("General.Cancel"),
        Expected::contract("self-cast Frost Shield is not refused", 0),
    );
    expect(
        shields.len(),
        Expected::contract("Frost Shield is drawn on Lich", 1),
    );
    expect(
        drawn(&shields[0]) > 0,
        Expected::contract("Frost Shield draws particles", true),
    );
    duel.expect_heard(&[("Hero_Lich.IceAge", 1)]);
}

#[test]
#[ignore = "red: GD-G11-028: Ice Spire slow tether anchors to Lich instead of the spire"]
fn whom_an_ice_spire_slows_is_tied_to_the_spire() {
    let mut duel = against_axe(450);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("lich_ice_spire", Aim::Ground([450, 300]));
    let mut ties: BTreeMap<(i64, usize), EffectSnapshot> = BTreeMap::new();
    let mut tie_whole = 0;
    for _ in 0..60 {
        duel.ticks(1);
        tie_whole = tie_whole.max(duel.screen.drawn_whole("/lich_ice_spire_debuff.vpcf"));
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects("/lich_ice_spire_debuff.vpcf") {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let key = (effect.started_micros, *turn);
            let best = ties.entry(key).or_insert_with(|| effect.clone());
            if drawn(&effect) > drawn(best) {
                *best = effect;
            }
        }
    }
    duel.expect_heard(&[("Hero_Lich.IceSpire", 1)]);
    let tie = ties.values().next().expect("a tether to the slowed enemy");
    expect(
        drawn(tie) > 0,
        Expected::contract("the Ice Spire slow tether is drawn", true),
    );
    let spire = duel
        .units(|unit| {
            (unit.template.and_then(|template| template.key()) == Some("npc_dota_lich_ice_spire"))
                .then(|| unit.clone())
        })
        .pop()
        .expect("an Ice Spire in view");
    let off = apart(tie.points[1], &spire);
    expect(
        (off, off < ON_IT),
        Expected::contract("the tether ends at the Ice Spire", (off, true)),
    );
    expect(
        tie_whole > 0,
        Expected::contract("the Ice Spire tether renders whole", true),
    );
}

#[test]
fn lich_is_seen_and_heard_to_gaze_at_an_enemy() {
    let mut duel = against_axe(400);
    let foe = duel.foe.expect("a foe");
    let enemy = duel.read(foe, |unit| unit.clone());
    duel.cast("lich_sinister_gaze", Aim::Foe);
    let gazes = watch_started(&mut duel, "/lich_gaze.vpcf", 18);
    expect(
        gazes
            .iter()
            .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &enemy) < 120.0),
        Expected::contract("Sinister Gaze is drawn on the enemy", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Lich.SinisterGaze.Cast") > 0,
            duel.screen.heard("Hero_Lich.SinisterGaze.Target") > 0,
        ),
        Expected::contract(
            "Sinister Gaze cast and target sounds are heard aloud",
            (true, true, true),
        ),
    );

    duel.ticks(90);
    duel.screen.forget();
    duel.cheat(Cheat::Invulnerable { on: false });
    duel.cheat(Cheat::Suicide);
    duel.ticks(40);
    expect(
        duel.screen.presenter.client().cast().active_corpse_count(),
        Expected::contract("Lich leaves a corpse on death", 1),
    );
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("Lich's death is heard aloud", true),
    );
}
