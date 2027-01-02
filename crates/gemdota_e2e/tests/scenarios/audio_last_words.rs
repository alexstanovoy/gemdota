//! What a hero says as it falls, from the blow on a real server to the line. One that will stand up
//! again by itself has other words for that. The server tells of no death then, only the hero's own
//! side that it will be back.
use super::sounds::{
    duel::{DIRE, Play, RADIANT, beside, middle, set},
    ear::{Ear, names, times},
};
use dotaoss_proto::{
    Cheat, CheatHp, CheatVitals, EventKind, HeroId, ItemId, Target, Team, UnitView,
};
use gemdota_assets::Cache;
use gemdota_audio::{AudioGains, Book, Cast};
use gemdota_engine::api::{Action, Duration, Perspective, Phase};
use gemdota_scratch::Scratch;
use gemdota_testkit::{Expected, Install, ScriptedNetwork, Server, expect, resolve_dota_dir};
use std::{
    collections::BTreeSet,
    sync::{Arc, OnceLock},
};

/// The rule in the script of the Shadow Fiend for a fall that he stands up from by himself.
const WILL_BE_BACK: &str = "nevermore_DeathIsReincarnating";
/// The one for every other fall.
const WILL_NOT: &str = "nevermore_Death";

/// A match in which Lina fells the Shadow Fiend twice. He holds the Aegis the first time.
struct Falls {
    recording: Vec<u8>,
    seat: ScriptedNetwork,
    /// The tick of each fall.
    fell: [u32; 2],
    ticks: u32,
}

fn falls() -> &'static Falls {
    static FALLS: OnceLock<Falls> = OnceLock::new();
    FALLS.get_or_init(|| {
        let scratch = Scratch::new("audio_last_words");
        let path = scratch.join("match.drp");
        let server = Server::match_cheats_recording(path.clone());
        let mut play = Play::begin(&server);
        play.left(set(Cheat::CreepSpawning { on: false }));
        play.left(set(Cheat::StartGame));
        // By then a live client has fetched the voices of both.
        play.steps(600);
        let tower = Play::unit(&mut play.left, middle(Team::Radiant));
        let [ours, theirs] = [950, 1300].map(|x| beside(&tower, x, 800));
        play.left(set(Cheat::Teleport { at: ours }));
        play.right(set(Cheat::Teleport { at: theirs }));
        let item = ItemId::from_key("item_aegis").expect("the Aegis");
        play.left(set(Cheat::Item { item }));
        play.steps(30);
        for _ in 0..2 {
            fell(&mut play);
        }
        let told = |wanted: &dyn Fn(&EventKind) -> bool| {
            let told = play.told.iter().find(|(_, event)| wanted(event));
            told.expect("a fall that was told").0
        };
        let spent =
            told(&|event| matches!(event, EventKind::ItemUsed { item: used, .. } if *used == item));
        let died = told(&|event| matches!(event, EventKind::Died { .. }));
        let ticks = play.left.frame().header().tick;
        let seat = play.left.take_network();
        drop(server);
        Falls {
            recording: std::fs::read(&path).expect("the recording"),
            seat,
            fell: [spent, died],
            ticks,
        }
    })
}

/// Have Lina fell the Shadow Fiend with one blow, and wait until he would stand again.
fn fell(play: &mut Play) {
    let fiend = |unit: &UnitView| unit.hero == Some(HeroId::SHADOW_FIEND);
    let own = Play::unit(&mut play.left, fiend).id;
    let foe = Play::unit(&mut play.right, fiend).id;
    // This heals both, so it comes first.
    play.right(set(Cheat::Refresh));
    play.steps(2);
    play.left(set(Cheat::SetVitals {
        target: Target::Unit(own),
        vitals: CheatVitals::Hp(CheatHp::of::<1>()),
    }));
    play.steps(2);
    play.right(Action::Attack(Target::Unit(foe)));
    play.steps(300);
}

