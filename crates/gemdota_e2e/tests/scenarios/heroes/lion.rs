//! What Lion shows and sounds like.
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
    let mut duel = Duel::against(HeroId::LION, HeroId::AXE, [away, 0]);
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
fn lion_is_seen_and_heard_to_hex_and_to_drain() {
    let mut duel = against_axe(400);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    let caster = duel.read(own, |unit| unit.clone());
    let enemy = duel.read(foe, |unit| unit.clone());

    duel.cast("lion_voodoo", Aim::Foe);
    let mut hex_whole = 0;
    let mut hex_on_enemy = false;
    for _ in 0..12 {
        duel.ticks(1);
        hex_whole = hex_whole.max(duel.screen.drawn_whole("/lion_spell_voodoo.vpcf"));
        hex_on_enemy |= duel
            .screen
            .effects("/lion_spell_voodoo.vpcf")
            .iter()
            .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &enemy) < 120.0);
    }
    expect(
        (hex_whole > 0, hex_on_enemy),
        Expected::contract("Hex renders whole on the enemy", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Lion.Voodoo") > 0,
            duel.screen.heard("Hero_Lion.Hex.Target") > 0,
        ),
        Expected::contract(
            "Hex cast and target sounds are heard aloud",
            (true, true, true),
        ),
    );

    duel.ticks(90);
    duel.screen.forget();
    duel.cast("lion_mana_drain", Aim::Foe);
    let mut drain_whole = 0;
    let mut drain_on_enemy = false;
    for _ in 0..40 {
        duel.ticks(1);
        drain_whole = drain_whole.max(duel.screen.drawn_whole("/lion_spell_mana_drain.vpcf"));
        drain_on_enemy |= duel
            .screen
            .effects("/lion_spell_mana_drain.vpcf")
            .iter()
            .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &enemy) < 120.0);
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Lion.ManaDrain") > 0,
        ),
        Expected::contract("Mana Drain is heard aloud", (true, true)),
    );
    expect(
        (drain_whole > 0, drain_on_enemy),
        Expected::contract("Mana Drain renders whole on the enemy", (true, true)),
    );

    duel.ticks(90);
    duel.screen.forget();
    duel.cast("lion_finger_of_death", Aim::Foe);
    let mut finger_whole = 0;
    let mut finger_on_caster = false;
    for _ in 0..30 {
        duel.ticks(1);
        finger_whole =
            finger_whole.max(duel.screen.drawn_whole("/lion_spell_finger_of_death.vpcf"));
        finger_on_caster |= duel
            .screen
            .effects("/lion_spell_finger_of_death.vpcf")
            .iter()
            .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &caster) < 120.0);
    }
    expect(
        (finger_whole > 0, finger_on_caster),
        Expected::contract("Finger of Death renders whole from Lion", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Lion.FingerOfDeath") > 0,
            duel.screen.heard("Hero_Lion.FingerOfDeathImpact") > 0,
        ),
        Expected::contract(
            "Finger of Death cast and impact are heard aloud",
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
        Expected::contract("Lion leaves a corpse on death", 1),
    );
    let cries: usize = death_cries("scripts/talker/response_rules_lion.vrr")
        .iter()
        .map(|event| duel.screen.heard(event))
        .sum();
    expect(
        (duel.screen.peak() > 0.05, cries),
        Expected::contract("Lion cries out once aloud on death", (true, 1)),
    );
}

#[test]
#[ignore = "red: GD-G11-025: Earth Spike hit spikes burst at the aim point instead of beneath the struck enemy"]
fn earth_spike_breaks_the_ground_below_whom_it_strikes() {
    let mut duel = against_axe(300);
    let foe = duel.foe.expect("a foe");
    let enemy = duel.read(foe, |unit| unit.clone());
    duel.cast("lion_impale", Aim::Ground([500, 0]));
    let (spikes, spikes_whole) = watch_started(&mut duel, "/lion_spell_impale_hit_spikes.vpcf", 30);
    let drawn_spikes: Vec<_> = spikes.into_iter().filter(|fx| drawn(fx) > 0).collect();
    duel.expect_heard(&[("Hero_Lion.ImpaleHitTarget", 1)]);
    expect(
        (drawn_spikes.len(), spikes_whole > 0),
        Expected::contract(
            "Earth Spike bursts whole once beneath the struck enemy",
            (1, true),
        ),
    );
    let off = apart(drawn_spikes[0].points[0], &enemy);
    expect(
        (off, off < 100.0),
        Expected::contract("the spikes break the ground beneath the enemy", (off, true)),
    );
}

#[test]
#[ignore = "red: GD-G11-005: Earth Spike target landing sound is missing"]
fn whoever_earth_spike_throws_up_is_heard_to_land() {
    let mut duel = against_axe(400);
    duel.cast("lion_impale", Aim::UnderFoe);
    let (spikes, spikes_whole) = watch_started(&mut duel, "/lion_spell_impale_hit_spikes.vpcf", 22);
    let drawn_spikes = spikes.iter().filter(|fx| drawn(fx) > 0).count();
    duel.ticks(25);
    expect(
        (drawn_spikes, spikes_whole > 0),
        Expected::contract(
            "Earth Spike hit spikes render whole beneath the enemy",
            (1, true),
        ),
    );
    let hit_ticks = duel.screen.heard_at("Hero_Lion.ImpaleHitTarget");
    expect(
        (duel.screen.peak() > 0.05, hit_ticks.len()),
        Expected::contract("Earth Spike hit is heard once aloud", (true, 1)),
    );
    let land_ticks = duel.screen.heard_at("Hero_Lion.ImpaleTargetLand");
    let delayed_right = hit_ticks
        .first()
        .zip(land_ticks.first())
        .is_some_and(|(&hit, &land)| (10..=22).contains(&land.saturating_sub(hit)));
    expect(
        (land_ticks.len(), delayed_right),
        Expected::contract(
            "the victim is heard to land about 15 ticks after the spike hit",
            (1, true),
        ),
    );
}
