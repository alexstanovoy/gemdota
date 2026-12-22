//! A display and a sound card that keep their own time, as real ones do. Frames come late and the
//! card asks for a period whenever its own clock says so, whatever the client is doing.
use super::{duel::duel, ear::Ear};
use dotaoss_proto::HeroId;
use gemdota2_audio::{DeviceReader, Outlet};
use gemdota2_engine::api::{Gesture, Perspective};
use gemdota2_testkit::{Expected, expect};
use gemdota2_ui::Pointer;
use std::{
    ops::Range,
    sync::{Arc, Mutex, MutexGuard},
};

const SECOND: u64 = 1_000_000_000;

#[derive(Clone, Copy, Debug)]
struct Card {
    rate: u32,
    /// Frames it takes at once.
    period: usize,
    /// How much faster than the wall clock it runs, in millionths.
    drift: i64,
}

#[derive(Debug, Default, PartialEq)]
struct Heard {
    /// Frames the card found nothing to play for, in milliseconds.
    starved: u64,
    /// The longest a new sound would have had to wait for what was settled before it.
    waited: u64,
    /// How often the output was cut and started afresh.
    cuts: u64,
    loudest: f32,
}

struct Desk {
    ear: Ear,
    card: Card,
    line: DeviceReader,
    periods: u64,
    began: u64,
    block: Vec<f32>,
}

impl Desk {
    fn new(mut ear: Ear, card: Card) -> Self {
        let line = ear.client.supervisor_mut().attach(card.rate, 2);
        let began = ear.clock.port_mut().nanos;
        Self {
            ear,
            card,
            line: line.expect("attach the card"),
            periods: 0,
            began,
            block: vec![0.; card.period * 2],
        }
    }

    /// Draw one frame `nanos` after the last, and have the card play until then.
    fn frame(&mut self, nanos: u64) {
        self.ear.clock.port_mut().nanos += nanos;
        let passed = u128::from(self.ear.clock.port_mut().nanos - self.began);
        let pace = u128::from(self.card.rate) * (1_000_000 + i128::from(self.card.drift)) as u128;
        let due = passed * pace / u128::from(SECOND) / 1_000_000;
        while u128::from(self.periods) * (self.card.period as u128) < due {
            self.line.fill(&mut self.block);
            self.periods += 1;
        }
        let at = self.ear.now();
        self.ear.client.step_headless(at).expect("a frame");
    }

    /// What the card plays over frames of these lengths.
    fn hear(&mut self, frames: impl Iterator<Item = u64>) -> Heard {
        let before = self.ear.client.supervisor_mut().metrics();
        let mut heard = Heard::default();
        for nanos in frames {
            self.frame(nanos);
            let now = self.ear.client.supervisor_mut().metrics();
            heard.waited = heard.waited.max(now.queued * 1000 / 48_000);
            let loud = self.block.iter().fold(0_f32, |peak, v| peak.max(v.abs()));
            heard.loudest = heard.loudest.max(loud);
        }
        let after = self.ear.client.supervisor_mut().metrics();
        heard.starved = (after.starved - before.starved) * 1000 / u64::from(self.card.rate);
        heard.cuts = after.generation - before.generation;
        heard
    }
}

/// How many milliseconds ahead of the card a click begins to sound that was made before a frame of
/// this length.
fn click(desk: &mut Desk, nanos: u64) -> i64 {
    let pixel = desk.ear.panel(&["TopBarLearn"]);
    desk.ear.client.take_sounded();
    let at = desk.ear.now();
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        let client = &mut desk.ear.client;
        let clicked = client.on_pointer(at, Pointer::Mouse, gesture, pixel, false);
        clicked.expect("click a tab");
    }
    desk.frame(nanos);
    let sounded = desk.ear.client.take_sounded();
    let click = sounded.iter().find(|s| s.event == "General.ButtonClick");
    let starts = click.expect("a click that sounds at once").at.0 as i64;
    let played = desk.ear.client.supervisor_mut().metrics().played.0 as i64;
    (starts - played) * 1000 / 48_000
}

/// Frames of these milliseconds in no order, over so many seconds. Every fortieth is a spike.
fn uneven(usual: Range<u64>, spike: Range<u64>, seconds: u64) -> impl Iterator<Item = u64> {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut left = seconds * SECOND;
    (1_u64..).map_while(move |n| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let range = if n % 40 == 0 { &spike } else { &usual };
        let micros = range.start * 1000 + state % ((range.end - range.start) * 1000);
        left = left.checked_sub(micros * 1000)?;
        Some(micros * 1000)
    })
}

fn steady(hertz: u64, seconds: u64) -> impl Iterator<Item = u64> {
    std::iter::repeat_n(SECOND / hertz, (hertz * seconds) as usize)
}

