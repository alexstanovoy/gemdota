//! The particle systems that items have about them, such as the glow of eyes, and where on whoever
//! wears an item its systems are.
use super::{
    Install, Plan,
    math::{fadd, fmul, fsub, rotate},
};
use crate::{Error, Result};
use gemdota_assets::{BodyPlace, BodyPoint, NamedParticle, WornEffect, texture::Class};
use heatel::{
    keyvalues::Kv,
    model::ModelRig,
    particle::{ControlPointDriver, control_point_configurations},
};
use std::collections::BTreeMap;

/// The points a system names for a body that has it on.
const CONFIG: &str = "preview";
const UNTURNED: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// Where `items_game.txt` puts the systems it knows, by their paths.
#[derive(Default)]
pub(super) struct AttachTable(BTreeMap<String, Vec<Point>>);

#[derive(Clone, Debug, PartialEq)]
struct Point {
    index: u8,
    /// As Dota's attach types say: `point_follow`, `absorigin_follow` and so on.
    kind: String,
    attachment: Option<String>,
    of: Owner,
    offset: [f32; 3],
    turn: [f32; 4],
}

/// Whose model has the attachment of a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owner {
    Wearer,
    Item,
}

impl Owner {
    /// `self` is the item, with or without all others that are worn, and `parent` who wears it.
    fn named(name: Option<&str>) -> Self {
        match name {
            Some(name) if name.starts_with("self") => Self::Item,
            _ => Self::Wearer,
        }
    }
}

impl AttachTable {
    pub fn read(game: &Kv) -> Result<Self> {
        let mut table = BTreeMap::new();
        for (_, entry) in game.children_of("attribute_controlled_attached_particles") {
            let Some(system) = entry.nonempty("system") else {
                continue;
            };
            let of = Owner::named(entry.nonempty("attach_entity"));
            let point = |index, kind: &str| Point {
                index,
                kind: kind.to_owned(),
                attachment: None,
                of,
                offset: [0.0; 3],
                turn: UNTURNED,
            };
            // The first point is where the whole of it is, unless it has a place of its own.
            let whole = entry.nonempty("attach_type").unwrap_or("absorigin_follow");
            let mut points = BTreeMap::from([(0, point(0, whole))]);
            for (_, own) in entry.children_of("control_points") {
                let index = own.nonempty("control_point_index").unwrap_or("0");
                let index: u8 = index
                    .parse()
                    .map_err(|_| Error::Invalid("control point of an item's particles"))?;
                let kind = own.nonempty("attach_type").unwrap_or("absorigin_follow");
                let offset = own.nonempty("position").map(numbers).transpose()?;
                let own = Point {
                    attachment: own.nonempty("attachment").map(str::to_owned),
                    offset: offset.unwrap_or_default(),
                    ..point(index, kind)
                };
                points.insert(index, own);
            }
            table
                .entry(system.to_owned())
                .or_insert_with(|| points.into_values().collect());
        }
        Ok(Self(table))
    }

    /// What it says of a system, or else what the system says itself.
    fn points(&self, install: &Install, system: &str) -> Result<Vec<Point>> {
        if let Some(points) = self.0.get(system) {
            return Ok(points.clone());
        }
        let configs = install.resource(system, |file| Ok(control_point_configurations(file)?))?;
        let config = configs.into_iter().find(|config| config.name == CONFIG);
        let drivers = config.map_or_else(Vec::new, |config| config.drivers);
        Ok(drivers.iter().map(point_of).collect())
    }
}

fn numbers(text: &str) -> Result<[f32; 3]> {
    let parts: Vec<f32> = text
        .split_whitespace()
        .map_while(|part| part.parse().ok())
        .collect();
    <[f32; 3]>::try_from(parts).map_err(|_| Error::Invalid("position of an item's particles"))
}

fn point_of(driver: &ControlPointDriver) -> Point {
    let kind = driver.attach_type.as_deref().unwrap_or("absorigin_follow");
    let kind = kind.to_ascii_lowercase();
    Point {
        index: driver.control_point,
        kind: kind.trim_start_matches("pattach_").to_owned(),
        attachment: driver.attachment.clone().filter(|name| !name.is_empty()),
        of: Owner::named(driver.entity.as_deref()),
        offset: driver.offset,
        turn: turn_by(driver.angles),
    }
}

/// A body and the item on it that a system is of.
pub(super) struct Wearer<'a> {
    pub install: &'a Install,
    pub table: &'a AttachTable,
    pub rig: &'a ModelRig,
    /// Of the parts of the item.
    pub worn: &'a [ModelRig],
}

