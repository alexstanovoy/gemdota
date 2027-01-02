//! What Phantom Assassin shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{ActionPhase, Cheat, ControlKind, HeroId, ModifierTicks, SlotId, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};
use std::collections::BTreeMap;

#[test]
fn blur_makes_her_body_clear_as_glass() {
    let mut duel = Duel::against(HeroId::PHANTOM_ASSASSIN, HeroId::AXE, [900, 0]);
    let own = duel.own();
    duel.cast("phantom_assassin_blur", Aim::Nobody);
    duel.ticks(40);

    let blurred = duel.read(own, |unit| {
        unit.effects
            .iter()
            .any(|fx| fx.id.key() == Some("modifier_phantom_assassin_blur_active"))
    });
    let smoke_drawn = duel.screen.drawn("/phantom_assassin_active_blur.vpcf");
    let snap = duel.screen.presenter.match_snapshot(at(duel.screen.now));
    let frame = snap.frame.as_ref().expect("a match is on");
    let hero = frame.hero(SlotId::of::<0>()).expect("own hero");
    let clear = duel.screen.presenter.client().unit_is_invisible(hero.key());

    duel.expect_heard(&[("Hero_PhantomAssassin.Blur", 1)]);
    expect(
        (blurred, smoke_drawn > 0, clear),
        Expected::contract(
            "Blur activates its modifier, draws its smoke, and renders Phantom Assassin translucent",
            (true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G16-034: Coup de Grace uses a plain attack swing instead of ACT_DOTA_ATTACK_EVENT and its crit trail"]
fn coup_de_grace_is_struck_with_a_swing_of_its_own() {
    let mut duel = Duel::against(HeroId::PHANTOM_ASSASSIN, HeroId::AXE, [300, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");
    for control in [ControlKind::Root, ControlKind::Disarm] {
        duel.cheat(Cheat::Control {
            target: Target::Unit(foe),
            control,
            ticks: ModifierTicks::new(1200).expect("valid ticks"),
        });
    }
    duel.ticks(5);
    duel.screen.forget();

    duel.cast("phantom_assassin_stifling_dagger", Aim::Foe);
    duel.ticks(25);
    duel.screen.order(Action::Attack(Target::Unit(foe)));

    let mut plain_trail = 0;
    let mut crit_trail = 0;
    let mut crit_impact = 0;
    let mut windup_sequences: BTreeMap<u32, String> = BTreeMap::new();
    let mut after_crit = None::<usize>;
    for _ in 0..400 {
        duel.ticks(1);
        plain_trail = plain_trail.max(duel.screen.drawn("/phantom_assassin_attack_blur_b.vpcf"));
        crit_trail = crit_trail.max(duel.screen.drawn("/phantom_assassin_attack_blur_crit.vpcf"));
        crit_impact = crit_impact.max(duel.screen.drawn("/phantom_assassin_crit_impact.vpcf"));
        if let Some(action) = duel.read(own, |unit| unit.action)
            && action.phase == ActionPhase::AttackWindup
        {
            let began = action.began.index();
            if let Some(seq) = duel.screen.presenter.client().cast().sequence(own) {
                windup_sequences
                    .entry(began)
                    .or_insert_with(|| seq.to_owned());
            }
        }
        if duel.screen.heard("Hero_PhantomAssassin.CoupDeGrace") > 0 {
            let left = after_crit.get_or_insert(12);
            if *left == 0 {
                break;
            }
            *left -= 1;
        }
    }

    let crit_ticks = duel.screen.heard_at("Hero_PhantomAssassin.CoupDeGrace");
    let crit_windup_seq = crit_ticks.first().and_then(|&crit_tick| {
        windup_sequences
            .range(..=crit_tick)
            .next_back()
            .map(|(_, seq)| seq.as_str())
    });
    let crit_sequence = crit_windup_seq.is_some_and(|seq| seq.contains("crit"));

    expect(
        (
            duel.screen.peak() > 0.05,
            !crit_ticks.is_empty(),
            crit_impact > 0,
            plain_trail > 0,
            crit_windup_seq.is_some(),
        ),
        Expected::contract(
            "Coup de Grace lands and is heard while plain blows leave their trail",
            (true, true, true, true, true),
        ),
    );
    expect(
        (crit_sequence, crit_trail > 0),
        Expected::contract(
            "Coup de Grace raises her arm in the crit attack sequence and draws its crit trail",
            (true, true),
        ),
    );
}

#[test]
fn dagger_and_strike_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::PHANTOM_ASSASSIN, HeroId::AXE, [700, 0]);
    let own = duel.own();
    let foe = duel.foe.expect("a foe");

    duel.cast("phantom_assassin_stifling_dagger", Aim::Foe);
    let mut dagger = 0;
    let mut debuff = 0;
    for _ in 0..45 {
        duel.ticks(1);
        dagger = dagger.max(duel.screen.drawn("/phantom_assassin_stifling_dagger.vpcf"));
        debuff = debuff.max(
            duel.screen
                .drawn("/phantom_assassin_stifling_dagger_debuff.vpcf"),
        );
    }
    expect(
        (dagger > 0, debuff > 0),
        Expected::contract(
            "Stifling Dagger flies and applies its slow debuff effect",
            (true, true),
        ),
    );
    duel.expect_heard(&[
        ("Hero_PhantomAssassin.Dagger.Cast", 1),
        ("Hero_PhantomAssassin.Dagger.Target", 1),
    ]);

    duel.cast("phantom_assassin_phantom_strike", Aim::Foe);
    duel.ticks(20);
    let apart = (duel.read(foe, |u| u.pos.x) - duel.read(own, |u| u.pos.x))
        .to_f32()
        .abs();
    expect(
        (apart, apart < 250.0),
        Expected::contract("Phantom Strike blinks her beside Axe", (apart, true)),
    );
}
