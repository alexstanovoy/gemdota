//! What moves on a map by itself, such as its wildlife, its banners and the plants on its water.
use crate::{Error, Link, Model, Result, StaticPropInstance, schema::Id, wire::wire};

/// The most of them a map may have, about twice as many as the largest map of the game has.
pub const MAX_AMBIENT_PROPS: usize = 1024;
/// The parts that a clip is cut into for those that play it to begin with. All that begin with the
/// same one share a pose at any moment.
pub const AMBIENT_PHASES: u8 = 16;

/// One of them. It is in none of the chunks of its map.
#[derive(Clone, Debug, PartialEq)]
pub struct AmbientProp {
    pub model: Link<Model>,
    pub skin: u16,
    /// The mesh groups shown.
    pub mask: u64,
    /// What it plays over and over, by its number in the model.
    pub sequence: u16,
    /// The bone that most of it hangs on. Where that is, it is.
    pub bone: u16,
    /// The part of the clip it begins with, below [`AMBIENT_PHASES`].
    pub phase: u8,
    /// Where it was put. It may wander off as far as the radius, which counts from there.
    pub place: StaticPropInstance,
    /// One that shows at neither time is on the map all the same, as the maps of the game have it.
    pub by_day: bool,
    pub by_night: bool,
    /// Whether it shows where its viewer sees nobody.
    pub in_fog: bool,
}
wire!(AmbientProp {
    model,
    skin,
    mask,
    sequence,
    bone,
    phase,
    place,
    by_day,
    by_night,
    in_fog
});

impl AmbientProp {
    pub(crate) fn validate_all(props: &[Self]) -> Result<impl Iterator<Item = Id> + '_> {
        if props.len() > MAX_AMBIENT_PROPS {
            return Err(Error::Limit("world ambient props"));
        }
        for prop in props {
            prop.place.validate()?;
            if prop.phase >= AMBIENT_PHASES {
                return Err(Error::Invalid("world ambient phase"));
            }
        }
        Ok(props.iter().map(|prop| prop.model.id()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prop() -> AmbientProp {
        AmbientProp {
            model: Link::from_digest([7; 16]),
            skin: 0,
            mask: 1,
            sequence: 0,
            bone: 0,
            phase: AMBIENT_PHASES - 1,
            place: StaticPropInstance {
                origin_q16: [0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: 1.0,
                radius: 5_800,
                tint: [1.0; 4],
            },
            by_day: true,
            by_night: false,
            in_fog: false,
        }
    }

    fn refusal(props: &[AmbientProp]) -> String {
        let refused = AmbientProp::validate_all(props).err();
        refused.expect("not to be taken").to_string()
    }

    #[test]
    fn a_map_needs_the_model_of_each_of_its_props() {
        let props = [prop(), prop()];
        let needed: Vec<_> = AmbientProp::validate_all(&props).unwrap().collect();
        assert_eq!(needed, [props[0].model.id(); 2]);
    }

    #[test]
    fn a_phase_past_the_last_one_is_refused() {
        let phase = AMBIENT_PHASES;
        let refused = refusal(&[AmbientProp { phase, ..prop() }]);
        assert!(refused.contains("world ambient phase"), "{refused}");
    }

    #[test]
    fn a_prop_that_reaches_nowhere_is_refused() {
        let mut still = prop();
        still.place.radius = 0;
        let refused = refusal(&[still]);
        assert!(refused.contains("world prop instance"), "{refused}");
    }

    #[test]
    fn a_prop_that_is_turned_by_nothing_at_all_is_refused() {
        for part in [0.0, f32::NAN] {
            let mut lost = prop();
            lost.place.rotation = [part; 4];
            let refused = refusal(&[lost]);
            assert!(refused.contains("world prop instance"), "{part}: {refused}");
        }
    }

    #[test]
    fn more_props_than_a_map_may_have_are_refused() {
        let refused = refusal(&vec![prop(); MAX_AMBIENT_PROPS + 1]);
        assert!(refused.contains("world ambient props"), "{refused}");
    }
}
