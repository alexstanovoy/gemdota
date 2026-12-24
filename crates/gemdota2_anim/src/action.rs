//! Translate a single disclosed action into an authored activity. The host
//! supplies the action lifetime, movement facts and visible form/equipment tags.
//! Nothing here detects a release, channel, attack or cancellation from samples.
use crate::{
    ActionProgress, ActivityId, AnimError, AnimIntent, Animator, DecodeError, DrawKey, GameTime,
    GraphRef, Handle, ModifierId, Phase, Purpose, Selection, SequenceGraph, Slot, Span, Timing,
    attack_point,
};
use heatel::keyvalues::Kv;
use std::sync::Arc;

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
    InflictorWithheld,
    UnboundAbility,
    NoMapping,
    Disabled,
    PassiveDeclaration,
    NeedsSwing,
    MissingActivity,
    InvalidLevel,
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
    playback: crate::Rate,
    alternate: bool,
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
    #[must_use]
    pub const fn point(self) -> Option<Span> {
        self.point
    }

    /// Whether this swing plays the model's second attack rather than its first.
    #[must_use]
    pub const fn is_alternate(self) -> bool {
        self.alternate
    }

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
        let timing = time
            .timing(self.point)?
            .scaled(self.playback)
            .ok_or(ActionError::InvalidTiming)?;
        Ok(actor.reanchor(self.handle, phase, timing)?)
    }

    /// Continue an active windup or cast sequence seamlessly into `Phase::Recovery` without
    /// rewinding clip playback. Starts at `authored_point + backswing_elapsed * rate` (clamped
    /// to never move behind the clip's current age at `at`), scaling rate across the remaining
    /// clip tail when `backswing_duration` is provided.
    pub fn enter_recovery(
        self,
        actor: &mut Animator<'_>,
        at: GameTime,
        backswing_elapsed: Span,
        backswing_duration: Option<Span>,
    ) -> Result<(), ActionError> {
        let current = actor
            .current(self.handle.slot())
            .filter(|seg| seg.handle == self.handle)
            .ok_or(AnimError::StaleHandle)?;
        let prev_age = current
            .timing
            .age_at(at)
            .ok_or(ActionError::InvalidTiming)?;
        let authored_point_us = self.point.and_then(|p| {
            let scaled = (u128::from(p.0) * u128::from(self.playback.clip))
                / u128::from(self.playback.game.get());
            u32::try_from(scaled).ok().filter(|&v| v > 0)
        });
        let clip_dur_us = current.duration.0;
        let point_us = authored_point_us.map_or_else(
            || u32::try_from(prev_age.micros()).unwrap_or(u32::MAX),
            |p| p.min(clip_dur_us),
        );
        let tail_us = clip_dur_us.saturating_sub(point_us);
        let rate = match (tail_us, backswing_duration.filter(|d| d.0 > 0)) {
            (tail, Some(dur)) if tail > 0 => {
                crate::Rate::fit(Span(tail), dur).unwrap_or(current.timing.rate)
            }
            _ => current.timing.rate,
        };
        let point_age =
            crate::Age::from_micros(u64::from(point_us)).ok_or(ActionError::InvalidTiming)?;
        let target_age = Timing {
            at: GameTime(0),
            age: point_age,
            rate,
        }
        .age_at(GameTime(i64::from(backswing_elapsed.0)))
        .ok_or(ActionError::InvalidTiming)?;
        let age = target_age.max(prev_age);
        Ok(actor.reanchor(self.handle, Phase::Recovery, Timing { at, age, rate })?)
    }
}

struct Tiers(Vec<(u32, Option<ModifierId>)>);

impl Tiers {
    fn read(
        graph: &SequenceGraph,
        unit: &Kv,
        base: Option<&Kv>,
        field: &str,
    ) -> Result<Self, DecodeError> {
        let mut thresholds = Vec::new();
        let Some(values) = unit.get(field).or_else(|| base?.get(field)) else {
            return Ok(Self(thresholds));
        };
        for (tag, value) in values
            .block()
            .ok_or_else(|| DecodeError::InvalidValue(format!("{field} must be a block")))?
        {
            let min = value
                .as_str()
                .and_then(|s| s.trim().parse::<u16>().ok())
                .ok_or_else(|| {
                    DecodeError::InvalidValue(format!("invalid threshold in {field}"))
                })?;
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
    graph: GraphRef<'a>,
    activity: ActivityId,
    alternate: Option<ActivityId>,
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
    ) -> Result<Self, DecodeError> {
        Self::read_ref(GraphRef::Borrowed(graph), unit, base, activity)
    }

    pub fn read_shared(
        graph: Arc<SequenceGraph>,
        unit: &Kv,
        base: Option<&Kv>,
        activity: ActivityId,
    ) -> Result<AttackBinding<'static>, DecodeError> {
        AttackBinding::read_ref(GraphRef::Shared(graph), unit, base, activity)
    }

