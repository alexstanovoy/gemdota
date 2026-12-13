//! End-to-end replay feed verification over real `.brp` recordings from live `bota_server`:
//! play, pause, resume, speed changes, backward/forward seeks, and fog-isolated perspective switches.
use bota_proto::{HeroId, SlotId, Team, Vec2};
use gemdota2_engine::api::{
    Action, Clock, Control, Input, Instant, Perspective, Phase, SceneReader, Speed, Tick,
};
use gemdota2_feed::ReplayFeed;
use gemdota2_testkit::{Client, Expected, Manual, Server, expect};

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}

fn record_real_solo_replay() -> Vec<u8> {
    let path = std::env::temp_dir().join(format!(
        "gemdota2_e2e_replay_{}.brp",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    {
        let server = Server::solo_recording(path.clone());
        let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        let r_stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            r_stamp,
            Action::Move(Vec2::from_ints(-6400, -6000)),
        ));
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Move(Vec2::from_ints(6400, 6000)),
        ));
        for _ in 0..40 {
            Client::step(&mut radiant, &mut dire);
        }
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }
    let bytes = std::fs::read(&path).expect("server wrote .brp replay");
    let _ = std::fs::remove_file(&path);
    bytes
}

#[test]
fn replay_feed_controls_pause_speed_seek_and_perspective_isolation() {
    let bytes = record_real_solo_replay();
    let ns: u64 = 1_000_000_000;

    // 1. Open in Radiant perspective: sees Radiant hero & Radiant gold, conceals Dire hero & Dire gold.
    let mut feed = ReplayFeed::open(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let f0 = feed.sample(at(0)).unwrap();
    let rate_hz = u32::from(f0.rate().hz());
    let first_tick = f0.header().tick;
    let rad_gold_visible = f0
        .players()
        .iter()
        .find(|p| p.slot == SlotId(0))
        .is_some_and(|p| p.gold.is_some());
    let dire_gold_hidden = f0
        .players()
        .iter()
        .find(|p| p.slot == SlotId(1))
        .is_some_and(|p| p.gold.is_none());
    expect(
        (
            f0.perspective(),
            f0.hero(SlotId(0)).is_some(),
            f0.hero(SlotId(1)).is_none(),
            rad_gold_visible,
            dire_gold_hidden,
        ),
        Expected::contract(
            "Radiant replay perspective exposes own hero/gold and conceals Dire hero/gold",
            (Perspective::Team(Team::Radiant), true, true, true, true),
        ),
    );

    // 2. Advance 0.5 s at 1x speed and verify smooth tick + Q0.16 interpolation.
    feed.advance(at(ns / 2), |_| {}).unwrap();
    let half_sec = feed.sample(at(ns / 2)).unwrap();
    expect(
        half_sec.header().tick >= first_tick + rate_hz / 2 - 1,
        Expected::contract("normal 1x playback advances ~R/2 ticks in 0.5 s", true),
    );

    // 3. Pause freezes exact tick and Q0.16 fraction across 5 s of elapsed host time.
    let pause_at = ns / 2 + 12_345_678;
    feed.advance(at(pause_at), |_| {}).unwrap();
    feed.control(at(pause_at), Control::Pause, |_| {}).unwrap();
    let frozen = feed.sample(at(pause_at)).unwrap().header();
    let later = feed.sample(at(pause_at + 5 * ns)).unwrap().header();
    expect(
        (later.tick, later.fraction),
        Expected::contract(
            "pause holds exact tick and sub-tick fraction across wall time",
            (frozen.tick, frozen.fraction),
        ),
    );

    // 4. Resume at 2x speed advances twice as fast.
    let resume_at = pause_at + 5 * ns;
    feed.control(at(resume_at), Control::Rate(Speed::Double), |_| {})
        .unwrap();
    feed.control(at(resume_at), Control::Resume, |_| {}).unwrap();
    let after_2x_at = resume_at + ns / 4;
    feed.advance(at(after_2x_at), |_| {}).unwrap();
    let after_2x = feed.sample(at(after_2x_at)).unwrap().header();
    expect(
        after_2x.tick >= frozen.tick + rate_hz / 2 - 1,
        Expected::contract("2x speed advances ~R/2 ticks in 0.25 s", true),
    );

    // 5. Seek backward to opening tick bumps epoch and resets SceneReader to a clean baseline.
    let mut reader = SceneReader::default();
    let _ = feed.next_scene(&mut reader);
    let epoch_before_seek = after_2x.epoch;
    let seek_at = after_2x_at + 1000;
    feed.control(
        at(seek_at),
        Control::Seek(Tick::from_record(first_tick)),
        |_| {},
    )
    .unwrap();
    let rewound = feed.sample(at(seek_at)).unwrap().header();
    let batch = feed.next_scene(&mut reader).unwrap();
    expect(
        (
            rewound.tick,
            rewound.fraction,
            rewound.epoch > epoch_before_seek,
            batch.baseline(),
        ),
        Expected::contract(
            "seek lands on exact edge, bumps epoch, and emits fresh scene baseline",
            (first_tick, 0, true, true),
        ),
    );

    // 6. Seek forward to tick first_tick + 15.
    let fwd_at = seek_at + 1000;
    let target_tick = first_tick + 15;
    feed.control(
        at(fwd_at),
        Control::Seek(Tick::from_record(target_tick)),
        |_| {},
    )
    .unwrap();
    expect(
        feed.sample(at(fwd_at)).unwrap().header().tick,
        Expected::contract("forward seek reaches requested tick", target_tick),
    );

    // 7. Perspective switch: Radiant -> Dire -> Spectator with strict fog isolation.
    let switch_dire_at = fwd_at + 1000;
    let epoch_before_dire = feed.sample(at(fwd_at)).unwrap().header().epoch;
    feed.set_perspective(at(switch_dire_at), Perspective::Team(Team::Dire), |_| {})
        .unwrap();
    let dire_view = feed.sample(at(switch_dire_at)).unwrap();
    let rad_gold_now_hidden = dire_view
        .players()
        .iter()
        .find(|p| p.slot == SlotId(0))
        .is_some_and(|p| p.gold.is_none());
    let dire_gold_now_visible = dire_view
        .players()
        .iter()
        .find(|p| p.slot == SlotId(1))
        .is_some_and(|p| p.gold.is_some());
    expect(
        (
            dire_view.header().epoch > epoch_before_dire,
            dire_view.perspective(),
            dire_view.hero(SlotId(0)).is_none(),
            dire_view.hero(SlotId(1)).is_some(),
            rad_gold_now_hidden,
            dire_gold_now_visible,
        ),
        Expected::contract(
            "switching to Dire bumps epoch, reveals Dire hero/gold, and conceals Radiant",
            (true, Perspective::Team(Team::Dire), true, true, true, true),
        ),
    );

    let switch_spec_at = switch_dire_at + 1000;
    let epoch_before_spec = dire_view.header().epoch;
    feed.set_perspective(at(switch_spec_at), Perspective::Spectator, |_| {})
        .unwrap();
    let spec_view = feed.sample(at(switch_spec_at)).unwrap();
    expect(
        (
            spec_view.header().epoch > epoch_before_spec,
            spec_view.perspective(),
            spec_view.hero(SlotId(0)).is_some(),
            spec_view.hero(SlotId(1)).is_some(),
        ),
        Expected::contract(
            "switching to Spectator bumps epoch and exposes both teams",
            (true, Perspective::Spectator, true, true),
        ),
    );
}
