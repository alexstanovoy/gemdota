mod support;
use gemdota2_audio::*;
use std::sync::Arc;
use support::Install;

#[test]
#[ignore = "requires original build 6997 archives"]
fn placement_changes_do_not_restart_a_surviving_ambient_loop() {
    use heatel::sound::soundscapes::SoundscapeEntry;
    let src = Install::open();
    let mut read = |p: &str| src.read(p);
    let mut cooker = Cooker::default();
    cooker
        .load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    let scapes = Cooker::soundscapes(&mut read, "scripts/soundscapes_manifest.txt").unwrap();
    assert_eq!(scapes.len(), 100);
    assert_eq!(
        scapes.iter().iter().map(|s| s.entries.len()).sum::<usize>(),
        487
    );
    let definition = scapes
        .iter()
        .iter()
        .find(|s| {
            s.entries
                .iter()
                .any(|item| matches!(item, SoundscapeEntry::Loop { .. }))
        })
        .unwrap();
    let scape = cooker.ambience(definition).unwrap();
    let bank = Arc::new(
        Catalog::compile(
            &cooker.graph,
            Routing::read(&read("scripts/soundmixers.txt").unwrap(), None).unwrap(),
            scape.events(),
        )
        .unwrap(),
    );
    let program = scape.bind(&bank).unwrap();
    let mut media = Media::new(64 << 20);
    let entry = definition
        .entries
        .iter()
        .position(|e| matches!(e, SoundscapeEntry::Loop { .. }))
        .unwrap();
    let id = bank.event(scape.events().nth(entry).unwrap()).unwrap();
    let loop_id = bank.files(id).next().unwrap();
    media
        .insert(
            loop_id,
            Clip::decode(&read(bank.path(loop_id)).unwrap()).unwrap(),
        )
        .unwrap();
    let mut e = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 11,
            perspective: 1,
        },
        Sample(0),
        AudioTime::default(),
    );
    let request = |occurrence| Request {
        epoch: Epoch::default(),
        key: Key {
            occurrence,
            ..Default::default()
        },
        at: Time::Ui(Sample(0)),
        audience: Audience::Public,
        source: Some(Source::Listener),
    };
    e.enter(request(1), &program).unwrap();
    e.enter(request(2), &program).unwrap();
    e.advance(Sample(20), &media).unwrap();
    e.enter(request(1), &program).unwrap();
    e.cancel(request(2).key, End::Cancelled).unwrap();
    e.advance(Sample(50), &media).unwrap();
    let started: Vec<_> = e
        .commands()
        .iter()
        .filter_map(|c| match c.action {
            Action::Start(s) if s.event == id => Some((c.header.key.occurrence, s)),
            _ => None,
        })
        .collect();
    assert_eq!(started.len(), 2, "{:?}", e.receipts());
    assert!(started.iter().all(|(_, s)| s.looping.is_some()));
    assert_eq!(started[0].0, 1);
    assert_eq!(started[1].0, 2);
    assert!(
        e.commands()
            .iter()
            .all(|c| c.header.key.occurrence != 1 || !matches!(c.action, Action::Stop { .. }))
    );
    assert!(
        e.commands()
            .iter()
            .any(|c| matches!(c.action,Action::Stop{id,..} if id==started[1].1.id))
    );
}
