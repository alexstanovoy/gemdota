//! What keeps a soft body in shape: the volume between its core and its skin, spans as long as
//! the clip has them, and a press that spreads it over the ground.
use super::*;

/// A rod as long as its ends are apart in the clip.
pub(super) struct Span {
    pub nodes: [usize; 2],
    pub weight: f32,
    pub relax: f32,
}

/// A triangle of the skin over one of the core. The three tetrahedra between them keep the sum of
/// their volumes.
pub(super) struct Prism {
    pub nodes: [usize; 6],
    /// Six times the volume of each tetrahedron counts with this sign.
    pub signs: [f32; 3],
    pub volume: f32,
}

/// Keeps a node on its side of a plane of its parent's.
pub(super) struct Side {
    pub parent: usize,
    pub child: usize,
    pub normal: Vec3,
    pub offset: f32,
    pub strength: f32,
}

/// At a height over the reference node, the clip's pose is this wide, comes to this height and
/// draws its nodes toward it so strongly.
#[derive(Clone, Copy)]
pub(super) struct Layer {
    pub height: f32,
    pub to: f32,
    pub scale: f32,
    pub strength: f32,
}

/// Presses the pose of a clip flat, whichever way the body has turned.
pub(super) struct Press {
    pub reference: usize,
    pub map: usize,
    /// From the lowest to the highest.
    pub layers: Vec<Layer>,
}

impl Press {
    fn at(&self, height: f32) -> Layer {
        let (first, last) = (self.layers[0], self.layers[self.layers.len() - 1]);
        let above = self.layers.partition_point(|layer| layer.height <= height);
        let end = if above == 0 { first } else { last };
        if above == 0 || above == self.layers.len() {
            return Layer {
                to: end.to + height - end.height,
                ..end
            };
        }
        let (low, high) = (self.layers[above - 1], self.layers[above]);
        let share = (height - low.height) / (high.height - low.height);
        let mix = |low: f32, high: f32| low + (high - low) * share;
        Layer {
            height,
            to: mix(low.to, high.to),
            scale: mix(low.scale, high.scale),
            strength: mix(low.strength, high.strength),
        }
    }
}

const TETRAHEDRA: [[usize; 4]; 3] = [[0, 1, 2, 3], [1, 2, 3, 4], [2, 3, 4, 5]];

/// Six times the volume, with a sign.
fn volume([a, b, c, d]: [Vec3; 4]) -> f32 {
    (a - d).dot((b - d).cross(c - d))
}

/// How the signed volume grows as each corner moves.
fn growth([a, b, c, d]: [Vec3; 4]) -> [Vec3; 4] {
    let [x, y, z] = [a - d, b - d, c - d];
    let [a, b, c] = [y.cross(z), z.cross(x), x.cross(y)];
    [a, b, c, -(a + b + c)]
}

impl Prism {
    pub fn new(nodes: [usize; 6], rest: [Vec3; 6], volume_at_rest: f32) -> Self {
        let signs = TETRAHEDRA.map(|corners| volume(corners.map(|corner| rest[corner])).signum());
        Self {
            nodes,
            signs,
            volume: volume_at_rest.abs() * 6.0,
        }
    }
}

/// Two seconds are enough for the largest swings to die down.
const SETTLING_STEPS: i64 = 60;
const SETTLING_STEP: i64 = 33_333;
/// A bone that moves by less units and turns by less radians has only been rounded.
const STILL: f32 = 1e-3;

impl crate::SequenceGraph {
    /// How a soft body is moved at each of its bones by coming to rest under its own weight. The
    /// ground is where the lowest layer of what presses it lies. Ropes swing for as long as they
    /// hang, and stay as the clip has them. Empty for a body that is not soft.
    pub fn settled(&self) -> Result<Vec<(usize, crate::BonePose)>, crate::DecodeError> {
        let is_soft = self.cloth().is_some_and(|cloth| !cloth.prisms.is_empty());
        let Some(mut simulation) = is_soft.then(|| ClothSim::new(self)).flatten() else {
            return Ok(Vec::new());
        };
        let invalid = |why| crate::DecodeError::InvalidValue(format!("a soft body: {why}"));
        let presses = self.cloth().into_iter().flat_map(|cloth| &cloth.presses);
        let lowest = presses.map(|press| press.layers[0].to).reduce(f32::min);
        let over_ground = Vec3::Z * -lowest.unwrap_or_default();
        let entity = glam::Mat4::from_translation(over_ground);
        let mut bones = crate::BoneMatrices::new(self);
        for step in 0..=SETTLING_STEPS {
            bones.solve(self, self.bind_pose()).map_err(invalid)?;
            let at = crate::GameTime(step * SETTLING_STEP);
            simulation.step(at, entity, &mut bones).map_err(invalid)?;
        }
        let mut clip = crate::BoneMatrices::new(self);
        clip.solve(self, self.bind_pose()).map_err(invalid)?;
        let ropes = self.cloth().into_iter().flat_map(|cloth| &cloth.ropes);
        let ropes: Vec<_> = ropes.map(|bone| bone.index()).collect();
        let settled: Vec<_> = (0..bones.model().len())
            .map(|bone| {
                let of = if ropes.contains(&bone) { &clip } else { &bones };
                of.model()[bone]
            })
            .collect();
        let in_parent = |of: &[glam::Mat4], bone: usize| match self.rig().bones[bone].parent {
            Some(parent) => of[parent].inverse() * of[bone],
            None => of[bone],
        };
        let mut moves = Vec::new();
        for bone in 0..settled.len() {
            let from = in_parent(clip.model(), bone);
            let moved = in_parent(&settled, bone) * from.inverse();
            let (_, rotation, position) = moved.to_scale_rotation_translation();
            if position.length() > STILL || rotation.angle_between(Quat::IDENTITY) > STILL {
                let moved = crate::BonePose::rigid(position.to_array(), rotation.to_array())?;
                moves.push((bone, moved));
            }
        }
        Ok(moves)
    }
}

