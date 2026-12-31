//! The boxes by which particles cover a body.
use gemdota_particles::{Hitbox, Hitboxes};
use std::sync::Arc;

/// Those of a model, each with the set it is in.
#[derive(Clone, Debug)]
pub struct BodyBoxes {
    parts: Vec<(Box<str>, Hitbox)>,
    /// All of them at the usual size of the body.
    usual: Arc<Hitboxes>,
}

impl BodyBoxes {
    /// None if there are none, or if one of them is not sound.
    #[must_use]
    pub fn new(parts: Vec<(Box<str>, Hitbox)>) -> Option<Self> {
        let usual = Hitboxes::new(parts.iter().map(|(set, part)| (&**set, *part)))?;
        Some(Self { parts, usual })
    }

    /// Those of a body that is drawn so many times as large as usual.
    #[must_use]
    pub fn at(&self, size: f32) -> Option<Arc<Hitboxes>> {
        if (size - 1.0).abs() < f32::EPSILON {
            return Some(Arc::clone(&self.usual));
        }
        Hitboxes::new(self.scaled(size))
    }

    fn scaled(&self, size: f32) -> impl Iterator<Item = (&str, Hitbox)> {
        self.parts.iter().map(move |(set, part)| {
            let part = Hitbox {
                bone: part.bone,
                min: part.min * size,
                max: part.max * size,
            };
            (&**set, part)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn hand() -> (Box<str>, Hitbox) {
        let [min, max] = [Vec3::new(-2.0, -1.0, 0.0), Vec3::new(4.0, 3.0, 10.0)];
        ("hands".into(), Hitbox { bone: 5, min, max })
    }

    #[test]
    fn the_boxes_of_a_larger_body_are_larger_about_the_same_joints() {
        let boxes = BodyBoxes::new(vec![hand()]).expect("a box");
        let (set, larger) = boxes.scaled(1.5).next().expect("a box");
        assert_eq!((set, larger.bone), ("hands", 5));
        assert_eq!(larger.min, Vec3::new(-3.0, -1.5, 0.0));
        assert_eq!(larger.max, Vec3::new(6.0, 4.5, 15.0));
        assert!(boxes.at(1.5).is_some());
    }

    #[test]
    fn a_body_of_its_usual_size_shares_its_boxes_and_one_without_any_has_none() {
        let boxes = BodyBoxes::new(vec![hand()]).expect("a box");
        let twice = [1.0, 1.0].map(|size| boxes.at(size).expect("boxes"));
        assert!(Arc::ptr_eq(&twice[0], &twice[1]));
        assert!(BodyBoxes::new(Vec::new()).is_none());
    }
}
