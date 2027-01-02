//! What Clockwerk shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{Cheat, EffectId, EntityId, HeroId, Vec2};
use gemdota_engine::api::{Action, Input};
use gemdota_testkit::{Expected, expect};

const TICKS_PER_SECOND: f32 = 30.0;

fn against_axe(away: i32) -> Duel {
    Duel::against(HeroId::RATTLETRAP, HeroId::AXE, [away, 0])
}

fn select(duel: &mut Duel, unit: EntityId) {
    let now = at(duel.screen.now);
    let stamp = duel
        .screen
        .presenter
        .match_snapshot(now)
        .frame
        .expect("a match is on")
        .presented();
    duel.screen
        .presenter
        .input(now, Input::Select(stamp, unit))
        .expect("select a unit");
    duel.ticks(2);
}

fn exact_drawn(duel: &Duel, system: &str) -> u32 {
    let suffix = format!("/{system}.vpcf");
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|effect| effect.root.ends_with(&suffix))
        .flat_map(|effect| effect.draws)
        .map(|draw| draw.count)
        .sum()
}

fn step_aside(duel: &mut Duel, by: [i32; 2]) {
    let own = duel.read(duel.own(), |unit| unit.pos);
    let at = own + Vec2::from_ints(by[0], by[1]);
    duel.cheat(Cheat::Teleport { at });
    duel.ticks(12);
    duel.screen.forget();
}

#[test]
fn rattletrap_cogs_are_heard_and_drawn() {
    let mut duel = against_axe(350);
    let before = duel.screen.picture();
    duel.cast("rattletrap_power_cogs", Aim::Nobody);
    let mut drawn = 0;
    for _ in 0..24 {
        duel.ticks(1);
        drawn = drawn.max(exact_drawn(&duel, "rattletrap_cog_ambient"));
    }
    let after = duel.screen.picture();
    duel.expect_heard(&[("Hero_Rattletrap.Power_Cogs", 1)]);
    expect(
        (drawn > 0, before != after),
        Expected::contract("Power Cogs are drawn and change the screen", (true, true)),
    );
}

#[test]
fn rattletrap_steams_and_throws_sparks_while_he_is_overclocked() {
    let mut duel = against_axe(350);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(12);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(12);
    duel.screen.forget();
    duel.cast("rattletrap_overclocking", Aim::Nobody);
    let mut steam = 0;
    for _ in 0..60 {
        duel.ticks(1);
        steam = steam.max(exact_drawn(&duel, "clock_overclock_buff"));
    }
    duel.expect_heard(&[("Hero_Rattletrap.Overclock.Cast", 1)]);
    expect(
        steam > 0,
        Expected::contract("Overclocking steam is drawn", true),
    );
}

#[test]
fn cogs_are_driven_into_the_ground() {
    let mut duel = against_axe(700);
    duel.cast("rattletrap_power_cogs", Aim::Nobody);
    let mut deployed = 0;
    for _ in 0..40 {
        duel.ticks(1);
        deployed = deployed.max(exact_drawn(&duel, "rattletrap_cog_deploy"));
    }
    duel.expect_heard(&[("Hero_Rattletrap.Power_Cogs", 1)]);
    let cogs = duel.units(|unit| {
        unit.template
            .and_then(|template| template.key())
            .is_some_and(|key| key.starts_with("npc_dota_rattletrap_cog"))
            .then_some(unit.id)
    });
    expect(
        (cogs.len(), deployed > 0),
        Expected::contract("all eight cogs are driven into the ground", (8, true)),
    );
}

