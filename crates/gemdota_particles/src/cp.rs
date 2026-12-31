//! Control point transforms, snapshot channels and current bone poses.

use std::{ops::Index, sync::Arc};

use glam::{Mat3, Quat, Vec3};

use crate::binding::Pose;
use crate::math::{normalize, normalize_orientation, rotate};

/// A disclosed render-side visibility query. Hosts supply the actual
/// visibility fraction for the sample radius. No game visibility is inferred.
pub trait Visibility: std::fmt::Debug + Send + Sync {
    fn fraction(&self, position: Vec3, radius: f32) -> f32;
}

pub const MAX_CONTROL_POINTS: usize = 64;
pub const MAX_SNAPSHOT_POINTS: usize = heatel::particle::MAX_SNAPSHOT_POINTS;
pub const MAX_BONES: usize = 4096;
/// How near to vertical a direction is before its right side no longer follows from it.
const LEVEL_EPSILON: f32 = 1e-3;

#[derive(serde::Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpIndex(u8);

/// A set of control points.
#[derive(serde::Serialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CpMask(u64);

const _: () = assert!(MAX_CONTROL_POINTS <= u64::BITS as usize);

impl CpMask {
    pub const EMPTY: Self = Self(0);

    #[must_use]
    pub const fn of(cp: CpIndex) -> Self {
        Self(1 << cp.0)
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn with(self, cp: CpIndex) -> Self {
        self.union(Self::of(cp))
    }

    #[must_use]
    pub const fn contains_all(self, needed: Self) -> bool {
        needed.0 & !self.0 == 0
    }

    pub fn indices(self) -> impl Iterator<Item = CpIndex> {
        let mut set = self.0;
        std::iter::from_fn(move || {
            if set == 0 {
                return None;
            }
            let cp = CpIndex(set.trailing_zeros() as u8);
            set &= set - 1;
            Some(cp)
        })
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl CpIndex {
    pub const ORIGIN: Self = Self(0);

    pub const fn new(index: usize) -> Option<Self> {
        if index < MAX_CONTROL_POINTS {
            Some(Self(index as u8))
        } else {
            None
        }
    }

    pub const fn get(self) -> usize {
        self.0 as usize
    }

    pub(crate) const fn next(self) -> Option<Self> {
        Self::new(self.get() + 1)
    }
}

/// An authored box in joint space. The host resolves bone names to the
/// currently bound model's indices before handing the set to the evaluator.
#[derive(Clone, Copy, Debug)]
pub struct Hitbox {
    pub bone: u16,
    pub min: Vec3,
    pub max: Vec3,
}

/// The boxes of a model by the sets its author put them in: one for its whole body, others for its
/// hands, its feet or its head. A system names the set its particles land on.
#[derive(Debug)]
pub struct Hitboxes(Box<[(Box<str>, Vec<Hitbox>)]>);

impl Hitboxes {
    /// Boxes with the name of the set each is in.
    pub fn new<'a>(boxes: impl IntoIterator<Item = (&'a str, Hitbox)>) -> Option<Arc<Self>> {
        let mut sets: Vec<(Box<str>, Vec<Hitbox>)> = Vec::new();
        for (count, (name, hitbox)) in boxes.into_iter().enumerate() {
            let bone = usize::from(hitbox.bone);
            let sound = hitbox.min.is_finite() && hitbox.max.is_finite();
            if count >= MAX_BONES || bone >= MAX_BONES || !sound {
                return None;
            }
            if !hitbox.min.cmple(hitbox.max).all() {
                return None;
            }
            match sets.iter_mut().find(|(set, _)| **set == *name) {
                Some((_, boxes)) => boxes.push(hitbox),
                None => sets.push((name.into(), vec![hitbox])),
            }
        }
        (!sets.is_empty()).then(|| Arc::new(Self(sets.into())))
    }

    /// The boxes of one set, never none of them. None when the model has no set of that name.
    pub(crate) fn set(&self, name: &str) -> Option<&[Hitbox]> {
        let (_, boxes) = self.0.iter().find(|(set, _)| **set == *name)?;
        Some(boxes)
    }
}

pub type Equipment = Arc<[(Arc<str>, crate::bridge::AssetId)]>;

#[derive(Clone, Debug)]
pub struct ControlPoint {
    pub pos: Vec3,
    pub orientation: Quat,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub entity_velocity: Vec3,
    pub snapshot: Option<Arc<CpSnapshot>>,
    /// Opaque caller tag identifying the entity bound to this control point (e.g. for model snapshots).
    pub entity_tag: Option<crate::EntityId>,
    pub model: Option<crate::bridge::AssetId>,
    /// How large the object is against its model.
    pub object_scale: Option<f32>,
    /// Named equipment from the authorized model view. Missing slots never use the body.
    pub equipment: Option<Equipment>,
    pub hitboxes: Option<Arc<Hitboxes>>,
}

impl Default for ControlPoint {
    fn default() -> Self {
        Self {
            pos: Vec3::ZERO,
            orientation: Quat::IDENTITY,
            forward: Vec3::X,
            right: Vec3::Y,
            up: Vec3::Z,
            entity_velocity: Vec3::ZERO,
            snapshot: None,
            entity_tag: None,
            model: None,
            object_scale: None,
            equipment: None,
            hitboxes: None,
        }
    }
}

impl ControlPoint {
    pub fn transform_point(&self, point: Vec3) -> Vec3 {
        self.pos + self.transform_direction(point)
    }