impl Wearer<'_> {
    pub fn effect(&self, system: &str, plan: &mut Plan) -> Result<WornEffect> {
        let points = self.table.points(self.install, system)?;
        Ok(WornEffect {
            system: NamedParticle {
                path: system.to_owned(),
                set: plan.distant_particle(system, Class::Hero)?,
            },
            points: points
                .iter()
                .map(|point| place(point, self.rig, self.worn))
                .collect(),
        })
    }
}

/// Where a point is on a body, or on what that wears.
fn place(point: &Point, wearer: &ModelRig, worn: &[ModelRig]) -> BodyPoint {
    let own = Hold {
        place: BodyPlace::Origin,
        offset: [0.0; 3],
        turn: UNTURNED,
    };
    let hold = match &point.attachment {
        _ if point.kind.starts_with("worldorigin") => Hold {
            place: BodyPlace::World,
            ..own
        },
        _ if point.kind.starts_with("customorigin") => Hold {
            place: BodyPlace::Loose,
            ..own
        },
        Some(name) if point.kind.starts_with("point") => {
            let worn = worn.iter().filter(|_| point.of == Owner::Item);
            let mut held = worn.filter_map(|rig| hold(rig, name, wearer));
            held.next().unwrap_or_else(|| Hold {
                place: BodyPlace::Attachment(name.clone()),
                ..own
            })
        }
        _ => own,
    };
    let hold = hold.then(point.offset, point.turn);
    BodyPoint {
        index: point.index,
        place: hold.place,
        follows: point.kind.ends_with("_follow"),
        offset: hold.offset,
        turn: hold.turn,
    }
}

/// Something that hangs on a place of a body.
#[derive(Clone, Debug, PartialEq)]
struct Hold {
    place: BodyPlace,
    offset: [f32; 3],
    turn: [f32; 4],
}

impl Hold {
    /// Where something is that is so far from this.
    fn then(self, offset: [f32; 3], turn: [f32; 4]) -> Self {
        Self {
            offset: add(self.offset, rotate(self.turn, offset)),
            turn: turn_after(self.turn, turn),
            ..self
        }
    }
}

/// Which bone of `wearer` an attachment of something worn hangs on, and where. What is worn moves
/// with the bones of the same names, and those it has alone keep still between them.
fn hold(worn: &ModelRig, name: &str, wearer: &ModelRig) -> Option<Hold> {
    let mut named = worn.attachments.iter();
    let attachment = named.find(|own| own.name.eq_ignore_ascii_case(name))?;
    let influences = attachment.influences.iter();
    let on = influences.max_by(|a, b| a.weight.total_cmp(&b.weight))?;
    let merged = worn.bone_merge_map(wearer);
    let mut hold = Hold {
        place: BodyPlace::Origin,
        offset: on.position,
        turn: on.rotation,
    };
    let mut next = on.bone;
    // No chain is longer than there are bones.
    for _ in 0..worn.bones.len() {
        let Some(index) = next else { break };
        if let Some(&Some(bone)) = merged.get(index) {
            hold.place = BodyPlace::Bone(wearer.bones.get(bone)?.name.clone());
            break;
        }
        let bone = worn.bones.get(index)?;
        let scale = |part| fmul(f64::from(part), f64::from(bone.scale)) as f32;
        hold = Hold {
            place: BodyPlace::Origin,
            offset: bone.position,
            turn: bone.rotation,
        }
        .then(hold.offset.map(scale), hold.turn);
        next = bone.parent;
    }
    Some(hold)
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| fadd(f64::from(a[axis]), f64::from(b[axis])) as f32)
}

/// The turn that does `then` in the axes that `first` has turned.
fn turn_after(first: [f32; 4], then: [f32; 4]) -> [f32; 4] {
    let [ax, ay, az, aw] = first.map(f64::from);
    let [bx, by, bz, bw] = then.map(f64::from);
    let sum = |a, b, c, d| fsub(fadd(fadd(a, b), c), d) as f32;
    [
        sum(fmul(aw, bx), fmul(ax, bw), fmul(ay, bz), fmul(az, by)),
        sum(fmul(aw, by), fmul(ay, bw), fmul(az, bx), fmul(ax, bz)),
        sum(fmul(aw, bz), fmul(az, bw), fmul(ax, by), fmul(ay, bx)),
        fsub(
            fsub(fsub(fmul(aw, bw), fmul(ax, bx)), fmul(ay, by)),
            fmul(az, bz),
        ) as f32,
    ]
}

