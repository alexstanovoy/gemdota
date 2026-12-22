use crate::support::Install;
use gemdota2_audio::{
    qoa::{is_cooked_audio, transcode_vsnd_wav},
    *,
};
use std::sync::Arc;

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
fn a_cooked_sound_of_a_few_seconds_decodes_whole_and_a_long_one_as_it_plays() {
    let src = Install::open();
    let mut cook = Cooker::default();
    cook.load(
        &mut |p| src.read(p),
        "soundevents/soundevents_manifest.vrman",
    )
    .unwrap();
    let names = ["General.Coins", "valve_dota_001.music.ui_hero_select"];
    let bank = Catalog::compile(&cook.graph, Routing::default(), names).unwrap();
    let mut media = Media::with_budgets(64 << 20, 40 << 20);
    let streamed = names.map(|name| {
        let id = bank.files(bank.event(name).unwrap()).next().unwrap();
        let bytes = packed(src.read(bank.path(id)).unwrap());
        assert!(is_cooked_audio(&bytes), "{name}");
        media.decode(id, &bytes).unwrap();
        media.get(id).unwrap().streamed()
    });
    assert_eq!(streamed, [false, true]);
    // Without room for compressed tracks everything is decoded whole.
    let mut whole = Media::new(64 << 20);
    let track = bank.files(bank.event(names[1]).unwrap()).next().unwrap();
    let bytes = packed(src.read(bank.path(track)).unwrap());
    whole.decode(track, &bytes).unwrap();
    assert!(!whole.get(track).unwrap().streamed());
}