    pub fn transform_direction(&self, direction: Vec3) -> Vec3 {
        rotate(self.orientation, direction)
    }

    /// The point in the frame of this one: the inverse of [`Self::transform_point`].
    pub fn transform_point_inverse(&self, point: Vec3) -> Vec3 {
        rotate(self.orientation.conjugate(), point - self.pos)
    }

    /// The pitch, yaw and roll in radians that turn the axes to its own.
    pub(crate) fn angles(&self) -> Vec3 {
        let level = libm::hypotf(self.forward.x, self.forward.y);
        Vec3::new(
            libm::atan2f(-self.forward.z, level),
            libm::atan2f(self.forward.y, self.forward.x),
            libm::atan2f(self.right.z, self.up.z),
        )
    }

    pub(crate) fn set_orientation(&mut self, orientation: Quat) {
        self.orientation = normalize_orientation(orientation);
        self.forward = self.transform_direction(Vec3::X);
        self.right = self.transform_direction(Vec3::Y);
        self.up = self.transform_direction(Vec3::Z);
    }
}

/// An immutable bind-space position, normal and up to four bone influences.
#[derive(serde::Serialize, Clone, Copy, Debug)]
pub struct SnapshotPoint {
    pub position: Vec3,
    pub normal: Vec3,
    pub bone_indices: [u16; 4],
    pub bone_weights: [f32; 4],
}

impl Default for SnapshotPoint {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            normal: Vec3::Z,
            bone_indices: [0; 4],
            bone_weights: [0.0; 4],
        }
    }
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct CpSnapshot {
    points: Box<[SnapshotPoint]>,
    // A VSNAP indexes its own string table, never a model's pose array.
    names: Option<Box<[String]>>,
    requires_bones: bool,
}

impl CpSnapshot {
    /// Returns `None` for oversized snapshots or invalid channel data.
    pub fn new(points: Vec<SnapshotPoint>) -> Option<Self> {
        if points.len() > MAX_SNAPSHOT_POINTS
            || points.iter().any(|point| {
                !point.position.is_finite()
                    || !point.normal.is_finite()
                    || point
                        .bone_weights
                        .into_iter()
                        .any(|weight| !weight.is_finite() || weight < 0.0)
            })
        {
            return None;
        }
        Some(Self {
            points: points.into_boxed_slice(),
            names: None,
            requires_bones: false,
        })
    }

    /// Named VSNAP influences before binding. Only positive weights use a name.
    pub fn bone_names(&self) -> Option<&[String]> {
        self.names.as_deref()
    }

    /// Bind once per snapshot and model. The result can be shared by all
    /// occurrences using that skeleton. No partial or root substitution.
    pub fn bind_bones(&self, mut resolve: impl FnMut(&str) -> Option<u16>) -> Option<Self> {
        let mut bound = self.clone();
        let Some(names) = bound.names.take() else {
            return Some(bound);
        };
        let mut indices = vec![None; names.len()];
        for p in &mut bound.points {
            for (index, w) in p.bone_indices.iter_mut().zip(p.bone_weights) {
                if w <= 0. {
                    continue;
                }
                let i = usize::from(*index);
                let cached = indices.get_mut(i)?;
                if cached.is_none() {
                    *cached = resolve(names.get(i)?).filter(|b| usize::from(*b) < MAX_BONES);
                }
                *index = (*cached)?;
            }
        }
        Some(bound)
    }

    fn sample(&self, index: usize, bones: &[BonePose], mode: Skin) -> Option<(Vec3, Vec3)> {
        let p = self.points.get(index)?;
        if self.requires_bones
            && !matches!(mode, Skin::Static)
            && (self.names.is_some()
                || p.bone_indices
                    .into_iter()
                    .zip(p.bone_weights)
                    .any(|(i, w)| {
                        w > 0.
                            && bones.get(usize::from(i)).is_none_or(|b| {
                                !b.translation.is_finite() || !b.orientation.is_finite()
                            })
                    }))
        {
            return None;
        }
        Some(sample_local(p, bones, mode))
    }

    pub fn points(&self) -> &[SnapshotPoint] {
        &self.points
    }
}

impl TryFrom<&heatel::particle::Snapshot> for CpSnapshot {
    type Error = &'static str;

