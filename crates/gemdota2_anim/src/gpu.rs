//! Versioned word layout for the WebGPU animation pass. The host owns the
//! device, queue, binding sizes, palette pool and disclosure epoch.
mod morph;
pub use morph::{Contribution, MORPH_SHADER, MorphDelta, MorphPage};
mod palette;
use crate::{Animator, BoneTrack, Clip, ClipId, GraphRef, Key};
pub use palette::{Bone, Palette};

pub const VERSION: u32 = 1;
pub const MAX_BONES: usize = 512;
const MAX_CLOCKS: usize = 128;
const MAX_OPS: usize = 2048;
const REGISTERS: usize = 12;
// One page fits the WebGPU baseline storage binding limit.
const PAGE_WORDS: usize = (128 << 20) / 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Range,
    BoneCount,
    Capacity,
    Unsupported,
    Overlap,
    Stale,
    Empty,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Range => "animation input exceeds the packed numeric range",
            Self::BoneCount => "skeleton length is unsupported or differs from the pose",
            Self::Capacity => "animation page exceeds the GPU limit",
            Self::Unsupported => "layers need CPU evaluation",
            Self::Overlap => "animation palette ranges overlap",
            Self::Stale => "animation sample precedes its batch",
            Self::Empty => "no valid animation batch",
        })
    }
}
impl std::error::Error for Error {}

/// First output bone for the instance in the renderer's palette pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaletteBase(pub u32);

#[derive(Clone, Copy)]
pub struct Instance<'a, 'rig> {
    pub animator: &'a Animator<'rig>,
    pub palette: PaletteBase,
}

/// An instance the batch does not pose, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// Its place among those the batch was given.
    pub instance: usize,
    pub error: Error,
}

struct Rig<'a> {
    graph: GraphRef<'a>,
    bones: u32,
    masks: Vec<u32>,
    clips: Vec<Option<PackedClip>>,
    /// Words of the skeleton, without clips.
    words: usize,
    /// The last update that an instance of the skeleton took part in, and the words it played then.
    update: u64,
    live: usize,
}

#[derive(Clone, Copy)]
struct PackedClip {
    at: u32,
    words: usize,
    /// The last update that played it.
    update: u64,
}

fn offset(words: &[u32]) -> Result<u32, Error> {
    if words.len() > PAGE_WORDS {
        return Err(Error::Capacity);
    }
    Ok(words.len() as u32)
}

impl<'a> Rig<'a> {
    fn pack(graph: GraphRef<'a>, words: &mut Vec<u32>) -> Result<Self, Error> {
        let count = graph.bind_pose().len();
        if !(1..=MAX_BONES).contains(&count) {
            return Err(Error::BoneCount);
        }
        let bones = offset(words)?;
        // 8 words for bind TRS, 12 for inverse bind, 2 for a root-to-parent index list.
        let start = words.len();
        words.resize(start + count * 22, 0);
        for (i, &pose) in graph.bind_pose().iter().enumerate() {
            let index = start + 22 * i;
            words[index..index + 8].copy_from_slice(&palette::local_words(pose));
            let inverse = palette::inverse(graph.inverse_bind()[i])?;
            for (dst, &number) in words[index + 8..index + 20]
                .iter_mut()
                .zip(inverse.as_flattened())
            {
                *dst = number as u32
            }
            let path = words.len();
            let mut cursor = graph.rig().bones[i].parent;
            while let Some(parent) = cursor {
                words.push(parent as u32);
                cursor = graph.rig().bones[parent].parent;
            }
            words[path..].reverse();
            words[index + 20] = path as u32;
            words[index + 21] = (words.len() - path) as u32;
        }
        let mut masks = Vec::new();
        for i in 0..graph.mask_count() {
            let mask = graph.mask(crate::MaskId(i)).ok_or(Error::Range)?;
            if mask.weights.iter().all(|w| *w == crate::Weight::ONE) {
                masks.push(0);
                continue;
            }
            masks.push(offset(words)?);
            words.extend(mask.weights.iter().map(|w| w.bits()));
        }
        offset(words)?;
        let clip_count = graph.clip_count();
        Ok(Self {
            graph,
            bones,
            masks,
            clips: vec![None; clip_count],
            words: words.len() - start,
            update: 0,
            live: 0,
        })
    }

