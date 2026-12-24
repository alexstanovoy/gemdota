//! What a spell or an item is heard to start, from an order on a real server to the samples.
use dotaoss_proto::{
    AbilityId, AbilitySlot, Cheat, EventKind, Fixed, HeroId, ItemId, ItemSlot, SlotId, Target,
    Team, Vec2,
};
use gemdota2_audio::{
    Action, Audience, Bindings, Catalog, Clip, Cooker, Epoch, Listener, Media, Perspective,
    Phonemes, Point, Routing, Sample, Seed, SoundBank, Trigger,
};
use gemdota2_engine::api::{Action as Order, Clock, Input, Soundtrack, TerrainGrid};
use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota2_testkit::{Client, Expected, Install, Manual, Server, expect, mix_offline};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

/// Sixty decibels below full scale. What is softer counts as silence.
const AUDIBLE: f32 = 1e-3;
/// How long one use is listened to, in ticks: long enough for it to start all it starts, and for
/// what it leaves behind to be over.
const BRIEFLY: u64 = 45;
const TO_THE_END: u64 = 400;
/// Where the two heroes meet, away from every creep and tower.
const PLACE: [i32; 2] = [9216, 9216];

/// The stock sounds of every unit, read once.
struct Stock {
    install: Install,
    cook: Cooker,
    bindings: Bindings,
}

fn stock() -> &'static Stock {
    static STOCK: OnceLock<Stock> = OnceLock::new();
    STOCK.get_or_init(|| {
        let install = Install::open();
        let mut read = |path: &str| install.read(path);
        let mut cook = Cooker::default();
        cook.load(&mut read, "soundevents/soundevents_manifest.vrman")
            .expect("the sound manifest");
        let mut bindings = Bindings::read(&mut read).expect("the stock bindings");
        bindings.load_units(&mut cook, &mut read);
        bindings.resolve(&cook);
        Stock {
            install,
            cook,
            bindings,
        }
    })
}

impl Stock {
    /// A bank of all that these abilities and items may start, as a pack holds it, and its clips.
    fn bank(&self, keys: &[&str]) -> (SoundBank, Media) {
        let roles = || Trigger::ABILITY.into_iter().chain(Trigger::ITEM);
        let told = || Trigger::results().filter_map(|label| self.bindings.result(label));
        let roles = || roles().chain(told());
        let events = keys.iter().flat_map(|key| {
            let named = roles().map(|role| self.bindings.events(role, key));
            named.flatten()
        });
        let mixers = self
            .install
            .read("scripts/soundmixers.txt")
            .expect("mixers");
        let routing = Routing::read(&mixers, None).expect("routing");
        let catalog = Catalog::compile(&self.cook.graph, routing, events).expect("a catalog");
        let bank = SoundBank {
            catalog: Arc::new(catalog),
            bindings: self.bindings.clone(),
            ambience: Default::default(),
            phonemes: Phonemes::default(),
        };
        let bank = SoundBank::decode(&bank.encode().expect("encode")).expect("decode");
        let mut media = Media::new(64 << 20);
        for clip in bank.catalog.clips() {
            let bytes = self.install.read(bank.catalog.path(clip)).expect("a clip");
            media
                .insert(clip, Clip::decode(&bytes).expect("decode a clip"))
                .expect("room for the clip");
        }
        (bank, media)
    }
}

/// Whom a use is aimed at.
#[derive(Clone, Copy)]
enum Aim {
    Nobody,
    Foe,
    Own,
    /// The ground between the two.
    Ground,
}

/// The names of the sounds that one use started, sorted, and whether they are loud enough to hear.
type Heard = (Vec<String>, bool);

/// `hero` stands before Pudge and uses each of these abilities and items in turn, with no mana or
/// cooldown to wait for. The seat numbered `listens` listens. Seat 1 is Pudge's.
fn uses(hero: HeroId, turns: &[(&str, Aim)], listens: usize) -> Vec<Heard> {
    let heard = perform(hero, turns, listens, BRIEFLY).into_iter();
    heard.map(|(heard, _)| heard).collect()
}