    fn try_from(source: &heatel::particle::Snapshot) -> Result<Self, Self::Error> {
        use heatel::particle::{Snapshot, StreamValues};
        let mut skin = None;
        let mut bone = None;
        let mut names = None;
        let (positions, normals) = match source {
            Snapshot::Points { positions, normals } => (positions, normals),
            Snapshot::Streams {
                positions,
                normals,
                attributes,
                strings,
            } => {
                for stream in attributes {
                    match &stream.values {
                        StreamValues::Skinning(v)
                            if skin.is_none() && v.len() == positions.len() =>
                        {
                            skin = Some(v)
                        }
                        StreamValues::Bone(v) if bone.is_none() && v.len() == positions.len() => {
                            bone = Some(v)
                        }
                        StreamValues::Skinning(_) | StreamValues::Bone(_) => {
                            return Err("ambiguous snapshot influence stream");
                        }
                        _ => {}
                    }
                }
                if skin.is_some() || bone.is_some() {
                    names = Some(strings.as_slice());
                }
                (positions, normals)
            }
            _ => return Err("unsupported snapshot channels"),
        };
        if positions.len() > MAX_SNAPSHOT_POINTS
            || normals
                .as_ref()
                .is_some_and(|normals| normals.len() != positions.len())
        {
            return Err("invalid snapshot channel lengths");
        }
        let points = positions
            .iter()
            .enumerate()
            .map(|(index, position)| SnapshotPoint {
                position: Vec3::from_array(*position),
                normal: normals
                    .as_ref()
                    .map_or(Vec3::Z, |normals| Vec3::from_array(normals[index])),
                bone_indices: [0; 4],
                bone_weights: [1.0, 0.0, 0.0, 0.0],
            })
            .collect();
        let mut snapshot = Self::new(points).ok_or("invalid snapshot channel values")?;
        if let Some(names) = names {
            for (i, p) in snapshot.points.iter_mut().enumerate() {
                if let Some(skin) = skin {
                    p.bone_indices = skin[i].bones;
                    p.bone_weights = skin[i].weights;
                } else if let Some(bones) = bone {
                    p.bone_indices[0] =
                        u16::try_from(bones[i]).map_err(|_| "invalid snapshot bone")?;
                }
                for (index, w) in p.bone_indices.into_iter().zip(p.bone_weights) {
                    if !w.is_finite()
                        || w < 0.
                        || (w > 0. && names.get(usize::from(index)).is_none_or(String::is_empty))
                    {
                        return Err("invalid snapshot influence");
                    }
                }
            }
            snapshot.names = Some(names.into());
            snapshot.requires_bones = true;
        }
        Ok(snapshot)
    }
}

/// A bind-to-current rigid bone transform in control-point space.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct BonePose {
    pub translation: Vec3,
    pub orientation: Quat,
}

impl Default for BonePose {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            orientation: Quat::IDENTITY,
        }
    }
}

#[derive(Clone, Debug)]
pub struct ControlPoints {
    points: [ControlPoint; MAX_CONTROL_POINTS],
    /// Where each point stood when the system last stepped, for what follows its moves.
    previous: [Vec3; MAX_CONTROL_POINTS],
    /// How each point faced then.
    previous_orientation: [Quat; MAX_CONTROL_POINTS],
    /// Seconds since each point last moved or turned, or was first set.
    unchanged: [f32; MAX_CONTROL_POINTS],
    /// Bind-to-current skinning bone poses (`M_bone * inv_bind`, scaled into control-point space).
    bones: [Option<Arc<[BonePose]>>; MAX_CONTROL_POINTS],
    /// Previous step's bind-to-current skinning bone poses.
    previous_bones: [Option<Arc<[BonePose]>>; MAX_CONTROL_POINTS],
    /// Current model-space bone joint poses (`M_bone`, scaled into control-point space).
    bone_transforms: [Option<Arc<[BonePose]>>; MAX_CONTROL_POINTS],
    /// Previous step's model-space bone joint poses.
    previous_bone_transforms: [Option<Arc<[BonePose]>>; MAX_CONTROL_POINTS],
    /// Entity root world `(position, orientation)` for model/bone/snapshot evaluation on `cp`.
    /// Distinct from `points[cp].pos` when `cp` tracks a non-root attachment point.
    model_origin: [Option<(Vec3, Quat)>; MAX_CONTROL_POINTS],
    previous_model_origin: [Option<(Vec3, Quat)>; MAX_CONTROL_POINTS],
    /// The points something has given a value: the caller, a function of this system or one of a
    /// system above it. A point outside it holds no value Dota would have set, only the zero
    /// that fills it, so a function that reads one is a gap.
    written: CpMask,
    /// The points supplied by the caller on the latest frame, propagated down to children.
    driven: CpMask,
    /// The caller sets all the points there are. The rest is meant to stay at zero.
    complete: bool,
    /// The points this system, or the one that made it, has set itself: what it keeps when it
    /// takes the rest from the system above.
    own: CpMask,
    /// Those of which only the turn is its own, and which go where the system above takes them.
    turned: CpMask,
    cuts: CpMask,
    terrain: Option<Arc<dyn crate::geometry::Terrain>>,
    /// Where the origin of the game's map is. Its noise goes by how far from there a place is.
    map_origin: Vec3,
    pub(crate) visibility: Option<Arc<dyn Visibility>>,
}

