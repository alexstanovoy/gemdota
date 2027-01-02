//! What Drow Ranger shows and sounds like.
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

fn drow_duel() -> Duel {
    let mut duel = Duel::against(HeroId::DROW_RANGER, HeroId::AXE, [450, 0]);
    let foe = duel.foe.expect("a foe");
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3_000).expect("valid ticks"),
    });
    duel.screen.order(Action::Hold);
    rest(&mut duel);
    duel
}

#[test]
fn drow_casts_are_seen_and_heard() {
    let sample_ticks = [4usize, 14, 18, 24, 60];
    let idle_frames: Vec<Vec<u8>> = {
        let mut idle = drow_duel();
        let mut frames = Vec::with_capacity(sample_ticks.len());
        for tick in 1..=60 {
            idle.ticks(1);
            if sample_ticks.contains(&tick) {
                frames.push(idle.screen.picture());
            }
        }
        frames
    };

    let casts = [
        (
            "drow_ranger_frost_arrows",
            Aim::Foe,
            "drow_frost_arrow",
            "Hero_DrowRanger.FrostArrows",
        ),
        (
            "drow_ranger_wave_of_silence",
            Aim::UnderFoe,
            "drow_silence_wave",
            "Hero_DrowRanger.Silence",
        ),
        (
            "drow_ranger_multishot",
            Aim::UnderFoe,
            "drow_multishot_proj_linear_proj",
            "Hero_DrowRanger.Multishot.Channel",
        ),
    ];
    for (ability, aim, system, sound) in casts {
        let mut duel = drow_duel();
        duel.cast(ability, aim);
        let mut peak_drawn = 0;
        let mut peak_changed = 0;
        let mut sample_idx = 0;
        for tick in 1..=60 {
            duel.ticks(1);
            peak_drawn = peak_drawn.max(duel.screen.drawn(system));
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
            (ability, peak_drawn > 50, peak_changed > 500),
            Expected::contract(
                "the spell draws its system visibly on screen relative to an identical no-cast baseline",
                (ability, true, true),
            ),
        );
        duel.expect_heard(&[(sound, 1)]);
    }
}

#[test]
#[ignore = "red: GD-G06-033: Glacier lingers past its end and plays no Hero_Drow.Glacier.End sound"]
fn a_glacier_is_heard_to_end() {
    let mut duel = Duel::alone(HeroId::DROW_RANGER);
    duel.cheat(Cheat::ToggleUpgrade { scepter: false });
    duel.ticks(30);
    duel.screen.order(Action::Hold);
    duel.screen.forget();

    duel.cast("drow_ranger_glacier", Aim::Nobody);
    let mut seen = [false; 3];
    for tick in 1..=330 {
        duel.ticks(1);
        if tick == 30 {
            seen[0] = duel.screen.drawn("drow_glacier_hilltop") > 0;
        } else if tick == 120 {
            seen[1] = duel.screen.drawn("drow_glacier_hilltop") > 0;
        } else if tick == 330 {
            seen[2] = duel.screen.drawn("drow_glacier_hilltop") > 0;
        }
    }

    expect(
        seen,
        Expected::contract(
            "the Glacier draws at 30 and 120 ticks and is gone at 330 ticks",
            [true, true, false],
        ),
    );
    duel.expect_heard(&[("Hero_Drow.Glacier", 1), ("Hero_Drow.Glacier.End", 1)]);
}
