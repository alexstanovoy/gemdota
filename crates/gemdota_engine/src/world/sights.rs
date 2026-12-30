//! What the spells of a side light up on the map. The match tells how far units see and nothing else
//! that sees, so the rest is worked out from what it does tell: missiles that fly, ground that is
//! covered, and casts with their aim. How far and how long is in the scripts of the game, which have
//! only a few names for it.
use super::SightCircle;
use crate::{api::TickRate, values::Growth};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    vec::Vec,
};
use dotaoss_core::AbilityData;
use dotaoss_proto::{
    AbilityId, EntityId, EventKind, Fixed, Inflictor, ProjectileView, Team, UnitView, Vec2,
    WorldView,
};

/// More than are ever lit at once. The oldest go first.
const MAX_LIGHTS: usize = 64;

/// Names of how far a missile sees that flies.
const OF_FLIGHT: [&str; 12] = [
    "projectile_vision_radius",
    "projectile_vision",
    "projectile_body_vision",
    "bolt_vision",
    "shot_vision",
    "arrow_vision",
    "orb_vision",
    "spear_vision",
    "dagger_vision",
    "vision_distance",
    "vision_aoe",
    "vision_radius",
];
/// Names of how far ground that is covered is seen.
const OF_GROUND: [&str; 4] = [
    "wraith_vision_radius",
    "vision_distance",
    "vision_range",
    "vision_radius",
];
/// Names of how far one sees what a spell strikes, and of how long.
const OF_STRIKE: [&str; 5] = [
    "vision_distance",
    "sight_radius_day",
    "fow_range",
    "vision_aoe",
    "vision_radius",
];
const FOR_STRIKE: [&str; 4] = [
    "vision_duration",
    "end_vision_duration",
    "sight_duration",
    "fow_duration",
];
/// A spell with this name that is aimed at nothing sees from whom it strikes, and any other from who
/// casts it.
const FROM_THE_STRUCK: &str = "sight_radius_day";
/// A missile that sees less while it flies than where it lands has a name of its own for that. The
/// area it hits is in sight for as long as the spell lasts.
const SEES_MORE_AT_ITS_END: &str = "projectile_vision_radius";

/// A spot that is lit for a while.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Light {
    team: Team,
    ability: AbilityId,
    /// It is where a cast was aimed at, for all that is known.
    is_aim: bool,
    at: Vec2,
    radius: i32,
    /// The tick of the match it goes out on.
    until: u32,
}

/// A missile of a spell on its way.
#[derive(Clone, Copy, Debug)]
struct Missile {
    ability: AbilityId,
    team: Team,
    at: Vec2,
    /// It flies along a line, and where on it stays in sight for a while after it.
    is_wave: bool,
    lit: Option<Vec2>,
}

/// What the match tells at a tick, and how fast its ticks go.
#[derive(Clone, Copy)]
struct Moment<'a> {
    view: &'a WorldView,
    pregame: dotaoss_proto::Ticks,
    rate: TickRate,
}

