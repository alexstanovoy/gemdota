use crate::support::hero;
use gemdota2_anim::{
    gpu::{Batch, Error, Instance, Palette, PaletteBase},
    *,
};

fn installed(name: &str) -> SequenceGraph {
    let install = crate::shared_install();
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
fn a_batch_tells_what_its_instances_play_from_what_they_played_before() {
    let [pudge, axe] = ["pudge", "axe"].map(installed);
    let players = [
        start(&pudge, "pudge_walkN_anim"),
        start(&axe, "idle"),
        start(&axe, "idle"),
    ];
    let instance = |unit: usize| Instance {
        animator: &players[unit],
        palette: PaletteBase(unit as u32 * 128),
    };
    let mut kept = Batch::default();
    for units in [&[0, 1][..], &[1, 2], &[0], &[0, 1, 2]] {
        let instances: Vec<_> = units.iter().map(|&unit| instance(unit)).collect();
        let mut fresh = Batch::default();
        fresh.update(&instances).unwrap();
        kept.update(&instances).unwrap();
        assert_eq!(kept.live_words(), fresh.assets().len(), "{units:?}");
        assert_eq!(fresh.live_words(), fresh.assets().len(), "{units:?}");
    }
}

/// The acorn Hoodwink carries is hidden 47,177 units away, farther than a shader counts.
#[test]
fn a_bone_hidden_farther_than_a_shader_counts_is_posed_out_of_sight() {
    const OUT_OF_SIGHT: i32 = 8000 << 16;
    let graph = installed("hoodwink");
    let hiding = graph.sequence_named("mouse_acorn").unwrap();
    let mut palette = Palette::new(&graph).unwrap();
    let mut sampler = PoseSampler::new(&graph);
    let inputs = PoseInputs::new(&graph);
    let far = |bone: &gpu::Bone| bone.iter().any(|row| row[3].abs() > OUT_OF_SIGHT);
    let hidden = (0..64).filter(|step| {
        sampler.reset();
        let at = Cycle::fraction(step << 26);
        sampler.layer(hiding, at, Weight::ONE, &inputs).unwrap();
        palette.solve(sampler.local()).expect("a pose in range");
        palette.model().iter().any(far)
    });
    assert_ne!(hidden.count(), 0, "nothing is hidden");

    let animator = start(&graph, "mouse_acorn");
    let mut page = Batch::default();
    page.update(&[Instance {
        animator: &animator,
        palette: PaletteBase(0),
    }])
    .unwrap();
    assert_eq!((page.workgroups(), page.refused()), (1, &[][..]));
}

#[test]
fn a_unit_that_cannot_be_posed_leaves_the_others_theirs() {
    let [pudge, axe] = ["pudge", "axe"].map(installed);
    let mut held_too_long = start(&axe, "idle");
    held_too_long.suspend(GameTime(1 << 48)).unwrap();
    let walking = start(&pudge, "pudge_walkN_anim");
    let [refused, posed] = [&held_too_long, &walking].map(|animator| Instance {
        animator,
        palette: PaletteBase(if std::ptr::eq(animator, &walking) {
            200
        } else {
            0
        }),
    });
    let mut both = Batch::default();
    both.update(&[refused, posed]).unwrap();
    let refusal = gpu::Refusal {
        instance: 0,
        error: Error::Range,
    };
    assert_eq!(both.refused(), [refusal]);
    assert_eq!(both.workgroups(), 1);
    assert_eq!(both.palette_len(), 246);
    assert!(both.sample(GameTime(0)).is_ok());

    both.update(&[refused]).unwrap();
    assert_eq!((both.refused(), both.workgroups()), (&[refusal][..], 0));
    both.update(&[posed]).unwrap();
    assert_eq!((both.refused(), both.workgroups()), (&[][..], 1));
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

#[test]
fn sequence_graph_read_lazy_is_bit_exact_with_eager_read() {
    let install = crate::shared_install();
    for (name, sequence) in [
        ("pudge", "pudge_walkN_anim"),
        ("axe", "idle"),
        ("nevermore", "idle"),
    ] {
        let file = install.hero(name);
        let path = hero(&file, name).get("Model").unwrap().as_str().unwrap();
        let bytes = install.bytes(&format!("{path}_c"));
        let resource = heatel::Resource::parse(&bytes).unwrap();
        let eager = SequenceGraph::read(&resource).unwrap();
        let lazy = SequenceGraph::read_lazy(&resource).unwrap();

        assert_eq!(lazy.sequence_count(), eager.sequence_count(), "{name}");
        assert_eq!(lazy.clip_count(), eager.clip_count(), "{name}");
        assert_eq!(lazy.mask_count(), eager.mask_count(), "{name}");
        assert_eq!(lazy.bind_pose(), eager.bind_pose(), "{name}");

        // Sample an animated sequence via both GPU batch upload and CPU PoseSampler BEFORE
        // touching any other clips (proves selective lazy decode matches eager bit-for-bit).
        let eager_anim = start(&eager, sequence);
        let lazy_anim = start(&lazy, sequence);
        let mut eager_batch = Batch::default();
        let mut lazy_batch = Batch::default();
        eager_batch
            .update(&[Instance {
                animator: &eager_anim,
                palette: PaletteBase(0),
            }])
            .unwrap();
        lazy_batch
            .update(&[Instance {
                animator: &lazy_anim,
                palette: PaletteBase(0),
            }])
            .unwrap();
        assert_eq!(
            lazy_batch.assets(),
            eager_batch.assets(),
            "{name} gpu assets"
        );

        let mut eager_sampler = PoseSampler::new(&eager);
        let mut lazy_sampler = PoseSampler::new(&lazy);
        for at in [
            GameTime(-100_000),
            GameTime(-50_000),
            GameTime(0),
            GameTime(250_000),
        ] {
            eager_sampler
                .sample(eager_anim.state(at).expect("eager anim state"))
                .unwrap();
            lazy_sampler
                .sample(lazy_anim.state(at).expect("lazy anim state"))
                .unwrap();
            assert_eq!(
                lazy_sampler.local(),
                eager_sampler.local(),
                "{name} pose @{at:?}"
            );
        }

        // Decode all remaining clips in reverse order and assert metadata & track counts match.
        let clip_ids: Vec<ClipId> = eager.clips().map(|(id, _)| id).collect();
        assert_eq!(clip_ids.len(), eager.clip_count(), "{name} clip count");
        for id in clip_ids.into_iter().rev() {
            let e = eager.clip(id).expect("eager clip");
            let l = lazy.clip(id).expect("lazy clip");
            assert_eq!(l.name, e.name, "{name} clip {id:?} name");
            assert_eq!(l.frames, e.frames, "{name} clip {id:?} frames");
            assert_eq!(l.flags, e.flags, "{name} clip {id:?} flags");
            assert_eq!(l.duration, e.duration, "{name} clip {id:?} duration");
            assert_eq!(l.bones.len(), e.bones.len(), "{name} clip {id:?} bones");
            assert_eq!(l.morphs.len(), e.morphs.len(), "{name} clip {id:?} morphs");
        }
    }
}
