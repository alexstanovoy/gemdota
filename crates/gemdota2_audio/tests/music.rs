mod support;
use gemdota2_audio::*;
use std::sync::Arc;
use support::Install;

fn bank(install: &Install) -> Arc<Catalog> {
    let mut read = |p: &str| install.read(p);
    let mut cooker = Cooker::default();
    cooker
        .load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    let routing = Routing::read(&read("scripts/soundmixers.txt").unwrap(), None).unwrap();
    Arc::new(Catalog::compile(&cooker.graph, routing, ["DOTAMusic.MainLoop"]).unwrap())
}
fn engine(bank: &Arc<Catalog>) -> AudioEngine {
    let mut e = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 99,
            perspective: 1,
        },
        Sample(0),
        AudioTime::default(),
    );
    e.submit(Cue {
        request: req(33),
        event: bank.event("DOTAMusic.MainLoop").unwrap(),
    })
    .unwrap();
    e
}
fn req(id: u64) -> Request {
    Request {
        epoch: Epoch::default(),
        key: Key {
            occurrence: id,
            ..Default::default()
        },
        at: Time::Ui(Sample(0)),
        audience: Audience::Public,
        source: Some(Source::Listener),
    }
}
fn control(bank: &Catalog, name: &str) -> Control {
    bank.control("dota_music_opvars", "opvars", name).unwrap()
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn director_launches_day_or_night_laning_layers_after_the_authored_timer_without_frames() {
    let bank = bank(&Install::open());
    // The 5 s timer leads to a 10..20 s delay. Draw v1 at child indices
    // [57,12 or 13,1,11,5,5] gives 12,925,874 or 12,884,735 microseconds.
    for (day, sample) in [(1, 860442), (0, 858468)] {
        let mut e = engine(&bank);
        e.set_control(req(1), control(&bank, "music_game_state"), 5_000_000)
            .unwrap();
        e.set_control(req(2), control(&bank, "music_is_daytime"), day * 1_000_000)
            .unwrap();
        // Use the decode-request boundary so no full music set is resident.
        e.advance(Sample(1_200_000), &Media::new(0)).unwrap();
        let waits = e
            .receipts()
            .iter()
            .filter_map(|r| match r.decision {
                Decision::Waiting(_) => Some((r.sample, bank.name(r.event))),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            waits,
            [
                (Sample(sample), "valve_dota_001.music.laning_03_layer_01"),
                (Sample(sample), "valve_dota_001.music.laning_03_layer_02"),
                (Sample(sample), "valve_dota_001.music.laning_03_layer_03")
            ],
            "{:?}",
            e.receipts()
        );
    }
}
#[test]
#[ignore = "requires original build 6997 archives"]
fn battle_request_loops_the_authored_range_and_death_changes_track_at_the_command_sample() {
    let install = Install::open();
    let bank = bank(&install);
    let mut e = engine(&bank);
    // Only battle_01 specifies restart_time. The selector adds 2 to the
    // previous index (draw 13_730_527_315_320_318_752) modulo 3.
    e.set_control(
        req(0),
        control(&bank, "dota_music_epic_no_repeat"),
        1_000_000,
    )
    .unwrap();
    e.set_control(
        req(1),
        control(&bank, "state_battle_music_request"),
        1_000_000,
    )
    .unwrap();
    let mut media = Media::new(96 << 20);
    e.advance(Sample(8), &media).unwrap();
    let (event, clip) = e
        .receipts()
        .iter()
        .find_map(|r| match r.decision {
            Decision::Waiting(id) => Some((r.event, id)),
            _ => None,
        })
        .expect("battle decoder request");
    assert_eq!(bank.name(event), "valve_dota_001.music.battle_01");
    let data = Clip::decode(&install.read(bank.path(clip)).unwrap()).unwrap();
    let rate = data.rate();
    media.insert(clip, data).unwrap();
    let death = bank.event("valve_dota_001.music.killed").unwrap();
    let death_clip = bank.files(death).next().unwrap();
    media
        .insert(
            death_clip,
            Clip::decode(&install.read(bank.path(death_clip)).unwrap()).unwrap(),
        )
        .unwrap();
    e.advance(Sample(1000), &media).unwrap();
    let mut change = req(2);
    change.at = Time::Ui(Sample(1000));
    e.set_control(
        change,
        control(&bank, "state_death_music_request"),
        1_000_000,
    )
    .unwrap();
    e.advance(Sample(1001), &media).unwrap();
    let starts: Vec<_> = e
        .commands()
        .iter()
        .filter_map(|c| match c.action {
            Action::Start(s) => Some((c.header.at, s)),
            _ => None,
        })
        .collect();
    assert_eq!(starts.len(), 2, "{:?}", e.receipts());
    assert_eq!(starts[0].0, Sample(8));
    assert_eq!(starts[0].1.cursor.frame(), 8 * rate / SAMPLE_RATE);
    let [a, b] = starts[0].1.looping.unwrap();
    let samples = |us: u64| ((us * u64::from(rate) + 500_000) / 1_000_000) as u32;
    assert_eq!(a, samples(1_118_000));
    assert_eq!(b - a, samples(35_771_999));
    assert_eq!(starts[1].0, Sample(1000));
    assert_eq!(starts[1].1.event, death);
    assert_eq!(starts[1].1.group, bank.routing().group("Music").unwrap());
    assert!(e.commands().iter().any(|c| c.header.at == Sample(1000)
        && matches!(c.action,Action::Stop{id,reason:End::Limit,..} if id==starts[0].1.id)));
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn stopping_a_silent_director_releases_its_once_only_flag_and_unauthorized_score_is_ignored() {
    let bank = bank(&Install::open());
    let mut e = engine(&bank);
    let media = Media::new(0);
    let mut hidden = req(1);
    hidden.audience = Audience::Withheld;
    e.set_control(
        hidden,
        control(&bank, "state_death_music_request"),
        1_000_000,
    )
    .unwrap();
    e.advance(Sample(1), &media).unwrap();
    assert_eq!(e.pending_count(), 0);
    e.cancel(req(33).key, End::Cancelled).unwrap();
    let mut another = req(34);
    another.at = Time::Ui(Sample(1));
    e.submit(Cue {
        event: bank.event("DOTAMusic.MainLoop").unwrap(),
        request: another,
    })
    .unwrap();
    let mut death = req(35);
    death.at = Time::Ui(Sample(1));
    e.set_control(
        death,
        control(&bank, "state_death_music_request"),
        1_000_000,
    )
    .unwrap();
    e.advance(Sample(2), &media).unwrap();
    assert!(
        e.receipts()
            .iter()
            .any(|r| matches!(r.decision, Decision::Waiting(_))
                && r.sample == Sample(1)
                && bank.name(r.event) == "valve_dota_001.music.killed")
    );
}
