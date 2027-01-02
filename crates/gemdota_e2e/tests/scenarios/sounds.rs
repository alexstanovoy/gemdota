//! What a player hears, from the fact or the press that raises a sound to the samples a device
//! plays. One duel on the real server is heard live from its own seat, and again from its
//! recording by either side and by a spectator. What only the person at the client does is
//! played in the menu and in a local demo.
mod bodies;
pub(super) mod duel;
pub(super) mod ear;
mod fog;
mod pace;
pub(super) mod places;
mod pointer;
mod screen;

use super::{
    Permit,
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    gpu_permit,
    pack_cache::{open_cached_pack, pump_client_needed},
    screen::{Screen as RenderScreen, at as screen_at},
};
use dotaoss_proto::{
    AbilityId, AbilitySlot, ActionPhase, Cheat, CheatDamage, CheatGameTime, DamageKind, EntityId,
    EventKind, HeroId, SlotId, Target, Team, UnitKind, UnitView, Vec2,
};
use duel::{DIRE, DRAFT, Listening, RADIANT, beside, chapter, duel, live, watching};
use ear::{Ear, names, times};
use gemdota_assets::{
    BucketId, BucketRole, Cache, Epoch, JobOutcome, Link, LoadJob, Loader, Pack, Priority,
    SoundBank,
};
use gemdota_audio::{ANNOUNCER, AudioGains, Clip, DeviceReader, SAMPLE_RATE, Source};
use gemdota_client::{Client, audio::Sounded, hydrate};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::{Action, Clock, Gesture, Input, Perspective, Phase};
use gemdota_feed::Match;
use gemdota_particles::CpIndex;
use gemdota_present::capture::SoundSnapshot;
use gemdota_render::{FACE_REACH, FaceOffset};
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client as MatchSeat, Expected, Manual, Server,
    capture::{
        CameraTarget, CaptureBackend, CapturePerspective, FrameSpec, native::mount_pack_any,
        web::WebHarness,
    },
    expect, resolve_dota_dir,
};
use screen::Screen;
use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, OnceLock},
};

/// Sixty decibels below full scale. A quieter stretch counts as silence.
const AUDIBLE: f32 = 1e-3;
/// The roles the engine tells cues apart by.
const SPEECH: u16 = 13;
const INTERFACE: u16 = 17;

/// What the announcer said, without the pack it is from and which take it is.
fn calls(heard: &[(u32, Sounded)]) -> Vec<&str> {
    let said = names(heard).into_iter();
    said.filter_map(|name| {
        let (_, line) = name.strip_prefix("announcer_")?.split_once("announcer_")?;
        let take = line.rsplit_once('_');
        let numbered = take.filter(|(_, number)| number.parse::<u8>().is_ok());
        Some(numbered.map_or(line, |(line, _)| line))
    })
    .collect()
}

#[test]
fn a_draft_opens_with_its_music_and_the_announcer_and_every_pick_is_heard() {
    let draft = live().during(DRAFT);
    let heard = |event| times(&draft, event);
    expect(
        [
            heard("valve_dota_001.music.ui_hero_select"),
            heard("Stinger.MatchReady"),
            heard("ui.pick_play"),
        ],
        Expected::contract(
            "one track, one call to the draft, two heroes taken",
            [1, 1, 2],
        ),
    );
    let voiced = |line: &str| {
        let names = names(&draft);
        names.iter().filter(|name| name.starts_with(line)).count()
    };
    expect(
        [voiced("nevermore_nev_spawn_"), voiced("lina_lina_spawn_")],
        Expected::contract("each hero taken says a word of its own", [1, 1]),
    );
    expect(
        calls(&draft),
        Expected::contract(
            "the announcer names the mode and calls for a choice",
            vec!["type_all_pick", "now_select"],
        ),
    );
}

#[test]
fn the_match_begins_with_a_prelude_and_both_ancients_sound_the_horn_at_zero() {
    let listening = watching(Perspective::Spectator);
    let horn = chapter("horn").start;
    let started = |event: &str| -> Vec<bool> {
        let named = listening.heard.iter().filter(|(_, s)| s.event == event);
        named.map(|(tick, _)| *tick >= horn).collect()
    };
    expect(
        [
            started("valve_dota_001.music.countdown"),
            started("GameStart.RadiantAncient"),
            started("GameStart.DireAncient"),
        ],
        Expected::contract(
            "the prelude before the horn, and one horn for each side after it",
            [vec![false], vec![true], vec![true]],
        ),
    );
}

#[test]
fn a_frame_after_a_stall_mixes_no_more_than_a_device_can_take_and_loses_nothing() {
    let mut clock = Clock::new(Manual::default());
    let at = clock.now().expect("scenario clock");
    let mut client = Client::new(Match::network(), at, [1280, 720]);
    let pack = playable_showcase_pack_dir(native_harness());
    mount_pack_any(&mut client, at, pack).expect("mount the playable pack");
    client.hydrate_pack(at);
    let mut frame = |millis: u64| {
        clock.port_mut().nanos += millis * 1_000_000;
        let at = clock.now().expect("scenario clock");
        let before = client.supervisor_mut().metrics().written.0;
        client.step_headless(at).expect("a frame of the menu");
        client.supervisor_mut().metrics().written.0 - before
    };
    frame(20);
    let steady = frame(20);
    let stalled = frame(1_000);
    let after: u64 = (0..30).map(|_| frame(20)).sum();
    // The ring to a device holds 4096 frames.
    expect(
        (steady, stalled, stalled + after),
        Expected::contract(
            "a second that was missed is mixed over the next frames, a ring at a time",
            (960, 4096, 48_000 + 30 * 960),
        ),
    );
}

#[test]
fn a_device_that_reads_ahead_in_its_own_periods_never_runs_dry() {
    let mut ear = Ear::at_menu();
    // Sound servers fill a buffer of several periods at once and then ask for one at a time. The
    // display runs on its own clock.
    const PERIOD: usize = 1200;
    let mut period = vec![0_f32; PERIOD * 2];
    for _ in 0..4 {
        ear.device.fill(&mut period);
    }
    let (mut drawn, mut read) = (0_u64, 0_u64);
    let mut opening = 0;
    let mut loudest = 0_f32;
    for frame in 1..=600_u64 {
        ear.clock.port_mut().nanos += 1_000_000_000 / 144;
        let at = ear.now();
        ear.client.prepare_frame(at).expect("prepare a frame");
        drawn += 1;
        while read * PERIOD as u64 * 144 < drawn * u64::from(SAMPLE_RATE) {
            ear.device.fill(&mut period);
            read += 1;
            loudest = period.iter().fold(loudest, |peak, v| peak.max(v.abs()));
        }
        if frame == 60 {
            opening = ear.client.supervisor_mut().metrics().starved;
            loudest = 0.;
        }
    }
    let starved = ear.client.supervisor_mut().metrics().starved;
    expect(
        (starved - opening, loudest > AUDIBLE),
        Expected::owner(
            "the menu music plays without a gap once the device has started",
            (0, true),
        ),
    );
}

/// What `act` makes the interface say within the next third of a second.
fn answer(ear: &mut Ear, act: impl FnOnce(&mut Ear)) -> Vec<String> {
    ear.forget();
    act(ear);
    ear.frames(10);
    let cues = ear
        .heard
        .iter()
        .filter(|(_, sound)| sound.key.role == INTERFACE);
    cues.map(|(_, sound)| sound.event.clone()).collect()
}

#[test]
fn the_menu_plays_its_theme_and_answers_the_pointer() {
    let mut ear = Ear::at_menu();
    // The stock track itself opens near silence.
    ear.seconds(12);
    expect(
        (names(&ear.heard), ear.peak > AUDIBLE),
        Expected::contract(
            "the theme of the menu starts once and is heard",
            (vec!["valve_dota_001.music.ui_main"], true),
        ),
    );
    let tab = ear.panel(&["TopBarLearn"]);
    let pointed = answer(&mut ear, |ear| ear.pointer(Gesture::Move, tab));
    let clicked = answer(&mut ear, |ear| ear.click(&["TopBarLearn"]));
    expect(
        [pointed, clicked],
        Expected::contract(
            "a tab says nothing to a pointer above it, and turns to its page when it is clicked",
            [
                Vec::new(),
                ["ui_topmenu_select", "ui_topmenu_swt"]
                    .map(str::to_owned)
                    .into(),
            ],
        ),
    );
}

#[test]
fn a_hero_whose_page_is_opened_says_the_line_of_its_pick_once() {
    let mut ear = Ear::at_menu();
    ear.click(&["TopBarHeroes"]);
    // The page before it goes first.
    ear.frames(40);
    let mut said = |path: &[&str]| {
        ear.forget();
        ear.click(path);
        ear.seconds(4);
        let lines = names(&ear.heard).into_iter();
        let lines = lines.filter(|name| name.contains("_spawn_"));
        lines.map(str::to_owned).collect::<Vec<_>>()
    };
    let card = gemdota_testkit::hero_card(HeroId::LINA);
    let opened = said(&["HeroGrid", &card]);
    let about = said(&["HeroesSecondaryNav", "HeroesAbout"]);
    expect(
        (opened, about),
        Expected::contract(
            "`PickSound` of the script of the hero, and not again on its other tab",
            (vec!["lina_lina_spawn_01".to_owned()], Vec::new()),
        ),
    );
}

