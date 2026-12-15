mod support;
use gemdota2_audio::*;
use heatel::{Budget, kv3::Value};
use std::sync::Arc;
use support::Install;

#[test]
#[ignore = "requires original build 6997 archives"]
fn an_authored_remap_fades_the_loop_continuously_across_pause_and_stop() {
    let install = Install::open();
    let mut cook = Cooker::default();
    cook.load(
        &mut |p| install.read(p),
        "soundstacks/soundstacks_manifest.vrman",
    )
    .unwrap();
    let fields = Value::object([
        ("type", Value::from("dota_src1_2d")),
        ("volume_fade_in", Value::from(0.01)),
        ("volume_fade_out", Value::from(0.02)),
        ("loop", Value::from(true)),
        ("vsnd_files", Value::from("fixture.vsnd")),
    ]);
    cook.graph
        .add_events(
            Value::object([("fixture", fields)]),
            &mut Budget::new(1 << 20),
        )
        .unwrap();
    let bank = Arc::new(Catalog::compile(&cook.graph, Routing::default(), ["fixture"]).unwrap());
    let event = bank.event("fixture").unwrap();
    let mut media = Media::new(4);
    media
        .insert(
            bank.files(event).next().unwrap(),
            Clip::pcm(SAMPLE_RATE, 1, vec![1.]).unwrap(),
        )
        .unwrap();
    let mut e = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 1,
            perspective: 2,
        },
        Sample(0),
        AudioTime::default(),
    );
    let key = Key::default();
    e.submit(Cue {
        event,
        request: Request {
            epoch: Epoch::default(),
            key,
            at: Time::Game(AudioTime::default()),
            audience: Audience::Public,
            source: Some(Source::Listener),
        },
    })
    .unwrap();
    e.advance(Sample(120), &media).unwrap();
    e.set_rate(Rate::PAUSED).unwrap();
    e.advance(Sample(360), &media).unwrap();
    e.set_rate(Rate::from_millionths(2_000_000)).unwrap();
    e.advance(Sample(600), &media).unwrap();
    e.cancel(key, End::Cancelled).unwrap();
    e.advance(Sample(1600), &media).unwrap();
    let mut mixer = Mixer::new(bank.routing().clone(), Epoch::default(), Sample(0));
    let mut out = [[0.; 2]; 1600];
    mixer.pull(&media, e.commands(), &mut out).unwrap();
    assert_eq!(out[0], [0.; 2]);
    assert_eq!(out[60], [0.125; 2]);
    assert_eq!(out[120], [0.; 2]);
    assert_eq!(out[360], [0.25; 2]);
    assert_eq!(out[420], [0.5; 2]);
    assert_eq!(out[540], [1.; 2]);
    assert_eq!(out[600], [1.; 2]);
    assert_eq!(out[1080], [0.5; 2]);
    assert_eq!(out[1560], [0.; 2]);
    assert_eq!(mixer.active().count(), 0);
}