impl Moment<'_> {
    /// The tick of the match so many thousandths of a second from now.
    fn after(self, millis: u32) -> u32 {
        let ticks = (millis * u32::from(self.rate.per_second())).div_ceil(1000);
        self.view.game_tick(self.pregame).index() + ticks
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Sights {
    lights: Vec<Light>,
    missiles: BTreeMap<EntityId, Missile>,
    /// What is on a line, such as a hook, and has caught somebody.
    catches: BTreeSet<EntityId>,
}

impl Sights {
    /// Whether anything is lit, flies or happens that `record` would take notice of.
    pub fn is_changed_by(&self, view: &WorldView, events: &[EventKind]) -> bool {
        let casts = |event: &EventKind| matches!(event, EventKind::AbilityCast { .. });
        !self.lights.is_empty()
            || !self.missiles.is_empty()
            || missiles_of(view).next().is_some()
            || !self.catches.is_empty()
            || caught(view).next().is_some()
            || events.iter().any(casts)
    }

    pub fn record(&mut self, view: &WorldView, pregame: u32, events: &[EventKind], rate: TickRate) {
        let pregame = dotaoss_proto::Ticks::new(pregame);
        let now = Moment {
            view,
            pregame,
            rate,
        };
        self.lights
            .retain(|light| light.until > view.game_tick(pregame).index());
        for event in events {
            match event {
                EventKind::AbilityCast { .. } => {
                    self.lights.extend(cast_lights(now, events, event))
                }
                EventKind::ProjectileEnded { missile, at, .. } => {
                    if let Some(missile) = self.missiles.get_mut(missile) {
                        missile.at = *at;
                    }
                }
                _ => {}
            }
        }
        let catches: BTreeMap<_, _> = caught(view).collect();
        let news = catches.iter().filter(|(id, _)| !self.catches.contains(id));
        self.lights
            .extend(news.filter_map(|(_, &(ability, catch))| catch_light(now, ability, catch)));
        self.catches = catches.into_keys().collect();
        // What turns out to let a missile go lights up where that gets.
        self.lights.retain(|light| {
            let own = Some(Inflictor::Ability(light.ability));
            let mut missiles = view.projectiles.iter();
            !light.is_aim || !missiles.any(|one| one.inflictor == own && one.team == light.team)
        });
        let mut flying: BTreeMap<_, _> = missiles_of(view).collect();
        for (id, missile) in &mut flying {
            missile.lit = self.missiles.get(id).and_then(|before| before.lit);
            self.lights.extend(trail_light(now, missile));
        }
        let landed = self
            .missiles
            .iter()
            .filter(|(id, _)| !flying.contains_key(id));
        let landed = landed.filter_map(|(_, missile)| landing_light(now, *missile));
        self.lights.extend(landed);
        self.missiles = flying;
        let over = self.lights.len().saturating_sub(MAX_LIGHTS);
        self.lights.drain(..over);
    }

    /// Everything that the spells of the sides `is_shown` picks light up in `view`.
    pub fn circles<'a>(
        &'a self,
        view: &'a WorldView,
        is_shown: impl Fn(Team) -> bool + 'a,
    ) -> impl Iterator<Item = SightCircle> + 'a {
        let lights = self.lights.iter();
        let struck = lights.map(|light| (light.team, light.at, light.radius, true));
        let flying = missiles_of(view).filter_map(|(_, missile)| {
            let (growth, level) = caster_in(view, missile.team, missile.ability);
            let radius = units(&growth, missile.ability, &OF_FLIGHT, level)?;
            Some((missile.team, missile.at, radius, true))
        });
        let covered = view.ground_zones.iter().filter_map(|zone| {
            let Inflictor::Ability(ability) = zone.inflictor else {
                return None;
            };
            let (growth, level) = caster_in(view, zone.team, ability);
            let radius = units(&growth, ability, &OF_GROUND, level)?;
            Some((zone.team, zone.at, radius, false))
        });
        let lit = struck.chain(flying).chain(covered);
        let lit = lit.filter(move |&(team, ..)| is_shown(team));
        lit.map(|(_, pos, radius, flying)| SightCircle {
            pos,
            radius: Fixed::from_int(radius),
            flying,
            cone: None,
        })
    }
}

/// Those that fly freely. One on a line sees nothing on its way, and neither do the links behind it.
fn missiles_of(view: &WorldView) -> impl Iterator<Item = (EntityId, Missile)> + '_ {
    let is_tied = |own| view.tethers.iter().any(|tether| tether.inflictor == own);
    view.projectiles
        .iter()
        .filter_map(move |missile: &ProjectileView| {
            let own = missile.inflictor.filter(|&own| !is_tied(own))?;
            let Inflictor::Ability(ability) = own else {
                return None;
            };
            let known = Missile {
                ability,
                team: missile.team,
                at: missile.pos,
                is_wave: !missile.homing,
                lit: None,
            };
            Some((missile.id, known))
        })
}

/// What is on a line, by its ability, with whom it has caught.
fn caught(view: &WorldView) -> impl Iterator<Item = (EntityId, (AbilityId, &UnitView))> {
    view.tethers.iter().filter_map(|tether| {
        let Inflictor::Ability(ability) = tether.inflictor else {
            return None;
        };
        let catch = view.unit(tether.head.as_ref()?.caught?)?;
        Some((tether.id, (ability, catch)))
    })
}

fn catch_light(now: Moment<'_>, ability: AbilityId, catch: &UnitView) -> Option<Light> {
    let mut throwers = now
        .view
        .units
        .iter()
        .filter(|unit| level_of(unit, ability).is_some());
    let thrower = throwers.find(|unit| unit.team != catch.team)?;
    let growth = Growth::of(now.view, thrower.id);
    let level = level_of(thrower, ability);
    Some(Light {
        team: thrower.team,
        ability,
        is_aim: false,
        at: catch.pos,
        radius: units(&growth, ability, &OF_STRIKE, level)?,
        until: now.after(millis(&growth, ability, &FOR_STRIKE, level)?),
    })
}