#[test]
fn the_menu_after_a_match_asks_for_no_sound_of_the_match() {
    let mut ear = Ear::at_menu();
    ear.frames(10);
    let before = ear.wants();
    let at = ear.now();
    let launched = ear.client.launch_demo(at, HeroId::SHADOW_FIEND);
    launched.expect("launch the demo");
    ear.frames(10);
    let during = ear.wants();
    let at = ear.now();
    ear.client.leave_to_dashboard(at);
    ear.frames(10);
    expect(
        (
            before.is_empty(),
            during.is_superset(&before),
            during.len() > before.len() + 5,
            ear.wants() == before,
        ),
        Expected::contract(
            "a match asks for sounds of its own besides those of the menu, and only while it lasts",
            (false, true, true, true),
        ),
    );
}

/// The kinds of bundles a host fetches for a match that holds none, in the order its loader hands
/// them out.
fn fetched(ear: &mut Ear) -> Vec<&'static str> {
    let at = ear.now();
    let cache = Cache::new(playable_showcase_pack_dir(native_harness()));
    let pack = cache.open_current().expect("the playable pack");
    let everything = (0..pack.bucket_count()).map(|index| BucketId(index as u16));
    ear.client.evict_buckets(at, everything.collect());
    let voice = |speaker: &str| -> (usize, Vec<usize>) {
        let bank = Link::<SoundBank>::voice(speaker).expect("a speaker");
        let bank = pack.key(bank).expect("a voice of the pack");
        let rules = pack.request(bank, Epoch::new(1)).expect("its bundle");
        let whole = pack.closure(bank, Epoch::new(1));
        let whole = whole.expect("all of its bundles");
        let mut lines: Vec<usize> = whole.iter().map(|w| w.ordinal()).collect();
        lines.retain(|&bundle| bundle != rules.ordinal());
        (rules.ordinal(), lines)
    };
    let [announcer, own, enemy] =
        [ANNOUNCER, "npc_dota_hero_nevermore", "npc_dota_hero_lina"].map(voice);
    let kind = |job: &LoadJob| {
        let bundle = job.request.ordinal();
        let held = &pack.buckets()[bundle];
        // A few of a hero's lines are heard in a draft as well, and are in the bundle of that.
        let voice = held.name.contains("voice");
        if job.priority == Priority::Blocking {
            "what the screen waits for"
        } else if [announcer.0, own.0, enemy.0].contains(&bundle) {
            "the rules of a voice"
        } else if voice && own.1.contains(&bundle) {
            "the lines of the player's hero"
        } else if voice && enemy.1.contains(&bundle) {
            "the lines of the enemy"
        } else if held.role == BucketRole::Audio {
            "sounds that may come soon"
        } else {
            "the rest of the background"
        }
    };
    let (screen, background) = ear.client.desired_shard_requests_prioritized();
    let epoch = background[0].epoch();
    let mut loader = Loader::new(pack.graph(), epoch, pack.bucket_count(), 4);
    loader.sync_wants(0, &screen, &background);
    let (mut order, mut jobs) = (Vec::new(), Vec::new());
    while loader.poll_jobs(&mut jobs) > 0 {
        for job in jobs.drain(..) {
            order.push(kind(&job));
            loader.complete(job.id, 0, JobOutcome::Ready);
        }
    }
    let asked = screen.len() + background.len();
    let once = Expected::contract("the loader hands out each bundle once", asked);
    expect(order.len(), once);
    order.dedup();
    order
}

#[test]
fn what_other_heroes_may_say_waits_for_all_else_a_match_still_fetches() {
    let mut stage = places::Stage::open();
    expect(
        fetched(&mut stage.ear),
        Expected::contract(
            "the order in which the loader of a host hands out what a match lacks",
            vec![
                "what the screen waits for",
                "the rules of a voice",
                "sounds that may come soon",
                "the lines of the player's hero",
                "the rest of the background",
                "the lines of the enemy",
            ],
        ),
    );
}

#[test]
fn a_line_a_hero_is_about_to_say_is_fetched_ahead_of_everything_a_screen_can_do_without() {
    let mut stage = places::Stage::open();
    let at = beside(&stage.hero, 300, 0);
    let before = fetched(&mut stage.ear)[..2].to_vec();
    stage.ear.order(Action::Move(at));
    stage.ear.frame();
    let after = fetched(&mut stage.ear)[..3].to_vec();
    expect(
        [before, after],
        Expected::contract(
            "an order brings the bundle with the line the hero has chosen ahead of the rules",
            [
                vec!["what the screen waits for", "the rules of a voice"],
                vec![
                    "what the screen waits for",
                    "the lines of the player's hero",
                    "the rules of a voice",
                ],
            ],
        ),
    );
}

#[test]
fn a_sound_that_arrives_gives_no_screen_a_reason_to_be_built_again() {
    let cache = Cache::new(playable_showcase_pack_dir(native_harness()));
    let pack = Arc::new(cache.open_current().expect("the playable pack"));
    let at = Clock::new(Manual::default()).now().expect("scenario clock");
    let mut client = Client::new(Match::network(), at, [1280, 720]);
    let mounted = client.mount_pack(at, Arc::clone(&pack));
    let epoch = mounted.expect("mount the playable pack");
    pump_client_needed(&mut client, &cache, &pack, at);
    let mut arrive = |role: BucketRole| {
        let before = (client.scene_revision(), client.pack_work_signature());
        let bucket = pack.buckets().iter().position(|b| b.role == role);
        let id = BucketId(bucket.expect("a bundle of this role") as u16);
        let request = pack.request_for_bucket(id, epoch).expect("its request");
        let bundle = cache.load(&pack, request).expect("read the bundle");
        client
            .on_pack_ready(at, bundle)
            .expect("take the bundle in");
        (
            client.scene_revision() != before.0,
            client.pack_work_signature() != before.1,
        )
    };
    expect(
        [arrive(BucketRole::Audio), arrive(BucketRole::Hero)],
        Expected::contract(
            "the host learns of every bundle that arrived, and the screens only of what they are built from",
            [(false, true), (true, true)],
        ),
    );
}

#[test]
fn every_press_in_a_match_is_answered_by_its_stock_cue() {
    let mut ear = Ear::in_demo(HeroId::SHADOW_FIEND);
    let raze = |ear: &mut Ear| drop(ear.give(Action::Cast(AbilitySlot::of::<0>(), Target::None)));
    let shop = |ear: &mut Ear| ear.click(&["quickbuy", "ShopButton"]);
    let mut heard = vec![
        ("open the shop", answer(&mut ear, shop)),
        ("close the shop", answer(&mut ear, shop)),
        (
            "begin to type",
            answer(&mut ear, |ear| drop(ear.press("Enter"))),
        ),
        (
            "stop typing",
            answer(&mut ear, |ear| drop(ear.press("Escape"))),
        ),
        ("cast what is not learned", answer(&mut ear, raze)),
    ];
    ear.cheat(Cheat::Levels { count: 3 });
    let learn = |ear: &mut Ear| ear.order(Action::Learn(AbilitySlot::of::<0>()));
    heard.push(("learn", answer(&mut ear, learn)));
    heard.push(("cast", answer(&mut ear, raze)));
    heard.push(("cast again at once", answer(&mut ear, raze)));
    ear.cheat(Cheat::Refresh);
    ear.cheat(Cheat::SetPools {
        health: dotaoss_proto::CheatHealthPct::of::<100>(),
        mana: dotaoss_proto::CheatManaPct::of::<0>(),
    });
    heard.push(("cast without mana", answer(&mut ear, raze)));
    let heard: Vec<(&str, Vec<&str>)> = heard
        .iter()
        .map(|(press, cues)| (*press, cues.iter().map(String::as_str).collect()))
        .collect();
    expect(
        heard,
        Expected::contract(
            "one stock cue for each press, and none for a cast that is under way",
            vec![
                ("open the shop", vec!["Shop.PanelUp"]),
                ("close the shop", vec!["Shop.PanelDown"]),
                ("begin to type", vec!["ui.chat_open"]),
                ("stop typing", vec!["ui.chat_close"]),
                (
                    "cast what is not learned",
                    vec!["General.CastFail_AbilityNotLearned"],
                ),
                ("learn", vec!["General.AbilityLearned"]),
                ("cast", vec![]),
                (
                    "cast again at once",
                    vec!["General.CastFail_AbilityInCooldown"],
                ),
                ("cast without mana", vec!["General.CastFail_NoMana"]),
            ],
        ),
    );
}