impl Cloth {
    pub fn prism_count(&self) -> usize {
        self.prisms.len()
    }

    pub fn span_count(&self) -> usize {
        self.spans.len()
    }

    pub(super) fn press(&self, goals: &mut [glam::Mat4], strengths: &mut [f32], scale: f32) {
        strengths.fill(0.0);
        for press in &self.presses {
            let origin = goals[press.reference].w_axis.truncate();
            for node in self.free_range() {
                let weight = f32::from(self.maps[press.map].weight(node)) / 255.0;
                if weight == 0.0 {
                    continue;
                }
                let place = goals[node].w_axis.truncate();
                let from = (place - origin) / scale;
                let layer = press.at(from.z);
                let to = (from.truncate() * layer.scale).extend(layer.to);
                let pressed = place.lerp(origin + to * scale, weight);
                goals[node].w_axis = pressed.extend(1.0);
                strengths[node] = layer.strength * weight;
            }
        }
    }

    pub(super) fn keep_shape(&self, positions: &mut [Vec3], goals: &[glam::Mat4], scale: f32) {
        for span in &self.spans {
            let [a, b] = span.nodes;
            let place = |node: usize| goals[node].w_axis.truncate();
            let length = (place(b) - place(a)).length();
            let offset = positions[b] - positions[a];
            let Some(way) = offset.try_normalize() else {
                continue;
            };
            let correction = way * ((offset.length() - length) * span.relax);
            let share = match [a, b].map(|node| self.nodes[node].dynamic) {
                [false, false] => continue,
                [true, false] => 1.0,
                [false, true] => 0.0,
                [true, true] => span.weight,
            };
            positions[a] += correction * share;
            positions[b] -= correction * (1.0 - share);
        }
        for prism in &self.prisms {
            self.keep_volume(prism, positions, scale);
        }
        for side in &self.sides {
            let frame = goals[side.parent];
            let normal = frame.transform_vector3(side.normal).normalize_or_zero();
            let origin = frame.w_axis.truncate();
            let place = &mut positions[side.child];
            let depth = side.offset * scale - normal.dot(*place - origin);
            if depth > 0.0 {
                *place += normal * (depth * side.strength);
            }
        }
    }

    fn keep_volume(&self, prism: &Prism, positions: &mut [Vec3], scale: f32) {
        let mut found = 0.0;
        let mut growths = [Vec3::ZERO; 6];
        for (corners, sign) in TETRAHEDRA.into_iter().zip(prism.signs) {
            let places = corners.map(|corner| positions[prism.nodes[corner]]);
            found += volume(places) * sign;
            for (corner, growth) in corners.into_iter().zip(growth(places)) {
                growths[corner] += growth * sign;
            }
        }
        for (growth, &node) in growths.iter_mut().zip(&prism.nodes) {
            if !self.nodes[node].dynamic {
                *growth = Vec3::ZERO;
            }
        }
        let total = growths.iter().map(|way| way.length_squared()).sum::<f32>();
        if total <= f32::EPSILON {
            return;
        }
        let missing = prism.volume * scale * scale * scale - found;
        for (growth, &node) in growths.iter().zip(&prism.nodes) {
            positions[node] += *growth * (missing / total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRISM: [Vec3; 6] = [
        Vec3::ZERO,
        Vec3::X,
        Vec3::Y,
        Vec3::Z,
        Vec3::new(1.0, 0.0, 1.0),
        Vec3::new(0.0, 1.0, 1.0),
    ];

    #[test]
    fn the_tetrahedra_of_a_prism_fill_it() {
        let prism = Prism::new([0, 1, 2, 3, 4, 5], PRISM, -0.5);
        let volumes = TETRAHEDRA.map(|corners| volume(corners.map(|corner| PRISM[corner])));
        let whole: f32 = volumes.iter().zip(prism.signs).map(|(v, s)| v * s).sum();
        assert_eq!(whole, prism.volume);
        assert_eq!(whole, 3.0);
    }

    #[test]
    fn a_press_meets_its_layers_and_goes_on_past_them() {
        let layer = |height, to, scale| Layer {
            height,
            to,
            scale,
            strength: 0.0,
        };
        let press = Press {
            reference: 0,
            map: 0,
            layers: vec![layer(-10.0, -8.0, 2.0), layer(10.0, 4.0, 1.0)],
        };
        let at = |height| {
            let layer = press.at(height);
            [layer.to, layer.scale]
        };
        assert_eq!(at(-12.0), [-10.0, 2.0]);
        assert_eq!(at(-10.0), [-8.0, 2.0]);
        assert_eq!(at(0.0), [-2.0, 1.5]);
        assert_eq!(at(15.0), [9.0, 1.0]);
    }
}
