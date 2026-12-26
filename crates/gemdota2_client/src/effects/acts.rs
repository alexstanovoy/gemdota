//! Effects of abilities, items, modifiers and units: how they start, what they hold on to and when
//! they stop. One way for all of them, whether the match is live or recorded.
//!
//! What happens at an instant comes with the facts of a tick. What lasts is read off the frame
//! that is shown, so that it is there however the viewer came to that frame, and gone with it.

use super::{
    ControlPoints, CpIndex, EffectBinding, EffectStage, FxAction, FxEffectId, FxStart, FxVec3,
    LiveEffect, Quat, Run, arms,
    book::{self, Book, Entries, Entry, Subject},
    facing_quat,
    missile::{Figures, Stance},
    view::MapView,
    world_pos,
};
use crate::{
    cast::{AttachmentPose, root_of},
    world_overlay,
};
use dotaoss_proto::{
    AbilityId, EffectId, EffectView, EntityId, EventKind, GroundZoneView, Inflictor, Team, Ticks,
    UnitKind, UnitView, Vec2, WorldView,
};
use gemdota2_assets::{
    Amount, Bearers, Cue, CuePoint, Numbers, Orbit, Place, Quotient, Scaled, Source, Spot, Trigger,
    Until, Who, dota_7029_constants::HIT_ATTACHMENT,
};
use gemdota2_engine::api::{GameTime, TerrainGrid, TickContext, UnitSample, WorldPoint};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// How far into an effect one that comes into view starts at most: what is older looks the same.
pub(super) const MOST_MISSED_MICROS: i64 = 2_000_000;
/// How long a missile may take to show after the act that lets it go.
const LAUNCH_MICROS: i64 = 150_000;
/// How long something goes on that nothing tells the end of.
const LONGEST_MICROS: i64 = 20_000_000;
/// How far the ground an ability covers may lie from where it was aimed.
const SAME_GROUND: f32 = 96.0;
/// Most blows of one tick that show.
const MOST_HITS: usize = 16;
/// Most units one blow has points for.
const MOST_STRUCK: usize = 16;
/// Most concurrent periodic repeat schedules kept on `EffectStage`.
const MAX_PENDING_REPEATS: usize = 64;
/// Floor on repeat intervals so zero/degenerate values never spin.
const MIN_REPEAT_STEP_MICROS: i64 = 50_000;
/// Most sampled points emitted along a single wall by `Cue.spread`.
const MAX_SPREAD_POINTS: usize = 32;
/// How long what leaps from one unit to the next may take on its way.
pub(super) const LEAP_MICROS: i64 = 1_000_000;

/// How far over the health bar of a hero the place over its head is, as measured on nine heroes of
/// build 7029 whose bars are 170 to 300 above the ground, and over that of the creeps of a lane.
const OVER_THE_BAR_OF_A_HERO: f32 = 100.0;
const OVER_THE_BAR: f32 = 48.0;

/// What an effect goes on with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Cause {
    /// A unit has a modifier.
    Worn {
        bearer: EntityId,
        effect: EffectId,
        caster: Option<EntityId>,
    },
    /// A unit is there.
    Standing(EntityId),
    /// An ability covers some ground. Including `radius` distinguishes expanding
    /// repeat pulses at the same center so each radius step fires `GroundEnd` / `Ground`.
    Ground {
        ability: AbilityId,
        team: Team,
        center: Vec2,
        radius: i32,
    },
    /// A unit is about to cast an ability.
    Casting {
        caster: EntityId,
        ability: AbilityId,
    },
    Channelling {
        caster: EntityId,
        ability: AbilityId,
    },
    /// The next blow of a unit has an ability to go with it.
    Ready {
        caster: EntityId,
        ability: AbilityId,
    },
}

impl Cause {
    fn goes_on(self, view: &WorldView) -> bool {
        let alive = |id| view.unit(id).filter(|unit| unit.hp > 0);
        match self {
            Self::Worn {
                bearer,
                effect,
                caster,
            } => alive(bearer).is_some_and(|unit| {
                let mut worn = unit.effects.iter();
                worn.any(|worn| worn.id == effect && worn.caster == caster)
            }),
            Self::Standing(id) => view.unit(id).is_some(),
            Self::Ground {
                ability,
                team,
                center,
                radius,
            } => view.ground_zones.iter().any(|zone| {
                zone.ability == ability
                    && zone.team == team
                    && zone.center == center
                    && zone.radius == radius
            }),
            Self::Casting { caster, ability } => {
                let cast = alive(caster).and_then(|unit| unit.cast);
                cast.is_some_and(|cast| cast.ability == Some(ability))
            }
            Self::Channelling { caster, ability } => {
                let channel = alive(caster).and_then(|unit| unit.channel);
                channel.is_some_and(|channel| channel.ability == ability)
            }
            Self::Ready { caster, ability } => alive(caster).is_some_and(|unit| {
                let mut held = unit.abilities.iter();
                held.any(|held| held.id == ability && arms::is_ready(held))
            }),
        }
    }
}

/// Who and what a fact is about.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Parties {
    pub caster: Option<EntityId>,
    pub target: Option<EntityId>,
    pub bearer: Option<EntityId>,
    /// Whom the caster has bound to the bearer.
    pub partner: Option<EntityId>,
    /// Where the target was before the fact, which may be the death of it.
    pub target_stood: Option<Stance>,
    /// What it struck before the target, if it leapt there from another one.
    pub previous: Option<EntityId>,
    /// Where that one was when it was struck.
    pub previous_stood: Option<Stance>,
    /// Whom a blow struck besides its target.
    pub struck: Struck,
    /// The caster is a copy of a hero.
    pub is_copy: bool,
    /// The caster lacks no health.
    pub is_unhurt: bool,
    /// How many of the modifier the bearer has.
    pub stacks: u32,
    /// How large the model of the bearer is, from corner to corner.
    pub size: Option<f32>,
    /// The bearer is on the other side than the caster.
    pub foes: bool,
    /// It is the bearer the caster aimed at, and nobody it reached from there.
    pub is_aimed_at: bool,
    /// The bearer is on the half of the map that is Dire's.
    pub on_dire_ground: bool,
    /// Where it is aimed at on the ground.
    pub point: Option<FxVec3>,
    /// Where the caster was before the fact moved it.
    pub left: Option<FxVec3>,
    /// The way over the ground from the caster to what it is aimed at.
    pub way: Option<FxVec3>,
    pub level: Option<u8>,
    /// The ability or item a modifier came from.
    pub of: Option<Inflictor>,
    /// Whether the modifier is what makes its bearer an illusion.
    pub marks_illusion: bool,
    /// How long the modifier lasts, in seconds.
    pub duration: Option<f32>,
    /// How far the ground that is covered reaches.
    pub radius: Option<f32>,
    /// Levels of orb abilities (`Quas`, `Wex`, `Exort`) carried by the caster.
    pub orbs: [Option<u8>; 3],
    /// Whether the caster's seat owns Aghanim's Shard.
    pub has_shard: bool,
    /// Initial angular phase (radians) for an orbiting instance spawned by `Source::Orbit`.
    pub orbit_phase: Option<f32>,
    /// Start timestamp in match microseconds (for deterministic orbit evaluation).
    pub started_at: i64,
}

impl Parties {
    /// Whether the bearer is one of those who have a system.
    fn suit(&self, bearers: Bearers) -> bool {
        match bearers {
            Bearers::All => true,
            Bearers::Caster => self.bearer == self.caster,
            Bearers::Others => self.bearer != self.caster,
            Bearers::Foes => self.foes,
            Bearers::Friends => !self.foes,
            Bearers::Originals => !self.is_copy,
            Bearers::Copies => self.is_copy,
            Bearers::Leaps => self.previous.is_some(),
            Bearers::Aimed => self.is_aimed_at,
            Bearers::OnRadiantGround => !self.on_dire_ground,
            Bearers::OnDireGround => self.on_dire_ground,
        }
    }
}

/// Those that one blow struck besides its target, in the order the match tells of them.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Struck {
    units: [Option<EntityId>; MOST_STRUCK],
    count: u8,
}

impl Struck {
    pub fn add(&mut self, unit: EntityId) {
        if let Some(free) = self.units.get_mut(usize::from(self.count)) {
            *free = Some(unit);
            self.count += 1;
        }
    }
}

