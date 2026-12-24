//! Compiled model graph. Table indices and auto-layer order are those of the model.
use crate::{
    BlendGrid, DecodeError, Envelope, Parameter, PoseValue, Span, Weight, activity::Activities,
};
use heatel::{
    Resource,
    anim::{self, AnimationSet, SequenceFlags},
    kv3::Value,
    model::ModelRig,
};
use std::{
    collections::BTreeSet,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

macro_rules! model_id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub struct $name(pub(crate) usize);
        impl $name {
            pub const fn index(self) -> usize {
                self.0
            }
        }
    };
}

model_id!(BoneId);
model_id!(SequenceId);
model_id!(ClipId);
model_id!(ParameterId);
model_id!(MaskId);
model_id!(AttachmentId);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Sequence(SequenceId),
    Clip(ClipId),
}

#[derive(Debug, PartialEq, Eq)]
pub struct BoneMask {
    pub name: String,
    pub weights: Box<[Weight]>,
    pub morphs: Box<[(String, Weight)]>,
    pub default_morph: Weight,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Layer {
    pub target: Source,
    pub parameter: Option<ParameterId>,
    pub envelope: Envelope,
    pub local: bool,
    pub post: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Sequence {
    pub name: String,
    pub flags: SequenceFlags,
    pub fade_in: Option<Span>,
    pub fade_out: Option<Span>,
    pub mask: Option<MaskId>,
    pub grid: BlendGrid,
    pub layers: Box<[Layer]>,
    pub bind_pose: bool,
}

/// Times are quantized once from frame numbers. Payload includes spans, stop flags and tags.
#[derive(Debug, PartialEq)]
pub struct Marker {
    pub at: Span,
    pub end: Option<Span>,
    pub event: anim::AnimEvent,
    pub suppress_constant: Option<bool>,
}

/// A particle system an animation starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParticleCue<'a> {
    /// The system's resource name.
    pub system: &'a str,
    pub placement: CuePlacement<'a>,
    /// It ends when the sequence does, `at_once` without fading out.
    pub ends_with_sequence: bool,
    pub at_once: bool,
}

/// What puts the control points of a cued particle system in their places.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CuePlacement<'a> {
    /// The system's own configuration of this name.
    Config(&'a str),
    /// The animation itself, for control point 0 and maybe for 1.
    Points(CuePoint<'a>, Option<CuePoint<'a>>),
}

/// How an animation attaches a control point to its unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CuePoint<'a> {
    /// Dota's name for it (`point_follow`).
    pub attach_type: Option<&'a str>,
    pub attachment: Option<&'a str>,
}

impl<'a> ParticleCue<'a> {
    fn of(event: &'a anim::AnimEvent) -> Option<Self> {
        match &event.data {
            anim::EventData::Particle {
                particle,
                config,
                stop_on_seq_change,
                stop_immediately,
                ..
            } => Some(Self {
                system: particle,
                placement: CuePlacement::Config(config),
                ends_with_sequence: *stop_on_seq_change,
                at_once: *stop_immediately,
            }),
            anim::EventData::Other(Some(event_data))
                if event.name == "AE_CL_CREATE_PARTICLE_EFFECT" =>
            {
                Self::placed_by_event(event_data)
            }
            _ => None,
        }
    }

    fn placed_by_event(event_data: &'a Value) -> Option<Self> {
        let text = |key| {
            let text = event_data.get(key).and_then(Value::as_str);
            text.filter(|text| !text.is_empty())
        };
        let flag = |key| event_data.get(key).and_then(Value::as_bool) == Some(true);
        let origin = CuePoint {
            attach_type: text("attachment_type"),
            attachment: text("attachment_point"),
        };
        let second = text("attachment_point_cp1").map(|attachment| CuePoint {
            attach_type: text("attachment_type_cp1"),
            attachment: Some(attachment),
        });
        Some(Self {
            system: text("name")?,
            placement: CuePlacement::Points(origin, second),
            ends_with_sequence: flag("stop_on_seq_change"),
            at_once: flag("stop_immediately"),
        })
    }
}