/// What was heard, without how loud it was and how long a sound may have waited.
fn whole(heard: &Heard) -> (u64, u64, bool, bool) {
    // Sixty-four milliseconds are settled ahead, and one period of the card may be on top.
    (
        heard.starved,
        heard.cuts,
        heard.waited <= 110,
        heard.loudest > 1e-3,
    )
}
const WHOLE: (u64, u64, bool, bool) = (0, 0, true, true);

#[test]
fn uneven_frames_and_spikes_are_not_heard_on_any_card() {
    let _gpu = super::super::gpu_permit();
    for card in [
        Card {
            rate: 48_000,
            period: 1200,
            drift: 200,
        },
        Card {
            rate: 44_100,
            period: 441,
            drift: -200,
        },
        Card {
            rate: 48_000,
            period: 128,
            drift: -200,
        },
        Card {
            rate: 44_100,
            period: 1024,
            drift: 200,
        },
    ] {
        let mut desk = Desk::new(Ear::in_demo(HeroId::SHADOW_FIEND), card);
        // The first frames fill the card, and the match opens quietly.
        desk.hear(steady(60, 4));
        let heard = desk.hear(uneven(16..45, 80..120, 12));
        expect(
            whole(&heard),
            Expected::owner(
                "frames of 16 to 45 ms and spikes of up to 120 ms are not heard",
                WHOLE,
            ),
        );
    }
}

#[test]
fn a_steady_display_is_never_heard_whatever_its_rate() {
    let _gpu = super::super::gpu_permit();
    let card = Card {
        rate: 48_000,
        period: 1024,
        drift: 100,
    };
    let mut desk = Desk::new(Ear::in_demo(HeroId::SHADOW_FIEND), card);
    desk.hear(steady(60, 4));
    for hertz in [20, 30, 60, 144] {
        let heard = desk.hear(steady(hertz, 5));
        expect(
            whole(&heard),
            Expected::owner("a display of a constant rate is not heard", WHOLE),
        );
    }
}

#[test]
fn a_clock_that_drifts_all_evening_neither_starves_a_card_nor_leaves_sound_behind() {
    let _gpu = super::super::gpu_permit();
    // As much in half a minute as an ordinary card in half an hour.
    for drift in [-5_000, 5_000] {
        let card = Card {
            rate: 48_000,
            period: 512,
            drift,
        };
        let mut desk = Desk::new(Ear::at_menu(), card);
        desk.hear(steady(60, 4));
        let heard = desk.hear(steady(60, 30));
        expect(
            (whole(&heard), heard.waited <= 85),
            Expected::owner("only the card says when a sample is due", (WHOLE, true)),
        );
    }
}

#[test]
fn a_click_is_heard_soon_and_from_its_very_beginning_even_if_the_frame_after_it_is_late() {
    let _gpu = super::super::gpu_permit();
    let card = Card {
        rate: 48_000,
        period: 480,
        drift: 0,
    };
    let mut desk = Desk::new(Ear::at_menu(), card);
    desk.hear(steady(60, 2));
    let mut wrong = Vec::new();
    for millis in [16, 33, 120] {
        let ahead = click(&mut desk, millis * 1_000_000);
        desk.hear(steady(60, 1));
        if !(15..=75).contains(&ahead) {
            wrong.push((millis, ahead));
        }
    }
    expect(
        wrong,
        Expected::owner("a click begins 15 to 75 ms ahead of the card", Vec::new()),
    );
}

#[test]
fn a_window_that_was_hidden_for_a_minute_sounds_again_with_its_first_frame() {
    let _gpu = super::super::gpu_permit();
    let card = Card {
        rate: 48_000,
        period: 1024,
        drift: 0,
    };
    let mut desk = Desk::new(Ear::at_menu(), card);
    desk.hear(steady(60, 2));
    desk.hear(std::iter::once(60 * SECOND));
    let heard = desk.hear(steady(60, 2));
    expect(
        whole(&heard),
        Expected::owner("nothing is made up for that nobody could hear", WHOLE),
    );
}

/// A page on the web. It is given sound, and plays it while the frame that comes next is at work.
#[derive(Clone, Default)]
struct Page(Arc<Mutex<Given>>);

impl Page {
    fn given(&self) -> MutexGuard<'_, Given> {
        self.0.lock().expect("a page")
    }
}

#[derive(Clone, Default, PartialEq)]
struct Given {
    /// How long the page has been playing.
    nanos: u64,
    at: u64,
    stereo: Vec<f32>,
}

