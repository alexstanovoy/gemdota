//! What a draft has fetched, so that the match after it misses no sound from its first tick on.
use super::{
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    sounds::{
        duel::{chapter, duel, live},
        ear::{Ear, Heard},
    },
};
use gemdota_assets::{BucketRole, Cache, Pack};
use gemdota_engine::api::Duration;
use gemdota_testkit::{Expected, expect};
use std::{ops::Range, sync::Arc};

/// Load what the client asks for, but no sounds.
fn fetch_all_but_sounds(ear: &mut Ear, cache: &Cache, pack: &Pack) {
    let at = ear.now();
    let (screen, background) = ear.client.desired_shard_requests_prioritized();
    for request in screen.into_iter().chain(background) {
        if pack.buckets()[request.ordinal()].role != BucketRole::Audio {
            let loaded = cache.load(pack, request).expect("load a bundle");
            let taken = ear.client.on_pack_ready(at, loaded);
            taken.expect("publish a bundle");
        }
    }
    ear.client.hydrate_pack(at);
}

/// The sounds of both heroes that started at `ticks`.
fn of_heroes(heard: &Heard, ticks: &Range<u32>) -> Vec<(u32, String)> {
    let sounds = heard.iter().filter(|(tick, _)| ticks.contains(tick));
    let sounds = sounds.map(|(tick, sound)| (*tick, sound.event.clone()));
    sounds
        .filter(|(_, event)| event.starts_with("Hero_"))
        .collect()
}

#[test]
fn the_first_spells_and_words_of_a_match_are_heard_with_only_what_its_draft_has_fetched() {
    let cache = Cache::new(playable_showcase_pack_dir(native_harness()));
    let pack = Arc::new(cache.open_current().expect("the playable pack"));
    let ticks = chapter("spells").start..chapter("creeps").start;
    let mut ear = Ear::before(Arc::clone(&pack));
    ear.fetch(&cache, &pack);
    ear.greet();
    // The match is told from a little before the first spell on.
    let told = ticks.start - 30..ticks.end;
    ear.deliver(&duel().seat, told, Duration::from_nanos(1_000_000_000));
    let has_begun = |ear: &mut Ear| ear.tick() > 0;
    for _ in 0..1000 {
        if has_begun(&mut ear) {
            break;
        }
        ear.fetch(&cache, &pack);
        ear.frame();
    }
    let begun = Expected::self_check("the match begins", true);
    expect(has_begun(&mut ear), begun);
    while !ear.wire.is_empty() {
        fetch_all_but_sounds(&mut ear, &cache, &pack);
        ear.frame();
    }
    let with_all_at_hand = of_heroes(&live().heard, &ticks);
    let heard = |event: &str| with_all_at_hand.iter().any(|(_, name)| name == event);
    expect(
        [
            heard("Hero_Nevermore.Shadowraze"),
            heard("Hero_Lina.DragonSlave"),
        ],
        Expected::contract("both heroes cast a spell", [true; 2]),
    );
    expect(
        of_heroes(&ear.heard, &ticks),
        Expected::contract(
            "each sound at the very tick as for a client that has had all sounds all along",
            with_all_at_hand,
        ),
    );
    let speaks = |voice: &str| {
        let mut heard = ear.heard.iter();
        heard.any(|(tick, sound)| *tick > 0 && sound.event.starts_with(voice))
    };
    expect(
        [speaks("nevermore_nev_"), speaks("lina_lina_")],
        Expected::contract("both heroes speak in the match", [true; 2]),
    );
}
