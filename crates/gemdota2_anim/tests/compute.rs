#![cfg(all(feature = "deterministic-render", not(target_arch = "wasm32")))]
#[path = "support/compute.rs"]
mod compute;
mod support;
use gemdota2_anim::{
    gpu::{Batch, Instance, Palette, PaletteBase},
    *,
};
use support::{Install, hero};

fn load(install: &Install, name: &str) -> SequenceGraph {
    let file = install.hero(name);
    let path = hero(&file, name).get("Model").unwrap().as_str().unwrap();
    let bytes = install.bytes(&format!("{path}_c"));
    SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap()).unwrap()
}

fn start(anim: &mut Animator<'_>, slot: Slot, sequence: SequenceId, at: i64, age: u64, rate: Rate) {
    anim.start(
        slot,
        AnimIntent {
            selection: Selection::Named(sequence),
            phase: Phase::Gesture,
            key: DrawKey {
                match_id: MatchId(1),
                perspective: Perspective(0),
                instance: InstanceId(9),
                occurrence: OccurrenceId(1),
                role: 0,
                path: 0,
                ordinal: 0,
            },
            timing: Timing {
                at: GameTime(at),
                age: Age::from_micros(age).unwrap(),
                rate,
            },
        },
    )
    .unwrap();
}

#[test]
#[ignore = "headless Vulkan and the build 6997 install"]
fn packed_temporal_palette_matches_analytic_pose_for_every_bone() {
    let install = Install::open();
    let pudge = load(&install, "pudge");
    let axe = load(&install, "axe");
    let mut walk = Animator::new(&pudge);
    let mut pose = PoseInputs::new(&pudge);
    pose.set(pudge.parameter("turn").unwrap(), PoseValue(-20000))
        .unwrap();
    walk.set_drivers(GameTime(-1000), &pose).unwrap();
    start(
        &mut walk,
        Slot::Base,
        pudge.sequence_named("pudge_walkN_anim").unwrap(),
        -1000,
        2_220_000_000,
        Rate::fit(Span(4), Span(3)).unwrap(),
    );
    let mut gesture = Animator::new(&axe);
    start(
        &mut gesture,
        Slot::Base,
        axe.sequence_named("idle").unwrap(),
        -900_000,
        0,
        Rate::NORMAL,
    );
    start(
        &mut gesture,
        Slot::Base,
        axe.sequence_named("attack_main_anim").unwrap(),
        -500,
        0,
        Rate::NORMAL,
    );
    start(
        &mut gesture,
        Slot::overlay(7).unwrap(),
        axe.sequence_named("berserkers_call").unwrap(),
        -500,
        0,
        Rate::NORMAL,
    );
    let mut frozen = gesture.clone();
    frozen.suspend(GameTime(0)).unwrap();
    let mut packed = Batch::default();
    let actors = [
        (&walk, &pudge, 0),
        (&gesture, &axe, 46),
        (&frozen, &axe, 102),
    ];
    let instances = actors.map(|(animator, _, base)| Instance {
        animator,
        palette: PaletteBase(base),
    });
    packed.update(&instances).unwrap();
    let times = [
        0,
        1,
        49_500,
        99_500,
        149_500,
        199_500,
        333_333,
        749_000,
        1_099_500,
        5_000_000_000,
    ];
    let gpu = compute::Compute::new(
        gpu::SHADER,
        "animate",
        packed.assets(),
        packed.instances(),
        (packed.palette_len() * 48) as u64,
        times.len() as u32,
    );
    for (frame, t) in times.into_iter().enumerate() {
        let at = GameTime(t);
        gpu.run(
            packed.sample(at).unwrap(),
            packed.workgroups(),
            frame as u32,
        );
        let rows = gpu.output::<gpu::Bone>();
        for &(anim, graph, base) in &actors {
            let mut sampler = PoseSampler::new(graph);
            sampler.sample(anim.state(at).unwrap()).unwrap();
            let mut reference = Palette::new(graph).unwrap();
            let palette = reference.solve(sampler.local()).unwrap();
            for (joint, expected) in palette.iter().enumerate() {
                assert_eq!(
                    &rows[base as usize + joint],
                    expected,
                    "frame {frame} palette {base} bone {joint}"
                );
            }
        }
    }
    assert_eq!(gpu.times_ns().len(), times.len());
}
