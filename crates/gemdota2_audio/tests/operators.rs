mod support;
use gemdota2_audio::*;
use heatel::{Budget, kv3::Value};
use std::sync::Arc;
use support::Install;

#[test]
#[ignore = "requires original build 6997 archives"]
fn installed_speaker_accumulator_uses_only_the_projected_group_and_rechecks_every_member() {
    let install = Install::open();
    let mut cooker = Cooker::default();
    cooker
        .load(
            &mut |p| install.read(p),
            "soundstacks/soundstacks_manifest.vrman",
        )
        .unwrap();
    let fields = Value::object([
        ("type", Value::from("dota_update_default_multi")),
        ("volume", Value::from(0.25)),
        ("spread_radius", Value::from(100.)),
        ("vsnd_files", Value::from("fixture.vsnd")),
        ("volume_falloff_min", Value::from(1000.)),
    ]);
    cooker
        .graph
        .add_events(
            Value::object([("multi", fields)]),
            &mut Budget::new(1 << 20),
        )
        .unwrap();
    let bank = Arc::new(Catalog::compile(&cooker.graph, Routing::default(), ["multi"]).unwrap());
    let event = bank.event("multi").unwrap();
    let mut media = Media::new(4096);
    media
        .insert(
            bank.files(event).next().unwrap(),
            Clip::pcm(SAMPLE_RATE, 1, vec![1.; 256]).unwrap(),
        )
        .unwrap();
    let mut e = AudioEngine::new(
        bank,
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 1,
            perspective: 0,
        },
        Sample(0),
        AudioTime::default(),
    );
    let follows = [1, 2].map(|name| Follow {
        subject: Subject {
            name,
            generation: 1,
        },
        attachment: 0,
    });
    let mut view = View::default();
    let cue = Cue {
        event,
        request: Request {
            epoch: Epoch::default(),
            key: Key::default(),
            at: Time::Ui(Sample(0)),
            source: Some(Source::Follow(follows[0])),
            audience: Audience::Public,
        },
    };
    view.emitters.insert(
        follows[0],
        Emitter {
            point: Point([500_000, 0, 0]),
            ..Default::default()
        },
    );
    e.project(Epoch::default(), view.clone()).unwrap();
    e.submit_group(cue, &follows).unwrap();
    e.advance(Sample(1), &media).unwrap();
    assert!(e.commands().is_empty());
    view.emitters.insert(
        follows[1],
        Emitter {
            point: Point([-500_000, 0, 0]),
            ..Default::default()
        },
    );
    e.project(Epoch::default(), view.clone()).unwrap();
    e.submit_group(cue, &follows).unwrap();
    e.advance(Sample(2), &media).unwrap();
    let Action::Start(start) = e.commands()[0].action else {
        panic!("expected start")
    };
    assert_eq!(start.gain.stereo, [250000, 250000]);
    view.emitters.remove(&follows[1]);
    e.project(Epoch::default(), view).unwrap();
    assert!(matches!(
        e.commands()[1].action,
        Action::Stop {
            reason: End::VisibilityLost,
            ..
        }
    ));
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn ui_panner_uses_the_stereo_curve_and_an_explicit_bypass() {
    let install = Install::open();
    let mut cooker = Cooker::default();
    cooker
        .load(
            &mut |p| install.read(p),
            "soundstacks/soundstacks_manifest.vrman",
        )
        .unwrap();
    let fields = |mode| {
        Value::object([
            ("type", Value::from("dota_ui_panner")),
            ("volume", Value::from(1.0)),
            ("panner_mode", Value::from(mode)),
            ("uiposition", Value::from("[0.5,0,0]")),
            ("vsnd_files", Value::from("fixture.vsnd")),
        ])
    };
    cooker
        .graph
        .add_events(
            Value::object([("pan", fields(0)), ("bypass", fields(2))]),
            &mut Budget::new(1 << 20),
        )
        .unwrap();
    let bank =
        Arc::new(Catalog::compile(&cooker.graph, Routing::default(), ["pan", "bypass"]).unwrap());
    let mut media = Media::new(1024);
    media
        .insert(
            bank.clips().next().unwrap(),
            Clip::pcm(SAMPLE_RATE, 1, vec![0.25; 256]).unwrap(),
        )
        .unwrap();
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
    for (i, name) in ["pan", "bypass"].into_iter().enumerate() {
        e.submit(Cue {
            event: bank.event(name).unwrap(),
            request: Request {
                epoch: Epoch::default(),
                key: Key {
                    occurrence: i as u64,
                    ..Default::default()
                },
                at: Time::Ui(Sample(i as u64)),
                source: Some(Source::Listener),
                audience: Audience::Public,
            },
        })
        .unwrap();
    }
    e.advance(Sample(2), &media).unwrap();
    let gains: Vec<_> = e
        .commands()
        .iter()
        .filter_map(|c| {
            if let Action::Start(s) = c.action {
                Some(s.gain.stereo)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        gains,
        [[1_000_000, 0], [1_000_000, 1_000_000]],
        "{:?}",
        e.receipts()
    );
}
