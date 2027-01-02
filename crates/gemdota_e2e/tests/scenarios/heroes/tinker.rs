//! What Tinker shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn upgraded_against_axe(away: i32) -> Duel {
    let mut duel = Duel::against(HeroId::TINKER, HeroId::AXE, [away, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(4);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(4);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(20);
    duel.screen.order(Action::Stop);
    duel.cheat(Cheat::Control {
        target: Target::None,
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3000).expect("within bounds"),
    });
    duel.ticks(4);
    duel.screen.forget();
    duel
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

fn has_channel_bar(duel: &Duel) -> bool {
    let hud = duel.screen.presenter.client().match_hud().expect("a HUD");
    let bar = hud.ui().panel(hud.hud().channel_bar_panel());
    bar.expect("the channel bar").geometry.visible
}

fn visible_teleport_lights(duel: &Duel) -> Vec<String> {
    duel.screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|fx| fx.root.contains("/teleport_") && fx.draws.iter().any(|draw| draw.count > 0))
        .map(|fx| format!("{} @{}", fx.root, fx.started_micros / 1000))
        .collect()
}

fn deploy_turrets() -> (Duel, u32, u32) {
    let mut duel = upgraded_against_axe(550);
    duel.cast("tinker_deploy_turrets", Aim::UnderFoe);
    let (mut drop_ring, mut impact) = (0, 0);
    for _ in 0..105 {
        duel.ticks(1);
        drop_ring = drop_ring.max(exact_drawn(&duel, "tinker_turret_drop"));
        impact = impact.max(exact_drawn(&duel, "tinker_turret_drop_impact"));
    }
    expect(
        (
            duel.screen.heard("Hero_Tinker.Turret.Deploy") > 0,
            duel.screen.heard("Hero_TinkerTurret.Target") > 1,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("turrets deploy and hit the foe aloud", (true, true, true)),
    );
    (duel, drop_ring, impact)
}

#[test]
fn kit_of_tinker_is_seen_and_heard() {
    let mut duel = upgraded_against_axe(550);
    let spells = [
        (
            "tinker_deploy_turrets",
            Aim::UnderFoe,
            "tinker_turret_drop",
            "Hero_Tinker.Turret.Deploy",
        ),
        (
            "tinker_warp_grenade",
            Aim::Foe,
            "tinker_shard_warp_debuff",
            "Hero_Tinker.Warp.Target",
        ),
        (
            "tinker_rearm",
            Aim::Nobody,
            "tinker_rearm",
            "Hero_Tinker.Rearm",
        ),
    ];
    for (spell, aim, system, sound) in spells {
        duel.screen.forget();
        duel.cast(spell, aim);
        let mut drawn = 0;
        for _ in 0..56 {
            duel.ticks(1);
            drawn = drawn.max(exact_drawn(&duel, system));
        }
        expect(
            (
                spell,
                drawn > 0,
                duel.screen.heard(sound) > 0,
                duel.screen.peak() > 0.05,
            ),
            Expected::contract(
                "each Tinker spell is drawn and heard aloud",
                (spell, true, true, true),
            ),
        );
        duel.cheat(Cheat::Refresh);
        duel.ticks(4);
    }
}

#[test]
fn keen_teleport_broken_off_leaves_nothing_behind() {
    let mut duel = upgraded_against_axe(700);
    duel.ticks(60);
    duel.screen.forget();
    duel.cast("tinker_keen_teleport", Aim::Ground([0, -200]));
    let mut start = 0;
    for _ in 0..30 {
        duel.ticks(1);
        start = start.max(exact_drawn(&duel, "teleport_start"));
    }
    let hum = duel.screen.peak();
    expect(
        (
            duel.screen.heard("Portal.Loop_Disappear") > 0,
            start > 0,
            hum > 0.05,
        ),
        Expected::contract(
            "Keen Teleport channels in sight and sound",
            (true, true, true),
        ),
    );
    duel.screen.order(Action::Stop);
    duel.ticks(306);
    let left: Vec<_> = duel
        .screen
        .presenter
        .effect_snapshots()
        .into_iter()
        .filter(|fx| fx.root.contains("/teleport_"))
        .map(|fx| fx.root)
        .collect();
    expect(
        left,
        Expected::contract("no teleport effects remain long after stopping", Vec::new()),
    );
    duel.screen.forget();
    duel.ticks(30);
    let rest = duel.screen.peak();
    expect(
        (hum, rest, rest < hum / 2.0),
        Expected::contract("the channel hum has stopped", (hum, rest, true)),
    );
}

#[test]
#[ignore = "red: GD-G22-005: Laser draws no beam between Tinker and his target"]
fn laser_is_a_beam_from_tinker_to_his_foe() {
    let mut duel = upgraded_against_axe(550);
    duel.cast("tinker_laser", Aim::Foe);
    let mut beam = 0;
    for _ in 0..40 {
        duel.ticks(1);
        beam = beam.max(exact_drawn(&duel, "tinker_laser"));
    }
    duel.expect_heard(&[("Hero_Tinker.Laser", 1), ("Hero_Tinker.LaserImpact", 1)]);
    expect(
        beam > 0,
        Expected::contract("the Laser beam is drawn", true),
    );
}

#[test]
#[ignore = "red: GD-G22-006: March of the Machines draws no machines"]
fn march_of_the_machines_shows_its_machines() {
    let mut duel = upgraded_against_axe(400);
    let foe = duel.foe.expect("a foe");
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    if let Some(hp) = CheatHp::new(max_hp) {
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(hp),
        });
        duel.ticks(4);
    }
    let before_hp = duel.read(foe, |unit| unit.hp);
    duel.screen.forget();
    duel.cast("tinker_march_of_the_machines", Aim::UnderFoe);
    let (mut machines, mut lowest_hp) = (0, before_hp);
    for _ in 0..170 {
        duel.ticks(1);
        machines = machines.max(exact_drawn(&duel, "tinker_machine"));
        lowest_hp = lowest_hp.min(duel.read(foe, |unit| unit.hp));
    }
    duel.expect_heard(&[("Hero_Tinker.March_of_the_Machines", 1)]);
    let hurt = before_hp - lowest_hp;
    expect(
        hurt > 0,
        Expected::contract("the machines deal damage to the foe", true),
    );
    expect(
        machines > 0,
        Expected::contract("March of the Machines draws its machines", true),
    );
}

