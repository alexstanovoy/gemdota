//! What a draft has fetched, so that the match after it misses no sound from its first tick on.
use super::{
    audio_streams::pack_of,
    deterministic_capture::{native_harness, playable_showcase_pack_dir},
    sounds::{
        duel::{chapter, duel, live, message},
        ear::{Ear, Heard},
    },
};
use dotaoss_proto::{HeroId, PickPhase, ServerMsg};
use gemdota_assets::{BucketId, BucketRole, Cache, Pack};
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

/// What the Radiant seat of the duel was sent before anybody chose a hero, and what it was sent of
/// the first second of the match. The first ends with the lobby whose clock begins to run.
fn told() -> [Vec<Vec<u8>>; 2] {
    let packets = duel().seat.deliveries(|_| Duration::from_nanos(0));
    let told: Vec<Vec<u8>> = packets.map(|(_, packet)| packet.to_vec()).collect();
    let first = |wanted: &dyn Fn(ServerMsg) -> bool| {
        let mut told = told.iter();
        told.position(|packet| message(packet).is_some_and(wanted))
    };
    let runs = |pick: &PickPhase| matches!(pick, PickPhase::Selecting { .. });
    let lobby = first(&|told| matches!(told, ServerMsg::LobbyState { pick, .. } if runs(&pick)));
    let start = first(&|told| matches!(told, ServerMsg::MatchStart { .. }));
    let (lobby, start) = lobby.zip(start).expect("a draft and a match");
    [told[..=lobby].to_vec(), told[start..start + 30].to_vec()]
}

/// Who is chosen for the player's seat and for the other one, and whether each is locked in.
type Choice = [(HeroId, bool); 2];

struct Draft {
    ear: Ear,
    cache: Cache,
    pack: Arc<Pack>,
}

impl Draft {
    /// The player's client in a draft in which nobody has chosen yet.
    fn open() -> Self {
        let (cache, pack) = pack_of(&[HeroId::AXE, HeroId::SHADOW_FIEND, HeroId::LINA]);
        let mut ear = Ear::before(Arc::clone(&pack));
        ear.greet();
        let mut draft = Self { ear, cache, pack };
        let [lobby, _] = told();
        lobby.into_iter().for_each(|packet| draft.receive(packet));
        draft
    }

    fn receive(&mut self, packet: Vec<u8>) {
        let due = self.ear.now().nanos() + 1;
        self.ear.wire.push_back((due, packet));
        self.ear.frame();
    }

    /// The bundles of sound that the client asks for once this is chosen, the most urgent first.
    fn asks_for(&mut self, choice: Choice) -> Vec<BucketId> {
        let [lobby, _] = told();
        let lobby = lobby.last().and_then(|packet| message(packet));
        let mut lobby = lobby.expect("a lobby");
        if let ServerMsg::LobbyState { slots, .. } = &mut lobby {
            for (row, (hero, is_locked)) in slots.iter_mut().zip(choice) {
                (row.hero, row.ready) = (Some(hero), is_locked);
            }
        }
        self.ear.receive(&lobby);
        self.settle()
    }

    /// The same once the match has begun.
    fn asks_for_in_match(&mut self) -> Vec<BucketId> {
        let [_, opening] = told();
        for packet in opening {
            self.receive(packet);
            self.ear.fetch(&self.cache, &self.pack);
        }
        let begun = Expected::self_check("the match begins", true);
        expect(self.ear.tick() > 0, begun);
        self.settle()
    }

    /// Have all that sounds now be over.
    fn settle(&mut self) -> Vec<BucketId> {
        self.ear.fetch(&self.cache, &self.pack);
        self.ear.seconds(8);
        self.ear.asks()
    }
}

#[test]
fn a_hero_that_leaves_the_draft_or_the_seat_costs_neither_the_draft_nor_the_match_after_it() {
    use HeroId as H;
    let afresh = |choice| Draft::open().asks_for(choice);
    let mut draft = Draft::open();
    let nobody = draft.settle();
    let chosen = draft.asks_for([(H::SHADOW_FIEND, false), (H::AXE, false)]);
    let locked = [(H::AXE, true), (H::LINA, true)];
    let exchanged = [(H::SHADOW_FIEND, true), (H::AXE, true)];
    let settled = [(H::SHADOW_FIEND, true), (H::LINA, true)];
    let asked = [locked, exchanged, settled].map(|choice| draft.asks_for(choice));
    let of_axe: Vec<BucketId> = asked[1]
        .iter()
        .copied()
        .filter(|id| !asked[2].contains(id))
        .collect();
    expect(
        (of_axe.len() > 2, asked[0] != asked[1]),
        Expected::self_check("a hero that is locked in is asked for", (true, true)),
    );
    expect(
        chosen,
        Expected::contract("nobody is asked for who may yet be exchanged", nobody),
    );
    expect(
        asked,
        Expected::contract(
            "the same, and in the same order, as by a client that saw nothing before it",
            [locked, exchanged, settled].map(afresh),
        ),
    );
    let mut other = Draft::open();
    other.asks_for(settled);
    let match_begun = draft.asks_for_in_match();
    expect(
        match_begun.iter().filter(|id| of_axe.contains(id)).count(),
        Expected::contract("nothing of the hero that left", 0),
    );
    expect(
        match_begun,
        Expected::contract(
            "as in a match with no change before it",
            other.asks_for_in_match(),
        ),
    );
}