/// What ties an effect to the match.
#[derive(Clone, Debug)]
pub(super) struct Tie {
    entry: Arc<Entry>,
    parties: Parties,
    cause: Option<Cause>,
    /// When it is over at the latest.
    end: Option<i64>,
    placed: bool,
    /// Its missile has turned back, by itself or with what it caught.
    returns: Option<Return>,
    /// It has done so since the last frame.
    turns: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Return {
    Empty,
    Caught,
}

/// Periodic re-emission schedule queued by `Cue.repeat`.
#[derive(Clone, Debug)]
pub(super) struct PendingRepeat {
    entry: Arc<Entry>,
    parties: Parties,
    cause: Option<Cause>,
    next_at: i64,
    step_micros: i64,
    remaining: Option<u32>,
    emitted: u32,
}

/// Wall-spread emission queued by `Cue.spread` until newly cast walls are placed this frame.
#[derive(Clone, Debug)]
pub(super) struct PendingSpread {
    entry: Arc<Entry>,
    parties: Parties,
    began: i64,
    now: i64,
}

/// What lasts on a frame, and since when.
type Lasting = BTreeMap<Cause, (Parties, i64)>;

/// For what has left something to fade.
pub(super) const FADE: [FxAction; 2] = [FxAction::EndCap, FxAction::Release];
/// For what is out of sight all at once.
pub(super) const CUT: [FxAction; 2] = [FxAction::Destroy, FxAction::Release];

impl EffectStage {
    /// Starts what the facts of a tick set off.
    pub(super) fn observe_facts(&mut self, terrain: &TerrainGrid, ctx: &TickContext<'_>) {
        let (Some(view), Some(at)) = (ctx.view(), ctx.game_time()) else {
            return;
        };
        self.note_ends(view, at.micros());
        for fact in ctx.facts() {
            self.arms.observe(fact.event(), &self.book, at.micros());
        }
        let mut hits = 0;
        for fact in ctx.facts() {
            let Some((on, inflictor, mut parties)) = act_of(fact.event(), view, terrain) else {
                continue;
            };
            if let EventKind::ItemBought { slot, item } = fact.event() {
                self.note_bought_upgrade(*slot, *item);
            }
            let struck = parties.target.and_then(|unit| self.known_units.get(&unit));
            parties.target_stood = struck.copied();
            if on == Trigger::Hit {
                hits += 1;
                if hits > MOST_HITS {
                    continue;
                }
                self.arms.leap(&mut parties, inflictor, at.micros());
            } else if on != Trigger::Bought
                && let Some(caster) = parties.caster
            {
                let Parties {
                    target, point, way, ..
                } = parties;
                self.aims
                    .insert((caster, inflictor), Aim { target, point, way });
            }
            let Some(subject) = Subject::of(inflictor) else {
                continue;
            };
            let left = parties.caster.and_then(|caster| left_by(ctx, caster));
            let left = left.map(|at| world_pos(WorldPoint::at(at, terrain.height_at(at))));
            let parties = Parties { left, ..parties };
            self.start_cues(on, subject, parties, None, [at.micros(); 2]);
        }
        let blows = self.arms.blows(ctx, view, &self.book);
        for (subject, parties) in blows.into_iter().take(MOST_HITS) {
            self.start_cues(Trigger::Blow, subject, parties, None, [at.micros(); 2]);
        }
        for (subject, at_ground, parties) in self.arms.blasts(ctx, view) {
            let point = world_pos(WorldPoint::at(at_ground, terrain.height_at(at_ground)));
            let parties = Parties {
                point: Some(point),
                ..parties
            };
            self.start_cues(Trigger::Blast, subject, parties, None, [at.micros(); 2]);
        }
        self.arms.ready(view, &self.book, at.micros());
    }

    /// What an effect goes on with may end on a tick no frame is drawn of. It fades from then on, and
    /// not from when it is looked at again.
    fn note_ends(&mut self, view: &WorldView, micros: i64) {
        for item in self.active.iter_mut().filter(|item| !item.is_let_go()) {
            let goes_on = match &item.binding {
                EffectBinding::Act(tie) => tie.cause.is_none_or(|cause| cause.goes_on(view)),
                EffectBinding::Projectile { projectile_id, .. } => {
                    let mut flying = view.projectiles.iter();
                    flying.any(|missile| missile.id == *projectile_id)
                }
                _ => true,
            };
            let since = item.run.over_since.unwrap_or(micros);
            item.run.over_since = (!goes_on).then_some(since);
        }
    }

    /// `began` and `now` are when the fact was and when it is seen, in microseconds of the match.
    fn start_cues(
        &mut self,
        on: Trigger,
        subject: Subject,
        parties: Parties,
        cause: Option<Cause>,
        [began, now]: [i64; 2],
    ) {
        for entry in self.book.of(on, subject).to_vec() {
            self.start_cue_that_suits(entry, parties, cause, [began, now]);
        }
    }

    fn start_cue_that_suits(
        &mut self,
        entry: Arc<Entry>,
        parties: Parties,
        cause: Option<Cause>,
        times: [i64; 2],
    ) {
        let is_due = entry.is_at(parties.level)
            && parties.suit(entry.cue.bearers)
            && self.is_doing_of(&entry, cause, parties.of);
        if is_due && !self.waits_for_partner(&entry, &parties) {
            self.start_cue(entry, parties, cause, times);
        }
    }

    /// Whether a modifier that came from `of` has an entry. Where several abilities put the same one
    /// on, each has systems of its own.
    fn is_doing_of(&self, entry: &Entry, cause: Option<Cause>, of: Option<Inflictor>) -> bool {
        let Some(Cause::Worn { effect, .. }) = cause else {
            return true;
        };
        let all = self.book.of(entry.cue.on, Subject::Effect(effect));
        entry.of.is_none() || entry.of == of || all.iter().all(|other| other.of == entry.of)
    }

    /// Two units that are bound to each other have one system between them. It begins at whom the
    /// bond was aimed.
    fn waits_for_partner(&self, entry: &Entry, parties: &Parties) -> bool {
        if !entry.names(Who::Partner) {
            return false;
        }
        let Some(partner) = parties.partner else {
            return true;
        };
        let aim = || self.aims.get(&(parties.caster?, entry.of?))?.target;
        let is_there = self.active.iter().any(|item| {
            matches!(&item.binding, EffectBinding::Act(tie) if !item.is_let_go()
                && tie.entry.number == entry.number
                && tie.parties.bearer == Some(partner))
        });
        is_there || parties.bearer.is_some() && parties.bearer == aim()
    }

    fn start_cue(
        &mut self,
        entry: Arc<Entry>,
        parties: Parties,
        cause: Option<Cause>,
        [began, now]: [i64; 2],
    ) {
        if let Some(spread) = &entry.cue.spread {
            if !spread.shard || parties.has_shard {
                self.pending_spreads.push(PendingSpread {
                    entry,
                    parties,
                    began,
                    now,
                });
            }
            return;
        }
        if let Some(repeat) = &entry.cue.repeat {
            if lacks_withheld_point(&entry.cue, entry.of, &parties) {
                return;
            }
            let seconds = |amount: &Amount| amount_of(amount, entry.of, &parties);
            let delay = entry.cue.delay.as_ref().and_then(seconds).unwrap_or(0.0);
            let first_at = began + in_micros(delay);
            let every = seconds(&repeat.every).unwrap_or(0.0);
            let step_micros = in_micros(every).max(MIN_REPEAT_STEP_MICROS);
            let total = repeat
                .count
                .as_ref()
                .and_then(seconds)
                .map(|count| (libm::roundf(count) as i32).clamp(1, 64) as u32);
            self.spawn_cue_instance(Arc::clone(&entry), parties, cause, [began, now], 0);
            if total.is_none_or(|n| n > 1) {
                let mut next_at = first_at + step_micros;
                let mut remaining = total.map(|n| n.saturating_sub(1));
                let mut emitted = 1_u32;
                let cutoff = now - MOST_MISSED_MICROS;
                while next_at < cutoff && remaining.is_none_or(|r| r > 0) {
                    next_at += step_micros;
                    emitted = emitted.saturating_add(1);
                    if let Some(r) = &mut remaining {
                        *r = r.saturating_sub(1);
                    }
                }
                if remaining.is_none_or(|r| r > 0) {
                    if self.repeats.len() >= MAX_PENDING_REPEATS {
                        self.repeats.remove(0);
                    }
                    self.repeats.push(PendingRepeat {
                        entry,
                        parties,
                        cause,
                        next_at,
                        step_micros,
                        remaining,
                        emitted,
                    });
                }
            }
            return;
        }
        self.spawn_cue_instance(entry, parties, cause, [began, now], 0);
    }

    fn spawn_cue_instance(
        &mut self,
        entry: Arc<Entry>,
        parties: Parties,
        cause: Option<Cause>,
        [began, now]: [i64; 2],
        seq: u32,
    ) {
        let seconds = |amount: &Amount| amount_of(amount, entry.of, &parties);
        let delay = if seq == 0 {
            entry.cue.delay.as_ref().and_then(seconds).unwrap_or(0.0)
        } else {
            0.0
        };
        let start = began + in_micros(delay);
        let until = &entry.cue.until;
        let lasts = match until {
            Until::After(amount) => seconds(amount).or(Some(0.0)),
            Until::Zone => zone_seconds(entry.of, &parties),
            Until::Arrival(speed) => {
                let most = entry
                    .of
                    .and_then(|of| book::value(of, "range", parties.level, parties.orbs));
                let way = parties.way.unwrap_or_default().length();
                seconds(speed).map(|speed| way.min(most.unwrap_or(f32::MAX)) / speed.max(1.0))
            }
            Until::Itself | Until::Effect | Until::Flight | Until::Unit => None,
        };
        let end = match until {
            Until::Effect | Until::Flight | Until::Unit => None,
            _ => Some(start + lasts.map_or(LONGEST_MICROS, in_micros)),
        };
        let is_past = end.is_some_and(|end| end < now)
            || *until == Until::Itself && now - start >= MOST_MISSED_MICROS;
        if is_past {
            return;
        }
        // Ground outlives the act that aimed at it, and what is over by itself asks for nothing.
        let cause = cause.filter(|cause| match until {
            Until::Itself => false,
            Until::Zone => matches!(cause, Cause::Ground { .. }),
            _ => true,
        });
        let orbit_count = entry
            .cue
            .points
            .iter()
            .find_map(|p| match &p.source {
                Source::Orbit(orbit) => Some(orbit),
                _ => None,
            })
            .map(|orbit| {
                let raw = seconds(&orbit.count).unwrap_or(1.0);
                (libm::roundf(raw) as i32).clamp(1, 16) as usize
            });
        let instances = orbit_count.unwrap_or(1);
        let base_var = variation(entry.seed_key, &parties, began);
        let ability = match entry.of {
            Some(Inflictor::Ability(ability)) => Some(ability),
            _ => None,
        };
        for idx in 0..instances {
            self.next_act_id = self.next_act_id.saturating_add(1);
            let Some(id) = FxEffectId::new((3_u64 << 60) | self.next_act_id) else {
                return;
            };
            let salt = u64::from(seq)
                .wrapping_add((idx as u64).wrapping_mul(257))
                .wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let instance_parties = Parties {
                orbit_phase: orbit_count
                    .map(|count| (idx as f32) * core::f32::consts::TAU / (count as f32)),
                started_at: start,
                ..parties
            };
            self.push_live_effect(LiveEffect {
                ability,
                template: None,
                start: FxStart {
                    at: GameTime::from_micros(start.max(now - MOST_MISSED_MICROS)),
                    id,
                    variation: if seq == 0 && idx == 0 {
                        base_var
                    } else {
                        base_var ^ salt
                    },
                    held: *until != Until::Itself,
                },
                tree: entry.tree.clone(),
                launch: None,
                points: ControlPoints::default(),
                binding: EffectBinding::Act(Box::new(Tie {
                    entry: Arc::clone(&entry),
                    parties: instance_parties,
                    cause,
                    end,
                    placed: false,
                    returns: None,
                    turns: false,
                })),
                last_sync_micros: None,
                run: Run::default(),
            });
        }
    }