/// The turn of pitch, yaw and roll in degrees: about X by the roll, then about Y and then about Z.
fn turn_by([pitch, yaw, roll]: [f32; 3]) -> [f32; 4] {
    let about = |axis: usize, degrees: f32| {
        let (sin, cos) = libm::sincos(fmul(f64::from(degrees).to_radians(), 0.5));
        let mut turn = [0.0, 0.0, 0.0, cos as f32];
        turn[axis] = sin as f32;
        turn
    };
    let upright = turn_after(about(2, yaw), about(1, pitch));
    turn_after(upright, about(0, roll))
}

#[cfg(test)]
mod tests {
    use super::*;
    use heatel::model::{AttachmentInfluence, SourceBone, WeightedAttachment};

    /// A quarter turn to the left.
    const LEFT: [f32; 4] = [
        0.0,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
        std::f32::consts::FRAC_1_SQRT_2,
    ];

    fn bone(
        name: &str,
        parent: Option<usize>,
        position: [f32; 3],
        rotation: [f32; 4],
    ) -> SourceBone {
        SourceBone {
            name: name.to_owned(),
            parent,
            position,
            rotation,
            scale: 1.0,
            flags: 0,
        }
    }

    fn rig(bones: Vec<SourceBone>, on: Option<usize>) -> ModelRig {
        let attachment = |bone| WeightedAttachment {
            name: "tip".to_owned(),
            ignore_rotation: false,
            influences: vec![AttachmentInfluence {
                bone_name: String::new(),
                bone: Some(bone),
                weight: 1.0,
                position: [1.0, 0.0, 0.0],
                rotation: UNTURNED,
                root_transform: false,
            }],
        };
        ModelRig {
            bones,
            attachments: on.map(attachment).into_iter().collect(),
            submodels: Vec::new(),
            animation_models: Vec::new(),
        }
    }

    fn is_near(seen: &[f32], wanted: &[f32]) -> bool {
        let mut parts = seen.iter().zip(wanted);
        parts.all(|(&a, &b)| fsub(f64::from(a), f64::from(b)).abs() < 1e-5)
    }

    #[test]
    fn what_hangs_on_a_bone_of_the_item_alone_is_held_by_the_next_that_the_wearer_has() {
        let wearer = rig(vec![bone("Hand", None, [0.0; 3], UNTURNED)], None);
        let brush = vec![
            bone("hand", None, [50.0; 3], UNTURNED),
            bone("brush", Some(0), [10.0, 0.0, 0.0], LEFT),
        ];
        let held = hold(&rig(brush, Some(1)), "TIP", &wearer).expect("an attachment");
        assert_eq!(held.place, BodyPlace::Bone("Hand".to_owned()));
        assert!(is_near(&held.offset, &[10.0, 1.0, 0.0]), "{held:?}");
        assert!(is_near(&held.turn, &LEFT), "{held:?}");
    }

    /// As the one that the arcs about Razor leap from, for build 7029 has none between it and him.
    #[test]
    fn a_point_with_an_origin_of_its_own_is_of_no_body() {
        let wearer = rig(Vec::new(), None);
        let place_of = |kind: &str| {
            let point = Point {
                index: 0,
                kind: kind.to_owned(),
                attachment: None,
                of: Owner::Wearer,
                offset: [0.0; 3],
                turn: UNTURNED,
            };
            place(&point, &wearer, &[]).place
        };
        assert_eq!(
            [
                "customorigin",
                "customorigin_follow",
                "worldorigin",
                "absorigin",
                "absorigin_follow"
            ]
            .map(place_of),
            [
                BodyPlace::Loose,
                BodyPlace::Loose,
                BodyPlace::World,
                BodyPlace::Origin,
                BodyPlace::Origin
            ],
        );
    }

    #[test]
    fn angles_turn_about_the_axes_of_the_world_from_the_roll_to_the_yaw() {
        assert!(is_near(&turn_by([0.0, 90.0, 0.0]), &LEFT));
        let ahead = rotate(turn_by([90.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
        assert!(is_near(&ahead, &[0.0, 0.0, -1.0]), "{ahead:?}");
        let left = rotate(turn_by([0.0, 90.0, 90.0]), [0.0, 1.0, 0.0]);
        assert!(is_near(&left, &[0.0, 0.0, 1.0]), "{left:?}");
    }
}