    /// Construct from pre-cooked pack attack parameters without runtime KV parsing.
    pub fn from_cooked(
        graph: Arc<SequenceGraph>,
        activity: ActivityId,
        point: Option<Span>,
        range_tiers: &[(u32, &str)],
        speed_tiers: &[(u32, &str)],
    ) -> Result<AttackBinding<'static>, DecodeError> {
        if graph.variants(activity).is_none() {
            return Err(DecodeError::ActivityOutsideModel);
        }
        let build_tiers = |raw: &[(u32, &str)]| -> Tiers {
            let mut list: Vec<(u32, Option<ModifierId>)> = raw
                .iter()
                .map(|&(min, tag)| (min, graph.modifier(tag)))
                .collect();
            list.sort_by_key(|(min, _)| *min);
            Tiers(list)
        };
        Ok(AttackBinding {
            distance: build_tiers(range_tiers),
            speed: build_tiers(speed_tiers),
            graph: GraphRef::Shared(graph),
            activity,
            alternate: None,
            point,
        })
    }

    /// Every swing is as likely to play `activity` as the first attack.
    #[must_use]
    pub fn with_alternate(mut self, activity: Option<ActivityId>) -> Self {
        self.alternate = activity;
        self
    }

    /// Bind an attack activity without unit KV thresholds (used when a pack has no unit script).
    pub fn default_shared(
        graph: Arc<SequenceGraph>,
        activity: ActivityId,
    ) -> Result<AttackBinding<'static>, DecodeError> {
        if graph.variants(activity).is_none() {
            return Err(DecodeError::ActivityOutsideModel);
        }
        Ok(AttackBinding {
            graph: GraphRef::Shared(graph),
            activity,
            alternate: None,
            point: None,
            distance: Tiers(Vec::new()),
            speed: Tiers(Vec::new()),
        })
    }

    fn read_ref(
        graph: GraphRef<'a>,
        unit: &Kv,
        base: Option<&Kv>,
        activity: ActivityId,
    ) -> Result<Self, DecodeError> {
        if graph.variants(activity).is_none() {
            return Err(DecodeError::ActivityOutsideModel);
        }
        let point = attack_point(unit, base)?;
        let distance = Tiers::read(&graph, unit, base, "AttackRangeActivityModifiers")?;
        let speed = Tiers::read(&graph, unit, base, "AttackSpeedActivityModifiers")?;
        Ok(Self {
            graph,
            activity,
            alternate: None,
            point,
            distance,
            speed,
        })
    }

    pub fn point(&self) -> Option<Span> {
        self.point
    }

    /// Start the attack or, by the toss of a coin, its alternate.
    pub fn start(
        &self,
        actor: &mut Animator<'_>,
        swing: Swing,
        visible: &[ModifierId],
        key: DrawKey,
        time: ActionTime,
    ) -> Result<ActiveAction, ActionError> {
        self.play(self.alternate, actor, swing, visible, key, time)
    }

    /// Start the attack itself, whatever `start` would pick.
    pub fn start_first(
        &self,
        actor: &mut Animator<'_>,
        swing: Swing,
        visible: &[ModifierId],
        key: DrawKey,
        time: ActionTime,
    ) -> Result<ActiveAction, ActionError> {
        self.play(None, actor, swing, visible, key, time)
    }

    fn play(
        &self,
        alternate: Option<ActivityId>,
        actor: &mut Animator<'_>,
        swing: Swing,
        visible: &[ModifierId],
        key: DrawKey,
        time: ActionTime,
    ) -> Result<ActiveAction, ActionError> {
        if !std::ptr::eq(&*self.graph, actor.graph()) {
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
        let modifiers = &all[..n];
        let alternate = alternate.filter(|&second| {
            key.draw(Purpose::SWING) & 1 == 1 && self.graph.select(second, modifiers, key).is_some()
        });
        let phase = Phase::Attack;
        let handle = actor.start(
            Slot::Base,
            AnimIntent {
                selection: Selection::Activity(alternate.unwrap_or(self.activity), modifiers),
                phase,
                key,
                timing: time.timing(self.point)?,
            },
        )?;
        Ok(ActiveAction {
            handle,
            phase,
            point: self.point,
            playback: crate::Rate::NORMAL,
            alternate: alternate.is_some(),
        })
    }
}

/// Engine key for a permitted ability or item. The adapter owns the key space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AbilityKey(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CastStage {
    /// One-based level at start.
    Windup(u32),
    Channel,
    /// What the cast let go of comes back.
    Return,
}