    /// Emits due periodic re-emissions scheduled by `Cue.repeat`, cancelling any whose owning cause ended.
    pub(super) fn sync_repeats(&mut self, game_micros: i64) {
        if self.repeats.is_empty() {
            return;
        }
        struct DueRepeat {
            entry: Arc<Entry>,
            parties: Parties,
            cause: Option<Cause>,
            at: i64,
            seq: u32,
        }
        let causes = self.causes.as_ref();
        let mut due: Vec<DueRepeat> = Vec::new();
        self.repeats.retain_mut(|rep| {
            if let Some(cause) = rep.cause
                && causes.is_some_and(|known| !known.contains(&cause))
            {
                return false;
            }
            while rep.next_at <= game_micros && rep.remaining.is_none_or(|r| r > 0) {
                let mut parties = rep.parties;
                if let (Some(caster), Some(of)) = (parties.caster, rep.entry.of)
                    && let Some(aim) = self.aims.get(&(caster, of))
                {
                    if aim.point.is_some() {
                        parties.point = aim.point;
                    }
                    if aim.way.is_some() {
                        parties.way = aim.way;
                    }
                }
                due.push(DueRepeat {
                    entry: Arc::clone(&rep.entry),
                    parties,
                    cause: rep.cause,
                    at: rep.next_at,
                    seq: rep.emitted,
                });
                rep.emitted = rep.emitted.saturating_add(1);
                rep.next_at += rep.step_micros;
                if let Some(r) = &mut rep.remaining {
                    *r = r.saturating_sub(1);
                }
            }
            rep.remaining.is_none_or(|r| r > 0)
        });
        for item in due {
            self.spawn_cue_instance(
                item.entry,
                item.parties,
                item.cause,
                [item.at, game_micros],
                item.seq,
            );
        }
    }

    /// Resolves queued `Cue.spread` emissions along any active placed wall effects of the same caster.
    pub(super) fn drain_spreads(&mut self, figures: Figures<'_>, micros: i64) {
        if self.pending_spreads.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_spreads);
        let cp1 = CpIndex::new(1);
        for PendingSpread {
            entry,
            parties,
            began,
            now,
        } in pending
        {
            let Some(spread) = &entry.cue.spread else {
                continue;
            };
            let Some(wall_ability) = AbilityId::from_key(&spread.of) else {
                continue;
            };
            let wall_of = Some(Inflictor::Ability(wall_ability));
            let Some(cp1) = cp1 else {
                continue;
            };
            let segments: Vec<(FxVec3, FxVec3)> = self
                .active
                .iter()
                .filter(|item| !item.is_let_go())
                .filter_map(|item| {
                    let EffectBinding::Act(tie) = &item.binding else {
                        return None;
                    };
                    if tie.entry.of != wall_of
                        || tie.parties.caster != parties.caster
                        || !tie.placed
                    {
                        return None;
                    }
                    let p0 = item.points[CpIndex::ORIGIN].pos;
                    let p1 = item.points[cp1].pos;
                    ((p1 - p0).truncate().length() > 1.0).then_some((p0, p1))
                })
                .collect();
            let mut seq = 1_u32;
            for (p0, p1) in segments {
                let delta = p1 - p0;
                let len = delta.truncate().length();
                let steps = (libm::floorf(len / spread.step) as usize).min(MAX_SPREAD_POINTS - 1);
                for s in 0..=steps {
                    let t = if steps == 0 {
                        0.0
                    } else {
                        (s as f32 * spread.step).min(len) / len
                    };
                    let xy = p0 + delta * t;
                    let z = figures.ground_under(xy);
                    let pt = xy.truncate().extend(z);
                    let before_len = self.active.len();
                    self.spawn_cue_instance(
                        Arc::clone(&entry),
                        Parties {
                            point: Some(pt),
                            ..parties
                        },
                        None,
                        [began, now],
                        seq,
                    );
                    seq = seq.saturating_add(1);
                    if self.active.len() > before_len
                        && let Some(spawned) = self.active.back_mut()
                        && spawned.start.at.micros() <= micros
                    {
                        spawned.last_sync_micros = Some(micros);
                        if !spawned.follow_act(Some(figures), micros) {
                            self.active.pop_back();
                        }
                    }
                }
            }
        }
    }

    /// Starts what goes on with something the frame shows and has not been going on yet, and lets
    /// go of what the frame does not show any more.
    pub(super) fn sync_lasting(&mut self, figures: Figures<'_>, look: MapView<'_>, micros: i64) {
        let reading = Reading {
            tick: figures.around.frame.header().tick,
            part: look.part(),
        };
        let is_read = self.causes.is_some() && self.read == Some(reading);
        if self.book.is_empty() || is_read && !self.book.has_arrived() {
            return;
        }
        self.read = Some(reading);
        let arrived = self.book.take_arrived();
        let present = self.lasting(figures, look, &arrived);
        let mut current_ground_counts: BTreeMap<Cause, usize> = BTreeMap::new();
        for zone in figures.around.frame.ground_zones() {
            let cause = Cause::Ground {
                ability: zone.ability,
                team: zone.team,
                center: zone.center,
                radius: zone.radius,
            };
            *current_ground_counts.entry(cause).or_insert(0) += 1;
        }
        let prev_ground_counts = std::mem::replace(&mut self.ground_counts, current_ground_counts);
        let units = figures.around.frame.units();
        let units = units.map(|unit| (unit.observation().id, figures.stance(&unit)));
        self.known_units = units.collect();
        let known: Causes = present.keys().copied().collect();
        let joins = self.causes.is_none();
        self.sync_upgrades(figures, micros, joins);
        let before = self.causes.replace(known).unwrap_or_default();
        for (&cause, &(parties, since)) in &present {
            let (on, subject) = cause.fact(figures);
            let Some(subject) = subject else {
                continue;
            };
            let times = [since, micros];
            let covers = matches!(cause, Cause::Ground { .. });
            if before.contains(&cause) {
                if covers {
                    let prev_n = prev_ground_counts.get(&cause).copied().unwrap_or(0);
                    let cur_n = self.ground_counts.get(&cause).copied().unwrap_or(0);
                    if cur_n > prev_n {
                        let bursts: Vec<_> = self
                            .book
                            .of(Trigger::Ground, subject)
                            .iter()
                            .filter(|entry| entry.cue.until == Until::Itself)
                            .cloned()
                            .collect();
                        for seq in prev_n..cur_n {
                            for entry in &bursts {
                                if entry.is_at(parties.level) && parties.suit(entry.cue.bearers) {
                                    self.spawn_cue_instance(
                                        Arc::clone(entry),
                                        parties,
                                        None,
                                        [micros; 2],
                                        seq as u32,
                                    );
                                }
                            }
                        }
                    }
                }
                let on_ground = covers.then_some((Trigger::Ground, subject));
                let late = [Some((on, subject)), on_ground].into_iter().flatten();
                let late = late.filter_map(|fact| arrived.get(&fact)).flatten();
                let late = late.filter(|entry| !covers || entry.cue.until == Until::Zone);
                for entry in late {
                    self.start_cue_that_suits(Arc::clone(entry), parties, Some(cause), times);
                }
            } else if covers {
                self.cover_ground(cause, subject, parties, times);
            } else {
                self.start_cues(on, subject, parties, Some(cause), times);
            }
        }
        for &cause in before.iter().filter(|cause| !present.contains_key(cause)) {
            self.end_cause(cause, figures, micros);
            self.leave_behind(cause, figures, micros);
        }
    }

    /// Records a permanent Scepter/Shard purchase so the frame-level upgrade sync does not
    /// re-trigger its acquisition cue on the same tick.
    fn note_bought_upgrade(&mut self, slot: dotaoss_proto::SlotId, item: dotaoss_proto::ItemId) {
        let upgrade = dotaoss_core::item_def(item)
            .and_then(|def| def.permanent)
            .map(|perm| perm.upgrade);
        let is_scepter = item == dotaoss_core::SCEPTER_ITEM
            || upgrade == Some(dotaoss_core::HeroUpgrade::Scepter);
        let is_shard =
            item == dotaoss_core::SHARD_ITEM || upgrade == Some(dotaoss_core::HeroUpgrade::Shard);
        if is_scepter || is_shard {
            let entry = self.known_upgrades.entry(slot).or_default();
            entry.0 |= is_scepter;
            entry.1 |= is_shard;
        }
    }

    /// Fires `Trigger::Bought` cues when a hero acquires Aghanim's Scepter or Shard through any
    /// state transition (component assembly, consumed blessing, Roshan drop, or demo toggle).
    fn sync_upgrades(&mut self, figures: Figures<'_>, micros: i64, joins: bool) {
        let mut acquired = Vec::new();
        for player in figures.around.frame.players() {
            let has_scepter = player.scepter_active == Some(true)
                || player.upgrades.is_some_and(|u| u.scepter_blessing);
            let has_shard = player.upgrades.is_some_and(|u| u.shard);
            let prev = self
                .known_upgrades
                .insert(player.slot, (has_scepter, has_shard));
            if joins {
                continue;
            }
            let (prev_scepter, prev_shard) = prev.unwrap_or((false, false));
            let Some(unit_id) = player.unit else {
                continue;
            };
            if !prev_scepter && has_scepter {
                acquired.push((unit_id, dotaoss_core::SCEPTER_ITEM));
            }
            if !prev_shard && has_shard {
                acquired.push((unit_id, dotaoss_core::SHARD_ITEM));
            }
        }
        for (unit_id, item) in acquired {
            let unit = figures.unit(Some(unit_id));
            let parties = Parties {
                caster: Some(unit_id),
                bearer: Some(unit_id),
                is_copy: unit.is_some_and(is_copy),
                orbs: orbs_of(unit),
                has_shard: has_shard_in_frame(figures, Some(unit_id)),
                ..Parties::default()
            };
            self.start_cues(
                Trigger::Bought,
                Subject::Item(item),
                parties,
                None,
                [micros; 2],
            );
        }
    }