#[test]
fn selling_items_and_managing_quickbuy_play_stock_cues() {
    let mut ear = Ear::in_demo(HeroId::SHADOW_FIEND);
    ear.click(&["quickbuy", "ShopButton"]);
    ear.frames(5);

    let add_quickbuy = answer(&mut ear, |ear| ear.shift_click(&["shop", "Product1"]));
    let clear_quickbuy = answer(&mut ear, |ear| ear.click(&["quickbuy", "ClearQuickBuy"]));
    let clear_empty = answer(&mut ear, |ear| ear.click(&["quickbuy", "ClearQuickBuy"]));

    // Buy a basic item, drop it on the ground (must NOT play General.Sell), then buy another
    // and sell it through the inventory RMB context menu (MUST play General.Sell).
    ear.right_click(&["shop", "Product1"]);
    ear.frames(5);
    let home = ear.hero().pos;
    ear.forget();
    ear.order(Action::Put(
        dotaoss_proto::ItemSlot::of::<0>(),
        Target::Pos(home),
    ));
    ear.frames(6);
    let drop_sells = times(&ear.heard, "General.Sell");

    ear.right_click(&["shop", "Product1"]);
    ear.frames(5);
    ear.forget();
    ear.right_click(&["inventory_slot_0"]);
    ear.frames(3);
    ear.click(&["ItemMenu", "Sell"]);
    ear.frames(6);
    let menu_sells = times(&ear.heard, "General.Sell");

    // Trying to sell an already-empty slot must NOT play General.Sell.
    ear.forget();
    drop(ear.give(Action::Sell(dotaoss_proto::ItemSlot::of::<0>())));
    ear.frames(6);
    let empty_sells = times(&ear.heard, "General.Sell");

    expect(
        (
            add_quickbuy,
            clear_quickbuy,
            clear_empty,
            drop_sells,
            menu_sells,
            empty_sells,
        ),
        Expected::contract(
            "quickbuy add/clear and item sell play their stock Dota 7029 cues, never on empty or drop",
            (
                vec!["Quickbuy.Confirmation".to_owned()],
                vec!["ui.shortwhoosh".to_owned()],
                Vec::new(),
                0,
                1,
                0,
            ),
        ),
    );
}

#[test]
fn a_hero_ordered_about_without_pause_answers_only_as_often_as_stock_lets_it() {
    let mut ear = Ear::in_demo(HeroId::SHADOW_FIEND);
    ear.seconds(12);
    ear.forget();
    let home = ear.hero();
    for order in 0..60 {
        let step = if order % 2 == 0 { 300 } else { -300 };
        ear.order(Action::Move(beside(&home, step, 0)));
        ear.frames(15);
    }
    let lines: Vec<u64> = ear
        .heard
        .iter()
        .filter(|(_, sound)| sound.key.role == SPEECH)
        .map(|(_, sound)| sound.at.0)
        .collect();
    let shortest = lines.windows(2).map(|pair| pair[1] - pair[0]).min();
    // Each answer is followed by a second of silence and a pause of three more.
    let pause = 4 * u64::from(SAMPLE_RATE);
    expect(
        (
            (4..=8).contains(&lines.len()),
            shortest.is_some_and(|gap| gap > pause),
        ),
        Expected::owner(
            "sixty orders in thirty seconds get a handful of answers, never closer than stock lets them come",
            (true, true),
        ),
    );
}

/// How many frames lie between the first that is heard and the last.
fn lasts(levels: &[f32]) -> usize {
    let heard = |level: &f32| *level > AUDIBLE;
    let first = levels.iter().position(heard).expect("a line that is heard");
    let last = levels.iter().rposition(heard);
    last.map_or(0, |last| last - first)
}

#[test]
fn a_second_match_is_heard_in_the_voice_of_its_own_hero() {
    let mut ear = Ear::at_menu();
    ear.client.set_audio_gains(AudioGains {
        game: 0,
        music: 0,
        ..AudioGains::UNITY
    });
    let cache = Cache::new(playable_showcase_pack_dir(native_harness()));
    let pack = cache.open_current().expect("the playable pack");
    let answers = [HeroId::SHADOW_FIEND, HeroId::LINA].map(|hero| {
        let at = ear.now();
        let launched = ear.client.launch_demo(at, hero);
        launched.expect("launch the demo");
        ear.fetch(&cache, &pack);
        ear.seconds(1);
        ear.fetch(&cache, &pack);
        // The greeting is over.
        ear.seconds(12);
        ear.forget();
        let home = ear.hero();
        ear.order(Action::Move(beside(&home, 300, 0)));
        let levels: Vec<f32> = (0..150)
            .map(|_| {
                ear.peak = 0.;
                ear.frame();
                ear.peak
            })
            .collect();
        let mut spoken = ear.heard.iter();
        let line = spoken.find(|(_, sound)| sound.key.role == SPEECH);
        let line = line.expect("an answer to the order").1.clone();
        // The clip of that name, at the level it was mixed.
        let app = ear.client.session().app();
        let (pack, assets) = app.pack().zip(app.assets()).expect("a mounted pack");
        let stored = hydrate::audio_clip_bytes(pack, assets, &line.clip);
        let stored = stored.expect("a clip of the pack").expect("one at hand");
        let clip = Clip::decode(stored).expect("decode the clip");
        let loudest = |part: &[f32]| part.iter().fold(0_f32, |peak, v| peak.max(v.abs()));
        let gain = loudest(&levels) / loudest(clip.samples());
        let frame = (clip.rate() / 30) as usize * usize::from(clip.channels());
        let parts = clip.samples().chunks(frame);
        let authored: Vec<f32> = parts.map(|part| loudest(part) * gain).collect();
        let whole = lasts(&levels).abs_diff(lasts(&authored)) <= 3;
        let at = ear.now();
        ear.client.leave_to_dashboard(at);
        let kept = ear.client.decoded_sounds();
        let kept = kept.filter(Option::is_none).count();
        ear.frames(5);
        let voice = line.event.split('_').next().unwrap_or_default().to_owned();
        (voice, whole, kept)
    });
    expect(
        answers,
        Expected::contract(
            "each hero answers with a line of its own, which lasts as long as the clip it names, and no line stays decoded after its match",
            [
                ("nevermore".to_owned(), true, 0),
                ("lina".to_owned(), true, 0),
            ],
        ),
    );
}

#[test]
fn a_spell_cast_again_and_again_over_its_own_long_sound_stops_neither_picture_nor_sound() {
    // The sound of one was samples and is cooked. The other's is an MP3. Each lasts for seconds.
    let spells = [
        (
            "npc_dota_hero_puck",
            "puck_dream_coil",
            "Hero_Puck.Dream_Coil",
        ),
        (
            "npc_dota_hero_weaver",
            "weaver_the_swarm",
            "Hero_Weaver.Swarm.Projectile",
        ),
    ];
    let heroes = HeroSelection::List(spells.map(|(hero, ..)| hero.to_owned()).into());
    let mut options = CookOptions::for_map(resolve_dota_dir(), MapChoice::Dota, heroes);
    options.include_world = false;
    options.include_hud = false;
    options.include_particles = false;
    options.include_all_units = false;
    options.skip_mips = 2;
    let (_, cache, pack) = open_cached_pack(&options);
    let heard = spells.map(|(hero, spell, sound)| {
        let mut ear = Ear::before(Arc::clone(&pack));
        let at = ear.now();
        let hero = HeroId::from_key(hero).expect("a hero of the game");
        ear.client.launch_demo(at, hero).expect("launch the demo");
        ear.fetch(&cache, &pack);
        ear.cheat(Cheat::Levels { count: 29 });
        ear.cheat(Cheat::MaxAbilities);
        ear.cheat(Cheat::Wtf { on: true });
        ear.fetch(&cache, &pack);
        let hero = ear.hero();
        let known = hero.abilities.iter();
        let slot = known.map(|a| a.id).position(|id| id.key() == Some(spell));
        let slot = AbilitySlot::new(slot.expect("a spell of the hero") as u8).expect("valid slot");
        let cast = Action::Cast(slot, Target::Pos(beside(&hero, 300, 0)));
        ear.forget();
        for _ in 0..8 {
            ear.order(cast);
            ear.frames(10);
        }
        ear.seconds(8);
        let casts = times(&ear.heard, sound);
        ear.forget();
        ear.order(cast);
        ear.seconds(1);
        (casts, times(&ear.heard, sound), ear.peak > AUDIBLE)
    });
    expect(
        heard,
        Expected::contract(
            "eight casts within three seconds are heard, and once they are over one more is",
            [(8, 1, true); 2],
        ),
    );
}

