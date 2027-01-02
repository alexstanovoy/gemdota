//! What Nyx Assassin shows and sounds like.
use super::super::duel::{Aim, Duel};
use super::super::screen::at;
use dotaoss_proto::{
    Cheat, CheatHp, CheatVitals, ControlKind, HeroId, ModifierTicks, Target, UnitView,
};
use gemdota_engine::api::{Action, Input};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn apart(point: [f32; 3], unit: &UnitView) -> f32 {
    let dx = point[0] - unit.pos.x.to_f32();
    let dy = point[1] - unit.pos.y.to_f32();
    (dx * dx + dy * dy).sqrt()
}

fn hold_foe(duel: &mut Duel) {
    let foe = duel.foe.expect("a foe");
    for control in [ControlKind::Root, ControlKind::Disarm] {
        duel.cheat(Cheat::Control {
            target: Target::Unit(foe),
            control,
            ticks: ModifierTicks::new(600).expect("valid ticks"),
        });
    }
}

#[test]
#[ignore = "red: GD-G15-007: Vendetta critical strike sound is missing and killing blow draws no effect"]
fn a_blow_out_of_vendetta_is_heard_as_a_critical_one() {
    let mut duel = Duel::against(HeroId::NYX_ASSASSIN, HeroId::AXE, [250, 0]);
    let foe = duel.foe.expect("a foe");
    hold_foe(&mut duel);
    duel.ticks(5);
    duel.screen.forget();

    // Surviving blow out of Vendetta.
    duel.cast("nyx_assassin_vendetta", Aim::Nobody);
    duel.ticks(35);
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut survive_whole = 0;
    for _ in 0..50 {
        duel.ticks(1);
        survive_whole = survive_whole.max(duel.screen.drawn_whole("/nyx_assassin_vendetta.vpcf"));
    }
    let survive_cast = duel.screen.heard("Hero_NyxAssassin.Vendetta") > 0;
    let survive_crit = duel.screen.heard("Hero_NyxAssassin.Vendetta.Crit") > 0;
    let survive_loud = duel.screen.peak() > 0.05;

    // Killing blow out of Vendetta against a low-health enemy, after the first burst clears.
    duel.screen.order(Action::Hold);
    for _ in 0..180 {
        duel.ticks(1);
        if duel
            .screen
            .effects("/nyx_assassin_vendetta.vpcf")
            .is_empty()
        {
            break;
        }
    }
    let low_hp = CheatHp::new(100).expect("valid hp");
    duel.cheat(Cheat::SetVitals {
        target: Target::Unit(foe),
        vitals: CheatVitals::Hp(low_hp),
    });
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("nyx_assassin_vendetta", Aim::Nobody);
    duel.ticks(35);
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut kill_whole = 0;
    for _ in 0..50 {
        duel.ticks(1);
        kill_whole = kill_whole.max(duel.screen.drawn_whole("/nyx_assassin_vendetta.vpcf"));
    }
    let killed = duel
        .units(|unit| (unit.id == foe && unit.hp > 0).then_some(unit.id))
        .is_empty();
    let kill_crit = duel.screen.heard("Hero_NyxAssassin.Vendetta.Crit") > 0;

    expect(
        (survive_whole > 0, survive_cast, survive_loud, killed),
        Expected::contract(
            "the surviving Vendetta cast is heard aloud and renders whole, and the second blow kills Axe",
            (true, true, true, true),
        ),
    );
    expect(
        (survive_crit, kill_whole > 0, kill_crit),
        Expected::contract(
            "Vendetta plays its crit sound on both blows and renders the killing blow whole too",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-017: Impale spikes do not run across the ground and hit spikes lack point 0"]
fn the_spikes_of_an_impale_run_to_whom_they_strike() {
    let mut duel = Duel::against(HeroId::NYX_ASSASSIN, HeroId::AXE, [500, 0]);
    let foe = duel.foe.expect("a foe");
    hold_foe(&mut duel);
    duel.ticks(5);
    duel.screen.forget();

    let enemy = duel.read(foe, |unit| unit.clone());
    duel.cast("nyx_assassin_impale", Aim::UnderFoe);
    let mut line_whole = 0;
    let mut hit_whole = 0;
    let mut hit_on_enemy = false;
    for _ in 0..45 {
        duel.ticks(1);
        line_whole = line_whole.max(duel.screen.drawn_whole("/nyx_assassin_impale.vpcf"));
        hit_whole = hit_whole.max(duel.screen.drawn_whole("/nyx_assassin_impale_hit.vpcf"));
        hit_on_enemy |= duel
            .screen
            .effects("/nyx_assassin_impale_hit.vpcf")
            .iter()
            .any(|fx| drawn(fx) > 0 && apart(fx.points[0], &enemy) < 100.0);
    }

    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_NyxAssassin.Impale") > 0,
        ),
        Expected::contract("Impale cast is heard aloud", (true, true)),
    );
    expect(
        (line_whole > 0, hit_whole > 0, hit_on_enemy),
        Expected::contract(
            "Impale line and hit spikes render whole and burst beneath the struck enemy",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-008: Spiked Carapace stun sound Hero_NyxAssassin.SpikedCarapace.Stun is missing"]
fn who_strikes_a_spiked_carapace_is_heard_to_be_stunned() {
    let mut duel = Duel::against(HeroId::NYX_ASSASSIN, HeroId::AXE, [150, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Hold);
    duel.ticks(5);
    duel.screen.forget();

    // Order Axe to attack Nyx Assassin, then raise Spiked Carapace.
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
        .input(now, Input::Select(stamp, foe))
        .expect("select foe");
    duel.screen.order(Action::Attack(Target::Unit(own)));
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
        .input(now, Input::Select(stamp, own))
        .expect("select own");

    duel.cast("nyx_assassin_spiked_carapace", Aim::Nobody);
    let mut hit_whole = 0;
    for _ in 0..60 {
        duel.ticks(1);
        hit_whole = hit_whole.max(
            duel.screen
                .drawn_whole("/nyx_assassin_spiked_carapace_hit.vpcf"),
        );
    }

    expect(
        hit_whole > 0,
        Expected::contract(
            "Spiked Carapace hit spikes render whole on the attacker",
            true,
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_NyxAssassin.SpikedCarapace") > 0,
        ),
        Expected::contract("Spiked Carapace activation is heard aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_NyxAssassin.SpikedCarapace.Stun") > 0,
        Expected::contract("Spiked Carapace stun is heard on the attacker", true),
    );
}