    /// Everything on the frame that some system goes on with.
    fn lasting(&self, figures: Figures<'_>, look: MapView<'_>, arrived: &Entries) -> Lasting {
        let frame = figures.around.frame;
        let tick = 1_000_000 / i64::from(frame.rate().per_second());
        let seen = Seen {
            figures,
            aims: &self.aims,
            book: &self.book,
            tick,
            // The frame may be well past the snapshot that all of it is read from.
            now: frame.snapshot_time().micros(),
            joins: self.causes.is_none(),
            arrived,
        };
        let has = |on, subject| !self.book.of(on, subject).is_empty();
        let mut lasting = Lasting::new();
        for unit in frame.units() {
            let unit = unit.observation();
            let template = unit.template.map(Subject::Unit);
            if template.is_some_and(|template| has(Trigger::Unit, template))
                && self.stands_near(unit, look)
            {
                let is_new = !seen.joins && !self.known_units.contains_key(&unit.id);
                lasting.extend([seen.standing(unit, is_new)]);
            }
            if unit.hp <= 0 {
                continue;
            }
            let worn = unit.effects.iter().filter(|worn| {
                let subject = Subject::Effect(worn.id);
                has(Trigger::Effect, subject) || has(Trigger::EffectEnd, subject)
            });
            lasting.extend(worn.map(|worn| seen.worn(unit, worn)));
            lasting.extend(seen.casting(unit));
            lasting.extend(seen.channelling(unit));
            lasting.extend(seen.ready(unit));
        }
        // Skip non-positional sentinel zones that carry no ground coordinate.
        let ground = frame
            .ground_zones()
            .iter()
            .filter(|zone| zone.center != Vec2::ZERO);
        lasting.extend(ground.map(|zone| seen.ground(zone)));
        lasting
    }

    /// There are many buildings on a map, and only what is near the view is worth keeping up.
    fn stands_near(&self, unit: &UnitView, look: MapView<'_>) -> bool {
        let runs = self.causes.as_ref();
        let runs = runs.is_some_and(|causes| causes.contains(&Cause::Standing(unit.id)));
        let [x, y] = [unit.pos.x, unit.pos.y].map(|axis| axis.to_f32());
        look.is_near(FxVec3::new(x, y, 0.0), runs)
    }

    /// Ground that an ability covers belongs to the act that was aimed there. Where the viewer saw
    /// no such act, the ground alone starts it.
    fn cover_ground(&mut self, cause: Cause, subject: Subject, parties: Parties, times: [i64; 2]) {
        let center = parties.point.unwrap_or_default();
        let mut is_taken = false;
        let runs = self.active.iter_mut().filter(|item| !item.is_let_go());
        for tie in runs.filter_map(LiveEffect::tie) {
            let is_free = tie.cause.is_none() && tie.entry.cue.until == Until::Zone;
            let is_same = tie.entry.of.and_then(Subject::of) == Some(subject)
                && tie
                    .parties
                    .point
                    .is_some_and(|point| (point - center).truncate().length() <= SAME_GROUND);
            if is_free && is_same {
                tie.cause = Some(cause);
                tie.end = None;
                tie.parties.radius = parties.radius;
                is_taken = true;
            }
        }
        let own = self.book.of(Trigger::Ground, subject);
        let aimed = self.book.of(Trigger::Cast, subject).iter();
        let aimed = aimed.filter(|entry| !is_taken && entry.cue.until == Until::Zone);
        let entries: Vec<_> = own.iter().chain(aimed).cloned().collect();
        for entry in entries {
            self.start_cue_that_suits(entry, parties, Some(cause), times);
        }
        let started = self.active.iter_mut().filter_map(LiveEffect::tie);
        for tie in started.filter(|tie| tie.cause == Some(cause)) {
            tie.end = None;
        }
    }

    fn end_cause(&mut self, cause: Cause, figures: Figures<'_>, micros: i64) {
        self.repeats.retain(|rep| rep.cause != Some(cause));
        let there = |unit| figures.around.frame.unit(unit).is_some();
        // What a unit always has ends when the unit is gone or out of view.
        let is_seen = !matches!(cause, Cause::Standing(_)) && cause.unit().is_none_or(there);
        for effect in &mut self.active {
            if effect.tie().is_some_and(|tie| tie.cause == Some(cause)) {
                let parting = if is_seen { effect.parting() } else { CUT };
                effect.let_go(parting, micros);
            }
        }
    }

    /// Starts what a modifier, channel, or ground zone leaves behind.
    fn leave_behind(&mut self, cause: Cause, figures: Figures<'_>, micros: i64) {
        if let Cause::Ground {
            ability,
            center,
            radius,
            ..
        } = cause
        {
            let height = figures.around.terrain.height_at(center);
            let parties = Parties {
                point: Some(world_pos(WorldPoint::at(center, height))),
                radius: (radius > 0).then_some(radius as f32),
                on_dire_ground: is_dire_ground(figures, center),
                ..Parties::default()
            };
            self.start_cues(
                Trigger::GroundEnd,
                Subject::Ability(ability),
                parties,
                None,
                [micros; 2],
            );
            return;
        }
        let Some(unit) = figures.unit(cause.unit()) else {
            return;
        };
        let (on, subject, parties) = match cause {
            Cause::Worn {
                bearer,
                effect,
                caster,
            } => {
                let parties = Parties {
                    caster,
                    target: caster.filter(|caster| *caster != bearer),
                    bearer: Some(bearer),
                    foes: are_foes(unit, figures.unit(caster)),
                    on_dire_ground: is_dire_ground(figures, unit.pos),
                    ..Parties::default()
                };
                (Trigger::EffectEnd, Subject::Effect(effect), parties)
            }
            Cause::Channelling { ability, .. } if unit.hp > 0 => {
                let parties = acting(figures, unit, ability, &self.aims);
                (Trigger::ChannelEnd, Subject::Ability(ability), parties)
            }
            _ => return,
        };
        self.start_cues(on, subject, parties, None, [micros; 2]);
    }
}

/// A frame and what is known of the ones before.
struct Seen<'a> {
    figures: Figures<'a>,
    aims: &'a Aims,
    book: &'a Book,
    /// How long a tick lasts, and when that of the frame was, in microseconds.
    tick: i64,
    now: i64,
    /// There is no frame before.
    joins: bool,
    /// What nobody could start before.
    arrived: &'a Entries,
}

impl Seen<'_> {
    fn since(&self, ticks: u32) -> i64 {
        self.now - i64::from(ticks) * self.tick
    }

    /// When something began that does not tell.
    fn some_time_ago(&self, on: Trigger, subject: Subject) -> i64 {
        if self.joins || self.arrived.contains_key(&(on, subject)) {
            self.now - MOST_MISSED_MICROS
        } else {
            self.now
        }
    }

    fn standing(&self, unit: &UnitView, is_new: bool) -> (Cause, (Parties, i64)) {
        let parties = Parties {
            caster: Some(unit.id),
            bearer: Some(unit.id),
            on_dire_ground: is_dire_ground(self.figures, unit.pos),
            ..Parties::default()
        };
        let gone = if is_new { 0 } else { MOST_MISSED_MICROS };
        (Cause::Standing(unit.id), (parties, self.now - gone))
    }

    fn worn(&self, unit: &UnitView, worn: &EffectView) -> (Cause, (Parties, i64)) {
        let cause = Cause::Worn {
            bearer: unit.id,
            effect: worn.id,
            caster: worn.caster,
        };
        let of = worn.inflictor;
        let aim = |by: Option<EntityId>| self.aims.get(&(by?, of?)).copied();
        let binds = |entry: &Arc<Entry>| entry.names(Who::Partner) || entry.names(Who::Target);
        let subject = Subject::Effect(worn.id);
        let is_bound = self.book.of(Trigger::Effect, subject).iter().any(binds);
        let partner = is_bound.then(|| self.partner(unit, worn)).flatten();
        // Who joins late has not seen at whom it was aimed.
        let aimed = || aim(Some(unit.id)).and_then(|aim| aim.target).or(partner);
        let seconds = |ticks: Ticks| (i64::from(ticks.count()) * self.tick) as f32 / 1_000_000.0;
        let caster = self.figures.unit(worn.caster);
        let parties = Parties {
            caster: worn.caster,
            target: worn.caster.filter(|id| *id != unit.id).or_else(aimed),
            bearer: Some(unit.id),
            partner,
            is_copy: caster.is_some_and(is_copy),
            foes: are_foes(unit, caster),
            is_aimed_at: aim(worn.caster).and_then(|aim| aim.target) == Some(unit.id),
            on_dire_ground: is_dire_ground(self.figures, unit.pos),
            point: aim(worn.caster).and_then(|aim| aim.point),
            way: aim(worn.caster).and_then(|aim| aim.way),
            level: level_of(caster, of),
            of,
            marks_illusion: dotaoss_core::disclosure::shown_illusion(std::slice::from_ref(worn)),
            duration: worn.ticks_total.map(seconds),
            orbs: orbs_of(caster),
            has_shard: has_shard_in_frame(self.figures, worn.caster),
            ..Parties::default()
        };
        let gone = worn.ticks_total.zip(worn.ticks_left);
        let since = gone.map(|(all, left)| self.since(all.count().saturating_sub(left.count())));
        let since =
            since.unwrap_or_else(|| self.some_time_ago(Trigger::Effect, Subject::Effect(worn.id)));
        (cause, (parties, since))
    }

    /// Whom the caster of what a unit wears has bound to it by the same ability.
    fn partner(&self, unit: &UnitView, worn: &EffectView) -> Option<EntityId> {
        let (caster, of) = (worn.caster?, worn.inflictor?);
        let is_bound = |other: &UnitView| {
            let mut effects = other.effects.iter();
            let is_same =
                |own: &EffectView| own.caster == Some(caster) && own.inflictor == Some(of);
            ![unit.id, caster].contains(&other.id) && other.hp > 0 && effects.any(is_same)
        };
        let mut others = self.figures.around.frame.units();
        let other = others.find(|other| is_bound(other.observation()))?;
        Some(other.observation().id)
    }

    fn casting(&self, unit: &UnitView) -> Option<(Cause, (Parties, i64))> {
        let cast = unit.cast?;
        let ability = cast.ability?;
        let parties = acting(self.figures, unit, ability, self.aims);
        let takes = book::value(
            Inflictor::Ability(ability),
            "AbilityCastPoint",
            parties.level,
            parties.orbs,
        );
        let left = i64::from(cast.goes_off_in.count()) * self.tick;
        let gone = takes.map_or(0, |takes| (in_micros(takes) - left).max(0));
        let caster = unit.id;
        let cause = Cause::Casting { caster, ability };
        Some((cause, (parties, self.now - gone)))
    }

    fn channelling(&self, unit: &UnitView) -> Option<(Cause, (Parties, i64))> {
        let channel = unit.channel?;
        let (caster, ability) = (unit.id, channel.ability);
        let parties = acting(self.figures, unit, ability, self.aims);
        let cause = Cause::Channelling { caster, ability };
        Some((cause, (parties, self.since(channel.elapsed.count()))))
    }

    fn ready(&self, unit: &UnitView) -> impl Iterator<Item = (Cause, (Parties, i64))> {
        let caster = unit.id;
        let held = unit
            .abilities
            .iter()
            .map(|held| (held, Subject::Ability(held.id)));
        let shown = held.filter(|(held, subject)| {
            arms::is_ready(held) && !self.book.of(Trigger::Ready, *subject).is_empty()
        });
        shown.map(move |(held, subject)| {
            let ability = held.id;
            let parties = acting(self.figures, unit, ability, self.aims);
            let since = self.some_time_ago(Trigger::Ready, subject);
            (Cause::Ready { caster, ability }, (parties, since))
        })
    }

    fn ground(&self, zone: &GroundZoneView) -> (Cause, (Parties, i64)) {
        let height = self.figures.around.terrain.height_at(zone.center);
        let cause = Cause::Ground {
            ability: zone.ability,
            team: zone.team,
            center: zone.center,
            radius: zone.radius,
        };
        let parties = Parties {
            point: Some(world_pos(WorldPoint::at(zone.center, height))),
            // Ground that only shows where something waits has none.
            radius: (zone.radius > 0).then_some(zone.radius as f32),
            ..Parties::default()
        };
        let since = self.some_time_ago(Trigger::Cast, Subject::Ability(zone.ability));
        (cause, (parties, since))
    }
}