#[test]
fn a_hero_pressed_for_a_spell_it_has_no_mana_for_says_so_and_loses_patience() {
    let mut ear = Ear::in_demo(HeroId::SHADOW_FIEND);
    ear.cheat(Cheat::Levels { count: 1 });
    ear.order(Action::Learn(AbilitySlot::of::<0>()));
    ear.seconds(12);
    ear.cheat(Cheat::SetPools {
        health: dotaoss_proto::CheatHealthPct::of::<100>(),
        mana: dotaoss_proto::CheatManaPct::of::<0>(),
    });
    ear.forget();
    // Twice a second for eight seconds.
    for _ in 0..16 {
        drop(ear.give(Action::Cast(AbilitySlot::of::<0>(), Target::None)));
        ear.frames(15);
    }
    let spoken = ear.heard.iter();
    let spoken = spoken.filter(|(_, sound)| sound.key.role == SPEECH);
    // Each of its three moods has two lines, numbered in this order.
    let moods = spoken.map(|(_, sound)| match sound.event.as_str() {
        "nevermore_nev_nomana_01" | "nevermore_nev_nomana_02" => "calm",
        "nevermore_nev_nomana_03" | "nevermore_nev_nomana_04" => "cross",
        "nevermore_nev_nomana_05" | "nevermore_nev_nomana_06" => "furious",
        _ => "about something else",
    });
    expect(
        moods.collect::<Vec<_>>(),
        Expected::contract(
            "the stock lines for want of mana, by how soon it is asked again, with a pause between",
            vec!["calm", "furious"],
        ),
    );
}

#[test]
fn a_hero_moves_its_lips_in_the_world_and_on_its_portrait_only_while_it_speaks() {
    let mut ear = Ear::in_demo(HeroId::SHADOW_FIEND);
    ear.client.still_faces();
    ear.seconds(12);
    ear.forget();
    let home = ear.hero();
    ear.order(Action::Move(beside(&home, 300, 0)));
    let mut moved = Vec::new();
    for _ in 0..150 {
        ear.frame();
        moved.push(ear.lips);
    }
    let spoken = ear
        .heard
        .iter()
        .filter(|(_, sound)| sound.key.role == SPEECH);
    expect(
        (
            spoken.count(),
            moved.iter().all(|[world, portrait]| world == portrait),
            moved.iter().filter(|[world, _]| *world).count() > 15,
            moved[90..].contains(&[true; 2]),
        ),
        Expected::owner(
            "one line moves both faces alike for as long as it lasts, and they rest after it",
            (1, true, true, false),
        ),
    );
}

#[test]
fn each_volume_slider_silences_its_own_sounds_and_no_others() {
    let only = |game, music, voice| AudioGains {
        game,
        music,
        voice,
        ..AudioGains::UNITY
    };
    let mut ear = Ear::in_demo(HeroId::SHADOW_FIEND);
    ear.cheat(Cheat::Levels { count: 1 });
    ear.order(Action::Learn(AbilitySlot::of::<0>()));
    // The greeting, the levels and the start of the score.
    ear.seconds(30);
    let home = ear.hero();
    let mut loud = |gains: AudioGains, act: &dyn Fn(&mut Ear)| {
        ear.client.set_audio_gains(gains);
        ear.seconds(8);
        ear.forget();
        act(&mut ear);
        ear.seconds(2);
        ear.peak
    };
    let walk = |ear: &mut Ear| ear.order(Action::Move(beside(&home, 300, 0)));
    let raze = |ear: &mut Ear| ear.order(Action::Cast(AbilitySlot::of::<0>(), Target::None));
    let wait = |_: &mut Ear| {};
    let voice = [loud(only(0, 0, 1000), &wait), loud(only(0, 0, 1000), &walk)];
    let game = [loud(only(1000, 0, 0), &wait), loud(only(1000, 0, 0), &raze)];
    let music = loud(only(0, 1000, 0), &wait);
    let none = loud(only(0, 0, 0), &raze);
    expect(
        (
            voice[0] < AUDIBLE && voice[1] > AUDIBLE,
            game[1] > 4. * game[0],
            music > AUDIBLE,
            none < AUDIBLE,
        ),
        Expected::owner(
            "an order is heard on the voice slider, a spell on the game slider, the score on its own, and nothing with all three down",
            (true, true, true, true),
        ),
    );
}

/// Every way the duel was heard, all of them listened to at once.
fn listeners() -> [(&'static str, &'static Listening); 4] {
    std::thread::scope(|scope| {
        let sides = [RADIANT, DIRE, Perspective::Spectator];
        let recorded = sides.map(|side| scope.spawn(move || watching(side)));
        let played = live();
        let [radiant, dire, spectator] = recorded.map(|side| side.join().expect("a listener"));
        [
            ("the Radiant player", played),
            ("the Radiant side", radiant),
            ("the Dire side", dire),
            ("a spectator", spectator),
        ]
    })
}

#[test]
fn every_chapter_of_the_duel_is_audible_and_no_sound_is_lost() {
    for (who, listening) in listeners() {
        let quiet: Vec<&str> = listening
            .loudest
            .iter()
            .filter(|(_, peak)| **peak < 10. * AUDIBLE)
            .map(|(chapter, _)| *chapter)
            .collect();
        expect(
            (who, quiet, listening.lost(), listening.errors),
            Expected::owner(
                "a device hears every chapter, and no sound comes late, is pushed out or does not decode",
                (who, Vec::new(), Vec::new(), 0),
            ),
        );
    }
}

#[test]
fn what_the_enemy_does_in_the_fog_is_heard_by_the_enemy_and_the_spectator_alone() {
    let casts = |listening: &Listening| {
        let fog = listening.during("fog");
        let cast = ["Hero_Lina.DragonSlave", "Ability.PreLightStrikeArray"];
        cast.map(|event| times(&fog, event))
    };
    expect(
        listeners().map(|(_, listening)| casts(listening)),
        Expected::owner(
            "two spells a map away from every Radiant eye are heard by neither the player nor a recording of that side",
            [[0; 2], [0; 2], [1; 2], [1; 2]],
        ),
    );
}

#[test]
fn a_player_hears_nothing_follow_a_unit_it_has_not_just_seen() {
    let shown = duel::shown();
    let unseen: Vec<(u32, &str)> = live()
        .heard
        .iter()
        .filter_map(|(tick, sound)| {
            let Source::Follow(of) = sound.start.source else {
                return None;
            };
            // A fallen hero says its last words from where it was seen to fall.
            let mut lately = shown.range(tick.saturating_sub(30)..=tick + 2);
            let seen = lately.any(|(_, units)| units.contains(&of.subject.name));
            (!seen).then_some((*tick, sound.event.as_str()))
        })
        .collect();
    expect(
        unseen,
        Expected::owner(
            "every sound that comes from a unit comes from one in the player's own view",
            Vec::new(),
        ),
    );
}

