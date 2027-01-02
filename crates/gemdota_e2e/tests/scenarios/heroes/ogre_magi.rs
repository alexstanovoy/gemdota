//! What Ogre Magi shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn hold_foe(duel: &mut Duel) {
    let foe = duel.foe.expect("a foe");
    for control in [ControlKind::Root, ControlKind::Disarm] {
        duel.cheat(Cheat::Control {
            target: Target::Unit(foe),
            control,
            ticks: ModifierTicks::new(9000).expect("valid ticks"),
        });
    }
}

fn disarm_caster(duel: &mut Duel) {
    let own = duel.own();
    duel.cheat(Cheat::Control {
        target: Target::Unit(own),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(9000).expect("valid ticks"),
    });
}

fn heal_foe(duel: &mut Duel) {
    let foe = duel.foe.expect("a foe");
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    let hp = CheatHp::new(max_hp).expect("valid hp");
    duel.cheat(Cheat::SetVitals {
        target: Target::Unit(foe),
        vitals: CheatVitals::Hp(hp),
    });
}

#[test]
#[ignore = "red: GD-G15-015: Multicast counter stays at 2 instead of counting up to the actual hit count"]
fn a_multicast_counts_up_to_how_many_times_it_struck() {
    let mut duel = Duel::against(HeroId::OGRE_MAGI, HeroId::AXE, [450, 0]);
    let foe = duel.foe.expect("a foe");
    hold_foe(&mut duel);
    disarm_caster(&mut duel);

    for _ in 0..16 {
        duel.screen.order(Action::Hold);
        duel.cheat(Cheat::Refresh);
        hold_foe(&mut duel);
        disarm_caster(&mut duel);
        heal_foe(&mut duel);
        duel.ticks(10);
        duel.screen.forget();

        duel.cast("ogre_magi_fireblast", Aim::Foe);
        let mut hp = duel.read(foe, |unit| unit.hp);
        let mut blows = 0usize;
        let mut max_counter: Option<f32> = None;
        let mut counter_whole = 0;
        for _ in 0..90 {
            duel.ticks(1);
            let now = duel.read(foe, |unit| unit.hp);
            blows += usize::from(hp - now >= 100);
            hp = now;
            counter_whole =
                counter_whole.max(duel.screen.drawn_whole("/ogre_magi_multicast_counter.vpcf"));
            for fx in duel.screen.effects("/ogre_magi_multicast_counter.vpcf") {
                if drawn(&fx) > 0 {
                    max_counter =
                        Some(max_counter.map_or(fx.points[1][0], |m| m.max(fx.points[1][0])));
                }
            }
        }
        if blows < 3 {
            continue;
        }
        expect(
            (
                duel.screen.peak() > 0.05,
                duel.screen.heard("Hero_OgreMagi.Fireblast.Target") > 0,
                counter_whole > 0,
            ),
            Expected::contract(
                "Fireblast is heard aloud and the Multicast counter renders whole",
                (true, true, true),
            ),
        );
        expect(
            max_counter,
            Expected::contract(
                "the Multicast counter reaches the number of strikes",
                Some(blows as f32),
            ),
        );
        return;
    }
    panic!("Ogre Magi never rolled a 3x or 4x Multicast within 16 casts");
}

