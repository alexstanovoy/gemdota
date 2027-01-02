//! What Lich shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, UnitView, Vec2};
use gemdota_audio::{Book, Cast};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, Install, expect};
use std::collections::{BTreeMap, BTreeSet};

const ON_IT: f32 = 100.0;

fn death_cries(script: &str) -> Vec<String> {
    let install = Install::open();
    let book =
        Book::read(&mut |path: &str| install.read(path), script).expect("hero talker script");
    let nobody = BTreeSet::new();
    let class = book.classname.as_deref().expect("hero talker class");
    let mut events = BTreeSet::new();
    for line in book.candidates(Cast::Hero {
        class,
        targets: &nobody,
        things: &nobody,
    }) {
        for event in line.events {
            if event.contains("_death_") {
                events.insert(event);
            }
        }
    }
    events.into_iter().collect()
}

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

fn watch_started(duel: &mut Duel, file: &str, ticks: usize) -> (Vec<EffectSnapshot>, u32) {
    let mut seen: BTreeMap<(i64, usize), EffectSnapshot> = BTreeMap::new();
    let mut whole = 0;
    for _ in 0..ticks {
        duel.ticks(1);
        whole = whole.max(duel.screen.drawn_whole(file));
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
    (seen.into_values().collect(), whole)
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
    let (mut shield_whole, mut wave_whole) = (0, 0);
    for _ in 0..195 {
        duel.ticks(1);
        shield_whole = shield_whole.max(duel.screen.drawn_whole("/lich_ice_age.vpcf"));
        wave_whole = wave_whole.max(duel.screen.drawn_whole("/lich_ice_age_dmg.vpcf"));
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
    let shield_count = shields.values().filter(|fx| drawn(fx) > 0).count();
    expect(
        (shield_count, shield_whole > 0),
        Expected::contract("one Frost Shield renders whole on the ally", (1, true)),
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
            wave_whole > 0,
            (5..=6).contains(&beats) && (5..=6).contains(&wave_count),
        ),
        Expected::contract(
            "five to six pulse beats are heard and draw a whole damage wave each second",
            (beats, wave_count, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G11-004: Chain Frost ball flies unseen and impact sounds are missing"]
fn each_blow_of_chain_frost_is_seen_and_heard() {
    let mut duel = against_axe(450);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    let caster = duel.read(own, |unit| unit.clone());
    let enemy = duel.read(foe, |unit| unit.clone());
    let mid = [
        (caster.pos.x.to_f32() + enemy.pos.x.to_f32()) / 2.0,
        (caster.pos.y.to_f32() + enemy.pos.y.to_f32()) / 2.0,
    ];
    let max_hp = enemy.max_hp;
    let creep_spot = enemy.pos + Vec2::from_ints(120, 0);
    duel.cheat(Cheat::CreateCreeps {
        enemy: true,
        at: creep_spot,
    });
    duel.ticks(20);
    duel.screen.forget();
    duel.cast("lich_chain_frost", Aim::Foe);
    let mut ball_halfway = false;
    let mut blows_whole = 0;
    let mut blows: BTreeMap<(i64, usize), EffectSnapshot> = BTreeMap::new();
    for _ in 0..90 {
        duel.ticks(1);
        if duel.screen.drawn_whole("/lich_chain_frost.vpcf") > 0 {
            ball_halfway |= duel
                .screen
                .effects("/lich_chain_frost.vpcf")
                .iter()
                .any(|fx| {
                    let pos = fx.points[3];
                    let d_mid = ((pos[0] - mid[0]).powi(2) + (pos[1] - mid[1]).powi(2)).sqrt();
                    drawn(fx) > 0
                        && apart(pos, &caster) > 100.0
                        && apart(pos, &enemy) > 100.0
                        && d_mid < 150.0
                });
        }
        blows_whole = blows_whole.max(duel.screen.drawn_whole("/lich_chain_frost_frostbound.vpcf"));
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
    let drawn_blows = blows.values().filter(|fx| drawn(fx) > 0).count();
    expect(
        (drawn_blows > 0, blows_whole > 0),
        Expected::contract("Chain Frost freezes whom it strikes whole", (true, true)),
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
            hero_hits + creep_hits >= drawn_blows,
            ball_halfway,
        ),
        Expected::contract(
            "Chain Frost ball is drawn whole halfway to the victim and every hero and creep impact is heard",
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
    let (bursts, burst_whole) = watch_started(&mut duel, "/lich_frost_nova.vpcf", 30);
    let drawn_bursts: Vec<_> = bursts.into_iter().filter(|fx| drawn(fx) > 0).collect();
    duel.expect_heard(&[("Ability.FrostNova", 1)]);
    expect(
        (drawn_bursts.len(), burst_whole > 0),
        Expected::contract("one Frost Nova burst renders whole", (1, true)),
    );
    let burst_drawn = drawn(&drawn_bursts[0]);
    expect(
        (burst_drawn, burst_drawn > 20),
        Expected::contract("Frost Nova draws its burst", (burst_drawn, true)),
    );
    let off = apart(drawn_bursts[0].points[0], &enemy);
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
    let (shields, shield_whole) = watch_started(&mut duel, "/lich_ice_age.vpcf", 30);
    let drawn_shields = shields.iter().filter(|fx| drawn(fx) > 0).count();
    expect(
        duel.screen.heard("General.Cancel"),
        Expected::contract("self-cast Frost Shield is not refused", 0),
    );
    expect(
        (drawn_shields, shield_whole > 0),
        Expected::contract("Frost Shield renders whole on Lich", (1, true)),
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
    let (gazes, gaze_whole) = watch_started(&mut duel, "/lich_gaze.vpcf", 18);
    expect(
        (
            gaze_whole > 0,
            gazes
                .iter()
                .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &enemy) < 120.0),
        ),
        Expected::contract("Sinister Gaze renders whole on the enemy", (true, true)),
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
    let cries: usize = death_cries("scripts/talker/response_rules_lich.vrr")
        .iter()
        .map(|event| duel.screen.heard(event))
        .sum();
    expect(
        (duel.screen.peak() > 0.05, cries),
        Expected::contract("Lich cries out once aloud on death", (true, 1)),
    );
}