#[test]
fn a_recording_sounds_as_the_match_did_to_the_same_side() {
    // Which of three creeps swinging at once stays silent depends on the camera.
    let tick = |sound: &Sounded| sound.key.occurrence << 1 >> 33;
    // Whoever plays also hears their purse and their hero's answers. The world is the same.
    let world = |listening: &Listening| {
        let cues = listening.heard.iter().map(|(_, sound)| sound);
        let placed = cues.filter(|sound| !matches!(sound.start.source, Source::Listener));
        let mut heard: Vec<(u16, u64, String)> = placed
            .filter(|sound| sound.key.role < SPEECH)
            .map(|sound| (sound.key.role, tick(sound), sound.event.clone()))
            .collect();
        heard.sort_unstable();
        heard
    };
    let (played, recorded) = (world(live()), world(watching(RADIANT)));
    expect(
        played.len() > 50,
        Expected::self_check("the duel gives the comparison something to compare", true),
    );
    expect(
        recorded,
        Expected::owner(
            "the same ticks raise the same sounds in the match and in its recording",
            played,
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use super::*;

    #[test]
    fn both_hosts_play_the_same_samples_of_the_duel() {
        let native = super::super::deterministic_capture::native_harness();
        let pack = super::super::deterministic_capture::playable_showcase_pack_dir(native);
        let spec = FrameSpec {
            id: "duel_heard".to_owned(),
            scene: Default::default(),
            replay_path: None,
            replay_bytes: Some(duel().recording.clone()),
            pack_dir: pack.clone(),
            tick: chapter("creeps").start,
            play_from_tick: Some(chapter("meeting").start),
            fraction_q16: 0,
            perspective: CapturePerspective::Radiant,
            viewport: [640, 360],
            camera: CameraTarget::FocusSeat(0),
            zoom_steps: 0,
            key_steps: Vec::new(),
            pointer_steps: Vec::new(),
            batching: Default::default(),
        };
        let specs = [spec];
        let _gpu = super::super::gpu_permit();
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let sound = |captures: Vec<gemdota_testkit::capture::FrameCapture>| -> SoundSnapshot {
            let capture = captures.into_iter().next();
            capture.expect("one capture").sound
        };
        let (native, web) = std::thread::scope(|scope| {
            let web = scope.spawn(|| web.capture_batch(&specs).expect("browser capture"));
            let native = native.capture_batch(&specs).expect("native capture");
            (sound(native), sound(web.join().expect("browser thread")))
        });
        expect(
            (native.started.len() > 30, native.peak_millionths > 50_000),
            Expected::self_check("the fight is loud and full of sounds", (true, true)),
        );
        expect(
            web,
            Expected::owner(
                "the browser starts the same sounds on the same samples and plays the same signal",
                native,
            ),
        );
    }
}

/// How often the Radiant were told of something, and the ticks they were told it on.
fn told(fact: impl Fn(&EventKind) -> bool) -> Vec<u32> {
    let facts = duel().told.iter().filter(|(_, event)| fact(event));
    facts.map(|(tick, _)| *tick).collect()
}

fn launches(by: EntityId) -> Vec<u32> {
    told(|event| matches!(event, EventKind::AttackLaunched { attacker, .. } if *attacker == by))
}

fn hits(by: EntityId) -> usize {
    let hit = |event: &EventKind| matches!(event, EventKind::Damaged { source: Some(source), inflictor: None, .. } if *source == by);
    told(hit).len()
}

#[test]
fn every_blow_is_heard_once_when_it_is_let_go_and_once_when_it_lands() {
    let (duel, heard) = (duel(), live());
    let (fiend, lina) = (launches(duel.fiend).len(), launches(duel.lina).len());
    expect(
        fiend > 5 && lina > 2,
        Expected::self_check("both heroes attacked", true),
    );
    expect(
        [
            heard.times("Hero_Nevermore.Attack"),
            heard.times("Hero_Nevermore.ProjectileImpact"),
            heard.times("Hero_Lina.attack"),
            heard.times("Hero_Lina.ProjectileImpact"),
        ],
        Expected::contract(
            "one launch for each launch told, one impact for each hit told",
            [fiend, hits(duel.fiend), lina, hits(duel.lina)],
        ),
    );
}

#[test]
fn a_blow_is_heard_on_the_frame_that_shows_it() {
    let heard = live().heard.iter();
    let launched = launches(duel().fiend);
    let apart: Vec<i64> = heard
        .filter(|(_, sound)| sound.event == "Hero_Nevermore.Attack")
        .zip(&launched)
        .map(|((shown, _), told)| i64::from(*shown) - i64::from(*told))
        .collect();
    expect(
        apart.iter().all(|apart| (-1..=1).contains(apart)) && !apart.is_empty(),
        Expected::owner(
            "sound and picture of one blow are at most a tick apart",
            true,
        ),
    );
}

#[test]
fn purchases_levels_and_gold_are_heard_by_their_own_player_alone() {
    let purse = |listening: &Listening| {
        let cue = ["General.Buy", "General.LevelUp", "General.Coins"];
        cue.map(|event| listening.times(event))
    };
    let paid = told(|event| {
        matches!(
            event,
            EventKind::Paid {
                to,
                payment: dotaoss_proto::Payment::Gold { gross, .. },
                ..
            } if *to == dotaoss_proto::SlotId::of::<0>() && *gross > 0
        )
    })
    .len();
    expect(
        paid >= 3,
        Expected::self_check("a hero, a creep and a tower paid the player", true),
    );
    expect(
        listeners().map(|(_, listening)| purse(listening)),
        Expected::owner(
            "two purchases, nine levels at once and every bounty ring for whoever got them",
            [[2, 1, paid], [0; 3], [0; 3], [0; 3]],
        ),
    );
}

#[test]
fn the_announcer_tells_each_side_its_own_news_until_the_result() {
    let match_calls = |listening: &'static Listening| {
        let played = listening.heard.iter().filter(|(tick, _)| *tick > 0);
        let played: Vec<_> = played.cloned().collect();
        calls(&played)
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let news = |tower: &[&str]| {
        let opening = ["battle_prepare", "battle_begin", "1stblood"];
        let all = opening.iter().chain(tower).chain(&["victory_rad"]);
        all.map(|call| (*call).to_owned()).collect::<Vec<_>>()
    };
    expect(
        listeners().map(|(who, listening)| (who, match_calls(listening))),
        Expected::contract(
            "the attacked side is warned of the attack, everyone is told of the fall and of the result",
            [
                ("the Radiant player", news(&["twr_fall_enm_mid"])),
                ("the Radiant side", news(&["twr_fall_enm_mid"])),
                (
                    "the Dire side",
                    news(&["twr_attack_yr_mid", "twr_fall_yr_mid"]),
                ),
                (
                    "a spectator",
                    news(&["twr_attack_dire_mid", "twr_fall_dire_mid"]),
                ),
            ],
        ),
    );
}

#[test]
fn a_fall_is_heard_with_last_words_a_boast_and_first_blood_by_all_who_saw_it() {
    let fall = |listening: &Listening| {
        let heard = listening.during("first blood");
        let names = names(&heard);
        let said = |line: &str| names.iter().filter(|name| name.starts_with(line)).count();
        [
            said("Hero_Lina.Death"),
            said("lina_lina_death_"),
            said("nevermore_nev_firstblood_"),
            said("announcer_killing_spree_announcer_1stblood_"),
        ]
    };
    expect(
        listeners().map(|(_, listening)| fall(listening)),
        Expected::contract("each of the four once for every listener", [[1; 4]; 4]),
    );
}

#[test]
fn the_player_hears_their_own_fall_in_the_score_and_a_word_on_their_return() {
    let revenge = |listening: &Listening| {
        let heard = listening.during("revenge");
        let names = names(&heard);
        let said = |line: &str| names.iter().filter(|name| name.starts_with(line)).count();
        [
            said("Hero_Nevermore.Death"),
            said("nevermore_nev_death_"),
            said("nevermore_nev_respawn_"),
            said("valve_dota_001.music.killed"),
        ]
    };
    expect(
        listeners().map(|(_, listening)| revenge(listening)),
        Expected::contract(
            "everyone hears the fall and the return, and only the player the music of it",
            [[1; 4], [1, 1, 1, 0], [1, 1, 0, 0], [1, 1, 1, 0]],
        ),
    );
}

#[test]
fn a_tower_falls_with_its_own_sound_and_only_a_hero_rings_the_feed() {
    let rung = |listening: &Listening| {
        let chimes = ["notification.teammate.kill", "notification.teammate.death"];
        let chimes = chimes.map(|event| listening.times(event));
        let tower = [
            "Building_DireTower.Destruction",
            "Building_DireTower.Destruction.Distant",
        ];
        let [near, far] = tower.map(|event| listening.times(event));
        [chimes[0] + chimes[1], near, far]
    };
    expect(
        listeners().map(|(_, listening)| rung(listening)),
        Expected::contract(
            "two heroes, one tower and one Ancient fell, and the feed rings for the heroes",
            [[2, 1, 1]; 4],
        ),
    );
}

#[test]
fn every_hero_in_view_greets_the_world_once_live_in_a_recording_and_in_a_demo() {
    let greetings = |names: &[&str]| {
        let greeted = ["nevermore_nev_spawn_", "lina_lina_spawn_"];
        greeted.map(|line| names.iter().filter(|name| name.starts_with(line)).count())
    };
    // In the draft the same lines tell of the picks.
    let in_match = |listening: &'static Listening| {
        let heard = listening.heard.iter().filter(|(tick, _)| *tick > 0);
        let names: Vec<&str> = heard.map(|(_, sound)| sound.event.as_str()).collect();
        greetings(&names)
    };
    expect(
        listeners().map(|(_, listening)| in_match(listening)),
        Expected::contract(
            "each side its own hero, and a spectator both",
            [[1, 0], [1, 0], [0, 1], [1, 1]],
        ),
    );
    let mut ear = Ear::at_menu();
    let at = ear.now();
    let launched = ear.client.launch_demo(at, HeroId::SHADOW_FIEND);
    launched.expect("launch the demo");
    ear.seconds(10);
    expect(
        greetings(&names(&ear.heard)),
        Expected::contract("the hero of a demo as well", [1, 0]),
    );
}

#[test]
fn the_map_sounds_of_night_until_the_horn_and_after_dusk_and_of_day_between() {
    let beds = |chapter: &str| {
        let heard = live().during(chapter);
        let laid = |bed: &str| names(&heard).iter().any(|name| name.starts_with(bed));
        [
            laid("soundscape:default_night:"),
            laid("soundscape:default_day:"),
        ]
    };
    let turned = ["horn", "night"].map(|chapter| {
        let heard = live().during(chapter);
        [
            times(&heard, "General.Morning"),
            times(&heard, "General.Night"),
        ]
    });
    expect(
        (["pregame", "horn", "night"].map(beds), turned),
        Expected::contract(
            "one bed at a time, and each turn of the sky is told once",
            (
                [[true, false], [false, true], [true, false]],
                [[1, 0], [0, 1]],
            ),
        ),
    );
}

#[test]
fn the_score_tells_a_return_from_the_dead_and_each_side_its_own_result() {
    let told = |listening: &Listening| {
        let result = names(&listening.heard);
        let result = result.iter().filter_map(|name| {
            let stinger = name.strip_prefix("valve_dota_001.stinger.")?;
            Some(stinger.to_owned())
        });
        result.collect::<Vec<_>>()
    };
    let ends = |own: &str, result: &str| ["buy_back", own, result].map(str::to_owned).to_vec();
    expect(
        listeners().map(|(_, listening)| told(listening)),
        Expected::contract(
            "the enemy's return, one's own by another stinger, then victory or defeat",
            [
                ends("buy_back_player", "radiant_win"),
                ends("buy_back", "radiant_win"),
                ends("buy_back", "dire_lose"),
                ends("buy_back", "radiant_win"),
            ],
        ),
    );
}

#[test]
fn a_speaking_face_reaches_the_screen_and_rests_after_the_line() {
    let mut screen = Screen::in_demo(HeroId::SHADOW_FIEND);
    screen.still_faces();
    let greeting = screen.faces(360);
    screen.order(|hero| Action::Move(beside(hero, 300, 0)));
    let answer = screen.faces(180);
    let most = |faces: &[usize]| faces.iter().copied().max();
    expect(
        (
            [most(&greeting), most(&answer)],
            answer.iter().filter(|faces| **faces > 0).count() > 15,
            most(&answer[120..]),
        ),
        Expected::owner(
            "the hero and its portrait speak together on the GPU, and both rest after the line",
            ([Some(2); 2], true, Some(0)),
        ),
    );
}

#[test]
fn a_face_that_does_not_fit_its_model_rests_and_costs_no_frame() {
    let mut screen = Screen::in_demo(HeroId::SHADOW_FIEND);
    screen.faces(360);
    screen.order(|hero| Action::Move(beside(hero, 300, 0)));
    let opened = (0..60).any(|_| screen.faces(1) == [2]);
    let pulled = |x| FaceOffset {
        position: [x, 0, 0],
        normal: [0; 3],
    };
    let mut seen = Vec::new();
    for misfit in [vec![pulled(FACE_REACH + 1)], vec![pulled(1); 1 << 17]] {
        let before = screen.refused();
        screen.mask(Some(misfit));
        let rested = screen.faces(3);
        let refused = screen.refused() - before;
        screen.mask(None);
        seen.push((rested, refused > 0, screen.faces(1)));
    }
    let answer = || (vec![0; 3], true, vec![2]);
    expect(
        (opened, seen),
        Expected::contract(
            "a face pulled too far and one with too many vertices both rest, in the world and on \
             the portrait, and the hero speaks on when its own is back",
            (true, vec![answer(), answer()]),
        ),
    );
}

const LOUD_FLOOR: f32 = 0.05;
const SKY_TURN_FLOOR: f32 = 0.02;
const MIDDLE: i32 = 9216;
const PIT: [[i32; 2]; 2] = [[-3194, 2395], [-3044, 2245]];

fn roster_bundle() -> &'static (std::path::PathBuf, Cache, Arc<Pack>) {
    static ROSTER: OnceLock<(std::path::PathBuf, Cache, Arc<Pack>)> = OnceLock::new();
    ROSTER.get_or_init(|| {
        let roster =
            gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("the pack of all heroes");
        let cache = Cache::new(&roster.directory);
        let pack = Arc::new(cache.open_current().expect("open the roster pack"));
        (roster.directory.clone(), cache, pack)
    })
}

