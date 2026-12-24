//! What the spells of a unit do to the way it stands and to what it holds.
use super::*;
use dotaoss_proto::{EffectId, EffectView, TetherHead, Ticks};

const HERO: u32 = 7;

/// What an ability has on the hero, for so many ticks if it is told.
fn worn(ability: &str, lasts: Option<u32>) -> EffectView {
    EffectView {
        id: EffectId(1),
        ticks_left: lasts.map(Ticks::new),
        stacks: None,
        caster: Some(EntityId::new(HERO, 0)),
        inflictor: AbilityId::from_key(ability).map(Inflictor::Ability),
        ticks_total: lasts.map(Ticks::new),
        effective_controls: 0,
    }
}

/// By which name of its model a hero with this effect stands, if the model has every name.
fn posture_of(hero: &str, effect: EffectView) -> Option<String> {
    let mut heroes = dotaoss_core::HEROES.iter();
    let own = heroes.find(|own| {
        own.key
            .rsplit_once("_hero_")
            .is_some_and(|(_, own)| own == hero)
    });
    let unit = UnitView {
        template: UnitTemplateId::from_key(own.expect("a hero").key),
        ..crate::forms::tests::unit(HERO, vec![effect], Vec::new())
    };
    posture(|name| Some(name.to_owned()), &unit)
}

#[test]
fn who_has_cast_on_itself_stands_by_the_name_of_the_ability() {
    let links = |lasts| posture_of("razor", worn("razor_static_link", lasts));
    assert_eq!(links(None).as_deref(), Some("static_link"));
    assert_eq!(links(Some(30)).as_deref(), Some("static_link"));
}

#[test]
fn what_a_hero_always_has_does_not_change_how_it_stands() {
    let thirsts = |lasts| {
        let effect = worn("bloodseeker_thirst", lasts);
        posture_of("bloodseeker", effect)
    };
    assert_eq!(thirsts(None), None);
}

#[test]
fn what_another_unit_has_put_on_a_hero_does_not_change_how_it_stands() {
    let effect = EffectView {
        caster: Some(EntityId::new(HERO + 1, 0)),
        ..worn("razor_static_link", Some(30))
    };
    assert_eq!(posture_of("axe", effect), None);
}

fn tether(returning: bool) -> TetherView {
    let hook = AbilityId::from_key("pudge_meat_hook").expect("an ability");
    TetherView {
        id: EntityId::new(1, 0),
        inflictor: Inflictor::Ability(hook),
        viewer: Team::Radiant,
        source: Some(EntityId::new(HERO, 0)),
        head: Some(TetherHead {
            cast_direction: Angle::default(),
            speed: Fixed::ZERO,
            returning,
            caught: None,
            origin: None,
        }),
        spans: Vec::new(),
    }
}

/// It is seen a little later than the cast ends, and gone before the gesture is.
#[test]
fn a_thrown_weapon_is_out_until_nothing_ties_it_to_its_thrower() {
    let seen = [None, Some(false), Some(false), Some(true), None, None];
    let lines = seen.iter().scan(Line::None, |line, seen| {
        *line = line.next(seen.map(tether).as_ref());
        Some(*line)
    });
    assert_eq!(
        lines.collect::<Vec<_>>(),
        [
            Line::None,
            Line::Out,
            Line::Out,
            Line::Back,
            Line::Gone,
            Line::Gone
        ]
    );
}
