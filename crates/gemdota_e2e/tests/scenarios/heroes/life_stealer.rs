//! What Lifestealer shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, UnitKind, UnitView, Vec2};
use gemdota_audio::{Book, Cast};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, Install, expect};
use std::collections::{BTreeMap, BTreeSet};

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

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

fn apart(point: [f32; 3], unit: &UnitView) -> f32 {
    let dx = point[0] - unit.pos.x.to_f32();
    let dy = point[1] - unit.pos.y.to_f32();
    (dx * dx + dy * dy).sqrt()
}

#[test]
fn lifestealer_is_seen_and_heard_to_rage_and_to_open_wounds() {
    let mut duel = Duel::against(HeroId::LIFE_STEALER, HeroId::AXE, [400, 0]);
    let own = duel.own();
    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(9000).expect("valid disarm ticks"),
    });
    duel.cheat(Cheat::Invulnerable { on: true });
    duel.ticks(6);
    duel.screen.forget();

    let caster = duel.read(own, |unit| unit.clone());
    duel.cast("life_stealer_rage", Aim::Nobody);
    let mut rage_whole = 0;
    let mut rage_on_caster = false;
    for _ in 0..20 {
        duel.ticks(1);
        rage_whole = rage_whole.max(duel.screen.drawn_whole("/life_stealer_rage.vpcf"));
        rage_on_caster |= duel
            .screen
            .effects("/life_stealer_rage.vpcf")
            .iter()
            .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &caster) < 120.0);
    }
    expect(
        (rage_whole > 0, rage_on_caster),
        Expected::contract("Rage renders whole on Lifestealer", (true, true)),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_LifeStealer.Rage") > 0,
        ),
        Expected::contract("Rage is heard aloud", (true, true)),
    );

    duel.ticks(90);
    duel.screen.forget();
    let foe = duel.foe.expect("a foe");
    let enemy = duel.read(foe, |unit| unit.clone());
    duel.cast("life_stealer_open_wounds", Aim::Foe);
    let mut wounds_whole = 0;
    let mut wounds_on_enemy = false;
    for _ in 0..40 {
        duel.ticks(1);
        wounds_whole = wounds_whole.max(duel.screen.drawn_whole("/life_stealer_open_wounds.vpcf"));
        wounds_on_enemy |= duel
            .screen
            .effects("/life_stealer_open_wounds.vpcf")
            .iter()
            .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &enemy) < 120.0);
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_LifeStealer.OpenWounds.Cast") > 0,
            duel.screen.heard("Hero_LifeStealer.OpenWounds") > 0,
        ),
        Expected::contract(
            "Open Wounds cast and effect are heard aloud",
            (true, true, true),
        ),
    );
    expect(
        (wounds_whole > 0, wounds_on_enemy),
        Expected::contract("Open Wounds renders whole on the enemy", (true, true)),
    );

    duel.ticks(90);
    duel.screen.forget();
    duel.cheat(Cheat::Invulnerable { on: false });
    duel.cheat(Cheat::Suicide);
    duel.ticks(40);
    expect(
        duel.screen.presenter.client().cast().active_corpse_count(),
        Expected::contract("Lifestealer leaves a corpse on death", 1),
    );
    let cries: usize = death_cries("scripts/talker/response_rules_life_stealer.vrr")
        .iter()
        .map(|event| duel.screen.heard(event))
        .sum();
    expect(
        (duel.screen.peak() > 0.05, cries),
        Expected::contract("Lifestealer cries out once aloud on death", (true, 1)),
    );
}

#[test]
#[ignore = "red: GD-G11-007: Lifestealer emerge burst out of a creep is drawn twice in the same place"]
fn lifestealer_bursts_out_of_a_creep_once() {
    let mut duel = Duel::alone(HeroId::LIFE_STEALER);
    let own = duel.own();
    let at = duel.read(own, |unit| unit.pos) + Vec2::from_ints(200, 0);
    duel.cheat(Cheat::CreateCreeps { enemy: true, at });
    duel.ticks(20);
    let creep = duel
        .units(|unit| (unit.kind == UnitKind::CreepMelee).then_some(unit.id))
        .pop()
        .expect("an enemy melee creep in view");
    let slot = duel
        .read(own, |unit| {
            unit.abilities
                .iter()
                .position(|ab| ab.id.key() == Some("life_stealer_infest"))
        })
        .expect("Lifestealer has Infest");
    duel.screen.order(Action::Cast(
        dotaoss_proto::AbilitySlot::new(slot as u8).expect("valid slot"),
        Target::Unit(creep),
    ));
    duel.ticks(60);
    duel.screen.forget();

    duel.cast("life_stealer_consume", Aim::Nobody);
    let mut drawn_whole = 0;
    let mut most_at_once = 0;
    for _ in 0..20 {
        duel.ticks(1);
        drawn_whole = drawn_whole.max(
            duel.screen
                .drawn_whole("/life_stealer_infest_emerge_bloody.vpcf"),
        );
        let mut in_place: BTreeMap<[i32; 3], usize> = BTreeMap::new();
        for effect in duel
            .screen
            .effects("/life_stealer_infest_emerge_bloody.vpcf")
        {
            if drawn(&effect) > 0 {
                let place = effect.points[0].map(|axis| axis as i32);
                *in_place.entry(place).or_default() += 1;
            }
        }
        most_at_once = most_at_once.max(in_place.into_values().max().unwrap_or(0));
    }
    duel.expect_heard(&[("Hero_LifeStealer.Consume", 1)]);
    expect(
        drawn_whole > 0,
        Expected::contract("the emerge burst renders whole", true),
    );
    expect(
        most_at_once,
        Expected::contract("the emerge burst is drawn once in its place", 1),
    );
}
