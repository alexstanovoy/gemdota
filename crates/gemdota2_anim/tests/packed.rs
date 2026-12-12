mod support;
use gemdota2_anim::{
    gpu::{Batch, Error, Instance, Palette, PaletteBase},
    *,
};
use support::{Install, hero};

fn installed(name: &str) -> SequenceGraph {
    let install = Install::open();
    let file = install.hero(name);
    let path = hero(&file, name).get("Model").unwrap().as_str().unwrap();
    let bytes = install.bytes(&format!("{path}_c"));
    SequenceGraph::read(&heatel::Resource::parse(&bytes).unwrap()).unwrap()
}

fn start<'a>(graph: &'a SequenceGraph, sequence: &str) -> Animator<'a> {
    let mut animator = Animator::new(graph);
    let intent = AnimIntent {
        selection: Selection::Named(graph.sequence_named(sequence).unwrap()),
        phase: Phase::Walk,
        key: DrawKey {
            match_id: MatchId(42),
            perspective: Perspective(1),
            instance: InstanceId(1),
            occurrence: OccurrenceId(1),
            role: 0,
            path: 0,
            ordinal: 0,
        },
        timing: Timing {
            at: GameTime(-100_000),
            age: Age::ZERO,
            rate: Rate::NORMAL,
        },
    };
    animator.start(Slot::Base, intent).unwrap();
    animator
}

#[test]
fn animation_uploads_share_clips_and_refuse_overlapping_palette_ranges() {
    let graph = installed("pudge");
    let animator = start(&graph, "pudge_walkN_anim");
    let instance = |i| Instance {
        animator: &animator,
        palette: PaletteBase(i),
    };
    let mut page = Batch::default();
    page.update(&[instance(1)]).unwrap();
    assert_eq!(page.sample(GameTime(-100001)), Err(Error::Stale));
    assert_eq!(
        page.sample(GameTime(-1)).unwrap(),
        [u32::MAX, u32::MAX, 1, 1]
    );
    let bytes = page.assets().len();
    page.update(&[instance(1), instance(47)]).unwrap();
    assert_eq!(page.assets().len(), bytes);
    assert_eq!(page.palette_len(), 93);
    assert_eq!(page.workgroups(), 2);
    assert_eq!(
        page.update(&[instance(1), instance(46)]),
        Err(Error::Overlap)
    );
    assert_eq!(page.sample(GameTime(0)), Err(Error::Empty));
    assert!(page.instances().is_empty());
    let mut palette = Palette::new(&graph).unwrap();
    assert_eq!(size_of::<gpu::Bone>(), 48);
    assert_eq!(palette.solve(graph.bind_pose()).unwrap().len(), 46);
}

#[test]
fn palette_width_refusal_never_truncates_wide_keys() {
    let graph = installed("hoodwink");
    let animator = start(&graph, "mouse_acorn");
    let mut page = Batch::default();
    assert_eq!(
        page.update(&[Instance {
            animator: &animator,
            palette: PaletteBase(0)
        }]),
        Err(Error::Range)
    );
    assert_eq!(page.workgroups(), 0);
}

#[test]
fn time_uniform_refuses_unwrapped_age_overflow_and_accepts_a_suspended_cursor() {
    let graph = installed("axe");
    let mut animator = start(&graph, "idle");
    let mut batch = Batch::default();
    let maximum = GameTime(((1i64 << 48) - 1) - 100_000);
    let after = GameTime(maximum.0 + 1);
    batch
        .update(&[Instance {
            animator: &animator,
            palette: PaletteBase(0),
        }])
        .unwrap();
    assert!(batch.sample(maximum).is_ok());
    assert_eq!(batch.sample(after), Err(Error::Range));
    animator.suspend(GameTime(0)).unwrap();
    batch
        .update(&[Instance {
            animator: &animator,
            palette: PaletteBase(0),
        }])
        .unwrap();
    assert!(batch.sample(after).is_ok());
}
