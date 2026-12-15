use gemdota2_audio::{AudioTime, Clock, Rate, Sample, Time};
use std::num::NonZeroU32;

#[test]
fn sub_tick_marker_uses_announced_rate_and_pause_does_not_move_ui() {
    let at = Time::Game(AudioTime::ticks(12, 16384, NonZeroU32::new(30).unwrap()));
    let mut clock = Clock::default();
    assert_eq!(clock.sample(at), Some(Sample(19_600)));
    clock.set_rate(Sample(0), Rate::from_millionths(8_000_000));
    assert_eq!(clock.sample(at), Some(Sample(2_450)));

    let mut clock = Clock::default();
    clock.set_rate(Sample(10_000), Rate::PAUSED);
    assert_eq!(clock.sample(at), None);
    assert_eq!(clock.sample(Time::Ui(Sample(19_600))), Some(Sample(19_600)));
    clock.set_rate(Sample(34_000), Rate::NORMAL);
    assert_eq!(clock.sample(at), Some(Sample(43_600)));
}

#[test]
fn rate_change_keeps_phase_and_deadlines_never_accumulate_rounded_ticks() {
    let mut clock = Clock::default();
    let at = |tick| Time::Game(AudioTime::ticks(tick, 0, NonZeroU32::new(128).unwrap()));
    clock.set_rate(Sample(0), Rate::from_millionths(8_000_000));
    assert_eq!(clock.sample(at(2)), Some(Sample(93)));
    assert_eq!(clock.sample(at(128)), Some(Sample(6000)));
    clock.set_rate(Sample(3), Rate::from_millionths(500_000));
    clock.set_rate(Sample(4), Rate::NORMAL);
    assert_eq!(clock.sample(at(1)), Some(Sample(354)));
}
