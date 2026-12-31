//! The gestures that the code of the game starts on top of whatever a body does. Which one goes on
//! and how far it is follows from the frame alone, so a jump in time shows what watching would.
use super::draw_key;
use dotaoss_proto::{
    AbilityId, ActionPhase, Beat, EffectId, EffectView, EntityId, Inflictor, ItemId, UnitView,
};
use gemdota_anim::{
    ActivityId, Age, AnimIntent, Animator, GameTime, Handle, ModifierId, Phase, Purpose, Rate,
    Selection, SequenceGraph, SequenceId, Slot, Stop, Timing,
};
use gemdota_assets::{GestureBinding, GestureCause, GestureMoment};
use gemdota_engine::api::{Moment, UnitSample, WorldFrame};
use std::collections::BTreeMap;

/// Longer than any gesture takes that ends by itself, and no longer than the frame tells of what has
/// just happened: what is on a unit and is not told of came before that.
const LONGEST_MICROS: i64 = 2_000_000;

/// What starts a gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Trigger {
    Windup(Inflictor),
    BrokenOff(Inflictor),
    Cast(Inflictor),
    ChannelEnd(Inflictor),
    Arrival(Inflictor),
    Summoned(Inflictor),
    Gained(EffectId),
    /// Of who put it on.
    Given(EffectId),
    Lost(EffectId),
}

impl Trigger {
    /// Of what is over in a moment, by when that was. What has come over a unit goes on instead, for as
    /// long as it is on the unit.
    fn of(moment: Moment) -> Option<Self> {
        Some(match moment {
            Moment::Cast(by) => Self::Cast(by),
            Moment::WoundUp(by) => Self::Windup(by),
            Moment::BrokeOff(by) => Self::BrokenOff(by),
            Moment::Channelled(by) => Self::ChannelEnd(by),
            Moment::Arrived(by) => Self::Arrival(by),
            Moment::Summoned(by) => Self::Summoned(by),
            Moment::Gained(_) => return None,
            Moment::Lost(effect) => Self::Lost(effect),
        })
    }

    /// Whether the gesture goes on for as long as what started it does.
    const fn is_held(self) -> bool {
        matches!(self, Self::Gained(_) | Self::Given(_))
    }
}

/// Every gesture there is, by the names of the activities.
#[derive(Clone, Debug, Default)]
pub struct Gestures {
    rows: BTreeMap<Trigger, Vec<String>>,
    /// What comes back to who has thrown it, by the ability.
    returns: BTreeMap<AbilityId, String>,
}

fn inflictor_of(row: &GestureBinding) -> Option<Inflictor> {
    match row.cause {
        GestureCause::Ability => AbilityId::from_key(&row.name).map(Inflictor::Ability),
        GestureCause::Item => ItemId::from_key(&row.name).map(Inflictor::Item),
        GestureCause::Modifier => None,
    }
}

impl Gestures {
    #[must_use]
    pub fn read(bindings: &[GestureBinding]) -> Self {
        let mut gestures = Self::default();
        for row in bindings {
            let by = inflictor_of(row);
            let effect = EffectId::from_key(&row.name);
            let trigger = match row.moment {
                GestureMoment::Windup => by.map(Trigger::Windup),
                GestureMoment::BrokenOff => by.map(Trigger::BrokenOff),
                GestureMoment::Cast => by.map(Trigger::Cast),
                GestureMoment::ChannelEnd => by.map(Trigger::ChannelEnd),
                GestureMoment::Arrival => by.map(Trigger::Arrival),
                GestureMoment::Summoned => by.map(Trigger::Summoned),
                GestureMoment::Gained if row.is_of_caster => effect.map(Trigger::Given),
                GestureMoment::Gained => effect.map(Trigger::Gained),
                GestureMoment::Lost => effect.map(Trigger::Lost),
                GestureMoment::Return => {
                    if let Some(Inflictor::Ability(ability)) = by {
                        gestures.returns.insert(ability, row.activity.clone());
                    }
                    continue;
                }
            };
            if let Some(trigger) = trigger {
                let ways = gestures.rows.entry(trigger).or_default();
                ways.push(row.activity.clone());
            }
        }
        gestures
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty() && self.returns.is_empty()
    }

    /// What a unit does when something it has thrown by `ability` comes back.
    pub(super) fn returning(&self, ability: AbilityId) -> Option<&str> {
        self.returns.get(&ability).map(String::as_str)
    }

    /// Those that a model can make. A throw is bound with the cast it belongs to, for its gesture
    /// gives way to another when the weapon turns back.
    pub(super) fn of_model(&self, graph: &SequenceGraph) -> ModelGestures {
        let is_throw = |trigger: &Trigger| {
            matches!(trigger, Trigger::Windup(Inflictor::Ability(ability))
                if self.returns.contains_key(ability))
        };
        let rows = self.rows.iter().filter(|(trigger, _)| !is_throw(trigger));
        let rows = rows.filter_map(|(&trigger, names)| {
            let ways = names.iter().filter_map(|name| graph.activity(name));
            let ways: Vec<_> = ways.collect();
            (!ways.is_empty()).then_some((trigger, ways))
        });
        ModelGestures(rows.collect())
    }
}

