//! A speaker's cooked bank: which stock lines it carries, that it survives the wire, and that it
//! joins a playing engine without moving anything already there.
use crate::support::Install;
use gemdota2_audio::*;
use std::{collections::BTreeSet, sync::Arc};

const DROW: &str = "npc_dota_hero_drow_ranger";
const AXE: &str = "npc_dota_hero_axe";

struct Cooked {
    main: Catalog,
    bank: VoiceBank,
    candidates: Vec<Candidate>,
}

fn cook(
    speaker: &str,
    talker: &str,
    voice: &str,
    targets: &BTreeSet<String>,
    things: &[&str],
) -> Cooked {
    let install = Install::open();
    let mut read = |p: &str| install.read(p);
    let mut cooker = Cooker::default();
    cooker
        .load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    cooker.load(&mut read, voice).unwrap();
    let book = Book::read(&mut read, talker).unwrap();
    let candidates = book.candidates(Cast::Hero {
        class: speaker,
        targets,
        things: &things.iter().map(|name| (*name).to_owned()).collect(),
    });
    let lines = candidates.iter().map(|c| (c.rule, c.response)).collect();
    let bank = VoiceBank::compile(&cooker.graph, speaker, vec![book.retain(&lines)]).unwrap();
    let routing = Routing::read(&read("scripts/soundmixers.txt").unwrap(), None).unwrap();
    let mut main = Catalog::compile(&cooker.graph, routing, ["General.Coins"]).unwrap();
    main.require_stacks(&cooker.graph, bank.stacks()).unwrap();
    Cooked {
        main,
        bank,
        candidates,
    }
}

fn axe() -> Cooked {
    cook(
        AXE,
        "scripts/talker/response_rules_axe.vrr",
        "soundevents/voscripts/game_sounds_vo_axe.vsndevts",
        &BTreeSet::new(),
        &["axe_culling_blade", "item_blink", "DOTA_RUNE_HASTE"],
    )
}

