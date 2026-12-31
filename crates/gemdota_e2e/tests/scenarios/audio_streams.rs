//! Long sounds. No frame unpacks more of them than it has time for, and one that finds every decoder
//! taken is heard once another ends.
use super::{
    pack_cache::open_cached_pack,
    sounds::ear::{Ear, times},
};
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, Target};
use gemdota_assets::{AssetState, Cache, Link, Pack, SourceSound};
use gemdota_audio::{
    Audience, Decision, Epoch, Key, MAX_STREAMS, Media, Perspective, Seed, SoundBank, Source,
};
use gemdota_client::hydrate;
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::{Action, Marker, Soundtrack, TickRate};
use gemdota_testkit::{Expected, expect, resolve_dota_dir};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const MIB: u64 = 1 << 20;

/// A pack with these heroes and hardly anything besides what is heard.
pub(super) fn pack_of(heroes: &[HeroId]) -> (Cache, Arc<Pack>) {
    let names = heroes.iter().map(|hero| {
        let hero = dotaoss_core::hero_def(*hero).expect("a hero of the game");
        hero.key.to_owned()
    });
    let heroes = HeroSelection::List(names.collect());
    let mut options = CookOptions::for_map(resolve_dota_dir(), MapChoice::Dota, heroes);
    options.include_world = false;
    options.include_hud = false;
    options.include_particles = false;
    options.include_all_units = false;
    options.skip_mips = 2;
    let (_, cache, pack) = open_cached_pack(&options);
    (cache, pack)
}

/// How many bytes a sound of the mounted pack is once it is unpacked whole.
fn whole_bytes(ear: &Ear, path: &str) -> u64 {
    let app = ear.client.session().app();
    let (pack, assets) = app.pack().zip(app.assets()).expect("a mounted pack");
    let stored = hydrate::audio_clip_bytes(pack, assets, path);
    let stored = stored.expect("a clip of the pack").expect("one at hand");
    let size = Media::new(0).footprint(stored).expect("a readable clip");
    size.unpacked as u64
}

#[test]
fn no_frame_unpacks_more_than_a_megabyte_however_long_the_sounds_of_a_hero_are() {
    let (cache, pack) = pack_of(&[HeroId::ENCHANTRESS]);
    let mut ear = Ear::before(Arc::clone(&pack));
    let at = ear.now();
    let launched = ear.client.launch_demo(at, HeroId::ENCHANTRESS);
    launched.expect("launch the demo");
    ear.fetch(&cache, &pack);
    ear.cheat(Cheat::Levels { count: 29 });
    ear.cheat(Cheat::MaxAbilities);
    ear.cheat(Cheat::Wtf { on: true });
    ear.fetch(&cache, &pack);
    ear.forget();
    let hero = ear.hero();
    let slot = |key: &str| {
        let mut known = hero.abilities.iter();
        let slot = known.position(|held| held.id.key() == Some(key));
        AbilitySlot::new(slot.expect("a spell of the hero") as u8).expect("a slot")
    };
    ear.order(Action::Cast(
        slot("enchantress_natures_attendants"),
        Target::None,
    ));
    ear.seconds(3);
    let named = "Hero_Enchantress.NaturesAttendantsCast";
    let long = "sounds/weapons/hero/enchantress/natures_attendants.vsnd";
    let long = whole_bytes(&ear, long);
    println!("{long} bytes whole, {} at most in a frame", ear.unpacked);
    expect(
        (times(&ear.heard, named), long > 6 * MIB),
        Expected::contract("a sound of several megabytes is heard", (1, true)),
    );
    expect(
        ear.unpacked.min(MIB + 1) <= MIB,
        Expected::contract(
            "from the start of the match on, no frame unpacks more than one megabyte",
            true,
        ),
    );
}

/// A sound that takes a decoder of its own: its event, its clip and for how many ticks it lasts.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Long {
    ticks: u32,
    event: String,
    clip: String,
}

/// The bank of the mounted pack.
fn bank(ear: &Ear) -> SoundBank {
    let app = ear.client.session().app();
    let (pack, assets) = app.pack().zip(app.assets()).expect("a mounted pack");
    let link = app.boot_descriptor().and_then(|boot| boot.sound_bank);
    let key = pack.key(link.expect("a sound bank")).expect("its key");
    let AssetState::Ready(bank) = assets.get(key) else {
        panic!("the bank is not at hand");
    };
    SoundBank::decode(&bank.bytes).expect("a readable bank")
}