fn roster_dir() -> &'static Path {
    &roster_bundle().0
}

fn hero_id(short: &str) -> HeroId {
    let key = if short.starts_with("npc_dota_hero_") {
        short.to_owned()
    } else {
        format!("npc_dota_hero_{short}")
    };
    HeroId::from_key(&key).expect("a stock hero")
}

/// A headless hero demo on the shared roster pack with music muted.
struct SoundDemo {
    ear: Ear,
    cache: &'static Cache,
    pack: &'static Arc<Pack>,
}

impl SoundDemo {
    fn open(hero: HeroId) -> Self {
        let (_, cache, pack) = roster_bundle();
        let mut ear = Ear::before(Arc::clone(pack));
        ear.client.set_audio_gains(AudioGains {
            music: 0,
            ..AudioGains::UNITY
        });
        let at = ear.now();
        ear.client.launch_demo(at, hero).expect("launch demo");
        let mut demo = Self { ear, cache, pack };
        for _ in 0..300 {
            demo.step(1);
            if demo.ear.client.phase() == Phase::Playing {
                break;
            }
        }
        demo.cheat(Cheat::CreepSpawning { on: false });
        demo.cheat(Cheat::Levels { count: 29 });
        demo.cheat(Cheat::MaxAbilities);
        demo.cheat(Cheat::Wtf { on: true });
        demo.step(10);
        demo
    }

    fn step(&mut self, frames: usize) {
        for _ in 0..frames {
            let at = self.ear.now();
            let (blocking, prefetch) = self.ear.client.desired_shard_requests_prioritized();
            if !blocking.is_empty() || !prefetch.is_empty() {
                for request in blocking.into_iter().chain(prefetch) {
                    let bundle = self.cache.load(self.pack, request).expect("load bundle");
                    self.ear
                        .client
                        .on_pack_ready(at, bundle)
                        .expect("publish bundle");
                }
                self.ear.client.hydrate_pack(at);
            }
            self.ear.frame();
        }
    }

    fn cheat(&mut self, cheat: Cheat) {
        self.ear.order(Action::Setup(cheat));
        self.step(3);
    }

    fn own(&mut self) -> UnitView {
        self.ear.hero()
    }

    fn spawn_foe(&mut self, hero: HeroId, offset: [i32; 2]) -> EntityId {
        let before: BTreeSet<EntityId> = self.units().into_iter().map(|u| u.id).collect();
        let at = self.own().pos + Vec2::from_ints(offset[0], offset[1]);
        self.cheat(Cheat::CreateHero {
            hero,
            enemy: true,
            at,
        });
        self.cheat(Cheat::LevelBots { count: 24 });
        self.step(8);
        self.units()
            .into_iter()
            .find(|u| u.hero == Some(hero) && !before.contains(&u.id))
            .expect("spawned foe")
            .id
    }

    fn units(&mut self) -> Vec<UnitView> {
        let at = self.ear.now();
        self.ear
            .client
            .world_view(at)
            .map(|view| view.units.clone())
            .unwrap_or_default()
    }

    fn cast(&mut self, key: &str, target: Target) {
        let ability = AbilityId::from_key(key).expect("a stock ability");
        let own = self.own();
        let slot = own
            .abilities
            .iter()
            .position(|held| held.id == ability)
            .unwrap_or_else(|| panic!("hero lacks {key}"));
        self.ear.order(Action::Cast(
            AbilitySlot::new(slot as u8).expect("valid slot"),
            target,
        ));
    }

    fn heard_at(&self, event: &str) -> Vec<u32> {
        self.ear
            .heard
            .iter()
            .filter_map(|(tick, sound)| (sound.event == event).then_some(*tick))
            .collect()
    }
}

/// A GPU-backed `Screen` with full `Sounded` history and music muted.
struct HeardScreen {
    screen: RenderScreen,
    device: DeviceReader,
    block: Vec<f32>,
    heard: Vec<(u32, Sounded)>,
    peak: f32,
    tick_peak: f32,
    _gpu: Permit,
}

impl HeardScreen {
    fn in_demo(hero: HeroId) -> Self {
        let gpu = gpu_permit();
        let mut screen = RenderScreen::new(roster_dir(), [1280, 720]);
        screen.play_demo(hero);
        let client = screen.presenter.client_mut();
        let gains = AudioGains {
            music: 0,
            ..client.audio_gains()
        };
        client.set_audio_gains(gains);
        client.take_sounded();
        let device = screen
            .presenter
            .supervisor_mut()
            .attach(SAMPLE_RATE, 2)
            .expect("attach stereo device");
        Self {
            screen,
            device,
            block: vec![0.0; 2 * SAMPLE_RATE as usize / 60],
            heard: Vec::new(),
            peak: 0.0,
            tick_peak: 0.0,
            _gpu: gpu,
        }
    }

    fn ticks(&mut self, count: usize) {
        self.tick_peak = 0.0;
        for _ in 0..2 * count {
            self.screen.settle();
            self.device.fill(&mut self.block);
            let frame_peak = self.block.iter().fold(0.0f32, |peak, v| peak.max(v.abs()));
            self.tick_peak = self.tick_peak.max(frame_peak);
            self.peak = self.peak.max(frame_peak);
            let tick = self.screen.tick();
            let sounded = self.screen.presenter.client_mut().take_sounded();
            self.heard
                .extend(sounded.into_iter().map(|sound| (tick, sound)));
        }
    }

