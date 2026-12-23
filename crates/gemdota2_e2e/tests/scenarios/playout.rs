use gemdota2_engine::api::{
    Clock, Control, Instant, Live, Playback, Speed, Tick, TickRate, TimingError,
};
use gemdota2_testkit::{Expected, Manual, expect};

const NS: u64 = 1_000_000_000;
fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}
fn rate(hz: u16) -> TickRate {
    TickRate::new(hz).unwrap()
}
fn tick(n: u32) -> Tick {
    Tick::new(n)
}

#[test]
fn announced_rate_bounds_are_enforced() {
    for hz in [0, 9, 241, u16::MAX] {
        expect(
            TickRate::new(hz).map_err(TimingError::from),
            Expected::contract(
                "public API Q7 permits 10..=240",
                Err(TimingError::UnsupportedRate(hz)),
            ),
        );
    }
}

#[test]
fn clean_link_presents_one_tick_plus_one_millisecond_behind_transport() {
    for hz in [10, 20, 30, 60, 128, 240] {
        let mut live = Live::new(rate(hz));
        let r = u64::from(hz);
        for n in 0..=(10 * NS - 20_000_000) * r / NS {
            live.arrive(at(20_000_000 + (n * NS).div_ceil(r)), tick(n as u32))
                .unwrap();
        }
        let point = live.sample(at(10 * NS)).unwrap();
        expect(
            point.nanos_since_start(),
            Expected::contract(
                "SPEC 2.1.1, divide only after subtracting the exact tick",
                (r * (10 * NS - 21_000_000) - NS) / r,
            ),
        );
        expect(
            live.delay().nanos(),
            Expected::contract("clean link delay", NS / r + 1_000_000),
        );
    }
}

#[test]
fn stalls_hold_then_catch_up_finitely_or_snap() {
    for hz in [20, 60, 128] {
        let r = u64::from(hz);
        let mut live = Live::new(rate(hz));
        live.arrive(at(0), tick(0)).unwrap();
        expect(
            live.sample(at(NS)).unwrap().nanos_since_start(),
            Expected::contract("one tick of extrapolation", NS / r),
        );
        live.arrive(at(2 * NS), tick((2 * r) as u32)).unwrap();
        expect(
            live.sample(at(2 * NS)).unwrap().nanos_since_start(),
            Expected::contract("short stall resumes continuously", NS / r),
        );
        for n in 2 * r + 1..=4 * r {
            live.arrive(at((n * NS).div_ceil(r)), tick(n as u32))
                .unwrap();
        }
        expect(
            live.sample(at(4 * NS)).unwrap().nanos_since_start(),
            Expected::contract(
                "catch up within two seconds",
                (r * (4 * NS - 1_000_000) - NS) / r,
            ),
        );
        let reset = live.arrive(at(9 * NS), tick((9 * r) as u32)).unwrap();
        expect(
            reset,
            Expected::contract("over three seconds resets continuity", true),
        );
        expect(
            live.sample(at(9 * NS)).unwrap().nanos_since_start(),
            Expected::contract(
                "snap to network target",
                (r * (9 * NS - 1_000_000) - NS) / r,
            ),
        );
    }
}

#[test]
fn jitter_steers_offset_and_delay_together_then_expires() {
    let mut live = Live::new(rate(20));
    for n in 0..=160 {
        let jitter = if n % 2 == 1 && n < 80 { 14_000_000 } else { 0 };
        let now = at(n * 50_000_000 + jitter);
        let before = live.sample(now).ok();
        live.arrive(now, tick(n as u32)).unwrap();
        let after = live.sample(now).unwrap();
        if let Some(before) = before {
            expect(
                after,
                Expected::self_check("no discontinuity on a change in delay", before),
            );
        }
        if n == 70 {
            expect(
                live.delay().nanos(),
                Expected::contract("p95 minus min is 14 ms", 65_000_000),
            );
        }
    }
    expect(
        live.sample(at(8 * NS)).unwrap().nanos_since_start(),
        Expected::contract("expired jitter and finite 5% slew", 7_949_000_000),
    );
    expect(
        live.arrive(at(9 * NS), tick(160)),
        Expected::contract("no duplicate records", Err(TimingError::OutOfOrder)),
    );
    expect(
        live.arrive(at(7 * NS), tick(161)),
        Expected::contract("late records are explicit errors", Err(TimingError::Late)),
    );
}