/// The rules in the stock script of the Shadow Fiend for his last words, with the lines of each.
fn stock_rules() -> [(&'static str, BTreeSet<String>); 2] {
    let install = Install::open();
    let script = "scripts/talker/response_rules_nevermore.vrr";
    let book = Book::read(&mut |path: &str| install.read(path), script).expect("his script");
    let nobody = BTreeSet::new();
    let lines = book.candidates(Cast::Hero {
        class: book.classname.as_deref().expect("a script of one hero"),
        targets: &nobody,
        things: &nobody,
    });
    [WILL_BE_BACK, WILL_NOT].map(|rule| {
        let lines = lines.iter().filter(|line| book.rule(line.rule) == rule);
        let lines = lines.flat_map(|line| &line.events);
        (rule, lines.map(|line| line.to_lowercase()).collect())
    })
}

/// The rules of all that the Shadow Fiend says within a second of each fall.
fn last_words(mut ear: Ear) -> [Vec<&'static str>; 2] {
    let Falls { fell, ticks, .. } = falls();
    // A live client is some way behind the server.
    for _ in 0..2 * ticks {
        if ear.tick() + 1 >= *ticks || matches!(ear.client.phase(), Phase::Ended(_)) {
            break;
        }
        ear.frame();
    }
    let rules = stock_rules();
    let rule = |line: &str| {
        let mut rules = rules.iter();
        let known = rules.find(|(_, lines)| lines.contains(&line.to_lowercase()));
        known.map_or("some other line", |(rule, _)| *rule)
    };
    fell.map(|fell| {
        let heard = ear.heard.iter();
        let heard = heard.filter(|(tick, _)| (fell..fell + 30).contains(tick));
        let lines = heard.map(|(_, sound)| sound.event.as_str());
        let lines = lines.filter(|event| event.starts_with("nevermore_"));
        lines.map(rule).collect()
    })
}

#[test]
fn a_hero_that_the_aegis_brings_back_has_other_last_words_and_only_for_who_is_told_of_it() {
    let watch = |side| {
        let mut ear = Ear::at_menu();
        ear.open(falls().recording.clone(), side);
        last_words(ear)
    };
    let both = [vec![WILL_BE_BACK], vec![WILL_NOT]];
    expect(
        [watch(RADIANT), watch(Perspective::Spectator), watch(DIRE)],
        Expected::contract(
            "the enemies are not told that he will be back, and he says nothing to them",
            [both.clone(), both.clone(), [vec![], vec![WILL_NOT]]],
        ),
    );
    let mut live = Ear::at_menu();
    live.greet();
    let pause = Duration::from_nanos(100_000_000);
    live.deliver(&falls().seat, 0..u32::MAX, pause);
    expect(
        last_words(live),
        Expected::contract("his player hears both in the match itself", both),
    );
}

fn roster_pack() -> (Cache, Arc<gemdota_assets::Pack>) {
    static ROSTER: OnceLock<gemdota_cooker::pack_cache::Roster> = OnceLock::new();
    let roster = ROSTER.get_or_init(|| {
        gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("the pack of all heroes")
    });
    let cache = Cache::new(&roster.directory);
    let pack = Arc::new(cache.open_current().expect("open the roster pack"));
    (cache, pack)
}

fn step_fetching(ear: &mut Ear, cache: &Cache, pack: &gemdota_assets::Pack, ticks: usize) {
    for _ in 0..ticks {
        let at = ear.now();
        let (screen, background) = ear.client.desired_shard_requests_prioritized();
        if !screen.is_empty() || !background.is_empty() {
            for request in screen.into_iter().chain(background) {
                let loaded = cache.load(pack, request).expect("load a bundle");
                ear.client
                    .on_pack_ready(at, loaded)
                    .expect("publish a bundle");
            }
            ear.client.hydrate_pack(at);
        }
        ear.frame();
    }
}

fn roster_demo(hero: HeroId, music: u32) -> (Ear, Cache, Arc<gemdota_assets::Pack>) {
    let (cache, pack) = roster_pack();
    let mut ear = Ear::before(Arc::clone(&pack));
    ear.client.set_audio_gains(AudioGains {
        music,
        ..AudioGains::UNITY
    });
    let at = ear.now();
    ear.client.launch_demo(at, hero).expect("launch the demo");
    ear.fetch(&cache, &pack);
    step_fetching(&mut ear, &cache, &pack, 180);
    ear.forget();
    (ear, cache, pack)
}

#[test]
fn a_hero_falls_with_a_cry_and_gets_up_with_a_word() {
    let (mut ear, cache, pack) = roster_demo(HeroId::RAZOR, 0);
    let mut cries = Vec::new();
    let mut returns = 0usize;
    let mut up_every_time = true;
    for _ in 0..4 {
        ear.forget();
        ear.cheat(Cheat::Suicide);
        step_fetching(&mut ear, &cache, &pack, 40);
        let death_lines = names(&ear.heard)
            .into_iter()
            .filter(|line| line.contains("_death_"))
            .count();
        cries.push((death_lines, ear.peak > 0.05));
        let mut spoke_return = false;
        for _ in 0..170 {
            step_fetching(&mut ear, &cache, &pack, 1);
            if names(&ear.heard)
                .into_iter()
                .any(|line| line.contains("_respawn_"))
            {
                spoke_return = true;
                break;
            }
        }
        if spoke_return {
            returns += 1;
        }
        for _ in 0..300 {
            if ear.hero().hp > 0 {
                break;
            }
            step_fetching(&mut ear, &cache, &pack, 1);
        }
        up_every_time &= ear.hero().hp > 0;
    }
    expect(
        (cries, returns > 0, up_every_time),
        Expected::contract(
            "a cry aloud on every fall, and a word on return when the last line leaves room",
            (vec![(1, true); 4], true, true),
        ),
    );
}

#[test]
fn each_of_the_five_heroes_dies_aloud() {
    let heroes = [
        (HeroId::SHADOW_DEMON, "shadow_demon_"),
        (HeroId::SHADOW_FIEND, "nevermore_nev_death"),
        (HeroId::SHADOW_SHAMAN, "shadowshaman_shad_death"),
        (HeroId::SHREDDER, "shredder_timb_death"),
        (HeroId::SILENCER, "silencer_silen_death"),
    ];
    let results: Vec<_> = heroes
        .into_iter()
        .map(|(hero, voice)| {
            let (mut ear, cache, pack) = roster_demo(hero, 1000);
            ear.cheat(Cheat::Suicide);
            step_fetching(&mut ear, &cache, &pack, 75);
            let voiced = names(&ear.heard)
                .into_iter()
                .any(|line| line.starts_with(voice));
            let music = times(&ear.heard, "valve_dota_001.music.killed");
            (hero, voiced, music, ear.peak > 0.05)
        })
        .collect();
    let expected: Vec<_> = heroes
        .into_iter()
        .map(|(hero, _)| (hero, true, 1usize, true))
        .collect();
    expect(
        results,
        Expected::contract(
            "each hero falls with last words, the death stinger, and audible output",
            expected,
        ),
    );
}