#[derive(Clone, Copy, Debug)]
pub struct CastFact<'a> {
    pub ability: Option<AbilityKey>,
    pub stage: CastStage,
    pub modifiers: &'a [ModifierId],
    pub key: DrawKey,
    pub time: ActionTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivityLink {
    Unspecified,
    /// Explicit negative in the script. Never replace it with a parent activity.
    Disabled,
    /// Default passive with no matching cast activity on this body.
    Passive(String),
    /// Autocast attack with no separate matching cast activity. A disclosed
    /// swing uses AttackBinding. A toggle or proc cannot start a swing here.
    Attack(String),
    Unresolved(String),
    Model(ActivityId),
}

impl ActivityLink {
    fn read(graph: &SequenceGraph, name: Option<&str>) -> Self {
        match name {
            None => Self::Unspecified,
            // The format sentinel has no model reference.
            Some("ACT_INVALID") => Self::Disabled,
            Some(name) => graph
                .activity(name)
                .map_or_else(|| Self::Unresolved(name.to_owned()), Self::Model),
        }
    }
    fn cast(graph: &SequenceGraph, row: &crate::AbilityAnimation<'_>) -> Self {
        let declared = Self::read(graph, row.cast);
        let Self::Unresolved(name) = declared else {
            return declared;
        };
        let flags = row.behavior.unwrap_or_default();
        let has = |flag: &str| flags.split('|').any(|value| value.trim() == flag);
        if has("DOTA_ABILITY_BEHAVIOR_ATTACK") && has("DOTA_ABILITY_BEHAVIOR_AUTOCAST") {
            return Self::Attack(name);
        }
        if has("DOTA_ABILITY_BEHAVIOR_PASSIVE")
            && ![
                "DOTA_ABILITY_BEHAVIOR_UNIT_TARGET",
                "DOTA_ABILITY_BEHAVIOR_POINT",
                "DOTA_ABILITY_BEHAVIOR_NO_TARGET",
                "DOTA_ABILITY_BEHAVIOR_TOGGLE",
                "DOTA_ABILITY_BEHAVIOR_CHANNELLED",
                "DOTA_ABILITY_BEHAVIOR_ATTACK",
            ]
            .into_iter()
            .any(has)
        {
            return Self::Passive(name);
        }
        Self::Unresolved(name)
    }
    fn resolve(&self) -> Result<ActivityId, ActionError> {
        match self {
            Self::Unspecified => Err(ActionError::NoMapping),
            Self::Disabled => Err(ActionError::Disabled),
            Self::Passive(_) => Err(ActionError::PassiveDeclaration),
            Self::Attack(_) => Err(ActionError::NeedsSwing),
            Self::Unresolved(_) => Err(ActionError::MissingActivity),
            Self::Model(id) => Ok(*id),
        }
    }
}

pub struct BoundAbility {
    pub cast: ActivityLink,
    pub channel: ActivityLink,
    pub returning: ActivityLink,
    pub gesture: Option<crate::GestureSlot>,
    pub playback: crate::Rate,
    pub ignores_model_scale: bool,
    points: Vec<Span>,
}

impl BoundAbility {
    pub fn cast_point(&self, level: u32) -> Option<Span> {
        crate::bindings::point_at(&self.points, level)
    }
}

/// Client-owned per-rig table. The same binding operation accepts a unit's own
/// definitions, shared abilities or an explicitly disclosed alternate form.
pub struct CastBindings<'a> {
    graph: GraphRef<'a>,
    slots: crate::GestureSlots,
    entries: std::collections::BTreeMap<AbilityKey, BoundAbility>,
}

impl<'a> CastBindings<'a> {
    pub fn new(graph: &'a SequenceGraph, slots: crate::GestureSlots) -> Self {
        Self {
            graph: GraphRef::Borrowed(graph),
            slots,
            entries: Default::default(),
        }
    }

