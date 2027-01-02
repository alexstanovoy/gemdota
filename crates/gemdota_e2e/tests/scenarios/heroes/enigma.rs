//! What Enigma shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{Cheat, HeroId};
use gemdota_audio::Decision;
use gemdota_engine::api::Action;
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

fn clear_unheard(duel: &mut Duel) {
    let _ = duel.screen.presenter.client_mut().take_unheard();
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

fn beginnings(frames: &[bool]) -> usize {
    frames
        .iter()
        .enumerate()
        .filter(|&(index, &active)| active && (index == 0 || !frames[index - 1]))
        .count()
}

#[test]
fn enigma_black_hole_is_seen_and_heard_until_it_closes() {
    let mut duel = Duel::against(HeroId::ENIGMA, HeroId::AXE, [350, 0]);
    clear_unheard(&mut duel);
    let before = duel.screen.picture();

    duel.cast("enigma_black_hole", Aim::Ground([250, 0]));
    let mut open = Vec::with_capacity(60);
    for _ in 0..60 {
        duel.ticks(1);
        open.push(duel.screen.drawn("enigma_blackhole.vpcf") > 0);
    }
    let changed = changed_world_thousandths(&before, &duel.screen.picture(), duel.screen.size);

    expect(
        (
            changed > 20,
            beginnings(&open),
            duel.screen.heard("Hero_Enigma.Black_Hole"),
            duel.screen.heard("Hero_Enigma.Black_Hole.Stop"),
        ),
        Expected::contract(
            "Black Hole opens visibly once (more than 20 thousandths of the world) and does not stop while channeling",
            (true, 1, 1, 0),
        ),
    );

    duel.ticks(200);
    duel.expect_heard(&[
        ("Hero_Enigma.Black_Hole", 1),
        ("Hero_Enigma.Black_Hole.Stop", 1),
    ]);
    expect_no_dropped_sounds(&mut duel);
    expect(
        duel.screen.drawn("enigma_blackhole.vpcf"),
        Expected::contract("Black Hole closes when channeling ends", 0),
    );
}

#[test]
#[ignore = "red: GD-G08-026: Black Hole keeps drawing for its full channel duration after Enigma stops channeling"]
fn enigma_black_hole_closes_when_he_is_stopped() {
    let mut duel = Duel::against(HeroId::ENIGMA, HeroId::AXE, [350, 0]);
    clear_unheard(&mut duel);
    duel.cast("enigma_black_hole", Aim::Ground([250, 0]));
    let mut open_max = 0;
    for _ in 0..40 {
        duel.ticks(1);
        open_max = open_max.max(duel.screen.drawn("enigma_blackhole.vpcf"));
    }
    expect(
        open_max > 0,
        Expected::contract("Black Hole draws while channeling", true),
    );

    duel.screen.order(Action::Stop);
    let mut closing = Vec::with_capacity(45);
    for _ in 0..45 {
        duel.ticks(1);
        closing.push(duel.screen.drawn("enigma_blackhole.vpcf"));
    }

    duel.expect_heard(&[("Hero_Enigma.Black_Hole.Stop", 1)]);
    expect_no_dropped_sounds(&mut duel);
    let [first, last] = [closing[5], closing[44]];
    expect(
        (first, last, last < first / 2),
        Expected::contract(
            "Black Hole particles die down within 1.3 s after Enigma stops channeling",
            (first, last, true),
        ),
    );
}

#[test]
fn enigma_pulse_and_eidolons_are_seen_and_heard() {
    let mut duel = Duel::against(HeroId::ENIGMA, HeroId::AXE, [400, 0]);
    clear_unheard(&mut duel);
    duel.cast("enigma_midnight_pulse", Aim::Ground([350, 0]));
    let mut pulse = 0;
    for _ in 0..40 {
        duel.ticks(1);
        pulse = pulse.max(duel.screen.drawn("enigma_midnight_pulse"));
    }
    duel.cast("enigma_demonic_conversion", Aim::Ground([150, 0]));
    let mut eidolons = 0;
    for _ in 0..60 {
        duel.ticks(1);
        eidolons = eidolons.max(duel.screen.drawn("enigma_eidolon_ambient"));
    }

    expect(
        (pulse > 0, eidolons > 0),
        Expected::contract(
            "Midnight Pulse and Eidolons both draw visibly",
            (true, true),
        ),
    );
    duel.expect_heard(&[
        ("Hero_Enigma.Midnight_Pulse", 1),
        ("Hero_Enigma.Demonic_Conversion", 1),
    ]);
    expect_no_dropped_sounds(&mut duel);
}

#[test]
#[ignore = "red: GD-G08-013: Black Hole draws its Scepter ring particles even without Aghanim's Scepter"]
fn enigma_black_hole_has_the_scepter_ring_only_with_one() {
    let mut duel = Duel::against(HeroId::ENIGMA, HeroId::AXE, [350, 0]);
    clear_unheard(&mut duel);
    duel.cast("enigma_black_hole", Aim::Ground([250, 0]));
    let mut hole_without = 0;
    let mut ring_without = 0;
    for _ in 0..45 {
        duel.ticks(1);
        hole_without = hole_without.max(duel.screen.drawn("enigma_blackhole.vpcf"));
        ring_without = ring_without.max(duel.screen.drawn("enigma_black_hole_scepter"));
    }
    duel.expect_heard(&[("Hero_Enigma.Black_Hole", 1)]);
    expect_no_dropped_sounds(&mut duel);

    duel.screen.order(Action::Stop);
    duel.ticks(160);
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.ticks(10);
    duel.screen.forget();
    clear_unheard(&mut duel);

    duel.cast("enigma_black_hole", Aim::Ground([250, 0]));
    let mut hole_with = 0;
    let mut ring_with = 0;
    for _ in 0..45 {
        duel.ticks(1);
        hole_with = hole_with.max(duel.screen.drawn("enigma_blackhole.vpcf"));
        ring_with = ring_with.max(duel.screen.drawn("enigma_black_hole_scepter"));
    }
    duel.expect_heard(&[("Hero_Enigma.Black_Hole", 1)]);
    expect_no_dropped_sounds(&mut duel);

    expect(
        (hole_without > 0, hole_with > 0, ring_without, ring_with > 0),
        Expected::contract(
            "Black Hole draws both times, with zero Scepter ring particles without Scepter and ring particles with Scepter",
            (true, true, 0, true),
        ),
    );
}
