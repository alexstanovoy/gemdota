//! What a cast that is aimed by a drag reaches, for as long as the drag goes on. Its sizes are
//! values of the script of the ability, by the names they go by there.
use super::{Aim, CastSlot, DragStart, InputRouter, Picker, Vec2};
use crate::ui::HeroBonusContext;
use dotaoss_core::{AbilityData, Dec, ability_data};
use dotaoss_proto::Fixed;

/// What the game takes where a script gives no length or width.
const DEFAULT_LENGTH: i32 = 800;
const DEFAULT_RADIUS: i32 = 125;
/// A [`Dec`] counts in thousandths.
const DEC_ONE: i64 = 1_000;

/// A cast that a drag aims, as the game shows it on the ground.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CastAim {
    /// Where the caster stands.
    pub caster: Vec2,
    /// Where the drag began.
    pub start: Vec2,
    pub shape: AimShape,
}

/// The ground a dragged cast covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AimShape {
    /// Along the drag, as wide as these radii at its two ends.
    Cone {
        end: Vec2,
        length: i32,
        radii: [i32; 2],
    },
    /// Across the drag, to both sides of its start.
    Wall { ends: [Vec2; 2], radii: [i32; 2] },
    /// Around the end of the drag, or as near to it as the cast goes.
    Landing { at: Vec2, radius: i32 },
}

/// The sizes in the script of an ability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sizes {
    Cone { length: i32, radii: [i32; 2] },
    Wall { half: i32, radii: [i32; 2] },
    Landing { radius: i32, reach: i32 },
}

impl Sizes {
    /// `range` is how far the cast reaches, and `value` a value of the script at the level cast.
    fn new(range: i32, value: impl Fn(&str) -> Option<Dec>) -> Self {
        let whole = |key: &str| value(key).map(|value| (i64::from(value.0) / DEC_ONE) as i32);
        let first = |keys: &[&str]| keys.iter().find_map(|key| whole(key));
        let times = |length: i32, key: &str| {
            let factor = value(key).filter(|factor| factor.0 > 0)?;
            Some((i64::from(length) * i64::from(factor.0) / DEC_ONE) as i32)
        };
        if let (Some(radius), Some(reach)) = (whole("landing_radius"), whole("max_jump_distance")) {
            return Self::Landing { radius, reach };
        }
        let radii = [
            first(&["start_radius", "ricochet_radius_start"]).unwrap_or(DEFAULT_RADIUS),
            first(&["end_radius", "ricochet_radius_end"]).unwrap_or(DEFAULT_RADIUS),
        ];
        if let Some(width) = first(&["width", "wall_width"]) {
            let width = times(width, "scepter_length_multiplier").unwrap_or(width);
            let half = width / 2;
            return Self::Wall { half, radii };
        }
        let lengths = [
            "range",
            "remnant_watch_distance",
            "push_length",
            "pull_distance",
        ];
        let length = first(&lengths).or_else(|| times(range, "ricochet_distance_multiplier"));
        Self::Cone {
            length: length.unwrap_or(DEFAULT_LENGTH),
            radii,
        }
    }

    fn laid_out(self, caster: Vec2, start: Vec2, cursor: Vec2) -> AimShape {
        let way = [cursor - start, start - caster];
        let way = way.into_iter().find(|way| way.length_squared() > 0);
        let way = way.unwrap_or(Vec2::from_ints(0, 1));
        let across = Vec2 {
            x: Fixed { raw: -way.y.raw },
            y: way.x,
        };
        match self {
            Self::Cone { length, radii } => {
                let end = start + along(way, length);
                AimShape::Cone { end, length, radii }
            }
            Self::Wall { half, radii } => {
                let side = along(across, half);
                let ends = [start + side, start - side];
                AimShape::Wall { ends, radii }
            }
            Self::Landing { radius, reach } => {
                let far = i64::from(reach) << Fixed::FRAC_BITS;
                let near = (cursor - start).length_squared() <= far * far;
                let at = if near {
                    cursor
                } else {
                    start + along(way, reach)
                };
                AimShape::Landing { at, radius }
            }
        }
    }
}

/// `length` whole world units in the direction of `way`, which goes somewhere.
fn along(way: Vec2, length: i32) -> Vec2 {
    let whole = way.length_squared().isqrt().max(1);
    let part = |side: Fixed| Fixed {
        raw: (((i64::from(side.raw) * i64::from(length)) << Fixed::FRAC_BITS) / whole) as i32,
    };
    Vec2 {
        x: part(way.x),
        y: part(way.y),
    }
}