impl Outlet for Page {
    fn played(&mut self) -> Option<u64> {
        // A browser renders this many frames at once.
        Some(self.given().nanos * 48 / 1_000_000 / 128 * 128)
    }
    fn play(&mut self, at: u64, stereo: &[f32]) {
        let mut given = self.given();
        given.at = at;
        given.stereo = stereo.to_vec();
    }
}

/// The recorded duel on a page.
struct Tab {
    ear: Ear,
    page: Page,
}

impl Tab {
    fn new() -> Self {
        let mut ear = Ear::at_menu();
        ear.open(duel().recording.clone(), Perspective::Spectator);
        ear.watch(None);
        ear.seconds(1);
        let page = Page::default();
        let attached = ear.client.supervisor_mut();
        let attached = attached.attach_outlet(Box::new(page.clone()));
        attached.expect("attach the page");
        ear.client.take_sounded();
        Self { ear, page }
    }

    fn pass(&mut self, nanos: u64) {
        self.ear.clock.port_mut().nanos += nanos;
        self.page.given().nanos += nanos;
    }

    /// Wait for the display, and draw a frame that takes `work` until it gets to its sound. Returns
    /// what sounds from it on, and how many samples ahead of the page.
    fn frame(&mut self, work: u64) -> Vec<(String, i64)> {
        let refresh = SECOND / 60;
        let passed = self.page.given().nanos;
        self.pass(passed.next_multiple_of(refresh) - passed);
        let at = self.ear.now();
        let client = &mut self.ear.client;
        client.forecast_audio().expect("go on with what plays");
        client.advance_frame(at).expect("advance a frame");
        self.pass(work);
        let client = &mut self.ear.client;
        client.sync_scene_state(at).expect("set the scene");
        client.build_draw_frame(at).expect("draw a frame");
        let played = client.supervisor_mut().metrics().played.0 as i64;
        let sounded = client.take_sounded().into_iter();
        let sounded = sounded.map(|sound| (sound.event, sound.at.0 as i64 - played));
        sounded.collect()
    }
}

#[test]
fn every_sound_of_a_duel_begins_ahead_of_a_page_whose_frames_are_slow_and_uneven() {
    let _gpu = super::super::gpu_permit();
    let mut tab = Tab::new();
    let (mut sounds, mut late) = (0, Vec::new());
    for n in 0.. {
        let usual = [16, 25, 41, 20, 33, 28, 45][n % 7];
        let work = if n % 40 == 39 { 100 } else { usual };
        let sounded = tab.frame(work * 1_000_000);
        sounds += sounded.len();
        late.extend(sounded.into_iter().filter(|(_, ahead)| *ahead < 0));
        if tab.page.given().nanos > 45 * SECOND {
            break;
        }
    }
    expect(
        (sounds > 60, late),
        Expected::owner(
            "no sound loses its beginning to a slow frame",
            (true, Vec::new()),
        ),
    );
}

#[test]
fn a_page_plays_nothing_that_a_late_frame_did_away_with_while_that_frame_is_at_work() {
    let _gpu = super::super::gpu_permit();
    let mut tab = Tab::new();
    tab.frame(0);
    let (mut stale, mut moved) = (0, 0);
    for _ in 0..400 {
        tab.pass(SECOND / 10);
        let at = tab.ear.now();
        let client = &mut tab.ear.client;
        client.forecast_audio().expect("go on with what plays");
        client.advance_frame(at).expect("advance a frame");
        let given = tab.page.given().clone();
        client.forecast_audio().expect("go on with what plays now");
        let now = tab.page.given().clone();
        moved += now.at - given.at;
        let pairs = given.stereo.iter().zip(&now.stereo);
        stale += pairs.filter(|(given, now)| given != now).count();
        client.step_headless(at).expect("sound the frame");
    }
    expect(
        (stale, moved),
        Expected::owner("a page holds only what is still to be heard", (0, 0)),
    );
}

#[test]
fn a_match_that_begins_without_a_device_loses_no_more_than_the_frame_it_begins_in() {
    let _gpu = super::super::gpu_permit();
    let mut ear = Ear::at_menu();
    ear.client.supervisor_mut().detach();
    let mut mixed = Vec::new();
    let mut at = 0;
    for n in 0..8 {
        if n == 3 {
            ear.open(duel().recording.clone(), Perspective::Spectator);
        }
        ear.clock.port_mut().nanos += SECOND / 40;
        let now = ear.now();
        ear.client.step_headless(now).expect("a frame");
        let next = ear.client.supervisor_mut().metrics().written.0;
        mixed.push(next - at);
        at = next;
    }
    expect(
        mixed[1..].to_vec(),
        Expected::owner(
            "every frame after the first of a match brings all the sound of its time",
            vec![1200, 1200, 0, 1200, 1200, 1200, 1200],
        ),
    );
}