    fn take_part(&mut self, update: u64) {
        if self.update != update {
            self.update = update;
            self.live = self.words;
        }
    }

    fn clip(&mut self, id: ClipId, words: &mut Vec<u32>) -> Result<u32, Error> {
        let cached = &mut self.clips[id.index()];
        let clip = match cached {
            Some(clip) => clip,
            None => {
                let start = words.len();
                let at = pack_clip(self.graph.clip(id).ok_or(Error::Range)?, words)
                    .inspect_err(|_| words.truncate(start))?;
                cached.insert(PackedClip {
                    at,
                    words: words.len() - start,
                    update: 0,
                })
            }
        };
        if clip.update != self.update {
            clip.update = self.update;
            self.live += clip.words;
        }
        Ok(clip.at)
    }
}

fn keys<T, const N: usize>(
    words: &mut Vec<u32>,
    keys: &[Key<T>],
    encode: impl Fn(&T) -> Result<[i32; N], Error>,
) -> Result<[u32; 2], Error> {
    let at = offset(words)?;
    if keys.len() > (PAGE_WORDS - words.len()) / (N + 1) {
        return Err(Error::Capacity);
    }
    for key in keys {
        words.push(key.at.0);
        words.extend(encode(&key.value)?.map(|x| x as u32));
    }
    Ok([at, keys.len() as u32])
}

fn pack_clip(clip: &Clip, words: &mut Vec<u32>) -> Result<u32, Error> {
    let address = offset(words)?;
    words.push(clip.duration.0);
    let start = words.len();
    words.resize(start + 6 * clip.bones.len(), 0);
    for (
        i,
        BoneTrack {
            position,
            rotation,
            scale,
        },
    ) in clip.bones.iter().enumerate()
    {
        let tracks = [
            keys(words, position, |v| Ok(palette::position(*v)))?,
            keys(words, rotation, |q| Ok(q.bits()))?,
            keys(words, scale, |s| Ok([*s]))?,
        ];
        words[start + 6 * i..start + 6 * (i + 1)].copy_from_slice(tracks.as_flattened());
    }
    offset(words)?;
    Ok(address)
}

mod program;
use program::Program;

/// An append-only, shared clip page and a replaceable event-rate instance program.
/// Upload only the new tail of assets after an update. A failed update invalidates
/// submission so the host cannot accidentally present a previous viewer's state.
pub struct Batch<'a> {
    assets: Vec<u32>,
    rigs: Vec<Rig<'a>>,
    state: Vec<u32>,
    scratch: Program,
    ranges: Vec<(u32, u32)>,
    refused: Vec<Refusal>,
    first: crate::GameTime,
    last: crate::GameTime,
    count: u32,
    end: u32,
    updates: u64,
}

impl Default for Batch<'_> {
    fn default() -> Self {
        Self {
            assets: vec![VERSION],
            rigs: Vec::new(),
            state: Vec::new(),
            scratch: Program::default(),
            ranges: Vec::new(),
            refused: Vec::new(),
            first: crate::GameTime(i64::MIN),
            last: crate::GameTime(i64::MAX),
            count: 0,
            end: 0,
            updates: 0,
        }
    }
}

impl<'a> Batch<'a> {
    /// Packs what poses `instances`. One that cannot be packed is left out and told by
    /// [`Self::refused`]. The error is of the batch as a whole.
    pub fn update(&mut self, instances: &[Instance<'_, 'a>]) -> Result<(), Error> {
        self.updates += 1;
        self.count = 0;
        self.end = 0;
        self.first = crate::GameTime(i64::MIN);
        self.last = crate::GameTime(i64::MAX);
        self.state.clear();
        self.ranges.clear();
        self.refused.clear();
        if instances.is_empty() {
            return Err(Error::Empty);
        }
        if instances.len() > 65535 {
            return Err(Error::Capacity);
        }
        self.state.resize(instances.len(), 0);
        for (i, &instance) in instances.iter().enumerate() {
            let program = self.state.len();
            match self.admit(instance) {
                Ok(()) => {}
                Err(Error::Capacity) => return Err(Error::Capacity),
                Err(error) => {
                    self.state.truncate(program);
                    self.refused.push(Refusal { instance: i, error });
                }
            }
        }
        offset(&self.state)?;
        let count = self.ranges.len() as u32;
        self.ranges.sort_unstable();
        if self.ranges.windows(2).any(|p| p[0].1 > p[1].0) {
            return Err(Error::Overlap);
        }
        self.count = count;
        Ok(())
    }