/// A unit that casts or channels an ability, or has just done so.
fn acting(figures: Figures<'_>, unit: &UnitView, ability: AbilityId, aims: &Aims) -> Parties {
    let of = Inflictor::Ability(ability);
    let aim = aims.get(&(unit.id, of)).copied().unwrap_or_default();
    Parties {
        caster: Some(unit.id),
        target: aim.target,
        bearer: Some(unit.id),
        is_copy: is_copy(unit),
        on_dire_ground: is_dire_ground(figures, unit.pos),
        point: aim.point,
        way: aim.way,
        level: level_of(Some(unit), Some(of)),
        orbs: orbs_of(Some(unit)),
        has_shard: has_shard_in_frame(figures, Some(unit.id)),
        ..Parties::default()
    }
}

impl LiveEffect {
    fn tie(&mut self) -> Option<&mut Tie> {
        match &mut self.binding {
            EffectBinding::Act(tie) => Some(tie),
            _ => None,
        }
    }

    /// Whether it goes on with something that lasts.
    pub(super) fn is_lasting(&self) -> bool {
        matches!(&self.binding, EffectBinding::Act(tie) if tie.cause.is_some())
    }

    /// Whose modifier it goes on with, and how far it comes before others in who paints them. An
    /// illusion stays the colour of one whatever else befalls it, that of its own ability if it has
    /// one. Of the rest the last one shows.
    #[must_use]
    pub fn worn_by(&self) -> Option<(EntityId, (bool, bool, i64))> {
        let EffectBinding::Act(tie) = &self.binding else {
            return None;
        };
        let Some(Cause::Worn { bearer, .. }) = tie.cause else {
            return None;
        };
        let is_illusion = tie.parties.marks_illusion;
        let is_own = tie.entry.of.is_some() && tie.entry.of == tie.parties.of;
        Some((bearer, (is_illusion, is_own, self.start.at.micros())))
    }

    /// Whether it goes on with something of the match or the map, which need not tell since when.
    #[must_use]
    pub fn lasts(&self) -> bool {
        self.is_lasting() || self.is_ambient() || self.is_worn()
    }

    /// Whether it was over long before a time.
    pub(super) fn was_over(&self, micros: i64) -> bool {
        let EffectBinding::Act(tie) = &self.binding else {
            return false;
        };
        tie.end.is_some_and(|end| micros - end >= LONGEST_MICROS)
    }

    /// How it ends in plain sight.
    fn parting(&self) -> [FxAction; 2] {
        match &self.binding {
            EffectBinding::Act(tie) if tie.entry.cue.is_cut => CUT,
            _ => FADE,
        }
    }

    /// Has it stop, once.
    fn let_go(&mut self, actions: [FxAction; 2], micros: i64) {
        let micros = self.run.ended_by(micros);
        let mut end = micros;
        if let Some(tie) = self.tie() {
            end = tie.end.map_or(micros, |end| end.min(micros));
            tie.end = Some(end);
        }
        self.run.let_go(actions, end);
    }

    /// Moves an effect of an act on to a frame at which it has started. False for one that has no
    /// place there.
    pub(super) fn follow_act(&mut self, figures: Option<Figures<'_>>, micros: i64) -> bool {
        let is_new = micros - self.start.at.micros() < LAUNCH_MICROS;
        let Self {
            binding, points, ..
        } = self;
        let EffectBinding::Act(tie) = binding else {
            return true;
        };
        let mut is_over = tie.end.is_some_and(|end| micros >= end);
        if let Some(figures) = figures {
            if tie.entry.cue.until == Until::Flight {
                is_over |= !tie.follow_missile(figures) && !is_new;
            }
            if !tie.place(points, figures, micros) {
                return false;
            }
        }
        if is_over {
            self.let_go(self.parting(), micros);
        }
        true
    }
}

impl Tie {
    /// Its points that are places, as others are numbers.
    pub(super) fn places(&self) -> impl Iterator<Item = CpIndex> {
        let cue = &self.entry.cue;
        let own = cue.points.iter().chain(&cue.caught);
        let places = own.filter(|point| {
            matches!(
                point.source,
                Source::Place(_) | Source::Ahead(_) | Source::Orbit(_)
            )
        });
        let places = places.filter_map(|point| CpIndex::new(point.index.into()));
        core::iter::once(CpIndex::ORIGIN).chain(places)
    }

    pub(super) fn flies(&self) -> bool {
        self.entry.cue.until == Until::Flight
    }

    /// Whether the missile its caster let go is still there. One that has caught a unit has it
    /// for target.
    fn follow_missile(&mut self, figures: Figures<'_>) -> bool {
        let (caster, of) = (self.parties.caster, self.entry.of);
        let mut tethers = figures.around.frame.tethers().iter();
        let tether = tethers.find(|tether| Some(tether.inflictor) == of && tether.source == caster);
        let head = tether.and_then(|tether| tether.head);
        if let Some(head) = head.filter(|head| head.returning && self.returns.is_none()) {
            self.parties.target = head.caught.or(caster);
            let has_caught = head.caught.is_some();
            self.returns = Some(if has_caught {
                Return::Caught
            } else {
                Return::Empty
            });
            self.turns = true;
        }
        let mut missiles = figures.around.frame.projectiles().iter();
        let flies = missiles.any(|missile| missile.inflictor == of && missile.source == caster);
        flies || tether.is_some()
    }

    /// Puts every point in its place the first time, and those that follow a unit ever after.
    /// False if there is nowhere to begin.
    fn place(&mut self, points: &mut ControlPoints, figures: Figures<'_>, micros: i64) -> bool {
        let is_first = !std::mem::replace(&mut self.placed, true);
        let is_turning = std::mem::take(&mut self.turns);
        if is_first && lacks_withheld_point(&self.entry.cue, self.entry.of, &self.parties) {
            return false;
        }
        let caster = figures.unit(self.parties.caster);
        self.parties.is_unhurt = caster.is_some_and(|unit| unit.hp >= unit.max_hp);
        if let (Some(Cause::Worn { effect, .. }), Some(bearer)) =
            (self.cause, figures.unit(self.parties.bearer))
        {
            self.parties.stacks = stacks_of(bearer, effect);
        }
        self.parties.size = figures.size(self.parties.bearer);
        let cue = &self.entry.cue;
        let usual = self.default_place();
        if is_first
            && !self.put(CpIndex::ORIGIN, &usual, points, figures, micros)
            && !self.put_where_it_stood(CpIndex::ORIGIN, &usual, points)
        {
            return false;
        }
        let returned: &[CuePoint] = if self.returns.is_some() {
            &cue.caught
        } else {
            &[]
        };
        let is_replaced = |index| returned.iter().any(|point| point.index == index);
        let own = cue.points.iter().filter(|point| !is_replaced(point.index));
        let own = own.map(|point| (point, is_first));
        let returned = returned.iter().map(|point| (point, is_first || is_turning));
        for (point, is_new) in own.chain(returned) {
            let Some(index) = CpIndex::new(point.index.into()) else {
                continue;
            };
            let source = self.source(point);
            let is_due = is_new || follows(source);
            if is_due
                && !self.put(index, source, points, figures, micros)
                && is_first
                && !self.put_where_it_stood(index, source, points)
                && !needs_point(source)
            {
                // Whom it names is out of sight: together with the rest, not across the map.
                self.put(index, &usual, points, figures, micros);
            }
        }
        if is_first {
            // The game sets no more points than these.
            points.complete();
        }
        true
    }

    /// What a point is given. A missile that comes back with nothing goes to where it was let go.
    fn source<'a>(&'a self, point: &'a CuePoint) -> &'a Source {
        let names_target =
            matches!(&point.source, Source::Place(place) if place.who == Who::Target);
        let mut own = self.entry.cue.points.iter();
        let hand = own.find(|own| own.index == 0);
        match hand {
            Some(hand) if names_target && self.returns == Some(Return::Empty) => &hand.source,
            _ => &point.source,
        }
    }

