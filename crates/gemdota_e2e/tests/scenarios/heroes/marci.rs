//! What Marci shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{AbilitySlot, HeroId, Target, Vec2};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn against_axe(away: i32) -> Duel {
    Duel::against(HeroId::MARCI, HeroId::AXE, [away, 0])
}

#[test]
#[ignore = "red: GD-G12-002: Dispose landing impact and stun sounds are silent"]
fn whom_a_grapple_throws_is_seen_and_heard_to_land() {
    let mut duel = against_axe(200);
    duel.cast("marci_grapple", Aim::Foe);
    let (mut throw_whole, mut land_whole) = (0, 0);
    for _ in 0..40 {
        duel.ticks(1);
        throw_whole = throw_whole.max(duel.screen.drawn_whole("/marci_grapple.vpcf"));
        land_whole = land_whole.max(duel.screen.drawn_whole("/marci_dispose_land_aoe.vpcf"));
    }
    expect(
        (throw_whole > 0, land_whole > 0),
        Expected::contract(
            "Dispose throw and landing shock wave render whole",
            (true, true),
        ),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Marci.Grapple.Cast") > 0,
            duel.screen.heard("Hero_Marci.Grapple.Target") > 0,
        ),
        Expected::contract(
            "Dispose cast and target sounds are heard aloud",
            (true, true, true),
        ),
    );
    expect(
        (
            duel.screen.heard("Hero_Marci.Grapple.Impact") > 0,
            duel.screen.heard("Hero_Marci.Grapple.Stun") > 0,
        ),
        Expected::contract("Dispose landing impact and stun are heard", (true, true)),
    );
}

#[test]
#[ignore = "red: GD-G12-003: Rebound leap and landing blast and sounds are missing"]
fn a_rebound_is_seen_and_heard_to_leap_and_to_land() {
    let mut duel = against_axe(1500);
    let ally = duel.summon(HeroId::LUNA, false, [-400, 0]);
    duel.ticks(10);
    duel.screen.forget();
    let ally_pos = duel.read(ally, |unit| unit.pos);
    let end = ally_pos + Vec2::from_ints(780, 0);
    let slot = duel
        .read(duel.own(), |unit| {
            unit.abilities
                .iter()
                .position(|ab| ab.id.key() == Some("marci_companion_run"))
        })
        .expect("Marci has Rebound");
    duel.screen.order(Action::Cast(
        AbilitySlot::new(slot as u8).expect("valid slot"),
        Target::VectorUnit { unit: ally, end },
    ));
    let (mut bounce_drawn, mut bounce_whole, mut impact_whole) = (0, 0, 0);
    for _ in 0..30 {
        duel.ticks(1);
        bounce_drawn = bounce_drawn.max(duel.screen.drawn("/marci_rebound_bounce.vpcf"));
        bounce_whole = bounce_whole.max(duel.screen.drawn_whole("/marci_rebound_bounce.vpcf"));
        impact_whole =
            impact_whole.max(duel.screen.drawn_whole("/marci_rebound_bounce_impact.vpcf"));
    }
    expect(
        bounce_drawn > 0,
        Expected::contract("Rebound bounce is drawn", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Marci.Rebound.Cast") > 0,
        ),
        Expected::contract("Rebound cast is heard aloud", (true, true)),
    );
    expect(
        (
            duel.screen.heard("Hero_Marci.Rebound.Leap") > 0,
            duel.screen.heard("Hero_Marci.Rebound.Ally") > 0,
            duel.screen.heard("Hero_Marci.Rebound.Impact") > 0,
            impact_whole > 0,
            bounce_whole > 0,
        ),
        Expected::contract(
            "Rebound leap, ally, and landing blast are seen whole and heard",
            (true, true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G12-004: Unleash final flurry pulse is seen but silent"]
fn the_last_punch_of_an_unleash_is_seen_and_heard_to_pulse() {
    let mut duel = against_axe(150);
    duel.cast("marci_unleash", Aim::Nobody);
    duel.ticks(20);
    duel.screen.forget();
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Attack(Target::Unit(foe)));
    let mut pulse_whole = 0;
    for _ in 0..30 {
        duel.ticks(1);
        pulse_whole = pulse_whole.max(duel.screen.drawn_whole("/marci_unleash_pulse.vpcf"));
    }
    expect(
        pulse_whole > 0,
        Expected::contract("Unleash final pulse wave renders whole", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Marci.Flurry.Attack") > 0,
        ),
        Expected::contract("Unleash flurry punches are heard aloud", (true, true)),
    );
    expect(
        duel.screen.heard("Hero_Marci.Unleash.Pulse") > 0,
        Expected::contract("Unleash pulse sound is heard", true),
    );
}

#[test]
#[ignore = "red: GD-G12-016: Unleash flurry stack counter over Marci stays at zero"]
fn the_count_over_an_unleashed_marci_tells_how_many_punches_are_left() {
    let mut duel = against_axe(150);
    let read_counter = |duel: &Duel| {
        duel.screen
            .effects("/marci_unleash_stack.vpcf")
            .into_iter()
            .next()
            .map(|effect| {
                let p = effect.points[1];
                if p[1] > 0.0 {
                    p[0].round() as i32 * 10 + p[1].round() as i32
                } else {
                    p[0].round() as i32
                }
            })
    };
    let foe = duel.foe.expect("a foe");
    duel.cast("marci_unleash", Aim::Nobody);
    let mut initial = None;
    let mut after_punch = None;
    let mut counter_whole = 0;
    let mut ordered_attack = false;
    for _ in 0..32 {
        duel.ticks(1);
        counter_whole = counter_whole.max(duel.screen.drawn_whole("/marci_unleash_stack.vpcf"));
        let punched = duel.screen.heard("Hero_Marci.Flurry.Attack") > 0;
        if initial.is_none() && !punched {
            initial = read_counter(&duel);
        }
        if initial.is_some() && !ordered_attack && !punched {
            duel.screen.order(Action::Attack(Target::Unit(foe)));
            ordered_attack = true;
        }
        if punched {
            after_punch = read_counter(&duel);
            break;
        }
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_Marci.Unleash.Cast") > 0,
            duel.screen.heard("Hero_Marci.Flurry.Attack") > 0,
        ),
        Expected::contract(
            "Unleash cast and first flurry punch are heard aloud",
            (true, true, true),
        ),
    );
    let initial = initial.expect("the Unleash stack counter appears before the first punch");
    let after = after_punch.expect("the Unleash stack counter is live at the first flurry punch");
    expect(
        (initial, after, counter_whole > 0),
        Expected::contract(
            "the counter renders whole at five punches when Unleash begins and drops to four at the first punch",
            (5, 4, true),
        ),
    );
}