#[test]
#[ignore = "red: GD-G22-030: the turret drop ring lingers after the turrets land"]
fn turret_ring_goes_as_they_land() {
    let (duel, drop_ring, _) = deploy_turrets();
    expect(
        drop_ring > 0,
        Expected::contract("the turret drop ring is drawn while landing", true),
    );
    let left: Vec<_> = duel
        .screen
        .effects("/tinker_turret_drop.vpcf")
        .into_iter()
        .map(|fx| format!("{} @{}", fx.root, fx.started_micros / 1000))
        .collect();
    expect(
        left,
        Expected::contract("the drop ring is gone once turrets are firing", Vec::new()),
    );
}

#[test]
#[ignore = "red: GD-G22-031: deployed turrets land without their impact burst"]
fn turrets_land_in_a_burst() {
    let (_, _, impact) = deploy_turrets();
    expect(
        impact > 0,
        Expected::contract("turrets land with their impact burst drawn", true),
    );
}

#[test]
#[ignore = "red: GD-G22-034: March of the Machines sends up no launch flare"]
fn march_of_the_machines_sends_up_a_flare() {
    let mut duel = upgraded_against_axe(400);
    duel.cast("tinker_march_of_the_machines", Aim::UnderFoe);
    let mut flare = 0;
    for _ in 0..40 {
        duel.ticks(1);
        flare = flare.max(exact_drawn(&duel, "tinker_motm"));
    }
    duel.expect_heard(&[("Hero_Tinker.March_of_the_Machines", 1)]);
    expect(
        flare > 0,
        Expected::contract("March of the Machines draws its launch flare", true),
    );
}

#[test]
#[ignore = "red: GD-G22-037: a cancelled Keen Teleport leaves arrival flash effects behind"]
fn keen_teleport_broken_off_goes_without_a_flash() {
    let mut duel = upgraded_against_axe(700);
    duel.ticks(60);
    duel.screen.forget();
    duel.cast("tinker_keen_teleport", Aim::Ground([0, -200]));
    duel.ticks(30);
    expect(
        (
            duel.screen.heard("Portal.Loop_Disappear") > 0,
            duel.screen.peak() > 0.05,
            !visible_teleport_lights(&duel).is_empty(),
        ),
        Expected::contract("Keen Teleport channels lit and aloud", (true, true, true)),
    );
    duel.screen.order(Action::Stop);
    duel.ticks(10);
    expect(
        visible_teleport_lights(&duel),
        Expected::contract(
            "cancelled Keen Teleport leaves no teleport effects a third of a second later",
            Vec::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-038: a cancelled Town Portal Scroll leaves its teleport lights burning"]
fn town_portal_broken_off_goes_with_its_channel() {
    let mut duel = upgraded_against_axe(700);
    duel.ticks(60);
    duel.screen.forget();
    duel.cast("item_tpscroll", Aim::Ground([900, 0]));
    duel.ticks(30);
    expect(
        (
            duel.screen.heard("Portal.Loop_Disappear") > 0,
            duel.screen.peak() > 0.05,
            !visible_teleport_lights(&duel).is_empty(),
            has_channel_bar(&duel),
        ),
        Expected::contract(
            "Town Portal Scroll channels with lights, hum, and channel bar",
            (true, true, true, true),
        ),
    );
    duel.screen.order(Action::Stop);
    duel.ticks(10);
    expect(
        has_channel_bar(&duel),
        Expected::contract("the channel bar is gone", false),
    );
    expect(
        visible_teleport_lights(&duel),
        Expected::contract(
            "cancelled Town Portal Scroll leaves no teleport lights 10 ticks after stopping",
            Vec::new(),
        ),
    );
}
