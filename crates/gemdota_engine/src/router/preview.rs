//! What a cast covers while it waits for its aim. Neither the scripts of the game nor a match say
//! it: the code of each ability does. `data/aims.tsv` holds what that shows, and from which
//! values of the script.
use super::{
    Vec2,
    aim::{AimShape, DEC_ONE, along},
};
use alloc::vec::Vec;
use dotaoss_core::{Dec, heading_of};
use dotaoss_proto::Angle;
use table::{Amount, Cover, Half, ROWS, Sum, Term};

mod table;

/// The numbers a row may ask for.
pub(super) struct Figures<F> {
    /// How far the cast reaches, in whole world units.
    pub range: i32,
    /// How far the caster attacks.
    pub attack: i32,
    /// A value of the script of the ability, at the level cast.
    pub value: F,
}

/// Where the cast would come from and go to.
#[derive(Clone, Copy, Debug)]
pub(super) struct Hand {
    pub caster: Vec2,
    pub facing: Angle,
    pub cursor: Vec2,
    /// Where the unit under the cursor stands.
    pub unit: Option<Vec2>,
}

impl<F: Fn(&str) -> Option<Dec>> Figures<F> {
    /// Every shape that the table has for the ability with this key.
    pub(super) fn shapes(&self, key: &str, hand: Hand) -> Vec<AimShape> {
        let rows = ROWS.iter().filter(|row| row.key == key);
        let shapes = rows.filter_map(|row| self.shape(row.cover, hand));
        shapes.filter(AimShape::has_extent).collect()
    }

    /// How far from the caster the lines go that the table has for the ability with this key.
    pub(super) fn length(&self, key: &str) -> Option<i32> {
        let rows = ROWS.iter().filter(|row| row.key == key);
        let lengths = rows.filter_map(|row| match row.cover {
            Cover::Line { length, .. } | Cover::Wedge { radius: length, .. } => self.whole(length),
            Cover::Area { .. } | Cover::Target { .. } => None,
        });
        lengths.max().filter(|length| *length > 0)
    }

    fn shape(&self, cover: Cover, hand: Hand) -> Option<AimShape> {
        Some(match cover {
            Cover::Area { radius } => AimShape::Area {
                at: hand.cursor,
                radius: self.whole(radius)?,
            },
            Cover::Target { radius } => AimShape::Around {
                at: hand.unit.unwrap_or(hand.cursor),
                radius: self.whole(radius)?,
            },
            Cover::Line {
                length,
                to_cursor,
                halves: [near, far],
            } => {
                let most = self.whole(length)?;
                let length = if to_cursor { hand.reach(most) } else { most };
                hand.line(length, [self.half(near, length)?, self.half(far, length)?])
            }
            Cover::Wedge { radius, degrees } => {
                let [length, far] = fan(self.whole(radius)?, self.thousandths(degrees)?);
                hand.line(length, [0, far])
            }
        })
    }

    /// How far a line is to each side of its middle at an end `length` away.
    fn half(&self, half: Half, length: i32) -> Option<i32> {
        match half {
            Half::Fan(degrees) => Some(fan(length, self.thousandths(degrees)?)[1]),
            Half::Units(units) => self.whole(units),
        }
    }

    fn whole(&self, sum: Sum) -> Option<i32> {
        i32::try_from(self.thousandths(sum)? / DEC_ONE).ok()
    }

    fn thousandths(&self, Sum(first, second): Sum) -> Option<i64> {
        let term = |Term { amount, parts }: Term| {
            let units = |whole: i32| i64::from(whole) * DEC_ONE;
            let amount = match amount {
                Amount::Range => units(self.range),
                Amount::Attack => units(self.attack),
                Amount::Value(key) => i64::from((self.value)(key)?.0),
                Amount::Whole(whole) => units(whole),
            };
            Some(amount / i64::from(parts))
        };
        Some(term(first)? + second.map_or(Some(0), term)?)
    }
}

impl Hand {
    /// How far away the cursor is, and no more than `most` unless that is nothing.
    fn reach(self, most: i32) -> i32 {
        let far = (self.cursor - self.caster).length_squared().isqrt() >> 16;
        let far = i32::try_from(far).unwrap_or(i32::MAX);
        if most > 0 { far.min(most) } else { far }
    }

