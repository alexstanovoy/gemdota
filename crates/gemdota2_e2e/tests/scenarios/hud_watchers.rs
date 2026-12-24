//! What the HUD shows who watches a recording and goes back and forth in it.
use super::{
    hud_demo::{item, wait},
    hud_heroes::{demo_pack_dir, expect_that},
    hud_states::{expect_face, expect_icon, face},
    screen::{Screen, at},
};
use dotaoss_proto::{Cheat, HeroId, ItemSlot, Order, RuneKind, SlotId, Target, Team};
use gemdota2_engine::api::{Action, Control, Input, Perspective, Phase, Tick};
use gemdota2_feed::Match;
use gemdota2_present::Modifiers;
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{Client, Expected, Install, Server, expect};

const ON: [u8; 3] = [221, 175, 39];
const OFF: [u8; 3] = [149, 105, 44];
/// Longer than the time between two keyframes of a recording.
const LONG: usize = 1080;

/// The first of two players of a demo, both of them Axe.
struct Play {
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
        self.act(Action::Use(ItemSlot(0), Target::None));
    }

    fn pass(&mut self, ticks: usize) {
        for _ in 0..ticks {
            Client::step(&mut self.own, &mut self.other);
        }
    }

    fn tick(&mut self) -> u32 {
        self.own.frame().header().tick
    }
}

/// The recording of what is played, and what `play` tells of it.
fn record<T>(name: &str, play: impl FnOnce(&mut Play) -> T) -> (Vec<u8>, T) {
    let scratch = Scratch::new(name);
    let path = scratch.join("match.drp");
    let told = {
        let server = Server::demo_recording(path.clone());
        let [own, other] = server.playing([HeroId::AXE, HeroId::AXE]);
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

/// Axe buys a Radiance, switches it off, and on again after more than one keyframe. Nobody is near
/// him all the while. The recording, and the first ticks after both switches.
fn match_with_a_radiance(name: &str) -> (Vec<u8>, [u32; 2]) {
    record(name, |play| {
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

/// A recording that stands still, with the first hero on the HUD.
fn watch(bytes: Vec<u8>) -> Screen {
    let mut screen = Screen::with_menu(demo_pack_dir(), [1920, 1080]);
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
    tell(&mut screen, Input::Focus(Some(SlotId(0))), 10);
    screen
}

fn tell(screen: &mut Screen, input: Input, frames: usize) {
    let taken = screen.presenter.input(at(screen.now), input);
    taken.expect("something a watcher may do");
    wait(screen, frames);
}

fn seek(screen: &mut Screen, tick: u32) {
    tell(screen, Input::Transport(Control::Seek(Tick::new(tick))), 40);
}

#[test]
fn a_seek_never_turns_the_icon_of_a_radiance_round() {
    let _gpu = super::gpu_permit();
    let (bytes, [off, on]) = match_with_a_radiance("watched_radiance");
    let mut screen = watch(bytes);
    let steps = [
        (off - 10, ON, "it is on before it is switched off"),
        (off + 10, OFF, "and off right after that"),
        (on - 10, OFF, "it is still off after another keyframe"),
        (off + 10, OFF, "and when one goes back"),
        (on + 10, ON, "it is on after it was switched on"),
        (on + 900, ON, "and still on after one more keyframe"),
    ];
    for (tick, wanted, what) in steps {
        for perspective in [Perspective::Spectator, Perspective::Team(Team::Radiant)] {
            tell(&mut screen, Input::Perspective(perspective), 0);
            seek(&mut screen, tick);
            expect_face(face(&screen, 0), wanted, what);
        }
    }
    // The other way of reading a recording again: the same tick with another perspective.
    tell(&mut screen, Input::Perspective(Perspective::Spectator), 40);
    expect_face(
        face(&screen, 0),
        ON,
        "it is on in the other perspective as well",
    );

    seek(&mut screen, on - 10);
    screen.save("watched_radiance_off");
    tell(&mut screen, Input::Transport(Control::Resume), 90);
    screen.save("watched_radiance_on");
    expect_face(face(&screen, 0), ON, "played over the switch, it is on");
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
    let wanted = [Some(SlotId(1)), Some(SlotId(0))];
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
            let target = Target::Unit(rune);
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
