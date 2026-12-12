//! Fixed 5v5 action segment plus two mixed creep waves. GPU pass timestamps
//! exclude upload, pipeline construction, verification readback and rendering.
#[path = "../tests/support/compute.rs"]
mod compute;
#[path = "../tests/support/mod.rs"]
mod support;
use gemdota2_anim::{
    gpu::{Batch, Instance, Palette, PaletteBase},
    *,
};
use support::{Install, hero};

const HEROES: [(&str, &str); 10] = [
    ("axe", "ACT_DOTA_OVERRIDE_ABILITY_1"),
    ("pudge", "ACT_DOTA_ATTACK"),
    ("faceless_void", "ACT_DOTA_CAST_ABILITY_4"),
    ("phoenix", "ACT_DOTA_CAST_ABILITY_5"),
    ("legion_commander", "ACT_DOTA_CAST_ABILITY_4"),
    ("nevermore", "ACT_DOTA_RAZE_1"),
    ("abaddon", "ACT_DOTA_ATTACK"),
    ("crystal_maiden", "ACT_DOTA_ATTACK"),
    ("drow_ranger", "ACT_DOTA_ATTACK"),
    ("hoodwink", "ACT_DOTA_ATTACK"),
];
const WAVES: [&str; 2] = [
    "models/creeps/lane_creeps/creep_radiant_melee/radiant_melee.vmdl",
    "models/creeps/lane_creeps/creep_bad_ranged/lane_dire_ranged.vmdl",
];
const SIZE: usize = 105;
const FRAMES: u32 = 240;
const WARM: u32 = 24;

fn graphs() -> Vec<SequenceGraph> {
    let install = Install::open();
    let read = |path: &str| {
        let bytes = install.bytes(&format!("{path}_c"));
        SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap()).unwrap()
    };
    HEROES
        .iter()
        .map(|(name, _)| {
            let script = install.hero(name);
            read(hero(&script, name).get("Model").unwrap().as_str().unwrap())
        })
        .chain(WAVES.map(read))
        .collect()
}

fn actor(graph: &SequenceGraph, index: usize) -> Animator<'_> {
    let mut player = Animator::new(graph);
    let mut drivers = PoseInputs::new(graph);
    if let Some(turn) = graph.parameter("turn") {
        drivers
            .set(turn, PoseValue::turn((index % 9) as i32 - 4, 5).unwrap())
            .unwrap();
    }
    player.set_drivers(GameTime(0), &drivers).unwrap();
    let intent = |name: &str, phase, age, rate| AnimIntent {
        selection: Selection::Activity(
            graph
                .activity(name)
                .unwrap_or_else(|| panic!("actor {index} needs {name}")),
            &[],
        ),
        phase,
        key: DrawKey {
            match_id: MatchId(712),
            perspective: Perspective(1),
            instance: InstanceId(index as u64),
            occurrence: OccurrenceId(u64::from(age == 0)),
            role: 0,
            path: 0,
            ordinal: 0,
        },
        timing: Timing {
            at: GameTime(0),
            age: Age::from_micros(age).unwrap(),
            rate,
        },
    };
    let attack = HEROES
        .get(index)
        .map(|&(_, name)| name)
        .or_else(|| index.is_multiple_of(4).then_some("ACT_DOTA_ATTACK"));
    let walking = attack.is_none() || index < HEROES.len();
    if walking {
        player
            .start(
                Slot::Base,
                intent(
                    "ACT_DOTA_RUN",
                    Phase::Walk,
                    index as u64 * 3179 + 1,
                    Rate::NORMAL,
                ),
            )
            .unwrap();
    }
    if let Some(activity) = attack {
        let overlay = index == 0 || index == 5;
        let phase = if activity == "ACT_DOTA_ATTACK" {
            Phase::Attack
        } else {
            Phase::Cast
        };
        let slot = if overlay {
            Slot::overlay(0).unwrap()
        } else {
            Slot::Base
        };
        player
            .start(
                slot,
                intent(
                    activity,
                    phase,
                    0,
                    Rate::fit(Span(8 + index as u32 % 5), Span(10)).unwrap(),
                ),
            )
            .unwrap();
    }
    player
}

fn main() {
    let graphs = graphs();
    let actors: Vec<_> = (0..HEROES.len() + SIZE * WAVES.len())
        .map(|i| {
            let index = if i < HEROES.len() {
                i
            } else {
                HEROES.len() + (i - HEROES.len()) / SIZE
            };
            (&graphs[index], actor(&graphs[index], i))
        })
        .collect();
    let mut offset = 0;
    let instances: Vec<_> = actors
        .iter()
        .map(|(graph, animator)| {
            let palette = PaletteBase(offset);
            offset += graph.bind_pose().len() as u32;
            Instance { animator, palette }
        })
        .collect();
    let mut batch = Batch::default();
    batch.update(&instances).unwrap();
    let bytes = batch.palette_len() * size_of::<gpu::Bone>();
    println!(
        "actors {} bones {} assets {} B state {} B palette {} B",
        batch.workgroups(),
        batch.palette_len(),
        size_of_val(batch.assets()),
        size_of_val(batch.instances()),
        bytes
    );
    let device = compute::Compute::new(
        gpu::SHADER,
        "animate",
        batch.assets(),
        batch.instances(),
        bytes as u64,
        FRAMES + WARM,
    );
    let mut max_delta = 0;
    let mut verified = 0;
    for frame in 0..FRAMES + WARM {
        let t = frame.saturating_sub(WARM);
        let time = GameTime(i64::from(t) * 1_000_000 / 240);
        device.run(batch.sample(time).unwrap(), batch.workgroups(), frame);
        if frame >= WARM && [0, 13, 36, 75, 126, 199, 239].contains(&t) {
            let output = device.output::<gpu::Bone>();
            for (i, (graph, animator)) in actors.iter().enumerate() {
                let mut sampler = PoseSampler::new(graph);
                sampler.sample(animator.state(time).unwrap()).unwrap();
                let mut cpu = Palette::new(graph).unwrap();
                let expected = cpu.solve(sampler.local()).unwrap();
                let base = instances[i].palette.0 as usize;
                for (joint, (a, b)) in expected.iter().zip(&output[base..]).enumerate() {
                    if cfg!(feature = "deterministic-render") {
                        assert_eq!(a, b, "sample {t} instance {i} joint {joint}");
                    }
                    for (x, y) in a.as_flattened().iter().zip(b.as_flattened()) {
                        max_delta = max_delta.max(x.abs_diff(*y));
                    }
                    verified += 1;
                }
            }
        }
    }
    let mut times = device.times_ns();
    let measured = &mut times[WARM as usize..];
    measured.sort_unstable();
    println!(
        "deterministic {} frames {} median {} ns p99 {} ns max {} ns. Verified {verified} matrices, max difference {max_delta} Q16 units",
        cfg!(feature = "deterministic-render"),
        FRAMES,
        measured[119],
        measured[237],
        measured[239]
    );
}
