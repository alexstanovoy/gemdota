//! What a client goes on to hear of a spell that is under way once it has fallen behind, looked at
//! the other side or been connected anew. Nobody tells of a cast again, so it is what the client
//! itself kept, and what one viewer was told is never given to another.
//!
//! No view shows a meteor yet, neither to the enemy of its caster nor to whoever comes to it late.
//! That is a known gap in what the server tells, and not how it should be: in the game whoever is near
//! hears it roll. Until it is closed, a meteor that is heard to roll here tells whose memory it is from.
use super::{
    audio_casts::{Aim, Duel, STOP, stock},
    audio_stages::{CASTER, METEOR_LOOP, Orders, keys, meteor, spell_of},
    sounds::{
        duel::{DIRE, RADIANT, message},
        ear::{Ear, times},
    },
};
use dotaoss_proto::{EventKind, HeroId, RejectReason, ServerMsg, SlotId, Tick};
use gemdota2_audio::{Epoch, Perspective, Seed};
use gemdota2_client::HostCommand;
use gemdota2_engine::api::{
    Control, Duration, Input, Perspective as Side, Phase, Soundtrack, TickRate,
};
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{Client, Expected, ScriptedNetwork, Server, expect};
use std::{ops::Range, sync::OnceLock};

/// By this many ticks after its cast a meteor has landed and rolls, for more than two seconds yet.
const ROLLING: u32 = 70;
/// For how many frames the client listens when a meteor may be heard on, less than half its roll.
const A_WHILE: usize = 20;
/// How many ticks are taped from the first order on.
const TAPED_TICKS: u64 = 330;

/// A match in which a hero casts one spell, as it was recorded and as its player was told it.
struct Taped {
    recording: Vec<u8>,
    seat: ScriptedNetwork,
    /// The tick of the cast.
    cast: u32,
}

fn tape(hero: HeroId, orders: Orders<'_>) -> Taped {
    let scratch = Scratch::new("audio_taped");
    let path = scratch.join("match.drp");
    let server = Server::solo_cheats_recording(path.clone());
    let clients = server.playing_with([hero, HeroId::PUDGE], Client::record_network);
    let mut duel = Duel::between(clients, server, &keys(orders));
    duel.refresh();
    let spell = spell_of(orders);
    let (mut cast, mut seat) = (None, None);
    duel.follow(CASTER, TAPED_TICKS, orders, |tick, _, client| {
        let is_cast = |event: &EventKind| matches!(event, EventKind::AbilityCast { ability, .. } if *ability == spell);
        if cast.is_none() && client.events().iter().any(is_cast) {
            cast = Some(client.frame().header().tick);
        }
        if tick == TAPED_TICKS {
            seat = Some(client.take_network());
        }
    });
    duel.finish();
    Taped {
        recording: std::fs::read(&path).expect("the recording"),
        seat: seat.expect("the packets of the seat"),
        cast: cast.expect("the spell was cast"),
    }
}

fn taped() -> &'static Taped {
    static TAPED: OnceLock<Taped> = OnceLock::new();
    TAPED.get_or_init(|| tape(HeroId::INVOKER, &meteor()))
}

/// Have a client play the sounds of what `orders` use.
fn mount(ear: &mut Ear, orders: Orders<'_>) {
    let (bank, media) = stock().bank(&keys(orders));
    let mut track = Soundtrack::new(
        bank.catalog.clone(),
        Epoch::default(),
        Perspective::Spectator,
        Seed {
            match_id: 0,
            perspective: 0,
        },
        TickRate::new(30).expect("a rate"),
        0,
    );
    track.bind(&bank.bindings).expect("bind the bank");
    let routing = track.routing().clone();
    ear.client.mount_audio(routing, media, track);
}

/// Take a recording to a tick, and tell how often a meteor was heard to set out within so many
/// frames.
fn leap(ear: &mut Ear, tick: u32, frames: usize) -> usize {
    let at = ear.now();
    let seek = Input::Transport(Control::Seek(Tick::new(tick)));
    ear.client.input(at, seek).expect("go to that moment");
    ear.watch(Some(SlotId::of::<0>()));
    listen(ear, frames)
}

fn listen(ear: &mut Ear, frames: usize) -> usize {
    ear.forget();
    ear.frames(frames);
    times(&ear.heard, METEOR_LOOP)
}

fn look_from(ear: &mut Ear, side: Side) -> usize {
    turn_to(ear, side);
    listen(ear, A_WHILE)
}

fn turn_to(ear: &mut Ear, side: Side) {
    let at = ear.now();
    let switched = ear.client.input(at, Input::Perspective(side));
    switched.expect("look at it from that side");
}

