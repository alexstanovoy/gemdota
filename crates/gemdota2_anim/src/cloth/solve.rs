//! Secondary motion at host-supplied game-time anchors. Clone this state for a
//! seek checkpoint. Advancing is separate from repeated rendering of one anchor.
use super::*;
use crate::{BoneMatrices, GameTime};
use glam::{Mat3, Mat4};

#[derive(Clone)]
pub struct ClothSim<'a> {
    graph: &'a SequenceGraph,
    cloth: &'a Cloth,
    last: Option<GameTime>,
    goals: Vec<Mat4>,
    /// How far each node goes toward its goal in a step, for the sake of a press.
    pressed: Vec<f32>,
    controls: Vec<effect::Control>,
    positions: Vec<Vec3>,
    previous: Vec<Vec3>,
    velocity: Vec<Vec3>,
    local: Vec<Vec3>,
    orientations: Vec<Option<Quat>>,
    fitted: Vec<Quat>,
    output: Vec<Option<Mat4>>,
    original: Vec<Mat4>,
}

impl<'a> ClothSim<'a> {
    pub fn new(graph: &'a SequenceGraph) -> Option<Self> {
        let cloth = graph.cloth()?;
        let n = cloth.node_count();
        let bones = graph.bind_pose().len();
        Some(Self {
            graph,
            cloth,
            last: None,
            goals: vec![Mat4::IDENTITY; n],
            pressed: vec![0.0; n],
            controls: vec![effect::Control::default(); n],
            positions: vec![Vec3::ZERO; n],
            previous: vec![Vec3::ZERO; n],
            velocity: vec![Vec3::ZERO; n],
            local: vec![Vec3::ZERO; n],
            orientations: vec![None; n],
            fitted: vec![Quat::IDENTITY; cloth.fits.len()],
            output: vec![None; bones],
            original: vec![Mat4::IDENTITY; bones],
        })
    }

    /// The host indicates a discontinuity (including lost disclosure) explicitly.
    pub fn reset(&mut self) {
        self.last = None;
        self.output.fill(None);
        self.fitted.fill(Quat::IDENTITY);
        self.velocity.fill(Vec3::ZERO);
    }