impl Default for ControlPoints {
    fn default() -> Self {
        Self {
            points: std::array::from_fn(|_| ControlPoint::default()),
            previous: [Vec3::ZERO; MAX_CONTROL_POINTS],
            previous_orientation: [Quat::IDENTITY; MAX_CONTROL_POINTS],
            unchanged: [0.; MAX_CONTROL_POINTS],
            bones: [const { None }; MAX_CONTROL_POINTS],
            previous_bones: [const { None }; MAX_CONTROL_POINTS],
            bone_transforms: [const { None }; MAX_CONTROL_POINTS],
            previous_bone_transforms: [const { None }; MAX_CONTROL_POINTS],
            model_origin: [None; MAX_CONTROL_POINTS],
            previous_model_origin: [None; MAX_CONTROL_POINTS],
            // The origin is the caller's: every system has one.
            written: CpMask::of(CpIndex::ORIGIN),
            driven: CpMask::EMPTY,
            complete: false,
            own: CpMask::EMPTY,
            turned: CpMask::EMPTY,
            cuts: CpMask::EMPTY,
            terrain: None,
            map_origin: Vec3::ZERO,
            visibility: None,
        }
    }
}

impl Index<CpIndex> for ControlPoints {
    type Output = ControlPoint;

    fn index(&self, cp: CpIndex) -> &Self::Output {
        &self.points[cp.get()]
    }
}

impl ControlPoints {
    /// Rebuilds the basis from the quaternion. A zero or invalid quaternion gives identity.
    pub fn set(&mut self, cp: CpIndex, mut point: ControlPoint) {
        point.set_orientation(point.orientation);
        self.points[cp.get()] = point;
        self.mark_own(cp);
    }

    /// Updates a control point's position and orientation while preserving any bound snapshot,
    /// bones, or entity tag.
    pub fn set_transform(&mut self, cp: CpIndex, pos: Vec3, orientation: Quat) {
        let slot = &mut self.points[cp.get()];
        slot.pos = pos;
        slot.set_orientation(orientation);
        self.mark_own(cp);
    }

    /// Tells how fast the object at `cp` goes.
    pub fn set_velocity(&mut self, cp: CpIndex, velocity: Vec3) {
        self.points[cp.get()].entity_velocity = velocity;
        self.mark_own(cp);
    }

    /// Tells how large the object at `cp` is against its model, if that is known.
    pub fn set_object_scale(&mut self, cp: CpIndex, scale: Option<f32>) {
        self.points[cp.get()].object_scale = scale;
        self.mark_own(cp);
    }

    /// Attaches an immutable bind-space vertex snapshot to `cp`.
    pub fn set_snapshot(&mut self, cp: CpIndex, snapshot: Arc<CpSnapshot>) {
        self.points[cp.get()].snapshot = Some(snapshot);
        self.mark_own(cp);
    }

    /// Attaches a bind-to-current bone pose palette to `cp`.
    pub fn set_bones(&mut self, cp: CpIndex, bones: Arc<[BonePose]>) {
        if self.previous_bones[cp.get()].is_none() {
            self.previous_bones[cp.get()] = Some(Arc::clone(&bones));
        }
        self.bones[cp.get()] = Some(bones);
        self.mark_own(cp);
    }

    /// Returns the bone pose palette currently bound to `cp`, if any.
    #[must_use]
    pub fn bones(&self, cp: CpIndex) -> Option<&Arc<[BonePose]>> {
        self.bones[cp.get()].as_ref()
    }

    /// Attaches current model-space bone joint poses to `cp` (used by `CreateOnModel` / `LockToBone`).
    pub fn set_bone_transforms(&mut self, cp: CpIndex, bones: Arc<[BonePose]>) {
        if self.previous_bone_transforms[cp.get()].is_none() {
            self.previous_bone_transforms[cp.get()] = Some(Arc::clone(&bones));
        }
        self.bone_transforms[cp.get()] = Some(bones);
        self.mark_own(cp);
    }

    /// Returns the model-space bone joint poses currently bound to `cp`, if any.
    #[must_use]
    pub fn bone_transforms(&self, cp: CpIndex) -> Option<&Arc<[BonePose]>> {
        self.bone_transforms[cp.get()].as_ref()
    }

    /// Sets the owning entity's root `(position, orientation)` used to place model-space bones and
    /// snapshots bound to `cp`, avoiding double-offset when `cp` itself tracks an attachment bone.
    pub fn set_model_origin(&mut self, cp: CpIndex, pos: Vec3, orientation: Quat) {
        let frame = (pos, normalize_orientation(orientation));
        if self.previous_model_origin[cp.get()].is_none() {
            self.previous_model_origin[cp.get()] = Some(frame);
        }
        self.model_origin[cp.get()] = Some(frame);
    }

    pub(crate) fn model_frame(&self, cp: CpIndex) -> (Vec3, Quat) {
        self.model_origin[cp.get()]
            .unwrap_or((self.points[cp.get()].pos, self.points[cp.get()].orientation))
    }

    fn previous_model_frame(&self, cp: CpIndex) -> (Vec3, Quat) {
        self.previous_model_origin[cp.get()]
            .or(self.model_origin[cp.get()])
            .unwrap_or((self.previous[cp.get()], self.previous_orientation[cp.get()]))
    }

    /// The points that hold a value somebody set.
    #[must_use]
    pub const fn written(&self) -> CpMask {
        self.written
    }