    /// Where a system is that the game was not seen to place: with whom the fact is about.
    fn default_place(&self) -> Source {
        let who = match self.entry.cue.on {
            Trigger::Hit | Trigger::Blow => Who::Target,
            Trigger::Effect
            | Trigger::EffectEnd
            | Trigger::Unit
            | Trigger::Channel
            | Trigger::Bought => Who::Bearer,
            Trigger::Ground | Trigger::GroundEnd => Who::Point,
            _ if self.parties.point.is_some() => Who::Point,
            Trigger::Cast if is_point_only_act(self.entry.of) => Who::Point,
            _ => Who::Caster,
        };
        Source::Place(Place {
            who,
            spot: Spot::Origin,
            follows: true,
            lift: 0.0,
        })
    }

    fn put(
        &self,
        index: CpIndex,
        source: &Source,
        points: &mut ControlPoints,
        figures: Figures<'_>,
        micros: i64,
    ) -> bool {
        match source {
            Source::Place(place) => return self.put_at(index, place, points, figures),
            Source::Ahead(ahead) => {
                let (origin, basis) = if ahead.from_point {
                    let Some(point) = self.parties.point else {
                        return false;
                    };
                    let dir = self.way(figures).unwrap_or(FxVec3::X);
                    let yaw = libm::atan2f(dir.y, dir.x);
                    (point, super::turn_about(FxVec3::Z, yaw))
                } else {
                    let Some((caster_pos, rotation)) = self.caster_pose(figures) else {
                        return false;
                    };
                    let basis = self
                        .parties
                        .way
                        .and_then(FxVec3::try_normalize)
                        .map_or(rotation, |dir| {
                            super::turn_about(FxVec3::Z, libm::atan2f(dir.y, dir.x))
                        });
                    (caster_pos, basis)
                };
                let distance = self.amount(&ahead.distance).unwrap_or(0.0);
                let aside = self.amount(&ahead.aside).unwrap_or(0.0);
                let place = origin + basis * FxVec3::new(distance, aside, 0.0);
                let height = figures.ground_under(place) + ahead.lift;
                points.set_transform(index, place.truncate().extend(height), basis);
            }
            Source::Orbit(Orbit {
                radius,
                speed,
                lift,
                ..
            }) => {
                let center = if let Some(point) = self.parties.point {
                    point
                } else if let Some(unit) = self
                    .parties
                    .bearer
                    .and_then(|id| figures.around.frame.unit(id))
                {
                    root_of(&unit, figures.around.terrain).position
                } else {
                    return false;
                };
                let radius = self.amount(radius).unwrap_or(0.0);
                let speed = self.amount(speed).unwrap_or(0.0);
                let elapsed = ((micros - self.parties.started_at).max(0) as f32) / 1_000_000.0;
                let phase = self.parties.orbit_phase.unwrap_or(0.0) - speed * elapsed;
                let (sin, cos) = (libm::sinf(phase), libm::cosf(phase));
                let pos = center + FxVec3::new(radius * cos, radius * sin, 0.0);
                let height = figures.ground_under(pos) + *lift;
                let tangent_yaw = phase - core::f32::consts::FRAC_PI_2;
                let rotation = super::turn_about(FxVec3::Z, tangent_yaw);
                points.set_transform(index, pos.truncate().extend(height), rotation);
            }
            Source::Facing => {
                let Some((_, rotation)) = self.caster_pose(figures) else {
                    return false;
                };
                points.set_transform(index, rotation * FxVec3::X, Quat::IDENTITY);
            }
            Source::Velocity(speed) => {
                let Some(way) = self.way(figures) else {
                    return false;
                };
                let speed = self.amount(speed).unwrap_or(0.0);
                points.set_transform(index, way * speed, Quat::IDENTITY);
            }
            Source::Numbers(numbers) => {
                let pos = numbers_of(numbers, self.entry.of, &self.parties);
                points.set_transform(index, pos, Quat::IDENTITY);
            }
        }
        true
    }

    /// A unit out of sight leaves its point where it is, which is told by false.
    fn put_at(
        &self,
        index: CpIndex,
        place: &Place,
        points: &mut ControlPoints,
        figures: Figures<'_>,
    ) -> bool {
        let lift = FxVec3::Z * place.lift;
        let id = match place.who {
            Who::Point => None,
            Who::Partner => self.parties.partner,
            Who::Previous => self.parties.previous.or(self.parties.caster),
            // The game leaves a point alone that it has nobody for.
            Who::Struck => match self.nth_struck(index) {
                None => return true,
                struck => struck,
            },
            Who::Caster => self.parties.caster,
            Who::Target => self.parties.target,
            Who::Bearer => self.parties.bearer,
            Who::Summon => self.summon_of(figures),
        };
        let unit = id.and_then(|id| figures.around.frame.unit(id));
        let left = self
            .parties
            .left
            .filter(|_| place.who == Who::Caster && !place.follows);
        if let (Some(left), Some(unit)) = (left, &unit) {
            let rotation = root_of(unit, figures.around.terrain).rotation;
            points.set_transform(index, left + lift, rotation);
        } else if let Some(unit) = &unit {
            let AttachmentPose { position, rotation } = spot_on(unit, &place.spot, figures);
            points.set_transform(index, position + lift, rotation);
            points.set_object_scale(index, figures.around.poses.scale(unit));
            if self.entry.tree.definition.covers_model(index) {
                figures.cover(index, unit, points);
            }
        } else if let Some(point) = self.parties.point.filter(|_| id.is_none()) {
            let rotation = self.caster_pose(figures).map(|(_, rotation)| rotation);
            points.set_transform(index, point + lift, rotation.unwrap_or(Quat::IDENTITY));
        } else {
            return false;
        }
        true
    }

    /// Puts a point where a unit was that the fact was the death of, or the one before the fact.
    fn put_where_it_stood(
        &self,
        index: CpIndex,
        source: &Source,
        points: &mut ControlPoints,
    ) -> bool {
        let Source::Place(place) = source else {
            return false;
        };
        let stood = match place.who {
            Who::Target => self.parties.target_stood,
            Who::Previous => self.parties.previous_stood,
            _ => None,
        };
        let Some(Stance { ground, hit }) = stood else {
            return false;
        };
        let stood = match place.spot {
            Spot::Origin => ground,
            Spot::Attachment(_) | Spot::Overhead => hit,
        };
        let lift = FxVec3::Z * place.lift;
        points.set_transform(index, stood + lift, Quat::IDENTITY);
        true
    }

    /// Finds the live non-hero summoned unit created by this ability for the caster (preferring
    /// the summon closest to the target/point when multiple exist).
    fn summon_of(&self, figures: Figures<'_>) -> Option<EntityId> {
        let of = self.entry.of?;
        let caster_unit = figures.unit(self.parties.caster);
        if let Some(unit) = caster_unit
            && unit.hero.is_none()
            && unit.summoned_by == Some(of)
        {
            return self.parties.caster;
        }
        let caster_team = caster_unit.map(|u| u.team);
        let caster_owner = caster_unit.and_then(|u| u.owner);
        let target_team = figures.unit(self.parties.target).map(|u| u.team);
        let anchor = figures
            .unit(self.parties.target)
            .map(|u| FxVec3::new(u.pos.x.to_f32(), u.pos.y.to_f32(), 0.0))
            .or(self.parties.point);
        let mut best: Option<(bool, f32, EntityId)> = None;
        for sample in figures.around.frame.units() {
            let u = sample.observation();
            if u.hp <= 0 || u.hero.is_some() || u.summoned_by != Some(of) {
                continue;
            }
            if let Some(team) = caster_team {
                if u.team != team {
                    continue;
                }
            } else if let Some(foe_team) = target_team
                && u.team == foe_team
            {
                continue;
            }
            if let Some(owner) = caster_owner
                && u.owner.is_some_and(|uo| uo != owner)
            {
                continue;
            }
            let is_ward = u.kind == UnitKind::Ward;
            let dist_sq = anchor.map_or(0.0, |a| {
                let dx = u.pos.x.to_f32() - a.x;
                let dy = u.pos.y.to_f32() - a.y;
                dx * dx + dy * dy
            });
            let replace = match best {
                None => true,
                Some((best_ward, best_d, _)) => {
                    (is_ward && !best_ward) || (is_ward == best_ward && dist_sq < best_d)
                }
            };
            if replace {
                best = Some((is_ward, dist_sq, u.id));
            }
        }
        best.map(|(_, _, id)| id)
    }

    /// Whom a blow struck that has as many before it as the point has that are for them.
    fn nth_struck(&self, index: CpIndex) -> Option<EntityId> {
        let is_for_them = |point: &&CuePoint| matches!(&point.source, Source::Place(place) if place.who == Who::Struck);
        let theirs = self.entry.cue.points.iter().filter(is_for_them);
        let before = theirs.filter(|point| usize::from(point.index) < index.get());
        *self.parties.struck.units.get(before.count())?
    }

    /// Which way over the ground the caster lets something go: where it aims, or else ahead.
    fn way(&self, figures: Figures<'_>) -> Option<FxVec3> {
        let aimed = self.parties.way.and_then(FxVec3::try_normalize);
        let ahead = || Some(self.caster_pose(figures)?.1 * FxVec3::X);
        aimed.or_else(ahead)
    }

    fn caster_pose(&self, figures: Figures<'_>) -> Option<(FxVec3, Quat)> {
        let unit = figures.around.frame.unit(self.parties.caster?)?;
        let observed = unit.observation();
        let at = WorldPoint::at(observed.pos, unit.ground(figures.around.terrain));
        Some((world_pos(at), facing_quat(observed.facing)))
    }

    fn amount(&self, amount: &Amount) -> Option<f32> {
        amount_of(amount, self.entry.of, &self.parties)
    }
}