impl Marker {
    /// The particle system this marker starts, if that is what it does.
    #[must_use]
    pub fn particle(&self) -> Option<ParticleCue<'_>> {
        ParticleCue::of(&self.event)
    }
}

#[derive(Debug, PartialEq)]
pub struct Clip {
    pub name: String,
    pub frames: u32,
    pub flags: anim::AnimationFlags,
    pub duration: Span,
    pub markers: Box<[Marker]>,
    pub ground_speed: Option<crate::Speed>,
    pub bones: Box<[crate::BoneTrack]>,
    pub morphs: Box<[crate::MorphTrack]>,
}

enum ClipSlot {
    Ready(Clip),
    Lazy(OnceLock<Option<Clip>>),
}

struct LazyDecodeState {
    set: AnimationSet,
    remaining_budget: usize,
}

pub struct SequenceGraph {
    pub(crate) activities: Activities,
    pub(crate) rig: ModelRig,
    pub(crate) skeleton: crate::skeleton::Skeleton,
    pub(crate) cloth: Option<crate::Cloth>,
    sequences: Vec<Sequence>,
    clips: Vec<ClipSlot>,
    lazy: Option<Mutex<LazyDecodeState>>,
    /// How each clip is moved once it is decoded.
    moves: Vec<(usize, crate::BonePose)>,
    lazy_decode_errors: AtomicU32,
    /// The particle systems each clip starts, known before its tracks are decoded.
    clip_particles: Vec<Box<[String]>>,
    masks: Vec<BoneMask>,
    parameters: Vec<Parameter>,
    pub(crate) depth: usize,
}

impl SequenceGraph {
    /// Compile a VMDL in Source space, decoding every animation clip upfront.
    /// No filesystem, asset lookup or renderer required.
    pub fn read(resource: &Resource) -> Result<Self, DecodeError> {
        Self::read_inner(resource, false)
    }

    /// Compile a VMDL in Source space, deferring individual animation clip decoding until first
    /// access via [`SequenceGraph::clip`]. Decoded clips are bit-identical to [`SequenceGraph::read`].
    pub fn read_lazy(resource: &Resource) -> Result<Self, DecodeError> {
        Self::read_inner(resource, true)
    }

