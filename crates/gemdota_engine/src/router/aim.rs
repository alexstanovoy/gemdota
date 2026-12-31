//! What a cast covers while it waits for its aim, and that of a drag for as long as the drag goes
//! on. The sizes are values of the script of the ability, by the names they go by there.
use super::{
    Aim, Binding, CastSlot, DragStart, InputError, InputRouter, Intent, Pending, Picker, Target,
    Vec2, WorldFrame,
    preview::{Figures, Hand},
};
use crate::{input::item_at, values::Growth};
use alloc::{vec, vec::Vec};
use dotaoss_core::{AoeBonus, Dec, OBSERVER_WARDS, SENTRY_WARDS, clamp_to_map, item_def};
use dotaoss_proto::{EntityId, Fixed, Inflictor, ItemId, ItemView};

/// A drag that aims a cast, from the press on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Drag {
    pub start: DragStart,
    /// The ground under the press, on the map. For a unit it is not where the unit stands.
    pub press: Vec2,
}

impl Drag {
    /// Where the cast of `caster` begins, and where it points to with the cursor over the ground at
    /// `cursor`. Both what is shown and what is ordered go by this.
    pub(super) fn ends(
        &self,
        frame: &WorldFrame<'_>,
        caster: Vec2,
        cursor: Vec2,
    ) -> Option<[Vec2; 2]> {
        let (from, moved) = match self.start {
            DragStart::Spot(spot) => (spot, (clamp_to_map(cursor) != self.press).then_some(cursor)),
            DragStart::Unit(unit) => (
                frame.unit(unit)?.position(),
                (clamp_to_map(cursor) != self.press).then_some(cursor),
            ),
            // Pinned dotaoss only admits `Target::Pos(tree)` for tree-started vector casts and
            // always ricochets from the caster straight through the tree; match that preview way.
            DragStart::Tree(tree) => (tree, None),
        };
        Some([from, pointed_to(caster, from, moved)])
    }
}

impl Pending {
    /// Where the cast of `binding` begins, and its target, with the end of the drag under the cursor
    /// of `ray`. As long as no drag goes on, it is the one that would begin there.
    pub(super) fn vector(
        &self,
        binding: Binding,
        ray: &Picker<'_, '_>,
    ) -> Result<(Vec2, Target), InputError> {
        let frame = ray.frame();
        let caster = frame.unit(binding.actor).ok_or(InputError::NoHero)?;
        let cursor = ray.ground().map_err(|_| InputError::InvalidTarget)?;
        let drag = self.drag.map_or_else(|| binding.drag(ray), Ok)?;
        let ends = drag.ends(frame, caster.position(), cursor);
        let [start, end] = ends.ok_or(InputError::InvalidTarget)?;
        let target = match drag.start {
            DragStart::Spot(start) => Target::Vector { start, end },
            DragStart::Unit(unit) => Target::VectorUnit { unit, end },
            DragStart::Tree(tree) => Target::Pos(tree),
        };
        Ok((start, target))
    }
}

/// Where a cast from `from` points to: to where the hand `moved`, or without a move on from where
/// the caster stands. It is on the map, as a server puts it there anyway, and never `from` itself,
/// which is no way at all.
fn pointed_to(caster: Vec2, from: Vec2, moved: Option<Vec2>) -> Vec2 {
    let on = from + (from - caster);
    let [north, south] = [1, -1].map(|step| from + Vec2::from_ints(0, step));
    let ends = [moved.unwrap_or(on), on, north].map(clamp_to_map);
    ends.into_iter().find(|end| *end != from).unwrap_or(south)
}

/// What the game takes where a script gives no length or width.
const DEFAULT_LENGTH: i32 = 800;
const DEFAULT_RADIUS: i32 = 125;
/// A [`Dec`] counts in thousandths.
pub(super) const DEC_ONE: i64 = 1_000;

/// A cast that waits for its aim, as the game shows it on the ground.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CastAim {
    /// Where the caster stands.
    pub caster: Vec2,
    /// Where the drag began, or the caster without one.
    pub start: Vec2,
    /// Whether the aimed spot is within cast range (or the cast has no fixed cast range).
    pub in_range: bool,
    pub shape: AimShape,
}

/// The ground a cast covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AimShape {
    /// From the caster to its end, this wide to each side at the two.
    Line { end: Vec2, radii: [i32; 2] },
    /// Around where it is aimed.
    Area { at: Vec2, radius: i32 },
    /// Around the unit it is aimed at.
    Around { at: Vec2, radius: i32 },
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

impl AimShape {
    /// Whether it covers anything. What some talent widens may cover nothing without it.
    pub(super) fn has_extent(&self) -> bool {
        match *self {
            Self::Line { radii, .. } | Self::Cone { radii, .. } | Self::Wall { radii, .. } => {
                radii.iter().any(|radius| *radius > 0)
            }
            Self::Area { radius, .. }
            | Self::Around { radius, .. }
            | Self::Landing { radius, .. } => radius > 0,
        }
    }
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