/// As [`uses`], listening for so many ticks. Tells of each use as well what still goes round and
/// round at the end.
fn perform(
    hero: HeroId,
    turns: &[(&str, Aim)],
    listens: usize,
    ticks: u64,
) -> Vec<(Heard, Vec<String>)> {
    let keys: Vec<&str> = turns.iter().map(|(key, _)| *key).collect();
    let (bank, media) = stock().bank(&keys);
    let server = Server::solo_cheats();
    let mut clients = server.playing([hero, HeroId::PUDGE]);
    let give = |client: &mut Client, order| {
        let stamp = client.frame().presented();
        client.act(Input::Play(stamp, order));
    };
    let cheat = |client: &mut Client, cheat| give(client, Order::Setup(cheat));
    let steps = |[a, b]: &mut [Client; 2], count: usize| {
        for _ in 0..count {
            Client::step(a, b);
        }
    };
    cheat(&mut clients[0], Cheat::CreepSpawning { on: false });
    cheat(&mut clients[0], Cheat::Wtf { on: true });
    for (client, x) in clients.iter_mut().zip([0, 300]) {
        cheat(client, Cheat::Levels { count: 29 });
        cheat(client, Cheat::MaxAbilities);
        let at = Vec2::from_ints(PLACE[0] + x, PLACE[1]);
        cheat(client, Cheat::Teleport { at });
    }
    for item in keys.iter().filter_map(|key| ItemId::from_key(key)) {
        cheat(&mut clients[0], Cheat::Item { item });
    }
    steps(&mut clients, 30);

    let turns = turns.iter().map(|&(key, aim)| {
        cheat(&mut clients[0], Cheat::Refresh);
        cheat(&mut clients[1], Cheat::Refresh);
        steps(&mut clients, 4);
        let order = {
            let frame = clients[0].frame();
            let [own, foe] = [0, 1].map(|slot| frame.hero(SlotId(slot)).expect("a hero in view"));
            let [own, foe] = [own, foe].map(|hero| hero.observation());
            let target = match aim {
                Aim::Nobody => Target::None,
                Aim::Foe => Target::Unit(foe.id),
                Aim::Own => Target::Unit(own.id),
                Aim::Ground => Target::Pos(Vec2::from_ints(PLACE[0] + 150, PLACE[1])),
            };
            if let Some(item) = ItemId::from_key(key) {
                let mut held = own.items.iter();
                let slot = held.position(|held| held.is_some_and(|held| held.id == item));
                Order::Use(ItemSlot(slot.expect("the item in the bag") as u8), target)
            } else {
                let ability = AbilityId::from_key(key).expect("a stock ability");
                let slot = own.abilities.iter().position(|held| held.id == ability);
                Order::Cast(AbilitySlot(slot.expect("the ability") as u8), target)
            }
        };
        give(&mut clients[0], order);
        listen(&bank, &media, &mut clients, listens, ticks)
    });
    turns.collect()
}

fn listen(
    bank: &SoundBank,
    media: &Media,
    clients: &mut [Client; 2],
    listens: usize,
    ticks: u64,
) -> (Heard, Vec<String>) {
    let rate = clients[listens].app().rate().expect("a rate");
    let seat = listens as u16;
    let at = PLACE.map(|v| v * 1000);
    let listener = Listener::new(Point([at[0], at[1], 0]), [1, 0, 0]).expect("a listener");
    let mut track = None;
    let mut end = Sample(0);
    for tick in 1..=ticks {
        let [caster, foe] = &mut *clients;
        let (listening, other) = match listens {
            0 => (caster, foe),
            _ => (foe, caster),
        };
        Client::step_observing(listening, other, |context| {
            let track = track.get_or_insert_with(|| {
                let from = context.game_tick().expect("a match under way");
                let who = Perspective::Player { seat, team: seat };
                let seed = Seed {
                    match_id: 1,
                    perspective: u64::from(seat),
                };
                let catalog = bank.catalog.clone();
                let mut track = Soundtrack::new(catalog, Epoch::default(), who, seed, rate, from);
                track.bind(&bank.bindings).expect("bind the bank");
                track
            });
            let height = |_| Some(Fixed::ZERO);
            let ground = TerrainGrid::default();
            track
                .project_tick(context, listener, &ground)
                .expect("project the tick");
            track
                .commits(context, Audience::Player(seat), 0, height)
                .expect("commit the facts");
        });
        end = Sample(tick * 48_000 / u64::from(rate.per_second()));
        let track: &mut Soundtrack = track.as_mut().expect("a tick was observed");
        track.commit_until(end, media).expect("commit the samples");
    }
    take(bank, media, &track.expect("a tick was observed"), end)
}

/// What a soundtrack has started until `end`, and what of it goes on without one.
fn take(bank: &SoundBank, media: &Media, track: &Soundtrack, end: Sample) -> (Heard, Vec<String>) {
    let mut started: Vec<String> = Vec::new();
    let mut endless = BTreeMap::new();
    for command in track.commands() {
        match command.action {
            Action::Start(start) => {
                let name = bank.catalog.name(start.event).to_owned();
                if start.looping.is_some() {
                    endless.insert(start.id, name.clone());
                }
                started.push(name);
            }
            Action::Stop { id, .. } => {
                endless.remove(&id);
            }
            _ => {}
        }
    }
    started.sort_unstable();
    let mut output = vec![[0.0_f32; 2]; end.0 as usize];
    let block = 512.try_into().expect("a block");
    let (commands, epoch) = (track.commands(), Epoch::default());
    mix_offline(&bank.catalog, media, epoch, commands, &mut output, block)
        .expect("mix what was started");
    let loud = output.iter().flatten().any(|v| v.abs() > AUDIBLE);
    ((started, loud), endless.into_values().collect())
}

