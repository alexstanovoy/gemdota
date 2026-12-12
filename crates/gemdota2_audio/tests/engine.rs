mod support;
use gemdota2_audio::*;
use std::sync::Arc;
use support::Install;

const ROOTS: [&str; 5] = [
    "Hero_Axe.Attack",
    "Hero_Pudge.AttackHookExtend",
    "Hero_FacelessVoid.Chronosphere",
    "Hero_Phoenix.SuperNova.Begin",
    "Hero_LegionCommander.Duel",
];

fn stock() -> (Arc<Catalog>, Media) {
    let install = Install::open();
    let mut read = |p: &str| install.read(p);
    let mut cooker = Cooker::default();
    cooker
        .load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    for hero in [
        "axe",
        "pudge",
        "faceless_void",
        "phoenix",
        "legion_commander",
    ] {
        cooker
            .load(
                &mut read,
                &format!("soundevents/game_sounds_heroes/game_sounds_{hero}.vsndevts"),
            )
            .unwrap();
    }
    let routing = Routing::read(
        &read("scripts/soundmixers.txt").unwrap(),
        Some(&read("sounds/graphs/__main__.vmix_c").unwrap()),
    )
    .unwrap();
    let bank = Catalog::compile(&cooker.graph, routing, ROOTS).unwrap();
    let mut media = Media::new(48 << 20);
    for clip in bank.clips() {
        let bytes = read(bank.path(clip)).unwrap();
        media.insert(clip, Clip::decode(&bytes).unwrap()).unwrap();
    }
    (Arc::new(bank), media)
}
fn engine(bank: &Arc<Catalog>) -> AudioEngine {
    AudioEngine::new(
        Arc::clone(bank),
        Epoch::default(),
        Perspective::Player { seat: 1, team: 0 },
        Seed {
            match_id: 99,
            perspective: 1,
        },
        Sample(0),
        GameTime::default(),
    )
}
fn follow(id: u64) -> Follow {
    Follow {
        subject: Subject {
            name: id,
            generation: 3,
        },
        attachment: 0,
    }
}
fn cue(event: EventId, key: u64, at: u64, source: Source) -> Cue {
    Cue {
        event,
        request: Request {
            epoch: Epoch::default(),
            key: Key {
                occurrence: key,
                ..Default::default()
            },
            at: Time::Ui(Sample(at)),
            audience: Audience::Public,
            source: Some(source),
        },
    }
}
fn starts(commands: &[Command]) -> impl Iterator<Item = (u64, Start)> + '_ {
    commands.iter().filter_map(|c| {
        if let Action::Start(s) = c.action {
            Some((c.header.at.0, s))
        } else {
            None
        }
    })
}
fn mix(
    bank: &Catalog,
    media: &Media,
    commands: &[Command],
    frames: usize,
    block: usize,
) -> Vec<[u32; 2]> {
    let mut mixer = Mixer::new(Arc::clone(bank.routing()), Epoch::default(), Sample(0));
    let mut out = vec![[0.; 2]; frames];
    let mut used = 0;
    for dst in out.chunks_mut(block) {
        used += mixer.pull(media, &commands[used..], dst).unwrap();
    }
    assert_eq!(used, commands.len());
    out.into_iter().map(|s| s.map(f32::to_bits)).collect()
}
#[test]
#[ignore = "requires original build 6997 archives"]
fn install_stack_layers_start_at_exact_samples_and_pcm_is_pull_invariant() {
    let (bank, media) = stock();
    let mut e = engine(&bank);
    for (n, name) in ROOTS.iter().enumerate() {
        e.submit(cue(
            bank.event(name).unwrap(),
            n as u64,
            3 + n as u64 * 101,
            Source::WorldPoint(Point([1500000, 0, 0])),
        ))
        .unwrap();
    }
    e.advance(Sample(4800), &media).unwrap();
    let trace = e.commands();
    for (n, name) in ROOTS.iter().enumerate() {
        let expected_at = 3 + n as u64 * 101;
        let Some((at, start)) = starts(trace).find(|(_, s)| bank.name(s.event) == *name) else {
            panic!("missing {name}: {:?}", e.receipts())
        };
        assert_eq!(at, expected_at);
        assert!(bank.files(start.event).any(|id| id == start.clip));
        assert_eq!(
            start.group,
            bank.routing()
                .group(if n < 2 { "Weapons" } else { "Ultimates" })
                .unwrap()
        );
        assert!(start.gain.stereo[1] > 0);
        assert_eq!(start.gain.stereo[0], 0);
    }
    let (_, parent) = starts(trace)
        .find(|(_, s)| bank.name(s.event) == ROOTS[0])
        .unwrap();
    let (post_at, post) = starts(trace)
        .find(|(_, s)| bank.name(s.event) == "Hero_Axe.Attack.Post")
        .unwrap();
    assert_eq!(post_at, 2403);
    assert_eq!(post.parent, Some(parent.id));
    let reference = mix(&bank, &media, trace, 4800, 4800);
    assert!(reference.iter().any(|frame| *frame != [0; 2]));
    for block in [1, 127, 128, 257, 512, 1024] {
        let other = mix(&bank, &media, trace, 4800, block);
        if let Some(i) = reference.iter().zip(&other).position(|(a, b)| a != b) {
            panic!(
                "first mismatch at {i} block {block}: {:?} vs {:?}",
                reference[i], other[i]
            );
        }
    }
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn hidden_sources_have_no_effect_and_revocation_removes_the_delayed_layer() {
    let (bank, media) = stock();
    let event = bank.event(ROOTS[0]).unwrap();
    let scenario = |hidden| {
        let mut engine = engine(&bank);
        let mut view = View::default();
        view.emitters.insert(follow(3), Emitter::default());
        engine.project(Epoch::default(), view).unwrap();
        if hidden {
            engine
                .submit(cue(event, 9, 0, Source::Follow(follow(7))))
                .unwrap();
            let mut withheld = cue(event, 10, 1, Source::Listener);
            withheld.request.audience = Audience::Team(1);
            engine.submit(withheld).unwrap();
        }
        engine
            .submit(cue(event, 11, 10, Source::Follow(follow(3))))
            .unwrap();
        engine.advance(Sample(20), &media).unwrap();
        engine.project(Epoch::default(), View::default()).unwrap();
        engine.advance(Sample(3000), &media).unwrap();
        let commands = engine.commands();
        assert!(starts(commands).any(|(_, s)| s.event == event));
        assert!(starts(commands).all(|(at, _)| at == 10));
        assert!(commands.iter().any(|c| c.header.at == Sample(20)
            && matches!(
                c.action,
                Action::Stop {
                    reason: End::VisibilityLost,
                    ..
                }
            )));
        let pcm = mix(&bank, &media, commands, 3000, 127);
        assert!(pcm[20..].iter().all(|frame| *frame == [0; 2]));
        (commands.to_vec(), pcm)
    };
    assert_eq!(scenario(true), scenario(false));
}
