//! What the HUD shows who watches a recording and goes back and forth in it.
use super::{
    hud_demo::{item, wait},
    hud_heroes::{demo_pack_dir, expect_that},
    hud_states::{expect_face, expect_icon, face},
    screen::{Screen, at},
};
use dotaoss_proto::{Cheat, Fixed, HeroId, ItemSlot, Order, RuneKind, SlotId, Target, Team};
use dotaoss_replay::reader::scan_keyframes;
use gemdota_engine::api::{Action, Control, Input, Perspective, Phase, Tick};
use gemdota_feed::Match;
use gemdota_present::Modifiers;
use gemdota_scratch::Scratch;
use gemdota_testkit::{Client, Expected, Install, Server, expect};
use std::{io::Cursor, path::Path};

/// The icon of a Radiance in the shop.
const RADIANCE: [u8; 3] = [221, 175, 39];
/// Longer than the time between two keyframes of a recording.
const LONG: usize = 1080;

/// The first of two players of a demo.
pub(super) struct Play {
    own: Client,
    other: Client,
}

impl Play {
    fn act(&mut self, action: Action) {
        let seen = self.own.frame().presented();
        self.own.act(Input::Play(seen, action));
    }

    fn give(&mut self, key: &str) {
        self.act(Action::Setup(Cheat::Item { item: item(key) }));
        self.pass(30);
    }

    fn use_first(&mut self) {
        self.act(Action::Use(ItemSlot::of::<0>(), Target::None));
    }

    pub(super) fn pass(&mut self, ticks: usize) {
        for _ in 0..ticks {
            Client::step(&mut self.own, &mut self.other);
        }
    }

    fn tick(&mut self) -> u32 {
        self.own.frame().header().tick
    }

    /// The other hero walks until the own one does not reach it any more.
    fn part(&mut self) {
        let away = |x: Fixed| x + Fixed::from_int(1500);
        let place = |client: &mut Client, seat| {
            let frame = client.frame();
            let hero = frame
                .hero(SlotId::new(seat).expect("valid slot"))
                .expect("a hero");
            hero.position()
        };
        let own = place(&mut self.own, 0);
        let seen = self.other.frame().presented();
        let mut target = own;
        target.x = away(away(own.x));
        self.other.act(Input::Play(seen, Action::Move(target)));
        for _ in 0..600 {
            self.pass(1);
            if place(&mut self.other, 1).x > away(own.x) {
                return;
            }
        }
        panic!("the other hero did not get away");
    }
}

/// The recording of what two players of Axe play, and what `play` tells of it.
fn record<T>(name: &str, play: impl FnOnce(&mut Play) -> T) -> (Vec<u8>, T) {
    record_of(name, [HeroId::AXE, HeroId::AXE], play)
}

/// The same with a hero for each of the two.
pub(super) fn record_of<T>(
    name: &str,
    heroes: [HeroId; 2],
    play: impl FnOnce(&mut Play) -> T,
) -> (Vec<u8>, T) {
    let scratch = Scratch::new(name);
    let path = scratch.join("match.drp");
    let told = {
        let server = Server::demo_recording(path.clone());
        let [own, other] = server.playing(heroes);
        let mut played = Play { own, other };
        let told = play(&mut played);
        let Play { mut own, mut other } = played;
        own.act(Input::Leave);
        other.act(Input::EndTurn);
        own.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        told
    };
    (std::fs::read(&path).expect("a recording"), told)
}

/// Axe buys a Radiance, switches it off, and on again after more than one keyframe. The other Axe is
/// out of its reach by then. The recording, and the first ticks after both switches.
fn match_with_a_radiance(name: &str) -> (Vec<u8>, [u32; 2]) {
    record(name, |play| {
        // Hero Demo starts with creeps halted; enable lane waves so the stretch between keyframes
        // exceeds the two-MiB initial read window for the tail-corruption seek test.
        play.act(Action::Setup(Cheat::CreepSpawning { on: true }));
        play.part();
        play.give("item_radiance");
        [(); 2].map(|()| {
            play.use_first();
            play.pass(3);
            let tick = play.tick();
            play.pass(LONG);
            tick
        })
    })
}