fn each<const N: usize>(names: [&[&str]; N]) -> Vec<Heard> {
    let heard = names.map(|names| {
        let names = names.iter().map(|name| (*name).to_owned());
        (names.collect(), true)
    });
    heard.into()
}

#[test]
fn each_of_the_three_shadowrazes_is_heard_by_its_caster_and_by_the_enemy() {
    let razes = [
        ("nevermore_shadowraze1", Aim::Nobody),
        ("nevermore_shadowraze2", Aim::Nobody),
        ("nevermore_shadowraze3", Aim::Nobody),
    ];
    for listens in [0, 1] {
        expect(
            uses(HeroId::SHADOW_FIEND, &razes, listens),
            Expected::contract(
                "the near, the medium and the far raze each start the stock raze once",
                each([&["Hero_Nevermore.Shadowraze"]; 3]),
            ),
        );
    }
}

#[test]
fn ink_swell_is_heard_as_ink_swell_and_not_as_astral_imprisonment() {
    let swell = [("grimstroke_spirit_walk", Aim::Own)];
    expect(
        uses(HeroId::GRIMSTROKE, &swell, 0),
        Expected::contract(
            "Grimstroke's own spell starts his own sound",
            each([&["Hero_Grimstroke.InkSwell.Cast"]]),
        ),
    );
}

#[test]
fn skypiercer_is_heard_on_whom_it_disarms() {
    let pierce = [("item_skypiercer", Aim::Foe)];
    expect(
        uses(HeroId::SVEN, &pierce, 0),
        Expected::contract(
            "Skypiercer starts the sound that stock gives it",
            each([&["DOTA_Item.HeavensHalberd.Activate"]]),
        ),
    );
}

/// Spells with a key of their own for each slot, stance or part, where stock has one sound for all
/// or one for each.
#[test]
fn the_parts_of_a_spell_with_several_slots_are_each_heard() {
    let invoked = [
        ("invoker_cold_snap", Aim::Foe),
        ("invoker_tornado", Aim::Ground),
        ("invoker_alacrity", Aim::Own),
    ];
    let bound = invoked.map(|(key, _)| stock().bindings.events(Trigger::AbilityCast, key).count());
    expect(
        bound.iter().all(|count| *count > 0),
        Expected::contract("each invoked spell has a stock sound", true),
    );
    let puck = [
        ("puck_illusory_orb", Aim::Ground),
        ("puck_waning_rift", Aim::Ground),
        ("puck_dream_coil", Aim::Ground),
    ];
    for (hero, turns) in [
        (HeroId::PUCK, &puck[..]),
        (
            HeroId::MORPHLING,
            &[
                ("morphling_waveform", Aim::Ground),
                ("morphling_adaptive_strike_agi", Aim::Foe),
            ],
        ),
        (
            HeroId::DAWNBREAKER,
            &[
                ("dawnbreaker_fire_wreath", Aim::Ground),
                ("dawnbreaker_celestial_hammer", Aim::Ground),
            ],
        ),
    ] {
        let heard = uses(hero, turns, 0);
        for ((key, _), (started, loud)) in turns.iter().zip(heard) {
            let mut bound = stock().bindings.events(Trigger::AbilityCast, key);
            expect(
                (
                    *key,
                    bound.all(|event| started.iter().any(|s| s == event)),
                    loud,
                ),
                Expected::contract(
                    "the cast starts all that stock starts by it",
                    (*key, true, true),
                ),
            );
        }
    }
}

#[test]
fn a_spell_that_is_over_is_no_longer_heard() {
    let (ground, nobody, foe) = (Aim::Ground, Aim::Nobody, Aim::Foe);
    for (hero, spell, aim, goes_on) in [
        (
            HeroId::PUCK,
            "puck_illusory_orb",
            ground,
            "Hero_Puck.Illusory_Orb",
        ),
        (
            HeroId::STORM_SPIRIT,
            "storm_spirit_ball_lightning",
            ground,
            "Hero_StormSpirit.BallLightning.Loop",
        ),
        (
            HeroId::PUGNA,
            "pugna_life_drain",
            foe,
            "Hero_Pugna.LifeDrain.Loop",
        ),
        (
            HeroId::PANGOLIER,
            "pangolier_gyroshell",
            nobody,
            "Hero_Pangolier.Gyroshell.Loop",
        ),
        (
            HeroId::LICH,
            "lich_chain_frost",
            foe,
            "Hero_Lich.ChainFrostLoop",
        ),
    ] {
        let mut turns = perform(hero, &[(spell, aim)], 0, TO_THE_END);
        let ((started, _), endless) = turns.pop().expect("one use");
        let times = started.iter().filter(|name| *name == goes_on).count();
        expect(
            (spell, times, endless),
            Expected::contract(
                "its loop starts once and ends with what it belongs to",
                (spell, 1, Vec::new()),
            ),
        );
    }
}