/// The client with the recording of a meteor, seen by a side that is told where it rolls until it
/// does.
fn watched_by(side: Side) -> Ear {
    let mut ear = Ear::at_menu();
    ear.open(taped().recording.clone(), side);
    mount(&mut ear, &meteor());
    let ticks = 30 + ROLLING;
    expect(
        leap(&mut ear, taped().cast - 30, ticks as usize),
        Expected::contract("this side hears it roll", 1),
    );
    ear
}

/// Taken back to a moment within the roll, and then to one before the cast.
#[test]
fn a_recording_taken_back_into_the_roll_of_a_meteor_lets_it_be_heard_on() {
    let cast = taped().cast;
    let mut ear = Ear::at_menu();
    ear.open(taped().recording.clone(), RADIANT);
    mount(&mut ear, &meteor());
    expect(
        leap(&mut ear, cast - 30, 240),
        Expected::contract("it is heard to roll as it is cast", 1),
    );
    expect(
        leap(&mut ear, cast + ROLLING, A_WHILE),
        Expected::contract("and again after a leap into its roll", 1),
    );
    expect(
        leap(&mut ear, cast - 30, A_WHILE),
        Expected::contract("but not before it is cast", 0),
    );
    expect(
        leap(&mut ear, cast - 30, 100),
        Expected::contract("and only once as it is cast again", 1),
    );
}

#[test]
fn a_meteor_is_heard_on_by_the_side_of_its_caster_after_a_look_at_the_other() {
    let mut ear = watched_by(RADIANT);
    look_from(&mut ear, DIRE);
    expect(
        look_from(&mut ear, RADIANT),
        Expected::contract("it rolls on for whoever was told of it", 1),
    );
}

/// Whoever looks on as another was not told of the cast, for the recording was not played to them. So
/// if they heard the meteor roll, it would be from the memory of the one who was. The Dire are not
/// even told where it rolls as they see it cast.
#[test]
fn what_one_viewer_was_told_of_a_meteor_is_never_given_to_another() {
    for (told, other) in [(RADIANT, Side::Spectator), (Side::Spectator, RADIANT)] {
        let mut ear = watched_by(told);
        for side in [DIRE, other, DIRE] {
            let heard = [
                look_from(&mut ear, side),
                leap(&mut ear, taped().cast + ROLLING, A_WHILE),
            ];
            println!("told {told:?}, seen by {side:?}: {heard:?}");
            expect(
                heard,
                Expected::contract("what one was told is kept from another", [0; 2]),
            );
        }
        let ticks = 30 + ROLLING;
        expect(
            leap(&mut ear, taped().cast - 30, ticks as usize),
            Expected::self_check(
                "known gap: the server does not tell an enemy where a meteor rolls",
                0,
            ),
        );
    }
}

/// Both the one who watched last and the one before are strangers to it.
#[test]
fn a_recording_that_is_opened_again_knows_of_no_cast_that_was_watched_before() {
    let mut ear = watched_by(RADIANT);
    look_from(&mut ear, Side::Spectator);
    leap(&mut ear, taped().cast - 30, 30 + ROLLING as usize);
    ear.open(taped().recording.clone(), RADIANT);
    let rolling = taped().cast + ROLLING;
    let heard = [RADIANT, Side::Spectator].map(|side| {
        turn_to(&mut ear, side);
        leap(&mut ear, rolling, A_WHILE)
    });
    expect(
        heard,
        Expected::contract("nobody was told of it since", [0; 2]),
    );
    expect(
        leap(&mut ear, taped().cast - 30, 30 + ROLLING as usize),
        Expected::contract("and is as it is cast", 1),
    );
}

/// It winds up for half a second. Nobody tells the side of the caster that he stopped while the
/// other one was watched, but it shows once his own is again.
#[test]
fn a_stomp_that_is_called_off_during_a_look_at_the_other_side_is_not_heard() {
    let stomp = (1, "centaur_hoof_stomp", Aim::Nobody);
    let stop = (6, STOP, Aim::Nobody);
    for (orders, times_heard) in [(vec![stomp], 1), (vec![stop, stomp], 0)] {
        let taped = tape(HeroId::CENTAUR, &orders);
        let mut ear = Ear::at_menu();
        ear.open(taped.recording, RADIANT);
        mount(&mut ear, &orders);
        leap(&mut ear, taped.cast - 10, 12);
        turn_to(&mut ear, DIRE);
        ear.frames(6);
        turn_to(&mut ear, RADIANT);
        ear.forget();
        ear.frames(30);
        expect(
            times(&ear.heard, "Hero_Centaur.HoofStomp"),
            Expected::contract("it is heard as it strikes, if it does", times_heard),
        );
    }
}