    /// Tells that the game sets no other point for this effect. A function that reads one then
    /// finds the zero it finds in the game, where it would otherwise wait for a value.
    pub fn complete(&mut self) {
        self.complete = true;
    }

    /// Whether what a function finds in these points is what the game means it to.
    pub(crate) fn hold(&self, points: CpMask) -> bool {
        self.complete || self.written.contains_all(points)
    }

    fn mark_own(&mut self, cp: CpIndex) {
        self.written = self.written.with(cp);
        self.own = self.own.with(cp);
    }

    pub fn set_visibility(&mut self, visibility: Arc<dyn Visibility>) {
        self.visibility = Some(visibility);
    }

    pub fn set_terrain(&mut self, terrain: Arc<dyn crate::geometry::Terrain>) {
        self.terrain = Some(terrain);
    }
    pub fn terrain(&self) -> Option<&dyn crate::geometry::Terrain> {
        self.terrain.as_deref()
    }

    /// For a caller whose own origin is elsewhere than that of the game's map.
    pub fn set_map_origin(&mut self, origin: Vec3) {
        self.map_origin = origin;
    }

    /// A place as the game's map counts it.
    pub(crate) fn on_map(&self, place: Vec3) -> Vec3 {
        place - self.map_origin
    }

    pub(crate) fn pose(&self, cp: CpIndex) -> Pose {
        let i = cp.get();
        Pose {
            point: self[cp].clone(),
            model_origin: self.model_origin[i],
            skin: self.bones[i].clone(),
            joints: self.bone_transforms[i].clone(),
            cut: self.cuts.contains_all(CpMask::of(cp)),
        }
    }

    pub(crate) fn place(&mut self, cp: CpIndex, pose: Pose) {
        let i = cp.get();
        if pose.cut {
            self.mark_cut(cp);
        }
        self.set(cp, pose.point);
        self.bones[i] = pose.skin;
        self.bone_transforms[i] = pose.joints;
        self.model_origin[i] = pose.model_origin;
    }

    pub fn is_cut(&self, cp: CpIndex) -> bool {
        self.cuts.contains_all(CpMask::of(cp))
    }

    pub fn clear_cuts(&mut self) {
        self.cuts = CpMask::EMPTY;
    }

    /// Discontinuous input. Do not emit along the gap between these poses.
    pub fn mark_cut(&mut self, cp: CpIndex) {
        self.cuts = self.cuts.with(cp);
    }

    /// Whether `cp` is supplied externally by the caller on the current frame.
    pub(crate) fn is_driven(&self, cp: CpIndex) -> bool {
        self.driven.contains_all(CpMask::of(cp))
    }

    pub(crate) fn sample_frame(&mut self, frame: &Self, share: f32) {
        self.cuts = frame.cuts;
        self.complete = frame.complete;
        self.driven = frame.written;
        self.terrain.clone_from(&frame.terrain);
        self.map_origin = frame.map_origin;
        self.visibility.clone_from(&frame.visibility);
        let old = self.written;
        let own = self.own.union(self.turned);
        for cp in CpMask(old.0 & !own.0 & !frame.written.0).indices() {
            let i = cp.get();
            self.points[i] = ControlPoint::default();
            self.model_origin[i] = None;
            self.bone_transforms[i] = None;
            self.bones[i] = None;
            self.remember(i);
        }
        self.written = own.union(frame.written);
        for cp in frame.written.indices() {
            let i = cp.get();
            let target = &frame.points[i];
            let reset = !old.contains_all(CpMask::of(cp))
                || frame.cuts.contains_all(CpMask::of(cp))
                || self.points[i].entity_tag != target.entity_tag;
            let turns = [self.points[i].orientation, self.previous_orientation[i]];
            self.points[i].clone_from(target);
            self.bones[i].clone_from(&frame.bones[i]);
            self.bone_transforms[i].clone_from(&frame.bone_transforms[i]);
            self.model_origin[i] = frame.model_origin[i];
            if reset {
                self.remember(i);
                self.unchanged[i] = 0.;
            } else if share < 1. {
                self.points[i].pos = self.previous[i].lerp(target.pos, share);
                self.points[i]
                    .set_orientation(self.previous_orientation[i].slerp(target.orientation, share));
            }
            if self.turned.contains_all(CpMask::of(cp)) {
                self.points[i].set_orientation(turns[0]);
                self.previous_orientation[i] = turns[1];
            }
        }
    }

