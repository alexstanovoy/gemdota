//! Pose evaluation is a pure function of the graph, drivers and current layers. Reuse
//! one sampler for any number of instances sharing a graph, resetting before each pose.
use crate::{
    Age, AnimState, BoneMatrices, BonePose, Clip, Cycle, Layer, PoseInputs, Sequence,
    SequenceGraph, SequenceId, Slot, Source, Span, Weight,
};

impl SequenceGraph {
    /// A blended duration uses the same active cells and weights as pose sampling.
    pub fn duration(&self, sequence: SequenceId, pose: &PoseInputs) -> Option<Span> {
        if !pose.fits(self) {
            return None;
        }
        let seq = self.sequence(sequence)?;
        let mut micros = 0_u64;
        for sample in seq.grid.samples(pose) {
            let length = match sample.source {
                Source::Clip(id) => self.clip(id)?.duration,
                Source::Sequence(id) => self.duration(id, pose)?,
            };
            micros += u64::from(length.0) * u64::from(sample.weight.bits());
        }
        Some(Span(((micros + 32768) >> 16) as u32))
    }

    /// The bones of the model `elapsed` into one of its sequences, with nothing else playing.
    pub fn pose(&self, sequence: SequenceId, elapsed: Age, looping: bool) -> Option<BoneMatrices> {
        let inputs = PoseInputs::new(self);
        let looping = looping || self.sequence(sequence)?.flags.looping;
        let cycle = elapsed.cycle(self.duration(sequence, &inputs)?, looping);
        let mut sampler = PoseSampler::new(self);
        sampler.layer(sequence, cycle, Weight::ONE, &inputs).ok()?;
        let mut bones = BoneMatrices::new(self);
        bones.solve(self, sampler.local()).ok()?;
        Some(bones)
    }
}

pub struct PoseSampler<'a> {
    graph: &'a SequenceGraph,
    locals: Box<[BonePose]>,
    scratch: Box<[BonePose]>,
}

impl<'a> PoseSampler<'a> {
    pub fn new(graph: &'a SequenceGraph) -> Self {
        let bones = graph.bind_pose();
        Self {
            graph,
            locals: bones.into(),
            scratch: vec![BonePose::IDENTITY; (3 + 2 * graph.depth) * bones.len()]
                .into_boxed_slice(),
        }
    }

    pub fn local(&self) -> &[BonePose] {
        &self.locals
    }

    pub fn reset(&mut self) {
        self.locals.copy_from_slice(self.graph.bind_pose())
    }

    /// Each transitioning arm is evaluated over the same underlying pose. Sequentially
    /// applying two half weights to bind would leave a quarter of the bind pose visible.
    pub fn sample(&mut self, state: AnimState<'_>) -> Result<(), &'static str> {
        if !std::ptr::eq(self.graph, state.graph()) {
            return Err("animation state belongs to another graph");
        }
        self.reset();
        let evaluation = Evaluation {
            graph: self.graph,
            pose: state.drivers(),
        };
        let (under, rest) = self.scratch.split_at_mut(self.locals.len());
        let (arm, scratch) = rest.split_at_mut(self.locals.len());
        for slot in Slot::all() {
            let mut layers = state.layers(slot).peekable();
            let Some(first) = layers.next() else { continue };
            if layers.peek().is_none() {
                evaluation.apply(
                    Source::Sequence(first.sequence),
                    first.cycle,
                    first.weight,
                    &mut self.locals,
                    scratch,
                );
                continue;
            }
            under.copy_from_slice(&self.locals);
            let mut total = 0;
            for layer in std::iter::once(first).chain(layers) {
                arm.copy_from_slice(under);
                evaluation.apply(
                    Source::Sequence(layer.sequence),
                    layer.cycle,
                    Weight::ONE,
                    arm,
                    scratch,
                );
                total += u64::from(layer.weight.bits());
                let w = Weight::ratio(u64::from(layer.weight.bits()), total);
                for (dst, &src) in self.locals.iter_mut().zip(arm.iter()) {
                    *dst = dst.blend(src, w)
                }
            }
            if let Some(weight) = Weight::from_bits(total as u32)
                && weight < Weight::ONE
            {
                for (dst, &base) in self.locals.iter_mut().zip(under.iter()) {
                    *dst = base.blend(*dst, weight)
                }
            }
        }
        Ok(())
    }

    pub fn layer(
        &mut self,
        sequence: SequenceId,
        cycle: Cycle,
        weight: Weight,
        pose: &PoseInputs,
    ) -> Result<(), &'static str> {
        if !pose.fits(self.graph) || self.graph.sequence(sequence).is_none() {
            return Err("pose or sequence outside model graph");
        }
        let sample = Evaluation {
            graph: self.graph,
            pose,
        };
        sample.apply(
            Source::Sequence(sequence),
            cycle,
            weight,
            &mut self.locals,
            &mut self.scratch,
        );
        Ok(())
    }
}

struct Evaluation<'a> {
    graph: &'a SequenceGraph,
    pose: &'a PoseInputs,
}

