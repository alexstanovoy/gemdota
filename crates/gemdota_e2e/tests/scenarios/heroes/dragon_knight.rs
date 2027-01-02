//! What Dragon Knight shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, ControlKind, HeroId, ModifierTicks, Target};
use gemdota_engine::api::Action;
use gemdota_testkit::{Expected, expect};

fn changed_world_pixels(before: &[u8], after: &[u8], [width, height]: [u32; 2]) -> usize {
    let (x0, x1) = (width / 6, width * 99 / 100);
    let (y0, y1) = (height / 18, height * 3 / 4);
    before
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
        .enumerate()
        .filter(|&(index, (a, b))| {
            let (x, y) = (index as u32 % width, index as u32 / width);
            (x0..x1).contains(&x)
                && (y0..y1).contains(&y)
                && (0..3).map(|c| u32::from(a[c].abs_diff(b[c]))).sum::<u32>() > 60
        })
        .count()
}

fn rest(duel: &mut Duel) {
    duel.cheat(Cheat::Refresh);
    if let Some(foe) = duel.foe {
        let max_hp = duel.read(foe, |unit| unit.max_hp);
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(CheatHp::new(max_hp).expect("valid hp")),
        });
    }
    duel.ticks(45);
    duel.screen.forget();
}

#[test]
fn dragon_knight_breathes_fire_as_a_man() {
    let sample_ticks = [4usize, 12, 16, 24, 90];
    let idle_frames: Vec<Vec<u8>> = {
        let mut idle = Duel::against(HeroId::DRAGON_KNIGHT, HeroId::AXE, [350, 0]);
        idle.screen.order(Action::Hold);
        rest(&mut idle);
        let mut frames = Vec::with_capacity(sample_ticks.len());
        for tick in 1..=90 {
            idle.ticks(1);
            if sample_ticks.contains(&tick) {
                frames.push(idle.screen.picture());
            }
        }
        frames
    };

    let mut duel = Duel::against(HeroId::DRAGON_KNIGHT, HeroId::AXE, [350, 0]);
    duel.screen.order(Action::Hold);
    rest(&mut duel);

    duel.cast("dragon_knight_breathe_fire", Aim::UnderFoe);
    let mut peak_drawn = 0;
    let mut peak_changed = 0;
    let mut sample_idx = 0;
    for tick in 1..=90 {
        duel.ticks(1);
        peak_drawn = peak_drawn.max(duel.screen.drawn("dragon_knight_breathe_fire"));
        if sample_ticks.contains(&tick) {
            let now = duel.screen.picture();
            peak_changed = peak_changed.max(changed_world_pixels(
                &idle_frames[sample_idx],
                &now,
                duel.screen.size,
            ));
            sample_idx += 1;
        }
    }

    expect(
        (peak_drawn > 50, peak_changed > 5_000),
        Expected::contract(
            "Breathe Fire draws visibly on screen relative to an identical no-cast baseline",
            (true, true),
        ),
    );
    duel.expect_heard(&[("Hero_DragonKnight.BreathFire", 1)]);
}

#[test]
#[ignore = "red: GD-G06-005: Dragon Tail plays both knight and dragon form effects regardless of form and lacks DragonFormCast sound"]
fn a_dragon_tail_is_that_of_the_form_he_is_in() {
    let mut duel = Duel::against(HeroId::DRAGON_KNIGHT, HeroId::AXE, [140, 0]);
    let foe = duel.foe.expect("a foe");
    let ticks = ModifierTicks::new(3_000).expect("valid ticks");
    for target in [Target::None, Target::Unit(foe)] {
        duel.cheat(Cheat::Control {
            target,
            control: ControlKind::Disarm,
            ticks,
        });
    }
    duel.screen.order(Action::Hold);

    let blow = |duel: &mut Duel| {
        rest(duel);
        duel.cast("dragon_knight_dragon_tail", Aim::Foe);
        let mut knight = 0;
        let mut dragon = 0;
        for _ in 0..40 {
            duel.ticks(1);
            knight = knight.max(duel.screen.drawn("dragon_knight_dragon_tail_knightform"));
            dragon = dragon.max(duel.screen.drawn("dragon_knight_dragon_tail_dragonform"));
        }
        (
            knight > 0,
            dragon > 0,
            duel.screen
                .heard("Hero_DragonKnight.DragonTail.DragonFormCast"),
            duel.screen.heard("Hero_DragonKnight.DragonTail.Target"),
            duel.screen.peak() > 0.05,
        )
    };

    let man = blow(&mut duel);
    rest(&mut duel);
    duel.cast("dragon_knight_elder_dragon_form", Aim::Nobody);
    duel.ticks(60);
    let dragon = blow(&mut duel);

    expect(
        (man, dragon),
        Expected::contract(
            "the shield effect alone in knight form; then the dragon tail effect and DragonFormCast sound in dragon form",
            ((true, false, 0, 1, true), (false, true, 1, 1, true)),
        ),
    );
}
