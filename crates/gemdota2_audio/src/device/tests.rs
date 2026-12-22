use super::*;
use crate::{
    Action, Clip, ClipId, Command, Cursor, Epoch, EventId, Gain, GroupId, Header, Key, Rate,
    Routing, Start, Time, VoiceId,
};
use std::{cell::RefCell, rc::Rc, sync::Mutex};

fn setup() -> (DeviceSupervisor, Media, Command) {
    let mut media = Media::new(256);
    media
        .insert(
            ClipId(0),
            Clip::pcm(
                SAMPLE_RATE,
                2,
                vec![0.5, -0.25, 1., -0.5, 0., 0., 0.25, 0.25],
            )
            .unwrap(),
        )
        .unwrap();
    let cmd = Command {
        header: Header {
            epoch: Epoch::default(),
            at: Sample(0),
            logical: Time::Ui(Sample(0)),
            key: Key::default(),
            sequence: 0,
        },
        action: Action::Start(Start {
            id: VoiceId(1),
            parent: None,
            event: EventId(0),
            clip: ClipId(0),
            variant: 0,
            source: crate::Source::Listener,
            group: GroupId::default(),
            priority: 0,
            cursor: Cursor::default(),
            rate: SAMPLE_RATE,
            looping: Some([0, 4]),
            pitch: Rate::NORMAL,
            onset: Gain::UNITY,
            gain: Gain::UNITY,
            fade_in: 0,
            fade_out: 0,
            speech: None,
            has_lips: false,
        }),
    };
    let mixer = Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(0));
    (DeviceSupervisor::new(mixer, 512).unwrap(), media, cmd)
}

#[test]
fn callback_starvation_advances_consumption_without_replaying_missed_pcm() {
    let (mut device, media, command) = setup();
    let mut sink = device.attach(48000, 2).unwrap();
    let first = device.produce(&media, &[command], Sample(2)).unwrap();
    assert_eq!((first.consumed, first.frames), (1, 2));
    let mut output = [9.; 10];
    sink.fill(&mut output);
    assert_eq!(output, [0.5, -0.25, 1., -0.5, 0., 0., 0., 0., 0., 0.]);
    assert_eq!(device.metrics().starved, 3);
    assert_eq!(device.metrics().played, Sample(5));
    device.produce(&media, &[], Sample(13)).unwrap();
    sink.fill(&mut output[..2]);
    assert_eq!(output[..2], [1., -0.5]);
    assert_eq!(device.metrics().queued, 7);
    assert_eq!(device.metrics().skipped, 3);
}

#[test]
fn reanchor_keeps_reader_attached_flushes_stale_audio_and_detach_revokes() {
    let (mut device, media, command) = setup();
    let mut sink = device.attach(96000, 1).unwrap();
    let initial_gen = device.metrics().generation;
    device.produce(&media, &[command], Sample(10)).unwrap();
    let mut mono = [0.; 5];
    sink.fill(&mut mono[..1]);
    sink.fill(&mut mono[1..]);
    assert_eq!(mono, [0.125, 0.1875, 0.25, 0.125, 0.]);
    let next = Mixer::new(
        Arc::new(Routing::default()),
        Epoch {
            feed: 2,
            playout: 2,
        },
        Sample(10),
    );
    device.reanchor(next);
    assert!(device.metrics().active);
    assert_eq!(device.metrics().generation, initial_gen);
    assert!(!sink.revoked());
    // Stale pre-reanchor queued samples are flushed immediately (clean audible cut).
    sink.fill(&mut mono);
    assert_eq!(mono, [0.; 5]);
    assert!(!sink.revoked());

    // Subsequent audio produced on the reanchored mixer plays through the SAME reader.
    let mut next_cmd = command;
    next_cmd.header.epoch = Epoch {
        feed: 2,
        playout: 2,
    };
    next_cmd.header.at = Sample(10);
    device.produce(&media, &[next_cmd], Sample(20)).unwrap();
    sink.fill(&mut mono);
    assert!(mono.iter().any(|&s| s.abs() > 1e-6));
    assert!(device.metrics().active);
    assert_eq!(device.metrics().generation, initial_gen);

    // Explicit detach / re-attach still revokes the previous reader and bumps generation.
    let mut replacement = device.attach(44100, 2).unwrap();
    assert!(sink.revoked());
    assert!(replacement.generation() > initial_gen);
    device.produce(&media, &[], Sample(500)).unwrap();
    replacement.fill(&mut [0.; 882]);
    assert_eq!(device.metrics().played, Sample(500));
    assert_eq!(device.metrics().starved, 0);
    replacement.failed();
    assert!(device.metrics().failed);
}

