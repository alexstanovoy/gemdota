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
fn output_epoch_revokes_outstanding_readers_and_resamples_mono_at_arbitrary_pull_sizes() {
    let (mut device, media, command) = setup();
    let mut sink = device.attach(96000, 1).unwrap();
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
    sink.fill(&mut mono);
    assert_eq!(mono, [0.; 5]);
    assert!(sink.revoked());
    let mut replacement = device.attach(44100, 2).unwrap();
    device.produce(&media, &[], Sample(500)).unwrap();
    replacement.fill(&mut [0.; 882]);
    assert_eq!(device.metrics().played, Sample(490));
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