#[test]
#[ignore = "red: GD-G15-002: Multicast hit count sound Hero_OgreMagi.Fireblast.x{n} is missing"]
fn a_multicast_is_heard_by_how_many_times_it_strikes() {
    let mut duel = Duel::against(HeroId::OGRE_MAGI, HeroId::AXE, [300, 0]);
    let foe = duel.foe.expect("a foe");
    hold_foe(&mut duel);
    disarm_caster(&mut duel);

    for _ in 0..16 {
        duel.screen.order(Action::Hold);
        duel.cheat(Cheat::Refresh);
        hold_foe(&mut duel);
        disarm_caster(&mut duel);
        heal_foe(&mut duel);
        duel.ticks(10);
        duel.screen.forget();

        duel.cast("ogre_magi_fireblast", Aim::Foe);
        let mut hp = duel.read(foe, |unit| unit.hp);
        let mut blows = 0usize;
        let mut word_whole = 0;
        for _ in 0..90 {
            duel.ticks(1);
            let now = duel.read(foe, |unit| unit.hp);
            blows += usize::from(hp - now >= 100);
            hp = now;
            word_whole = word_whole.max(duel.screen.drawn_whole("/ogre_magi_multicast.vpcf"));
        }
        if blows < 3 {
            continue;
        }
        expect(
            word_whole > 0,
            Expected::contract("the Multicast word renders whole", true),
        );
        expect(
            duel.screen.peak() > 0.05,
            Expected::contract("Multicast is heard aloud", true),
        );
        let event = format!("Hero_OgreMagi.Fireblast.x{}", (blows - 1).min(3));
        expect(
            (event.as_str(), duel.screen.heard(&event)),
            Expected::contract(
                "the exact Multicast sound for the strike count is heard",
                (event.as_str(), 1),
            ),
        );
        return;
    }
    panic!("Ogre Magi never rolled a Multicast within 16 casts");
}

#[test]
fn an_unrefined_fireblast_bursts_in_fire() {
    let mut duel = Duel::against(HeroId::OGRE_MAGI, HeroId::AXE, [300, 0]);
    hold_foe(&mut duel);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(10);
    duel.screen.forget();

    duel.cast("ogre_magi_unrefined_fireblast", Aim::Foe);
    let mut stunned = 0;
    let mut burst = 0;
    for _ in 0..50 {
        duel.ticks(1);
        stunned = stunned.max(duel.screen.drawn_whole("/generic_stunned.vpcf"));
        burst = burst.max(duel.screen.drawn_whole("/ogre_magi_unr_fireblast.vpcf"));
    }
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_OgreMagi.Fireblast.Target") > 0,
        ),
        Expected::contract("Unrefined Fireblast is heard aloud", (true, true)),
    );
    expect(
        (stunned > 0, burst > 0),
        Expected::contract(
            "Unrefined Fireblast stuns the foe and bursts in fire whole",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G15-011: Ignite damage tick sound Hero_OgreMagi.Ignite.Damage is missing"]
fn ignite_sizzles_with_every_tick_of_its_damage() {
    let mut duel = Duel::against(HeroId::OGRE_MAGI, HeroId::AXE, [450, 0]);
    let foe = duel.foe.expect("a foe");
    hold_foe(&mut duel);
    disarm_caster(&mut duel);
    heal_foe(&mut duel);
    duel.ticks(5);
    duel.screen.forget();

    duel.cast("ogre_magi_ignite", Aim::Foe);
    let mut hp = duel.read(foe, |unit| unit.hp);
    let mut damage_ticks = 0usize;
    let mut debuff_whole = 0;
    for _ in 0..125 {
        duel.ticks(1);
        let now = duel.read(foe, |unit| unit.hp);
        if hp - now >= 15 {
            damage_ticks += 1;
        }
        hp = now;
        debuff_whole = debuff_whole.max(duel.screen.drawn_whole("/ogre_magi_ignite_debuff.vpcf"));
    }

    expect(
        debuff_whole > 0,
        Expected::contract("Ignite burn effect renders whole on the enemy", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen.heard("Hero_OgreMagi.Ignite.Cast") > 0,
        ),
        Expected::contract("Ignite cast is heard aloud", (true, true)),
    );
    expect(
        (damage_ticks, damage_ticks >= 2),
        Expected::contract("Ignite ticks damage multiple times", (damage_ticks, true)),
    );
    let sizzles = duel.screen.heard("Hero_OgreMagi.Ignite.Damage");
    expect(
        sizzles,
        Expected::contract(
            "Ignite plays one Hero_OgreMagi.Ignite.Damage for each damage tick",
            damage_ticks,
        ),
    );
}