impl Evaluation<'_> {
    /// Recursion and scratch space are bounded by validate_graph at import.
    fn apply(
        &self,
        target: Source,
        cycle: Cycle,
        weight: Weight,
        output: &mut [BonePose],
        scratch: &mut [BonePose],
    ) {
        if weight == Weight::ZERO {
            return;
        }
        let id = match target {
            Source::Sequence(id) => id,
            Source::Clip(id) => {
                let clip = self.graph.clip(id).expect("validated clip");
                let delta = clip.flags.additive || clip.flags.delta;
                let at = cycle.at(clip.duration);
                for (dst, track) in output.iter_mut().zip(&clip.bones) {
                    let pose = track.sample(at, if delta { BonePose::IDENTITY } else { *dst });
                    *dst = if delta {
                        dst.add_delta(pose, weight)
                    } else {
                        dst.blend(pose, weight)
                    };
                }
                return;
            }
        };
        let sequence = self.graph.sequence(id).expect("validated sequence");
        let (composed, rest) = scratch.split_at_mut(output.len());
        let delta = sequence.flags.delta;
        let base = if sequence.bind_pose {
            self.graph.bind_pose()
        } else {
            &*output
        };
        if delta {
            composed.fill(BonePose::IDENTITY)
        } else {
            composed.copy_from_slice(base)
        }
        self.fetch(sequence, cycle, base, composed, rest);
        for layer in sequence.layers.iter().filter(|l| l.local) {
            self.layer(layer, cycle, Weight::ONE, composed, rest);
        }
        let mask = sequence.mask.and_then(|id| self.graph.mask(id));
        let weight_for = |i: usize| mask.map_or(weight, |mask| weight.product(mask.weights[i]));
        if sequence.flags.worldspace {
            self.blend_world(composed, output, rest, weight_for);
        } else {
            for (i, (dst, &pose)) in output.iter_mut().zip(composed.iter()).enumerate() {
                let w = weight_for(i);
                if w != Weight::ZERO {
                    *dst = if delta {
                        dst.add_delta(pose, w)
                    } else {
                        dst.blend(pose, w)
                    };
                }
            }
        }
        for layer in sequence.layers.iter().filter(|l| !l.local) {
            self.layer(layer, cycle, weight, output, scratch);
        }
    }

    /// Legacy world-space layers blend orientations in the common model frame.
    /// Keep translations local so a parent's rotation preserves joint lengths.
    fn blend_world(
        &self,
        target: &mut [BonePose],
        output: &mut [BonePose],
        scratch: &mut [BonePose],
        weight: impl Fn(usize) -> Weight,
    ) {
        let (from, solved) = scratch.split_at_mut(output.len());
        for (i, bone) in self.graph.rig().bones.iter().enumerate() {
            let parent = |frames: &[BonePose]| {
                bone.parent
                    .map_or(crate::Rotation::IDENTITY, |p| frames[p].rotation)
            };
            let parent_rotation = parent(solved);
            let w = weight(i);
            let original = output[i];
            from[i].rotation = parent(from).compose(original.rotation);
            target[i].rotation = parent(target).compose(target[i].rotation);
            if w == Weight::ZERO {
                solved[i].rotation = parent_rotation.compose(original.rotation);
                continue;
            }
            let world = from[i].rotation.blend(target[i].rotation, w);
            solved[i].rotation = world;
            let mut local = target[i];
            local.rotation = original.rotation;
            output[i] = original.blend(local, w);
            output[i].rotation = parent_rotation.conjugate().compose(world);
        }
    }

    fn fetch(
        &self,
        sequence: &Sequence,
        cycle: Cycle,
        base: &[BonePose],
        composed: &mut [BonePose],
        scratch: &mut [BonePose],
    ) {
        let mut total = 0;
        for sample in sequence.grid.samples(self.pose) {
            total += u64::from(sample.weight.bits());
            let blend = Weight::ratio(u64::from(sample.weight.bits()), total);
            match sample.source {
                Source::Clip(id) => {
                    let clip = self.graph.clip(id).expect("validated grid clip");
                    fetch_clip(clip, cycle, sequence.flags.delta, base, composed, blend);
                }
                Source::Sequence(id) => {
                    let (child, rest) = scratch.split_at_mut(base.len());
                    if sequence.flags.delta {
                        child.fill(BonePose::IDENTITY)
                    } else {
                        child.copy_from_slice(base)
                    }
                    self.apply(Source::Sequence(id), cycle, Weight::ONE, child, rest);
                    for (dst, &src) in composed.iter_mut().zip(child.iter()) {
                        *dst = dst.blend(src, blend);
                    }
                }
            }
        }
    }

    fn layer(
        &self,
        layer: &Layer,
        parent: Cycle,
        weight: Weight,
        dst: &mut [BonePose],
        scratch: &mut [BonePose],
    ) {
        let driver = layer.parameter.and_then(|p| self.pose.get(p));
        let (envelope, cycle) = layer.envelope.sample(parent, driver);
        self.apply(layer.target, cycle, weight.product(envelope), dst, scratch);
    }
}

fn fetch_clip(
    clip: &Clip,
    cycle: Cycle,
    delta: bool,
    base: &[BonePose],
    composed: &mut [BonePose],
    weight: Weight,
) {
    let at = cycle.at(clip.duration);
    for ((dst, &base), track) in composed.iter_mut().zip(base).zip(&clip.bones) {
        let fallback = if delta { BonePose::IDENTITY } else { base };
        let pose = track.sample(at, fallback);
        *dst = dst.blend(pose, weight);
    }
}
