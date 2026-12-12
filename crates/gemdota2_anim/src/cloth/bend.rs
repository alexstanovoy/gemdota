//! Position-based bending. The signed inverse-mass factors are already baked
//! into PHYS, including the shared displacement of each opposite edge.
use super::*;

pub(super) struct Bend {
    pub nodes: [usize; 3],
    pub weights: [f32; 3],
    pub height: f32,
}
pub(super) struct Axial {
    pub nodes: [usize; 6],
    pub weights: [f32; 4],
    pub distance: f32,
    pub edge: f32,
    pub opposite: f32,
}

fn residual(offset: Vec3, rest: f32) -> Vec3 {
    let Some(axis) = offset.try_normalize() else {
        return Vec3::ZERO;
    };
    offset - axis * rest
}

fn move_nodes<const N: usize>(
    cloth: &Cloth,
    positions: &mut [Vec3],
    nodes: [usize; N],
    weights: [f32; N],
    delta: Vec3,
) {
    for (i, w) in nodes.into_iter().zip(weights) {
        if cloth.nodes[i].dynamic {
            positions[i] += delta * w
        }
    }
}

impl Cloth {
    pub fn bend_counts(&self) -> [usize; 2] {
        [self.bends.len(), self.axial.len()]
    }

    pub(super) fn bend(&self, positions: &mut [Vec3], scale: f32) {
        for bend in &self.bends {
            let [a, b, c] = bend.nodes.map(|i| positions[i]);
            let height = ((a - b) + (a - c)) / 3.;
            let error = residual(height, bend.height * scale);
            move_nodes(self, positions, bend.nodes, bend.weights, error);
        }
        for edge in &self.axial {
            let [a, b, c, d, e, f] = edge.nodes.map(|i| positions[i]);
            let center = a.lerp(b, edge.edge);
            let opposite = (c + d).lerp(e + f, edge.opposite) * 0.5;
            let error = residual(opposite - center, edge.distance * scale);
            let [w, x, y, z] = edge.weights;
            move_nodes(self, positions, edge.nodes, [w, x, y, y, z, z], error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zero_rest_distance_collapses_only_the_separation() {
        assert_eq!(residual(Vec3::new(3., 4., 0.), 0.), Vec3::new(3., 4., 0.));
        assert_eq!(residual(Vec3::ZERO, 0.25), Vec3::ZERO);
        assert_eq!(residual(Vec3::Y * 4., 1.), Vec3::Y * 3.);
    }
}