/// Makes the end of a stretch between two keyframes unreadable. Its tick is still told, for which the
/// reader unpacks its first two MiB. Its frame of Zstandard (RFC 8878) stays as long as it was.
fn spoil(stretch: &mut [u8]) {
    const MAGIC: usize = 4;
    const WINDOW: usize = 1;
    expect(
        stretch[MAGIC],
        Expected::self_check("the frame has nothing but blocks", 0),
    );
    let readable = stretch.len() / 20 * 19;
    let mut block = MAGIC + 1 + WINDOW;
    while block < stretch.len() {
        let head = [stretch[block], stretch[block + 1], stretch[block + 2], 0];
        let head = u32::from_le_bytes(head);
        let is_repeated = head >> 1 & 3 == 1;
        let length = if is_repeated { 1 } else { head as usize >> 3 };
        let body = block + 3..block + 3 + length;
        block = body.end;
        if body.start > readable {
            stretch[body].fill(0xff);
        }
    }
}

/// A recording that stands still, with the first hero on the HUD.
pub(super) fn watch(bytes: Vec<u8>) -> Screen {
    watch_on(demo_pack_dir(), bytes)
}

/// The same with the pack that has what is in the recording.
pub(super) fn watch_on(pack_dir: &Path, bytes: Vec<u8>) -> Screen {
    let mut screen = Screen::with_menu(pack_dir, [1920, 1080]);
    let now = at(screen.now);
    let session = Match::recording(bytes, now, Perspective::Spectator).expect("a recording");
    screen.presenter.install_recording_session(now, session);
    screen.mount_again();
    for _ in 0..600 {
        screen.settle();
        if screen.presenter.is_presenting_match_hud() {
            break;
        }
    }
    tell(&mut screen, Input::Transport(Control::Pause), 0);
    tell(&mut screen, Input::Focus(Some(SlotId::of::<0>())), 10);
    screen
}

pub(super) fn tell(screen: &mut Screen, input: Input, frames: usize) {
    let taken = screen.presenter.input(at(screen.now), input);
    taken.expect("something a watcher may do");
    wait(screen, frames);
}

fn seek(screen: &mut Screen, tick: u32) {
    tell(screen, Input::Transport(Control::Seek(Tick::new(tick))), 40);
}

/// No view tells whether a Radiance is on, and so it has the icon of the shop all the while.
#[test]
fn a_radiance_has_the_icon_of_the_shop_for_every_watcher_on_or_off() {
    let _gpu = super::gpu_permit();
    let (bytes, [off, on]) = match_with_a_radiance("watched_radiance");
    let mut screen = watch(bytes);
    let steps = [
        (off - 10, "before it is switched off"),
        (off + 10, "right after that"),
        (on - 10, "after another keyframe"),
        (off + 10, "when one goes back"),
        (on + 10, "after it was switched on"),
        (on + 900, "after one more keyframe"),
    ];
    for (tick, what) in steps {
        for perspective in [Perspective::Spectator, Perspective::Team(Team::Radiant)] {
            tell(&mut screen, Input::Perspective(perspective), 0);
            seek(&mut screen, tick);
            expect_face(face(&screen, 0), RADIANCE, what);
        }
    }
    seek(&mut screen, off - 10);
    tell(&mut screen, Input::Transport(Control::Resume), 90);
    screen.save("watched_radiance");
    expect_face(face(&screen, 0), RADIANCE, "when a switch is played over");
}