    fn read_inner(resource: &Resource, lazy_clips: bool) -> Result<Self, DecodeError> {
        let rig = ModelRig::read(resource).map_err(|e| DecodeError::Resource(e.to_string()))?;
        let mut set =
            AnimationSet::read(resource).map_err(|e| DecodeError::Resource(e.to_string()))?;
        if rig.bones.len() > 512
            || rig.bones.len() != set.bones().len()
                && (!set.clips.is_empty() || !set.sequences.is_empty())
        {
            return Err(DecodeError::InvalidFormat(
                "invalid animation skeleton size",
            ));
        }
        if rig
            .bones
            .iter()
            .enumerate()
            .any(|(i, b)| b.parent.is_some_and(|p| p >= i))
        {
            return Err(DecodeError::InvalidFormat(
                "animation parent must precede its child",
            ));
        }
        let parameters = set
            .pose_parameters
            .iter()
            .map(Parameter::read)
            .collect::<Result<Vec<_>, _>>()?;
        let masks = set
            .bone_masks
            .iter()
            .map(|m| mask(&set, m))
            .collect::<Result<Vec<_>, _>>()?;
        let mut activities = Activities::default();
        let mut sequences = Vec::with_capacity(set.sequences.len());
        for row in &set.sequences {
            let sequence = sequence(&set, row, &parameters)
                .map_err(|e| DecodeError::scoped(format!("sequence {}", row.name), e))?;
            activities.insert(SequenceId(sequences.len()), &row.activity_entries)?;
            sequences.push(sequence);
        }
        let depth = validate_graph(&sequences, &set.clips)?;
        let clip_particles = set
            .clips
            .iter()
            .map(|clip| {
                let cues = clip.events.iter().filter_map(ParticleCue::of);
                cues.map(|cue| cue.system.to_owned()).collect()
            })
            .collect();
        let (clips, lazy) = if lazy_clips {
            let count = set.clips.len();
            let slots = (0..count)
                .map(|_| ClipSlot::Lazy(OnceLock::new()))
                .collect();
            let lazy = if count == 0 {
                None
            } else {
                set.sequences.clear();
                set.sequences.shrink_to_fit();
                set.references.clear();
                set.references.shrink_to_fit();
                set.pose_parameters.clear();
                set.pose_parameters.shrink_to_fit();
                set.bone_references.clear();
                set.bone_references.shrink_to_fit();
                set.bone_masks.clear();
                set.bone_masks.shrink_to_fit();
                set.bone_scale_sets.clear();
                set.bone_scale_sets.shrink_to_fit();
                Some(Mutex::new(LazyDecodeState {
                    set,
                    remaining_budget: crate::clip::MAX_TRACK_BYTES,
                }))
            };
            (slots, lazy)
        } else {
            let mut clips = Vec::with_capacity(set.clips.len());
            let mut budget = crate::clip::MAX_TRACK_BYTES;
            for index in 0..set.clips.len() {
                let tracks = set.decode_clip(index).map_err(|e| {
                    DecodeError::scoped(
                        format!("clip {index}"),
                        DecodeError::Resource(e.to_string()),
                    )
                })?;
                clips.push(ClipSlot::Ready(
                    Clip::decode(&mut set.clips[index], tracks, &mut budget)
                        .map_err(|e| DecodeError::scoped(format!("clip {index}"), e))?,
                ));
            }
            (clips, None)
        };
        Ok(Self {
            activities,
            cloth: crate::Cloth::read(resource, &rig)?,
            skeleton: crate::skeleton::Skeleton::new(&rig)?,
            rig,
            sequences,
            clips,
            lazy,
            moves: Vec::new(),
            lazy_decode_errors: AtomicU32::new(0),
            clip_particles,
            masks,
            parameters,
            depth,
        })
    }