    pub fn new_shared(
        graph: Arc<SequenceGraph>,
        slots: crate::GestureSlots,
    ) -> CastBindings<'static> {
        CastBindings {
            graph: GraphRef::Shared(graph),
            slots,
            entries: Default::default(),
        }
    }

    /// Bind a pre-cooked ability animation row without runtime KV parsing.
    pub fn bind_cooked(
        &mut self,
        id: AbilityKey,
        row: &crate::AbilityAnimation<'_>,
    ) -> Result<(), DecodeError> {
        if self.entries.contains_key(&id) {
            return Err(DecodeError::DuplicateBinding {
                id: format!("{id:?}"),
            });
        }
        self.entries.insert(
            id,
            BoundAbility {
                cast: ActivityLink::cast(&self.graph, row),
                channel: ActivityLink::read(&self.graph, row.channel),
                returning: ActivityLink::read(&self.graph, row.returning),
                gesture: row.gesture,
                playback: row.playback,
                ignores_model_scale: row.ignores_model_scale,
                points: row.points.clone(),
            },
        );
        Ok(())
    }

    pub fn bind(
        &mut self,
        id: AbilityKey,
        global: &Kv,
        unit: &Kv,
        key: &str,
    ) -> Result<(), DecodeError> {
        if self.entries.contains_key(&id) {
            return Err(DecodeError::DuplicateBinding {
                id: format!("{id:?}"),
            });
        }
        let row = crate::AbilityAnimation::read(global, unit, key)?.ok_or_else(|| {
            DecodeError::MissingDefinition {
                key: key.to_owned(),
            }
        })?;
        self.entries.insert(
            id,
            BoundAbility {
                cast: ActivityLink::cast(&self.graph, &row),
                channel: ActivityLink::read(&self.graph, row.channel),
                returning: ActivityLink::read(&self.graph, row.returning),
                gesture: row.gesture,
                playback: row.playback,
                ignores_model_scale: row.ignores_model_scale,
                points: row.points,
            },
        );
        Ok(())
    }

    pub fn get(&self, key: AbilityKey) -> Option<&BoundAbility> {
        self.entries.get(&key)
    }

    /// A channel edge selects only its own authored activity. The caller explicitly
    /// ends a previous segment if the gameplay action stopped or was interrupted.
    pub fn start(
        &self,
        actor: &mut Animator<'_>,
        fact: CastFact<'_>,
    ) -> Result<ActiveAction, ActionError> {
        if !std::ptr::eq(&*self.graph, actor.graph()) {
            return Err(AnimError::WrongGraph.into());
        }
        let id = fact.ability.ok_or(ActionError::InflictorWithheld)?;
        let binding = self.get(id).ok_or(ActionError::UnboundAbility)?;
        let own = binding.gesture.map_or(Slot::Base, |g| self.slots.slot(g));
        let (activity, slot, point, phase, playback) = match fact.stage {
            CastStage::Windup(0) => return Err(ActionError::InvalidLevel),
            CastStage::Windup(level) => (
                binding.cast.resolve()?,
                own,
                binding.cast_point(level),
                Phase::Cast,
                binding.playback,
            ),
            CastStage::Channel => (
                binding.channel.resolve()?,
                Slot::Base,
                None,
                Phase::Channel,
                crate::Rate::NORMAL,
            ),
            CastStage::Return => (
                binding.returning.resolve()?,
                own,
                None,
                Phase::Gesture,
                binding.playback,
            ),
        };
        let timing = fact
            .time
            .timing(point)?
            .scaled(playback)
            .ok_or(ActionError::InvalidTiming)?;
        let handle = actor.start(
            slot,
            AnimIntent {
                selection: Selection::Activity(activity, fact.modifiers),
                phase,
                key: fact.key,
                timing,
            },
        )?;
        Ok(ActiveAction {
            handle,
            phase,
            point,
            playback,
            alternate: false,
        })
    }
}

/// Some summon abilities are declared in the summoner's script. Index declaration
/// owners once at cook time. Never pick an owner by file or roster iteration order.
pub struct AbilitySources<'a> {
    global: &'a Kv,
    owners: std::collections::BTreeMap<String, Option<&'a Kv>>,
}

impl<'a> AbilitySources<'a> {
    pub fn new(global: &'a Kv, units: impl IntoIterator<Item = &'a Kv>) -> Self {
        let mut owners = std::collections::BTreeMap::new();
        for unit in units {
            for (name, _) in unit.children_of("AbilityDefinitions") {
                owners
                    .entry(name.to_ascii_lowercase())
                    .and_modify(|owner| *owner = None)
                    .or_insert(Some(unit));
            }
        }
        Self { global, owners }
    }
}

impl CastBindings<'_> {
    /// Bind the actor's actual slot to the actor's own graph. The declaring
    /// script supplies only KV fields. No other unit's rig can supply a clip.
    pub fn bind_slot<'a>(
        &mut self,
        id: AbilityKey,
        sources: &AbilitySources<'_>,
        actor: &'a Kv,
        slot: u16,
    ) -> Result<&'a str, DecodeError> {
        let name = actor
            .get(&format!("Ability{slot}"))
            .and_then(Kv::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(DecodeError::MissingAbilitySlot {
                slot: usize::from(slot),
            })?;
        let local = actor
            .children_of("AbilityDefinitions")
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case(name));
        let owner = if local {
            actor
        } else {
            match sources.owners.get(&name.to_ascii_lowercase()) {
                Some(Some(row)) => *row,
                Some(None) => {
                    return Err(DecodeError::AmbiguousAbility {
                        name: name.to_owned(),
                    });
                }
                None => actor,
            }
        };
        self.bind(id, sources.global, owner, name)?;
        Ok(name)
    }
}
