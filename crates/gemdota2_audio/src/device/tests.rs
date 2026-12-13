use super::*;
use crate::{
    Action, Clip, ClipId, Command, Cursor, Epoch, EventId, Gain, GroupId, Header, Key, Rate,
    Routing, Start, Time, VoiceId,
};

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
