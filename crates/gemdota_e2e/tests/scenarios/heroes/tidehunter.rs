//! What Tidehunter shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{AbilityId, AbilitySlot, Cheat, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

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

fn calm(duel: &mut Duel) {
    duel.screen.order(Action::Stop);
    duel.cheat(Cheat::Control {
        target: Target::None,
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3000).expect("within bounds"),
    });
    duel.ticks(4);
}

#[test]
fn kit_of_tidehunter_is_seen_and_heard() {
    let mut duel = Duel::against(HeroId::TIDEHUNTER, HeroId::AXE, [350, 0]);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(4);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(4);
    duel.cheat(Cheat::MaxAbilities);
    duel.ticks(20);
    calm(&mut duel);
    let spells = [
        (
            "tidehunter_gush",
            Aim::UnderFoe,
            "tidehunter_gush_upgrade",
            "Ability.GushCast",
        ),
        (
            "tidehunter_kraken_shell",
            Aim::Nobody,
            "tidehunter_shell",
            "Hero_Tidehunter.KrakenShell",
        ),
        (
            "tidehunter_anchor_smash",
            Aim::Nobody,
            "tidehunter_anchor_hero",
            "Hero_Tidehunter.AnchorSmash",
        ),
        (
            "tidehunter_ravage",
            Aim::Nobody,
            "tidehunter_spell_ravage",
            "Ability.Ravage",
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
                "each Tidehunter spell is drawn and heard aloud",
                (spell, true, true, true),
            ),
        );
        duel.cheat(Cheat::Refresh);
        duel.ticks(4);
    }
}

#[test]
fn plain_gush_flies_and_splashes() {
    let mut duel = Duel::against(HeroId::TIDEHUNTER, HeroId::AXE, [600, 0]);
    calm(&mut duel);
    let far = duel.summon(HeroId::SVEN, true, [0, 600]);
    duel.ticks(40);
    duel.screen.forget();
    let gush = AbilityId::from_key("tidehunter_gush").expect("gush");
    let slot = duel
        .read(duel.own(), |own| {
            own.abilities.iter().position(|held| held.id == gush)
        })
        .expect("gush slot");
    duel.screen.order(Action::Cast(
        AbilitySlot::new(slot as u8).expect("valid slot"),
        Target::Unit(far),
    ));
    let (mut flight, mut slow) = (0, 0);
    for _ in 0..56 {
        duel.ticks(1);
        flight = flight.max(exact_drawn(&duel, "tidehunter_gush"));
        slow = slow.max(exact_drawn(&duel, "tidehunter_gush_slow"));
    }
    expect(
        (
            flight > 0,
            slow > 0,
            duel.screen.heard("Ability.GushCast") > 0,
            duel.screen.heard("Ability.GushImpact") > 0,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "plain Gush flies, slows, and sounds on cast and splash",
            (true, true, true, true, true),
        ),
    );
}