impl InputRouter {
    /// What the drag that goes on now reaches with its end under the cursor of `ray`.
    #[must_use]
    pub fn cast_aim(&self, ray: &Picker<'_, '_>) -> Option<CastAim> {
        let pending = self.pending.as_ref()?;
        let binding = pending.dragged()?;
        let frame = ray.frame();
        let caster = frame.unit(binding.actor)?;
        let start = match pending.start? {
            DragStart::Spot(start) => start,
            DragStart::Unit(unit) => frame.unit(unit)?.position(),
        };
        let CastSlot::Ability(slot) = binding.slot else {
            return None;
        };
        let actor = caster.observation();
        let ability = actor.abilities.get(usize::from(slot.0))?;
        debug_assert!(matches!(ability.aim, Aim::Vector));
        let data: &AbilityData = ability_data(dotaoss_core::ability_def(ability.id)?.key)?;
        let level = usize::from(ability.level?.max(1) - 1);
        let bonuses = HeroBonusContext::of_unit(frame, actor);
        let value = |key: &str| Some(bonuses.value(data.find(key)?, level));
        let sizes = Sizes::new(ability.range.unwrap_or_default(), value);
        let caster = caster.position();
        Some(CastAim {
            caster,
            start,
            shape: sizes.laid_out(caster, start, ray.ground().ok()?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(key: &str, range: i32, scepter: bool) -> Sizes {
        let data = ability_data(key).expect(key);
        let bonuses = HeroBonusContext {
            has_scepter: scepter,
            ..HeroBonusContext::default()
        };
        Sizes::new(range, |key| Some(bonuses.value(data.find(key)?, 0)))
    }

    #[test]
    fn the_script_of_each_ability_tells_what_a_drag_covers() {
        let cone = |length, radius| Sizes::Cone {
            length,
            radii: [radius; 2],
        };
        let wall = |half| Sizes::Wall {
            half,
            radii: [DEFAULT_RADIUS; 2],
        };
        assert_eq!(sizes("pangolier_swashbuckle", 575, false), cone(850, 155));
        assert_eq!(
            sizes("void_spirit_aether_remnant", 850, false),
            cone(450, 90)
        );
        assert_eq!(sizes("muerta_dead_shot", 1000, false), cone(1500, 115));
        assert_eq!(sizes("dark_seer_wall_of_replica", 1000, false), wall(650));
        assert_eq!(sizes("dark_seer_wall_of_replica", 1000, true), wall(1300));
        let landing = Sizes::Landing {
            radius: 300,
            reach: 450,
        };
        assert_eq!(sizes("marci_companion_run", 450, false), landing);
    }

    #[test]
    fn a_wall_stands_across_the_drag_and_a_cone_lies_along_it() {
        let (caster, start) = (Vec2::from_ints(0, 0), Vec2::from_ints(100, 0));
        let cursor = Vec2::from_ints(130, 40);
        let radii = [10; 2];
        let cone = Sizes::Cone { length: 50, radii }.laid_out(caster, start, cursor);
        let end = Vec2::from_ints(130, 40);
        let length = 50;
        assert_eq!(cone, AimShape::Cone { end, length, radii });
        let wall = Sizes::Wall { half: 50, radii }.laid_out(caster, start, cursor);
        let ends = [Vec2::from_ints(60, 30), Vec2::from_ints(140, -30)];
        assert_eq!(wall, AimShape::Wall { ends, radii });
    }

    #[test]
    fn a_landing_goes_no_further_than_the_jump_and_a_still_hand_aims_away_from_the_caster() {
        let (caster, start) = (Vec2::from_ints(0, 0), Vec2::from_ints(100, 0));
        let jump = Sizes::Landing {
            radius: 30,
            reach: 50,
        };
        let near = jump.laid_out(caster, start, Vec2::from_ints(100, 20));
        let at = Vec2::from_ints(100, 20);
        assert_eq!(near, AimShape::Landing { at, radius: 30 });
        let far = jump.laid_out(caster, start, Vec2::from_ints(100, 900));
        let at = Vec2::from_ints(100, 50);
        assert_eq!(far, AimShape::Landing { at, radius: 30 });
        let radii = [1; 2];
        let still = Sizes::Cone { length: 50, radii }.laid_out(caster, start, start);
        let end = Vec2::from_ints(150, 0);
        let length = 50;
        assert_eq!(still, AimShape::Cone { end, length, radii });
    }
}