    fn line(self, length: i32, radii: [i32; 2]) -> AimShape {
        // With the cursor on the caster it goes the way it looks.
        let way = self.cursor - self.caster;
        let way = if way == Vec2::ZERO {
            heading_of(self.facing)
        } else {
            way
        };
        AimShape::Line {
            end: self.caster + along(way, length),
            radii,
        }
    }
}

/// How far ahead and to each side the edges of a fan of so many thousandths of a degree end.
fn fan(radius: i32, millidegrees: i64) -> [i32; 2] {
    let half = (millidegrees * 65_536 / (2 * 360 * DEC_ONE)) as u16;
    let edge = along(heading_of(Angle::from_brads(half)), radius);
    [edge.x, edge.y].map(|side| side.to_int())
}

#[cfg(test)]
mod tests {
    use super::{super::aim::aim_value, *};
    use crate::values::Growth;
    use dotaoss_core::{AoeBonus, Behavior};
    use dotaoss_proto::{AbilityId, Aim, Fixed, HeroUpgrades, Inflictor};

    const FROM: [i32; 2] = [4_000, 4_000];

    fn inflictor_of(key: &str) -> Inflictor {
        if key.starts_with("item_") {
            Inflictor::Item(dotaoss_core::item_by_key(key).expect(key))
        } else {
            Inflictor::Ability(AbilityId::from_key(key).expect(key))
        }
    }

    /// What is shown for an ability at its highest level with the cursor so far to the east.
    fn shown(key: &str, range: i32, cursor: i32) -> Vec<AimShape> {
        shown_with(0, key, range, cursor)
    }

    /// What is shown for an ability or item under live `growth` (including carried AoE widening).
    fn shown_grown(growth: Growth, key: &str, range: i32, cursor: i32) -> Vec<AimShape> {
        let of = inflictor_of(key);
        let figures = Figures {
            range,
            attack: 625,
            value: |name: &str| aim_value(growth, of, Some(4), name),
        };
        let [x, y] = FROM;
        let hand = Hand {
            caster: Vec2::from_ints(x, y),
            facing: Angle::from_brads(0x4000),
            cursor: Vec2::from_ints(x + cursor, y),
            unit: Some(Vec2::from_ints(x + cursor, y + 90)),
        };
        figures.shapes(key, hand)
    }

    /// With `more` than each value of its script says.
    fn shown_with(more: i32, key: &str, range: i32, cursor: i32) -> Vec<AimShape> {
        let growth = Growth::default();
        let of = inflictor_of(key);
        let figures = Figures {
            range,
            attack: 625,
            value: |name: &str| {
                let value = growth.value(of, name, Some(4))?;
                Some(Dec(value.0 + more * DEC_ONE as i32))
            },
        };
        let [x, y] = FROM;
        let hand = Hand {
            caster: Vec2::from_ints(x, y),
            facing: Angle::from_brads(0x4000),
            cursor: Vec2::from_ints(x + cursor, y),
            unit: Some(Vec2::from_ints(x + cursor, y + 90)),
        };
        figures.shapes(key, hand)
    }

    /// Build 7029 marks a range for these too, though their scripts give them none.
    #[test]
    fn a_cast_without_a_range_reaches_as_far_as_its_lines_go() {
        let length = |key: &str| {
            let of = inflictor_of(key);
            let growth = Growth::default();
            let figures = Figures {
                range: 0,
                attack: 0,
                value: |name: &str| growth.value(of, name, Some(4)),
            };
            figures.length(key)
        };
        assert_eq!(length("mars_spear"), Some(1_200));
        assert_eq!(length("mars_gods_rebuke"), Some(575));
        assert_eq!(length("sven_storm_bolt"), None);
    }

    fn line(length: i32, radii: [i32; 2]) -> AimShape {
        let end = Vec2::from_ints(FROM[0] + length, FROM[1]);
        AimShape::Line { end, radii }
    }

