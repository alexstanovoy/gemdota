//! What Grimstroke shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_audio::Decision;
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn clear_unheard(duel: &mut Duel) {
    let _ = duel.screen.presenter.client_mut().take_unheard();
}

#[track_caller]
fn expect_no_dropped_sounds(duel: &mut Duel) {
    let dropped: Vec<String> = duel
        .screen
        .presenter
        .client_mut()
        .take_unheard()
        .into_iter()
        .filter(|missed| {
            if missed.why == Decision::Repeat {
                return false;
            }
            let why = format!("{:?}", missed.why);
            !["calc_distant_dsp", "Hero_Axe.Footsteps.Automaton"]
                .iter()
                .any(|known| why.contains(known))
        })
        .map(|missed| format!("{} {:?}", missed.event, missed.why))
        .collect();
    expect(
        dropped,
        Expected::contract("no stock sound is dropped", Vec::<String>::new()),
    );
}

fn against_still_axe(away: [i32; 2]) -> Duel {
    let mut duel = Duel::alone(HeroId::GRIMSTROKE);
    let foe = duel.summon(HeroId::AXE, true, away);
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
    clear_unheard(&mut duel);
    duel
}

#[test]
#[ignore = "red: GD-G08-009: Phantom's Embrace draws no return ink trail and plays no InkCreature.Returned sound"]
fn grimstroke_ink_creature_returns_seen_and_heard() {
    let mut duel = against_still_axe([450, 0]);
    duel.cast("grimstroke_ink_creature", Aim::Foe);
    let mut phantom = 0;
    for _ in 0..60 {
        duel.ticks(1);
        phantom = phantom.max(duel.screen.drawn("grimstroke_phantom_ambient"));
    }
    let mut trail = 0;
    for _ in 0..170 {
        duel.ticks(1);
        trail = trail.max(duel.screen.drawn("grimstroke_phantom_return"));
    }

    expect(
        (
            phantom > 0,
            duel.screen.heard("Hero_Grimstroke.InkCreature.Attack") >= 1,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "the phantom latches onto Axe and attacks aloud",
            (true, true, true),
        ),
    );
    expect_no_dropped_sounds(&mut duel);
    let returned = duel.screen.heard("Hero_Grimstroke.InkCreature.Returned");
    expect(
        (trail > 0, returned),
        Expected::contract(
            "the returning phantom draws its ink trail and plays InkCreature.Returned once",
            (true, 1),
        ),
    );
}

#[test]
fn grimstroke_dies_into_a_pool_of_ink() {
    let mut duel = Duel::alone(HeroId::GRIMSTROKE);
    duel.ticks(30);
    duel.screen.forget();
    clear_unheard(&mut duel);

    duel.cheat(Cheat::Suicide);
    let mut pool = 0;
    for _ in 0..90 {
        duel.ticks(1);
        pool = pool.max(duel.screen.drawn("grimstroke_death"));
    }

    expect(
        (pool > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "Grimstroke dies into a drawn pool of ink and sounds aloud",
            (true, true),
        ),
    );
    expect_no_dropped_sounds(&mut duel);
}

#[test]
fn grimstroke_swell_and_chain_are_seen_and_heard() {
    let mut duel = against_still_axe([400, 0]);
    let partner = duel.summon(HeroId::LION, true, [450, 320]);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.cheat(Cheat::Control {
        target: Target::Unit(partner),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3_000).expect("valid ticks"),
    });
    duel.ticks(10);
    duel.screen.forget();
    clear_unheard(&mut duel);

    duel.cast("grimstroke_spirit_walk", Aim::Own);
    let mut buff = false;
    let mut burst = false;
    for _ in 0..100 {
        duel.ticks(1);
        buff |= duel.screen.drawn("grimstroke_ink_swell_buff") > 0;
        burst |= duel.screen.drawn("grimstroke_ink_swell_aoe") > 0;
    }

    duel.cast("grimstroke_soul_chain", Aim::Foe);
    let mut chain = 0;
    for _ in 0..40 {
        duel.ticks(1);
        chain = chain.max(duel.screen.drawn("grimstroke_soulchain.vpcf"));
    }

    expect(
        (
            buff,
            burst,
            chain > 0,
            duel.screen.heard("Hero_Grimstroke.SoulChain.Target") >= 1,
        ),
        Expected::contract(
            "Ink Swell coats and bursts, and Soulbind chains both foes",
            (true, true, true, true),
        ),
    );
    duel.expect_heard(&[
        ("Hero_Grimstroke.InkSwell.Cast", 1),
        ("Hero_Grimstroke.SoulChain.Cast", 1),
    ]);
    expect_no_dropped_sounds(&mut duel);
}

#[test]
#[ignore = "red: GD-G08-018: Soulbind draws no grimstroke_soulchain_proc effect when a spell leaps to the bound partner"]
fn grimstroke_chain_shows_a_spell_leap_along_it() {
    let mut duel = against_still_axe([400, 0]);
    let partner = duel.summon(HeroId::LION, true, [450, 320]);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.cheat(Cheat::Control {
        target: Target::Unit(partner),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3_000).expect("valid ticks"),
    });
    duel.ticks(10);
    duel.screen.forget();
    clear_unheard(&mut duel);

    duel.cast("grimstroke_soul_chain", Aim::Foe);
    let mut chain = 0;
    for _ in 0..35 {
        duel.ticks(1);
        chain = chain.max(duel.screen.drawn("grimstroke_soulchain.vpcf"));
    }

    duel.cast("grimstroke_ink_creature", Aim::Foe);
    let mut leap = 0;
    for _ in 0..40 {
        duel.ticks(1);
        leap = leap.max(duel.screen.drawn("grimstroke_soulchain_proc"));
    }
    let phantoms = duel
        .units(|unit| {
            unit.template
                .and_then(|template| template.key())
                .filter(|key| key.contains("ink_creature"))
        })
        .len();

    expect(
        (
            chain > 0,
            duel.screen.heard("Hero_Grimstroke.InkCreature.Spawn") >= 1,
            phantoms,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Soulbind holds both foes and Phantom's Embrace spawns two phantoms aloud",
            (true, true, 2, true),
        ),
    );
    expect_no_dropped_sounds(&mut duel);
    expect(
        (leap, leap > 0),
        Expected::contract(
            "Soulbind draws grimstroke_soulchain_proc when the spell leaps",
            (leap, true),
        ),
    );
}