    fn decode_lazy_clip(&self, index: usize) -> Option<Clip> {
        let Some(mutex) = self.lazy.as_ref() else {
            self.lazy_decode_errors.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let Ok(mut state) = mutex.lock() else {
            self.lazy_decode_errors.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        let Ok(tracks) = state.set.decode_clip(index) else {
            self.lazy_decode_errors.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        // Enforce BOTH a per-clip cap (32 MiB) and an aggregate graph cap (256 MiB) matching
        // eager `SequenceGraph::read` so malformed packs cannot exhaust memory across many clips.
        let start_budget = state
            .remaining_budget
            .min(crate::clip::MAX_CLIP_TRACK_BYTES);
        let mut clip_budget = start_budget;
        match Clip::decode(&mut state.set.clips[index], tracks, &mut clip_budget) {
            Ok(mut clip) => {
                clip.carry(&self.moves);
                let spent = start_budget.saturating_sub(clip_budget);
                state.remaining_budget = state.remaining_budget.saturating_sub(spent);
                Some(clip)
            }
            Err(_) => {
                self.lazy_decode_errors.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    /// Have a soft body rest as [`SequenceGraph::settled`] tells, in whatever it plays. To be done
    /// once, before anything is played.
    pub fn settle(&mut self, moves: Vec<(usize, crate::BonePose)>) -> Result<(), DecodeError> {
        for &(bone, moved) in &moves {
            let bind = self.skeleton.bind.get_mut(bone);
            let bind = bind.ok_or(DecodeError::InvalidFormat("a settled bone out of range"))?;
            *bind = moved.before(*bind);
        }
        for slot in &mut self.clips {
            if let ClipSlot::Ready(clip) = slot {
                clip.carry(&moves);
            }
        }
        self.moves = moves;
        Ok(())
    }

    /// Count of lazy clip decodes that failed (corrupt clip, budget overflow, or poisoned lock).
    #[must_use]
    pub fn lazy_decode_errors(&self) -> u32 {
        self.lazy_decode_errors.load(Ordering::Relaxed)
    }

    /// The particle systems an activity's animations may start, whichever modifiers pick them.
    /// Decodes no clip.
    #[must_use]
    pub fn activity_particles(&self, activity: crate::ActivityId) -> BTreeSet<&str> {
        let variants = self.variants(activity).unwrap_or_default();
        let sequences = variants.iter().map(|variant| variant.sequence);
        let mut pending: Vec<_> = sequences.map(Source::Sequence).collect();
        let mut particles = BTreeSet::new();
        // The graph has no cycles and a bounded expansion, both checked as it was read.
        while let Some(source) = pending.pop() {
            match source {
                Source::Clip(id) => {
                    particles.extend(self.clip_particles[id.0].iter().map(String::as_str));
                }
                Source::Sequence(id) => {
                    let sequence = &self.sequences[id.0];
                    pending.extend_from_slice(sequence.grid.cells());
                    pending.extend(sequence.layers.iter().map(|layer| layer.target));
                }
            }
        }
        particles
    }

    pub fn sequence_count(&self) -> usize {
        self.sequences.len()
    }
    pub fn clip_count(&self) -> usize {
        self.clips.len()
    }
    pub fn mask_count(&self) -> usize {
        self.masks.len()
    }
    pub fn sequences(&self) -> impl ExactSizeIterator<Item = (SequenceId, &Sequence)> {
        self.sequences
            .iter()
            .enumerate()
            .map(|(i, s)| (SequenceId(i), s))
    }
    pub fn clips(&self) -> impl Iterator<Item = (ClipId, &Clip)> {
        (0..self.clips.len()).filter_map(|i| {
            let id = ClipId(i);
            self.clip(id).map(|clip| (id, clip))
        })
    }
    pub fn sequence(&self, id: SequenceId) -> Option<&Sequence> {
        self.sequences.get(id.0)
    }
    pub fn clip(&self, id: ClipId) -> Option<&Clip> {
        match self.clips.get(id.0)? {
            ClipSlot::Ready(clip) => Some(clip),
            ClipSlot::Lazy(cell) => cell.get_or_init(|| self.decode_lazy_clip(id.0)).as_ref(),
        }
    }
    pub fn mask(&self, id: MaskId) -> Option<&BoneMask> {
        self.masks.get(id.0)
    }
    pub fn masks(&self) -> &[BoneMask] {
        &self.masks
    }
    pub fn parameters(&self) -> &[Parameter] {
        &self.parameters
    }
    pub fn parameter(&self, name: &str) -> Option<ParameterId> {
        self.parameters
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(name))
            .map(ParameterId)
    }
    pub fn sequence_named(&self, name: &str) -> Option<SequenceId> {
        self.sequences
            .iter()
            .position(|s| s.name.eq_ignore_ascii_case(name))
            .map(SequenceId)
    }
    pub fn rig(&self) -> &ModelRig {
        &self.rig
    }
    pub fn bone(&self, name: &str) -> Option<BoneId> {
        self.rig
            .bones
            .iter()
            .position(|b| b.name.eq_ignore_ascii_case(name))
            .map(BoneId)
    }
    pub fn attachment(&self, name: &str) -> Option<AttachmentId> {
        self.rig
            .attachments
            .iter()
            .position(|a| a.name.eq_ignore_ascii_case(name))
            .map(AttachmentId)
    }
}

fn mask(set: &AnimationSet, mask: &anim::BoneMask) -> Result<BoneMask, DecodeError> {
    let mut named = vec![None; set.bones().len()];
    for &(reference, value) in &mask.bones {
        let bone = set
            .bone_references
            .get(reference)
            .ok_or(DecodeError::InvalidFormat("invalid local mask bone"))?;
        if let Some(index) = bone.bone {
            named[index] = Some(Weight::import(value)?);
        }
    }
    // The empty default list covers the whole body. Sparse lists inherit down the tree.
    let mut weights = vec![Weight::ONE; named.len()];
    if !mask.bones.is_empty() {
        for (i, bone) in set.bones().iter().enumerate() {
            weights[i] =
                named[i].unwrap_or_else(|| bone.parent.map_or(Weight::ZERO, |p| weights[p]));
        }
    }
    let morphs = mask
        .morphs
        .iter()
        .map(|(key, w)| Ok((key.clone(), Weight::import(*w)?)))
        .collect::<Result<_, DecodeError>>()?;
    Ok(BoneMask {
        name: mask.name.clone(),
        weights: weights.into(),
        morphs,
        default_morph: Weight::import(mask.default_morph_weight)?,
    })
}

fn resolve(set: &AnimationSet, index: Option<usize>, layer: bool) -> Result<Source, DecodeError> {
    let reference = index
        .and_then(|i| set.references.get(i))
        .ok_or(DecodeError::InvalidFormat("missing sequence reference"))?;
    let seq = reference.sequence.map(|i| Source::Sequence(SequenceId(i)));
    let clip = reference.clip.map(|i| Source::Clip(ClipId(i)));
    // Most names denote both. Fetching a clip through its sequence would recurse forever.
    if layer { seq.or(clip) } else { clip.or(seq) }.ok_or_else(|| {
        DecodeError::UnresolvedReference {
            name: reference.name.clone(),
        }
    })
}

fn layer(set: &AnimationSet, row: &anim::AutoLayer) -> Result<Layer, DecodeError> {
    let f = row.flags;
    if f.fetch_frame || f.no_blend || f.spline || f.subtract || f.crossfade {
        return Err(DecodeError::InvalidFormat(
            "unsupported autolayer operation",
        ));
    }
    let parameter = if f.pose {
        let i = row
            .pose_parameter
            .filter(|&i| i < set.pose_parameters.len())
            .ok_or(DecodeError::InvalidFormat("invalid layer pose parameter"))?;
        Some(ParameterId(i))
    } else {
        None
    };
    let envelope = Envelope([
        PoseValue::import(row.start)?,
        PoseValue::import(row.peak)?,
        PoseValue::import(row.tail)?,
        PoseValue::import(row.end)?,
    ]);
    if !envelope.0.is_sorted() {
        return Err(DecodeError::InvalidFormat("non-monotone layer envelope"));
    }
    Ok(Layer {
        target: resolve(set, row.reference, true)?,
        parameter,
        envelope,
        local: f.local,
        post: f.post,
    })
}

fn sequence(
    set: &AnimationSet,
    row: &anim::LayeredSequence,
    params: &[Parameter],
) -> Result<Sequence, DecodeError> {
    let cells = row
        .blend
        .references
        .iter()
        .map(|&i| resolve(set, i, false))
        .collect::<Result<_, _>>()?;
    let grid = BlendGrid::read(&row.blend, cells, params)?;
    let layers = row
        .auto_layers
        .iter()
        .map(|l| layer(set, l))
        .collect::<Result<_, _>>()?;
    if row.bone_mask.is_some_and(|i| i >= set.bone_masks.len()) {
        return Err(DecodeError::InvalidFormat("invalid bone mask"));
    }
    Ok(Sequence {
        name: row.name.clone(),
        flags: row.flags,
        fade_in: row.fade_in.map(|x| micros(x.into())).transpose()?,
        fade_out: row.fade_out.map(|x| micros(x.into())).transpose()?,
        mask: row.bone_mask.map(MaskId),
        grid,
        layers,
        bind_pose: row.bind_pose,
    })
}

pub(crate) fn micros(seconds: f64) -> Result<Span, DecodeError> {
    let value = (seconds * 1_000_000.0).round();
    if !(0.0..=u32::MAX as f64).contains(&value) {
        return Err(DecodeError::InvalidValue(format!(
            "invalid clip time {seconds}"
        )));
    }
    Ok(Span(value as u32))
}

pub(crate) const MAX_DEPTH: usize = 16;
const MAX_VISITS: usize = 256;
const MAX_LAYERS: usize = 64;

/// Limit a full expansion including repeated children. Acyclic DAGs can also explode.
fn validate_graph(
    sequences: &[Sequence],
    clips: &[anim::AnimationInfo],
) -> Result<usize, DecodeError> {
    fn visit(
        sequences: &[Sequence],
        clips: &[anim::AnimationInfo],
        id: SequenceId,
        stack: &mut Vec<SequenceId>,
        cost: &mut (usize, usize, usize),
        depth: &mut usize,
    ) -> Result<(), DecodeError> {
        if stack.contains(&id) {
            return Err(DecodeError::CyclicGraph {
                sequence: sequences[id.0].name.clone(),
            });
        }
        if stack.len() >= MAX_DEPTH {
            return Err(DecodeError::BudgetExceeded("animation graph too deep"));
        }
        let seq = sequences
            .get(id.0)
            .ok_or(DecodeError::InvalidFormat("missing nested sequence"))?;
        cost.0 += seq.grid.cells().len() + seq.layers.len();
        cost.1 += seq.layers.len();
        if cost.0 > MAX_VISITS || cost.1 > MAX_LAYERS {
            return Err(DecodeError::BudgetExceeded(
                "animation graph expansion exceeds budget",
            ));
        }
        stack.push(id);
        *depth = (*depth).max(stack.len());
        for source in seq
            .grid
            .cells()
            .iter()
            .copied()
            .chain(seq.layers.iter().map(|l| l.target))
        {
            match source {
                Source::Sequence(child) => visit(sequences, clips, child, stack, cost, depth)?,
                Source::Clip(id) => {
                    cost.2 += clips
                        .get(id.index())
                        .ok_or(DecodeError::InvalidFormat("missing nested clip"))?
                        .events
                        .len();
                    if cost.2 > 65536 {
                        return Err(DecodeError::BudgetExceeded(
                            "expanded marker count exceeds budget",
                        ));
                    }
                }
            }
        }
        stack.pop();
        Ok(())
    }
    let mut stack = Vec::with_capacity(MAX_DEPTH);
    let mut depth = 0;
    for i in 0..sequences.len() {
        visit(
            sequences,
            clips,
            SequenceId(i),
            &mut stack,
            &mut (0, 0, 0),
            &mut depth,
        )?;
    }
    Ok(depth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use heatel::anim::BlendDimensions;

    fn link(child: usize) -> Sequence {
        let grid = anim::BlendGrid {
            dimensions: BlendDimensions::Single,
            size: [1, 1],
            pose_parameters: [None; 2],
            pose_keys: Default::default(),
            references: vec![None],
            calculate_pose_parameters: false,
            fixed_blend_weights: None,
            cycle_pose_parameter: None,
            cycle_pose: false,
            realtime: false,
        };
        let cells = Box::new([Source::Sequence(SequenceId(child))]);
        Sequence {
            name: String::from("link"),
            flags: SequenceFlags::default(),
            fade_in: None,
            fade_out: None,
            mask: None,
            grid: BlendGrid::read(&grid, cells, &[]).unwrap(),
            layers: Box::new([]),
            bind_pose: false,
        }
    }

    #[test]
    fn invalid_graphs_stop_at_import_before_recursing_through_samples() {
        assert_eq!(
            validate_graph(&[link(100)], &[]),
            Err(DecodeError::InvalidFormat("missing nested sequence"))
        );
        assert_eq!(
            validate_graph(&[link(1), link(0)], &[]),
            Err(DecodeError::CyclicGraph {
                sequence: "link".to_owned(),
            })
        );
        let chain: Vec<_> = (0..=MAX_DEPTH)
            .map(|i| link((i + 1) % (MAX_DEPTH + 1)))
            .collect();
        assert_eq!(
            validate_graph(&chain, &[]),
            Err(DecodeError::BudgetExceeded("animation graph too deep"))
        );
    }

    #[test]
    fn an_activity_selects_its_sequence_which_lasts_as_long_as_its_frames() {
        let sequence = |name, activity, frames| crate::synthetic_vmdl::SyntheticSequence {
            name,
            activity,
            frames,
            looping: false,
        };
        let bytes = crate::synthetic_vmdl::synthetic_sequences_vmdl(&[
            sequence("stand", "ACT_STAND", 31),
            sequence("yawn", "ACT_YAWN", 91),
        ]);
        let resource = Resource::parse(&bytes).expect("the model");
        let graph = SequenceGraph::read_lazy(&resource).expect("its sequences");
        for (name, activity, seconds) in [("stand", "ACT_STAND", 1), ("yawn", "ACT_YAWN", 3)] {
            let id = graph.sequence_named(name).expect(name);
            let (_, sequence) = graph.sequences().nth(id.0).expect(name);
            assert_eq!(sequence.name, name);
            assert!(graph.activity(activity).is_some(), "{activity}");
            let length = graph.duration(id, &crate::PoseInputs::new(&graph));
            assert_eq!(length, Some(crate::Span(seconds * 1_000_000)), "{name}");
        }
    }

    #[test]
    fn sequence_graph_read_lazy_enforces_256_mib_aggregate_cap_across_nine_32_mib_clips() {
        let bytes = crate::synthetic_vmdl::synthetic_multi_clip_vmdl(9);
        let resource = Resource::parse(&bytes).expect("parse synthetic VMDL");
        let set_check = AnimationSet::read(&resource).expect("read set");
        let tracks_check = set_check.decode_clip(0).expect("decode clip 0 in heatel");
        let clip_bytes: usize = tracks_check
            .bones
            .iter()
            .map(|b| {
                b.translation.times.len() * size_of::<crate::clip::Key<[i64; 3]>>()
                    + b.rotation.times.len() * size_of::<crate::clip::Key<crate::clip::Rotation>>()
                    + b.scale.times.len() * size_of::<crate::clip::Key<i32>>()
            })
            .sum();
        assert!(
            clip_bytes > (28 << 20) && clip_bytes <= crate::clip::MAX_CLIP_TRACK_BYTES,
            "expected each clip in (28 MiB, 32 MiB], got {clip_bytes} bytes"
        );
        drop(tracks_check);
        drop(set_check);

        let graph = SequenceGraph::read_lazy(&resource).expect("lazy read 9-clip graph");
        assert_eq!(graph.clip_count(), 9);
        assert_eq!(graph.lazy_decode_errors(), 0);

        // Clips 0..8 each expand to ~30.52 MiB (<= 32 MiB per-clip cap; 8 * 30.52 = 244.1 MiB <= 256 MiB).
        for i in 0..8 {
            assert!(
                graph.clip(ClipId(i)).is_some(),
                "clip {i} within 256 MiB aggregate cap must decode cleanly"
            );
            assert_eq!(graph.lazy_decode_errors(), 0);
        }

        // Clip 8 (the 9th clip) exceeds the 256 MiB aggregate decoded-clip budget: must fail
        // cleanly and increment `lazy_decode_errors()` (which surfaces into `Client` `errors.rig`).
        assert!(
            graph.clip(ClipId(8)).is_none(),
            "9th ~30.5 MiB clip must be refused by the 256 MiB aggregate budget"
        );
        assert_eq!(
            graph.lazy_decode_errors(),
            1,
            "budget overflow must increment lazy_decode_errors for errors.rig reporting"
        );
    }
}
