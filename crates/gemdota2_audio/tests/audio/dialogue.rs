use crate::support::Install;
use gemdota2_audio::*;
use std::sync::Arc;
fn request(at: u64, n: u64) -> Request {
    Request {
        epoch: Epoch::default(),
        key: Key {
            occurrence: n,
            ..Default::default()
        },
        at: Time::Game(AudioTime::micros(at as i64)),
        audience: Audience::Public,
        source: Some(Source::Listener),
    }
}
fn fixture(talker: &str, voice: &str) -> (AudioEngine, Arc<Catalog>, Arc<Book>, BookId) {
    let src = Install::open();
    let mut read = |p: &str| src.read(p);
    let book = Arc::new(Book::read(&mut read, talker).unwrap());
    let mut cooker = Cooker::default();
    cooker
        .load(&mut read, "soundstacks/soundstacks_manifest.vrman")
        .unwrap();
    cooker.load(&mut read, voice).unwrap();
    let bank = Arc::new(
        Catalog::compile(
            &cooker.graph,
            Routing::default(),
            book.events()
                .filter(|name| cooker.graph.event_definition(name).is_some()),
        )
        .unwrap(),
    );
    let mut e = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        Perspective::Player { seat: 1, team: 2 },
        Seed {
            match_id: 99,
            perspective: 1,
        },
        Sample(0),
        AudioTime::default(),
    );
    let id = e.register_book(book.clone()).unwrap();
    (e, bank, book, id)
}
fn setup() -> (AudioEngine, Media, BookId, Follow) {
    let (mut e, bank, _, book) = fixture(
        "scripts/talker/response_rules_axe.vrr",
        "soundevents/voscripts/game_sounds_vo_axe.vsndevts",
    );
    let mut media = Media::new(4 << 20);
    for clip in bank.clips() {
        media
            .insert(clip, Clip::pcm(SAMPLE_RATE, 1, vec![0.25; 480]).unwrap())
            .unwrap();
    }
    let who = Follow {
        subject: Subject {
            name: 34,
            generation: 7,
        },
        attachment: 0,
    };
    let mut view = View::default();
    view.emitters.insert(
        who,
        Emitter {
            local: true,
            class: "npc_dota_hero_axe".into(),
            ..Default::default()
        },
    );
    e.project(Epoch::default(), view).unwrap();
    (e, media, book, who)
}
fn line(book: BookId, who: Follow, concept: &str) -> Query<'_> {
    Query {
        speaker: Speaker::Unit(who.subject),
        book,
        concept,
        facts: &[("classname", "npc_dota_hero_axe")],
        muted: false,
        interrupt: false,
    }
}
#[test]
#[ignore = "requires original build 6997 archives"]
fn allied_and_enemy_speech_are_distinct_and_hidden_speakers_never_preempt() {
    let (mut e, media, book, who) = setup();
    let query = line(book, who, "TLK_DOTA_SPAWN");
    let mut r = request(0, 1);
    r.source = Some(Source::Follow(who));
    r.audience = Audience::EnemiesOf(2);
    assert_eq!(e.respond_ranked(r, query, 200).unwrap(), None);
    r.audience = Audience::Team(2);
    assert!(e.respond_ranked(r, query, 5).unwrap().is_some());
    r.audience = Audience::EnemiesOf(3);
    r.key.occurrence += 1;
    assert_eq!(e.respond_ranked(r, query, 4).unwrap(), None);
    assert!(e.respond_ranked(r, query, 6).unwrap().is_some());
    e.advance(Sample(24001), &media).unwrap();
    assert_eq!(e.commands().len(), 1);
    assert_eq!(e.commands()[0].header.key, r.key);
    let mut hidden = r;
    hidden.key.occurrence += 1;
    hidden.audience = Audience::Withheld;
    assert_eq!(e.respond_ranked(hidden, query, 255).unwrap(), None);
    assert_eq!(e.voice_count(), 1);
    e.project(Epoch::default(), View::default()).unwrap();
    assert!(matches!(
        e.commands().last().unwrap().action,
        Action::Stop {
            reason: End::VisibilityLost,
            ..
        }
    ));
    assert_eq!(e.respond_ranked(r, query, 255).unwrap(), None);
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn move_and_attack_share_a_cooldown_through_the_exact_last_sample() {
    let (mut e, media, book, who) = setup();
    let mut r = request(0, 10);
    r.audience = Audience::Player(1);
    let first = e
        .respond(r, line(book, who, "TLK_DOTA_MOVE"))
        .unwrap()
        .unwrap();
    let end = first.delay + 480;
    let ready = end + 48_000 + 3 * 48_000;
    let attack = line(book, who, "TLK_DOTA_ATTACK");
    e.advance(Sample(ready - 1), &media).unwrap();
    assert_eq!(e.voice_count(), 0);
    r.key.occurrence = 11;
    r.at = Time::Game(e.clock().game_at(e.sample()));
    assert_eq!(e.respond(r, attack).unwrap(), None);
    e.advance(Sample(ready), &media).unwrap();
    r.at = Time::Game(e.clock().game_at(e.sample()));
    assert!(e.respond(r, attack).unwrap().is_some());
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn public_credit_feeds_the_installed_double_kill_rule_without_a_killer_position() {
    let (mut e, _, book, id) = fixture(
        "scripts/talker/response_rules_announcer_killing_spree.vrr",
        "soundevents/voscripts/game_sounds_vo_announcer_killing_spree.vsndevts",
    );
    assert_eq!(book.sources.len(), 2);
    assert_eq!(book.rule_count(), 1 + 42); // Shared group, then the stock spree book.
    e.begin_kill_history();
    let kill = |n| KillCredit {
        ordinal: n,
        victim: Participant {
            seat: n as u16 + 1,
            team: Side::Dire,
        },
        credit: Credit::Individual(Participant {
            seat: 1,
            team: Side::Radiant,
        }),
        first_blood: Some(false),
    };
    let mut hidden = request(0, 1);
    hidden.audience = Audience::Withheld;
    assert!(e.record_kill(hidden, kill(1)).unwrap().is_none());
    let one = e.record_kill(request(0, 1), kill(1)).unwrap().unwrap();
    assert_eq!((one.streak, one.multiple), (Some(1), Some(1)));
    let two = e
        .record_kill(request(5_999_999, 2), kill(2))
        .unwrap()
        .unwrap();
    assert_eq!(
        (two.streak, two.multiple, two.team_streak),
        (Some(2), Some(2), Some(2))
    );
    let choice = e
        .announce(
            request(5_999_999, 2),
            id,
            Some(Side::Radiant),
            Announcement::Kill(two),
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        book.rule(choice.speech.rule),
        "announcer_killing_spree_CustomIsKillMessageIsDoubleKillIsPlayerTeam_Radiant"
    );
    assert_eq!(e.record_kill(request(5_999_999, 2), kill(2)).unwrap(), None);
    let next = e
        .record_kill(request(12_000_000, 3), kill(3))
        .unwrap()
        .unwrap();
    assert_eq!((next.streak, next.multiple), (Some(3), Some(1)));
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn mid_game_announcer_suppresses_unknown_streaks_and_a_shared_finish_does_not_credit_the_attacker()
{
    let (mut e, _, _, _) = fixture(
        "scripts/talker/response_rules_announcer.vrr",
        "soundevents/voscripts/game_sounds_vo_announcer.vsndevts",
    );
    let radiant = Participant {
        seat: 1,
        team: Side::Radiant,
    };
    let dire = Participant {
        seat: 3,
        team: Side::Dire,
    };
    let one = e
        .record_kill(
            request(0, 1),
            KillCredit {
                ordinal: 1,
                victim: dire,
                credit: Credit::Individual(radiant),
                first_blood: None,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        (one.streak, one.multiple, one.first_blood, one.team_streak),
        (None, None, None, None)
    );
    let two = e
        .record_kill(
            request(1, 2),
            KillCredit {
                ordinal: 2,
                victim: radiant,
                credit: Credit::Shared(Side::Dire),
                first_blood: None,
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        (two.streak, two.multiple, two.team_streak),
        (None, None, Some(1))
    );
    let three = e
        .record_kill(
            request(2, 3),
            KillCredit {
                ordinal: 3,
                victim: dire,
                credit: Credit::Individual(radiant),
                first_blood: Some(false),
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        (three.streak, three.multiple, three.team_streak),
        (Some(1), Some(1), Some(1))
    );
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn projected_speech_uses_disclosed_classname_and_rejects_an_enemy_order_request() {
    let (mut e, _, book, who) = setup();
    let mut view = View::default();
    view.emitters.insert(
        who,
        Emitter {
            class: "npc_dota_hero_axe".into(),
            ..Default::default()
        },
    );
    e.project(Epoch::default(), view).unwrap();
    let talker = Talker {
        book,
        speaker: who.subject,
        facts: &[],
        priority: 1,
        muted: false,
    };
    let mut req = request(0, 4);
    req.audience = Audience::Player(1);
    assert_eq!(e.speak(req, talker, VoiceEvent::MoveOrder).unwrap(), None);
    let picked = e.speak(req, talker, VoiceEvent::Spawn).unwrap().unwrap();
    assert_eq!(
        (picked.candidates, picked.speech.response, picked.delay),
        (7, 0, 24000)
    );
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn a_stop_marker_can_only_end_its_own_projected_source() {
    use heatel::{
        anim::{AnimEvent, EventData},
        kv3::Value,
    };
    let install = Install::open();
    let mut cooker = Cooker::default();
    let mut read = |p: &str| install.read(p);
    cooker
        .load(&mut read, "soundevents/soundevents_manifest.vrman")
        .unwrap();
    let sound = "General.Buy";
    let mut bindings = Bindings::default();
    let start = AnimEvent {
        name: "AE_CL_PLAYSOUND_POSITION".into(),
        frame: 0,
        end_frame: None,
        cycle: 0.,
        data: EventData::Other(Some(Value::object([("name", Value::from(sound))]))),
    };
    let stop = AnimEvent {
        name: "AE_CL_STOPSOUND".into(),
        ..start.clone()
    };
    bindings.animation(&start);
    bindings.animation(&stop);
    bindings.resolve(&cooker);
    let bank =
        Arc::new(Catalog::compile(&cooker.graph, Routing::default(), bindings.roots()).unwrap());
    let hooks = bindings.bind(&bank).unwrap();
    let mut media = Media::new(2048);
    for id in bank.clips() {
        media
            .insert(id, Clip::pcm(SAMPLE_RATE, 1, vec![1.; 96]).unwrap())
            .unwrap();
    }
    let mut e = AudioEngine::new(
        bank,
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 9,
            perspective: 0,
        },
        Sample(0),
        AudioTime::default(),
    );
    let mut r = request(0, 1);
    r.source = Some(Source::WorldPoint(Point::default()));
    assert!(hooks.fire_marker(&mut e, r, &start).unwrap());
    e.advance(Sample(1), &media).unwrap();
    assert_eq!(e.voice_count(), 1);
    let mut wrong = r;
    wrong.at = Time::Ui(Sample(1));
    wrong.source = Some(Source::WorldPoint(Point([0, 1, 0])));
    hooks.fire_marker(&mut e, wrong, &stop).unwrap();
    assert_eq!(e.voice_count(), 1);
    r.at = wrong.at;
    hooks.fire_marker(&mut e, r, &stop).unwrap();
    assert!(matches!(
        e.commands().last().unwrap().action,
        Action::Stop {
            reason: End::Cancelled,
            ..
        }
    ));
}

#[test]
#[ignore = "requires original build 6997 archives"]
fn an_unready_interrupt_cannot_steal_an_audible_line_or_bypass_order_privacy() {
    let (mut e, media, book, who) = setup();
    let private = line(book, who, "TLK_DOTA_MOVE");
    let public = request(0, 1);
    assert_eq!(e.respond(public, private).unwrap(), None);
    let mut accepted = public;
    accepted.audience = Audience::Player(1);
    let first = e.respond(accepted, private).unwrap().unwrap();
    e.advance(Sample(first.delay + 1), &media).unwrap();
    let playing = e.face(who.subject).unwrap().voice;
    let mut replacement = request(0, 2);
    replacement.at = Time::Game(e.clock().game_at(e.sample()));
    let high = line(book, who, "TLK_DOTA_ATTACK");
    let picked = e
        .respond_ranked(
            Request {
                audience: Audience::Player(1),
                ..replacement
            },
            high,
            5,
        )
        .unwrap()
        .unwrap();
    assert_eq!(picked.delay, 0);
    assert_eq!(e.voice_count(), 1);
    e.advance(Sample(first.delay + 2), &Media::new(0)).unwrap();
    assert_eq!(e.face(who.subject).unwrap().voice, playing);
    e.advance(Sample(first.delay + 3), &media).unwrap();
    assert_ne!(e.face(who.subject).unwrap().voice, playing);
    assert!(
        e.commands()
            .iter()
            .any(|cmd| cmd.header.at == Sample(first.delay + 2)
                && matches!(cmd.action,Action::Stop{id,reason:End::Interrupted,..} if id==playing))
    );
}

/// The line an objective announcement selects for `viewer`, or `None` when stock stays silent.
fn announced(viewer: Option<Side>, announcement: Announcement) -> Option<String> {
    let (_, bank, book, _) = fixture(
        "scripts/talker/response_rules_announcer.vrr",
        "soundevents/voscripts/game_sounds_vo_announcer.vsndevts",
    );
    let mut e = AudioEngine::new(
        bank.clone(),
        Epoch::default(),
        viewer.map_or(Perspective::Spectator, |side| Perspective::Player {
            seat: 1,
            team: u16::from(side == Side::Dire),
        }),
        Seed {
            match_id: 99,
            perspective: 1,
        },
        Sample(0),
        AudioTime::default(),
    );
    let id = e.register_book(book).unwrap();
    e.announce(request(0, 1), id, viewer, announcement)
        .unwrap()?;
    let event = e.pending_events().next().expect("announced line is queued");
    Some(bank.name(event).to_owned())
}

fn attacked(team: Side, building: Building, lane: Option<Lane>) -> Announcement {
    Announcement::Structure {
        team,
        building,
        lane,
        denied: None,
        destroyed: false,
    }
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn an_attacked_structure_is_announced_to_its_own_side_and_named_by_team_to_spectators() {
    let tower = attacked(Side::Radiant, Building::Tower, Some(Lane::Top));
    assert_eq!(
        announced(Some(Side::Radiant), tower).as_deref(),
        Some("announcer_announcer_twr_attack_yr_top")
    );
    assert_eq!(announced(Some(Side::Dire), tower), None);
    assert_eq!(
        announced(None, tower).as_deref(),
        Some("announcer_announcer_twr_attack_rad_top")
    );
    let barracks = attacked(Side::Dire, Building::Barracks, Some(Lane::Bottom));
    assert_eq!(
        announced(Some(Side::Dire), barracks).as_deref(),
        Some("announcer_announcer_rax_attack_yr_bot")
    );
    assert_eq!(announced(Some(Side::Radiant), barracks), None);
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn the_pause_an_attacked_tower_asks_for_holds_back_no_other_news() {
    let (mut e, bank, _, book) = fixture(
        "scripts/talker/response_rules_announcer.vrr",
        "soundevents/voscripts/game_sounds_vo_announcer.vsndevts",
    );
    let mut media = Media::new(4 << 20);
    for clip in bank.clips() {
        media
            .insert(clip, Clip::pcm(SAMPLE_RATE, 1, vec![0.25; 480]).unwrap())
            .unwrap();
    }
    let attacked = attacked(Side::Radiant, Building::Tower, Some(Lane::Mid));
    let fallen = Announcement::Structure {
        team: Side::Radiant,
        building: Building::Tower,
        lane: Some(Lane::Mid),
        denied: Some(false),
        destroyed: true,
    };
    let mut said = |second: u64, news| {
        e.advance(Sample(second * 48_000), &media).unwrap();
        let request = request(second * 1_000_000, second);
        let line = e.announce(request, book, Some(Side::Radiant), news);
        line.unwrap().is_some()
    };
    // Stock asks for seven seconds between two warnings about one tower.
    let told = [(1, attacked), (4, attacked), (5, fallen), (12, attacked)];
    assert_eq!(
        told.map(|(second, news)| said(second, news)),
        [true, false, true, true]
    );
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn an_attacked_ancient_glyph_scan_and_draft_clock_select_their_stock_lines() {
    let fort = attacked(Side::Dire, Building::Fort, None);
    assert_eq!(
        announced(Some(Side::Dire), fort).as_deref(),
        Some("announcer_announcer_anc_attack_yr")
    );
    assert_eq!(announced(Some(Side::Radiant), fort), None);
    assert_eq!(
        announced(None, fort).as_deref(),
        Some("announcer_announcer_anc_attack_dire")
    );
    assert_eq!(
        announced(Some(Side::Dire), Announcement::Glyph(Side::Radiant)).as_deref(),
        Some("announcer_announcer_fort_rad")
    );
    // Stock tells a scan to spectators alone, so a player learns nothing about the enemy's.
    assert_eq!(
        announced(None, Announcement::Scan(Side::Dire)).as_deref(),
        Some("announcer_announcer_scan_dire_01")
    );
    assert_eq!(
        announced(Some(Side::Radiant), Announcement::Scan(Side::Dire)),
        None
    );
    assert_eq!(
        announced(Some(Side::Radiant), Announcement::PickTime(10)).as_deref(),
        Some("announcer_announcer_count_pick_10")
    );
    assert_eq!(
        announced(Some(Side::Radiant), Announcement::PickTime(7)),
        None
    );
    let opening = |mode| announced(Some(Side::Dire), Announcement::GameMode(mode));
    assert_eq!(
        opening(1).as_deref(),
        Some("announcer_announcer_type_all_pick")
    );
    assert_eq!(
        opening(2).as_deref(),
        Some("announcer_announcer_type_capt_mode")
    );
}

#[test]
#[ignore = "requires original build 7029 archives"]
fn a_captains_draft_calls_each_turn_by_whose_it_is_and_the_reserve_to_everyone() {
    let turn = |viewer, ban| {
        let team = Side::Radiant;
        announced(viewer, Announcement::DraftTurn { team, ban })
    };
    for (viewer, ban, line) in [
        (Some(Side::Radiant), true, "announcer_announcer_ban_yr"),
        (Some(Side::Dire), true, "announcer_announcer_ban_enm"),
        (None, true, "announcer_announcer_ban_rad"),
        (Some(Side::Radiant), false, "announcer_announcer_pick_yr"),
        (Some(Side::Dire), false, "announcer_announcer_pick_enm"),
        (None, false, "announcer_announcer_pick_rad"),
    ] {
        assert_eq!(turn(viewer, ban).as_deref(), Some(line), "{viewer:?}");
    }
    assert_eq!(
        announced(Some(Side::Dire), Announcement::ReserveTime).as_deref(),
        Some("announcer_announcer_time_reserve")
    );
}