    /// Takes the points of the system above, except those this system set itself, and the turn of
    /// those it only turned. What the system above set stays set here.
    pub(crate) fn inherit(&mut self, parent: &Self) {
        self.cuts = CpMask(parent.cuts.0 & !self.own.0);
        self.complete = parent.complete;
        self.driven = parent.driven;
        self.terrain.clone_from(&parent.terrain);
        self.map_origin = parent.map_origin;
        self.visibility.clone_from(&parent.visibility);
        let inherited = CpMask((self.written.0 | parent.written.0) & !self.own.0);
        for cp in inherited.indices() {
            let index = cp.get();
            let turns = [
                self.points[index].orientation,
                self.previous_orientation[index],
            ];
            self.points[index].clone_from(&parent.points[index]);
            self.previous[index] = parent.previous[index];
            self.previous_orientation[index] = parent.previous_orientation[index];
            self.unchanged[index] = parent.unchanged[index];
            if self.turned.contains_all(CpMask::of(cp)) {
                self.points[index].set_orientation(turns[0]);
                self.previous_orientation[index] = turns[1];
            }
            self.bones[index].clone_from(&parent.bones[index]);
            self.previous_bones[index].clone_from(&parent.previous_bones[index]);
            self.bone_transforms[index].clone_from(&parent.bone_transforms[index]);
            self.previous_bone_transforms[index]
                .clone_from(&parent.previous_bone_transforms[index]);
            self.model_origin[index] = parent.model_origin[index];
            self.previous_model_origin[index] = parent.previous_model_origin[index];
        }
        self.written = self.own.union(self.turned).union(parent.written);
    }

    /// Temporarily overrides an inherited control point for this step without marking it as
    /// permanently owned, so once the overriding source expires the point resumes inheriting.
    pub(crate) fn override_inherited(
        &mut self,
        cp: CpIndex,
        position: Vec3,
        previous: Vec3,
        orientation: Option<(Quat, Quat)>,
    ) {
        let i = cp.get();
        if !self.own.contains_all(CpMask::of(cp)) {
            self.points[i].pos = position;
            self.previous[i] = previous;
        }
        if let Some((current, prev)) = orientation
            && !self.own.union(self.turned).contains_all(CpMask::of(cp))
        {
            self.points[i].set_orientation(current);
            self.previous_orientation[i] = normalize_orientation(prev);
        }
        self.written = self.written.with(cp);
    }

    /// Sets a point's position as a function of the system does. Where it is first set it has not
    /// moved to, so nothing that follows it leaps there.
    pub(crate) fn write_position(&mut self, cp: CpIndex, position: Vec3) {
        if self.points[cp.get()].pos != position {
            self.unchanged[cp.get()] = 0.;
        }
        self.points[cp.get()].pos = position;
        if !self.own.contains_all(CpMask::of(cp)) {
            self.previous[cp.get()] = position;
        }
        self.mark_own(cp);
    }

    /// Sets a point's orientation as a pre-emission function of the system does, which is no turn
    /// at first because newly-born particles see this orientation during initialization.
    pub(crate) fn write_orientation(&mut self, cp: CpIndex, orientation: Quat) {
        self.points[cp.get()].set_orientation(orientation);
        let is_set = self.own.union(self.turned).contains_all(CpMask::of(cp));
        if !is_set {
            self.previous_orientation[cp.get()] = self.points[cp.get()].orientation;
        }
        self.written = self.written.with(cp);
        self.turned = self.turned.with(cp);
    }

    /// Updates a point's orientation during the operator stage without resetting its previous
    /// orientation, so operators such as `C_OP_NormalLock` observe the first-step rotation from
    /// the frame that newly-born particles were initialized against.
    pub(crate) fn update_orientation(&mut self, cp: CpIndex, orientation: Quat) {
        self.points[cp.get()].set_orientation(orientation);
        self.written = self.written.with(cp);
        self.turned = self.turned.with(cp);
    }

    /// Turns a point to face a unit direction, as the heading of a particle turns the points it
    /// sets: the point's right side is level, to the left of the direction seen from above, and
    /// when the direction is vertical it is the one the world's Y axis points away from.
    pub(crate) fn write_facing(&mut self, cp: CpIndex, forward: Vec3) {
        self.write_orientation(cp, Self::facing_orientation(forward));
    }

    /// Operator-stage counterpart to [`Self::write_facing`], preserving `previous_orientation`
    /// so `C_OP_NormalLock` rotates step-0 particles into the updated frame.
    pub(crate) fn update_facing(&mut self, cp: CpIndex, forward: Vec3) {
        self.update_orientation(cp, Self::facing_orientation(forward));
    }

    fn facing_orientation(forward: Vec3) -> Quat {
        let right = if forward.x.abs() < LEVEL_EPSILON && forward.y.abs() < LEVEL_EPSILON {
            -Vec3::Y
        } else {
            Vec3::Z.cross(forward).normalize()
        };
        let up = forward.cross(right);
        Quat::from_mat3(&Mat3::from_cols(forward, right, up))
    }

    /// How far the point has moved since the last step.
    pub(crate) fn displacement(&self, cp: CpIndex) -> Vec3 {
        self.points[cp.get()].pos - self.previous[cp.get()]
    }

    /// The turn the point has made since the last step, and where it stood before it.
    pub(crate) fn turn(&self, cp: CpIndex) -> (Quat, Vec3) {
        let index = cp.get();
        let turn = self.points[index].orientation * self.previous_orientation[index].conjugate();
        (normalize_orientation(turn), self.previous[index])
    }

    pub(crate) fn frame_end(&self) -> [(Vec3, Quat); MAX_CONTROL_POINTS] {
        std::array::from_fn(|i| (self.points[i].pos, self.points[i].orientation))
    }

