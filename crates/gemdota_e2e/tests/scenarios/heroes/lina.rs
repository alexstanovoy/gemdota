//! What Lina shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, UnitView};
use gemdota_audio::{Book, Cast};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, Install, expect};
use std::collections::{BTreeMap, BTreeSet};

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
fn lina_is_seen_and_heard_to_cast_all_her_fire() {
    let mut duel = Duel::against(HeroId::LINA, HeroId::AXE, [400, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(9000).expect("valid disarm ticks"),
    });
    duel.cheat(Cheat::Invulnerable { on: true });
    duel.ticks(6);
    duel.screen.forget();

    let caster = duel.read(own, |unit| unit.clone());
    let enemy = duel.read(foe, |unit| unit.clone());

    duel.cast("lina_dragon_slave", Aim::UnderFoe);
    let (slave, slave_whole) = watch_started(&mut duel, "/lina_spell_dragon_slave.vpcf", 30);
    expect(
        (
            slave_whole > 0,
            slave
                .iter()
                .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &caster) < 120.0),
        ),
        Expected::contract("Dragon Slave renders whole from Lina", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Lina.DragonSlave") > 0,
        ),
        Expected::contract("Dragon Slave is heard aloud", (true, true)),
    );

    duel.ticks(90);
    duel.screen.forget();
    duel.cast("lina_light_strike_array", Aim::UnderFoe);
    let (array, array_whole) = watch_started(&mut duel, "/lina_spell_light_strike_array.vpcf", 45);
    expect(
        (
            array_whole > 0,
            array
                .iter()
                .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &enemy) < 120.0),
        ),
        Expected::contract(
            "Light Strike Array renders whole on the enemy",
            (true, true),
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Ability.PreLightStrikeArray") > 0,
            duel.screen.heard("Ability.LightStrikeArray") > 0,
        ),
        Expected::contract(
            "Light Strike Array pre-cast and blast are heard aloud",
            (true, true, true),
        ),
    );

    duel.ticks(90);
    duel.screen.forget();
    duel.cast("lina_laguna_blade", Aim::Foe);
    let (blade, blade_whole) = watch_started(&mut duel, "/lina_spell_laguna_blade.vpcf", 30);
    expect(
        (
            blade_whole > 0,
            blade
                .iter()
                .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &caster) < 120.0),
        ),
        Expected::contract("Laguna Blade renders whole from Lina", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Ability.LagunaBlade") > 0,
            duel.screen.heard("Ability.LagunaBladeImpact") > 0,
        ),
        Expected::contract(
            "Laguna Blade cast and impact are heard aloud",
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
        Expected::contract("Lina leaves a corpse on death", 1),
    );
    let cries: usize = death_cries("scripts/talker/response_rules_lina.vrr")
        .iter()
        .map(|event| duel.screen.heard(event))
        .sum();
    expect(
        (duel.screen.peak() > 0.05, cries),
        Expected::contract("Lina cries out once aloud on death", (true, 1)),
    );
}

#[test]
#[ignore = "red: GD-G11-008: respawning with Aghanim's Scepter replays the equip sound"]
fn a_hero_that_stands_up_again_is_not_given_its_scepter_anew() {
    let mut duel = Duel::alone(HeroId::LINA);
    duel.screen.forget();
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(20);
    expect(
        duel.screen.heard("hud.equip.agh_scepter"),
        Expected::contract("equipping Scepter is heard once", 1),
    );
    duel.cheat(Cheat::Suicide);
    duel.ticks(60);
    duel.screen.forget();
    let mut revived = false;
    for _ in 0..30 {
        duel.ticks(10);
        let alive =
            duel.units(|unit| (unit.hero == Some(HeroId::LINA) && unit.hp > 0).then_some(()));
        if !alive.is_empty() {
            revived = true;
            break;
        }
    }
    duel.ticks(10);
    expect(revived, Expected::contract("Lina respawns alive", true));
    expect(
        duel.screen.drawn_whole("/lina_flame_hand_dual.vpcf") > 0,
        Expected::contract("Lina's hand flames return whole on respawn", true),
    );
    expect(
        duel.screen.heard("hud.equip.agh_scepter"),
        Expected::contract("no Scepter equip sound plays on respawn", 0),
    );
}
