//! Pick against the displayed cut. Ray work runs on input only and widens
//! products before narrowing to map Q16.16 and Q2.30 basis vectors.
use crate::api::{Action, Input, Presented, ResidentAppearance, WorldFrame};
use alloc::vec::Vec;
use core::array::from_fn;
use dotaoss_proto::{Angle, EntityId, Fixed, UnitTemplateId, Vec2};
use gemdota_anim::{BonePose, Rotation, SequenceGraph};
use gemdota_assets::model::Lod;

const ONE: i64 = 1 << 30;
/// How far above its foot a tree can still be pointed at.
const TREE_HEIGHT: Fixed = Fixed::from_int(256);
type Vector = [i64; 3];
type Axes = [Vector; 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickError {
    Camera,
    Range,
    MissingBox,
    UnsupportedShape,
    WrongRig,
    WrongTemplate,
    NoHero,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldPoint(Vector);
impl WorldPoint {
    pub fn at(position: Vec2, height: Fixed) -> Self {
        Self([position.x.raw, position.y.raw, height.raw].map(i64::from))
    }

    pub fn from_raw(xyz: [i64; 3]) -> Self {
        Self(xyz)
    }

    pub fn raw(self) -> [i64; 3] {
        self.0
    }
}

fn heading(angle: Angle) -> [i64; 2] {
    let v = dotaoss_core::heading_of(angle);
    let [x, y] = [v.x.raw, v.y.raw].map(i64::from);
    let length = (x * x + y * y).isqrt();
    [x * ONE / length, y * ONE / length]
}

fn dot(a: Vector, b: Vector) -> i64 {
    let sum = (0..3)
        .map(|i| i128::from(a[i]) * i128::from(b[i]))
        .sum::<i128>();
    (sum >> 30) as i64
}

fn local(axes: Axes, offset: Vector) -> Vector {
    axes.map(|v| dot(v, offset))
}
fn world(axes: Axes, offset: Vector) -> Vector {
    from_fn(|i| dot(axes.map(|v| v[i]), offset))
}

fn sub(a: Vector, b: Vector) -> Vector {
    from_fn(|i| a[i] - b[i])
}
fn add(a: Vector, b: Vector) -> Vector {
    from_fn(|i| a[i] + b[i])
}

pub struct Camera {
    eye: WorldPoint,
    axes: Axes,
    size: [u32; 2],
    focal: i64,
}

impl Camera {
    /// Physical dimensions and focal length come from the displayed viewport.
    pub fn new(
        eye: WorldPoint,
        yaw: Angle,
        pitch: Angle,
        size: [u32; 2],
        focal_pixels: u32,
    ) -> Result<Self, PickError> {
        if gemdota_ui::Viewport::new(size[0] as i32, size[1] as i32).is_none() || focal_pixels == 0
        {
            return Err(PickError::Camera);
        }
        let [x, y] = heading(yaw);
        let [cos, sin] = heading(pitch);
        let axes = [
            [y, -x, 0],
            [(-x * sin) >> 30, (-y * sin) >> 30, cos],
            [(x * cos) >> 30, (y * cos) >> 30, sin],
        ];
        Ok(Self {
            eye,
            axes,
            size,
            focal: i64::from(focal_pixels) * 64,
        })
    }

    pub fn eye(&self) -> WorldPoint {
        self.eye
    }

    pub fn axes(&self) -> [[i64; 3]; 3] {
        self.axes
    }

    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    pub fn focal_q6(&self) -> i64 {
        self.focal
    }

    /// World-space point (Q16.16) along the pixel ray at positive forward depth.
    pub fn world_point_at(&self, pixel: [u32; 2], depth: Fixed) -> Result<[i64; 3], PickError> {
        if depth.raw <= 0 || pixel.iter().zip(self.size).any(|(&p, limit)| p >= limit) {
            return Err(PickError::Camera);
        }
        let point: [i64; 2] = from_fn(|i| i64::from(pixel[i]) * 64 - i64::from(self.size[i]) * 32);
        let depth = i64::from(depth.raw);
        let offset = |v: i64| {
            i64::try_from(i128::from(v) * i128::from(depth) / i128::from(self.focal))
                .map_err(|_| PickError::Range)
        };
        let ray = [offset(point[0])?, offset(-point[1])?, depth];
        Ok(add(self.eye.0, world(self.axes, ray)))
    }

    /// Project a Q16.16 world-space point into top-left physical screen Q26.6 pixel coordinates
    /// plus forward depth in Q16.16 world units (`None` if behind the camera plane).
    #[must_use]
    pub fn project_screen_q6(&self, point: [i64; 3]) -> Option<([i32; 2], i64)> {
        let [x, y, depth] = local(self.axes, sub(point, self.eye.0));
        if depth <= 0 {
            return None;
        }
        let px = i64::try_from(i128::from(x) * i128::from(self.focal) / i128::from(depth)).ok()?
            + i64::from(self.size[0]) * 32;
        let py = i64::try_from(i128::from(-y) * i128::from(self.focal) / i128::from(depth)).ok()?
            + i64::from(self.size[1]) * 32;
        let sx = i32::try_from(px).ok()?;
        let sy = i32::try_from(py).ok()?;
        Some(([sx, sy], depth))
    }
}

#[derive(Clone, Copy)]
struct Joint {
    origin: Vector,
    rotation: Rotation,
    scale: i32,
}

fn axes(rotation: Rotation) -> Axes {
    let [x, y, z, w] = rotation.bits().map(i64::from);
    let twice = |n: i64| n >> 29;
    [
        [
            ONE - twice(y * y + z * z),
            twice(x * y + w * z),
            twice(x * z - w * y),
        ],
        [
            twice(x * y - w * z),
            ONE - twice(x * x + z * z),
            twice(y * z + w * x),
        ],
        [
            twice(x * z + w * y),
            twice(y * z - w * x),
            ONE - twice(x * x + y * y),
        ],
    ]
}

impl Joint {
    fn child(self, pose: BonePose) -> Result<Self, PickError> {
        let scale = i32::try_from((i64::from(pose.scale) * i64::from(self.scale)) >> 16)
            .map_err(|_| PickError::Range)?;
        let offset = pose
            .translation
            .map(|v| (i128::from(v) * i128::from(self.scale)) >> 16);
        // At most 512 joints. Bounding individual local offsets below 2^46
        // leaves room for every parent, dot product and screen projection.
        if offset.iter().any(|x| x.unsigned_abs() > 1 << 46) {
            return Err(PickError::Range);
        }
        let offset = world(axes(self.rotation), offset.map(|x| x as i64));
        Ok(Self {
            origin: add(self.origin, offset),
            rotation: self.rotation.compose(pose.rotation),
            scale,
        })
    }
}

#[derive(Clone)]
struct Volume {
    bone: usize,
    corners: [[i32; 3]; 2],
    translation_only: bool,
}

#[derive(Clone)]
pub struct PickMesh {
    template: UnitTemplateId,
    scale: i32,
    volumes: Vec<Volume>,
    joints: Vec<Joint>,
    parents: Vec<Option<usize>>,
}

impl ResidentAppearance<'_> {
    /// Resolve authored names once. An unknown shape must not turn into a hit.
    pub fn pick_mesh(
        &self,
        graph: &SequenceGraph,
        lod: Lod,
        mask: u64,
        set: &str,
    ) -> Result<PickMesh, PickError> {
        PickMesh::from_model(
            self.template(),
            self.appearance.scale.q16(),
            self.model,
            graph,
            lod,
            mask,
            set,
        )
    }
}

impl PickMesh {
    /// Have it be of the size at which a unit is drawn now, in Q16.16 of its model.
    pub fn resize(&mut self, scale: i32) {
        self.scale = scale.max(1);
    }

    /// Resolve authored hitbox volumes directly from a verified resident model and rig.
    pub fn from_model(
        template: UnitTemplateId,
        scale: i32,
        model: &gemdota_assets::Model,
        graph: &SequenceGraph,
        lod: Lod,
        mask: u64,
        set: &str,
    ) -> Result<PickMesh, PickError> {
        let bones = &graph.rig().bones;
        if model.bones.len() != bones.len()
            || model.bones.iter().zip(bones).any(|(a, b)| a.name != b.name)
        {
            return Err(PickError::WrongRig);
        }
        let mut volumes = Vec::new();
        for hit in model
            .visible(lod, mask)
            .flat_map(|mesh| &mesh.hitboxes)
            .filter(|hit| hit.set == set)
        {
            if hit.shape > 2 || hit.radius < 0 {
                return Err(PickError::UnsupportedShape);
            }
            let bone = graph.bone(&hit.bone).ok_or(PickError::WrongRig)?.index();
            let [lo, hi] = hit.ordered_corners();
            let r = hit.radius;
            let corners = if r > 0 {
                [
                    lo.map(|c| c.saturating_sub(r)),
                    hi.map(|c| c.saturating_add(r)),
                ]
            } else {
                [lo, hi]
            };
            volumes.push(Volume {
                bone,
                corners,
                translation_only: hit.translation_only,
            });
        }
        if volumes.is_empty() {
            return Err(PickError::MissingBox);
        }
        Ok(PickMesh {
            template,
            scale,
            volumes,
            joints: Vec::with_capacity(bones.len()),
            parents: bones.iter().map(|b| b.parent).collect(),
        })
    }
    fn pose(&mut self, locals: &[BonePose]) -> Result<(), PickError> {
        if self.parents.len() != locals.len() {
            return Err(PickError::WrongRig);
        }
        let root = Joint {
            origin: [0; 3],
            rotation: Rotation::IDENTITY,
            scale: self.scale,
        };
        self.joints.clear();
        for (&parent, &pose) in self.parents.iter().zip(locals) {
            let joint = parent.map_or(root, |p| self.joints[p]);
            self.joints.push(joint.child(pose)?);
        }
        Ok(())
    }
}

/// Fraction of the ground-clipped segment, with an exact far endpoint.
fn entry(start: Vector, end: Vector, bounds: [Vector; 2]) -> Option<u64> {
    let (mut near, mut far) = (0i128, 1i128 << 32);
    for i in 0..3 {
        let a = i128::from(start[i]);
        let d = i128::from(end[i]) - a;
        let [lo, hi] = bounds.map(|b| (i128::from(b[i]) - a) << 32);
        if d == 0 {
            if lo > 0 || hi < 0 {
                return None;
            }
            continue;
        }
        let (lo, hi, d) = if d > 0 { (lo, hi, d) } else { (-hi, -lo, -d) };
        near = near.max(-(-lo).div_euclid(d));
        far = far.min(hi.div_euclid(d));
        if near > far {
            return None;
        }
    }
    Some(near as u64)
}

pub struct Picker<'f, 'w> {
    frame: &'f WorldFrame<'w>,
    camera: &'f Camera,
    point: [i64; 2],
    end: Vector,
    nearest: Option<(u64, EntityId)>,
    nearest_pickup: Option<(u64, EntityId, PickupKind)>,
    active_unit: Option<EntityId>,
}

impl<'w> WorldFrame<'w> {
    pub fn picker<'f>(
        &'f self,
        camera: &'f Camera,
        pixel: [u32; 2],
        ground_depth: Fixed,
    ) -> Result<Picker<'f, 'w>, PickError> {
        if ground_depth.raw <= 0 || pixel.iter().zip(camera.size).any(|(&p, limit)| p >= limit) {
            return Err(PickError::Camera);
        }
        let point: [i64; 2] =
            from_fn(|i| i64::from(pixel[i]) * 64 - i64::from(camera.size[i]) * 32);
        let depth = i64::from(ground_depth.raw);
        let offset = |v: i64| {
            i64::try_from(i128::from(v) * i128::from(depth) / i128::from(camera.focal))
                .map_err(|_| PickError::Range)
        };
        let ray = [offset(point[0])?, offset(-point[1])?, depth];
        let end = add(camera.eye.0, world(camera.axes, ray));
        Ok(Picker {
            frame: self,
            camera,
            point,
            end,
            nearest: None,
            nearest_pickup: None,
            active_unit: None,
        })
    }
}