/// Tell the engine of one use of each spell and item there is, as a server would, and hear what
/// it starts.
#[test]
fn every_spell_and_item_of_the_roster_starts_all_its_stock_sounds_aloud() {
    let server = Server::demo();
    let [mut hero, _foe] = server.playing([HeroId::SHADOW_FIEND, HeroId::PUDGE]);
    let mut view = hero.frame().snapshot().clone();
    view.tick = dotaoss_proto::Tick::new(1);
    let rate = hero.app().rate().expect("a rate");
    let own = view.player(SlotId(0)).and_then(|player| player.unit);
    let own = own.expect("the hero of the seat");
    let at = view.unit(own).expect("the hero in view").pos;
    let place = [at.x, at.y].map(|v| (v.raw >> 16) * 1000);
    let abilities = dotaoss_core::ABILITIES.iter().filter(|def| !def.retired);
    let cast_of = |key| {
        let mut roles = Trigger::ACTIVATION.into_iter();
        roles.find(|role| stock().bindings.events(*role, key).next().is_some())
    };
    let abilities = abilities.map(|def| {
        let cast = EventKind::AbilityCast {
            caster: own,
            ability: def.id,
            target: Some(Box::new(own)),
            point: Some(at),
            level: Some(1),
            facing: None,
            audience: None,
        };
        (
            def.key,
            cast_of(def.key).unwrap_or(Trigger::AbilityCast),
            cast,
        )
    });
    let items = dotaoss_core::ITEMS.iter().filter(|def| !def.retired);
    let use_of = |key| {
        let mut roles = Trigger::USE.into_iter();
        roles.find(|role| stock().bindings.events(*role, key).next().is_some())
    };
    let items = items.map(|def| {
        let used = EventKind::ItemUsed {
            caster: Some(own),
            item: def.id,
            at: Some(at),
            target: Some(own),
        };
        (def.key, use_of(def.key).unwrap_or(Trigger::ItemUsed), used)
    });
    let (mut told, mut wrong) = ([0; 2], Vec::new());
    for (key, role, fact) in abilities.chain(items) {
        let bound: BTreeSet<&str> = stock().bindings.events(role, key).collect();
        if bound.is_empty() {
            continue;
        }
        told[usize::from(matches!(fact, EventKind::ItemUsed { .. }))] += 1;
        let (bank, media) = stock().bank(&[key]);
        let who = Perspective::Player { seat: 0, team: 0 };
        let seed = Seed {
            match_id: 1,
            perspective: 0,
        };
        let catalog = bank.catalog.clone();
        let mut track = Soundtrack::new(catalog, Epoch::default(), who, seed, rate, 0);
        track.bind(&bank.bindings).expect("bind the bank");
        let listener = Listener::new(Point([place[0], place[1], 0]), [1, 0, 0]).expect("listener");
        let now = Clock::new(Manual::default()).now().expect("a clock");
        let mut world = start_live_seat(rate, Team::Radiant, 1, now);
        ingest_tick(&mut world, now, view.clone(), vec![fact], |context| {
            let ground = TerrainGrid::default();
            track
                .project_tick(&context, listener, &ground)
                .expect("project the tick");
            track
                .commits(&context, Audience::Player(0), 0, |_| Some(Fixed::ZERO))
                .expect("commit the fact");
        })
        .expect("one tick");
        let end = Sample(48_000);
        track.commit_until(end, &media).expect("commit the samples");
        let ((started, loud), _) = take(&bank, &media, &track, end);
        let silent = |event: &str| {
            bank.catalog
                .event(event)
                .is_none_or(|id| bank.catalog.silent(id))
        };
        let missing: Vec<&str> = bound
            .iter()
            .copied()
            .filter(|event| !silent(event) && !started.iter().any(|name| name == event))
            .collect();
        if !missing.is_empty() || !(loud || bound.iter().all(|event| silent(event))) {
            wrong.push((key, missing, started, loud));
        }
    }
    println!("{} abilities and {} items were told", told[0], told[1]);
    expect(
        wrong,
        Expected::contract(
            "each starts its stock sounds, loud enough to hear",
            Vec::new(),
        ),
    );
}