/// What a cast lights up at once. One that lets a missile go lights up where that lands.
fn cast_lights(now: Moment<'_>, events: &[EventKind], cast: &EventKind) -> Vec<Light> {
    let Some(light) = cast_light(now, events, cast) else {
        return Vec::new();
    };
    let (growth, level) = caster_in(now.view, light.team, light.ability);
    let is_from_struck = units(&growth, light.ability, &[FROM_THE_STRUCK], level).is_some();
    let is_aimed = !matches!(
        cast,
        EventKind::AbilityCast {
            point: None,
            target: None,
            ..
        }
    );
    if is_aimed || !is_from_struck {
        return [light].into();
    }
    let struck = events.iter().filter_map(|event| match event {
        EventKind::Damaged {
            target, inflictor, ..
        } if *inflictor == Some(Inflictor::Ability(light.ability)) => now.view.unit(*target),
        _ => None,
    });
    struck
        .map(|unit| Light {
            at: unit.pos,
            ..light
        })
        .collect()
}

/// Whether `of` is a purely ground-targeted ability or item (never `NO_TARGET` or `UNIT_TARGET`).
#[must_use]
pub fn is_point_only_act(of: Option<Inflictor>) -> bool {
    let point_only = |behavior: dotaoss_core::Behavior| {
        behavior.has(dotaoss_core::Behavior::POINT)
            && !behavior.has(dotaoss_core::Behavior::NO_TARGET)
            && !behavior.has(dotaoss_core::Behavior::UNIT_TARGET)
    };
    match of {
        Some(Inflictor::Ability(ability)) => ability
            .key()
            .and_then(dotaoss_core::ability_data)
            .is_some_and(|data| point_only(data.behavior)),
        Some(Inflictor::Item(item)) => {
            dotaoss_core::item_def(item).is_some_and(|data| point_only(data.behavior))
        }
        _ => false,
    }
}

/// The same for a single place.
fn cast_light(now: Moment<'_>, events: &[EventKind], cast: &EventKind) -> Option<Light> {
    let view = now.view;
    let EventKind::AbilityCast {
        caster,
        ability,
        point,
        target,
        level,
        ..
    } = cast
    else {
        return None;
    };
    let caster = view.unit(*caster)?;
    let own = Some(Inflictor::Ability(*ability));
    let lets_go = |event: &EventKind| {
        matches!(event, EventKind::ProjectileLaunched { team, inflictor, .. }
            if *team == caster.team && *inflictor == own)
    };
    // One that is channelled has done nothing yet.
    let is_channelled = |script: &AbilityData| script.channel.iter().any(|time| time.0 > 0);
    let script = ability.key().and_then(dotaoss_core::ability_data);
    if script.is_some_and(is_channelled) || events.iter().any(lets_go) {
        return None;
    }
    let aimed = target.as_deref().and_then(|&target| view.unit(target));
    let at = match point.or(aimed.map(|unit| unit.pos)) {
        Some(at) => at,
        None if is_point_only_act(own) => return None,
        None => caster.pos,
    };
    let growth = Growth::of(view, caster.id);
    let level = level.or_else(|| level_of(caster, *ability));
    let radius = units(&growth, *ability, &OF_STRIKE, level);
    let lasts = millis(&growth, *ability, &FOR_STRIKE, level)?;
    let delay = millis(&growth, *ability, &["delay"], level).unwrap_or(0);
    Some(Light {
        team: caster.team,
        ability: *ability,
        is_aim: true,
        at,
        radius: radius.or_else(|| units(&growth, *ability, &["radius"], level))?,
        until: now.after(delay + lasts),
    })
}

/// What a wave leaves in sight on its way, once it has got a good part of that farther.
fn trail_light(now: Moment<'_>, missile: &mut Missile) -> Option<Light> {
    let Missile {
        ability, team, at, ..
    } = *missile;
    let (growth, level) = caster_in(now.view, team, ability);
    let radius = units(&growth, ability, &OF_FLIGHT, level).filter(|_| missile.is_wave)?;
    let lasts = millis(&growth, ability, &FOR_STRIKE, level)?;
    let step = Fixed::from_int(radius / 4);
    if missile.lit.is_some_and(|lit| at.within(lit, step)) {
        return None;
    }
    missile.lit = Some(at);
    Some(Light {
        team,
        ability,
        is_aim: false,
        at,
        radius,
        until: now.after(lasts),
    })
}

fn landing_light(now: Moment<'_>, missile: Missile) -> Option<Light> {
    let Missile {
        ability, team, at, ..
    } = missile;
    let (growth, level) = caster_in(now.view, team, ability);
    let is_wider = units(&growth, ability, &[SEES_MORE_AT_ITS_END], level).is_some();
    let (far, long): (&[&str], &[&str]) = if is_wider {
        (&["radius"], &["duration"])
    } else {
        (&OF_FLIGHT, &FOR_STRIKE)
    };
    Some(Light {
        team,
        ability,
        is_aim: false,
        at,
        radius: units(&growth, ability, far, level)?,
        until: now.after(millis(&growth, ability, long, level)?),
    })
}

