//! What Largo shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_testkit::{Expected, expect};

#[test]
fn croak_and_songs_of_largo_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::LARGO, HeroId::PUDGE, [350, 0]);
    duel.cast("largo_croak_of_genius", Aim::Own);
    let mut croak = 0;
    for _ in 0..70 {
        duel.ticks(1);
        croak = croak.max(duel.screen.drawn("/largo_croak_genius_buff.vpcf"));
    }
    expect(
        croak > 0,
        Expected::contract("Croak of Genius buff is drawn", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Largo.CroakOfGenius.Cast") > 0,
            duel.screen.heard("Hero_Largo.CroakOfGenius.Target") > 0,
        ),
        Expected::contract(
            "Croak of Genius cast and target are heard aloud",
            (true, true, true),
        ),
    );

    duel.ticks(60);
    duel.screen.forget();
    duel.cast("largo_amphibian_rhapsody", Aim::Nobody);
    duel.ticks(30);
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Largo.AmphibianRhapsody.ToggleOn") > 0,
        ),
        Expected::contract("Amphibian Rhapsody toggle-on is heard aloud", (true, true)),
    );

    duel.ticks(30);
    duel.screen.forget();
    duel.cast("largo_song_double_time", Aim::Nobody);
    let mut double_time = 0;
    for _ in 0..70 {
        duel.ticks(1);
        double_time = double_time.max(duel.screen.drawn("/largo_amphibian_rhapsody_aoe.vpcf"));
    }
    expect(
        double_time > 0,
        Expected::contract("Double Time song ring is drawn", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen
                .heard("Hero_Largo.AmphibianRhapsody.Buff.Target")
                > 0,
        ),
        Expected::contract("Double Time song buff is heard aloud", (true, true)),
    );

    // Wait to the next 1-second rhythm beat (150 ticks total from Double Time) before strumming.
    duel.ticks(80);
    duel.screen.forget();
    duel.cast("largo_song_good_vibrations", Aim::Nobody);
    let mut vibrations = 0;
    for _ in 0..70 {
        duel.ticks(1);
        vibrations = vibrations.max(duel.screen.drawn("/largo_amphibian_rhapsody_heal.vpcf"));
    }
    expect(
        vibrations > 0,
        Expected::contract("Good Vibrations heal effect is drawn", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen
                .heard("Hero_Largo.AmphibianRhapsody.Buff.Target")
                > 0,
        ),
        Expected::contract("Good Vibrations song buff is heard aloud", (true, true)),
    );
}
