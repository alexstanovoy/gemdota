//! Translate a single disclosed action into an authored activity. The host
//! supplies the action lifetime, movement facts and visible form/equipment tags.
//! Nothing here detects a release, channel, attack or cancellation from samples.
use crate::{
    ActionProgress, ActivityId, AnimError, AnimIntent, Animator, DrawKey, GameTime, Handle,
    ModifierId, Phase, Selection, SequenceGraph, Slot, Span, Timing, attack_point,
};
use heatel::keyvalues::Kv;

/// Actual distance to the disclosed aim at swing start in Q16.16 world units.
/// A reach stat cannot stand in for the distance to a specific target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttackDistance(pub u32);
/// Effective attack speed in Q16.16 stat units. Used only to select modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttackSpeed(pub u32);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Swing {
    pub distance: Option<AttackDistance>,
    pub speed: Option<AttackSpeed>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionTime {
    /// Always measured from this action's start, including in recovery.
    Progress(GameTime, ActionProgress),
    /// Explicit phase age and effective gameplay gain, for example on channels
    /// or instant actions with no nonzero point to normalize.
    Elapsed(Timing),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionError {
    DistanceWithheld,
    SpeedWithheld,
    MissingPoint,
    InvalidTiming,
    TooManyModifiers,
    Animation(AnimError),
}

impl From<AnimError> for ActionError {
    fn from(e: AnimError) -> Self {
        Self::Animation(e)
    }
}

/// A selected sequence stays attached to its handle across gain changes and
/// recovery. This is a presentation lifetime, independent of the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveAction {
    pub handle: Handle,
    phase: Phase,
    point: Option<Span>,
}

impl ActionTime {
    fn timing(self, point: Option<Span>) -> Result<Timing, ActionError> {
        match self {
            Self::Progress(at, gain) => gain
                .timing(
                    at,
                    point
                        .filter(|p| p.0 != 0)
                        .ok_or(ActionError::MissingPoint)?,
                )
                .ok_or(ActionError::InvalidTiming),
            Self::Elapsed(timing) => Ok(timing),
        }
    }
}

impl ActiveAction {
    pub fn reanchor(
        self,
        actor: &mut Animator<'_>,
        time: ActionTime,
        recovery: bool,
    ) -> Result<(), ActionError> {
        let phase = if recovery {
            Phase::Recovery
        } else {
            self.phase
        };
        Ok(actor.reanchor(self.handle, phase, time.timing(self.point)?)?)
    }
}

struct Tiers(Vec<(u32, Option<ModifierId>)>);

impl Tiers {
    fn read(
        graph: &SequenceGraph,
        unit: &Kv,
        base: Option<&Kv>,
        field: &str,
    ) -> Result<Self, String> {
        let mut thresholds = Vec::new();
        let Some(values) = unit.get(field).or_else(|| base?.get(field)) else {
            return Ok(Self(thresholds));
        };
        for (tag, value) in values
            .block()
            .ok_or_else(|| format!("{field} must be a block"))?
        {
            let min = value
                .as_str()
                .and_then(|s| s.trim().parse::<u16>().ok())
                .ok_or_else(|| format!("invalid threshold in {field}"))?;
            thresholds.push((u32::from(min) << 16, graph.modifier(tag)));
        }
        thresholds.sort_by_key(|(min, _)| *min);
        Ok(Self(thresholds))
    }
    fn modifier(
        &self,
        value: Option<u32>,
        missing: ActionError,
    ) -> Result<Option<ModifierId>, ActionError> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let value = value.ok_or(missing)?;
        // Empty or unmapped tags explicitly end the previous tier.
        let n = self.0.partition_point(|(min, _)| *min <= value);
        Ok(n.checked_sub(1).and_then(|i| self.0[i].1))
    }
}

pub struct AttackBinding<'a> {
    graph: &'a SequenceGraph,
    activity: ActivityId,
    point: Option<Span>,
    distance: Tiers,
    speed: Tiers,
}

impl<'a> AttackBinding<'a> {
    /// Bind the ordinary attack activity or a disclosed attack class supplied
    /// by the client's hook table. All threshold names come from the unit KV.
    pub fn read(
        graph: &'a SequenceGraph,
        unit: &Kv,
        base: Option<&Kv>,
        activity: ActivityId,
    ) -> Result<Self, String> {
        if graph.variants(activity).is_none() {
            return Err("attack activity outside model".into());
        }
        Ok(Self {
            graph,
            activity,
            point: attack_point(unit, base)?,
            distance: Tiers::read(graph, unit, base, "AttackRangeActivityModifiers")?,
            speed: Tiers::read(graph, unit, base, "AttackSpeedActivityModifiers")?,
        })
    }

    pub fn start(
        &self,
        actor: &mut Animator<'_>,
        swing: Swing,
        visible: &[ModifierId],
        key: DrawKey,
        time: ActionTime,
    ) -> Result<ActiveAction, ActionError> {
        if !std::ptr::eq(self.graph, actor.graph()) {
            return Err(AnimError::WrongGraph.into());
        }
        let distance = self
            .distance
            .modifier(swing.distance.map(|v| v.0), ActionError::DistanceWithheld)?;
        let speed = self
            .speed
            .modifier(swing.speed.map(|v| v.0), ActionError::SpeedWithheld)?;
        let mut all = [ModifierId(0); 64];
        let mut n = 0;
        for tag in visible.iter().copied().chain(distance).chain(speed) {
            if all[..n].contains(&tag) {
                continue;
            }
            *all.get_mut(n).ok_or(ActionError::TooManyModifiers)? = tag;
            n += 1;
        }
        let phase = Phase::Attack;
        let handle = actor.start(
            Slot::Base,
            AnimIntent {
                selection: Selection::Activity(self.activity, &all[..n]),
                phase,
                key,
                timing: time.timing(self.point)?,
            },
        )?;
        Ok(ActiveAction {
            handle,
            phase,
            point: self.point,
        })
    }
}