#[test]
fn wrapped_producer_stops_at_capacity_and_retains_uncommitted_commands() {
    let (mut device, media, command) = setup();
    let mut sink = device.attach(48000, 2).unwrap();
    device.produce(&media, &[command], Sample(4096)).unwrap();
    assert_eq!(device.metrics().queued, 512);
    assert_eq!(device.produce(&media, &[], Sample(4096)).unwrap().frames, 0);
    sink.fill(&mut [0.; 1018]);
    assert_eq!(
        device.produce(&media, &[], Sample(4096)).unwrap().frames,
        509
    );
    let mut output = [0.; 10];
    sink.fill(&mut output);
    assert_eq!(output, [1., -0.5, 0., 0., 0.25, 0.25, 0.5, -0.25, 1., -0.5]);
}

#[test]
fn old_output_errors_cannot_disconnect_the_replacement_reader() {
    let (mut device, _, _) = setup();
    let previous = device.attach(SAMPLE_RATE, 2).unwrap();
    let delayed = previous.reporter();
    let next = device.attach(SAMPLE_RATE, 2).unwrap();
    delayed(OutputFault::Underrun);
    delayed(OutputFault::Disconnected);
    assert!(previous.revoked());
    assert!(!next.revoked());
    assert_eq!(device.metrics().underruns, 0);
    next.reporter()(OutputFault::Underrun);
    assert_eq!(device.metrics().underruns, 1);
    next.close();
    assert!(next.revoked());
}

/// A loop that goes up and down again without a step.
fn wave(n: usize) -> f32 {
    0.5 + (n % 1000).abs_diff(500) as f32 / 2000.
}

/// A device of 1024 frames, the media of a loop of 1000 frames, and its start.
fn long_loop() -> (DeviceSupervisor, Media, Command) {
    let mut media = Media::new(4000);
    let samples = (0..1000).map(wave).collect();
    media
        .insert(ClipId(0), Clip::pcm(SAMPLE_RATE, 1, samples).unwrap())
        .unwrap();
    let (_, _, mut start) = setup();
    if let Action::Start(start) = &mut start.action {
        start.looping = Some([0, 1000]);
    }
    let mixer = Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(0));
    (DeviceSupervisor::new(mixer, 1024).unwrap(), media, start)
}

fn stop(at: u64) -> Command {
    let (_, _, mut command) = setup();
    command.header.at = Sample(at);
    command.header.sequence = 1;
    command.action = Action::Stop {
        id: VoiceId(1),
        reason: crate::End::Cancelled,
        fade: 0,
    };
    command
}

/// The left side of the next `frames` a device plays.
fn hear(sink: &mut DeviceReader, frames: usize) -> Vec<f32> {
    let mut stereo = vec![9.; frames * 2];
    sink.fill(&mut stereo);
    stereo
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| pair[0])
        .collect()
}

/// What the loop sounds like from `at` on, once it has risen.
fn of_loop(at: usize, frames: usize) -> Vec<f32> {
    (at..at + frames).map(wave).collect()
}

#[test]
fn a_late_frame_is_not_heard_while_the_forecast_lasts() {
    let (mut device, mut media, start) = long_loop();
    let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
    device
        .produce_streaming(&mut media, &[start], Sample(300))
        .unwrap();
    device.forecast(&mut media).unwrap();
    assert_eq!(
        (device.metrics().queued, device.metrics().ahead),
        (300, 1024)
    );
    hear(&mut sink, 240);
    // The device plays twice as far as anything is settled, and then the next frame comes.
    assert_eq!(hear(&mut sink, 400), of_loop(240, 400));
    device
        .produce_streaming(&mut media, &[], Sample(900))
        .unwrap();
    device.forecast(&mut media).unwrap();
    assert_eq!(hear(&mut sink, 700), of_loop(640, 700));
    assert_eq!(device.metrics().starved, 0);
}

#[test]
fn a_command_takes_the_place_of_the_forecast_from_its_own_sample_on() {
    let (mut device, mut media, start) = long_loop();
    let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
    device
        .produce_streaming(&mut media, &[start], Sample(300))
        .unwrap();
    device.forecast(&mut media).unwrap();
    device
        .produce_streaming(&mut media, &[stop(400)], Sample(500))
        .unwrap();
    device.forecast(&mut media).unwrap();
    hear(&mut sink, 240);
    let heard = hear(&mut sink, 700);
    assert_eq!(heard[..160], of_loop(240, 160));
    assert_eq!(heard[160..], [0.; 540]);
}

