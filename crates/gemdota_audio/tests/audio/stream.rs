use crate::support::Install;
use gemdota_audio::{
    qoa::{is_cooked_audio, transcode_vsnd_wav},
    *,
};
use std::sync::Arc;

/// These events of the install, some of which are in the scripts of `heroes`.
fn catalog<const N: usize>(src: &Install, heroes: &[&str], names: [&str; N]) -> Arc<Catalog> {
    let shared = "soundevents/soundevents_manifest.vrman".to_owned();
    let own = |hero| format!("soundevents/game_sounds_heroes/game_sounds_{hero}.vsndevts");
    let mut cook = Cooker::default();
    for script in [shared].into_iter().chain(heroes.iter().map(own)) {
        cook.load(&mut |p| src.read(p), &script).unwrap();
    }
    Arc::new(Catalog::compile(&cook.graph, Routing::default(), names).unwrap())
}

fn engine(bank: &Arc<Catalog>) -> AudioEngine {
    let seed = Seed {
        match_id: 1,
        perspective: 0,
    };
    let (epoch, who) = (Epoch::default(), Perspective::Spectator);
    let bank = Arc::clone(bank);
    AudioEngine::new(bank, epoch, who, seed, Sample(0), AudioTime::default())
}

fn start(event: EventId, occurrence: u64, at: Sample) -> Cue {
    Cue {
        event,
        request: Request {
            epoch: Epoch::default(),
            key: Key {
                occurrence,
                ..Key::default()
            },
            at: Time::Ui(at),
            source: Some(Source::Listener),
            audience: Audience::Public,
        },
    }
}