fn speaking(cooked: Cooked, speaker: &str) -> (AudioEngine, Media, Talker<'static>, Request) {
    let bank = VoiceBank::decode(&cooked.bank.encode().unwrap()).unwrap();
    let catalog = Arc::new(cooked.main.with_voice(&bank).unwrap());
    let mut media = Media::new(16 << 20);
    for clip in catalog.clips() {
        media
            .insert(clip, Clip::pcm(SAMPLE_RATE, 1, vec![0.25; 480]).unwrap())
            .unwrap();
    }
    let mut engine = AudioEngine::new(
        catalog,
        Epoch::default(),
        Perspective::Player { seat: 1, team: 0 },
        Seed {
            match_id: 7,
            perspective: 1,
        },
        Sample(0),
        AudioTime::default(),
    );
    let book = engine.register_book(bank.books[0].clone()).unwrap();
    let who = Follow {
        subject: Subject {
            name: 3,
            generation: 1,
        },
        attachment: 0,
    };
    let mut view = View::default();
    view.emitters.insert(
        who,
        Emitter {
            local: true,
            class: speaker.into(),
            ..Emitter::default()
        },
    );
    engine.project(Epoch::default(), view).unwrap();
    let talker = Talker {
        book,
        speaker: who.subject,
        facts: &[],
        priority: 0,
        muted: false,
    };
    let request = Request {
        epoch: Epoch::default(),
        key: Key {
            occurrence: 1,
            ..Key::default()
        },
        at: Time::Game(AudioTime::default()),
        audience: Audience::Player(1),
        source: Some(Source::Follow(who)),
    };
    (engine, media, talker, request)
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_voice_bank_keeps_every_reachable_line_and_leaves_out_cosmetic_voices() {
    let cooked = axe();
    let concepts: BTreeSet<&str> = cooked
        .candidates
        .iter()
        .map(|c| CONCEPTS[c.concept])
        .collect();
    for concept in [
        "TLK_DOTA_MOVE",
        "TLK_DOTA_ATTACK",
        "TLK_DOTA_SPAWN",
        "TLK_DOTA_DEATH",
        "TLK_DOTA_KILL",
        "TLK_DOTA_LAST_HIT",
        "TLK_DOTA_LEVELUP",
        "TLK_DOTA_VICTORY",
    ] {
        assert!(concepts.contains(concept), "{concept}");
    }
    assert!(cooked.bank.clips().len() > 100);
    // `customresponse` belongs to a worn cosmetic, and no client of this build wears one.
    assert!(
        cooked
            .bank
            .clips()
            .all(|p| !p.contains("jung_axe") && !p.contains("auto_axe"))
    );
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn every_installed_response_script_reads_even_one_with_a_nameless_scene() {
    use heatel::{Budget, Resource, talker::read_response_rules};
    let install = Install::open();
    let mut read = |p: &str| install.read(p);
    let root = read("scripts/talker/response_rules.vrr_c").unwrap();
    let root = Resource::parse(&root).unwrap();
    let scripts = read_response_rules(&root, &mut Budget::new(16 << 20)).unwrap();
    let mut failed = Vec::new();
    for script in &scripts.includes {
        if let Err(error) = Book::read(&mut read, script) {
            failed.push(format!("{script}: {error}"));
        }
    }
    assert_eq!(scripts.includes.len(), 138);
    assert_eq!(failed, Vec::<String>::new());
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_line_about_one_hero_is_carried_only_where_that_hero_can_be_its_target() {
    let about_warlock = |targets: &BTreeSet<String>| {
        let talker = "scripts/talker/response_rules_axe.vrr";
        let voice = "soundevents/voscripts/game_sounds_vo_axe.vsndevts";
        let cooked = cook(AXE, talker, voice, targets, &[]);
        cooked
            .bank
            .clips()
            .any(|p| p.ends_with("axe_rival_01.vsnd_c"))
    };
    assert!(!about_warlock(&BTreeSet::new()));
    assert!(!about_warlock(&BTreeSet::from([DROW.to_owned()])));
    assert!(about_warlock(&BTreeSet::from([
        "npc_dota_hero_warlock".to_owned()
    ])));
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_line_is_carried_only_if_what_it_asks_for_is_ever_stated() {
    let rules = |things: &[&str]| -> BTreeSet<String> {
        let talker = "scripts/talker/response_rules_tinker.vrr";
        let voice = "soundevents/voscripts/game_sounds_vo_tinker.vsndevts";
        let cooked = cook(
            "npc_dota_hero_tinker",
            talker,
            voice,
            &BTreeSet::new(),
            things,
        );
        let install = Install::open();
        let book = Book::read(&mut |p: &str| install.read(p), talker).unwrap();
        let rules = cooked.candidates.iter().map(|line| line.rule);
        rules.map(|rule| book.rule(rule).to_owned()).collect()
    };
    let rearm = "tinker_CastExecuteIsRearm";
    let missile = "tinker_CastExecuteIsHeatSeekingMissile";
    let has =
        |rules: &BTreeSet<String>, name: &str| rules.iter().any(|rule| rule.starts_with(name));
    let now = rules(&["tinker_rearm"]);
    let before = rules(&["tinker_rearm", "tinker_heat_seeking_missile"]);
    // The missile is gone from the game, and its lines from a pack.
    assert_eq!(
        [has(&now, rearm), has(&now, missile)],
        [true, false],
        "{now:?}"
    );
    assert_eq!(
        [has(&before, rearm), has(&before, missile)],
        [true, true],
        "{before:?}"
    );
    let news = |rule: &&String| rule.contains("_Custom");
    let news: Vec<&String> = now.iter().filter(news).collect();
    assert_eq!(news, ["tinker_CustomIsGameStart"]);
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_voice_bank_survives_the_wire_and_rejects_a_truncated_or_foreign_blob() {
    let cooked = axe();
    let bytes = cooked.bank.encode().unwrap();
    let decoded = VoiceBank::decode(&bytes).unwrap();
    assert_eq!(decoded.speaker, AXE);
    assert_eq!(decoded.encode().unwrap(), bytes);
    assert!(VoiceBank::decode(&bytes[..bytes.len() - 1]).is_err());
    let mut version = bytes.clone();
    version[8] ^= 1;
    assert!(matches!(
        VoiceBank::decode(&version),
        Err(AudioError::UnsupportedBankVersion { .. })
    ));
    assert!(matches!(
        SoundBank::decode(&bytes),
        Err(AudioError::InvalidBankMagic)
    ));
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_joining_voice_never_moves_an_event_or_clip_in_use() {
    let cooked = axe();
    let coins = cooked.main.event("General.Coins").unwrap();
    let clip = cooked.main.files(coins).next().unwrap();
    let path = cooked.main.path(clip).to_owned();
    let next = Arc::new(cooked.main.with_voice(&cooked.bank).unwrap());
    assert_eq!(next.event("General.Coins"), Some(coins));
    assert_eq!(next.path(clip), path);
    assert!(next.event_count() > cooked.main.event_count());
    // Joining twice adds nothing.
    let again = next.with_voice(&cooked.bank).unwrap();
    assert_eq!(again.event_count(), next.event_count());
    assert_eq!(again.clips().len(), next.clips().len());

    let main = Arc::new(cooked.main);
    let mut engine = AudioEngine::new(
        next.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 1,
            perspective: 1,
        },
        Sample(0),
        AudioTime::default(),
    );
    assert_eq!(engine.extend_catalog(Arc::new(again)), Ok(()));
    // A catalogue that lost events would leave dangling indices.
    assert_eq!(engine.extend_catalog(main), Err(Error::UnknownAsset));
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_hero_whose_rules_all_test_a_cosmetic_still_speaks_in_the_default_voice() {
    let cooked = cook(
        DROW,
        "scripts/talker/response_rules_drowranger.vrr",
        "soundevents/voscripts/game_sounds_vo_drowranger.vsndevts",
        &BTreeSet::new(),
        &[],
    );
    assert!(cooked.bank.clips().all(|p| !p.contains("arcana")));
    let (mut engine, media, talker, request) = speaking(cooked, DROW);
    let line = engine
        .speak(request, talker, VoiceEvent::MoveOrder)
        .unwrap();
    assert!(line.is_some(), "default move line");
    engine.advance(Sample(1), &media).unwrap();
    assert_eq!(engine.voice_count(), 1);
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn aligning_after_a_pause_plays_later_cues_on_time_and_keeps_a_cooldown() {
    let (mut engine, media, talker, mut request) = speaking(axe(), AXE);
    assert!(
        engine
            .speak(request, talker, VoiceEvent::MoveOrder)
            .unwrap()
            .is_some()
    );
    // The server stops game time at one second, but the output runs on for ten more.
    engine.advance(Sample(11 * 48_000), &media).unwrap();
    engine.align(AudioTime::micros(1_000_000));
    // Eleven real seconds passed for the speaker, so the three second cooldown is over.
    request.key.occurrence = 2;
    request.at = Time::Game(AudioTime::micros(1_000_000));
    assert!(
        engine
            .speak(request, talker, VoiceEvent::MoveOrder)
            .unwrap()
            .is_some()
    );
    // An order right after is still inside the cooldown, whatever the correction was.
    engine.advance(Sample(11 * 48_000 + 480), &media).unwrap();
    engine.align(AudioTime::micros(500_000));
    request.key.occurrence = 3;
    request.at = Time::Game(AudioTime::micros(500_000));
    assert_eq!(
        engine
            .speak(request, talker, VoiceEvent::MoveOrder)
            .unwrap(),
        None
    );
    // The stranded cue would have been ten seconds late. It starts on its own sample instead.
    let start = engine
        .commands()
        .iter()
        .filter_map(|c| match c.action {
            Action::Start(s) => Some((c.header.at, s.cursor.frame())),
            _ => None,
        })
        .next_back();
    assert_eq!(start, Some((Sample(11 * 48_000), 0)));
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_hero_that_is_nagged_answers_by_how_soon_it_was_asked_before() {
    let cooked = axe();
    let catalog = cooked.main.with_voice(&cooked.bank).unwrap();
    let (mut engine, media, talker, mut request) = speaking(cooked, AXE);
    // Each of its three moods has three lines, numbered in this order.
    let mut ask = |second: u64, event| {
        engine.advance(Sample(second * 48_000), &media).unwrap();
        request.key.occurrence += 1;
        request.at = Time::Ui(engine.sample());
        let choice = engine.speak(request, talker, event).unwrap()?;
        engine.advance(Sample(second * 48_000 + 1), &media).unwrap();
        let said = engine.drain().filter_map(|c| match c.action {
            Action::Start(start) => Some(catalog.name(start.event).to_owned()),
            _ => None,
        });
        assert_eq!(choice.candidates, 3);
        let line = said.last().expect("the chosen line starts");
        let (occasion, take) = line.rsplit_once('_').unwrap();
        let mood = ["calm", "cross", "furious"][take.parse::<usize>().unwrap().div_ceil(3) - 1];
        Some((occasion.to_owned(), mood))
    };
    let said = |occasion: &str, mood| Some((format!("axe_axe_{occasion}"), mood));
    assert_eq!(ask(10, VoiceEvent::NotReady), said("notyet", "calm"));
    assert_eq!(ask(16, VoiceEvent::NotReady), said("notyet", "cross"));
    // Asked once a second, it keeps its pauses and loses its temper.
    let pestered: Vec<_> = (17..27).map(|t| ask(t, VoiceEvent::NotReady)).collect();
    let answers: Vec<_> = pestered.iter().flatten().cloned().collect();
    assert!((1..=2).contains(&answers.len()), "{pestered:?}");
    assert!(
        answers
            .iter()
            .all(|a| Some(a.clone()) == said("notyet", "furious"))
    );
    assert_eq!(ask(60, VoiceEvent::NoMana), said("nomana", "calm"));
}