    /// Evaluate the position and rotation at each actual birth. Keep the endpoints
    /// immutable through all births of this emitter, including a zero-length burst.
    pub(crate) fn place_between_steps(
        &mut self,
        end: &[(Vec3, Quat); MAX_CONTROL_POINTS],
        share: f32,
    ) {
        for cp in self.written.indices() {
            let i = cp.get();
            let (position, rotation) = end[i];
            let point = &mut self.points[i];
            point.pos = if share >= 1. {
                position
            } else {
                self.previous[i].lerp(position, share)
            };
            if self.previous_orientation[i] != rotation {
                let turn = if share >= 1. {
                    rotation
                } else {
                    self.previous_orientation[i].slerp(rotation, share)
                };
                point.set_orientation(turn);
            }
        }
    }

    pub(crate) fn start_child(&mut self, share: f32) {
        for cp in self.written.indices() {
            let i = cp.get();
            if self.own.contains_all(CpMask::of(cp)) || share >= 1. {
                self.remember(i);
            } else if share > 0. {
                self.previous[i] = self.previous[i].lerp(self.points[i].pos, share);
                self.previous_orientation[i] =
                    self.previous_orientation[i].slerp(self.points[i].orientation, share);
            }
        }
    }

    /// A velocity is what a point moved since the step before, so none has any in the first.
    pub(crate) fn rest(&mut self) {
        for point in &mut self.points {
            point.entity_velocity = Vec3::ZERO;
        }
    }

    /// Counts on the time that the points which are where they were have been there.
    pub(crate) fn count_unchanged(&mut self, step: f32) {
        for cp in self.written.indices() {
            let index = cp.get();
            let point = &self.points[index];
            let is_still = point.pos == self.previous[index]
                && point.orientation == self.previous_orientation[index];
            self.unchanged[index] = if is_still {
                self.unchanged[index] + step
            } else {
                0.
            };
        }
    }

    /// Seconds since the point last moved or turned.
    pub(crate) fn unchanged(&self, cp: CpIndex) -> f32 {
        self.unchanged[cp.get()]
    }

    pub(crate) fn remember_positions(&mut self) {
        for cp in self.written.indices() {
            let index = cp.get();
            self.remember(index);
        }
    }

    fn remember(&mut self, index: usize) {
        self.previous[index] = self.points[index].pos;
        self.previous_orientation[index] = self.points[index].orientation;
        self.previous_bones[index].clone_from(&self.bones[index]);
        self.previous_bone_transforms[index].clone_from(&self.bone_transforms[index]);
        self.previous_model_origin[index] = self.model_origin[index];
    }

    pub(crate) fn sample(&self, cp: CpIndex, index: usize, mode: Skin) -> Option<(Vec3, Vec3)> {
        let snapshot = self[cp].snapshot.as_ref()?;
        let bones = self.bones[cp.get()].as_deref().unwrap_or_default();
        let (position, normal) =
            snapshot.sample(index, &bones[..bones.len().min(MAX_BONES)], mode)?;
        let (root_pos, root_rot) = self.model_frame(cp);
        Some((
            root_pos + rotate(root_rot, position),
            normalize(rotate(root_rot, normal)),
        ))
    }

    /// Evaluates `snapshot[index]` at the previous step's control-point & bone pose.
    pub(crate) fn sample_previous(
        &self,
        cp: CpIndex,
        index: usize,
        mode: Skin,
    ) -> Option<(Vec3, Vec3)> {
        let snapshot = self[cp].snapshot.as_ref()?;
        let bones = self.previous_bones[cp.get()]
            .as_deref()
            .or_else(|| self.bones[cp.get()].as_deref())
            .unwrap_or_default();
        let (position, normal) =
            snapshot.sample(index, &bones[..bones.len().min(MAX_BONES)], mode)?;
        let (prev_pos, prev_orient) = self.previous_model_frame(cp);
        let prev_orient = normalize_orientation(prev_orient);
        Some((
            prev_pos + rotate(prev_orient, position),
            normalize(rotate(prev_orient, normal)),
        ))
    }

    /// Evaluates a bone-local `(position, normal)` through `bone_transforms[cp][bone_index]`.
    pub(crate) fn sample_bone(
        &self,
        cp: CpIndex,
        bone_index: u16,
        local_pos: Vec3,
        local_normal: Vec3,
    ) -> Option<(Vec3, Vec3, Quat)> {
        let bones = self.bone_transforms[cp.get()].as_deref()?;
        let bone = bones.get(usize::from(bone_index))?;
        if !bone.translation.is_finite() {
            return None;
        }
        let bone_rot = normalize_orientation(bone.orientation);
        let model_pos = bone.translation + rotate(bone_rot, local_pos);
        let model_normal = rotate(bone_rot, local_normal);
        let (root_pos, root_rot) = self.model_frame(cp);
        let world_rot = normalize_orientation(root_rot * bone_rot);
        Some((
            root_pos + rotate(root_rot, model_pos),
            normalize(rotate(root_rot, model_normal)),
            world_rot,
        ))
    }

