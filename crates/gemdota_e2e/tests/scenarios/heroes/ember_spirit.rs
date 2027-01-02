//! What Ember Spirit shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

const REMNANT: &str = "npc_dota_ember_spirit_remnant";

fn has_remnant(duel: &Duel) -> bool {
    !duel
        .units(|unit| {
            unit.template
                .and_then(|template| template.key())
                .filter(|name| *name == REMNANT)
        })
        .is_empty()
}

fn status_words(duel: &Duel) -> Vec<String> {
    let overlay = duel.screen.presenter.client().world_overlay();
    let Some(bars) = overlay.bars() else {
        return Vec::new();
    };
    let ui = bars.ui();
    let Ok(rows) = ui.descendants(ui.root()) else {
        return Vec::new();
    };
    rows.iter()
        .filter(|row| row.name.as_deref() == Some("StatusLabel") && row.geometry.visible)
        .filter_map(|row| row.text.as_deref().map(str::trim))
        .filter(|text| !text.is_empty())
        .map(str::to_lowercase)
        .collect()
}

#[test]
#[ignore = "red: GD-G07-001: Fire Remnant draws neither its trail nor its standing copy and plays no Create sound"]
fn a_fire_remnant_is_seen_and_heard_where_it_stands() {
    let mut duel = Duel::alone(HeroId::EMBER_SPIRIT);
    duel.ticks(30);
    duel.screen.forget();

    duel.cast("ember_spirit_fire_remnant", Aim::Ground([600, 0]));
    let mut sent = false;
    for _ in 0..30 {
        duel.ticks(1);
        if has_remnant(&duel) {
            sent = true;
            break;
        }
    }
    expect(
        sent,
        Expected::contract("the match spawns a Fire Remnant unit", true),
    );

    let mut trail = 0;
    for _ in 0..4 {
        duel.ticks(1);
        trail = trail.max(duel.screen.drawn("ember_spirit_fire_remnant_trail.vpcf"));
    }
    duel.ticks(50);
    let stands = duel.screen.drawn("ember_spirit_fire_remnant.vpcf");

    duel.expect_heard(&[("Hero_EmberSpirit.FireRemnant.Cast", 1)]);
    let created = duel.screen.heard("Hero_EmberSpirit.FireRemnant.Create") > 0;
    expect(
        (trail > 0, stands > 0, created),
        Expected::contract(
            "Fire Remnant draws its trail while running, draws where it stands, and plays Create",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-002: activating Fire Remnant draws no ember_spirit_hit burst and plays no Explode sound"]
fn a_fire_remnant_blows_up_as_its_spirit_arrives() {
    let mut duel = Duel::alone(HeroId::EMBER_SPIRIT);
    duel.ticks(30);
    duel.cast("ember_spirit_fire_remnant", Aim::Ground([600, 0]));
    duel.ticks(60);
    expect(
        has_remnant(&duel),
        Expected::contract("a Fire Remnant waits before activation", true),
    );
    duel.screen.forget();

    duel.cast("ember_spirit_activate_fire_remnant", Aim::Ground([600, 0]));
    let mut dashes = false;
    for _ in 0..40 {
        duel.ticks(1);
        if duel.screen.drawn("ember_spirit_remnant_dash.vpcf") > 0 {
            dashes = true;
            break;
        }
    }
    expect(
        dashes,
        Expected::contract("Ember Spirit dashes toward the remnant", true),
    );

    let mut arrives = false;
    for _ in 0..60 {
        duel.ticks(1);
        if !has_remnant(&duel) {
            arrives = true;
            break;
        }
    }
    expect(
        arrives,
        Expected::contract("Ember Spirit consumes the remnant on arrival", true),
    );

    let mut exploded_fx = false;
    for _ in 0..12 {
        duel.ticks(1);
        exploded_fx |= duel.screen.drawn("ember_spirit_hit.vpcf") > 0;
    }

    expect(
        (
            duel.screen.heard("Hero_EmberSpirit.FireRemnant.Activate") >= 1,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("activating Fire Remnant sounds aloud", (true, true)),
    );
    let exploded_sfx = duel.screen.heard("Hero_EmberSpirit.FireRemnant.Explode") >= 1;
    expect(
        (exploded_fx, exploded_sfx),
        Expected::contract(
            "Fire Remnant draws ember_spirit_hit and plays FireRemnant.Explode on arrival",
            (true, true),
        ),
    );
}

#[test]
fn searing_chains_bind_an_enemy_with_their_sounds() {
    let mut duel = Duel::alone(HeroId::EMBER_SPIRIT);
    let foe = duel.summon(HeroId::AXE, true, [250, 0]);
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

    duel.cast("ember_spirit_searing_chains", Aim::Nobody);
    let mut binds = false;
    for _ in 0..30 {
        duel.ticks(1);
        if duel.screen.drawn("ember_spirit_searing_chains_debuff.vpcf") > 0 {
            binds = true;
            break;
        }
    }
    duel.ticks(10);

    duel.expect_heard(&[
        ("Hero_EmberSpirit.SearingChains.Target", 1),
        ("Hero_EmberSpirit.SearingChains.Burn", 1),
    ]);
    let states = status_words(&duel);
    expect(
        (binds, states),
        Expected::contract(
            "Searing Chains draw on Axe and label him rooted",
            (true, vec!["rooted".to_owned()]),
        ),
    );
}
