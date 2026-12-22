use super::super::*;
use std::sync::Arc;

fn command(at: u64, action: Action) -> Command {
    Command {
        header: Header {
            epoch: Epoch::default(),
            at: Sample(at),
            logical: Time::Ui(Sample(at)),
            sequence: at,
            key: Key::default(),
        },
        action,
    }
}
fn start() -> Start {
    Start {
        id: VoiceId(1),
        parent: None,
        event: EventId(0),
        clip: ClipId(0),
        variant: 0,
        source: Source::Listener,
        group: GroupId::default(),
        priority: 0,
        cursor: Cursor::at(0),
        rate: SAMPLE_RATE,
        looping: None,
        pitch: Rate::NORMAL,
        gain: Gain::UNITY,
        onset: Gain::UNITY,
        fade_in: 0,
        fade_out: 0,
        speech: None,
        has_lips: false,
    }
}
fn render(clip: Clip, commands: &[Command], out: &mut [[f32; 2]]) {
    let mut media = Media::new(4096);
    media.insert(ClipId(0), clip).unwrap();
    let mut mixer = Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(0));
    assert_eq!(mixer.pull(&media, commands, out).unwrap(), commands.len());
}
#[test]
fn zero_delay_impulse_phase_inversion_and_silent_tail_are_exact() {
    let clip = Clip::pcm(SAMPLE_RATE, 2, vec![1., -1., 0.25, 0.5]).unwrap();
    let mut out = [[1.; 2]; 4];
    render(clip, &[command(0, Action::Start(start()))], &mut out);
    assert_eq!(
        out.map(|p| p.map(f32::to_bits)),
        [[1_f32, -1.], [0.25, 0.5], [0.; 2], [0.; 2]].map(|p| p.map(f32::to_bits))
    );
}

#[test]
fn fractional_source_start_and_loop_wrap_interpolate_across_seam() {
    let clip = Clip::pcm(24000, 1, vec![1., 0., 0.5, -1.]).unwrap();
    let mut s = start();
    s.rate = 24000;
    s.looping = Some([1, 3]);
    s.cursor = Cursor::at(1);
    let mut out = [[1.; 2]; 8];
    render(
        clip,
        &[
            command(1, Action::Start(s)),
            command(
                6,
                Action::Stop {
                    id: s.id,
                    reason: End::Cancelled,
                    fade: 0,
                },
            ),
        ],
        &mut out,
    );
    assert_eq!(out, [0., 0., 0.25, 0.5, 0.25, 0., 0., 0.].map(|x| [x; 2]));
}

#[test]
fn a_gain_ramp_begins_on_the_addressed_sample_and_ends_at_equality() {
    let clip = Clip::pcm(SAMPLE_RATE, 1, vec![1.; 8]).unwrap();
    let mut out = [[1.; 2]; 7];
    render(
        clip,
        &[
            command(0, Action::Start(start())),
            command(
                1,
                Action::Change {
                    id: VoiceId(1),
                    gain: Gain::SILENT,
                    ramp: 4,
                },
            ),
        ],
        &mut out,
    );
    assert_eq!(out, [1., 1., 0.75, 0.5, 0.25, 0., 0.].map(|x| [x; 2]));
}

#[test]
fn stale_or_reordered_input_silences_the_entire_pull_even_after_a_valid_prefix() {
    let mut media = Media::new(32);
    media
        .insert(ClipId(0), Clip::pcm(SAMPLE_RATE, 1, vec![1.; 8]).unwrap())
        .unwrap();
    let mut stale = command(4, Action::Rate(Rate::PAUSED));
    stale.header.epoch.feed = 1;
    let mut duplicate = command(4, Action::Rate(Rate::PAUSED));
    duplicate.header.sequence = 0;
    for (invalid, error) in [
        (stale, PullError::WrongEpoch),
        (duplicate, PullError::LateOrUnordered),
    ] {
        let mut mixer = Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(0));
        let mut output = [[1.; 2]; 8];
        assert_eq!(
            mixer.pull(
                &media,
                &[command(0, Action::Start(start())), invalid],
                &mut output
            ),
            Err(error)
        );
        assert_eq!(output, [[0.; 2]; 8]);
        assert_eq!(mixer.active().count(), 0);
    }
}

#[test]
fn audio_gains_scale_master_and_category_buses_deterministically() {
    let mut media = Media::new(4096);
    media
        .insert(ClipId(0), Clip::pcm(SAMPLE_RATE, 1, vec![1.0; 4]).unwrap())
        .unwrap();
    let mut mixer = Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(0));
    mixer.set_gains(AudioGains {
        master: 500,
        game: 500,
        music: 1000,
        voice: 1000,
    });
    let mut out = [[0.0_f32; 2]; 4];
    mixer
        .pull(&media, &[command(0, Action::Start(start()))], &mut out)
        .unwrap();
    // 0.5 master * 0.5 game = 0.25 exact binary fraction.
    assert_eq!(out, [[0.25, 0.25]; 4]);
}

#[test]
fn frames_passed_over_leave_every_voice_where_mixing_them_would() {
    let mut media = Media::new(1 << 16);
    let samples = (0..3000).map(|n| (n % 97) as f32 / 97.).collect();
    media
        .insert(ClipId(0), Clip::pcm(44_100, 1, samples).unwrap())
        .unwrap();
    let voice = |id: u64, game: bool, change: &dyn Fn(&mut Start)| {
        let mut start = start();
        (start.id, start.rate) = (VoiceId(id), 44_100);
        change(&mut start);
        let mut command = command(0, Action::Start(start));
        if game {
            command.header.logical = Time::Game(AudioTime::default());
        }
        command
    };
    let fading = |id, fade| Action::Stop {
        id: VoiceId(id),
        reason: End::Cancelled,
        fade,
    };
    let mut commands = [
        voice(1, false, &|s| s.looping = Some([100, 2900])),
        voice(2, true, &|s| s.pitch = Rate::from_millionths(1_300_000)),
        voice(3, true, &|s| (s.onset, s.fade_in) = (Gain::SILENT, 2500)),
        voice(4, false, &|_| ()),
        command(700, fading(4, 1600)),
        command(900, Action::Rate(Rate::from_millionths(500_000))),
        command(950, fading(1, 3000)),
    ];
    for (n, command) in (0..).zip(&mut commands) {
        command.header.sequence = n;
    }
    let mixer = Mixer::new(Arc::new(Routing::default()), Epoch::default(), Sample(0));
    // Some of them end meanwhile, and one is still on its way up or down.
    for frames in [1, 699, 1000, 2400, 5000] {
        let (mut mixed, mut passed) = (mixer.clone(), mixer.clone());
        let consumed = mixed.pull(&media, &commands, &mut vec![[0.; 2]; frames]);
        assert_eq!(passed.pass(&media, &commands, frames as u64), consumed);
        assert_eq!(
            Vec::from_iter(passed.active()),
            Vec::from_iter(mixed.active())
        );
        let left = &commands[consumed.unwrap()..];
        let [mut after_mixing, mut after_passing] = [[[0.; 2]; 3000]; 2];
        mixed.pull(&media, left, &mut after_mixing).unwrap();
        passed.pull(&media, left, &mut after_passing).unwrap();
        assert_eq!(after_passing, after_mixing, "after {frames} frames");
    }
}