    /// Evaluates a bone-local `(position, normal)` at the previous step's bone & CP pose.
    pub(crate) fn sample_bone_previous(
        &self,
        cp: CpIndex,
        bone_index: u16,
        local_pos: Vec3,
        local_normal: Vec3,
    ) -> Option<(Vec3, Vec3, Quat)> {
        let bones = self.previous_bone_transforms[cp.get()]
            .as_deref()
            .or_else(|| self.bone_transforms[cp.get()].as_deref())?;
        let bone = bones.get(usize::from(bone_index))?;
        if !bone.translation.is_finite() {
            return None;
        }
        let bone_rot = normalize_orientation(bone.orientation);
        let model_pos = bone.translation + rotate(bone_rot, local_pos);
        let model_normal = rotate(bone_rot, local_normal);
        let (prev_pos, prev_orient) = self.previous_model_frame(cp);
        let prev_orient = normalize_orientation(prev_orient);
        let world_rot = normalize_orientation(prev_orient * bone_rot);
        Some((
            prev_pos + rotate(prev_orient, model_pos),
            normalize(rotate(prev_orient, model_normal)),
            world_rot,
        ))
    }

    /// Projects a world-space `(pos, normal)` into the local frame of the nearest bone on `cp`.
    pub(crate) fn bind_to_nearest_bone(
        &self,
        cp: CpIndex,
        world_pos: Vec3,
        world_normal: Vec3,
    ) -> Option<(u16, Vec3, Vec3)> {
        let bones = self.bone_transforms[cp.get()].as_deref()?;
        if bones.is_empty() {
            return None;
        }
        let (root_pos, root_rot) = self.model_frame(cp);
        let inv_root = root_rot.conjugate();
        let model_pos = rotate(inv_root, world_pos - root_pos);
        let model_normal = rotate(inv_root, world_normal);
        let mut best_idx = 0usize;
        let mut best_dist = f32::INFINITY;
        for (idx, bone) in bones.iter().take(MAX_BONES).enumerate() {
            if !bone.translation.is_finite() {
                continue;
            }
            let d = bone.translation.distance_squared(model_pos);
            if d < best_dist {
                best_dist = d;
                best_idx = idx;
            }
        }
        let bone = bones.get(best_idx)?;
        let inv_rot = normalize_orientation(bone.orientation).conjugate();
        let local_pos = rotate(inv_rot, model_pos - bone.translation);
        let local_normal = normalize(rotate(inv_rot, model_normal));
        Some((best_idx as u16, local_pos, local_normal))
    }

    /// Snapshot bounding center in current world space (used to apply `CreateOnModel` scale).
    pub(crate) fn snapshot_center(&self, cp: CpIndex) -> Option<Vec3> {
        let snapshot = self[cp].snapshot.as_ref()?;
        if snapshot.points.is_empty() {
            return None;
        }
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = Vec3::splat(f32::NEG_INFINITY);
        for p in snapshot
            .points
            .iter()
            .step_by((snapshot.points.len() / 32).max(1))
        {
            lo = lo.min(p.position);
            hi = hi.max(p.position);
        }
        if !lo.is_finite() || !hi.is_finite() {
            return None;
        }
        let (root_pos, root_rot) = self.model_frame(cp);
        Some(root_pos + rotate(root_rot, (lo + hi) * 0.5))
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Skin {
    Static,
    Rigid,
    Weighted,
}

fn sample_local(point: &SnapshotPoint, bones: &[BonePose], mode: Skin) -> (Vec3, Vec3) {
    let bind = (point.position, point.normal);
    let influences = point
        .bone_indices
        .into_iter()
        .zip(point.bone_weights)
        .filter(|(_, weight)| *weight > 0.0)
        .filter_map(|(index, weight)| {
            let bone = bones.get(usize::from(index))?;
            bone.translation.is_finite().then_some((bone, weight))
        });
    match mode {
        Skin::Static => bind,
        Skin::Rigid => influences
            .reduce(|best, current| if current.1 > best.1 { current } else { best })
            .map_or(bind, |(bone, _)| transform_bone(bone, point)),
        Skin::Weighted => weighted_pose(influences, point).unwrap_or(bind),
    }
}

fn transform_bone(bone: &BonePose, point: &SnapshotPoint) -> (Vec3, Vec3) {
    let rotation = normalize_orientation(bone.orientation);
    (
        bone.translation + rotate(rotation, point.position),
        rotate(rotation, point.normal),
    )
}

fn weighted_pose<'a>(
    influences: impl Iterator<Item = (&'a BonePose, f32)> + Clone,
    point: &SnapshotPoint,
) -> Option<(Vec3, Vec3)> {
    let total: f64 = influences
        .clone()
        .map(|(_, weight)| f64::from(weight))
        .sum();
    if total == 0.0 {
        return None;
    }
    let mut position = Vec3::ZERO;
    let mut normal = Vec3::ZERO;
    for (bone, weight) in influences {
        let (bone_position, bone_normal) = transform_bone(bone, point);
        let share = (f64::from(weight) / total) as f32;
        position += bone_position * share;
        normal += bone_normal * share;
    }
    Some((position, normal))
}