/// The ally setting belongs to the user. An explicit attack command bypasses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AllyClick {
    Follow,
    FollowOrDeny,
    Move,
}

impl Picker<'_, '_> {
    pub(crate) fn hud_point(
        &self,
        viewport: gemdota_ui::Viewport,
    ) -> Option<[gemdota_ui::LayoutUnit; 2]> {
        let (origin, size) = viewport.physical_bounds();
        if self.camera.size != size.map(|x| x as u32) {
            return None;
        }
        let pixel = |i: usize| ((self.point[i] + i64::from(size[i]) * 32) / 64) as i32 + origin[i];
        Some(viewport.point(pixel(0), pixel(1)))
    }

    pub(crate) fn frame(&self) -> &WorldFrame<'_> {
        self.frame
    }

    /// The terrain endpoint for this exact camera and physical cursor.
    pub fn ground(&self) -> Result<Vec2, PickError> {
        let component = |v: i64| {
            i32::try_from(v)
                .map(|raw| Fixed { raw })
                .map_err(|_| PickError::Range)
        };
        Ok(Vec2 {
            x: component(self.end[0])?,
            y: component(self.end[1])?,
        })
    }

    /// The standing tree under the cursor: the first one the ray passes on its way to the ground.
    pub fn tree(&self) -> Option<Vec2> {
        let ground = self.ground().ok()?;
        let eye = self.camera.eye.0;
        let rise = (eye[2] - self.end[2]).max(1);
        let crown = i64::from(TREE_HEIGHT.raw).min(rise);
        let above = |axis: usize| -> Option<Fixed> {
            let shift = i128::from(eye[axis] - self.end[axis]) * i128::from(crown);
            let raw = i128::from(self.end[axis]) + shift / i128::from(rise);
            Some(Fixed {
                raw: i32::try_from(raw).ok()?,
            })
        };
        let above = Vec2 {
            x: above(0)?,
            y: above(1)?,
        };
        let terrain = dotaoss_core::terrain_of(dotaoss_core::map_of(self.frame.map_id()));
        let rooted = terrain.tree_positions();
        let rooted = crate::sight::standing_rooted(&rooted, self.frame.felled_trees());
        let radius = Fixed::from_int(dotaoss_core::rules::TREE_RADIUS).squared_radius_raw()?;
        rooted
            .chain(self.frame.planted_trees().iter().map(|t| t.pos))
            .filter(|&tree| dotaoss_core::segment_distance_squared(tree, ground, above) <= radius)
            .min_by_key(|&tree| tree.distance_squared(above))
    }

    pub fn attack(&self) -> Result<Input, PickError> {
        if let Some(pickup) = self.pickup() {
            return Ok(pickup.attack());
        }
        if let Some(hit) = self.hit() {
            return Ok(hit.attack());
        }
        Ok(Input::Play(
            self.frame.presented(),
            Action::Attack(dotaoss_proto::Target::Pos(self.ground()?)),
        ))
    }

    pub fn set_active_unit(&mut self, unit: Option<EntityId>) {
        self.active_unit = unit;
    }

    pub fn context(
        &self,
        seat: dotaoss_proto::SlotId,
        allies: AllyClick,
    ) -> Result<Input, PickError> {
        self.context_for(seat, allies, self.active_unit)
    }

    pub fn context_for(
        &self,
        seat: dotaoss_proto::SlotId,
        allies: AllyClick,
        active_unit: Option<EntityId>,
    ) -> Result<Input, PickError> {
        let actor = active_unit
            .and_then(|id| self.frame.unit(id))
            .map(|u| u.observation())
            .filter(|u| self.frame.unit_controllable_by(u, seat))
            .or_else(|| self.frame.hero(seat).map(|h| h.observation()));
        let Some(actor) = actor else {
            return Err(PickError::NoHero);
        };
        if let Some(pickup) = self.pickup() {
            return Ok(pickup.take());
        }
        if let Some(hit) = self.hit()
            && hit.id != actor.id
        {
            let target = self
                .frame
                .unit(hit.id)
                .expect("picker retains its immutable cut");
            if target.observation().kind == dotaoss_proto::UnitKind::LotusPool {
                return Ok(Input::Play(hit.stamp, Action::Follow(hit.id)));
            }
            if target.observation().team != actor.team || allies == AllyClick::FollowOrDeny {
                return Ok(hit.attack());
            }
            if allies == AllyClick::Follow {
                return Ok(Input::Play(hit.stamp, Action::Follow(hit.id)));
            }
        }
        Ok(Input::Play(
            self.frame.presented(),
            Action::Move(self.ground()?),
        ))
    }

    /// Whether the cursor is on the boxes of a unit in this pose. Of all that it is on, the one whose
    /// box begins nearest to the eye is picked, whoever that is.
    pub fn consider(
        &mut self,
        id: EntityId,
        mesh: &mut PickMesh,
        pose: &[BonePose],
        height: Fixed,
    ) -> Result<(), PickError> {
        self.consider_posed(id, mesh, pose, height, true)
    }

    /// Like [`Self::consider`] for a unit currently displaying a copied hero form whose visual
    /// rig differs from `UnitView.template` (e.g. Morphling wearing another hero's body).
    pub fn consider_form(
        &mut self,
        id: EntityId,
        mesh: &mut PickMesh,
        pose: &[BonePose],
        height: Fixed,
    ) -> Result<(), PickError> {
        self.consider_posed(id, mesh, pose, height, false)
    }

    fn consider_posed(
        &mut self,
        id: EntityId,
        mesh: &mut PickMesh,
        pose: &[BonePose],
        height: Fixed,
        check_template: bool,
    ) -> Result<(), PickError> {
        let Some(sample) = self.frame.unit(id) else {
            return Ok(());
        };
        if check_template && sample.observation().template != Some(mesh.template) {
            return Err(PickError::WrongTemplate);
        }
        mesh.pose(pose)?;
        let transform = sample.transform();
        let [x, y] = heading(Angle {
            brads: transform.facing,
        });
        let yaw = [[x, y, 0], [-y, x, 0], [0, 0, ONE]];
        let root = [transform.xy[0], transform.xy[1], height.raw].map(i64::from);
        for hit in &mesh.volumes {
            let joint = mesh.joints[hit.bone];
            if joint.scale <= 0 {
                continue;
            }
            let origin = add(root, world(yaw, joint.origin));
            let basis = if hit.translation_only {
                axes(Rotation::IDENTITY)
            } else {
                axes(joint.rotation).map(|v| world(yaw, v))
            };
            let corners = hit
                .corners
                .map(|corner| corner.map(|c| (i64::from(c) * i64::from(joint.scale)) >> 16));
            let unproject = |p| local(basis, sub(p, origin));
            let local_eye = unproject(self.camera.eye.0);
            let local_end = unproject(self.end);
            if let Some(depth) = entry(local_eye, local_end, corners) {
                self.record_hit(id, depth);
            }
        }
        Ok(())
    }

    /// World-space bounding cylinder/box picking fallback for visible units without a
    /// skinned `PickMesh` (towers, barracks, ancient, wards, buildings, unhydrated rigs).
    pub fn consider_bounds(
        &mut self,
        id: EntityId,
        height: Fixed,
        radius: Fixed,
        vertical_extent: Fixed,
    ) {
        let Some(sample) = self.frame.unit(id) else {
            return;
        };
        if sample.observation().hp <= 0 {
            return;
        }
        let transform = sample.transform();
        let origin = [transform.xy[0], transform.xy[1], height.raw].map(i64::from);
        let r = i64::from(radius.raw.max(32 << 16));
        let h = i64::from(vertical_extent.raw.max(64 << 16));
        let corners = [[-r, -r, 0], [r, r, h]];
        let local_eye = sub(self.camera.eye.0, origin);
        let local_end = sub(self.end, origin);
        if let Some(depth) = entry(local_eye, local_end, corners) {
            self.record_hit(id, depth);
        }
    }

    /// World-space bounding box picking for visible ground runes and dropped items.
    pub fn consider_pickup(
        &mut self,
        id: EntityId,
        kind: PickupKind,
        pos: Vec2,
        height: Fixed,
        radius: Fixed,
        vertical_extent: Fixed,
    ) {
        let origin = [pos.x.raw, pos.y.raw, height.raw].map(i64::from);
        let r = i64::from(radius.raw.max(32 << 16));
        let h = i64::from(vertical_extent.raw.max(48 << 16));
        let corners = [[-r, -r, 0], [r, r, h]];
        let local_eye = sub(self.camera.eye.0, origin);
        let local_end = sub(self.end, origin);
        if let Some(depth) = entry(local_eye, local_end, corners) {
            let hit = (depth, id, kind);
            if self
                .nearest_pickup
                .is_none_or(|(best_depth, best_id, _)| (depth, id) < (best_depth, best_id))
            {
                self.nearest_pickup = Some(hit);
            }
        }
    }

    fn record_hit(&mut self, id: EntityId, depth: u64) {
        let hit = (depth, id);
        if self.nearest.is_none_or(|nearest| hit < nearest) {
            self.nearest = Some(hit);
        }
    }

    pub fn hit(&self) -> Option<Picked> {
        let (_, id) = self.nearest?;
        Some(Picked {
            stamp: self.frame.presented(),
            id,
        })
    }

    /// Nearest picked ground rune or dropped item, when closer to the camera than any picked unit.
    pub fn pickup(&self) -> Option<PickedPickup> {
        let (depth, id, kind) = self.nearest_pickup?;
        if self
            .nearest
            .is_some_and(|(unit_depth, _)| unit_depth <= depth)
        {
            return None;
        }
        Some(PickedPickup {
            stamp: self.frame.presented(),
            id,
            kind,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickupKind {
    Rune,
    Loot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickedPickup {
    stamp: Presented,
    id: EntityId,
    kind: PickupKind,
}

impl PickedPickup {
    pub fn id(self) -> EntityId {
        self.id
    }
    pub fn kind(self) -> PickupKind {
        self.kind
    }
    pub fn take(self) -> Input {
        Input::Play(self.stamp, crate::api::Action::Take(self.id))
    }
    pub fn attack(self) -> Input {
        Input::Play(
            self.stamp,
            crate::api::Action::Attack(dotaoss_proto::Target::Unit(self.id)),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Picked {
    stamp: Presented,
    id: EntityId,
}
impl Picked {
    pub fn id(self) -> EntityId {
        self.id
    }
    pub fn select(self) -> Input {
        Input::Select(self.stamp, self.id)
    }
    pub fn toggle_select(self) -> Input {
        Input::ToggleSelect(self.stamp, self.id)
    }
    pub fn cast(self, slot: dotaoss_proto::AbilitySlot) -> Input {
        Input::Play(
            self.stamp,
            crate::api::Action::Cast(slot, dotaoss_proto::Target::Unit(self.id)),
        )
    }
    pub fn attack(self) -> Input {
        Input::Play(
            self.stamp,
            crate::api::Action::Attack(dotaoss_proto::Target::Unit(self.id)),
        )
    }
}