#[test]
fn a_device_deep_in_a_forecast_that_did_not_come_true_turns_from_it_without_a_step() {
    let (mut device, mut media, start) = long_loop();
    let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
    device
        .produce_streaming(&mut media, &[start], Sample(300))
        .unwrap();
    device.forecast(&mut media).unwrap();
    hear(&mut sink, 600);
    // It should have been silent since sample 400.
    let mut until = 300;
    while until < 900 {
        until += 100;
        let commands = [stop(400)];
        let commands = if until == 500 { &commands[..] } else { &[] };
        device
            .produce_streaming(&mut media, commands, Sample(until))
            .unwrap();
    }
    device.forecast(&mut media).unwrap();
    let heard = hear(&mut sink, 400);
    assert_eq!(heard[0], of_loop(600, 1)[0]);
    assert!(
        heard
            .windows(2)
            .all(|pair| (pair[1] - pair[0]).abs() < 0.01)
    );
    assert_eq!(heard[usize::try_from(FADE).unwrap()..], [0.; 160]);
}

#[test]
fn sound_fades_where_a_forecast_ends_and_comes_back_with_the_next_block() {
    let (mut device, mut media, start) = long_loop();
    let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
    device
        .produce_streaming(&mut media, &[start], Sample(300))
        .unwrap();
    device.forecast(&mut media).unwrap();
    let mut heard = hear(&mut sink, 2000);
    assert_eq!(heard[1024..], [0.; 976]);
    assert_eq!(device.metrics().starved, 976);
    device
        .produce_streaming(&mut media, &[], Sample(2300))
        .unwrap();
    device.forecast(&mut media).unwrap();
    heard.extend(hear(&mut sink, 500));
    assert!(
        heard
            .windows(2)
            .all(|pair| (pair[1] - pair[0]).abs() < 0.01)
    );
    // What was missed is not made up for.
    assert_eq!(heard[2240..], of_loop(2240, 260));
}

#[test]
fn a_device_about_to_run_dry_is_brought_back_without_a_step() {
    for (left, commands) in [(100, &[][..]), (100, &[stop(400)][..]), (1, &[][..])] {
        let (mut device, mut media, start) = long_loop();
        let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
        device
            .produce_streaming(&mut media, &[start], Sample(300))
            .unwrap();
        device.forecast(&mut media).unwrap();
        // Go once around the ring, so that it holds sounds from before.
        hear(&mut sink, 600);
        device
            .produce_streaming(&mut media, &[], Sample(350))
            .unwrap();
        device.forecast(&mut media).unwrap();
        let mut heard = hear(&mut sink, 1024 - left);
        for until in [850, 1350, 1850, 2100] {
            let due = commands.iter().filter(|_| until == 850);
            let due: Vec<_> = due.copied().collect();
            device
                .produce_streaming(&mut media, &due, Sample(until))
                .unwrap();
        }
        device.forecast(&mut media).unwrap();
        heard.extend(hear(&mut sink, 400));
        let step = heard.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        let most = step.fold(0_f32, f32::max);
        assert!(most < 0.01, "{left} frames before the end: {most}");
        assert_eq!(device.metrics().starved, 0);
    }
}

#[test]
fn a_device_that_was_left_alone_for_an_hour_is_caught_up_with_in_one_block() {
    let (mut device, mut media, start) = long_loop();
    let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
    device.produce(&media, &[start], Sample(300)).unwrap();
    let hour = u64::from(SAMPLE_RATE) * 3600;
    sink.reach(hour);
    // A forecast from where the sound stopped would take an hour itself.
    device.forecast(&mut media).unwrap();
    assert_eq!(device.metrics().ahead, 0);
    let made = device
        .produce_streaming(&mut media, &[], Sample(hour + 512))
        .unwrap();
    assert_eq!(made.frames as u64, hour + 512 - 300);
    assert_eq!(device.metrics().queued, 512);
    assert_eq!(hear(&mut sink, 512), of_loop(hour as usize, 512));
}

#[test]
fn a_copy_of_the_ring_is_what_a_reader_would_play_and_stays_the_same_until_the_next_block() {
    let (mut device, mut media, start) = long_loop();
    let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
    device
        .produce_streaming(&mut media, &[start], Sample(512))
        .unwrap();
    device.forecast(&mut media).unwrap();
    sink.reach(300);
    let mut copies = [vec![0.; 4096], vec![0.; 4096]];
    for copy in &mut copies {
        assert_eq!(sink.copy(copy), 724);
    }
    assert_eq!(copies[0], copies[1]);
    let left = copies[0].as_chunks::<2>().0.iter().map(|pair| pair[0]);
    let left: Vec<f32> = left.collect();
    // The end of the forecast is faded, for the page may have to go silent there.
    assert_eq!(left[..484], of_loop(300, 484));
    assert!(left[723] < 0.01);
    sink.close();
    assert_eq!(sink.copy(&mut copies[0]), 0);
}