    fn laid_out(self, start: Vec2, towards: Vec2) -> AimShape {
        let way = towards - start;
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
                let at = if way.length_squared() <= far * far {
                    towards
                } else {
                    start + along(way, reach)
                };
                AimShape::Landing { at, radius }
            }
        }
    }
}

/// `length` whole world units in the direction of `way`, which goes somewhere.
pub(super) fn along(way: Vec2, length: i32) -> Vec2 {
    let whole = way.length_squared().isqrt().max(1);
    let part = |side: Fixed| Fixed {
        raw: (((i64::from(side.raw) * i64::from(length)) << Fixed::FRAC_BITS) / whole) as i32,
    };
    Vec2 {
        x: part(way.x),
        y: part(way.y),
    }
}

/// The item whose circle is shown for one: for a dispenser, that of the ward that is next.
fn put_down(item: &ItemView) -> ItemId {
    let wards = match item.dispenser {
        Some(held) if held.sentry_active => &SENTRY_WARDS,
        Some(_) => &OBSERVER_WARDS,
        None => return item.id,
    };
    wards[0].source_item()
}

impl InputRouter {
    /// What the cast that waits for its aim would cover with the cursor of `ray`.
    #[must_use]
    pub fn cast_aims(&self, ray: &Picker<'_, '_>) -> Vec<CastAim> {
        self.covered(ray).unwrap_or_default()
    }

    /// The unit whose cast waits for its aim, and how far away its range is marked, in whole world
    /// units. A cast with no range of its own is marked as far as its lines go.
    #[must_use]
    pub fn marked_reach(&self, frame: &WorldFrame<'_>) -> Option<(EntityId, i32)> {
        self.reach(frame).or_else(|| {
            let (binding, aimed) = self.aimed(frame)?;
            let length = aimed.figures().length(aimed.key)?;
            Some((binding.actor, length))
        })
    }

    /// The ability or item whose cast waits for its aim.
    fn aimed(&self, frame: &WorldFrame<'_>) -> Option<(Binding, Aimed)> {
        let Intent::Spell(binding) = self.pending.as_ref()?.intent else {
            return None;
        };
        let actor = frame.unit(binding.actor)?.observation();
        let (key, of, level, range) = match binding.slot {
            CastSlot::Ability(slot) => {
                let ability = actor.abilities.get(usize::from(slot.index()))?;
                let key = dotaoss_core::ability_def(ability.id)?.key;
                (
                    key,
                    Inflictor::Ability(ability.id),
                    Some(ability.level?.max(1)),
                    ability.range().unwrap_or_default(),
                )
            }
            CastSlot::Item(slot) => {
                let item = item_at(actor, binding.seat, slot)?;
                let id = put_down(&item);
                let data = item_def(id)?;
                (
                    data.key,
                    Inflictor::Item(id),
                    Some(item.level.max(1)),
                    item.range().unwrap_or_default(),
                )
            }
        };
        let aimed = Aimed {
            key,
            of,
            level,
            growth: frame.growth(actor.id),
            range,
            attack: actor.attack_range.to_int(),
        };
        Some((binding, aimed))
    }

    fn covered(&self, ray: &Picker<'_, '_>) -> Option<Vec<CastAim>> {
        let frame = ray.frame();
        let (binding, aimed) = self.aimed(frame)?;
        let unit = frame.unit(binding.actor)?;
        let (caster, cursor) = (unit.position(), ray.ground().ok()?);
        let figures = aimed.figures();
        let reaches = |target: Vec2| {
            if aimed.range <= 0 {
                return true;
            }
            let max = i64::from(aimed.range) << Fixed::FRAC_BITS;
            (target - caster).length_squared() <= max * max
        };
        if binding.aim == Some(Aim::Vector) {
            let drag = self.pending.as_ref()?.drag?;
            let [start, end] = drag.ends(frame, caster, cursor)?;
            let shape = Sizes::new(aimed.range, figures.value).laid_out(start, end);
            return Some(vec![CastAim {
                caster,
                start,
                in_range: reaches(start),
                shape,
            }]);
        }
        let hand = Hand {
            caster,
            facing: unit.observation().facing,
            cursor,
            unit: self
                .hovered_unit(ray)
                .and_then(|id| Some(frame.unit(id)?.position())),
        };
        let shapes = figures.shapes(aimed.key, hand).into_iter();
        let start = caster;
        let aim = |shape| {
            let spot = match shape {
                AimShape::Area { at, .. }
                | AimShape::Around { at, .. }
                | AimShape::Landing { at, .. } => at,
                _ => cursor,
            };
            CastAim {
                caster,
                start,
                in_range: reaches(spot),
                shape,
            }
        };
        Some(shapes.map(aim).collect())
    }
}