/// Whoever drags the slider waits for each seek. The time that one takes is that of the ticks it reads,
/// and those are the ones since the nearest keyframe, whatever the heroes have: what is before it
/// cannot be read here.
#[test]
fn a_seek_reads_nothing_from_before_the_nearest_keyframe() {
    let (mut bytes, _) = match_with_a_radiance("seek_with_a_radiance");
    let keyframes = scan_keyframes(&mut Cursor::new(&bytes)).expect("the keyframes");
    let [(_, start), (last, end)] = keyframes[..] else {
        panic!("a match of two keyframes: {keyframes:?}");
    };
    spoil(&mut bytes[start as usize..end as usize]);
    for perspective in [Perspective::Spectator, Perspective::Team(Team::Radiant)] {
        let seek = |tick: u32| {
            let mut session = Match::recording(bytes.clone(), at(0), perspective)
                .expect("the first tick can be read");
            let seek = Input::Transport(Control::Seek(Tick::new(tick)));
            session.input(at(1), seek).ok()?;
            Some(session.snapshot(at(1)).frame?.header().tick)
        };
        expect(
            seek(last - 10),
            Expected::self_check("the stretch before is spoiled", None),
        );
        expect(
            seek(last + 100),
            Expected::contract("the seek does not need it", Some(last + 100)),
        );
    }
}

#[test]
fn a_watcher_changes_the_player_with_the_keys_while_the_talents_are_open() {
    let _gpu = super::gpu_permit();
    let (bytes, ()) = record("watched_talents", |play| play.pass(60));
    let mut screen = watch(bytes);
    let watched = |screen: &mut Screen, code: &str| {
        for down in [true, false] {
            screen.key(code, Modifiers::default(), down);
            screen.settle();
        }
        let status = screen.presenter.transport_status(at(screen.now));
        status.expect("a recording").focus_seat
    };
    let keys = ["Digit2", "Digit1"];
    let closed = keys.map(|code| watched(&mut screen, code));
    screen.click(&["StatBranch"], 30);
    let hud = screen.presenter.client().match_hud().expect("a HUD");
    expect_that(
        hud.talents_open(),
        hud.talents_open(),
        "the talents are open",
    );
    let open = keys.map(|code| watched(&mut screen, code));
    let wanted = [Some(SlotId::of::<1>()), Some(SlotId::of::<0>())];
    expect(
        [closed, open],
        Expected::contract("the keys choose the player to watch", [wanted, wanted]),
    );
}

#[test]
fn a_bottle_shows_the_rune_that_it_holds() {
    const RUNES: [(RuneKind, &str); 9] = [
        (RuneKind::Water, "bottle_water"),
        (RuneKind::Bounty, "bottle_bounty"),
        (RuneKind::Haste, "bottle_haste"),
        (RuneKind::AmplifyDamage, "bottle_doubledamage"),
        (RuneKind::Arcane, "bottle_arcane"),
        (RuneKind::Regeneration, "bottle_regeneration"),
        (RuneKind::Illusion, "bottle_illusion"),
        (RuneKind::Invisibility, "bottle_invisibility"),
        (RuneKind::Shield, "bottle_shield"),
    ];
    let _gpu = super::gpu_permit();
    let (bytes, ticks) = record("watched_bottle", |play| {
        play.give("item_bottle");
        RUNES.map(|(kind, _)| {
            play.act(Action::Setup(Cheat::DemoRune { kind }));
            play.pass(3);
            let rune = play
                .own
                .frame()
                .snapshot()
                .runes
                .first()
                .expect("a rune")
                .id;
            let target = dotaoss_proto::TakeTarget::unit(rune);
            play.own.order(Order::Take { target });
            play.pass(40);
            let tick = play.tick();
            play.use_first();
            play.pass(20);
            tick
        })
    });
    let install = Install::open();
    let names = RUNES.map(|(_, name)| name);
    let mut screen = watch(bytes);
    for (tick, wanted) in ticks.into_iter().zip(names) {
        seek(&mut screen, tick);
        expect_icon(&screen, &install, "inventory_slot_0", wanted, &names);
    }
}