#[test]
#[ignore = "red: GD-G17-006: a cog throws an enemy back without its flash and without a sound"]
fn rattletrap_cogs_flash_and_are_heard_as_they_throw_an_enemy_back() {
    let mut duel = against_axe(350);
    step_aside(&mut duel, [-300, 0]);
    duel.cast("rattletrap_power_cogs", Aim::Nobody);
    duel.ticks(20);
    let middle = duel.read(duel.own(), |unit| unit.pos);
    let foe = duel.foe.expect("a foe");
    let own = duel.own();
    select(&mut duel, foe);
    duel.screen.order(Action::Move(middle));
    duel.ticks(1);
    select(&mut duel, own);
    let (mut thrown, mut ambient, mut flash) = (0u32, 0u32, 0u32);
    for _ in 0..90 {
        duel.ticks(1);
        let is_thrown = duel.read(foe, |unit| {
            unit.effects
                .iter()
                .any(|worn| worn.id == EffectId::POWER_COG_PUSH)
        });
        thrown += u32::from(is_thrown);
        ambient = ambient.max(exact_drawn(&duel, "rattletrap_cog_ambient"));
        flash = flash.max(exact_drawn(&duel, "rattletrap_cog_attack"));
    }
    expect(
        (ambient > 0, thrown > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "the cogs stand, push the enemy back, and sound plays",
            (true, true, true),
        ),
    );
    let sounds = [
        "Hero_Rattletrap.Power_Cogs",
        "Hero_Rattletrap.Power_Cogs_Impact",
    ];
    let missing: Vec<&str> = sounds
        .into_iter()
        .filter(|event| duel.screen.heard(event) == 0)
        .collect();
    expect(
        (missing, flash > 0),
        Expected::contract("cog push sounds and flashes", (Vec::<&str>::new(), true)),
    );
}

#[test]
#[ignore = "red: GD-G17-013: a Rocket Flare lights its place long before it arrives"]
fn rattletrap_rocket_flare_lights_its_place_as_it_comes_down() {
    let speed = dotaoss_core::ability_data("rattletrap_rocket_flare")
        .expect("rocket flare script")
        .value("speed")
        .at(4)
        .int() as f32;
    let mut duel = against_axe(350);
    step_aside(&mut duel, [-1500, 0]);
    let own = duel.read(duel.own(), |unit| unit.pos);
    let foe = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);
    let dx = (foe.x - own.x).to_f32();
    let dy = (foe.y - own.y).to_f32();
    let way = (dx * dx + dy * dy).sqrt();
    duel.cast("rattletrap_rocket_flare", Aim::UnderFoe);
    let mut first_light = None;
    for _ in 0..75 {
        duel.ticks(1);
        if first_light.is_none() && exact_drawn(&duel, "rattletrap_rocket_flare_illumination") > 0 {
            first_light = Some(duel.screen.tick());
        }
    }
    let fired = duel.screen.heard_at("Hero_Rattletrap.Rocket_Flare.Fire");
    duel.expect_heard(&[("Hero_Rattletrap.Rocket_Flare.Fire", 1)]);
    let light = first_light.expect("it lights its place");
    let flies = way / speed * TICKS_PER_SECOND;
    let waited = light.saturating_sub(fired[0]) as f32;
    expect(
        (waited, flies, (waited - flies).abs() <= 3.0),
        Expected::contract(
            "illumination waits for the rocket's flight time",
            (waited, flies, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-027: Clockwerk eats a Chainmail without its burst or sound"]
fn rattletrap_is_seen_and_heard_to_eat_a_chainmail() {
    let mut duel = against_axe(350);
    duel.give("item_chainmail");
    duel.ticks(4);
    duel.screen.forget();
    duel.cast("item_chainmail", Aim::Own);
    let mut burst = 0;
    for _ in 0..40 {
        duel.ticks(1);
        burst = burst.max(exact_drawn(&duel, "rattletrap_chainmeal_consume"));
    }
    let eaten = duel.read(duel.own(), |unit| {
        unit.effects
            .iter()
            .any(|worn| worn.id == EffectId::ARMOR_POWER_CHAINMAIL)
    });
    expect(eaten, Expected::contract("the Chainmail is eaten", true));
    let missing: Vec<&str> = ["Hero_Rattletrap.ChainMail.Consume"]
        .into_iter()
        .filter(|event| duel.screen.heard(event) == 0)
        .collect();
    expect(
        (burst > 0, missing, duel.screen.peak() > 0.05),
        Expected::contract(
            "eating Chainmail draws its burst and plays its sound aloud",
            (true, Vec::<&str>::new(), true),
        ),
    );
}
