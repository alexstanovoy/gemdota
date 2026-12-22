//! A display and a sound card that keep their own time, as real ones do. Frames come late and the
//! card asks for a period whenever its own clock says so, whatever the client is doing.
use super::ear::Ear;
use dotaoss_proto::HeroId;
use gemdota2_audio::DeviceReader;
use gemdota2_engine::api::Gesture;
use gemdota2_testkit::{Expected, expect};
use gemdota2_ui::Pointer;
use std::ops::Range;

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
