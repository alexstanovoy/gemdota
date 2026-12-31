//! Which form a unit is in, by what it wears, what it has learned and the time of day.
use super::*;
use dotaoss_proto::{
    AbilityView, ActivityView, Aim, Angle, Attributes, Fixed, GameSpan, Inflictor, StatusFlags,
    Team, UnitKind, Vec2,
};

const SELF: u32 = 1;
const OTHER: u32 = 2;

pub(crate) fn unit(index: u32, effects: Vec<EffectView>, abilities: Vec<AbilityView>) -> UnitView {
    UnitView {
        id: EntityId::new(index, 0),
        kind: UnitKind::Hero,
        team: Team::Radiant,
        pos: Vec2::ZERO,
        facing: Angle::default(),
        hp: 700,
        max_hp: 1000,
        mana: 250,
        max_mana: 400,
        move_speed: Fixed::ZERO,
        attack_damage: 60,
        attack_range: Fixed::ZERO,
        attack_time: GameSpan::ZERO,
        attack_point: GameSpan::ZERO,
        attack_speed: Fixed::from_int(100),
        armor: Fixed::ZERO,
        magic_resist: Fixed::ZERO,
        collision: Fixed::ZERO,
        bound: Fixed::ZERO,
        statuses: StatusFlags::default(),
        attributes: Attributes::ZERO,
        primary: None,
        hero: None,
        owner: None,
        level: 6,
        abilities,
        items: Vec::new(),
        effects,
        attack_damage_min: 55,
        attack_damage_max: 65,
        hp_regen: Fixed::ZERO,
        mana_regen: Fixed::ZERO,
        town_portal: None,
        neutral_creep: None,
        status_resist: Fixed::ZERO,
        evasion: Fixed::ZERO,
        seen_by: None,
        hit_health: None,
        vision_grant: None,
        gathering: None,
        lit_for: None,
        forced: None,
        creep_tier: None,
        action: None,
        neutral: None,
        is_illusion: false,
        barriers: Vec::new(),
        activity: ActivityView::default(),
        summoned_by: None,
        host: None,
        template: None,
        objective_ready: None,
        look: 0,
        upgrades: dotaoss_proto::UnitUpgrades::default(),
        own: None,
    }
}

/// A few things the simulator knows that can be on a unit, each other than the last.
pub(crate) fn effect(number: usize) -> &'static dotaoss_core::EffectDef {
    let mut known = dotaoss_core::EFFECTS.iter().filter(|def| !def.retired);
    known.nth(number).expect("many effects")
}

fn ability(number: usize) -> &'static dotaoss_core::AbilityDef {
    let mut known = dotaoss_core::ABILITIES.iter();
    let mut named = known.by_ref().filter(|def| !def.key.is_empty());
    named.nth(number).expect("many abilities")
}

fn worn(number: usize, caster: u32, of: usize) -> EffectView {
    EffectView {
        key: 0,
        id: effect(number).id,
        time: None,
        stacks: None,
        caster: Some(EntityId::new(caster, 0)),
        inflictor: Some(Inflictor::Ability(ability(of).id)),
        effective_controls: 0,
    }
}

fn learned(number: usize, level: Option<u8>) -> AbilityView {
    AbilityView {
        id: ability(number).id,
        level,
        max_level: 4,
        aim: Aim::Own,
        passive: true,
        on: false,
        own: None,
    }
}

fn looks(digest: u8) -> Link<Appearance> {
    Link::from_digest([digest; 16])
}

/// A row of the table of forms, with an appearance of this number.
pub(crate) fn row(cause: FormCause, name: &str, level: u8, appearance: u8) -> FormBinding {
    FormBinding {
        cause,
        name: name.to_owned(),
        level,
        scale: Scale::ONE,
        side: None,
        roll: None,
        poses: Vec::new(),
        outlasts_death: false,
        shows_own_face: false,
        appearance: looks(appearance),
    }
}

fn forms(rows: Vec<FormBinding>) -> Forms {
    Forms::read(&MatchDescriptor {
        forms: rows,
        ..MatchDescriptor::default()
    })
}

/// The number of the appearance `unit` has by day, with nobody else in view.
fn alone(forms: &Forms, unit: &UnitView) -> Option<Link<Appearance>> {
    forms
        .of(unit, |_| None, |_| false, false)
        .map(|form| form.appearance)
}

#[test]
fn a_unit_is_in_the_form_of_what_is_on_it_for_as_long_as_that_lasts() {
    let forms = forms(vec![row(FormCause::Modifier, effect(0).key, 1, 7)]);
    assert_eq!(alone(&forms, &unit(SELF, vec![], vec![])), None);
    let turned = unit(SELF, vec![worn(1, SELF, 0), worn(0, SELF, 0)], vec![]);
    assert_eq!(alone(&forms, &turned), Some(looks(7)));
}