impl Cause {
    /// The unit it is on.
    fn unit(self) -> Option<EntityId> {
        match self {
            Self::Worn { bearer: unit, .. }
            | Self::Standing(unit)
            | Self::Casting { caster: unit, .. }
            | Self::Channelling { caster: unit, .. }
            | Self::Ready { caster: unit, .. } => Some(unit),
            Self::Ground { .. } => None,
        }
    }

    /// The fact that it is there, and what that is about.
    fn fact(self, figures: Figures<'_>) -> (Trigger, Option<Subject>) {
        match self {
            Self::Worn { effect, .. } => (Trigger::Effect, Some(Subject::Effect(effect))),
            Self::Standing(unit) => {
                let template = figures.unit(Some(unit)).and_then(|unit| unit.template);
                (Trigger::Unit, template.map(Subject::Unit))
            }
            Self::Ground { ability, .. } => (Trigger::Cast, Some(Subject::Ability(ability))),
            Self::Casting { ability, .. } => (Trigger::Windup, Some(Subject::Ability(ability))),
            Self::Channelling { ability, .. } => {
                (Trigger::Channel, Some(Subject::Ability(ability)))
            }
            Self::Ready { ability, .. } => (Trigger::Ready, Some(Subject::Ability(ability))),
        }
    }
}

/// What an event of the match says of an act that has systems.
fn act_of(
    event: &EventKind,
    view: &WorldView,
    terrain: &TerrainGrid,
) -> Option<(Trigger, Inflictor, Parties)> {
    let ground = |at: Vec2| world_pos(WorldPoint::at(at, terrain.height_at(at)));
    let place = |unit| Some(view.unit(unit)?.pos);
    let way = |caster, target: Option<EntityId>, point: Option<Vec2>| {
        let way = target.and_then(place).or(point)? - place(caster)?;
        Some(FxVec3::new(way.x.to_f32(), way.y.to_f32(), 0.0))
    };
    match event {
        EventKind::AbilityCast {
            caster,
            ability,
            point,
            target,
            level,
            ..
        } => {
            let inflictor = Inflictor::Ability(*ability);
            let target = target.as_deref().copied();
            let caster_unit = view.unit(*caster);
            let parties = Parties {
                caster: Some(*caster),
                target,
                bearer: Some(*caster),
                point: point.map(ground),
                way: way(*caster, target, *point),
                is_copy: caster_unit.is_some_and(is_copy),
                level: level.or_else(|| level_of(caster_unit, Some(inflictor))),
                orbs: orbs_of(caster_unit),
                has_shard: has_shard_in_view(view, Some(*caster)),
                ..Parties::default()
            };
            Some((Trigger::Cast, inflictor, parties))
        }
        EventKind::ItemUsed {
            caster,
            item,
            at,
            target,
        } => {
            let caster_unit = caster.and_then(|id| view.unit(id));
            let target_unit = target.and_then(|id| view.unit(id));
            let foes = target_unit.is_some_and(|t| are_foes(t, caster_unit));
            let parties = Parties {
                caster: *caster,
                target: *target,
                bearer: *caster,
                foes,
                point: at.map(ground),
                way: caster.and_then(|caster| way(caster, *target, *at)),
                orbs: orbs_of(caster_unit),
                has_shard: has_shard_in_view(view, *caster),
                ..Parties::default()
            };
            Some((Trigger::Cast, Inflictor::Item(*item), parties))
        }
        EventKind::ItemBought { slot, item } => {
            let buyer = view
                .players
                .iter()
                .find(|p| p.slot == *slot)
                .and_then(|p| p.unit);
            let unit = buyer.and_then(|id| view.unit(id));
            let parties = Parties {
                caster: buyer,
                bearer: buyer,
                is_copy: unit.is_some_and(is_copy),
                orbs: orbs_of(unit),
                has_shard: has_shard_in_view(view, buyer),
                ..Parties::default()
            };
            Some((Trigger::Bought, Inflictor::Item(*item), parties))
        }
        EventKind::Damaged {
            source,
            target,
            inflictor: Some(inflictor),
            ..
        } => {
            let source_unit = source.and_then(|unit| view.unit(unit));
            let parties = Parties {
                caster: *source,
                target: Some(*target),
                bearer: Some(*target),
                level: level_of(source_unit, Some(*inflictor)),
                orbs: orbs_of(source_unit),
                has_shard: has_shard_in_view(view, *source),
                ..Parties::default()
            };
            Some((Trigger::Hit, *inflictor, parties))
        }
        _ => None,
    }
}

/// Where a unit was before this tick put it somewhere else.
fn left_by(ctx: &TickContext<'_>, unit: EntityId) -> Option<Vec2> {
    ctx.facts().find_map(|fact| match fact.event() {
        EventKind::PositionDiscontinuity { entity, from, .. } if *entity == unit => *from,
        _ => None,
    })
}

/// Whether what a unit has comes from the other side. What does not tell whose it is does.
fn are_foes(bearer: &UnitView, caster: Option<&UnitView>) -> bool {
    caster.is_none_or(|caster| caster.team != bearer.team)
}

/// Whether a unit is one more of a hero that an ability has made, and does what that one can do.
fn is_copy(unit: &UnitView) -> bool {
    unit.hero.is_some() && unit.summoned_by.is_some() && !unit.is_illusion
}

/// Whether a place is nearer to where Dire starts than to where Radiant does.
fn is_dire_ground(figures: Figures<'_>, place: Vec2) -> bool {
    let map = dotaoss_core::map_of(figures.around.frame.map_id());
    let [radiant, dire] = map.fountains.map(|start| place.distance_squared(start));
    dire < radiant
}

/// The level of an ability on the bar of its caster.
pub(crate) fn level_of(caster: Option<&UnitView>, inflictor: Option<Inflictor>) -> Option<u8> {
    let Some(Inflictor::Ability(ability)) = inflictor else {
        return None;
    };
    let mut bar = caster?.abilities.iter();
    bar.find(|held| held.id == ability)?.level
}

/// Levels of orb abilities (`Quas`, `Wex`, `Exort`) carried by `caster`.
fn orbs_of(caster: Option<&UnitView>) -> [Option<u8>; 3] {
    let Some(unit) = caster else {
        return [None; 3];
    };
    dotaoss_core::heroes::invoker::ORBS.map(|orb| {
        unit.abilities
            .iter()
            .find(|held| held.id == orb)
            .and_then(|held| held.level)
    })
}

fn has_shard_in_view(view: &WorldView, caster: Option<EntityId>) -> bool {
    let Some(owner) = caster.and_then(|id| view.unit(id)).and_then(|u| u.owner) else {
        return false;
    };
    view.players
        .iter()
        .find(|p| p.slot == owner)
        .and_then(|p| p.upgrades)
        .is_some_and(|u| u.shard)
}

fn has_shard_in_frame(figures: Figures<'_>, caster: Option<EntityId>) -> bool {
    let Some(owner) = figures.unit(caster).and_then(|u| u.owner) else {
        return false;
    };
    figures
        .around
        .frame
        .players()
        .iter()
        .find(|p| p.slot == owner)
        .and_then(|p| p.upgrades)
        .is_some_and(|u| u.shard)
}

/// By how many levels a Scepter of its caster raises what an ability does.
pub(crate) fn levels_by_scepter(inflictor: Option<Inflictor>) -> u8 {
    let levels = inflictor.and_then(|of| book::value(of, "scepter_bonus_levels", None, [None; 3]));
    levels.map_or(0, |levels| levels as u8)
}

/// Whether what a point is given changes while its system goes on.
fn follows(source: &Source) -> bool {
    match source {
        Source::Place(place) => place.follows,
        Source::Orbit(_) => true,
        Source::Numbers(Numbers { x, y, z }) => [x, y, z]
            .into_iter()
            .any(|amount| matches!(amount, Amount::Unhurt | Amount::Stacks)),
        Source::Ahead(_) | Source::Facing | Source::Velocity(_) => false,
    }
}

/// Whether `source` requires a disclosed ground `point`.
fn needs_point(source: &Source) -> bool {
    match source {
        Source::Place(place) => place.who == Who::Point,
        Source::Ahead(ahead) => ahead.from_point,
        Source::Orbit(_) => true,
        _ => false,
    }
}

fn numbers_of(numbers: &Numbers, of: Option<Inflictor>, parties: &Parties) -> FxVec3 {
    let Numbers { x, y, z } = numbers;
    let number = |amount| amount_of(amount, of, parties).unwrap_or(0.0);
    FxVec3::new(number(x), number(y), number(z))
}

/// Gives the missile of an ability the numbers its system reads beside its flight.
pub(super) fn set_numbers(entry: &Entry, level: Option<u8>, points: &mut ControlPoints) {
    let parties = Parties {
        level,
        ..Parties::default()
    };
    for point in &entry.cue.points {
        if let (Some(index), Source::Numbers(numbers)) =
            (CpIndex::new(point.index.into()), &point.source)
        {
            let pos = numbers_of(numbers, entry.of, &parties);
            points.set_transform(index, pos, Quat::IDENTITY);
        }
    }
}

fn amount_of(amount: &Amount, of: Option<Inflictor>, parties: &Parties) -> Option<f32> {
    match amount {
        Amount::Number(number) => Some(*number),
        Amount::Struck => Some(f32::from(parties.struck.count)),
        Amount::Unhurt => Some(f32::from(u8::from(parties.is_unhurt))),
        Amount::Stacks => Some(parties.stacks as f32),
        Amount::Size => parties.size,
        // An act has no modifier to ask, and is told for how long it will last.
        Amount::Duration => parties.duration.or_else(|| own_duration(of?, parties)),
        Amount::Quotient(Quotient { of: name, by }) => {
            let value = |name| book::value(of?, name, parties.level, parties.orbs);
            Some(value(name)? / value(by).filter(|by| *by != 0.0)?)
        }
        Amount::Value(name) => {
            let of = of?;
            let radius = parties.radius.filter(|_| book::is_area(of, name));
            radius.or_else(|| book::value(of, name, parties.level, parties.orbs))
        }
        Amount::Scaled(Scaled { name, factor }) => {
            let of = of?;
            let base = parties
                .radius
                .filter(|_| book::is_area(of, name))
                .or_else(|| book::value(of, name, parties.level, parties.orbs))?;
            Some(base * factor)
        }
    }
}