#[test]
fn replay_pause_rate_seek_and_extra_samples_preserve_exact_phase() {
    for hz in [20, 30, 60, 128] {
        let mut playback = Playback::new(rate(hz), at(0), tick(0));
        playback.record(at(0), Control::Rate(Speed::Eight)).unwrap();
        for frame in 0..2400 {
            playback.sample(at(frame * NS / 240)).unwrap();
        }
        expect(
            playback.sample(at(10 * NS)).unwrap().tick(),
            Expected::contract("ten seconds at 8x", tick(u32::from(hz) * 80)),
        );
        playback.record(at(10 * NS + 1), Control::Pause).unwrap();
        let held = playback.sample(at(11 * NS)).unwrap();
        playback
            .record(at(12 * NS), Control::Rate(Speed::Normal))
            .unwrap();
        playback.record(at(13 * NS), Control::Resume).unwrap();
        expect(
            playback.sample(at(13 * NS)).unwrap(),
            Expected::self_check("paused through rate change", held),
        );
        expect(
            playback.sample(at(14 * NS)).unwrap().nanos_since_start(),
            Expected::contract("subtick survives pause", 81 * NS + 8),
        );
        playback
            .record(at(14 * NS), Control::Seek(tick(7)))
            .unwrap();
        expect(
            playback.sample(at(14 * NS)).unwrap().nanos_since_start(),
            Expected::contract("seek to exact edge", 7 * NS / u64::from(hz)),
        );
    }
}

#[test]
fn late_burst_holds_at_the_new_frontier_and_reconnect_clears_the_window() {
    let mut live = Live::new(rate(60));
    live.arrive(at(0), tick(0)).unwrap();
    for n in 1..=120 {
        live.arrive(at(2 * NS), tick(n)).unwrap();
    }
    expect(
        live.sample(at(4 * NS)).unwrap().tick(),
        Expected::contract(
            "the extrapolation horizon follows the newest record",
            tick(121),
        ),
    );
    expect(
        live.delay().nanos(),
        Expected::contract(
            "200ms upper bound above one interval",
            200_000_000 + NS / 60,
        ),
    );
    live.reconnect();
    expect(
        live.sample(at(5 * NS)),
        Expected::contract("no stale sample", Err(TimingError::NoBaseline)),
    );
    live.arrive(at(5 * NS), tick(400)).unwrap();
    expect(
        live.delay().nanos(),
        Expected::contract("reconnect buffer", 50_000_000 + NS / 60),
    );
    for n in 1..60 {
        live.arrive(at(5 * NS + (n * NS).div_ceil(60)), tick(400 + n as u32))
            .unwrap();
    }
    expect(
        live.delay().nanos(),
        Expected::contract("one second of fresh samples", 1_000_000 + NS / 60),
    );
}

#[test]
fn a_five_second_delivery_batch_snaps_once_to_the_final_buffered_cut() {
    let mut live = Live::new(rate(20));
    live.arrive(at(0), tick(0)).unwrap();
    let mut resets = 0;
    for index in 1..=100 {
        resets += usize::from(live.arrive(at(5 * NS), tick(index)).unwrap());
    }
    expect(
        resets,
        Expected::contract("one epoch change for the burst", 1),
    );
    expect(
        live.sample(at(5 * NS)).unwrap().nanos_since_start(),
        Expected::contract("5 s minus 50 ms and capped 200 ms jitter", 4_750_000_000),
    );
}

#[test]
fn a_reported_pause_is_neither_packet_loss_nor_jitter() {
    let mut live = Live::new(rate(20));
    for n in 0..=60 {
        live.arrive(at(n * 50_000_000), tick(n as u32)).unwrap();
    }
    live.pause(tick(60)).unwrap();
    expect(
        live.sample(at(8 * NS)).unwrap().tick(),
        Expected::contract(
            "pause holds the reported record without extrapolation",
            tick(60),
        ),
    );
    expect(
        live.arrive(at(8 * NS + 50_000_000), tick(61)).unwrap(),
        Expected::contract("continuity survives a service pause", false),
    );
    live.arrive(at(8 * NS + 100_000_000), tick(62)).unwrap();
    expect(
        live.sample(at(8 * NS + 100_000_000))
            .unwrap()
            .nanos_since_start(),
        Expected::contract("resume without counting paused wall time", 3_049_000_000),
    );
    expect(
        live.delay().nanos(),
        Expected::contract("no artificial jitter", 51_000_000),
    );
}