#[test]
fn of_two_things_on_a_unit_the_last_one_shows() {
    let forms = forms(vec![
        row(FormCause::Modifier, effect(0).key, 1, 7),
        row(FormCause::Modifier, effect(1).key, 1, 8),
    ]);
    let on = |order: [usize; 2]| unit(SELF, order.map(|n| worn(n, OTHER, 0)).to_vec(), vec![]);
    assert_eq!(alone(&forms, &on([0, 1])), Some(looks(8)));
    assert_eq!(alone(&forms, &on([1, 0])), Some(looks(7)));
}

#[test]
fn a_form_grows_with_the_ability_of_whoever_put_it_on() {
    let levels = [1, 2, 3].map(|n| row(FormCause::Modifier, effect(0).key, n, n));
    let forms = forms(levels.to_vec());
    let victim = unit(SELF, vec![worn(0, OTHER, 5)], vec![]);
    let of_level = |level| {
        let caster = unit(OTHER, vec![], vec![learned(5, level)]);
        let known = |id| (id == caster.id).then_some(&caster);
        forms
            .of(&victim, known, |_| false, false)
            .map(|form| form.appearance)
    };
    let seen = [Some(1), Some(2), Some(3), Some(4)].map(of_level);
    assert_eq!(seen, [1, 2, 3, 3].map(|n| Some(looks(n))));
    // Nobody tells the level of an enemy, nor of one who is out of sight.
    assert_eq!(of_level(None), Some(looks(1)));
    assert_eq!(alone(&forms, &victim), Some(looks(1)));
}

/// The script says of an ability how many levels a Scepter adds to it.
#[test]
fn a_form_counts_the_levels_that_a_scepter_of_its_caster_adds() {
    let mut raised = dotaoss_core::ABILITIES.iter().enumerate();
    let raised = raised.find_map(|(_, def)| {
        let inflictor = Some(Inflictor::Ability(def.id));
        (levels_by_scepter(inflictor) == 1).then_some(def.id)
    });
    let ability = raised.expect("an ability that a Scepter raises");
    let levels = [1, 2, 3, 4].map(|n| row(FormCause::Modifier, effect(0).key, n, n));
    let forms = forms(levels.to_vec());
    let seen = [(3, false), (3, true), (1, true)].map(|(level, has_scepter)| {
        let mut known = learned(0, Some(level));
        known.id = ability;
        let mut by_itself = worn(0, SELF, 0);
        by_itself.inflictor = Some(Inflictor::Ability(ability));
        let turned = unit(SELF, vec![by_itself], vec![known]);
        let form = forms.of(&turned, |_| None, |_| has_scepter, false);
        form.map(|form| form.appearance)
    });
    assert_eq!(seen, [3, 4, 2].map(|n| Some(looks(n))));
}

#[test]
fn a_learned_ability_changes_a_unit_from_its_level_on_and_an_enemy_not_at_all() {
    let levels = [2, 3].map(|n| row(FormCause::Ability, ability(3).key, n, n));
    let forms = forms(levels.to_vec());
    let of_level = |level| alone(&forms, &unit(SELF, vec![], vec![learned(3, level)]));
    let seen = [Some(0), Some(1), Some(2), Some(3), Some(4), None].map(of_level);
    let shown = [None, None, Some(2), Some(3), Some(3), None];
    assert_eq!(seen, shown.map(|n| n.map(looks)));
}

#[test]
fn a_form_of_the_night_is_gone_by_day() {
    let forms = forms(vec![row(FormCause::AbilityAtNight, ability(3).key, 1, 7)]);
    let hunter = unit(SELF, vec![], vec![learned(3, Some(1))]);
    let at = |is_night| {
        let form = forms.of(&hunter, |_| None, |_| false, is_night);
        form.map(|form| form.appearance)
    };
    assert_eq!([at(false), at(true)], [None, Some(looks(7))]);
}

/// The simulator leaves an innate out of what it tells where a bar has no room for it, and tells
/// the level of none of an enemy.
#[test]
fn an_innate_ability_shows_its_form_whether_it_is_told_or_not() {
    let mut heroes = dotaoss_core::HEROES.iter();
    let born = heroes.find_map(|hero| Some((hero.id, innates_of(hero).next()?)));
    let (hero, innate) = born.expect("a hero with an innate");
    let key = innate.key().expect("its name");
    let forms = forms(vec![row(FormCause::AbilityAtNight, key, 1, 7)]);
    let told = |level| {
        let mut told = learned(0, level);
        told.id = innate;
        told
    };
    let born = |hero, abilities| UnitView {
        hero,
        ..unit(SELF, vec![], abilities)
    };
    let tellings = [vec![], vec![told(None)], vec![told(Some(1))]];
    let at = |hero, abilities: &Vec<AbilityView>, is_night| {
        let unit = born(hero, abilities.clone());
        let form = forms.of(&unit, |_| None, |_| false, is_night);
        form.map(|form| form.appearance)
    };
    let seen = tellings.each_ref();
    let seen = seen.map(|told| [false, true].map(|is_night| at(Some(hero), told, is_night)));
    assert_eq!(seen, [[None, Some(looks(7))]; 3]);
    let other = dotaoss_core::HEROES.iter().find(|other| other.id != hero);
    let other = other.expect("another hero").id;
    assert_eq!(at(Some(other), &vec![], true), None);
    assert_eq!(at(None, &vec![], true), None);
}