/// The client in the seat of the caster, on the packets of `ticks` that its player was sent.
fn in_the_seat(ticks: Range<u32>) -> Ear {
    let mut ear = Ear::at_menu();
    mount(&mut ear, &meteor());
    ear.greet();
    deliver(&mut ear, ticks);
    ear
}

fn deliver(ear: &mut Ear, ticks: Range<u32>) {
    ear.deliver(&taped().seat, ticks, Duration::from_nanos(0));
}

fn tick_of(packet: &[u8]) -> Option<u32> {
    match message(packet)? {
        ServerMsg::Tick(record) => Some(record.tick.index()),
        _ => None,
    }
}

/// A match goes on without a client that hears nothing of it for a while. One that is more than three
/// seconds behind then starts over where the match is.
#[test]
fn a_meteor_is_heard_on_in_a_match_whose_connection_stalled() {
    let cast = taped().cast;
    let mut ear = in_the_seat(0..cast + 150);
    let stalled = cast + 45..cast + 145;
    let is_next = |(_, packet): &&(u64, Vec<u8>)| tick_of(packet) == Some(stalled.end);
    let arrival = ear.wire.iter().find(is_next).expect("a tick after it").0;
    let mut frontier = 0;
    for (due, packet) in &mut ear.wire {
        let is_late = tick_of(packet).is_some_and(|tick| stalled.contains(&tick));
        frontier = frontier.max(if is_late { arrival } else { *due });
        *due = frontier;
    }
    ear.catch_up();
    let loops = ear.heard.iter();
    let loops = loops.filter(|(_, sound)| sound.event == METEOR_LOOP);
    let before_it: Vec<bool> = loops.map(|(tick, _)| *tick < stalled.start).collect();
    expect(
        before_it,
        Expected::contract(
            "as it is cast, and again once the client is back",
            vec![true, false],
        ),
    );
}

/// The button opens a session of its own, which asks for the seat of the one before. Another match has
/// no seat for its key. Nothing is heard of the match before, and nothing of it is known in the next,
/// though that has the same number and the same seat.
#[test]
fn the_reconnect_button_ends_a_meteor_and_the_session_after_it_knows_of_no_cast() {
    let cast = taped().cast;
    let mut ear = in_the_seat(0..cast + ROLLING);
    ear.catch_up();
    expect(
        times(&ear.heard, METEOR_LOOP),
        Expected::contract("it rolls as the connection is lost", 1),
    );
    let closed = Some("Connection closed by server".to_owned());
    ear.client.on_transport_closed(closed);
    ear.frames(2);
    ear.client.drain_host_commands();
    ear.click(&["ReconnectButton"]);
    let asked = ear.client.drain_host_commands();
    let connects = |command: &HostCommand| matches!(command, HostCommand::Connect { .. });
    expect(
        (asked.iter().any(connects), ear.client.phase()),
        Expected::contract("the button connects anew", (true, Phase::Connecting)),
    );
    expect(
        (listen(&mut ear, A_WHILE), ear.peak),
        Expected::contract("and all is silent", (0, 0.0)),
    );
    expect(
        answer_of_a_match_under_way(&mut ear),
        Expected::contract(
            "a match under way turns it away",
            ServerMsg::Refused {
                reason: RejectReason::NotAdmitted,
            },
        ),
    );
    deliver(&mut ear, cast + ROLLING..cast + ROLLING + 40);
    ear.catch_up();
    expect(
        (ear.client.phase(), times(&ear.heard, METEOR_LOOP)),
        Expected::self_check(
            "known gap: nobody tells a new session of a cast before it",
            (Phase::Playing, 0),
        ),
    );
    let at = ear.now();
    ear.client.reset_network(at);
    ear.greet();
    ear.forget();
    deliver(&mut ear, cast - 30..cast + ROLLING);
    ear.catch_up();
    expect(
        times(&ear.heard, METEOR_LOOP),
        Expected::contract("one that is told hears it as any other", 1),
    );
}

/// What a real server says to the greeting of the client while a match goes on.
fn answer_of_a_match_under_way(ear: &mut Ear) -> ServerMsg {
    let server = Server::solo_cheats_with_spectators();
    let players = server.playing([HeroId::INVOKER, HeroId::PUDGE]);
    let mut wire = server.connect_wire();
    let sent = ear.client.send_all(|message| wire.send(message));
    sent.expect("send the greeting");
    let mut said = (0..8).map(|_| wire.recv().expect("an answer").expect("one word at least"));
    let answer = said.find(|message| *message != ServerMsg::Ping);
    drop(players);
    answer.expect("more than whether anybody is there")
}
