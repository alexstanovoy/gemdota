//! What Leshrac shows and sounds like.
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

fn against_axe(away: i32) -> Duel {
    let mut duel = Duel::against(HeroId::LESHRAC, HeroId::AXE, [away, 0]);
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
#[ignore = "red: GD-G11-018: Lightning Storm is silent on secondary bounce targets"]
fn each_bolt_of_lightning_storm_is_seen_and_heard() {
    let mut duel = against_axe(300);
    duel.summon(HeroId::AXE, true, [450, 200]);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("leshrac_lightning_storm", Aim::Foe);
    let (bolts, whole) = watch_started(&mut duel, "/leshrac_lightning_bolt.vpcf", 45);
    let drawn_bolts = bolts.iter().filter(|bolt| drawn(bolt) > 0).count();
    expect(
        (drawn_bolts, whole > 0),
        Expected::contract(
            "a whole bolt is drawn on each of the two enemies",
            (2, true),
        ),
    );
    duel.expect_heard(&[("Hero_Leshrac.Lightning_Storm", drawn_bolts)]);
}

#[test]
#[ignore = "red: GD-G11-002: Diabolic Edict explosions after the first and its loop are silent"]
fn every_explosion_of_diabolic_edict_is_seen_and_heard() {
    let mut duel = against_axe(300);
    duel.cast("leshrac_diabolic_edict", Aim::Nobody);
    let mut seen: BTreeMap<(i64, usize), EffectSnapshot> = BTreeMap::new();
    let mut whole = 0;
    for _ in 0..80 {
        duel.ticks(1);
        whole = whole.max(duel.screen.drawn_whole("/leshrac_diabolic_edict.vpcf"));
        let mut turns: BTreeMap<i64, usize> = BTreeMap::new();
        for effect in duel.screen.effects("/leshrac_diabolic_edict.vpcf") {
            let turn = turns.entry(effect.started_micros).or_default();
            *turn += 1;
            let key = (effect.started_micros, *turn);
            let best = seen.entry(key).or_insert_with(|| effect.clone());
            if drawn(&effect) > drawn(best) {
                *best = effect;
            }
        }
    }
    let count = seen.values().filter(|fx| drawn(fx) > 0).count();
    expect(
        (count, count >= 8),
        Expected::contract("at least eight explosions are drawn", (count, true)),
    );
    expect(
        duel.screen.peak() > 0.05,
        Expected::contract("the explosions are heard aloud", true),
    );
    let heard = duel.screen.heard("Hero_Leshrac.Diabolic_Edict");
    expect(
        (heard, count, heard + 1 >= count),
        Expected::contract(
            "every Diabolic Edict explosion is heard",
            (heard, count, true),
        ),
    );
    expect(
        duel.screen.heard("Hero_Leshrac.Diabolic_Edict_lp"),
        Expected::contract("the Diabolic Edict loop starts once", 1),
    );
    expect(
        whole > 0,
        Expected::contract(
            "Diabolic Edict renders whole without refused operators",
            true,
        ),
    );
    // Let the spell expire and confirm the loop stops with it.
    duel.ticks(260);
    duel.screen.forget();
    duel.ticks(15);
    let residual = duel.screen.peak();
    expect(
        (residual, residual < 0.02),
        Expected::contract("the loop stops when Diabolic Edict ends", (residual, true)),
    );
}

#[test]
#[ignore = "red: GD-G11-009: Nihilism storm and cast sound are missing"]
fn nihilism_is_seen_and_heard_on_leshrac_and_on_whom_it_strikes() {
    let mut duel = against_axe(300);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(20);
    duel.screen.forget();
    let foe = duel.foe.expect("a foe");
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    duel.cast("leshrac_greater_lightning_storm", Aim::Nobody);
    let (around, whole) = watch_started(&mut duel, "/leshrac_scepter_nihilism_caster.vpcf", 45);
    let hp_after = duel.read(foe, |unit| unit.hp);
    expect(
        hp_after < max_hp,
        Expected::contract("Nihilism damages the enemy", true),
    );
    expect(
        around.iter().any(|effect| drawn(effect) > 0) && whole > 0,
        Expected::contract("Nihilism storm is drawn whole around Leshrac", true),
    );
    duel.expect_heard(&[("Hero_Leshrac.Nihilism.Cast", 1)]);
}

#[test]
#[ignore = "red: GD-G11-003: Pulse Nova ambient hum is not bound to any trigger"]
fn pulse_nova_glows_and_hums_for_as_long_as_it_is_switched_on() {
    let mut duel = against_axe(300);
    duel.cast("leshrac_pulse_nova", Aim::Nobody);
    let (strikes, strikes_whole) = watch_started(&mut duel, "/leshrac_pulse_nova.vpcf", 75);
    let glow = duel.screen.drawn_whole("/leshrac_pulse_nova_ambient.vpcf");
    expect(
        glow > 0,
        Expected::contract("Pulse Nova ambient glow is drawn whole on Leshrac", true),
    );
    expect(
        strikes.iter().any(|strike| drawn(strike) > 0) && strikes_whole > 0,
        Expected::contract("Pulse Nova strikes nearby enemies whole", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Leshrac.Pulse_Nova_Strike") > 0,
        ),
        Expected::contract("Pulse Nova strikes are heard aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_Leshrac.Pulse_Nova"),
        Expected::contract("Pulse Nova ambient hum starts once", 1),
    );
    // Switch Pulse Nova off and confirm both glow and hum end.
    duel.cast("leshrac_pulse_nova", Aim::Nobody);
    duel.ticks(30);
    duel.screen.forget();
    duel.ticks(15);
    expect(
        duel.screen.drawn("/leshrac_pulse_nova_ambient.vpcf"),
        Expected::contract("Pulse Nova glow ends when toggled off", 0),
    );
    let after_off = duel.screen.peak();
    expect(
        (after_off, after_off < 0.02),
        Expected::contract("Pulse Nova hum stops when toggled off", (after_off, true)),
    );
}

#[test]
fn leshrac_is_seen_and_heard_to_split_the_earth_and_to_call_lightning() {
    let mut duel = against_axe(400);
    let foe = duel.foe.expect("a foe");
    let enemy = duel.read(foe, |unit| unit.clone());

    duel.cast("leshrac_split_earth", Aim::UnderFoe);
    let (splits, split_whole) = watch_started(&mut duel, "/leshrac_split_earth.vpcf", 60);
    expect(
        (
            split_whole > 0,
            splits
                .iter()
                .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &enemy) < 120.0),
        ),
        Expected::contract("Split Earth renders whole on the enemy", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Leshrac.Split_Earth") > 0,
        ),
        Expected::contract("Split Earth is heard aloud", (true, true)),
    );

    duel.ticks(90);
    duel.screen.forget();
    duel.cast("leshrac_lightning_storm", Aim::Foe);
    let (storms, storm_whole) = watch_started(&mut duel, "/leshrac_lightning_slow.vpcf", 40);
    expect(
        (
            storm_whole > 0,
            storms
                .iter()
                .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &enemy) < 120.0),
        ),
        Expected::contract(
            "Lightning Storm slow renders whole on the enemy",
            (true, true),
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Leshrac.Lightning_Storm") > 0,
        ),
        Expected::contract("Lightning Storm is heard aloud", (true, true)),
    );

    duel.ticks(90);
    duel.screen.forget();
    duel.cheat(Cheat::Invulnerable { on: false });
    duel.cheat(Cheat::Suicide);
    duel.ticks(40);
    expect(
        duel.screen.presenter.client().cast().active_corpse_count(),
        Expected::contract("Leshrac leaves a corpse on death", 1),
    );
    let cries: usize = death_cries("scripts/talker/response_rules_leshrac.vrr")
        .iter()
        .map(|event| duel.screen.heard(event))
        .sum();
    expect(
        (duel.screen.peak() > 0.05, cries),
        Expected::contract("Leshrac cries out once aloud on death", (true, 1)),
    );
}