    #[test]
    fn a_hook_shows_a_corridor_as_long_as_it_flies_wherever_the_cursor_is() {
        for cursor in [200, 5_000] {
            let corridor = shown("pudge_meat_hook", 1_300, cursor);
            assert_eq!(corridor, [line(1_300, [100; 2])]);
        }
    }

    #[test]
    fn a_wave_is_as_wide_at_each_end_as_its_script_says() {
        let wave = shown("death_prophet_carrion_swarm", 900, 800);
        assert_eq!(wave, [line(900, [110, 300])]);
    }

    /// Build 7029 has the sides of this one 540 apart from its middle, 197 ahead of the caster.
    #[test]
    fn a_blow_in_front_of_the_caster_shows_the_sides_of_its_wedge() {
        let blow = shown("mars_gods_rebuke", 575, 800);
        let [AimShape::Line { end, radii }] = blow[..] else {
            panic!("one wedge: {blow:?}");
        };
        assert_eq!(radii, [0, 540]);
        assert_eq!(end.x.to_int() - FROM[0], 196);
        let aside = end.y - Fixed::from_int(FROM[1]);
        assert!(aside.abs() < Fixed::from_int(1));
    }

    #[test]
    fn a_blast_shows_its_circle_under_the_cursor_even_out_of_range() {
        let at = Vec2::from_ints(FROM[0] + 2_000, FROM[1]);
        let circle = |radius| [AimShape::Area { at, radius }];
        let blast = shown("lina_light_strike_array", 700, 2_000);
        assert_eq!(blast, circle(250));
    }

    #[test]
    fn a_blast_from_a_unit_shows_its_circle_around_the_unit_under_the_cursor() {
        let at = Vec2::from_ints(FROM[0] + 500, FROM[1] + 90);
        let bolt = shown("sven_storm_bolt", 600, 500);
        assert_eq!(bolt, [AimShape::Around { at, radius: 310 }]);
    }

    /// Build 7029 shows it 260 to each side and 2,200 long.
    #[test]
    fn a_cast_that_scepter_makes_a_wave_shows_it_with_scepter_alone() {
        let key = "tidehunter_gush";
        let of = inflictor_of(key);
        let shapes = |has_scepter| {
            let growth = Growth {
                has_scepter,
                ..Growth::default()
            };
            let figures = Figures {
                range: 700,
                attack: 0,
                value: |name: &str| growth.value(of, name, Some(4)),
            };
            let [x, y] = FROM;
            let hand = Hand {
                caster: Vec2::from_ints(x, y),
                facing: Angle::from_brads(0),
                cursor: Vec2::from_ints(x + 800, y),
                unit: None,
            };
            figures.shapes(key, hand)
        };
        assert_eq!(shapes(false), []);
        assert_eq!(shapes(true), [line(2_200, [260; 2])]);
    }

    /// It has a reach only with a talent.
    #[test]
    fn a_blast_without_a_reach_shows_nothing() {
        assert_eq!(shown("nyx_assassin_jolt", 600, 500), []);
        assert_eq!(shown_with(600, "nyx_assassin_jolt", 600, 500).len(), 1);
    }

    #[test]
    fn a_dash_ends_at_the_cursor_and_no_farther_than_it_goes() {
        let near = shown("sandking_burrowstrike", 800, 300);
        assert_eq!(near, [line(300, [150; 2])]);
        let far = shown("sandking_burrowstrike", 800, 3_000);
        assert_eq!(far, [line(800, [150; 2])]);
    }

    #[test]
    fn with_the_cursor_on_the_caster_it_goes_the_way_the_caster_looks() {
        let [AimShape::Line { end, .. }] = shown("pudge_meat_hook", 1_300, 0)[..] else {
            panic!("one corridor");
        };
        let [x, y] = [end.x, end.y].map(Fixed::to_int);
        assert_eq!([x, y], [FROM[0], FROM[1] + 1_300]);
    }