    /// Packs one instance as the next of the batch.
    fn admit(&mut self, instance: Instance<'_, 'a>) -> Result<(), Error> {
        let graph = instance.animator.graph();
        let begin = instance.palette.0;
        let end = begin
            .checked_add(graph.bind_pose().len() as u32)
            .ok_or(Error::Capacity)?;
        if end as usize > PAGE_WORDS / 12 {
            return Err(Error::Capacity);
        }
        let mut last = self.last;
        for segment in crate::Slot::all().flat_map(|s| instance.animator.segments(s)) {
            let limit = segment.timing.last_instant();
            if let Some(at) = instance.animator.suspended_at() {
                if at > limit {
                    return Err(Error::Range);
                }
            } else {
                last = last.min(limit);
            }
        }
        let rig = match self
            .rigs
            .iter()
            .position(|rig| std::ptr::eq(&*rig.graph, graph))
        {
            Some(index) => &mut self.rigs[index],
            None => {
                let start = self.assets.len();
                let rig = Rig::pack(instance.animator.graph_ref(), &mut self.assets)
                    .inspect_err(|_| self.assets.truncate(start))?;
                self.rigs.push(rig);
                self.rigs.last_mut().ok_or(Error::Empty)?
            }
        };
        rig.take_part(self.updates);
        let program = offset(&self.state)?;
        self.scratch
            .write(instance, rig, &mut self.assets, &mut self.state)?;
        self.state[self.ranges.len()] = program;
        self.ranges.push((begin, end));
        self.end = self.end.max(end);
        self.first = self.first.max(instance.animator.latest());
        self.last = last;
        Ok(())
    }

    /// Those of the last update it does not pose.
    #[must_use]
    pub fn refused(&self) -> &[Refusal] {
        &self.refused
    }

    pub fn assets(&self) -> &[u32] {
        &self.assets
    }
    /// How many of the words of `assets` the instances of the last update play. A batch that starts
    /// over with them has no others.
    pub fn live_words(&self) -> usize {
        let live = self.rigs.iter().filter(|rig| rig.update == self.updates);
        1 + live.map(|rig| rig.live).sum::<usize>()
    }
    pub fn instances(&self) -> &[u32] {
        if self.count == 0 { &[] } else { &self.state }
    }
    pub fn palette_len(&self) -> usize {
        self.end as usize
    }
    pub fn workgroups(&self) -> u32 {
        self.count
    }
    /// Inclusive valid sample time range `[first, last]` for this batch (`None` if empty).
    #[must_use]
    pub fn window(&self) -> Option<(crate::GameTime, crate::GameTime)> {
        (self.count > 0 && self.first <= self.last).then_some((self.first, self.last))
    }
    /// Four native u32 words for a 16-byte uniform. The host must apply subsequent
    /// events before sampling past their timestamp.
    pub fn sample(&self, at: crate::GameTime) -> Result<[u32; 4], Error> {
        if self.count == 0 {
            return Err(Error::Empty);
        }
        if at < self.first {
            return Err(Error::Stale);
        }
        if at > self.last {
            return Err(Error::Range);
        }
        Ok([at.0 as u32, (at.0 >> 32) as u32, self.count, VERSION])
    }
}

// Both variants produce integer results. The fast path verifies a floating
// estimate and the deterministic-render reference uses integer arithmetic only.
macro_rules! shader {
    ($exact:literal) => {
        concat!(
            "const EXACT:bool=",
            $exact,
            ";\n",
            include_str!("gpu/wide.wgsl"),
            include_str!("gpu/timing.wgsl"),
            include_str!("gpu/pose.wgsl"),
            include_str!("gpu/palette.wgsl")
        )
    };
}
#[cfg(feature = "deterministic-render")]
pub const SHADER: &str = shader!("true");
#[cfg(not(feature = "deterministic-render"))]
pub const SHADER: &str = shader!("false");
