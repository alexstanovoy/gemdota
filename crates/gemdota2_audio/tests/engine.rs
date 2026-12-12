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

#[test]
#[ignore = "requires original build 6997 archives"]
fn policy_full_pool_reserves_before_stealing_and_rejects_a_lower_priority_incoming_voice() {
    let (bank, media) = stock();
    let mut e = engine(&bank);
    let event = bank.event(ROOTS[2]).unwrap();
    // 64 equidistant-in-gain positions inside the authored full-volume radius,
    // spaced beyond the stack's repeat radius. One full-level channel per voice.
    for n in 0..64 {
        let point = Point([
            ((n % 8) * 140 - 490) * 1000,
            ((n / 8) * 140 - 490) * 1000,
            0,
        ]);
        e.submit(cue(event, n as u64, 0, Source::WorldPoint(point)))
            .unwrap();
    }
    e.advance(Sample(1), &media).unwrap();
    assert_eq!(e.voice_count(), 64);
    let lower = bank.event(ROOTS[1]).unwrap();
    let mut partial = Media::new(8 << 20);
    e.submit(cue(lower, 64, 1, Source::Listener)).unwrap();
    e.advance(Sample(2), &partial).unwrap();
    assert_eq!(e.counts().waiting, 1);
    assert_eq!(e.counts().stolen, 0);
    let clip = bank.files(lower).next().unwrap();
    partial
        .insert(clip, media.get(clip).unwrap().as_ref().clone())
        .unwrap();
    e.advance(Sample(3), &partial).unwrap();
    assert_eq!(e.counts().refused, 1);
    assert_eq!(e.counts().stolen, 0);
    let incoming = cue(event, 65, 3, Source::WorldPoint(Point([0, 0, 200000])));
    e.submit(incoming).unwrap();
    e.submit(incoming).unwrap();
    e.advance(Sample(4), &media).unwrap();
    assert_eq!(e.counts().stolen, 1);
    assert_eq!(e.voice_count(), 64);
    let (at, last) = starts(e.commands()).last().unwrap();
    assert_eq!((at, last.id), (3, VoiceId(64)));
    assert_eq!(
        e.commands()[64].action,
        Action::Stop {
            id: VoiceId(0),
            reason: End::Stolen,
            fade: 0
        }
    );
    assert_eq!(e.commands()[65].header.at, Sample(3));
    let output = mix(&bank, &media, e.commands(), 256, 127);
    assert_eq!(output, mix(&bank, &media, e.commands(), 256, 256));
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn policy_frozen_game_marker_ui_cancel_epoch_fence_and_frame_schedule_are_exact() {
    use std::num::NonZeroU32;
    let (bank, media) = stock();
    let run = |split: bool| {
        let mut e = engine(&bank);
        let mut game = cue(bank.event(ROOTS[2]).unwrap(), 11, 0, Source::Listener);
        game.request.at = Time::Game(GameTime::ticks(12, 16384, NonZeroU32::new(30).unwrap()));
        e.submit(game).unwrap();
        let cancelled = cue(bank.event(ROOTS[3]).unwrap(), 12, 10000, Source::Listener);
        e.submit(cancelled).unwrap();
        e.submit(cue(
            bank.event(ROOTS[4]).unwrap(),
            13,
            19600,
            Source::Listener,
        ))
        .unwrap();
        e.advance(Sample(10000), &media).unwrap();
        e.cancel(cancelled.request.key, End::Cancelled).unwrap();
        e.set_rate(Rate::PAUSED).unwrap();
        e.set_mix(bank.routing().mix("Paused_Mix").unwrap())
            .unwrap();
        if split {
            for sample in [10001, 13000, 19600, 19601, 29510] {
                e.advance(Sample(sample), &media).unwrap();
            }
        }
        e.advance(Sample(34000), &media).unwrap();
        e.set_rate(Rate::NORMAL).unwrap();
        e.set_mix(MixId::default()).unwrap();
        e.advance(Sample(45000), &media).unwrap();
        assert_eq!(
            starts(e.commands())
                .map(|(at, s)| (at, bank.name(s.event)))
                .collect::<Vec<_>>(),
            [(19600, ROOTS[4]), (43600, ROOTS[2])]
        );
        let before = e.commands().to_vec();
        let epoch = Epoch {
            feed: 1,
            playout: 1,
        };
        e.reset(
            epoch,
            Perspective::Spectator,
            Seed {
                match_id: 99,
                perspective: 2,
            },
            Sample(0),
            GameTime::default(),
            End::Seek,
        )
        .unwrap();
        assert_eq!(e.submit(game), Err(Error::StaleEpoch));
        assert_eq!(e.voice_count(), 0);
        let mut mixer = Mixer::new(bank.routing().clone(), epoch, Sample(0));
        let mut out = [[1.; 2]; 128];
        assert_eq!(
            mixer.pull(&media, &before, &mut out),
            Err(PullError::WrongEpoch)
        );
        mixer.pull(&media, e.commands(), &mut out).unwrap();
        assert_eq!(out, [[0.; 2]; 128]);
        before
    };
    assert_eq!(run(false), run(true));
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn policy_orientation_follow_generation_and_exact_distance_gates() {
    let (bank, media) = stock();
    let mut e = engine(&bank);
    let hook = bank.event(ROOTS[1]).unwrap();
    e.submit(cue(
        hook,
        1,
        0,
        Source::WorldPoint(Point([2_500_001, 0, 0])),
    ))
    .unwrap();
    e.submit(cue(
        hook,
        2,
        0,
        Source::WorldPoint(Point([2_500_000, 0, 0])),
    ))
    .unwrap();
    e.advance(Sample(1), &media).unwrap();
    assert_eq!(starts(e.commands()).count(), 1);
    let mut view = View::default();
    view.emitters.insert(
        follow(7),
        Emitter {
            point: Point([650000, 0, 0]),
            ..Default::default()
        },
    );
    e.project(Epoch::default(), view.clone()).unwrap();
    let cast = bank.event(ROOTS[2]).unwrap();
    e.submit(cue(cast, 3, 1, Source::Follow(follow(7))))
        .unwrap();
    e.advance(Sample(2), &media).unwrap();
    let (_, started) = starts(e.commands()).last().unwrap();
    assert_eq!(started.gain.stereo, [0, 1_000_000]);
    view.listener = Listener::new(Point::default(), [-1, 0, 0]).unwrap();
    e.project(Epoch::default(), view.clone()).unwrap();
    e.advance(Sample(3), &media).unwrap();
    assert!(e.commands().iter().any(|c|c.header.at==Sample(2)&&matches!(c.action,Action::Change{id,gain,..} if id==started.id&&gain.stereo==[1_000_000,0])));
    let mut next = follow(7);
    next.subject.generation += 1;
    view.emitters.clear();
    view.emitters.insert(next, Emitter::default());
    e.project(Epoch::default(), view).unwrap();
    assert!(e.commands().iter().any(|c| c.header.at == Sample(3)
        && matches!(c.action,Action::Stop{id,reason:End::VisibilityLost,..} if id==started.id)));
}