    /// Pass a fresh visual palette from the analytic pose, never a pick palette.
    /// Identical anchors and input poses give identical results, including on pause.
    pub fn step(
        &mut self,
        at: GameTime,
        entity: Mat4,
        bones: &mut BoneMatrices,
    ) -> Result<(), &'static str> {
        self.controls.fill(effect::Control::default());
        self.advance(at, entity, bones)
    }

    /// Evaluate the active ANIM markers against this model's PHYS definitions.
    /// Returns the number of requests that could not resolve on this part.
    pub fn step_animated(
        &mut self,
        at: GameTime,
        entity: Mat4,
        bones: &mut BoneMatrices,
        state: crate::AnimState<'_>,
    ) -> Result<usize, &'static str> {
        self.controls.fill(effect::Control::default());
        let at = state
            .physics_anchor(at)
            .ok_or("cloth and animation timestamps differ")?;
        let mut missing = 0;
        let own = std::ptr::eq(self.graph, state.graph());
        state.cloth_cues(|cue, weight| {
            if (own || cue.hierarchy) && !self.cloth.apply(&mut self.controls, cue, weight, entity)
            {
                missing += 1
            }
        });
        self.advance(at, entity, bones)?;
        Ok(missing)
    }

    fn advance(
        &mut self,
        at: GameTime,
        entity: Mat4,
        bones: &mut BoneMatrices,
    ) -> Result<(), &'static str> {
        if bones.model.len() != self.output.len() {
            return Err("cloth skeleton length differs");
        }
        let scale = entity.x_axis.truncate().length();
        let determinant = entity.determinant();
        if !entity.is_finite()
            || !determinant.is_finite()
            || determinant == 0.0
            || !scale.is_finite()
        {
            return Err("invalid cloth model transform");
        }
        if let Some(last) = self.last {
            if at < last {
                return Err("cloth time moved backwards");
            }
            if at == last {
                return self.write(bones);
            }
        }
        let inverse = entity.inverse();
        if !inverse.is_finite() {
            return Err("invalid cloth inverse");
        }
        self.anchors(entity, bones);
        self.cloth.press(&mut self.goals, &mut self.pressed, scale);
        let last = self.last.replace(at);
        let Some(last) = last else {
            for (position, goal) in self.positions.iter_mut().zip(&self.goals) {
                *position = goal.w_axis.truncate()
            }
            return Ok(());
        };
        let dt = at.0.abs_diff(last.0) as f32 / 1_000_000.0;
        self.integrate(dt, scale);
        let floor = entity.w_axis.z + self.cloth.floor_radius * scale;
        for _ in 0..self.cloth.iterations {
            self.relax(scale, floor)
        }
        for i in 0..self.positions.len() {
            self.local[i] = inverse.transform_point3(self.positions[i]);
            self.velocity[i] = (self.positions[i] - self.previous[i]) / dt;
            if !self.local[i].is_finite() || !self.velocity[i].is_finite() {
                self.reset();
                return Err("non-finite cloth simulation");
            }
        }
        self.reconstruct(bones);
        for (i, c) in self.controls.iter().enumerate() {
            if c.overlay > 0.0
                && let Some(bone) = self.cloth.nodes[i].bone
                && let Some(m) = &mut self.output[bone.index()]
            {
                let weight = c.overlay.clamp(0.0, 1.0);
                let animated = bones.model[bone.index()];
                if m.determinant() != 0.0 && animated.determinant() != 0.0 {
                    let (sa, qa, pa) = m.to_scale_rotation_translation();
                    let (sb, qb, pb) = animated.to_scale_rotation_translation();
                    *m = Mat4::from_scale_rotation_translation(
                        sa.lerp(sb, weight),
                        qa.slerp(qb, weight),
                        pa.lerp(pb, weight),
                    );
                }
            }
        }
        self.write(bones)
    }

    fn anchors(&mut self, entity: Mat4, bones: &BoneMatrices) {
        for (goal, node) in self.goals.iter_mut().zip(&self.cloth.nodes) {
            let model = node.bone.map_or_else(
                || Mat4::from_rotation_translation(node.orientation, node.rest),
                |i| bones.model[i.index()],
            );
            *goal = entity * model;
        }
        for co in &self.cloth.offsets {
            let target = self.goals[co.parent].transform_point3(co.offset);
            let child = &mut self.goals[co.child].w_axis;
            *child = child.lerp(target.extend(1.0), co.weight);
        }
    }

    fn integrate(&mut self, dt: f32, scale: f32) {
        self.previous.copy_from_slice(&self.positions);
        for (i, node) in self.cloth.nodes.iter().enumerate() {
            let goal = self.goals[i].w_axis.truncate();
            if !node.dynamic {
                self.positions[i] = goal;
                continue;
            }
            let damping = libm::expf(-node.damping.max(0.0) * dt);
            let control = self.controls[i];
            let force = node.force * (1.0 + control.stiffness).max(0.0);
            let acceleration = (goal - self.positions[i]) * force
                - Vec3::Z * (node.gravity * scale)
                + control.wind;
            let velocity = self.velocity[i] * damping + acceleration * dt;
            let next = self.positions[i] + velocity * dt;
            let attraction = (1.0 - libm::expf(-node.attraction.max(0.0) * dt))
                .max(control.stiffness.clamp(0.0, 1.0))
                .max(self.pressed[i]);
            self.positions[i] = next.lerp(goal, attraction);
        }
        for follow in &self.cloth.follows {
            let delta = self.positions[follow.parent] - self.previous[follow.parent];
            self.positions[follow.child] += delta * follow.weight;
        }
    }

    fn relax(&mut self, scale: f32, floor: f32) {
        let cloth = self.cloth;
        for rod in cloth.rods.iter().chain(&cloth.surface.edges) {
            let a = cloth.nodes[rod.a].dynamic;
            let b = cloth.nodes[rod.b].dynamic;
            let wa = match (a, b) {
                (false, false) => continue,
                (true, false) => 1.0,
                (false, true) => 0.0,
                (true, true) => rod.weight,
            };
            let delta = self.positions[rod.b] - self.positions[rod.a];
            let d = delta.length();
            if d == 0.0 {
                continue;
            }
            let target = d.clamp(rod.min * scale, rod.max * scale);
            let correction = delta * ((d - target) * rod.relax / d);
            self.positions[rod.a] += correction * wa;
            self.positions[rod.b] -= correction * (1.0 - wa);
        }
        cloth.bend(&mut self.positions, scale);
        cloth.keep_shape(&mut self.positions, &self.goals, scale);
        for cap in &cloth.colliders {
            let frame = self.goals[cap.node];
            let a = frame.transform_point3(cap.a);
            let ab = frame.transform_point3(cap.b) - a;
            let len2 = ab.length_squared();
            for i in cloth.free_range() {
                if !cap.filter.eligible(cloth, i) {
                    continue;
                }
                let pos = &mut self.positions[i];
                let t = if len2 > 0.0 {
                    ((*pos - a).dot(ab) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let center = a + ab * t;
                let radius = (cap.r0 + (cap.r1 - cap.r0) * t + cloth.nodes[i].radius) * scale;
                let diff = *pos - center;
                let distance = diff.length_squared();
                if distance > 0.0 && distance < radius * radius {
                    *pos = center + diff * (radius / distance.sqrt())
                }
            }
        }
        for collider in &cloth.boxes {
            let frame = self.goals[collider.node]
                * Mat4::from_rotation_translation(collider.rotation, collider.center);
            if frame.determinant() == 0.0 {
                continue;
            }
            let inverse = frame.inverse();
            for i in cloth.free_range() {
                if !collider.filter.eligible(cloth, i) {
                    continue;
                }
                let mut p = inverse.transform_point3(self.positions[i]);
                let extent = collider.half_size + Vec3::splat(cloth.nodes[i].radius);
                let d = extent - p.abs();
                if d.min_element() > 0.0 {
                    let axis = if d.x <= d.y && d.x <= d.z {
                        0
                    } else if d.y <= d.z {
                        1
                    } else {
                        2
                    };
                    p[axis] = extent[axis].copysign(p[axis]);
                    self.positions[i] = frame.transform_point3(p);
                }
            }
        }
        for limit in &cloth.limits {
            let target = self.goals[limit.goal].w_axis.truncate();
            let p = &mut self.positions[limit.node];
            let offset = *p - target;
            let radius = limit.max * scale;
            if offset.length_squared() > radius * radius {
                *p = p.lerp(target + offset.normalize() * radius, limit.relax);
            }
        }
        for &node in &cloth.floor_nodes {
            self.positions[node].z = self.positions[node]
                .z
                .max(floor + self.controls[node].ground * scale)
        }
    }

    // Swing aligns the rest segment with the simulated one. Transfer only the
    // twist around that axis from the other endpoint, in authored chain order.
    fn solve_twists(&mut self, bones: &BoneMatrices) {
        let nodes = &self.cloth.nodes;
        let initial = |i: usize| {
            nodes[i]
                .bone
                .and_then(|bone| {
                    let m = bones.model[bone.index()];
                    (m.determinant() != 0.0).then(|| m.to_scale_rotation_translation().1)
                })
                .filter(|q| q.is_finite())
                .unwrap_or(nodes[i].orientation)
        };
        for joint in &self.cloth.twists {
            let (a, b) = (joint.orient, joint.end);
            let Some(axis) = (self.local[b] - self.local[a]).try_normalize() else {
                continue;
            };
            let Some(rest) = (nodes[b].rest - nodes[a].rest).try_normalize() else {
                continue;
            };
            let mut q = self.orientations[a].unwrap_or_else(|| initial(a));
            if joint.swing > 0.0 {
                let direction = (q * nodes[a].orientation.inverse()) * rest;
                let swing = Quat::from_rotation_arc(direction.normalize(), axis);
                q = q.slerp(swing * q, joint.swing.clamp(0., 1.));
            }
            if joint.twist > 0.0 {
                let end = self.orientations[b].unwrap_or_else(|| initial(b));
                let correction =
                    end * nodes[b].orientation.inverse() * nodes[a].orientation * q.inverse();
                let v = axis * axis.dot(correction.xyz());
                let twist = Quat::from_xyzw(v.x, v.y, v.z, correction.w);
                if twist.length_squared() > 0.0 {
                    q = q.slerp(twist.normalize() * q, joint.twist.clamp(0., 1.));
                }
            }
            if q.is_finite() {
                self.orientations[a] = Some(q.normalize());
                if a < self.cloth.pinned
                    && let Some(bone) = nodes[a].bone
                {
                    self.output[bone.index()] = Some(Mat4::from_rotation_translation(
                        q.normalize(),
                        self.local[a],
                    ));
                }
            }
        }
    }

    fn reconstruct(&mut self, bones: &BoneMatrices) {
        self.orientations.fill(None);
        self.output.fill(None);
        let cloth = self.cloth;
        // Basis axes are authored Y-primary. Re-orthogonalize X after removing shear.
        for basis in &cloth.bases {
            let axis = |[a, b]: [usize; 2]| self.local[b] - self.local[a];
            let Some(y) = axis(basis.y).try_normalize() else {
                continue;
            };
            let Some(z) = axis(basis.x).cross(y).try_normalize() else {
                continue;
            };
            let q = Quat::from_mat3(&Mat3::from_cols(y.cross(z), y, z)) * basis.adjust;
            self.orientations[basis.node] = Some(q.normalize());
        }
        self.solve_twists(bones);
        // Some rigs drive the dynamic bones themselves, without a fitted node.
        for i in cloth.free_range() {
            if let Some(id) = cloth.nodes[i].bone {
                let mut model = bones.model[id.index()];
                if let Some(q) = self.orientations[i] {
                    model = Mat4::from_quat(q)
                }
                model.w_axis = self.local[i].extend(1.0);
                self.output[id.index()] = Some(model)
            }
        }
        for r in &cloth.reverse {
            if let (Some(id), Some(q)) = (cloth.nodes[r.bone].bone, self.orientations[r.bone]) {
                let p = self.local[r.target] - q * r.offset;
                self.output[id.index()] = Some(Mat4::from_rotation_translation(q, p));
            }
        }
        for (fit, rotation) in cloth.fits.iter().zip(&mut self.fitted) {
            let Some(bone) = cloth.nodes[fit.node].bone else {
                continue;
            };
            let weights = &cloth.weights[fit.weights.clone()];
            let total = weights.iter().map(|&(_, w)| w).sum::<f32>();
            if total <= 0.0 {
                continue;
            }
            let center = weights
                .iter()
                .map(|&(i, w)| self.local[i] * w)
                .sum::<Vec3>()
                / total;
            let mut cov = Mat3::ZERO;
            for &(i, w) in weights {
                let p = self.local[i] - center;
                let q = (cloth.nodes[i].rest - fit.center) * w;
                cov.x_axis += p * q.x;
                cov.y_axis += p * q.y;
                cov.z_axis += p * q.z;
            }
            *rotation = extract_rotation(cov, *rotation);
            let q = (*rotation * fit.rotation).normalize();
            let p = center + *rotation * fit.position;
            self.output[bone.index()] = Some(Mat4::from_rotation_translation(q, p));
        }
    }

    fn write(&mut self, bones: &mut BoneMatrices) -> Result<(), &'static str> {
        self.original.copy_from_slice(&bones.model);
        for (i, bone) in self.graph.rig().bones.iter().enumerate() {
            let model = if let Some(m) = self.output[i] {
                m
            } else if let Some(p) = bone.parent
                && bones.model[p] != self.original[p]
            {
                if self.original[p].determinant() == 0.0 {
                    return Err("singular cloth parent");
                }
                bones.model[p] * self.original[p].inverse() * self.original[i]
            } else {
                continue;
            };
            let skinned = model * self.graph.inverse_bind()[i];
            if !model.is_finite() || !skinned.is_finite() {
                return Err("non-finite cloth output");
            }
            bones.model[i] = model;
            bones.palette[i] = skinned;
        }
        Ok(())
    }
}
/// Matthias Müller's iterative quaternion polar decomposition: finds the unit rotation `q`
/// closest to 3×3 covariance matrix `a`, warm-started from `initial`.
fn extract_rotation(a: Mat3, initial: Quat) -> Quat {
    let mut q = if initial.is_finite() && initial.length_squared() > 1e-8 {
        initial.normalize()
    } else {
        Quat::IDENTITY
    };
    for _ in 0..8 {
        let r = Mat3::from_quat(q);
        let num = r.x_axis.cross(a.x_axis) + r.y_axis.cross(a.y_axis) + r.z_axis.cross(a.z_axis);
        let den = r.x_axis.dot(a.x_axis) + r.y_axis.dot(a.y_axis) + r.z_axis.dot(a.z_axis);
        let omega = num / (den.abs() + 1e-6);
        let w = omega.length();
        if w < 1e-5 {
            break;
        }
        q = (Quat::from_axis_angle(omega / w, w) * q).normalize();
    }
    q
}
