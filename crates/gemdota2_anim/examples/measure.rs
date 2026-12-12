//! Native CPU workload, independent of display, GPU, transport and the game clock.
//! Run in release mode with DOTA_DIR pointing at game/dota.
#[path = "../tests/support/mod.rs"]
mod support;

use gemdota2_anim::*;
use glam::{Mat4, Vec3};
use std::{hint::black_box, time::Instant};
use support::{Install, hero};

const HEROES: [&str; 10] = [
    "axe",
    "pudge",
    "faceless_void",
    "phoenix",
    "legion_commander",
    "nevermore",
    "abaddon",
    "crystal_maiden",
    "drow_ranger",
    "hoodwink",
];
const CREEPS: usize = 202;
const FRAMES: usize = 1024;

fn memory(field: &str) -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find_map(|s| s.strip_prefix(field))?;
    line.split_ascii_whitespace().next()?.parse().ok()
}

fn report(label: &str, samples: &mut [u64]) {
    samples.sort_unstable();
    let n = samples.len();
    let at = |p: usize| samples[(n * p).div_ceil(100) - 1] as f64 / 1000.;
    println!(
        "{label}  p50 {:.2} us  p99 {:.2} us  max {:.2} us",
        at(50),
        at(99),
        at(100)
    );
}

struct Actor<'a> {
    animator: Animator<'a>,
    activity: ActivityId,
    key: DrawKey,
    skin: BoneMatrices,
    cloth: Option<ClothSim<'a>>,
}

struct Group<'a> {
    graph: &'a SequenceGraph,
    sampler: PoseSampler<'a>,
    actors: Vec<Actor<'a>>,
}

impl<'a> Group<'a> {
    fn new(graph: &'a SequenceGraph, first: usize, count: usize) -> Self {
        let walking = count == 1;
        let activity = graph
            .activity(if walking {
                "ACT_DOTA_RUN"
            } else {
                "ACT_DOTA_IDLE"
            })
            .expect("fixture activity");
        let mut actors = Vec::with_capacity(count);
        for i in first..first + count {
            let mut animator = Animator::new(graph);
            let mut drivers = PoseInputs::new(graph);
            if let Some(turn) = graph.parameter("turn") {
                drivers
                    .set(turn, PoseValue::turn(i as i32 - 5, 10).unwrap())
                    .unwrap();
            }
            animator.set_drivers(GameTime(0), &drivers).unwrap();
            let key = DrawKey {
                match_id: MatchId(7),
                perspective: Perspective(1),
                instance: InstanceId(i as u64),
                occurrence: OccurrenceId(1),
                role: 0,
                path: 0,
                ordinal: 0,
            };
            animator
                .start(
                    Slot::Base,
                    AnimIntent {
                        selection: Selection::Activity(activity, &[]),
                        phase: if walking { Phase::Walk } else { Phase::Rest },
                        key,
                        timing: Timing {
                            at: GameTime(0),
                            age: Age::from_micros(1000 * i as u64).unwrap(),
                            rate: Rate::NORMAL,
                        },
                    },
                )
                .expect("fixture variant");
            actors.push(Actor {
                animator,
                activity,
                key,
                skin: BoneMatrices::new(graph),
                cloth: ClothSim::new(graph),
            });
        }
        Self {
            graph,
            sampler: PoseSampler::new(graph),
            actors,
        }
    }
    fn evaluate(&mut self, at: GameTime) {
        for actor in &mut self.actors {
            while let Some(next) = actor.animator.next_marker().filter(|d| d.at <= at) {
                black_box(actor.animator.fire(next).unwrap());
            }
            self.sampler
                .sample(actor.animator.state(at).unwrap())
                .unwrap();
            actor.skin.solve(self.graph, self.sampler.local()).unwrap();
            black_box(actor.skin.palette());
        }
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "native animation timing probe only"
)]
fn main() {
    let install = Install::open();
    let baseline = memory("VmRSS:");
    let mut graphs = Vec::new();
    let mut read = |model: &str| {
        let bytes = install.bytes(&format!("{model}_c"));
        let resource = heatel::Resource::parse(&bytes).unwrap();
        graphs.push(SequenceGraph::read(&resource).unwrap_or_else(|e| panic!("{model} {e}")));
    };
    for name in HEROES {
        let file = install.hero(name);
        read(hero(&file, name).get("Model").unwrap().as_str().unwrap());
    }
    read("models/creeps/lane_creeps/creep_radiant_melee/radiant_melee.vmdl");
    let mut groups: Vec<_> = graphs
        .iter()
        .enumerate()
        .map(|(i, graph)| Group::new(graph, i, if i == HEROES.len() { CREEPS } else { 1 }))
        .collect();
    let count = |g: &Group<'_>| g.graph.bind_pose().len() * g.actors.len();
    println!(
        "{} bodies, {} bones, {} PHYS nodes, {FRAMES} frames",
        HEROES.len() + CREEPS,
        groups.iter().map(count).sum::<usize>(),
        groups
            .iter()
            .map(|g| g.graph.cloth().map_or(0, Cloth::node_count) * g.actors.len())
            .sum::<usize>()
    );
    let mut selection = [0; FRAMES];
    let mut heroes = [0; FRAMES];
    let mut total = [0; FRAMES];
    let mut cloth = [0; FRAMES];
    let mut poses = [0; FRAMES];
    const WARMUP: usize = 64;
    for frame in 0..FRAMES + WARMUP {
        let at = GameTime(frame as i64 * 1_000_000 / 240);
        let index = frame.saturating_sub(WARMUP);
        let start = Instant::now();
        for group in &groups {
            for actor in &group.actors {
                let key = DrawKey {
                    ordinal: frame as u32,
                    ..actor.key
                };
                black_box(group.graph.select(actor.activity, &[], key).unwrap());
            }
        }
        selection[index] = start.elapsed().as_nanos() as u64;
        let start = Instant::now();
        for group in &mut groups[..HEROES.len()] {
            group.evaluate(at)
        }
        heroes[index] = start.elapsed().as_nanos() as u64;
        for group in &mut groups[HEROES.len()..] {
            group.evaluate(at)
        }
        let solved = Instant::now();
        poses[index] = solved.duration_since(start).as_nanos() as u64;
        let world = Mat4::from_translation(Vec3::new(frame as f32, 0., 0.));
        for group in &mut groups {
            for actor in &mut group.actors {
                if let Some(sim) = &mut actor.cloth {
                    sim.step_animated(
                        at,
                        world,
                        &mut actor.skin,
                        actor.animator.state(at).unwrap(),
                    )
                    .unwrap();
                    black_box(actor.skin.palette());
                }
            }
        }
        let end = Instant::now();
        cloth[index] = end.duration_since(solved).as_nanos() as u64;
        total[index] = end.duration_since(start).as_nanos() as u64;
    }
    report("212 selections (separate)", &mut selection);
    report("10 walk poses + skin", &mut heroes);
    report("212 poses + skin", &mut poses);
    report("cloth", &mut cloth);
    report("frame incl cloth", &mut total);
    println!(
        "process KiB with VPK {baseline:?}, loaded {:?}, peak {:?}",
        memory("VmRSS:"),
        memory("VmHWM:")
    );
    black_box(&groups);
}