    fn forget(&mut self) {
        self.screen.presenter.client_mut().take_sounded();
        self.heard.clear();
        self.peak = 0.0;
        self.tick_peak = 0.0;
    }

    fn own(&self) -> UnitView {
        let snap = self
            .screen
            .presenter
            .match_snapshot(screen_at(self.screen.now));
        snap.frame
            .as_ref()
            .and_then(|frame| frame.hero(SlotId::of::<0>()))
            .expect("own hero")
            .observation()
            .clone()
    }

    fn heard_prefix_count(&self, prefix: &str) -> usize {
        self.heard
            .iter()
            .filter(|(_, sound)| sound.event.starts_with(prefix))
            .count()
    }
}

fn walk_steps_heard(hero: HeroId, event: &str) {
    let mut demo = SoundDemo::open(hero);
    let from = demo.own().pos;
    demo.ear.forget();
    demo.ear
        .order(Action::Move(from + Vec2::from_ints(1200, 0)));
    demo.step(120);
    let walked = demo.own().pos.x.to_int() - from.x.to_int();
    let steps = times(&demo.ear.heard, event);
    expect(
        (walked > 600, demo.ear.peak > LOUD_FLOOR, steps >= 4, steps),
        Expected::contract(
            "walking four seconds moves over 600 units and plays at least four footsteps aloud",
            (true, true, true, steps),
        ),
    );
}