/// The gestures of one model.
#[derive(Clone, Debug, Default)]
pub struct ModelGestures(BTreeMap<Trigger, Vec<ActivityId>>);

impl ModelGestures {
    /// Whether the code of `ability` has the model make a gesture as that takes effect.
    pub(super) fn tells_of_cast(&self, ability: AbilityId) -> bool {
        let trigger = Trigger::Cast(Inflictor::Ability(ability));
        self.0.contains_key(&trigger)
    }

    fn begun(&self, trigger: Trigger, began: i64) -> Option<Begun> {
        self.0
            .contains_key(&trigger)
            .then_some(Begun { trigger, began })
    }
}

/// A gesture, and when in the time of the game it began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Begun {
    trigger: Trigger,
    began: i64,
}

/// What units have put on others, by who has.
#[derive(Default)]
pub(super) struct Given(Vec<(EntityId, EffectId, Since)>);

impl Given {
    /// Of those that have their caster make a gesture.
    pub fn read(gestures: &Gestures, frame: &WorldFrame<'_>) -> Self {
        let of_casters: Vec<_> = gestures
            .rows
            .keys()
            .filter_map(|trigger| match *trigger {
                Trigger::Given(effect) => Some(effect),
                _ => None,
            })
            .collect();
        let mut given = Vec::new();
        for unit in frame.units() {
            for worn in &unit.observation().effects {
                if of_casters.contains(&worn.id)
                    && let Some(caster) = worn.caster
                {
                    let since = Since::of(worn, unit.observation().id, frame);
                    given.push((caster, worn.id, since));
                }
            }
        }
        Self(given)
    }
}

/// Since when something is on a unit.
#[derive(Clone, Copy, Debug)]
enum Since {
    /// By its own clock.
    Clock(i64),
    /// It has none. When it came, if that was just now.
    Came(Option<i64>),
}

impl Since {
    fn of(worn: &EffectView, wearer: EntityId, frame: &WorldFrame<'_>) -> Self {
        let Some(time) = worn.time else {
            let moments = frame.moments(wearer);
            let came = moments.filter(|(moment, _)| *moment == Moment::Gained(worn.id));
            return Self::Came(came.map(|(_, at)| at).max());
        };
        let gone = time.total.count().saturating_sub(time.left.count());
        let gone = i64::from(gone) * 1_000_000 / i64::from(frame.rate().per_second()).max(1);
        Self::Clock(frame.snapshot_time().0.saturating_sub(gone))
    }

    /// When that began, for a body that has `known` when until now.
    fn began(self, known: Option<i64>, now: i64) -> i64 {
        match self {
            Self::Clock(at) => at,
            Self::Came(at) => at.max(known).unwrap_or(now - LONGEST_MICROS),
        }
    }
}

/// What a gesture follows from.
pub(super) struct Seen<'a> {
    pub unit: &'a UnitSample<'a>,
    pub frame: &'a WorldFrame<'a>,
    pub given: &'a Given,
}

/// The gesture that a body makes.
#[derive(Clone, Debug, Default)]
pub(super) struct Gesturing {
    now: Option<(Begun, Option<Handle>)>,
    /// What has no clock, by when it came.
    held: Vec<Begun>,
}

impl Gesturing {
    /// What the body plays for the gesture that goes on.
    pub fn sequence(&self, animator: &Animator<'_>) -> Option<SequenceId> {
        let (_, handle) = self.now?;
        let playing = animator.current(handle?.slot())?;
        (Some(playing.handle) == handle).then_some(playing.sequence)
    }

    /// Every one that a unit may be making, whether or not it is done by now.
    fn all(&mut self, own: &ModelGestures, seen: &Seen<'_>) -> Vec<Begun> {
        let Seen { unit, frame, given } = *seen;
        let obs = unit.observation();
        let worn = obs.effects.iter();
        let worn = worn.map(|worn| (Trigger::Gained(worn.id), Since::of(worn, obs.id, frame)));
        let given = given.0.iter().filter(|(caster, ..)| *caster == obs.id);
        let given = given.map(|&(_, effect, since)| (Trigger::Given(effect), since));
        let moments = frame.moments(obs.id);
        let mut all = self.begun(own, moments, worn.chain(given), frame.game_time().0);
        all.extend(windup(obs, frame).and_then(|(by, at)| own.begun(Trigger::Windup(by), at)));
        all
    }

