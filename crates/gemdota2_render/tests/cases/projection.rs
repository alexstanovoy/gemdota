use gemdota2_gpu_types::{FrameHeader, InstanceKey, Transform as Pose};
use gemdota2_render::{
    Body, Delta, Epoch, Error, Instance, Model, ModelId, Projection, Sample, Scene, Transform,
};

#[test]
fn an_authorized_cut_maps_to_one_slot_and_a_failed_upload_is_retryable() {
    let scene = Scene {
        epoch: Epoch::new(3),
        first_sequence: 11,
        pages: &[],
        materials: &[],
        models: &[Model {
            capacity: 1,
            bones: 0,
            faces: 0,
            parts: &[],
        }],
        fog_size: [1, 1],
        overlay: None,
    };
    let mut projection = Projection::new(&scene, &wgpu::Limits::default()).unwrap();
    let make = |generation: u32| Body {
        key: InstanceKey {
            slot: 78,
            generation,
        },
        part: 0,
        model: ModelId::new(0),
        offscreen: false,
        bracket: [
            Pose {
                xy: [-37, 93],
                facing: 65530,
            },
            Pose {
                xy: [49, -10],
                facing: 6,
            },
        ],
        instance: Instance {
            from: Transform {
                origin: [0, 0, 11],
                ..Transform::IDENTITY
            },
            to: Transform {
                origin: [0, 0, 12],
                ..Transform::IDENTITY
            },
            radius: 13,
            tint: [1.; 4],
            cut: None,
        },
        palette: &[],
        look: None,
        style: Default::default(),
    };
    let header = FrameHeader {
        epoch: 3,
        sequence: 11,
        tick: 27,
        fraction: 32768,
    };
    let mut changes = Vec::new();
    let sample = projection
        .publish(header, &[make(1)], &mut changes, |batch| {
            assert_eq!(batch.sequence, 11);
            let [Delta::Spawn(id, instance, _)] = batch.changes else {
                panic!("expected a complete spawn")
            };
            assert_eq!((id.slot, id.generation), (0, 0));
            assert_eq!(
                (instance.from.origin, instance.to.origin),
                ([-37, 93, 11], [49, -10, 12])
            );
            assert_eq!((instance.from.facing, instance.to.facing), (65530, 6));
            Ok(())
        })
        .unwrap();
    assert_eq!(sample, Sample::from_q16(32768));
    let next = FrameHeader {
        sequence: 12,
        tick: 28,
        ..header
    };
    let rejected = projection.publish(next, &[make(2)], &mut changes, |_| {
        Err(Error::Invalid("fixture refusal"))
    });
    assert_eq!(rejected, Err(Error::Invalid("fixture refusal")));
    projection
        .publish(next, &[make(2)], &mut changes, |batch| {
            let [Delta::Despawn(old), Delta::Spawn(new, _, _)] = batch.changes else {
                panic!("lost reuse edge")
            };
            assert_eq!((batch.sequence, old.generation, new.generation), (12, 0, 1));
            Ok(())
        })
        .unwrap();
    projection
        .publish(next, &[make(2)], &mut changes, |_| {
            panic!("idle cut must not publish")
        })
        .unwrap();
    assert_eq!(
        projection.publish(header, &[], &mut changes, |_| Ok(())),
        Err(Error::Invalid("stale presentation cut"))
    );
}