#[test]
#[ignore = "red: GD-G07-030: Earthshaker's Death sound fires on the kill tick and again when his totem lands"]
fn the_totem_of_a_fallen_shaker_crashes_once_when_it_lands() {
    let mut demo = SoundDemo::open(HeroId::EARTHSHAKER);
    demo.ear.forget();
    let killed = demo.ear.tick();
    demo.cheat(Cheat::Suicide);
    demo.step(60);
    let after: Vec<u32> = demo
        .heard_at("Hero_EarthShaker.Death")
        .into_iter()
        .map(|tick| tick.saturating_sub(killed))
        .collect();
    let landed_once = after.len() == 1 && after[0] > 30;
    expect(
        (
            demo.ear.peak > LOUD_FLOOR,
            times(&demo.ear.heard, "BodyImpact_Common.Heavy") > 0,
            landed_once,
            &after,
        ),
        Expected::contract(
            "Earthshaker's totem crash is heard once, more than a second after death",
            (true, true, true, &after),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-010: Gyrocopter's Death sound fires twice (on death and again from the animation)"]
fn gyrocopter_is_heard_to_die_once() {
    let mut demo = SoundDemo::open(HeroId::GYROCOPTER);
    demo.ear.forget();
    demo.cheat(Cheat::Suicide);
    demo.step(70);
    let heard = demo.heard_at("Hero_Gyrocopter.Death");
    expect(
        (demo.ear.peak > LOUD_FLOOR, heard.len()),
        Expected::contract("Gyrocopter's death sound plays once aloud", (true, 1)),
    );
}

#[test]
#[ignore = "red: GD-G07-036a: blended-run footstep markers for Earth Spirit are not bound"]
fn earth_spirit_is_heard_to_walk() {
    walk_steps_heard(HeroId::EARTH_SPIRIT, "Hero_EarthSpirit.Footsteps");
}

#[test]
fn earthshaker_is_heard_to_walk() {
    walk_steps_heard(HeroId::EARTHSHAKER, "Hero_EarthShaker.Footsteps");
}

#[test]
fn elder_titan_is_heard_to_walk() {
    walk_steps_heard(HeroId::ELDER_TITAN, "Hero_ElderTitan.Footsteps");
}

#[test]
#[ignore = "red: GD-G07-036b: blended-run footstep markers for Ember Spirit are not bound"]
fn ember_spirit_is_heard_to_walk() {
    walk_steps_heard(HeroId::EMBER_SPIRIT, "Hero_EmberSpirit.Footsteps");
}

#[test]
#[ignore = "red: GD-G07-036c: blended-run footstep markers for Enchantress are not bound"]
fn enchantress_is_heard_to_walk() {
    walk_steps_heard(HeroId::ENCHANTRESS, "Hero_Enchantress.Footsteps");
}

#[test]
#[ignore = "red: GD-G09-043: Hoodwink's crossbow reload marker is silent during continuous firing"]
fn hoodwink_is_heard_to_reload_after_each_shot() {
    let mut demo = SoundDemo::open(HeroId::HOODWINK);
    let axe = demo.spawn_foe(HeroId::AXE, [450, 0]);
    demo.ear.forget();
    demo.ear.order(Action::Attack(Target::Unit(axe)));
    demo.step(150);
    let shots = demo.heard_at("Hero_Hoodwink.Attack");
    let reloads = demo.heard_at("Hero_Hoodwink.Reload");
    expect(
        (
            demo.ear.peak > LOUD_FLOOR,
            shots.len() > 3,
            reloads.len() + 1 >= shots.len(),
            shots.len(),
            reloads.len(),
        ),
        Expected::contract(
            "Hoodwink reloads aloud after each continuous crossbow shot",
            (true, true, true, shots.len(), reloads.len()),
        ),
    );
}

#[test]
#[ignore = "red: GD-G09-017: a windup whose attack speed changes mid-swing replays its PreAttack marker"]
fn huskar_is_heard_once_for_each_throw_while_his_health_comes_back() {
    let mut demo = SoundDemo::open(HeroId::HUSKAR);
    demo.cheat(Cheat::Wtf { on: false });
    demo.cheat(Cheat::Refresh);
    let axe = demo.spawn_foe(HeroId::AXE, [450, 0]);
    demo.cast("huskar_life_break", Target::Unit(axe));
    demo.step(40);
    demo.ear.order(Action::Attack(Target::Unit(axe)));
    demo.ear.forget();
    let mut throws = BTreeSet::new();
    for _ in 0..90 {
        demo.step(1);
        if let Some(action) = demo.own().action
            && action.phase == ActionPhase::AttackWindup
        {
            throws.insert(action.began);
        }
    }
    let started = times(&demo.ear.heard, "Hero_Huskar.PreAttack");
    let impacts = times(&demo.ear.heard, "Hero_Huskar.ProjectileImpact");

    // Invoker's Wex/Quas swaps shift attack speed mid-swing in the same way.
    let mut invoker = SoundDemo::open(HeroId::INVOKER);
    let axe = invoker.spawn_foe(HeroId::AXE, [450, 0]);
    invoker.cast("invoker_quas", Target::None);
    invoker.cast("invoker_quas", Target::None);
    invoker.cast("invoker_quas", Target::None);
    invoker.step(6);
    invoker.ear.order(Action::Attack(Target::Unit(axe)));
    invoker.ear.forget();
    let mut inv_throws = BTreeSet::new();
    let mut flip_to_wex = true;
    for _ in 0..90 {
        invoker.step(1);
        if let Some(action) = invoker.own().action
            && action.phase == ActionPhase::AttackWindup
        {
            inv_throws.insert(action.began);
            let orb = if flip_to_wex {
                "invoker_wex"
            } else {
                "invoker_quas"
            };
            flip_to_wex = !flip_to_wex;
            invoker.cast(orb, Target::None);
        }
    }
    let inv_pre_attacks = times(&invoker.ear.heard, "Hero_Invoker.PreAttack");
    let inv_impacts = times(&invoker.ear.heard, "Hero_Invoker.ProjectileImpact");
    expect(
        (
            throws.len() > 2,
            impacts > 2,
            demo.ear.peak > LOUD_FLOOR,
            started,
            inv_throws.len() > 2,
            inv_impacts > 2,
            invoker.ear.peak > LOUD_FLOOR,
            inv_pre_attacks,
        ),
        Expected::contract(
            "Huskar and Invoker each play PreAttack once per throw even while attack speed shifts mid-swing",
            (
                true,
                true,
                true,
                throws.len(),
                true,
                true,
                true,
                inv_throws.len(),
            ),
        ),
    );
}

#[test]
fn a_hero_answers_a_walk_with_a_word_and_a_living_portrait() {
    let mut demo = SoundDemo::open(hero_id("riki"));
    demo.ear.client.still_faces();
    demo.step(300);
    let from = demo.own().pos;
    demo.ear.forget();
    demo.ear.order(Action::Move(from + Vec2::from_ints(400, 0)));
    let mut portrait_moved = false;
    for _ in 0..45 {
        demo.step(1);
        portrait_moved |= demo.ear.lips[1];
    }
    let spoken = demo
        .ear
        .heard
        .iter()
        .filter(|(_, sound)| sound.key.role == SPEECH)
        .count();
    let moved = demo.own().pos != from;
    expect(
        (spoken, demo.ear.peak > LOUD_FLOOR, moved, portrait_moved),
        Expected::contract(
            "Riki answers one walk order with one word aloud, moves, and animates his portrait",
            (1, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-022: killing Roshan plays Roshan.Death without DOTAMusic_Stinger.009"]
fn roshan_falls_to_a_stinger_of_his_own() {
    let on_map = |[x, y]: [i32; 2]| Vec2::from_ints(x + MIDDLE, y + MIDDLE);
    let scratch = Scratch::new("roshan_stinger");
    let path = scratch.join("match.drp");
    let server = Server::match_cheats_recording(path.clone());
    let mut players = server.playing([HeroId::SVEN, HeroId::AXE]);
    let [own, other] = &mut players;
    let setup = |seat: &mut MatchSeat, cheat: Cheat| {
        let stamp = seat.frame().presented();
        seat.act(Input::Play(stamp, Action::Setup(cheat)));
    };
    setup(own, Cheat::StartGame);
    setup(own, Cheat::CreepSpawning { on: false });
    let noon = CheatGameTime::new(150).expect("noon game time");
    setup(own, Cheat::SetGameTime { seconds: noon });
    setup(own, Cheat::Levels { count: 29 });
    setup(own, Cheat::Teleport { at: on_map(PIT[1]) });
    for _ in 0..60 {
        MatchSeat::step(own, other);
    }
    let at_tick = own.frame().header().tick;
    let boss = {
        let frame = own.frame();
        let mut units = frame.units().map(|u| u.observation());
        units
            .find(|u| u.kind == UnitKind::Roshan)
            .expect("Roshan in the pit")
            .id
    };
    for _ in 0..12 {
        setup(
            own,
            Cheat::Damage {
                target: Target::Unit(boss),
                amount: CheatDamage::new(1000).expect("damage"),
                kind: DamageKind::Pure,
            },
        );
    }
    for _ in 0..200 {
        MatchSeat::step(own, other);
    }
    own.act(Input::Leave);
    other.act(Input::EndTurn);
    own.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    drop(players);
    drop(server);
    let replay = std::fs::read(&path).expect("recorded match");

    let (_, cache, pack) = roster_bundle();
    let mut ear = Ear::before(Arc::clone(pack));
    let at = ear.now();
    ear.client
        .open_recording(at, replay, Perspective::Team(Team::Radiant))
        .expect("open recording");
    ear.client
        .mount_pack(at, Arc::clone(pack))
        .expect("mount roster pack after opening recording");
    let step_fetch = |ear: &mut Ear| {
        let at = ear.now();
        let (blocking, prefetch) = ear.client.desired_shard_requests_prioritized();
        if !blocking.is_empty() || !prefetch.is_empty() {
            for request in blocking.into_iter().chain(prefetch) {
                let bundle = cache.load(pack, request).expect("load bundle");
                ear.client.on_pack_ready(at, bundle).expect("publish");
            }
            ear.client.hydrate_pack(at);
        }
        ear.frame();
    };
    for _ in 0..3000 {
        if ear.tick() >= at_tick {
            break;
        }
        step_fetch(&mut ear);
    }
    ear.watch(Some(SlotId::of::<0>()));
    ear.forget();
    for _ in 0..160 {
        step_fetch(&mut ear);
    }
    expect(
        (
            times(&ear.heard, "Roshan.Death") > 0,
            ear.peak > LOUD_FLOOR,
            times(&ear.heard, "DOTAMusic_Stinger.009"),
        ),
        Expected::contract(
            "Roshan's death plays Roshan.Death aloud and triggers DOTAMusic_Stinger.009 once",
            (true, true, 1),
        ),
    );
}

#[test]
fn night_falls_dark_and_day_breaks_bright_each_with_its_own_sound() {
    let mut stage = HeardScreen::in_demo(HeroId::SVEN);
    stage.ticks(20);
    let mean_brightness = |stage: &HeardScreen| -> f32 {
        let values = stage.screen.brightness([200, 100, 880, 420]);
        values.iter().sum::<f32>() / values.len() as f32
    };
    let day = mean_brightness(&stage);
    stage.forget();
    stage
        .screen
        .order(Action::Setup(Cheat::TimeOfDay { night: true }));
    stage.ticks(240);
    let night_sound = times(&stage.heard, "General.Night");
    let night_loud = stage.peak > SKY_TURN_FLOOR;
    let night = mean_brightness(&stage);

    stage.forget();
    stage
        .screen
        .order(Action::Setup(Cheat::TimeOfDay { night: false }));
    stage.ticks(240);
    let morning_sound = times(&stage.heard, "General.Morning");
    let morning_loud = stage.peak > SKY_TURN_FLOOR;
    let morning = mean_brightness(&stage);

    expect(
        (
            night_sound,
            night_loud,
            morning_sound,
            morning_loud,
            night < day * 0.9,
            morning > night * 1.1,
        ),
        Expected::contract(
            "night darkens the scene with General.Night and day brightens it with General.Morning",
            (1, true, 1, true, true, true),
        ),
    );
}

fn face_answer(hero: &str, prefix: &str) -> [usize; 3] {
    let mut stage = HeardScreen::in_demo(hero_id(hero));
    stage.screen.presenter.client_mut().still_faces();
    stage.ticks(360);
    stage.forget();
    let to = stage.own().pos + Vec2::from_ints(300, 0);
    stage.screen.order(Action::Move(to));
    let mut most = 0usize;
    let mut last = 0usize;
    for _ in 0..200 {
        stage.ticks(1);
        let speaking = stage.screen.presenter.speaking();
        most = most.max(speaking);
        last = speaking;
    }
    expect(
        (hero, stage.peak > LOUD_FLOOR),
        Expected::contract("hero voice answer is audible", (hero, true)),
    );
    [stage.heard_prefix_count(prefix), most, last]
}

#[test]
fn heroes_with_a_mouth_move_it_in_the_world_and_on_the_portrait_while_they_answer() {
    let told = [
        ("storm_spirit", "stormspirit_"),
        ("spirit_breaker", "spirit_breaker_"),
        ("techies", "techies_"),
        ("spectre", "spectre_"),
    ]
    .map(|(hero, prefix)| face_answer(hero, prefix));
    expect(
        told,
        Expected::contract(
            "each hero speaks one line moving both world and portrait mouths, then rests",
            [[1, 2, 0]; 4],
        ),
    );
}

#[test]
fn heroes_with_a_mouth_move_it_while_they_answer_an_order() {
    for (hero, prefix) in [
        ("windrunner", "windrunner_wind_"),
        ("winter_wyvern", "winter_wyvern_winwyv_"),
        ("witch_doctor", "witchdoctor_wdoc_"),
        ("skeleton_king", "skeleton_king_wraith_"),
        ("zuus", "zuus_zuus_"),
    ] {
        let [lines, most, after] = face_answer(hero, prefix);
        expect(
            (hero, lines, most >= 2, after),
            Expected::contract(
                "each hero answers once, moves at least world and portrait faces, then rests",
                (hero, 1, true, 0),
            ),
        );
    }
}

#[test]
fn io_answers_an_order_with_a_tone_and_no_face() {
    expect(
        face_answer("wisp", "wisp_"),
        Expected::contract(
            "Io answers once with a tone and zero moving faces",
            [1, 0, 0],
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-025: nothing binds wisp_talk or drives CP12 with Io's voice loudness"]
fn io_flashes_as_it_speaks() {
    let mut stage = HeardScreen::in_demo(hero_id("wisp"));
    stage.ticks(360);
    stage.forget();
    let to = stage.own().pos + Vec2::from_ints(300, 0);
    stage.screen.order(Action::Move(to));
    let cp12 = CpIndex::new(12).expect("cp 12");
    let mut drawn = 0u32;
    let mut loud_cp12_levels = BTreeSet::new();
    let mut saw_live_at_rest = false;
    let mut rest_cp12 = 0.0f32;
    for tick in 1..=200 {
        stage.ticks(1);
        drawn = drawn.max(stage.screen.drawn("wisp_talk"));
        let mut live = false;
        let mut frame_cp12 = 0.0f32;
        for effect in stage.screen.presenter.client().live_effects() {
            if effect.tree.definition.path.contains("wisp_talk") {
                live = true;
                frame_cp12 = frame_cp12.max(effect.points[cp12].pos.length());
            }
        }
        if live && frame_cp12 > 0.0 && stage.tick_peak > LOUD_FLOOR {
            loud_cp12_levels.insert((frame_cp12 * 1000.0) as u32);
        }
        if tick > 170 && live {
            saw_live_at_rest = true;
            rest_cp12 = rest_cp12.max(frame_cp12);
        }
    }
    expect(
        (
            stage.heard_prefix_count("wisp_move") > 0,
            stage.peak > LOUD_FLOOR,
            drawn > 0,
            loud_cp12_levels.len() >= 3,
            saw_live_at_rest && rest_cp12 == 0.0,
        ),
        Expected::contract(
            "Io speaks aloud while wisp_talk is drawn, CP12 tracks varying voice loudness per tick, and CP12 returns to 0 once the line ends with the effect still alive",
            (true, true, true, true, true),
        ),
    );
}
