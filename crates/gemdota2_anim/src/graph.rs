//! Compiled model graph. Table indices and auto-layer order are those of the model.
use crate::{BlendGrid, Envelope, Parameter, PoseValue, Span, Weight, activity::Activities};
use heatel::{
    Resource,
    anim::{self, AnimationSet, SequenceFlags},
    model::ModelRig,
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

pub struct BoneMask {
    pub name: String,
    pub weights: Box<[Weight]>,
    pub morphs: Box<[(String, Weight)]>,
    pub default_morph: Weight,
}

pub struct Layer {
    pub target: Source,
    pub parameter: Option<ParameterId>,
    pub envelope: Envelope,
    pub local: bool,
    pub post: bool,
}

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
pub struct Marker {
    pub at: Span,
    pub end: Option<Span>,
    pub event: anim::AnimEvent,
    pub suppress_constant: Option<bool>,
}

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

pub struct SequenceGraph {
    pub(crate) activities: Activities,
    pub(crate) rig: ModelRig,
    pub(crate) skeleton: crate::skeleton::Skeleton,
    pub(crate) cloth: Option<crate::Cloth>,
    sequences: Vec<Sequence>,
    clips: Vec<Clip>,
    masks: Vec<BoneMask>,
    parameters: Vec<Parameter>,
    pub(crate) depth: usize,
}

impl SequenceGraph {
    /// Compile a VMDL in Source space. No filesystem, asset lookup or renderer required.
    pub fn read(resource: &Resource) -> Result<Self, String> {
        let rig = ModelRig::read(resource).map_err(|e| e.to_string())?;
        let mut set = AnimationSet::read(resource).map_err(|e| e.to_string())?;
        if rig.bones.len() > 512
            || rig.bones.len() != set.bones().len()
                && (!set.clips.is_empty() || !set.sequences.is_empty())
        {
            return Err("invalid animation skeleton size".into());
        }
        if rig
            .bones
            .iter()
            .enumerate()
            .any(|(i, b)| b.parent.is_some_and(|p| p >= i))
        {
            return Err("animation parent must precede its child".into());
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
                .map_err(|e| format!("sequence {}: {e}", row.name))?;
            activities.insert(SequenceId(sequences.len()), &row.activity_entries)?;
            sequences.push(sequence);
        }
        let depth = validate_graph(&sequences, &set.clips)?;
        let mut clips = Vec::with_capacity(set.clips.len());
        let mut budget = crate::clip::MAX_TRACK_BYTES;
        for index in 0..set.clips.len() {
            let tracks = set
                .decode_clip(index)
                .map_err(|e| format!("clip {index}: {e}"))?;
            clips.push(
                Clip::decode(&mut set.clips[index], tracks, &mut budget)
                    .map_err(|e| format!("clip {index}: {e}"))?,
            );
        }
        Ok(Self {
            activities,
            cloth: crate::Cloth::read(resource, &rig)?,
            skeleton: crate::skeleton::Skeleton::new(&rig)?,
            rig,
            sequences,
            clips,
            masks,
            parameters,
            depth,
        })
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
    pub fn clips(&self) -> impl ExactSizeIterator<Item = (ClipId, &Clip)> {
        self.clips.iter().enumerate().map(|(i, c)| (ClipId(i), c))
    }
    pub fn sequence(&self, id: SequenceId) -> Option<&Sequence> {
        self.sequences.get(id.0)
    }
    pub fn clip(&self, id: ClipId) -> Option<&Clip> {
        self.clips.get(id.0)
    }
    pub fn mask(&self, id: MaskId) -> Option<&BoneMask> {
        self.masks.get(id.0)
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

fn mask(set: &AnimationSet, mask: &anim::BoneMask) -> Result<BoneMask, String> {
    let mut named = vec![None; set.bones().len()];
    for &(reference, value) in &mask.bones {
        let bone = set
            .bone_references
            .get(reference)
            .ok_or("invalid local mask bone")?;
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
        .collect::<Result<_, String>>()?;
    Ok(BoneMask {
        name: mask.name.clone(),
        weights: weights.into(),
        morphs,
        default_morph: Weight::import(mask.default_morph_weight)?,
    })
}

fn resolve(set: &AnimationSet, index: Option<usize>, layer: bool) -> Result<Source, String> {
    let reference = index
        .and_then(|i| set.references.get(i))
        .ok_or("missing sequence reference")?;
    let seq = reference.sequence.map(|i| Source::Sequence(SequenceId(i)));
    let clip = reference.clip.map(|i| Source::Clip(ClipId(i)));
    // Most names denote both. Fetching a clip through its sequence would recurse forever.
    if layer { seq.or(clip) } else { clip.or(seq) }
        .ok_or_else(|| format!("unresolved animation reference {}", reference.name))
}

fn layer(set: &AnimationSet, row: &anim::AutoLayer) -> Result<Layer, String> {
    let f = row.flags;
    if f.fetch_frame || f.no_blend || f.spline || f.subtract || f.crossfade {
        return Err("unsupported autolayer operation".into());
    }
    let parameter = if f.pose {
        let i = row
            .pose_parameter
            .filter(|&i| i < set.pose_parameters.len())
            .ok_or("invalid layer pose parameter")?;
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
        return Err("non-monotone layer envelope".into());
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
) -> Result<Sequence, String> {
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
        return Err("invalid bone mask".into());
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

pub(crate) fn micros(seconds: f64) -> Result<Span, String> {
    let value = (seconds * 1_000_000.0).round();
    if !(0.0..=u32::MAX as f64).contains(&value) {
        return Err(format!("invalid clip time {seconds}"));
    }
    Ok(Span(value as u32))
}

pub(crate) const MAX_DEPTH: usize = 16;
const MAX_VISITS: usize = 256;
const MAX_LAYERS: usize = 64;

/// Limit a full expansion including repeated children. Acyclic DAGs can also explode.
fn validate_graph(sequences: &[Sequence], clips: &[anim::AnimationInfo]) -> Result<usize, String> {
    fn visit(
        sequences: &[Sequence],
        clips: &[anim::AnimationInfo],
        id: SequenceId,
        stack: &mut Vec<SequenceId>,
        cost: &mut (usize, usize, usize),
        depth: &mut usize,
    ) -> Result<(), String> {
        if stack.contains(&id) {
            return Err(format!("cyclic animation at {}", sequences[id.0].name));
        }
        if stack.len() >= MAX_DEPTH {
            return Err("animation graph too deep".into());
        }
        let seq = sequences.get(id.0).ok_or("missing nested sequence")?;
        cost.0 += seq.grid.cells().len() + seq.layers.len();
        cost.1 += seq.layers.len();
        if cost.0 > MAX_VISITS || cost.1 > MAX_LAYERS {
            return Err("animation graph expansion exceeds budget".into());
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
                        .ok_or("missing nested clip")?
                        .events
                        .len();
                    if cost.2 > 65536 {
                        return Err("expanded marker count exceeds budget".into());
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
            Err("missing nested sequence".into())
        );
        assert_eq!(
            validate_graph(&[link(1), link(0)], &[]),
            Err("cyclic animation at link".into())
        );
        let chain: Vec<_> = (0..=MAX_DEPTH)
            .map(|i| link((i + 1) % (MAX_DEPTH + 1)))
            .collect();
        assert_eq!(
            validate_graph(&chain, &[]),
            Err("animation graph too deep".into())
        );
    }
}