/// What an ability or item that waits for its aim has by its script and its caster.
struct Aimed {
    key: &'static str,
    of: Inflictor,
    level: Option<u8>,
    growth: Growth,
    range: i32,
    attack: i32,
}

/// Evaluates a script value for aim preview, applying carried AoE widening to area-marked fields.
pub(super) fn aim_value(
    growth: Growth,
    of: Inflictor,
    level: Option<u8>,
    key: &str,
) -> Option<Dec> {
    if Growth::is_area(of, key) && growth.aoe != AoeBonus::default() {
        let wide = growth.width(of, key, level)?;
        Some(Dec(
            ((i64::from(wide.raw) * DEC_ONE) >> Fixed::FRAC_BITS) as i32
        ))
    } else {
        growth.value(of, key, level)
    }
}

impl Aimed {
    fn figures(&self) -> Figures<impl Fn(&str) -> Option<Dec>> {
        let (of, level, growth) = (self.of, self.level, self.growth);
        Figures {
            range: self.range,
            attack: self.attack,
            value: move |key: &str| aim_value(growth, of, level, key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::{AbilityId, AbilitySlot};

    fn sizes(key: &str, range: i32, scepter: bool) -> Sizes {
        let of = Inflictor::Ability(AbilityId::from_key(key).expect(key));
        let growth = Growth {
            has_scepter: scepter,
            ..Growth::default()
        };
        Sizes::new(range, |name| growth.value(of, name, Some(1)))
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
        let (start, cursor) = (Vec2::from_ints(100, 0), Vec2::from_ints(130, 40));
        let radii = [10; 2];
        let cone = Sizes::Cone { length: 50, radii }.laid_out(start, cursor);
        let end = Vec2::from_ints(130, 40);
        let length = 50;
        assert_eq!(cone, AimShape::Cone { end, length, radii });
        let wall = Sizes::Wall { half: 50, radii }.laid_out(start, cursor);
        let ends = [Vec2::from_ints(60, 30), Vec2::from_ints(140, -30)];
        assert_eq!(wall, AimShape::Wall { ends, radii });
    }

    #[test]
    fn a_landing_goes_no_further_than_the_jump() {
        let start = Vec2::from_ints(100, 0);
        let jump = Sizes::Landing {
            radius: 30,
            reach: 50,
        };
        let near = jump.laid_out(start, Vec2::from_ints(100, 20));
        let at = Vec2::from_ints(100, 20);
        assert_eq!(near, AimShape::Landing { at, radius: 30 });
        let far = jump.laid_out(start, Vec2::from_ints(100, 900));
        let at = Vec2::from_ints(100, 50);
        assert_eq!(far, AimShape::Landing { at, radius: 30 });
    }

    #[test]
    fn a_still_hand_points_on_from_the_caster_and_never_nowhere() {
        let [caster, west] = [Vec2::from_ints(500, 500), Vec2::from_ints(300, 500)];
        let further = Vec2::from_ints(100, 500);
        assert_eq!(pointed_to(caster, west, None), further);
        assert_eq!(pointed_to(caster, west, Some(west)), further);
        let up = Vec2::from_ints(300, 900);
        assert_eq!(pointed_to(caster, west, Some(up)), up);
        let north = Vec2::from_ints(500, 501);
        assert_eq!(pointed_to(caster, caster, None), north);
    }

    /// A server takes of an order what is on the map, and what is shown has to be that too.
    #[test]
    fn near_the_edge_of_the_map_a_cast_points_to_where_a_server_has_it_go() {
        let far = dotaoss_core::rules::MAP_SIZE;
        let at = Vec2::from_ints;
        let still = |caster, from, end| (caster, from, None, end);
        let casts = [
            still(at(700, 9_000), at(100, 9_200), at(0, 9_400)),
            still(at(9_000, far - 700), at(9_200, far - 100), at(9_400, far)),
            still(at(700, far - 700), at(100, far - 100), at(0, far)),
            // On from the edge there is no way, and beyond the north neither.
            still(at(9_000, far - 700), at(9_000, far), at(9_000, far - 1)),
            (
                at(700, 9_000),
                at(100, 9_200),
                Some(at(-90, 9_900)),
                at(0, 9_900),
            ),
        ];
        for (caster, start, moved, end) in casts {
            let shown = pointed_to(caster, start, moved);
            assert_eq!(shown, end, "from {start:?}");
            let target = Target::Vector { start, end: shown };
            let slot = AbilitySlot::of::<0>();
            let order = dotaoss_proto::Order::Cast { slot, target };
            let mut clamped = order;
            clamped.visit_spots(&mut |spot| *spot = dotaoss_core::clamp_to_map(*spot));
            assert_eq!(clamped, order);
        }
    }
}