    /// Those that follow from what has just happened to a unit, and from what is `on` it or put on
    /// others by it.
    fn begun(
        &mut self,
        own: &ModelGestures,
        moments: impl Iterator<Item = (Moment, i64)>,
        on: impl Iterator<Item = (Trigger, Since)>,
        now: i64,
    ) -> Vec<Begun> {
        let mut all: Vec<_> = moments
            .filter_map(|(moment, at)| own.begun(Trigger::of(moment)?, at))
            .collect();
        let mut held = Vec::new();
        for (trigger, since) in on {
            let known = self.held.iter().find(|known| known.trigger == trigger);
            let known = known.map(|known| known.began);
            let begun = own.begun(trigger, since.began(known, now));
            if matches!(since, Since::Came(_)) {
                held.extend(begun);
            }
            all.extend(begun);
        }
        self.held = held;
        all
    }

    /// Have a body leave off. Whether it made any gesture.
    pub fn stop(&mut self, animator: &mut Animator<'static>, at: GameTime) -> bool {
        let last = std::mem::take(self).now.and_then(|(_, handle)| handle);
        last.is_some_and(|last| animator.stop(last, at, Stop::Authored).is_ok())
    }

    /// Have a body make the last of its gestures that goes on. Whether that changed anything.
    pub fn drive(
        &mut self,
        (animator, slot): (&mut Animator<'static>, Slot),
        own: &ModelGestures,
        seen: &Seen<'_>,
        mods: &[ModifierId],
    ) -> bool {
        if own.0.is_empty() {
            return false;
        }
        let at = seen.frame.game_time();
        let entity = seen.unit.observation().id;
        let mut all = self.all(own, seen);
        all.sort_by_key(|begun| (begun.began, begun.trigger));
        let going_on = all.into_iter().rev().find_map(|begun| {
            let intent = intent(own, begun, entity, at, mods)?;
            is_going_on((animator, slot), intent, begun).then_some((begun, intent))
        });
        let last = self.now.map(|(begun, _)| begun);
        if going_on.map(|(begun, _)| begun) == last {
            return false;
        }
        let handle = self.now.take().and_then(|(_, handle)| handle);
        let Some((begun, intent)) = going_on else {
            // One that has run out is gone by itself.
            return handle.is_some_and(|last| animator.stop(last, at, Stop::Authored).is_ok());
        };
        let started = animator.start(slot, intent).ok();
        self.now = Some((begun, started));
        started.is_some()
    }
}

/// What `unit` winds up for, and since when.
fn windup(unit: &UnitView, frame: &WorldFrame<'_>) -> Option<(Inflictor, i64)> {
    let action = unit.action?;
    let by = action.inflictor?;
    let gone = action
        .phase_zero
        .until(dotaoss_proto::Tick::new(frame.header().tick));
    let beats = Beat::PER_TICK * u64::from(frame.rate().per_second());
    let gone = i64::try_from(gone.saturating_mul(1_000_000) / beats.max(1)).ok()?;
    let is_winding_up = action.phase == ActionPhase::CastPoint;
    is_winding_up.then(|| (by, frame.snapshot_time().0.saturating_sub(gone)))
}

fn intent<'a>(
    own: &ModelGestures,
    begun: Begun,
    entity: EntityId,
    at: GameTime,
    mods: &'a [ModifierId],
) -> Option<AnimIntent<'a>> {
    let ways = own.0.get(&begun.trigger)?;
    let key = draw_key(entity, 14, begun.began.cast_unsigned());
    let way = key.draw(Purpose::SWING) as usize % ways.len();
    let age = u64::try_from(at.0.saturating_sub(begun.began)).ok()?;
    Some(AnimIntent {
        selection: Selection::Activity(ways[way], mods),
        phase: Phase::Gesture,
        key,
        timing: Timing {
            at,
            age: Age::from_micros(age)?,
            rate: Rate::NORMAL,
        },
    })
}

/// Whether this shows in its `slot`: it is not over, and the body does not do the same anyway.
fn is_going_on(
    (animator, slot): (&Animator<'_>, Slot),
    intent: AnimIntent<'_>,
    begun: Begun,
) -> bool {
    let Selection::Activity(activity, mods) = intent.selection else {
        return false;
    };
    let others = Slot::all().filter(|other| *other != slot);
    let mut others = others.filter_map(|other| animator.current(other));
    if others.any(|other| other.activity == Some(activity)) {
        return false;
    }
    let graph = animator.graph();
    let Some(sequence) = graph.select(activity, mods, intent.key) else {
        return false;
    };
    if graph
        .sequence(sequence)
        .is_some_and(|own| own.flags.looping)
    {
        // Nothing else would ever end it.
        return begun.trigger.is_held();
    }
    let length = graph.duration(sequence, animator.drivers());
    length.is_some_and(|length| intent.timing.age.micros() < u64::from(length.0))
}

#[cfg(test)]
mod tests;
