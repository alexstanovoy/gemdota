//! What Keeper of the Light shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{HeroId, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn against_pudge(away: i32) -> Duel {
    Duel::against(HeroId::KEEPER_OF_THE_LIGHT, HeroId::PUDGE, [away, 0])
}

fn drawn(effect: &gemdota_present::capture::EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn drawn_count(duel: &Duel, file: &str) -> usize {
    duel.screen
        .effects(file)
        .into_iter()
        .filter(|effect| drawn(effect) > 0)
        .count()
}

fn watch_peak(duel: &mut Duel, file: &str, ticks: usize) -> (usize, u32) {
    let (mut most_live, mut most_drawn) = (0, 0);
    for _ in 0..ticks {
        duel.ticks(1);
        let live = duel.screen.effects(file);
        most_live = most_live.max(live.len());
        let drawn: u32 = live
            .iter()
            .flat_map(|effect| &effect.draws)
            .map(|draw| draw.count)
            .sum();
        most_drawn = most_drawn.max(drawn);
    }
    (most_live, most_drawn)
}

#[test]
#[ignore = "red: GD-G10-011: Illuminate cast during Spirit Form draws no horse wave"]
fn spirit_form_sends_the_horses_that_are_heard_to_strike() {
    let mut duel = against_pudge(500);
    duel.cast("keeper_of_the_light_spirit_form", Aim::Nobody);
    duel.ticks(30);
    duel.screen.forget();
    duel.cast("keeper_of_the_light_illuminate", Aim::Ground([400, 0]));
    let (mut impact_count, mut wave_count) = (0, 0);
    for _ in 0..125 {
        duel.ticks(1);
        impact_count = impact_count.max(drawn_count(
            &duel,
            "/keeper_of_the_light_illuminate_impact.vpcf",
        ));
        wave_count = wave_count.max(drawn_count(&duel, "/keeper_of_the_light_illuminate.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_KeeperOfTheLight.Illuminate.Target") > 0,
        ),
        Expected::contract("Illuminate impact is heard aloud", (true, true)),
    );
    expect(
        impact_count,
        Expected::contract("one Illuminate impact is drawn", 1),
    );
    expect(
        wave_count,
        Expected::contract("one Illuminate horse wave is drawn", 1),
    );
}

#[test]
#[ignore = "red: GD-G10-012: channelled Illuminate shows the Spirit Form spirit beside Keeper"]
fn a_channelled_illuminate_has_no_spirit_beside_the_keeper() {
    let mut duel = against_pudge(500);
    duel.cast("keeper_of_the_light_illuminate", Aim::Ground([400, 0]));
    let (mut wave_count, mut spirits) = (0, 0);
    for _ in 0..125 {
        duel.ticks(1);
        wave_count = wave_count.max(drawn_count(&duel, "/keeper_of_the_light_illuminate.vpcf"));
        spirits = spirits.max(
            duel.screen
                .effects("/keeper_of_the_light_illuminate_charge_spirit_form.vpcf")
                .len(),
        );
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_KeeperOfTheLight.Illuminate.Charge") > 0,
        ),
        Expected::contract("Illuminate charge is heard aloud", (true, true)),
    );
    expect(
        wave_count,
        Expected::contract("one channelled Illuminate wave is drawn", 1),
    );
    expect(
        spirits,
        Expected::contract("no spirit stands beside a Keeper who channels himself", 0),
    );
}

#[test]
fn spells_of_keeper_of_the_light_are_seen_and_heard() {
    let mut duel = against_pudge(500);
    duel.cast("keeper_of_the_light_chakra_magic", Aim::Own);
    let (_, chakra) = watch_peak(&mut duel, "/keeper_chakra_magic.vpcf", 70);
    expect(
        chakra > 0,
        Expected::contract("Chakra Magic is drawn", true),
    );
    duel.expect_heard(&[("Hero_KeeperOfTheLight.ChakraMagic.Target", 1)]);

    duel.ticks(60);
    duel.screen.forget();
    duel.cast("keeper_of_the_light_blinding_light", Aim::UnderFoe);
    let (mut aoe, mut debuff) = (0, 0);
    for _ in 0..70 {
        duel.ticks(1);
        aoe = aoe.max(
            duel.screen
                .drawn("/keeper_of_the_light_blinding_light_aoe.vpcf"),
        );
        debuff = debuff.max(
            duel.screen
                .drawn("/keeper_of_the_light_blinding_light_debuff.vpcf"),
        );
    }
    expect(
        (aoe > 0, debuff > 0),
        Expected::contract("Blinding Light burst and debuff are drawn", (true, true)),
    );
    duel.expect_heard(&[("Hero_KeeperOfTheLight.BlindingLight", 1)]);

    duel.ticks(60);
    duel.screen.forget();
    duel.cast("keeper_of_the_light_spirit_form", Aim::Nobody);
    let (mut ambient, mut coat) = (0, 0);
    for _ in 0..70 {
        duel.ticks(1);
        ambient = ambient.max(
            duel.screen
                .drawn("/keeper_of_the_light_spirit_form_ambient.vpcf"),
        );
        coat = coat.max(
            duel.screen
                .effects("/status_effect_keeper_spirit_form.vpcf")
                .len(),
        );
    }
    expect(
        (ambient > 0, coat > 0),
        Expected::contract("Spirit Form ambient and status coat appear", (true, true)),
    );
    duel.expect_heard(&[("Hero_KeeperOfTheLight.SpiritForm", 1)]);
}

#[test]
fn the_light_of_a_keeper_flies_from_his_staff_to_whom_it_is_heard_to_strike() {
    let mut duel = against_pudge(550);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let (_, bolt) = watch_peak(&mut duel, "/keeper_of_the_light_base_attack.vpcf", 36);
    expect(
        bolt > 0,
        Expected::contract("Keeper's attack bolt is drawn", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_KeeperOfTheLight.PreAttack") > 0,
            duel.screen.heard("Hero_KeeperOfTheLight.Attack") > 0,
            duel.screen.heard("Hero_KeeperOfTheLight.ProjectileImpact") > 0,
        ),
        Expected::contract(
            "pre-attack, launch, and impact are heard aloud",
            (true, true, true, true),
        ),
    );
}