/// The largest step from one frame to the next.
fn step(heard: &[f32]) -> f32 {
    let steps = heard.windows(2).map(|pair| (pair[1] - pair[0]).abs());
    steps.fold(0., f32::max)
}

#[test]
fn a_callback_while_a_late_block_is_mixed_does_not_cut_the_turn_short() {
    let (mut device, mut media, start) = long_loop();
    let sink = device.attach(SAMPLE_RATE, 2).unwrap();
    device
        .produce_streaming(&mut media, &[start], Sample(300))
        .unwrap();
    device.forecast(&mut media).unwrap();
    // The device takes periods of 256 frames: two before the late block, and one while it is mixed.
    let sink = Rc::new(RefCell::new(sink));
    let heard = Rc::new(RefCell::new(hear(&mut sink.borrow_mut(), 512)));
    device.interrupt = Some(Box::new({
        let (sink, heard) = (Rc::clone(&sink), Rc::clone(&heard));
        let mut periods = 0..1;
        move || {
            for _ in periods.by_ref() {
                let period = hear(&mut sink.borrow_mut(), 256);
                heard.borrow_mut().extend(period);
            }
        }
    }));
    // It should have been silent since sample 400.
    for until in [800, 1024] {
        let commands = [stop(400)];
        let due = if until == 800 { &commands[..] } else { &[] };
        device
            .produce_streaming(&mut media, due, Sample(until))
            .unwrap();
    }
    device.forecast(&mut media).unwrap();
    let mut heard = heard.borrow_mut();
    heard.extend(hear(&mut sink.borrow_mut(), 400));
    assert_eq!(heard[FADE as usize..768], of_loop(240, 528));
    assert!(step(&heard) < 0.01, "a step of {}", step(&heard));
}

#[test]
fn a_callback_between_the_blocks_of_a_late_frame_does_not_play_on_into_what_did_not_come_true() {
    for block in 0..3 {
        let (mut device, mut media, start) = long_loop();
        let sink = device.attach(SAMPLE_RATE, 2).unwrap();
        device
            .produce_streaming(&mut media, &[start], Sample(300))
            .unwrap();
        device.forecast(&mut media).unwrap();
        let sink = Rc::new(RefCell::new(sink));
        let heard = Rc::new(RefCell::new(hear(&mut sink.borrow_mut(), 512)));
        device.interrupt = Some(Box::new({
            let (sink, heard) = (Rc::clone(&sink), Rc::clone(&heard));
            let mut blocks = 0..;
            move || {
                if blocks.next() == Some(block) {
                    let period = hear(&mut sink.borrow_mut(), 512);
                    heard.borrow_mut().extend(period);
                }
            }
        }));
        // It should have been silent since sample 400.
        let mut due = &[stop(400)][..];
        loop {
            let made = device.produce_streaming(&mut media, due, Sample(1424));
            let made = made.unwrap();
            due = &due[made.consumed..];
            if made.frames == 0 {
                break;
            }
        }
        device.forecast(&mut media).unwrap();
        let mut heard = heard.borrow_mut();
        heard.extend(hear(&mut sink.borrow_mut(), 400));
        assert_eq!(heard.len(), 1424);
        let step = step(&heard);
        assert!(
            step < 0.01,
            "a step of {step} by a callback in block {block}"
        );
    }
}

#[test]
fn what_a_frame_mixed_is_heard_even_if_the_frame_ends_early() {
    let (mut device, mut media, start) = long_loop();
    let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
    device
        .produce_streaming(&mut media, &[start], Sample(300))
        .unwrap();
    device.forecast(&mut media).unwrap();
    // One block of two, in which the loop stops. Then the frame fails, and the next one begins.
    let made = device
        .produce_streaming(&mut media, &[stop(400)], Sample(1024))
        .unwrap();
    assert_eq!(made.frames, BLOCK);
    device.forecast(&mut media).unwrap();
    let heard = hear(&mut sink, 1024);
    assert_eq!(heard[FADE as usize..400], of_loop(240, 160));
    assert_eq!(heard[400..], [0.; 624]);
}

