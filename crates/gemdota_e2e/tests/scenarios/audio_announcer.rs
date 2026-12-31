//! What the announcer calls out for an order that a player gives on a real server, to both sides
//! and to whoever only looks on.
use super::sounds::{
    duel::{DIRE, RADIANT},
    ear::Ear,
};
use dotaoss_proto::{Cheat, HeroId, WorldView};
use gemdota_engine::api::{Action, Duration, Input, Perspective, Phase};
use gemdota_scratch::Scratch;
use gemdota_testkit::{Client as Seat, Expected, ScriptedNetwork, Server, expect};
use std::sync::OnceLock;

const RADIANT_FORTIFIES: &str = "announcer_announcer_fort_rad";
const DIRE_FORTIFIES: &str = "announcer_announcer_fort_dire";
/// Two seconds, in ticks.
const CALM: u32 = 60;

/// A match in which each side uses its Glyph, as it was recorded and as the Radiant were told it.
struct Fortified {
    recording: Vec<u8>,
    seat: ScriptedNetwork,
    /// The ticks on which a Glyph began to cover the buildings of the Radiant, and of the Dire.
    used: [Vec<u32>; 2],
    ticks: u32,
}

/// How long both Glyphs go on for.
fn cover(view: &WorldView) -> [u32; 2] {
    let left = |index: usize| view.glyphs.get(index).map_or(0, |g| g.active_for.count());
    [left(0), left(1)]
}

/// The Radiant fortify, and then again while the first Glyph still covers their buildings. The Dire
/// do so once all that is over.
fn fortified() -> &'static Fortified {
    static FORTIFIED: OnceLock<Fortified> = OnceLock::new();
    FORTIFIED.get_or_init(|| {
        let scratch = Scratch::new("audio_announcer");
        let path = scratch.join("match.drp");
        let server = Server::match_cheats_recording(path.clone());
        let heroes = [HeroId::SHADOW_FIEND, HeroId::LINA];
        let mut play = Play {
            seats: server.playing_with(heroes, Seat::record_network),
            used: [Vec::new(), Vec::new()],
            cover: [0; 2],
        };
        play.give(0, Action::Setup(Cheat::StartGame));
        // The announcer opens the match first, and a live client fetches its voice by then.
        play.steps(10 * CALM);
        play.fortify(0);
        play.fortify(0);
        play.steps(3 * CALM);
        play.fortify(1);
        play.steps(3 * CALM);
        let ticks = play.seats[0].frame().header().tick;
        let seat = play.seats[0].take_network();
        let used = play.used;
        drop(server);
        Fortified {
            recording: std::fs::read(&path).expect("the recording"),
            seat,
            used,
            ticks,
        }
    })
}

struct Play {
    seats: [Seat; 2],
    used: [Vec<u32>; 2],
    cover: [u32; 2],
}

impl Play {
    fn give(&mut self, seat: usize, action: Action) {
        let stamp = self.seats[seat].frame().presented();
        self.seats[seat].act(Input::Play(stamp, action));
    }

    fn steps(&mut self, count: u32) {
        for _ in 0..count {
            Seat::step_many(&mut self.seats);
            let frame = self.seats[0].frame();
            let (tick, now) = (frame.header().tick, cover(frame.snapshot()));
            for (side, used) in self.used.iter_mut().enumerate() {
                if now[side] > self.cover[side] {
                    used.push(tick);
                }
            }
            self.cover = now;
        }
    }

    /// Have a side use its Glyph, with no charge or cooldown to wait for, and hear that called out.
    fn fortify(&mut self, seat: usize) {
        self.give(seat, Action::Setup(Cheat::Refresh));
        self.steps(4);
        self.give(seat, Action::Glyph);
        self.steps(5 * CALM / 2);
    }
}

/// What is said of a Glyph, and how many ticks after its use.
fn calls(ear: &Ear) -> Vec<(&str, u32)> {
    let uses = fortified().used.iter().flatten();
    let heard = ear.heard.iter();
    let calls = heard.filter(|(_, sound)| sound.event.contains("_fort_"));
    calls
        .map(|(tick, sound)| {
            let before = uses.clone().filter(|used| *used <= tick);
            let late = before.map(|used| tick - used).min();
            (sound.event.as_str(), late.expect("a Glyph before the call"))
        })
        .collect()
}

#[test]
fn every_use_of_a_glyph_is_called_out_at_once_to_both_sides_and_to_a_spectator() {
    let Fortified { used, ticks, .. } = fortified();
    println!("used on {used:?}");
    expect(
        (
            used[0].len(),
            used[1].len(),
            used[0][1] - used[0][0] < 7 * 30,
        ),
        Expected::self_check(
            "the Radiant fortify twice within the seven seconds of the first",
            (2, 1, true),
        ),
    );
    let mut listeners: Vec<Ear> = [RADIANT, DIRE, Perspective::Spectator]
        .map(|side| {
            let mut ear = Ear::at_menu();
            ear.open(fortified().recording.clone(), side);
            ear
        })
        .into();
    let mut live = Ear::at_menu();
    live.greet();
    let pause = Duration::from_nanos(100_000_000);
    live.deliver(&fortified().seat, 0..u32::MAX, pause);
    listeners.push(live);
    let said = listeners.iter_mut().map(|ear| {
        for _ in 0..2 * ticks {
            if ear.tick() + 1 >= *ticks || matches!(ear.client.phase(), Phase::Ended(_)) {
                break;
            }
            ear.frame();
        }
        let said = calls(ear).into_iter();
        println!("called out {:?}", said.clone().collect::<Vec<_>>());
        said.map(|(call, late)| (call.to_owned(), late <= 2))
            .collect::<Vec<_>>()
    });
    let each = [RADIANT_FORTIFIES, RADIANT_FORTIFIES, DIRE_FORTIFIES];
    let each = each.map(|call| (call.to_owned(), true)).to_vec();
    expect(
        said.collect::<Vec<_>>(),
        Expected::contract(
            "the call of each use, the second of the Radiant too, though their buildings were covered all the while",
            vec![each; 4],
        ),
    );
}