/// How many of an effect a unit has. One that is not counted may be there several times, each put on
/// by another unit.
fn stacks_of(bearer: &UnitView, effect: EffectId) -> u32 {
    let own = bearer.effects.iter().filter(|own| own.id == effect);
    own.map(|own| own.stacks.unwrap_or(1)).sum()
}

/// How long what an ability does lasts, in seconds, by its own values.
fn own_duration(of: Inflictor, parties: &Parties) -> Option<f32> {
    let value = |name| book::value(of, name, parties.level, parties.orbs);
    value("duration").or_else(|| value("AbilityDuration"))
}

/// How long an ability covers ground when nothing tells of the ground itself.
fn zone_seconds(of: Option<Inflictor>, parties: &Parties) -> Option<f32> {
    let of = of?;
    let channelled = || book::value(of, "AbilityChannelTime", parties.level, parties.orbs);
    let said = own_duration(of, parties).or_else(channelled);
    said.filter(|seconds| *seconds > 0.0)
}

/// A place on a unit as it is drawn.
fn spot_on(unit: &UnitSample<'_>, spot: &Spot, figures: Figures<'_>) -> AttachmentPose {
    let terrain = figures.around.terrain;
    let root = || root_of(unit, terrain);
    match spot {
        Spot::Origin => root(),
        Spot::Overhead => {
            let root = root();
            let unit = unit.observation();
            let bar = world_overlay::health_bar_z_offset(unit, figures.combat_meta) as f32;
            let over_it = if unit.hero.is_some() {
                OVER_THE_BAR_OF_A_HERO
            } else {
                OVER_THE_BAR
            };
            AttachmentPose {
                position: root.position + FxVec3::Z * (bar + over_it),
                ..root
            }
        }
        Spot::Attachment(name) if name == HIT_ATTACHMENT => figures.hit(unit),
        Spot::Attachment(name) => {
            let posed = figures.around.poses.attachment(unit, terrain, name);
            // A model without it has its middle there, as the game has it.
            posed.unwrap_or_else(|| figures.hit(unit))
        }
    }
}

/// The same act has the same random numbers for everybody who watches it, however often.
fn variation(number: u64, parties: &Parties, micros: i64) -> u64 {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&number.to_le_bytes());
    hasher.update(&micros.to_le_bytes());
    for id in [parties.caster, parties.target, parties.bearer] {
        let id = id.map_or(0, |id| {
            u64::from(id.generation()) << 32 | u64::from(id.index())
        });
        hasher.update(&id.to_le_bytes());
    }
    let hash = hasher.finalize();
    let low = hash.as_bytes()[..8].try_into();
    u64::from_le_bytes(low.expect("eight bytes"))
}

fn in_micros(seconds: f32) -> i64 {
    libm::roundf(seconds * 1_000_000.0) as i64
}

/// Whether `of` is a purely ground-targeted ability or item (never `NO_TARGET` or `UNIT_TARGET`).
fn is_point_only_act(of: Option<Inflictor>) -> bool {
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

/// Whether `cue` requires a ground `Who::Point` that was withheld by visibility/disclosure rules.
/// Returning `true` aborts placement rather than substituting the caster's position.
fn lacks_withheld_point(cue: &Cue, of: Option<Inflictor>, parties: &Parties) -> bool {
    if parties.point.is_some() {
        return false;
    }
    let asks_point = |point: &CuePoint| match &point.source {
        Source::Orbit(_) if cue.on == Trigger::Effect && parties.bearer.is_some() => false,
        other => needs_point(other),
    };
    let origin_asks_point = cue
        .points
        .iter()
        .any(|point| point.index == 0 && asks_point(point));
    if origin_asks_point {
        return true;
    }
    let any_asks_point = cue.points.iter().any(asks_point);
    if any_asks_point && parties.target.is_none() {
        return true;
    }
    let has_origin = cue.points.iter().any(|point| point.index == 0);
    cue.on == Trigger::Cast && !has_origin && parties.target.is_none() && is_point_only_act(of)
}

/// What the last frame showed.
pub(super) type Causes = BTreeSet<Cause>;
/// Whom and where each unit last aimed an ability at.
pub(super) type Aims = BTreeMap<(EntityId, Inflictor), Aim>;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Aim {
    target: Option<EntityId>,
    point: Option<FxVec3>,
    way: Option<FxVec3>,
}

/// What the lasting things of a frame depend on. They only change with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Reading {
    tick: u32,
    part: [i32; 2],
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::AbilityId;
    use gemdota2_assets::Bearers;

    fn cue_with(on: Trigger, subject: &str, points: Vec<CuePoint>) -> Cue {
        Cue {
            on,
            subject: subject.to_owned(),
            level: None,
            bearers: Bearers::All,
            delay: None,
            until: Until::Itself,
            is_cut: false,
            points,
            caught: Vec::new(),
            repeat: None,
            spread: None,
        }
    }

    #[test]
    fn scaled_amount_scales_ability_and_ground_radius_values() {
        let dark_seer = AbilityId::from_key("dark_seer_wall_of_replica").map(Inflictor::Ability);
        let half = Amount::Scaled(Scaled {
            name: "width".to_owned(),
            factor: 0.5,
        });
        let neg_half = Amount::Scaled(Scaled {
            name: "width".to_owned(),
            factor: -0.5,
        });
        let base = Parties::default();
        assert_eq!(amount_of(&half, dark_seer, &base), Some(650.0));
        assert_eq!(amount_of(&neg_half, dark_seer, &base), Some(-650.0));
        let widened = Parties {
            radius: Some(2600.0),
            ..base
        };
        assert_eq!(amount_of(&half, dark_seer, &widened), Some(1300.0));
    }

    #[test]
    fn orbit_and_point_anchored_ahead_abort_when_point_is_withheld() {
        let orbit_cue = cue_with(
            Trigger::Cast,
            "muerta_the_calling",
            vec![CuePoint {
                index: 0,
                source: Source::Orbit(Orbit {
                    radius: Amount::Value("dead_zone_distance".to_owned()),
                    speed: Amount::Value("speed_max".to_owned()),
                    count: Amount::Value("num_revenants".to_owned()),
                    lift: 0.0,
                }),
            }],
        );
        let wall_cue = cue_with(
            Trigger::Cast,
            "dark_seer_wall_of_replica",
            vec![CuePoint {
                index: 0,
                source: Source::Ahead(gemdota2_assets::Ahead {
                    from_point: true,
                    distance: Amount::Number(0.0),
                    aside: Amount::Scaled(Scaled {
                        name: "width".to_owned(),
                        factor: 0.5,
                    }),
                    lift: 0.0,
                }),
            }],
        );
        let withheld = Parties {
            caster: Some(EntityId::new(1, 0)),
            ..Parties::default()
        };
        assert!(lacks_withheld_point(
            &orbit_cue,
            AbilityId::from_key("muerta_the_calling").map(Inflictor::Ability),
            &withheld,
        ));
        assert!(lacks_withheld_point(
            &wall_cue,
            AbilityId::from_key("dark_seer_wall_of_replica").map(Inflictor::Ability),
            &withheld,
        ));

        // Unit-orbiting effect orbits `bearer`, so it does not require `point`.
        let unit_orbit = cue_with(Trigger::Effect, "unit_orbit_effect", orbit_cue.points);
        let worn = Parties {
            bearer: Some(EntityId::new(3, 0)),
            ..Parties::default()
        };
        assert!(!lacks_withheld_point(
            &unit_orbit,
            AbilityId::from_key("luna_lunar_orbit").map(Inflictor::Ability),
            &worn,
        ));
    }

    fn point_cp(index: u8, who: Who) -> CuePoint {
        CuePoint {
            index,
            source: Source::Place(Place {
                who,
                spot: Spot::Origin,
                follows: false,
                lift: 0.0,
            }),
        }
    }

    #[test]
    fn withheld_point_aborts_ground_targeted_cues_instead_of_falling_back_to_caster() {
        let sun_strike = cue_with(
            Trigger::Cast,
            "invoker_sun_strike",
            vec![point_cp(0, Who::Point)],
        );
        let withheld = Parties {
            caster: Some(EntityId::new(1, 0)),
            ..Parties::default()
        };
        assert!(lacks_withheld_point(
            &sun_strike,
            AbilityId::from_key("invoker_sun_strike").map(Inflictor::Ability),
            &withheld,
        ));

        let with_point = Parties {
            point: Some(FxVec3::new(100.0, 200.0, 128.0)),
            ..withheld
        };
        assert!(!lacks_withheld_point(
            &sun_strike,
            AbilityId::from_key("invoker_sun_strike").map(Inflictor::Ability),
            &with_point,
        ));

        // Purely ground-targeted cast with no explicit CP0 also aborts when `point` is withheld.
        let implicit_point = cue_with(Trigger::Cast, "snapfire_mortimer_kisses", vec![]);
        assert!(lacks_withheld_point(
            &implicit_point,
            AbilityId::from_key("snapfire_mortimer_kisses").map(Inflictor::Ability),
            &withheld,
        ));
    }

    #[test]
    fn dual_unit_or_point_cast_allows_unit_targeted_invocation_without_point() {
        let smash = cue_with(
            Trigger::Cast,
            "earth_spirit_boulder_smash",
            vec![point_cp(0, Who::Target), point_cp(1, Who::Point)],
        );
        let unit_aimed = Parties {
            caster: Some(EntityId::new(1, 0)),
            target: Some(EntityId::new(2, 0)),
            ..Parties::default()
        };
        assert!(!lacks_withheld_point(
            &smash,
            AbilityId::from_key("earth_spirit_boulder_smash").map(Inflictor::Ability),
            &unit_aimed,
        ));

        // When BOTH point and target are withheld (enemy fog), abort cleanly.
        let both_withheld = Parties {
            caster: Some(EntityId::new(1, 0)),
            ..Parties::default()
        };
        assert!(lacks_withheld_point(
            &smash,
            AbilityId::from_key("earth_spirit_boulder_smash").map(Inflictor::Ability),
            &both_withheld,
        ));
    }
}
