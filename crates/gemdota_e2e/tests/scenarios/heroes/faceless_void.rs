//! What Faceless Void shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::HeroId;
use gemdota_audio::Decision;
use gemdota_testkit::{Expected, expect};

fn changed_world_thousandths(before: &[u8], after: &[u8], [width, height]: [u32; 2]) -> u32 {
    let (x0, y0, y1) = (width / 6, height / 12, height * 4 / 5);
    let mut total = 0usize;
    let mut changed = 0usize;
    for y in (y0 + 1)..y1 {
        for x in (x0 + 1)..width {
            total += 1;
            let idx = 4 * (y as usize * width as usize + x as usize);
            if (0..3).any(|c| after[idx + c].abs_diff(before[idx + c]) > 24) {
                changed += 1;
            }
        }
    }
    (changed * 1000 / total) as u32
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

#[test]
fn faceless_void_sphere_and_dilation_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::FACELESS_VOID, HeroId::AXE, [300, 0]);
    let _ = duel.screen.presenter.client_mut().take_unheard();
    let before = duel.screen.picture();

    duel.cast("faceless_void_chronosphere", Aim::Ground([250, 0]));
    let mut sphere = 0;
    for _ in 0..50 {
        duel.ticks(1);
        sphere = sphere.max(duel.screen.drawn("faceless_void_chronosphere"));
    }
    let changed = changed_world_thousandths(&before, &duel.screen.picture(), duel.screen.size);

    duel.cast("faceless_void_time_dilation", Aim::Nobody);
    let mut dilated = 0;
    for _ in 0..25 {
        duel.ticks(1);
        dilated = dilated.max(duel.screen.drawn("faceless_void_timedialate"));
    }

    expect(
        (changed > 100, sphere > 0, dilated > 0),
        Expected::contract(
            "Chronosphere (more than 100 thousandths of the world) and Time Dilation both draw visibly on screen",
            (true, true, true),
        ),
    );
    duel.expect_heard(&[
        ("Hero_FacelessVoid.Chronosphere", 1),
        ("Hero_FacelessVoid.TimeDilation.Cast", 1),
    ]);
    expect_no_dropped_sounds(&mut duel);
}
