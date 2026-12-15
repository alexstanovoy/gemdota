mod support;
use gemdota2_audio::*;
use std::sync::Arc;
use support::Install;

#[test]
#[ignore = "requires original build 6997 archives"]
fn authorized_axe_spawn_uses_rule_candidates_and_one_cursor_for_both_faces_and_pcm() {
    let src = Install::open();
    let mut read = |p: &str| src.read(p);
    let mut cooker = Cooker::default();
    cooker
        .load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    cooker
        .load(
            &mut read,
            "soundevents/voscripts/game_sounds_vo_axe.vsndevts",
        )
        .unwrap();
    let book = Arc::new(Book::read(&mut read, "scripts/talker/response_rules_axe.vrr").unwrap());
    let routing = Routing::read(&read("scripts/soundmixers.txt").unwrap(), None).unwrap();
    let bank = Arc::new(
        Catalog::compile(
            &cooker.graph,
            routing,
            book.events()
                .filter(|name| cooker.graph.event_definition(name).is_some()),
        )
        .unwrap(),
    );
    let seed = Seed {
        match_id: 99,
        perspective: 1,
    };
    let epoch = Epoch::default();
    let mut engine = AudioEngine::new(
        bank.clone(),
        epoch,
        Perspective::Player { seat: 1, team: 0 },
        seed,
        Sample(0),
        AudioTime::default(),
    );
    let book_id = engine.register_book(book.clone()).unwrap();
    let subject = Subject {
        name: 2,
        generation: 6,
    };
    let target = Follow {
        subject,
        attachment: 0,
    };
    let request = Request {
        epoch,
        key: Key {
            occurrence: 4,
            ..Default::default()
        },
        at: Time::Game(AudioTime::default()),
        audience: Audience::Player(1),
        source: Some(Source::Follow(target)),
    };
    let line = Query {
        book: book_id,
        speaker: Speaker::Unit(subject),
        concept: "TLK_DOTA_SPAWN",
        facts: &[("classname", "npc_dota_hero_axe")],
        muted: false,
        interrupt: false,
    };
    assert_eq!(engine.respond(request, line).unwrap(), None);
    let mut view = View::default();
    view.emitters.insert(
        target,
        Emitter {
            local: true,
            class: "npc_dota_hero_axe".into(),
            ..Default::default()
        },
    );
    engine.project(epoch, view).unwrap();
    assert_eq!(
        engine
            .respond(
                request,
                Query {
                    muted: true,
                    ..line
                }
            )
            .unwrap(),
        None
    );
    let picked = engine.respond(request, line).unwrap().unwrap();
    assert_eq!(book.rule(picked.speech.rule), "axe_Spawn");
    assert_eq!(picked.candidates, 7);
    assert_eq!(picked.draw, 692370329310039284);
    assert_eq!(picked.speech.response, 0);
    assert_eq!(picked.delay, 24_000);
    assert_eq!(engine.respond(request, line).unwrap(), None);
    let event = bank.event("axe_axe_spawn_01").unwrap();
    let clip = bank.files(event).next().unwrap();
    let mut media = Media::new(1 << 20);
    media
        .insert(clip, Clip::decode(&read(bank.path(clip)).unwrap()).unwrap())
        .unwrap();
    engine.advance(Sample(24_000), &media).unwrap();
    assert!(engine.commands().is_empty());
    engine.advance(Sample(28_608), &media).unwrap();
    let command = engine.commands().first().unwrap();
    let Action::Start(start) = command.action else {
        panic!("{command:?}")
    };
    assert_eq!(
        (command.header.at, start.event, start.speech),
        (Sample(24_000), event, Some(picked.speech))
    );
    assert!(start.has_lips);
    let at = engine.face(subject).unwrap();
    assert_eq!(at.voice, start.id);
    assert_eq!(at.micros, 96_000);
    assert_eq!(at.phoneme(), Some(230));
    assert!(at.lips.unwrap().morph.is_some());
    let mut mixer = Mixer::new(bank.routing().clone(), epoch, Sample(0));
    let mut dst = vec![[0.; 2]; 28_608];
    mixer.pull(&media, engine.commands(), &mut dst).unwrap();
    assert_eq!(mixer.active().next(), Some((at.voice, at.cursor)));
    engine.set_rate(Rate::PAUSED).unwrap();
    engine.advance(Sample(30_000), &media).unwrap();
    assert_eq!(engine.face(subject).unwrap().micros, 96_000);
    engine.set_rate(Rate::NORMAL).unwrap();
    engine.advance(Sample(46_128), &media).unwrap();
    assert_ne!(engine.face(subject).unwrap().phoneme(), Some(230));
    engine.cancel(request.key, End::Interrupted).unwrap();
    assert!(engine.face(subject).is_none());
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn stock_phoneme_filter_and_morph_channels_are_sampled_independently_at_exact_times() {
    use heatel::face::PhonemeTable;
    use heatel::sound::token;
    let install = Install::open();
    let table_bytes = install.read("expressions/heroes/phonemes.txt").unwrap();
    let table = Phonemes::read(&table_bytes).unwrap();
    let source = PhonemeTable::parse(&table_bytes).unwrap();
    assert_eq!((source.keys.len(), source.phonemes.len()), (31, 48));
    let clip = Clip::decode(&install.read("sounds/vo/axe/axe_spawn_01.vsnd_c").unwrap()).unwrap();
    let row = source.phonemes.iter().find(|p| p.code == 230).unwrap();
    let index = row.settings.iter().position(|&x| x != 0.).unwrap();
    let controller = token(&source.keys[index]);
    let event = "axe_axe_spawn_01";
    let mut cooker = Cooker::default();
    for path in [
        "soundstacks/soundstacks_manifest.vrman",
        "soundevents/voscripts/game_sounds_vo_axe.vsndevts",
    ] {
        cooker.load(&mut |p| install.read(p), path).unwrap();
    }
    let bank = Catalog::compile(&cooker.graph, Routing::default(), [event]).unwrap();
    let clip_id = bank.files(bank.event(event).unwrap()).next().unwrap();
    let mut face = Face {
        voice: VoiceId(1),
        clip: clip_id,
        cursor: Cursor::at(0),
        micros: 0,
        lips: clip.lips(),
        expression: None,
        scene_micros: 0,
    };
    let sample = |face: &Face<'_>| {
        let mut result = Vec::new();
        face.sample(&table, |c| result.push(c));
        result
    };
    face.micros = 16_000;
    assert!(sample(&face).iter().all(|c| c.channel != Channel::Viseme));
    face.micros = 96_000;
    let result = sample(&face);
    assert!(result.iter().any(|c| c.channel == Channel::Morph));
    let flex = result
        .iter()
        .find(|c| c.channel == Channel::Viseme && c.controller == controller)
        .unwrap();
    assert_eq!(
        flex.value_millionths,
        (f64::from(row.settings[index]) * 1_000_000.).round() as i64
    );
    // Isolate the 80 ms filter from the baked morph and emphasis channels.
    let mut phonemes = clip.lips().unwrap().clone();
    phonemes.emphasis.clear();
    phonemes.morph = None;
    face.lips = Some(&phonemes);
    for (at, weight) in [(56_000, 500_000), (96_000, 1_000_000)] {
        face.micros = at;
        let visemes = sample(&face);
        assert!(visemes.iter().all(|c| c.channel == Channel::Viseme));
        assert_eq!(visemes[0].weight_millionths, weight);
    }
    face.lips = None;
    assert!(sample(&face).is_empty());
}
