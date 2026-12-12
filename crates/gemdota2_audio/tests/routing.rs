mod support;
use gemdota2_audio::Routing;
use support::Install;

#[test]
#[ignore = "requires the original build 6997 archives"]
fn path_order_priorities_and_pause_mix_follow_soundmixers() {
    let install = Install::open();
    let routing = Routing::read(
        &install.read("scripts/soundmixers.txt").unwrap(),
        Some(&install.read("sounds/graphs/__main__.vmix_c").unwrap()),
    )
    .unwrap();
    assert_eq!(
        (
            routing.group_count(),
            routing.mix_count(),
            routing.layer_count()
        ),
        (26, 4, 13)
    );
    let id = |name| routing.group(name).unwrap();
    for (name, priority) in [
        ("Announcer", 60),
        ("Ultimates", 60),
        ("Music", 45),
        ("VO", 50),
        ("UI", 50),
        ("Weapons", 50),
        ("Creeps", 40),
    ] {
        assert_eq!(routing.priority(id(name)), priority);
    }
    assert_eq!(
        routing.route(
            "USEPATHMATCH",
            "sounds/weapons/creep/shared/",
            "",
            80_000_000
        ),
        Some(id("Creeps"))
    );
    let paused = routing.mix("Paused_Mix").unwrap();
    assert_eq!(routing.gain_millionths(paused, id("Weapons")), 0);
    assert_eq!(routing.gain_millionths(paused, id("UI")), 400_000);
}

#[test]
#[ignore = "requires the original build 6997 archives"]
fn layer_attack_and_release_use_sample_endpoints_and_muted_voices_do_not_trigger() {
    use gemdota2_audio::*;
    use std::sync::Arc;
    let install = Install::open();
    let mut cooker = Cooker::default();
    cooker
        .load(
            &mut |p| install.read(p),
            "soundevents/soundevents_manifest.vrman",
        )
        .unwrap();
    let catalog = Catalog::compile(&cooker.graph, Routing::default(), ["Shop.PanelUp"]).unwrap();
    let event = catalog.event("Shop.PanelUp").unwrap();
    let clip = catalog.files(event).next().unwrap();
    let routing =
        Arc::new(Routing::read(&install.read("scripts/soundmixers.txt").unwrap(), None).unwrap());
    let mut media = Media::new(32);
    media
        .insert(clip, Clip::pcm(SAMPLE_RATE, 1, vec![0.125]).unwrap())
        .unwrap();
    let id = |name| routing.group(name).unwrap();
    let mut mixer = Mixer::new(routing.clone(), Epoch::default(), Sample(0));
    let cmd = |at, sequence, action| Command {
        header: Header {
            epoch: Epoch::default(),
            at: Sample(at),
            logical: Time::Ui(Sample(at)),
            key: Key::default(),
            sequence,
        },
        action,
    };
    let trigger = |n, group, gain| {
        Action::Start(Start {
            id: VoiceId(n),
            parent: None,
            event,
            clip,
            variant: 0,
            source: Source::Listener,
            group,
            priority: 60,
            cursor: Cursor::default(),
            rate: SAMPLE_RATE,
            looping: Some([0, 1]),
            pitch: Rate::NORMAL,
            gain,
            onset: Gain::UNITY,
            fade_in: 0,
            fade_out: 0,
            speech: None,
            has_lips: false,
        })
    };
    let commands = [
        cmd(0, 0, trigger(0, id("Announcer"), Gain::UNITY)),
        cmd(0, 1, trigger(1, id("Ultimates"), Gain::UNITY)),
        cmd(
            0,
            2,
            trigger(
                2,
                id("QuickDuck"),
                Gain {
                    stereo: [0; 2],
                    trigger: 1_000_000,
                },
            ),
        ),
        cmd(
            14_401,
            3,
            Action::Stop {
                id: VoiceId(0),
                reason: End::Cancelled,
                fade: 0,
            },
        ),
        cmd(
            14_401,
            4,
            Action::Stop {
                id: VoiceId(1),
                reason: End::Cancelled,
                fade: 0,
            },
        ),
    ];
    let mut out = vec![[0.; 2]; 48_001];
    assert_eq!(mixer.pull(&media, &commands, &mut out[..14401]).unwrap(), 3);
    assert_eq!(mixer.bus_gain(id("VO")), 0.3 * 0.5);
    assert_eq!(mixer.bus_gain(id("Weapons")), 0.4 * 0.5 * 0.7);
    // Each layer lerps from unity to its authored multiplier before combination.
    assert_eq!(
        mixer.bus_gain(id("Creeps")),
        0.2 * (1.0 + (0.2 - 1.0)) * 0.5
    );
    assert_eq!(
        mixer
            .pull(&media, &commands[3..], &mut out[..14401])
            .unwrap(),
        2
    );
    assert_eq!(mixer.bus_gain(id("VO")), 0.3);
    assert!(mixer.bus_gain(id("Creeps")) < 0.2);
    mixer.pull(&media, &[], &mut out[14401..]).unwrap();
    assert_eq!(mixer.bus_gain(id("Creeps")), 0.2);
    assert_eq!(mixer.bus_gain(id("Weapons")), 0.4);
}