/// How a track of the install is stored in a pack.
fn packed(vsnd: Vec<u8>) -> Vec<u8> {
    transcode_vsnd_wav(&vsnd).unwrap().unwrap_or(vsnd)
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn long_stock_music_stream_matches_whole_decode_across_seeks_wrap_and_a_tiny_pcm_budget() {
    // One is an MP3, and the other was samples and is cooked.
    for (name, cooked, window, share) in [
        ("valve_dota_001.music.killed", false, 256 << 10, 100),
        ("valve_dota_001.music.ui_hero_select", true, 320 << 10, 60),
    ] {
        a_stream_matches_the_whole_track(name, cooked, window, share);
    }
}

/// `window` is the room for samples in bytes, and the whole track takes over `share` times as much.
fn a_stream_matches_the_whole_track(name: &str, cooked: bool, window: usize, share: usize) {
    let src = Install::open();
    let mut cook = Cooker::default();
    cook.load(
        &mut |p| src.read(p),
        "soundevents/soundevents_manifest.vrman",
    )
    .unwrap();
    let bank = Arc::new(Catalog::compile(&cook.graph, Routing::default(), [name]).unwrap());
    let event = bank.event(name).unwrap();
    let id = bank.files(event).next().unwrap();
    let bytes = packed(src.read(bank.path(id)).unwrap());
    assert_eq!(is_cooked_audio(&bytes), cooked);
    let clip = Clip::decode(&bytes).unwrap();
    let full_frames = clip.frames();
    let mut resident = Media::new(64 << 20);
    resident.insert(id, clip).unwrap();
    let mut small = Media::with_budgets(window, 8 << 20);
    small.decode(id, &bytes).unwrap();
    let streamed = small.get(id).unwrap();
    assert!(streamed.streamed());
    let whole = resident.get(id).unwrap();
    assert_eq!(streamed.frames(), full_frames);
    assert_eq!(streamed.rate(), whole.rate());
    assert_eq!(streamed.channels(), whole.channels());
    assert_eq!(streamed.loop_range(), whole.loop_range());
    assert!(small.pcm_bytes() <= window);
    assert!(small.encoded_bytes() <= bytes.len());
    assert!(small.pcm_bytes() * share < resident.pcm_bytes());
    let mut e = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 1,
            perspective: 0,
        },
        Sample(0),
        AudioTime::default(),
    );
    e.submit(Cue {
        event,
        request: Request {
            epoch: Epoch::default(),
            key: Key::default(),
            at: Time::Ui(Sample(0)),
            source: Some(Source::Listener),
            audience: Audience::Public,
        },
    })
    .unwrap();
    e.advance(Sample(1), &small).unwrap();
    let command = e.commands()[0];
    let Action::Start(start) = command.action else {
        panic!("missing music start")
    };
    for (offset, looping) in [
        (0, None),
        (2_000_000, None),
        (8_000, Some([1000, 17003])),
        (full_frames - 2048, None),
    ] {
        let mut reader = Mixer::new(bank.routing().clone(), Epoch::default(), Sample(0));
        let mut reference = reader.clone();
        let commands = [Command {
            action: Action::Start(Start {
                cursor: Cursor::at(offset),
                looping,
                ..start
            }),
            ..command
        }];
        let mut whole = vec![[0.; 2]; 48000];
        let mut streamed = vec![[0.; 2]; whole.len()];
        reference.pull(&resident, &commands, &mut whole).unwrap();
        let mut used = 0;
        for dst in streamed.chunks_mut(257) {
            small
                .prepare(&reader, &commands[used..], dst.len())
                .unwrap();
            used += reader.pull(&small, &commands[used..], dst).unwrap();
        }
        assert_eq!(reader.meters().stream_starved, 0);
        if let Some((n, (a, b))) = whole
            .iter()
            .zip(&streamed)
            .enumerate()
            .find(|(_, (a, b))| a.map(f32::to_bits) != b.map(f32::to_bits))
        {
            panic!("{name}: source offset {offset} frame {n}: {a:?} {b:?}");
        }
    }
    assert!(!small.evict(id));
    drop(e);
    assert!(small.evict(id));
    assert_eq!((small.pcm_bytes(), small.encoded_bytes()), (0, 0));
    assert!(
        Media::with_budgets(256 << 10, 1024)
            .stream(id, &bytes)
            .unwrap_err()
            .to_string()
            .contains("encoded budget")
    );
    assert!(
        Media::with_budgets(1024, 8 << 20)
            .stream(id, &bytes)
            .unwrap_err()
            .to_string()
            .contains("PCM budget")
    );
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn mobile_worker_automatically_pages_a_long_track_into_the_device_ring() {
    let src = Install::open();
    let mut cook = Cooker::default();
    cook.load(
        &mut |p| src.read(p),
        "soundevents/soundevents_manifest.vrman",
    )
    .unwrap();
    let name = "valve_dota_001.music.battle_01";
    let bank = Arc::new(Catalog::compile(&cook.graph, Routing::default(), [name]).unwrap());
    let event = bank.event(name).unwrap();
    let id = bank.files(event).next().unwrap();
    let mut media = Media::mobile();
    media.decode(id, &src.read(bank.path(id)).unwrap()).unwrap();
    assert!(media.get(id).unwrap().streamed());
    let mut e = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 1,
            perspective: 0,
        },
        Sample(0),
        AudioTime::default(),
    );
    e.submit(Cue {
        event,
        request: Request {
            epoch: Epoch::default(),
            key: Key::default(),
            at: Time::Game(AudioTime::default()),
            source: Some(Source::Listener),
            audience: Audience::Public,
        },
    })
    .unwrap();
    e.set_rate(Rate::from_millionths(8_000_000)).unwrap();
    e.advance(Sample(8192), &media).unwrap();
    let mut supervisor = DeviceSupervisor::new(
        Mixer::new(bank.routing().clone(), Epoch::default(), Sample(0)),
        1024,
    )
    .unwrap();
    let mut reader = supervisor.attach(SAMPLE_RATE, 2).unwrap();
    let mut used = 0;
    let mut audible = false;
    for _ in 0..16 {
        let p = supervisor
            .produce_streaming(&mut media, &e.commands()[used..], Sample(8192))
            .unwrap();
        used += p.consumed;
        assert_eq!(p.frames, 512);
        let mut samples = [0.; 1024];
        reader.fill(&mut samples);
        audible |= samples.iter().any(|x| *x != 0.);
    }
    assert!(audible);
    assert_eq!(used, e.commands().len());
    assert_eq!(supervisor.mixer().meters().stream_starved, 0);
    assert_eq!(supervisor.metrics().starved, 0);
    assert_eq!(supervisor.metrics().played, Sample(8192));
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_long_sound_started_again_and_again_loses_some_voices_and_never_the_mix() {
    // Eight starts, a third of a second apart. Frames are a sixtieth of a second.
    const STARTS: u64 = 8;
    const GAP: u64 = 20;
    const FRAME: u64 = 800;
    let src = Install::open();
    let name = "Hero_Weaver.Swarm.Projectile";
    let bank = catalog(&src, &["weaver"], [name]);
    let event = bank.event(name).unwrap();
    let id = bank.files(event).next().unwrap();
    let bytes = src.read(bank.path(id)).unwrap();
    // One plays it as it decodes, and the other has all of it at hand.
    let mut media = [Media::mobile(), Media::new(16 << 20)];
    let streamed = media.each_mut().map(|media| {
        media.decode(id, &bytes).unwrap();
        media.get(id).unwrap().streamed()
    });
    assert_eq!(streamed, [true, false]);
    let mut devices = [(); 2].map(|()| {
        let mixer = Mixer::new(bank.routing().clone(), Epoch::default(), Sample(0));
        let mut supervisor = DeviceSupervisor::new(mixer, 4096).unwrap();
        let reader = supervisor.attach(SAMPLE_RATE, 2).unwrap();
        (supervisor, reader)
    });
    let mut e = engine(&bank);
    let clip = media[1].get(id).unwrap();
    let samples = u64::from(clip.frames()) * u64::from(SAMPLE_RATE);
    // One more start comes once all the others are over.
    let over = STARTS * GAP + samples.div_ceil(u64::from(clip.rate()) * FRAME);
    let (mut most, mut starved, mut peak) = (0, 0, 0_f32);
    for frame in 0..over + GAP {
        if frame % GAP == 0 && frame < STARTS * GAP || frame == over {
            e.submit(start(event, frame, Sample(frame * FRAME)))
                .unwrap();
        }
        let until = Sample((frame + 1) * FRAME);
        let before = e.voice_count();
        e.advance(until, &media[0]).unwrap();
        let voices = before.max(e.voice_count());
        most = most.max(voices);
        loop {
            let mut done = [Produced::default(); 2];
            for (n, (supervisor, _)) in devices.iter_mut().enumerate() {
                let made = supervisor.produce_streaming(&mut media[n], e.commands(), until);
                done[n] = made.unwrap_or_else(|error| panic!("frame {frame}: {error:?}"));
            }
            assert_eq!(done[0], done[1]);
            if done[0].frames == 0 {
                break;
            }
            e.drain_prefix(done[0].consumed);
        }
        let [paged, whole] = devices.each_mut().map(|(_, reader)| {
            let mut mixed = [0.; 2 * FRAME as usize];
            reader.fill(&mut mixed);
            mixed
        });
        let missed = devices[0].0.mixer().meters().stream_starved - starved;
        starved += missed;
        // Four voices always find their pages, wherever in the sound each of them is.
        assert!(missed == 0 || voices > 4, "frame {frame}: {missed}");
        assert!(missed > 0 || paged == whole, "frame {frame} differs");
        if frame >= over {
            peak = paged.iter().fold(peak, |peak, v| peak.max(v.abs()));
        }
    }
    assert_eq!(most, STARTS as usize);
    assert!(starved > 0);
    assert!(peak > 0.);
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_cooked_sound_decodes_whole_if_that_takes_a_megabyte_at_most_and_else_as_it_plays() {
    let src = Install::open();
    let names = [
        "General.Coins",
        "Hero_Puck.Dream_Coil",
        "valve_dota_001.music.ui_hero_select",
    ];
    let bank = catalog(&src, &["puck"], names);
    let clip = |name| bank.files(bank.event(name).unwrap()).next().unwrap();
    let mut media = Media::with_budgets(64 << 20, 40 << 20);
    let streamed = names.map(|name| {
        let id = clip(name);
        let bytes = packed(src.read(bank.path(id)).unwrap());
        assert!(is_cooked_audio(&bytes), "{name}");
        media.decode(id, &bytes).unwrap();
        media.get(id).unwrap().streamed()
    });
    assert_eq!(streamed, [false, true, true]);
    // Without room for compressed tracks everything is decoded whole.
    let mut whole = Media::new(64 << 20);
    let track = clip(names[2]);
    let bytes = packed(src.read(bank.path(track)).unwrap());
    whole.decode(track, &bytes).unwrap();
    assert!(!whole.get(track).unwrap().streamed());
}

/// What waits for room is given up only once nothing of it would be left to hear.
#[test]
#[ignore = "requires original build 7029 archives"]
fn a_sound_that_waits_for_room_is_let_go_once_it_would_be_over_and_a_loop_never() {
    let src = Install::open();
    let name = "Hero_Puck.Dream_Coil";
    let bank = catalog(&src, &["puck"], [name]);
    let event = bank.event(name).unwrap();
    let id = bank.files(event).next().unwrap();
    let bytes = packed(src.read(bank.path(id)).unwrap());
    let once = Media::mobile().footprint(&bytes).unwrap().outline;
    let looped = once.clone().with_loop(0..once.frames()).unwrap();
    let over = u64::from(once.frames()) * u64::from(SAMPLE_RATE) / u64::from(once.rate());
    let waits = |outline: &Clip, until: u64| {
        let mut e = engine(&bank);
        e.submit(start(event, 1, Sample(0))).unwrap();
        e.advance(Sample(until), &Media::new(0)).unwrap();
        e.expire_waiting(id, outline);
        (e.waiting_clips().count(), e.counts().expired)
    };
    assert_eq!(waits(&once, over / 2), (1, 0));
    assert_eq!(waits(&once, over + 48), (0, 1));
    assert_eq!(waits(&looped, over + 48), (1, 0));
}