    #[test]
    fn ground_targeted_aoe_items_show_their_live_7029_circles() {
        let at = Vec2::from_ints(FROM[0] + 500, FROM[1]);
        assert_eq!(
            shown("item_starforge", 600, 500),
            [AimShape::Area { at, radius: 400 }]
        );
        assert_eq!(
            shown("item_meteor_hammer", 600, 500),
            [AimShape::Area { at, radius: 400 }]
        );
        let gungir = dotaoss_core::item_by_key("item_gungir").expect("item_gungir");
        let gungir_bonus = dotaoss_core::item_def(gungir)
            .expect("item_gungir def")
            .carried
            .aoe_bonus;
        let carrying_gungir = Growth {
            aoe: AoeBonus {
                units: gungir_bonus,
                ..AoeBonus::default()
            },
            ..Growth::default()
        };
        assert_eq!(
            shown_grown(carrying_gungir, "item_gungir", 1100, 500),
            [AimShape::Area { at, radius: 400 }]
        );
        let extra_aoe = Growth {
            aoe: AoeBonus {
                units: gungir_bonus + 75,
                ..AoeBonus::default()
            },
            ..Growth::default()
        };
        assert_eq!(
            shown_grown(extra_aoe, "item_gungir", 1100, 500),
            [AimShape::Area { at, radius: 475 }]
        );
        assert_eq!(
            shown("item_blood_grenade", 900, 500),
            [AimShape::Area { at, radius: 300 }]
        );
    }

    #[test]
    fn every_row_names_values_its_ability_has() {
        let keys = ROWS.each_ref().map(|row| row.key);
        assert!(keys.len() > 100, "{} rows", keys.len());
        for key in &keys {
            let rows = keys.iter().filter(|other| *other == key).count();
            let shapes = shown_with(1, key, 800, 500);
            assert_eq!(shapes.len(), rows, "{key}");
            for shape in shapes {
                let is_wide = match shape {
                    AimShape::Area { radius, .. } | AimShape::Around { radius, .. } => radius > 0,
                    AimShape::Line { radii, .. } => radii[1] > 0,
                    _ => false,
                };
                assert!(is_wide, "{key}: {shape:?}");
            }
        }
    }

    /// Whether the rules say of a cast that it covers an area, with these upgrades.
    fn covers_an_area(def: &dotaoss_core::AbilityDef, upgrades: HeroUpgrades) -> bool {
        let cast = dotaoss_core::effective_targeting(def, upgrades, false, |_| false);
        let behavior = dotaoss_core::admission::native_behavior(def.key, 1, cast.behavior);
        behavior.has(Behavior::AOE) && is_aimed(Some(cast.aim))
    }

    /// Whether the cursor aims it. A drag shows its own shapes.
    fn is_aimed(aim: Option<Aim>) -> bool {
        matches!(aim, Some(Aim::Point | Aim::Unit))
    }

    #[test]
    fn every_aimed_cast_with_an_area_has_a_row_or_a_reason() {
        let is_told = |key: &str| {
            let is_drawn = ROWS.iter().any(|row| row.key == key);
            is_drawn || table::unshown().any(|(own, _)| own == key)
        };
        let upgrades = |scepter_blessing, shard| HeroUpgrades {
            scepter_blessing,
            shard,
            ..HeroUpgrades::default()
        };
        let upgrades = [
            upgrades(false, false),
            upgrades(true, false),
            upgrades(false, true),
        ];
        let abilities = dotaoss_core::ABILITIES.iter();
        let abilities =
            abilities.filter(|def| upgrades.iter().any(|&with| covers_an_area(def, with)));
        let items = dotaoss_core::ITEMS.iter();
        let items = items.filter(|def| def.behavior.has(Behavior::AOE) && is_aimed(def.aim));
        let keys = abilities.map(|def| def.key).chain(items.map(|def| def.key));
        let gaps: Vec<_> = keys.filter(|key| !is_told(key)).collect();
        assert!(gaps.is_empty(), "nothing tells of {gaps:?}");
    }

    #[test]
    fn whatever_has_a_reason_to_show_nothing_shows_nothing() {
        for (key, reason) in table::unshown() {
            assert!(reason.len() > 20, "{key}: {reason}");
            inflictor_of(key);
            assert!(ROWS.iter().all(|row| row.key != key), "{key} has a row");
        }
    }
}