/// Of some abilities only the hero tells that it is born with them.
#[test]
fn every_hero_shows_the_form_its_innate_gives() {
    let shows = |hero: &dotaoss_core::HeroDef, innate: &AbilityId| {
        let key = innate.key().expect("its name");
        let forms = forms(vec![row(FormCause::AbilityAtNight, key, 1, 7)]);
        let born = UnitView {
            hero: Some(hero.id),
            ..unit(SELF, vec![], vec![])
        };
        forms.of(&born, |_| None, |_| false, true).is_some()
    };
    let heroes = dotaoss_core::HEROES.iter();
    assert_eq!(dotaoss_core::HEROES.len(), 128);
    for id in [
        HeroId::PUDGE,
        HeroId::AXE,
        HeroId::LION,
        HeroId::SNIPER,
        HeroId::SVEN,
        HeroId::RIKI,
    ] {
        let hero = dotaoss_core::HEROES
            .iter()
            .find(|hero| hero.id == id)
            .expect("hero def");
        let innate = hero.innate.expect("hero innate");
        assert!(shows(hero, &innate), "{} innate should resolve", hero.key);
    }
    let without = heroes.filter(|hero| {
        let mut dealt = hero.abilities.iter().chain(&hero.innate);
        !dealt.any(|innate| shows(hero, innate))
    });
    let names = without.filter_map(|hero| Some(hero.key.rsplit_once("_hero_")?.1));
    assert_eq!(names.collect::<Vec<_>>(), Vec::<&str>::new());
}

#[test]
fn what_is_on_a_unit_shows_over_what_it_has_learned() {
    let forms = forms(vec![
        row(FormCause::Modifier, effect(0).key, 1, 7),
        row(FormCause::Ability, ability(3).key, 1, 8),
    ]);
    let abilities = vec![learned(3, Some(1))];
    let turned = unit(SELF, vec![worn(0, OTHER, 0)], abilities);
    assert_eq!(alone(&forms, &turned), Some(looks(7)));
}

/// So do couriers: both fly by the same modifier, and walk without any.
#[test]
fn a_form_of_one_side_is_not_that_of_the_other() {
    let courier = dotaoss_core::HEROES[0].key;
    let sided = |cause, name: &str, side, looks| FormBinding {
        side: Some(side),
        ..row(cause, name, 1, looks)
    };
    let wings = effect(0).key;
    let forms = forms(vec![
        sided(FormCause::Modifier, wings, FormSide::Radiant, 1),
        sided(FormCause::Modifier, wings, FormSide::Dire, 2),
        sided(FormCause::Unit, courier, FormSide::Dire, 3),
    ]);
    let drawn = |team, effects| {
        let unit = UnitView {
            template: UnitTemplateId::from_key(courier),
            team,
            ..unit(SELF, effects, Vec::new())
        };
        alone(&forms, &unit)
    };
    assert_eq!(drawn(Team::Radiant, vec![]), None);
    assert_eq!(drawn(Team::Dire, vec![]), Some(looks(3)));
    let flying = || vec![worn(0, SELF, 0)];
    assert_eq!(drawn(Team::Radiant, flying()), Some(looks(1)));
    assert_eq!(drawn(Team::Dire, flying()), Some(looks(2)));
}

/// Build 7029 has some lie there in their form, and others as they were before it.
#[test]
fn a_corpse_keeps_what_was_learned_and_only_such_forms_as_outlast_death() {
    let forms = forms(vec![
        row(FormCause::Modifier, effect(0).key, 1, 7),
        FormBinding {
            outlasts_death: true,
            ..row(FormCause::Modifier, effect(1).key, 1, 8)
        },
        row(FormCause::Ability, ability(3).key, 1, 9),
    ]);
    let corpse = |effects, abilities| {
        let dying = unit(SELF, effects, abilities);
        let form = forms.of_corpse(&dying, |_| None, |_| false, false);
        form.map(|form| form.appearance)
    };
    assert_eq!(corpse(vec![worn(0, SELF, 0)], vec![]), None);
    let both = vec![worn(1, SELF, 0), worn(0, SELF, 0)];
    assert_eq!(corpse(both, vec![]), Some(looks(8)));
    let grown = vec![learned(3, Some(1))];
    assert_eq!(corpse(vec![worn(0, SELF, 0)], grown), Some(looks(9)));
}

#[test]
fn a_row_of_what_the_simulator_does_not_know_is_no_form() {
    let forms = forms(vec![row(FormCause::Modifier, "of_nobody", 1, 7)]);
    assert!(forms.is_empty());
    assert_eq!(forms.all().count(), 0);
}