/// Every event of a bank that plays one long clip and nothing else, the shortest first. Music is
/// left out, for one track of it ends another.
fn long_sounds(bank: &SoundBank, cache: &Cache, pack: &Pack, ear: &mut Ear) -> Vec<Long> {
    let mut by_clip = BTreeMap::new();
    for name in bank.bindings.roots().filter(|name| !name.contains("music")) {
        let event = bank.catalog.event(name).expect("an event of the bank");
        let mut clips = BTreeSet::new();
        bank.catalog.reachable_clips(event, &mut clips);
        if let (Some(clip), 1) = (clips.first(), clips.len()) {
            by_clip.insert(bank.catalog.path(*clip).to_owned(), name.to_owned());
        }
    }
    let media = Media::mobile();
    let at = ear.now();
    let epoch = ear.client.session().app().assets().expect("assets").epoch();
    let mut long = BTreeSet::new();
    for (clip, event) in by_clip {
        let link = Link::<SourceSound>::sound(&clip).expect("the link of a clip");
        let Some(request) = pack.key(link).and_then(|key| pack.request(key, epoch)) else {
            continue;
        };
        let assets = ear.client.session().app().assets().expect("assets");
        if !assets.is_request_ready(request) {
            let loaded = cache.load(pack, request).expect("load a bundle");
            let taken = ear.client.on_pack_ready(at, loaded);
            taken.expect("publish a bundle");
        }
        let assets = ear.client.session().app().assets().expect("assets");
        let stored = hydrate::audio_clip_bytes(pack, assets, &clip);
        let stored = stored.expect("a clip of the pack").expect("one at hand");
        let size = media.footprint(stored).expect("a readable clip");
        if size.is_streamed {
            let ticks = u64::from(size.outline.frames()) * 30 / u64::from(size.outline.rate());
            let ticks = ticks as u32;
            long.insert(Long { ticks, event, clip });
        }
    }
    long.into_iter().collect()
}

#[test]
fn a_long_sound_too_many_is_heard_once_a_decoder_is_free_and_not_silent_for_good() {
    /// How many find no decoder.
    const LATE: usize = 3;
    let heroes = [
        HeroId::ENCHANTRESS,
        HeroId::PUCK,
        HeroId::MEDUSA,
        HeroId::CRYSTAL_MAIDEN,
        HeroId::ENIGMA,
        HeroId::MONKEY_KING,
    ];
    let (cache, pack) = pack_of(&heroes);
    let mut ear = Ear::before(Arc::clone(&pack));
    ear.fetch(&cache, &pack);
    let bank = bank(&ear);
    let long = long_sounds(&bank, &cache, &pack, &mut ear);
    println!(
        "{} long sounds, of {} ticks and more",
        long.len(),
        long[long.len() - (MAX_STREAMS + LATE)].ticks
    );
    // The longest come last, so that something is left of them once a decoder is free.
    let sounds = &long[long.len() - (MAX_STREAMS + LATE)..];
    let seed = Seed {
        match_id: 1,
        perspective: 0,
    };
    let rate = TickRate::new(30).expect("a rate");
    let (catalog, who) = (Arc::clone(&bank.catalog), Perspective::Spectator);
    let mut track = Soundtrack::new(catalog, Epoch::default(), who, seed, rate, 0);
    for (occurrence, sound) in sounds.iter().enumerate() {
        let marker = Marker {
            event: bank.catalog.event(&sound.event).expect("the event"),
            key: Key {
                occurrence: occurrence as u64,
                ..Key::default()
            },
            audience: Audience::Public,
            source: Some(Source::Listener),
        };
        track.schedule(0, 0, marker).expect("have it sound");
    }
    let routing = Arc::clone(track.routing());
    // With the budgets that a client has.
    let media = Media::with_budgets(64 << 20, 40 << 20);
    ear.forget();
    ear.client.mount_audio(routing, media, track);
    let heard = |ear: &Ear| -> Vec<bool> {
        let each = sounds.iter();
        each.map(|sound| times(&ear.heard, &sound.event) == 1)
            .collect()
    };
    ear.frames(15);
    let at_first = heard(&ear);
    println!("{} bytes at most in a frame", ear.unpacked);
    ear.frames(sounds[sounds.len() - 1].ticks as usize);
    let failed = ear.client.take_unheard().into_iter();
    let failed = failed.filter(|sound| matches!(sound.why, Decision::DecodeFailed(_)));
    expect(
        (at_first, heard(&ear), failed.count()),
        Expected::contract(
            "as many as there are decoders at once, and the others as soon as one of those ends",
            (
                (0..sounds.len()).map(|n| n < MAX_STREAMS).collect(),
                vec![true; sounds.len()],
                0,
            ),
        ),
    );
}