#[test]
fn a_block_is_on_the_ring_at_once_where_nothing_was_forecast() {
    let (mut device, mut media, start) = long_loop();
    let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
    // The device asks for each block as soon as it has the last, and never finds the ring full.
    let mut due = &[start][..];
    let mut heard = Vec::new();
    for _ in 0..8 {
        let made = device
            .produce_streaming(&mut media, due, Sample(8192))
            .unwrap();
        due = &due[made.consumed..];
        heard.extend(hear(&mut sink, BLOCK));
    }
    assert_eq!(heard, of_loop(0, 4096));
    assert_eq!(device.metrics().starved, 0);
}

#[test]
fn sound_fades_out_from_where_it_is_when_the_ring_ends_soon_or_a_second_new_mixer_comes() {
    let mixer = || Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(5000));
    for (left, between) in [(200, 0), (120, 0), (40, 0), (1, 0), (500, 40), (500, 120)] {
        let (mut device, mut media, start) = long_loop();
        let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
        device
            .produce_streaming(&mut media, &[start], Sample(300))
            .unwrap();
        device.forecast(&mut media).unwrap();
        let mut heard = hear(&mut sink, 1024 - left);
        device.reanchor(mixer());
        if between > 0 {
            heard.extend(hear(&mut sink, between));
            device.reanchor(mixer());
        }
        device
            .produce_streaming(&mut media, &[], Sample(5400))
            .unwrap();
        device.forecast(&mut media).unwrap();
        heard.extend(hear(&mut sink, 1000));
        let step = step(&heard);
        assert!(
            step < 0.01,
            "a step of {step} with {left} left and {between} between"
        );
    }
}

#[test]
fn sound_fades_out_when_a_new_mixer_takes_over() {
    // The new one comes at once, or only after a while.
    for wait in [0, 100, 480] {
        let (mut device, mut media, start) = long_loop();
        let mut sink = device.attach(SAMPLE_RATE, 2).unwrap();
        device
            .produce_streaming(&mut media, &[start], Sample(300))
            .unwrap();
        device.forecast(&mut media).unwrap();
        let mut heard = hear(&mut sink, 500);
        let epoch = Epoch::default();
        let next = Mixer::new(Arc::new(Routing::default()), epoch, Sample(5000));
        device.reanchor(next);
        heard.extend(hear(&mut sink, wait));
        device
            .produce_streaming(&mut media, &[], Sample(5400))
            .unwrap();
        device.forecast(&mut media).unwrap();
        heard.extend(hear(&mut sink, 1000 - wait));
        assert!(step(&heard) < 0.01, "a step of {}", step(&heard));
        assert_eq!(heard[500 + FADE as usize..], [0.; 760]);
    }
}

/// A page that has played as much as a test says, and keeps what it was given last.
#[derive(Clone, Default)]
struct Page(Arc<Mutex<Given>>);

#[derive(Default)]
struct Given {
    played: Option<u64>,
    at: u64,
    stereo: Vec<f32>,
}

impl Page {
    /// It has played this much by now. Nothing means it is closed.
    fn reach(&self, played: Option<u64>) {
        self.0.lock().unwrap().played = played;
    }
}

impl Outlet for Page {
    fn played(&mut self) -> Option<u64> {
        self.0.lock().unwrap().played
    }
    fn play(&mut self, at: u64, stereo: &[f32]) {
        let mut given = self.0.lock().unwrap();
        given.at = at;
        given.stereo = stereo.to_vec();
    }
}

#[test]
fn an_outlet_is_given_what_follows_from_the_very_frame_it_has_reached() {
    let (mut device, mut media, start) = long_loop();
    let page = Page::default();
    page.reach(Some(0));
    device.attach_outlet(Box::new(page.clone())).unwrap();
    device
        .produce_streaming(&mut media, &[start], Sample(300))
        .unwrap();
    for played in [0, 128, 700] {
        page.reach(Some(played));
        device.forecast(&mut media).unwrap();
        let given = page.0.lock().unwrap();
        assert_eq!((given.at, given.stereo.len()), (played, 2 * 1024));
        let left = given.stereo.chunks(2).map(|frame| frame[0]);
        let whole = 1024 - FADE as usize;
        let left: Vec<f32> = left.take(whole).collect();
        assert_eq!(left, of_loop(played as usize, whole));
    }
}

#[test]
fn an_outlet_that_was_closed_is_let_go() {
    let (mut device, mut media, _) = long_loop();
    let page = Page::default();
    page.reach(Some(0));
    device.attach_outlet(Box::new(page.clone())).unwrap();
    assert!(device.metrics().active);
    page.reach(None);
    device.forecast(&mut media).unwrap();
    assert!(!device.metrics().active);
    assert!(page.0.lock().unwrap().stereo.is_empty());
    assert_eq!(Arc::strong_count(&page.0), 1);
}