/// The first of these values that a script has for a spell and that is not nothing, in thousandths.
fn value(growth: &Growth, ability: AbilityId, names: &[&str], level: Option<u8>) -> Option<i32> {
    let of = Inflictor::Ability(ability);
    names
        .iter()
        .filter_map(|name| growth.value(of, name, level).map(|dec| dec.0))
        .find(|&val| val > 0)
}

fn units(growth: &Growth, ability: AbilityId, names: &[&str], level: Option<u8>) -> Option<i32> {
    let of = Inflictor::Ability(ability);
    names
        .iter()
        .filter_map(|name| growth.width(of, name, level).map(Fixed::to_int))
        .find(|&val| val > 0)
}

fn millis(growth: &Growth, ability: AbilityId, names: &[&str], level: Option<u8>) -> Option<u32> {
    value(growth, ability, names, level).map(i32::unsigned_abs)
}

fn level_of(unit: &UnitView, ability: AbilityId) -> Option<u8> {
    let own = unit.abilities.iter().find(|own| own.id == ability);
    own.and_then(|own| own.level)
}

fn caster_in(view: &WorldView, team: Team, ability: AbilityId) -> (Growth, Option<u8>) {
    let mut own = view.units.iter().filter(|unit| unit.team == team);
    let unit = own
        .clone()
        .find(|unit| level_of(unit, ability).is_some())
        .or_else(|| own.find(|unit| unit.abilities.iter().any(|a| a.id == ability)));
    let Some(unit) = unit else {
        return (Growth::default(), None);
    };
    (Growth::of(view, unit.id), level_of(unit, ability))
}

#[cfg(all(test, feature = "snapshot"))]
mod tests {
    use super::{
        super::{Perspective, Perspectives, Start, Timeline, World},
        *,
    };
    use crate::clock::{Clock, Instant, Manual};
    use alloc::sync::Arc;
    use dotaoss_proto::{Angle, ObjectiveSet, RulePreset, Tick};

    fn at_tick(tick: u32) -> Instant {
        let nanos = u64::from(tick) * 40_000_000;
        Clock::new(Manual { nanos }).now().unwrap()
    }

    /// How many places are lit in a match for a side after a tick that has these missiles.
    fn lit(world: &mut World, tick: u32, projectiles: &[ProjectileView]) -> usize {
        let view = Arc::new(WorldView {
            tick: Tick::new(tick),
            viewer: Some(Team::Radiant),
            projectiles: projectiles.to_vec(),
            ..WorldView::default()
        });
        let at = at_tick(tick);
        let told = world.ingest(at, view.clone(), &[], None, Perspectives::RADIANT, |_| {});
        told.unwrap();
        world.sights.circles(&view, |_| true).count()
    }

    /// A spell whose missile sees as it flies, and leaves light where it lands.
    fn seeing_spell() -> AbilityId {
        let base = Growth::default();
        let sees = |&spell: &AbilityId| {
            units(&base, spell, &OF_FLIGHT, None).is_some()
                && millis(&base, spell, &FOR_STRIKE, None).is_some()
        };
        let mut spells = (0..dotaoss_core::ABILITY_COUNT as u16).map(AbilityId);
        spells.find(sees).expect("the game has some")
    }

    /// It has another number then, or is gone, and nobody tells how it ended.
    #[test]
    fn a_missile_leaves_no_light_where_it_was_as_another_connection_came_in_between() {
        let start = Start {
            match_id: 1,
            map: dotaoss_core::DOTA_ID,
            preset: RulePreset::Default,
            objectives: ObjectiveSet::ALL,
            rate: TickRate::new(30).unwrap(),
            perspective: Perspective::Team(Team::Radiant),
            pregame: 0,
            timeline: Timeline::Arrival,
        };
        let shot = ProjectileView {
            id: EntityId::new(2, 1),
            pos: Vec2::default(),
            facing: Angle::default(),
            team: Team::Radiant,
            source: None,
            target: None,
            inflictor: Some(Inflictor::Ability(seeing_spell())),
            seen_by: None,
            model: None,
            disjointable: false,
            homing: false,
        };
        let [mut resumed, mut watched] = [0, 0].map(|tick| World::start(&start, at_tick(tick)));
        for world in [&mut resumed, &mut watched] {
            assert_ne!(lit(world, 1, &[shot]), 0, "it sees as it flies");
        }
        resumed.reconnect();
        assert_eq!(lit(&mut resumed, 9, &[]), 0, "nobody told where it landed");
        assert_ne!(lit(&mut watched, 2, &[]), 0, "it has landed in sight");
    }
}
