//! What Faceless Void shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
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

#[test]
fn faceless_void_sphere_and_dilation_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::FACELESS_VOID, HeroId::AXE, [300, 0]);
    let before = duel.screen.picture();

    duel.cast("faceless_void_chronosphere", Aim::Ground([250, 0]));
    let mut sphere = 0;
    for _ in 0..50 {
        duel.ticks(1);
        sphere = sphere.max(duel.screen.drawn("faceless_void_chronosphere"));
    }
    let changed = changed_world_pixels(&before, &duel.screen.picture(), duel.screen.size);

    duel.cast("faceless_void_time_dilation", Aim::Nobody);
    let mut dilated = 0;
    for _ in 0..25 {
        duel.ticks(1);
        dilated = dilated.max(duel.screen.drawn("faceless_void_timedialate"));
    }

    expect(
        (changed > 100, sphere > 0, dilated > 0),
        Expected::contract(
            "Chronosphere and Time Dilation both draw visibly on screen",
            (true, true, true),
        ),
    );
    duel.expect_heard(&[
        ("Hero_FacelessVoid.Chronosphere", 1),
        ("Hero_FacelessVoid.TimeDilation.Cast", 1),
    ]);
}
