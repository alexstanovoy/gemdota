//! What Snapfire shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, HeroId, Target};
use gemdota_testkit::{Expected, expect};

fn against_axe(away: i32) -> Duel {
    Duel::against(HeroId::SNAPFIRE, HeroId::AXE, [away, 0])
}

fn mend_foe(duel: &mut Duel) {
    let foe = duel.foe.expect("a foe");
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    if let Some(hp) = CheatHp::new(max_hp) {
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(hp),
        });
        duel.ticks(4);
    }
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

#[test]
fn snapfire_casts_the_spells_with_their_effects_and_sounds() {
    let mut duel = against_axe(500);
    let spells = [
        (
            "snapfire_scatterblast",
            Aim::UnderFoe,
            "hero_snapfire_shotgun_debuff",
            "Hero_Snapfire.Shotgun.Fire",
        ),
        (
            "snapfire_lil_shredder",
            Aim::Nobody,
            "hero_snapfire_shells_buff",
            "Hero_Snapfire.ExplosiveShells.Cast",
        ),
        (
            "snapfire_mortimer_kisses",
            Aim::UnderFoe,
            "snapfire_lizard_blobs_arced",
            "Hero_Snapfire.MortimerBlob.Launch",
        ),
        (
            "snapfire_firesnap_cookie",
            Aim::Own,
            "hero_snapfire_cookie_receive",
            "Hero_Snapfire.FeedCookie.Cast",
        ),
    ];
    for (spell, aim, effect, sound) in spells {
        mend_foe(&mut duel);
        duel.screen.forget();
        duel.cast(spell, aim);
        let (mut seen, mut heard) = (false, false);
        for _ in 0..60 {
            duel.ticks(1);
            seen |= duel.screen.drawn(effect) > 0;
            heard |= duel.screen.heard(sound) > 0;
            if seen && heard {
                break;
            }
        }
        duel.ticks(4);
        expect(
            (spell, seen, heard, duel.screen.peak() > 0.05),
            Expected::contract(
                "each Snapfire spell is drawn and heard aloud",
                (spell, true, true, true),
            ),
        );
        duel.ticks(75);
    }
}

#[test]
#[ignore = "red: GD-G20-006: the cone blast of Scatterblast is never drawn"]
fn scatterblast_is_seen_to_leave_the_gun() {
    let mut duel = against_axe(500);
    duel.cast("snapfire_scatterblast", Aim::UnderFoe);
    let mut fired = false;
    let mut blast = 0;
    for _ in 0..40 {
        duel.ticks(1);
        blast = blast.max(exact_drawn(&duel, "hero_snapfire_shotgun"));
        if duel.screen.heard("Hero_Snapfire.Shotgun.Fire") > 0 {
            fired = true;
            break;
        }
    }
    for _ in 0..12 {
        duel.ticks(1);
        blast = blast.max(exact_drawn(&duel, "hero_snapfire_shotgun"));
    }
    expect(
        (fired, duel.screen.peak() > 0.05),
        Expected::contract("Scatterblast fires aloud", (true, true)),
    );
    expect(
        blast > 0,
        Expected::contract("the Scatterblast cone effect is drawn", true),
    );
}

#[test]
#[ignore = "red: GD-G20-028: Scatterblast impact on struck enemies is alive but draws no particles"]
fn scatterblast_is_seen_to_strike_its_target() {
    let mut duel = against_axe(500);
    let foe = duel.foe.expect("a foe");
    let before_hp = duel.read(foe, |unit| unit.hp);
    duel.cast("snapfire_scatterblast", Aim::UnderFoe);
    let (mut fired, mut struck, mut debuff, mut impact) = (false, false, 0u32, 0u32);
    for _ in 0..60 {
        duel.ticks(1);
        fired |= duel.screen.heard("Hero_Snapfire.Shotgun.Fire") > 0;
        struck |= duel.read(foe, |unit| unit.hp) < before_hp;
        debuff = debuff.max(duel.screen.drawn("hero_snapfire_shotgun_debuff"));
        impact = impact.max(duel.screen.drawn("hero_snapfire_shotgun_impact"));
    }
    expect(
        (fired, struck, debuff > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "Scatterblast fires aloud and strikes the enemy",
            (true, true, true, true),
        ),
    );
    expect(
        impact > 0,
        Expected::contract(
            "Scatterblast draws its impact effect on the struck enemy",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G20-016: Firesnap Cookie without the Shard sends a Mortimer Kisses blob after it"]
fn a_cookie_without_the_shard_sends_no_blob_after_it() {
    let mut duel = against_axe(900);
    duel.friend = Some(duel.summon(HeroId::LION, false, [350, 0]));
    duel.ticks(12);
    duel.screen.forget();
    duel.cast("snapfire_firesnap_cookie", Aim::Friend);
    let (mut thrown, mut blob) = (false, false);
    for _ in 0..30 {
        duel.ticks(1);
        blob |= duel.screen.drawn("snapfire_lizard_blobs_arced") > 0;
        if duel.screen.drawn("hero_snapfire_cookie_projectile") > 0 {
            thrown = true;
            break;
        }
    }
    for _ in 0..14 {
        duel.ticks(1);
        blob |= duel.screen.drawn("snapfire_lizard_blobs_arced") > 0;
    }
    expect(
        thrown,
        Expected::contract("the cookie projectile is drawn", true),
    );
    duel.expect_heard(&[("Hero_Snapfire.FeedCookie.Consume", 1)]);
    let spat = duel.screen.heard("Hero_Snapfire.MortimerBlob.Launch");
    expect(
        (blob, spat),
        Expected::contract("no Mortimer Kisses blob follows a plain cookie", (false, 0)),
    );
}

#[test]
#[ignore = "red: GD-G20-024: Firesnap Cookie is silent while flying to an ally"]
fn a_cookie_is_heard_to_fly_to_an_ally() {
    let mut duel = against_axe(900);
    duel.friend = Some(duel.summon(HeroId::LION, false, [450, 0]));
    duel.ticks(12);
    duel.screen.forget();
    duel.cast("snapfire_firesnap_cookie", Aim::Friend);
    let mut thrown = false;
    for _ in 0..30 {
        duel.ticks(1);
        if duel.screen.drawn("hero_snapfire_cookie_projectile") > 0 {
            thrown = true;
            break;
        }
    }
    duel.ticks(20);
    expect(
        (thrown, duel.screen.peak() > 0.05),
        Expected::contract("the cookie flies aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_Snapfire.FeedCookie.Projectile"),
        Expected::contract("the cookie projectile sound is heard once", 1),
    );
}
