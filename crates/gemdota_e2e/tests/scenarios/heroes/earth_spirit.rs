//! What Earth Spirit shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

const STONE: &str = "npc_dota_earth_spirit_stone";
const BOULDER: &str = "hero_earth_spirit/espirit_rollingboulder.vpcf";

fn drawn_by(duel: &Duel, system: &str) -> u32 {
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .flat_map(|effect| effect.draws)
        .filter(|draw| draw.system.ends_with(system) && !draw.bloom_only)
        .map(|draw| draw.count)
        .sum()
}

fn has_unit(duel: &Duel, key: &str) -> bool {
    !duel
        .units(|unit| {
            unit.template
                .and_then(|template| template.key())
                .filter(|name| *name == key)
        })
        .is_empty()
}

#[test]
fn a_stone_is_called_down_with_its_sound() {
    let mut duel = Duel::alone(HeroId::EARTH_SPIRIT);
    duel.ticks(30);
    duel.screen.forget();

    duel.cast("earth_spirit_stone_caller", Aim::Ground([300, 0]));
    let mut stands = false;
    for _ in 0..30 {
        duel.ticks(1);
        if has_unit(&duel, STONE) {
            stands = true;
            break;
        }
    }
    duel.ticks(30);

    expect(stands, Expected::contract("a stone remnant stands", true));
    duel.expect_drawn("espirit_stoneremnant.vpcf", 1);
    duel.expect_heard(&[("Hero_EarthSpirit.StoneRemnant.Impact", 1)]);
}

#[test]
#[ignore = "red: GD-G07-007: Rolling Boulder bursts before Earth Spirit finishes rolling"]
fn a_boulder_closes_round_its_spirit_until_it_has_rolled_there() {
    let mut duel = Duel::alone(HeroId::EARTH_SPIRIT);
    // Wait out the spawn greeting before rolling so post-arrival silence checks only the boulder loop.
    duel.ticks(330);
    duel.screen.forget();
    let own = duel.own();
    let origin = duel.read(own, |unit| unit.pos);

    duel.cast("earth_spirit_rolling_boulder", Aim::Ground([700, 0]));
    let mut begins = false;
    for _ in 0..30 {
        duel.ticks(1);
        if !duel.screen.effects(BOULDER).is_empty() {
            begins = true;
            break;
        }
    }
    expect(
        begins,
        Expected::contract("the boulder effect begins", true),
    );
    duel.ticks(6);
    let wrapped = drawn_by(&duel, BOULDER);

    let mut rolls = false;
    for _ in 0..60 {
        duel.ticks(1);
        if duel.read(own, |unit| unit.pos.x.to_int()) > origin.x.to_int() + 200 {
            rolls = true;
            break;
        }
    }
    expect(
        rolls,
        Expected::contract("Earth Spirit rolls forward", true),
    );
    let rolling = drawn_by(&duel, BOULDER);

    duel.expect_heard(&[
        ("Hero_EarthSpirit.RollingBoulder.Cast", 1),
        ("Hero_EarthSpirit.RollingBoulder.Loop", 1),
    ]);

    duel.ticks(45);
    let after_arrival = drawn_by(&duel, BOULDER);
    // Wait past the 1.0 s loop fade-out and 1.67 s RollingBoulder.Destroy clip,
    // while still well inside a lingering loop.
    duel.ticks(40);
    duel.screen.forget();
    duel.ticks(20);
    let after_peak = duel.screen.peak();

    expect(
        (
            wrapped > 0,
            rolling > 0,
            after_arrival == 0,
            after_peak < 0.01,
        ),
        Expected::contract(
            "the boulder draws while forming and rolling, and both rock and loop end on arrival",
            (true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-025: Enchant Remnant draws no petrify stone or shockwave effect"]
fn whom_he_petrifies_is_seen_as_stone() {
    let mut duel = Duel::alone(HeroId::EARTH_SPIRIT);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    let foe = duel.summon(HeroId::AXE, true, [150, 0]);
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

    duel.cast("earth_spirit_petrify", Aim::Foe);
    let mut has_stock_modifier = false;
    let mut is_stone = false;
    for _ in 0..30 {
        duel.ticks(1);
        has_stock_modifier |= duel.read(foe, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_earthspirit_petrify")
            })
        });
        is_stone |= duel.screen.drawn("petrify") > 0
            || !duel
                .screen
                .effects("status_effect_earth_spirit_petrify")
                .is_empty();
    }

    let mut bursts = false;
    for _ in 0..90 {
        duel.ticks(1);
        if duel.screen.drawn("earthspirit_petrify_shockwave.vpcf") > 0 {
            bursts = true;
            break;
        }
    }

    duel.expect_heard(&[("Hero_EarthSpirit.Petrify", 1)]);
    expect(
        (has_stock_modifier, is_stone, bursts),
        Expected::contract(
            "Axe wears modifier_earthspirit_petrify, appears as stone, and bursts into rubble at its end",
            (true, true, true),
        ),
    );
}
