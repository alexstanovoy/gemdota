//! Effects of abilities, items, modifiers and units: how they start, what they hold on to and when
//! they stop. One way for all of them, whether the match is live or recorded.
//!
//! What happens at an instant comes with the facts of a tick. What lasts is read off the frame
//! that is shown, so that it is there however the viewer came to that frame, and gone with it.

mod lives;
mod repeats;
mod spreads;
mod upgrades;

pub(super) use repeats::PendingRepeat;
pub(super) use spreads::{PendingFanOut, PendingSpread};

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
    AbilityId, CooldownView, EffectId, EffectView, EntityId, EventKind, GroundZoneView, Inflictor,
    ItemId, Team, Ticks, UnitKind, UnitTemplateId, UnitView, Vec2, WorldView,
};
use gemdota_assets::{
    Ahead, Amount, Bearers, Cue, CuePoint, Flown, Numbers, Orbit, Place, Product, Quotient, Scaled,
    Source, Spot, Term, Trigger, Until, Who, constants::HIT_ATTACHMENT,
};
use gemdota_engine::api::{
    CueSubject, GameTime, Growth, TerrainGrid, TickContext, UnitSample, WorldPoint,
    is_point_only_act,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// How far into an effect one that comes into view starts at most: what is older looks the same.
pub(super) const MOST_MISSED_MICROS: i64 = 2_000_000;
/// How long a missile may take to show after the act that lets it go.
const LAUNCH_MICROS: i64 = 150_000;
/// How long after somebody fell a unit may show what it got of that.
const MOST_LATE_MICROS: i64 = 100_000;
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
    /// An ability covers some ground, keyed by its stable viewer-local `GroundZoneView.id` and
    /// `radius` so fog-clipped walls whose endpoints shift update smoothly in place, while
    /// expanding repeat pulses sharing one `zone.id` fire `GroundEnd` / `Ground` on each step.
    Ground {
        id: u32,
        ability: AbilityId,
        radius: i32,
    },
    /// A unit is about to cast an ability.
    Casting {
        caster: EntityId,
        ability: AbilityId,
    },
    Channelling {
        caster: EntityId,
        by: Inflictor,
    },
    /// The next blow of a unit has an ability to go with it.
    Ready {
        caster: EntityId,
        ability: AbilityId,
    },
    /// A unit has an item at hand.
    Carried {
        bearer: EntityId,
        item: ItemId,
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
                id,
                ability,
                radius,
            } => view.ground_zones.iter().any(|zone| {
                zone.id == id
                    && zone.host.is_none()
                    && zone.inflictor == Inflictor::Ability(ability)
                    && ground_shape_parts(zone.shape).1 == radius
            }),
            Self::Casting { caster, ability } => {
                let act = alive(caster).and_then(|unit| unit.action);
                act.is_some_and(|act| {
                    act.phase == dotaoss_proto::ActionPhase::CastPoint
                        && act.inflictor == Some(Inflictor::Ability(ability))
                })
            }
            Self::Channelling { caster, by } => {
                let act = alive(caster).and_then(|unit| unit.action);
                act.is_some_and(|act| {
                    act.phase == dotaoss_proto::ActionPhase::Channel && act.inflictor == Some(by)
                })
            }
            Self::Ready { caster, ability } => alive(caster).is_some_and(|unit| {
                let mut held = unit.abilities.iter();
                held.any(|held| held.id == ability && arms::is_ready(held))
            }),
            Self::Carried { bearer, item } => {
                alive(bearer).is_some_and(|unit| arms::has_at_hand(unit, item))
            }
        }
    }
}

/// What the systems of a fact tell units apart by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Hero,
    LaneCreep,
    Other,
}

/// A unit as it was on the last frame that had it. One that dies is gone by the time it is told.
#[derive(Clone, Copy, Debug)]
pub(super) struct Known {
    stance: Option<Stance>,
    template: Option<UnitTemplateId>,
    /// The level of the ability that what it leaves behind goes by.
    level: Option<u8>,
    pub kind: UnitKind,
    pub team: Team,
    /// It was on the half of the map that is Dire's.
    on_dire_ground: bool,
}

/// Who fell last. By the time that somebody gains by it, no frame may have them.
#[derive(Clone, Copy, Debug)]
pub(super) struct Fallen {
    unit: EntityId,
    stood: Option<Stance>,
    /// When that was, in microseconds.
    at: i64,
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
    /// How many of the modifier the bearer has, and how many more that is than before.
    pub stacks: u32,
    pub gained: u32,
    /// How much gold the caster is paid.
    pub paid: u32,
    /// How large the model of the bearer is, from corner to corner.
    pub size: Option<f32>,
    /// Whom the caster of a modifier aimed the ability at that it comes from.
    pub aimed: Option<EntityId>,
    /// The bearer is something built.
    pub is_building: bool,
    /// What the bearer of a modifier is, or whom an act is done to.
    pub kind: Option<Kind>,
    /// The bearer is on the other side than the caster.
    pub foes: bool,
    /// Nothing cut the channel short.
    pub is_whole: bool,
    /// How many degrees away from the way the bearer faces a blow comes from.
    pub aside: Option<f32>,
    /// It is the bearer the caster aimed at, and nobody it reached from there.
    pub is_aimed_at: bool,
    /// The bearer is on the half of the map that is Dire's.
    pub on_dire_ground: bool,
    /// Where it is aimed at on the ground.
    pub point: Option<FxVec3>,
    /// Far endpoint of a [`dotaoss_proto::ZoneShape::Wall`] ground zone, when present.
    pub wall_end: Option<FxVec3>,
    /// Where the caster was before the fact moved it.
    pub left: Option<FxVec3>,
    /// Where the caster landed when the fact moved it via a discontinuity.
    pub landed: Option<FxVec3>,
    /// Where the target was before the fact moved it.
    pub target_left: Option<FxVec3>,
    /// The way over the ground from the caster to what it is aimed at.
    pub way: Option<FxVec3>,
    pub level: Option<u8>,
    /// The ability or item a modifier came from.
    pub of: Option<Inflictor>,
    /// Whether the modifier is what makes its bearer an illusion.
    pub marks_illusion: bool,
    /// How long the modifier lasts, in seconds.
    pub duration: Option<f32>,
    /// When it is over, in microseconds of the match, and how many seconds are left until then.
    pub ends_at: Option<i64>,
    pub remaining: Option<f32>,
    /// How far the ground that is covered reaches.
    pub radius: Option<f32>,
    /// Caster progression and bonus state driving unified value evaluation.
    pub growth: Growth,
    /// Initial angular phase (radians) for an orbiting instance spawned by `Source::Orbit`.
    pub orbit_phase: Option<f32>,
    /// Start timestamp in match microseconds (for deterministic orbit evaluation).
    pub started_at: i64,
}

impl Parties {
    /// Whether the bearer is one of those who have a system, or whom it is aimed at where it is an act.
    fn suit(&self, on: Trigger, bearers: Bearers) -> bool {
        let whom = match on {
            Trigger::Cast => self.target.or(self.caster),
            _ => self.bearer,
        };
        match bearers {
            Bearers::All => true,
            Bearers::Caster => whom == self.caster,
            Bearers::Others => whom != self.caster,
            Bearers::Foes => self.foes,
            Bearers::Friends => !self.foes,
            Bearers::Originals => !self.is_copy,
            Bearers::Copies => self.is_copy,
            Bearers::Leaps => self.previous.is_some(),
            Bearers::Aimed => self.is_aimed_at,
            Bearers::OnRadiantGround => !self.on_dire_ground,
            Bearers::OnDireGround => self.on_dire_ground,
            Bearers::Buildings => self.is_building,
            Bearers::Units => !self.is_building,
            Bearers::Heroes => self.kind == Some(Kind::Hero),
            Bearers::NotHeroes => self.kind != Some(Kind::Hero),
            Bearers::LaneCreeps => self.kind == Some(Kind::LaneCreep),
            Bearers::NotLaneCreeps => self.kind != Some(Kind::LaneCreep),
            Bearers::Whole => self.is_whole,
            Bearers::Broken => !self.is_whole,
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
    pub(super) entry: Arc<Entry>,
    pub(super) parties: Parties,
    cause: Option<Cause>,
    /// When it is over at the latest.
    end: Option<i64>,
    pub(super) placed: bool,
    /// Where its caster stood and which way they faced when it was put in its place, if they were
    /// seen then. What lies on the ground does not turn with them after.
    stood: Option<FxVec3>,
    faced: Quat,
    /// Set when a live ground/wall zone's geometry shifted while keeping the same `zone.id`.
    geometry_dirty: bool,
    /// Normalized position along `start..end` (`0.0..=1.0`) for a sampled single-point wall cue.
    wall_sample_frac: Option<f32>,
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
        self.arms.observe_tick(ctx, &self.book, at.micros());
        let damaged_hits: BTreeSet<(Inflictor, EntityId)> = ctx
            .facts()
            .filter(|fact| matches!(fact.event(), EventKind::Damaged { .. }))
            .filter_map(|fact| {
                let sub = CueSubject::of(fact.event(), view);
                Some((sub.of?, sub.on?))
            })
            .collect();
        let mut hits = 0;
        for fact in ctx.facts() {
            let Some((on, inflictor, mut parties)) =
                act_of(fact.event(), view, terrain, &damaged_hits)
            else {
                continue;
            };
            self.backfill_target(&mut parties);
            if on == Trigger::Hit {
                hits += 1;
                if hits > MOST_HITS {
                    continue;
                }
                self.arms.leap(&mut parties, inflictor, at.micros());
            } else if let (Trigger::Cast, Some(caster)) = (on, parties.caster) {
                let Parties {
                    target, point, way, ..
                } = parties;
                self.aims
                    .insert((caster, inflictor), Aim { target, point, way });
            }
            let Some(subject) = Subject::of(inflictor) else {
                continue;
            };
            let jumped = |unit: Option<EntityId>| {
                let (left, landed) = unit.map_or((None, None), |unit| jump_of(ctx, unit));
                let place = |at| world_pos(WorldPoint::at(at, terrain.height_at(at)));
                (left.map(place), landed.map(place))
            };
            let (left, landed) = jumped(parties.caster);
            let (target_left, _) = jumped(parties.target);
            let parties = Parties {
                left,
                landed,
                target_left,
                ..parties
            };
            self.start_cues(on, subject, parties, None, [at.micros(); 2]);
        }
        self.observe_lives(terrain, ctx, view, at.micros());
        self.observe_arms(terrain, ctx, view, at.micros());
    }

    /// Tells what is known of whom something was done to. A tick has nothing of those it ended.
    fn backfill_target(&self, parties: &mut Parties) {
        let known = parties.target.and_then(|unit| self.known_units.get(&unit));
        parties.target_stood = parties
            .target_stood
            .or(known.and_then(|known| known.stance));
        parties.kind = parties.kind.or(known.map(|known| known.kind.into()));
    }

    /// Starts what the blows of a tick set off, and what goes off on it.
    fn observe_arms(
        &mut self,
        terrain: &TerrainGrid,
        ctx: &TickContext<'_>,
        view: &WorldView,
        micros: i64,
    ) {
        let crits = self.arms.crits(ctx, view, &self.book);
        for (subject, mut parties) in crits.into_iter().take(MOST_HITS) {
            self.backfill_target(&mut parties);
            self.start_cues(Trigger::Crit, subject, parties, None, [micros; 2]);
        }
        let blows = self.arms.blows(ctx, view, &self.book, &self.known_units);
        for (subject, mut parties) in blows.into_iter().take(MOST_HITS) {
            self.backfill_target(&mut parties);
            self.start_cues(Trigger::Blow, subject, parties, None, [micros; 2]);
        }
        for (subject, at_ground, parties) in self.arms.blasts(ctx, view) {
            let point = world_pos(WorldPoint::at(at_ground, terrain.height_at(at_ground)));
            let parties = Parties {
                point: Some(point),
                ..parties
            };
            self.start_cues(Trigger::Blast, subject, parties, None, [micros; 2]);
        }
        self.arms.ready(view, &self.book, micros);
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
    pub(super) fn start_cues(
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
        let is_of_level = match entry.cue.on {
            Trigger::Stack => entry.is_at(Some(u8::try_from(parties.stacks).unwrap_or(u8::MAX))),
            // A body tells of what its unit has not learned as well.
            Trigger::Death | Trigger::Spawn => {
                (entry.cue.level).is_none_or(|own| parties.level == Some(own))
            }
            _ => entry.is_at(parties.level),
        };
        let sector = entry.cue.sector;
        let is_there =
            sector.is_none_or(|sector| parties.aside.is_some_and(|aside| sector.holds(aside)));
        let is_due = is_of_level
            && is_there
            && entry.is_given(parties.level, parties.growth)
            && parties.suit(entry.cue.on, entry.cue.bearers)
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
            if !spread.shard || parties.growth.has_shard {
                self.pending_spreads.push(PendingSpread {
                    entry,
                    parties,
                    began,
                    now,
                });
            }
            return;
        }
        if entry.cue.fan_out.is_some() {
            self.pending_fan_outs.push(PendingFanOut {
                entry,
                parties,
                began,
                now,
            });
            return;
        }
        if entry.cue.repeat.is_some() {
            self.schedule_repeat(entry, parties, cause, [began, now]);
            return;
        }
        self.spawn_cue_instance(entry, parties, cause, [began, now], true, 0);
    }

    pub(super) fn spawn_cue_instance(
        &mut self,
        entry: Arc<Entry>,
        parties: Parties,
        cause: Option<Cause>,
        [began, now]: [i64; 2],
        apply_delay: bool,
        seq: u32,
    ) {
        let seconds = |amount: &Amount| amount_of(amount, entry.of, &parties);
        let delay = if apply_delay {
            entry.cue.delay.as_ref().and_then(seconds).unwrap_or(0.0)
        } else {
            0.0
        };
        let start = began + in_micros(delay);
        let until = &entry.cue.until;
        let end = end_of(&entry, &parties, cause.as_ref(), start);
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
        let orbit_count = copies_in_orbit(&entry, &parties);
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
                    stood: None,
                    faced: Quat::IDENTITY,
                    geometry_dirty: false,
                    wall_sample_frac: None,
                    returns: None,
                    turns: false,
                })),
                last_sync_micros: None,
                run: Run::default(),
            });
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
        let joins = self.causes.is_none();
        self.count_stacks(&present, joins, micros);
        self.known_units = self.know_units(figures);
        let known: Causes = present.keys().copied().collect();
        self.sync_upgrades(figures, micros, joins);
        let before = self.causes.replace(known).unwrap_or_default();
        for (&cause, &(parties, since)) in &present {
            let (on, subject) = cause.fact(figures);
            let Some(subject) = subject else {
                continue;
            };
            let times = [since, micros];
            let covers = matches!(cause, Cause::Ground { .. });
            if covers {
                self.ground_parties.insert(cause, parties);
            }
            if before.contains(&cause) {
                if covers {
                    self.update_ground_geometry(cause, parties, figures);
                }
                let on_ground = covers.then_some((Trigger::Ground, subject));
                let late = [Some((on, subject)), on_ground].into_iter().flatten();
                let late = late.filter_map(|fact| arrived.get(&fact)).flatten();
                let late = late.filter(|entry| !covers || entry.cue.until == Until::Zone);
                for entry in late {
                    if covers {
                        self.start_ground_cue(Arc::clone(entry), parties, cause, times, figures);
                    } else {
                        self.start_cue_that_suits(Arc::clone(entry), parties, Some(cause), times);
                    }
                }
            } else if covers {
                self.cover_ground(cause, subject, parties, times, figures);
            } else {
                self.start_cues(on, subject, parties, Some(cause), times);
            }
        }
        for &cause in before.iter().filter(|cause| !present.contains_key(cause)) {
            self.end_cause(cause, figures, micros);
            self.leave_behind(cause, figures, micros);
        }
        let channels = present
            .iter()
            .filter(|(cause, _)| matches!(cause, Cause::Channelling { .. }));
        self.channels = channels
            .map(|(cause, (_, since))| (*cause, *since))
            .collect();
    }

    /// What there is to know of the units of a frame once they are gone.
    fn know_units(&self, figures: Figures<'_>) -> BTreeMap<EntityId, Known> {
        let units = figures.around.frame.units();
        let units = units.map(|unit| {
            let known = Known {
                stance: Some(figures.stance(&unit)),
                level: self.level_told_of(unit.observation()),
                template: unit.observation().template,
                kind: unit.observation().kind,
                team: unit.observation().team,
                on_dire_ground: is_dire_ground(figures, unit.observation().pos),
            };
            (unit.observation().id, known)
        });
        units.collect()
    }

    /// Starts what shows each time a unit has more of a modifier than on the frame before. Nobody
    /// knows how many one had that was out of sight then.
    fn count_stacks(&mut self, present: &Lasting, joins: bool, micros: i64) {
        let counted = present.iter().filter_map(|(cause, &(parties, _))| {
            let &Cause::Worn { bearer, effect, .. } = cause else {
                return None;
            };
            let entries = self.book.of(Trigger::Stack, Subject::Effect(effect));
            (!entries.is_empty()).then_some(((bearer, effect), parties))
        });
        let counted: BTreeMap<_, _> = counted.collect();
        let stacks = counted.iter().map(|(&whose, had)| (whose, had.stacks));
        let before = std::mem::replace(&mut self.stacks, stacks.collect());
        for ((bearer, effect), parties) in counted {
            let had = before.get(&(bearer, effect)).copied().unwrap_or(0);
            if parties.stacks > had && !joins && self.known_units.contains_key(&bearer) {
                let subject = Subject::Effect(effect);
                let fallen = self.fallen;
                let just = 0..=MOST_LATE_MICROS;
                let fallen = fallen.filter(|fallen| just.contains(&(micros - fallen.at)));
                let parties = Parties {
                    gained: parties.stacks - had,
                    target: fallen.map(|fallen| fallen.unit).or(parties.target),
                    target_stood: fallen.and_then(|fallen| fallen.stood),
                    ..parties
                };
                self.start_cues(Trigger::Stack, subject, parties, None, [micros; 2]);
            }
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
                let told = [Trigger::Effect, Trigger::EffectEnd, Trigger::Stack];
                told.into_iter().any(|on| has(on, subject))
            });
            lasting.extend(worn.map(|worn| seen.worn(unit, worn)));
            lasting.extend(seen.casting(unit));
            lasting.extend(seen.channelling(unit));
            lasting.extend(seen.ready(unit));
            lasting.extend(seen.carried(unit));
        }
        // The cues of a zone that a unit carries go with that unit, by its effects.
        let ground = frame.ground_zones().iter();
        let ground = ground.filter(|zone| zone.host.is_none());
        lasting.extend(ground.filter_map(|zone| seen.ground(zone)));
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
    fn cover_ground(
        &mut self,
        cause: Cause,
        subject: Subject,
        parties: Parties,
        times: [i64; 2],
        figures: Figures<'_>,
    ) {
        let center = parties.point.unwrap_or_default();
        let mut is_taken = false;
        let runs = self.active.iter_mut().filter(|item| !item.is_let_go());
        for tie in runs.filter_map(LiveEffect::tie) {
            let is_free = tie.cause.is_none() && tie.entry.cue.until == Until::Zone;
            let is_same = tie.entry.of.and_then(Subject::of) == Some(subject)
                && tie.parties.point.is_some_and(|point| {
                    let near_start = (point - center).truncate().length() <= SAME_GROUND;
                    let near_wall = parties.wall_end.is_some_and(|end| {
                        point_segment_distance_2d(point, center, end) <= SAME_GROUND
                    });
                    near_start || near_wall
                });
            if is_free && is_same {
                tie.cause = Some(cause);
                tie.end = None;
                tie.parties.radius = parties.radius;
                tie.parties.wall_end = parties.wall_end;
                is_taken = true;
            }
        }
        let own = self.book.of(Trigger::Ground, subject);
        let aimed = self.book.of(Trigger::Cast, subject).iter();
        let aimed = aimed.filter(|entry| !is_taken && entry.cue.until == Until::Zone);
        let entries: Vec<_> = own.iter().chain(aimed).cloned().collect();
        for entry in entries {
            self.start_ground_cue(entry, parties, cause, times, figures);
        }
        let started = self.active.iter_mut().filter_map(LiveEffect::tie);
        for tie in started.filter(|tie| tie.cause == Some(cause)) {
            tie.end = None;
        }
    }

    /// Starts one ground-zone cue: two-endpoint wall cues stretch directly from `at` to `end`,
    /// while single-point ground cues sample along `at..end` so a wall never collapses into one
    /// circle at its start point.
    fn start_ground_cue(
        &mut self,
        entry: Arc<Entry>,
        parties: Parties,
        cause: Cause,
        times: [i64; 2],
        figures: Figures<'_>,
    ) {
        let Some(start) = parties.point else {
            self.start_cue_that_suits(entry, parties, Some(cause), times);
            return;
        };
        let Some(end) = parties.wall_end else {
            self.start_cue_that_suits(entry, parties, Some(cause), times);
            return;
        };
        if cue_stretches_wall(&entry.cue) {
            self.start_cue_that_suits(entry, parties, Some(cause), times);
            return;
        }
        if !entry.is_at(parties.level)
            || !entry.is_given(parties.level, parties.growth)
            || !parties.suit(entry.cue.on, entry.cue.bearers)
        {
            return;
        }
        let samples = wall_sample_points(start, end, parties.radius.unwrap_or(0.0), |xy| {
            figures.ground_under(xy)
        });
        let count = samples.len();
        for (seq, pt) in samples.into_iter().enumerate() {
            let sample_parties = Parties {
                point: Some(pt),
                wall_end: None,
                ..parties
            };
            let before_len = self.active.len();
            self.spawn_cue_instance(
                Arc::clone(&entry),
                sample_parties,
                Some(cause),
                times,
                true,
                seq as u32,
            );
            let frac = if count <= 1 {
                0.0
            } else {
                seq as f32 / (count - 1) as f32
            };
            for item in self.active.iter_mut().skip(before_len) {
                if let Some(tie) = item.tie() {
                    tie.wall_sample_frac = Some(frac);
                }
            }
        }
    }

    /// Updates live ground/wall cues smoothly in place when a zone with the same `zone.id`
    /// shifts geometry (for example a fog-clipped enemy wall whose visible segment slides as
    /// the viewer moves), avoiding any effect restart.
    fn update_ground_geometry(&mut self, cause: Cause, parties: Parties, figures: Figures<'_>) {
        for effect in &mut self.active {
            if effect.is_let_go() {
                continue;
            }
            let Some(tie) = effect.tie() else {
                continue;
            };
            if tie.cause != Some(cause) {
                continue;
            }
            if let Some(frac) = tie.wall_sample_frac
                && let (Some(start), Some(end)) = (parties.point, parties.wall_end)
            {
                let interp = start.lerp(end, frac);
                let z = figures.ground_under(interp);
                let next_point = Some(FxVec3::new(interp.x, interp.y, z));
                if tie.parties.point != next_point
                    || tie.parties.way != parties.way
                    || tie.parties.radius != parties.radius
                {
                    tie.parties.point = next_point;
                    tie.parties.way = parties.way;
                    tie.parties.radius = parties.radius;
                    tie.geometry_dirty = true;
                }
            } else if tie.parties.point != parties.point
                || tie.parties.wall_end != parties.wall_end
                || tie.parties.way != parties.way
                || tie.parties.radius != parties.radius
            {
                tie.parties.point = parties.point;
                tie.parties.wall_end = parties.wall_end;
                tie.parties.way = parties.way;
                tie.parties.radius = parties.radius;
                tie.geometry_dirty = true;
            }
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
        if let Cause::Ground { ability, .. } = cause {
            let parties = self.ground_parties.remove(&cause).unwrap_or_default();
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
            Cause::Channelling { by, .. } if unit.hp > 0 => {
                let parties = acting(figures, unit, by, &self.aims);
                let passed_gate = self.passed_gates.remove(&unit.id);
                let is_whole = self.channels.get(&cause).is_some_and(|began| {
                    passed_gate.is_some_and(|passed| passed >= *began)
                        || is_whole(by, &parties, micros - began)
                });
                let parties = Parties {
                    is_whole,
                    ..parties
                };
                let Some(subject) = Subject::of(by) else {
                    return;
                };
                (Trigger::ChannelEnd, subject, parties)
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
        let growth = worn
            .caster
            .map_or_else(Growth::default, |id| self.figures.around.frame.growth(id));
        let whom = aim(worn.caster).and_then(|aim| aim.target);
        let ends = |time: CooldownView| self.now + i64::from(time.left.count()) * self.tick;
        let parties = Parties {
            stacks: stacks_of(unit, worn.id),
            ends_at: worn.time.map(ends),
            caster: worn.caster,
            target: worn.caster.filter(|id| *id != unit.id).or_else(aimed),
            bearer: Some(unit.id),
            partner,
            is_copy: caster.is_some_and(is_copy),
            is_building: is_building(unit),
            kind: Some(Kind::of(unit)),
            foes: are_foes(unit, caster),
            is_aimed_at: whom == Some(unit.id),
            aimed: whom,
            on_dire_ground: is_dire_ground(self.figures, unit.pos),
            point: aim(worn.caster).and_then(|aim| aim.point),
            way: aim(worn.caster).and_then(|aim| aim.way),
            level: level_of(caster, of),
            of,
            marks_illusion: dotaoss_core::disclosure::shown_illusion(std::slice::from_ref(worn)),
            duration: worn.time.map(|t| seconds(t.total)),
            growth,
            ..Parties::default()
        };
        let since = worn
            .time
            .map(|t| self.since(t.total.count().saturating_sub(t.left.count())));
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
        let act = unit
            .action
            .filter(|a| a.phase == dotaoss_proto::ActionPhase::CastPoint)?;
        let Some(Inflictor::Ability(ability)) = act.inflictor else {
            return None;
        };
        let parties = acting(self.figures, unit, Inflictor::Ability(ability), self.aims);
        let elapsed_beats = act.phase_zero.until(dotaoss_proto::Tick::new(
            self.figures.around.frame.header().tick,
        ));
        let gone = i64::try_from(
            elapsed_beats * u64::try_from(self.tick.max(0)).unwrap_or(0)
                / dotaoss_proto::Beat::PER_TICK,
        )
        .unwrap_or(0);
        let caster = unit.id;
        let cause = Cause::Casting { caster, ability };
        Some((cause, (parties, self.now - gone)))
    }

    fn channelling(&self, unit: &UnitView) -> Option<(Cause, (Parties, i64))> {
        let act = unit
            .action
            .filter(|a| a.phase == dotaoss_proto::ActionPhase::Channel)?;
        let by = act.inflictor?;
        let caster = unit.id;
        let parties = acting(self.figures, unit, by, self.aims);
        let cause = Cause::Channelling { caster, by };
        let elapsed_ticks = act.phase_zero.until(dotaoss_proto::Tick::new(
            self.figures.around.frame.header().tick,
        )) / dotaoss_proto::Beat::PER_TICK;
        Some((cause, (parties, self.since(elapsed_ticks as u32))))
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
            let of = Inflictor::Ability(ability);
            let parties = acting(self.figures, unit, of, self.aims);
            let since = self.some_time_ago(Trigger::Ready, subject);
            (Cause::Ready { caster, ability }, (parties, since))
        })
    }

    fn carried(&self, unit: &UnitView) -> impl Iterator<Item = (Cause, (Parties, i64))> {
        let bearer = unit.id;
        let held = arms::at_hand(unit).map(|held| held.id);
        let shown = held.filter(|item| {
            !self
                .book
                .of(Trigger::Carried, Subject::Item(*item))
                .is_empty()
        });
        shown.map(move |item| {
            let parties = Parties {
                caster: Some(bearer),
                bearer: Some(bearer),
                is_copy: is_copy(unit),
                kind: Some(Kind::of(unit)),
                of: Some(Inflictor::Item(item)),
                growth: self.figures.around.frame.growth(bearer),
                ..Parties::default()
            };
            let since = self.some_time_ago(Trigger::Carried, Subject::Item(item));
            (Cause::Carried { bearer, item }, (parties, since))
        })
    }

    fn ground(&self, zone: &GroundZoneView) -> Option<(Cause, (Parties, i64))> {
        let Inflictor::Ability(ability) = zone.inflictor else {
            return None;
        };
        let (end, radius) = ground_shape_parts(zone.shape);
        let height = self.figures.around.terrain.height_at(zone.at);
        let start = world_pos(WorldPoint::at(zone.at, height));
        let wall_end = end.map(|pt| {
            let end_h = self.figures.around.terrain.height_at(pt);
            world_pos(WorldPoint::at(pt, end_h))
        });
        let way = wall_end
            .map(|e| e - start)
            .filter(|d| d.truncate().length() > 1.0);
        let cause = Cause::Ground {
            id: zone.id,
            ability,
            radius,
        };
        let (growth, level) = self.figures.around.frame.caster_in(zone.team, ability);
        let parties = Parties {
            point: Some(start),
            wall_end,
            way,
            on_dire_ground: is_dire_ground(self.figures, zone.at),
            // Ground that only shows where something waits has none.
            radius: (radius > 0).then_some(radius as f32),
            level,
            growth,
            ..Parties::default()
        };
        let since = self.some_time_ago(Trigger::Cast, Subject::Ability(ability));
        Some((cause, (parties, since)))
    }
}

/// Whether a channel lasted for as long as one of its kind may, in microseconds.
fn is_whole(by: Inflictor, parties: &Parties, lasted: i64) -> bool {
    /// A frame may be drawn of just before its end.
    const SPARE_MICROS: i64 = 50_000;
    let times = ["AbilityChannelTime", "max_duration"];
    let mut times = times.into_iter().filter_map(|name| {
        let time = book::value(by, name, parties.level, parties.growth);
        time.filter(|time| *time > 0.0)
    });
    times
        .next()
        .is_some_and(|time| lasted + SPARE_MICROS >= in_micros(time))
}

/// A unit that casts or channels something, or has just done so.
fn acting(figures: Figures<'_>, unit: &UnitView, of: Inflictor, aims: &Aims) -> Parties {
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
        growth: figures.around.frame.growth(unit.id),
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

    /// Whether it goes on with something of the match, rather than fading by itself.
    pub(super) fn is_lasting(&self) -> bool {
        matches!(&self.binding, EffectBinding::Act(tie) if tie.cause.is_some())
    }

    /// Who wears this effect as a modifier, and how far in front of others its paint goes. What makes
    /// its bearer an illusion goes in front of all else, what is of a named ability goes ahead, and what
    /// started later goes ahead of what started earlier.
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
                Source::Place(_) | Source::Ahead(_) | Source::Orbit(_) | Source::Flown(_)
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
        let geometry_changed = std::mem::take(&mut self.geometry_dirty);
        if is_first && lacks_withheld_point(&self.entry.cue, self.entry.of, &self.parties) {
            return false;
        }
        self.tell_modifier(figures, micros);
        if is_first && let Some((place, rotation)) = self.caster_pose(figures) {
            (self.stood, self.faced) = (Some(place), rotation);
        }
        let cue = &self.entry.cue;
        let usual = self.default_place();
        let returned: &[CuePoint] = if self.returns.is_some() {
            &cue.caught
        } else {
            &[]
        };
        let is_replaced = |index| returned.iter().any(|point| point.index == index);
        let explicit_origin = returned
            .iter()
            .find(|point| point.index == 0)
            .or_else(|| cue.points.iter().find(|point| point.index == 0))
            .map(|point| self.source(point));
        let is_placed = !(is_first || geometry_changed)
            || self.place_origin([explicit_origin, Some(&usual)], points, figures, micros);
        if is_first && !is_placed {
            return false;
        }
        let fallback = explicit_origin
            .filter(|source| matches!(source, Source::Place(_) | Source::Ahead(_)))
            .unwrap_or(&usual);
        let own = cue.points.iter().filter(|point| !is_replaced(point.index));
        let own = own.map(|point| (point, is_first || geometry_changed));
        let returned = returned
            .iter()
            .map(|point| (point, is_first || is_turning || geometry_changed));
        for (point, is_new) in own.chain(returned) {
            let Some(index) = CpIndex::new(point.index.into()) else {
                continue;
            };
            if (is_first || geometry_changed) && index == CpIndex::ORIGIN {
                continue;
            }
            let source = self.source(point);
            let is_due = is_new || follows(source, cue.repeat.is_some());
            if !is_due || self.put(index, source, points, figures, micros) {
                continue;
            }
            // Whom it names is out of sight: together with the rest, not across the map.
            let is_there = !is_first
                || self.put_where_it_stood(index, source, points)
                || !needs_point(source) && self.put(index, fallback, points, figures, micros);
            if is_there {
                points.set_velocity(index, FxVec3::ZERO);
            }
        }
        if is_first {
            // The game sets no more points than these.
            points.complete();
        }
        true
    }

    /// Puts the middle of it where the table has it, or else where it usually is. False if neither can
    /// be told.
    fn place_origin(
        &self,
        [told, usual]: [Option<&Source>; 2],
        points: &mut ControlPoints,
        figures: Figures<'_>,
        micros: i64,
    ) -> bool {
        // What is on its way from nobody knows where does not stand anywhere else instead.
        let is_bound = |told| needs_point(told) || matches!(told, Source::Flown(_));
        let usual = usual.filter(|_| !told.is_some_and(is_bound));
        let is_as_told =
            told.is_some_and(|told| self.put(CpIndex::ORIGIN, told, points, figures, micros));
        let comes_anew = self.entry.cue.repeat.is_some();
        if is_as_told && told.is_some_and(|told| follows(told, comes_anew)) {
            return true;
        }
        let is_placed = is_as_told
            || told.is_some_and(|told| self.put_where_it_stood(CpIndex::ORIGIN, told, points))
            || usual.is_some_and(|usual| {
                self.put(CpIndex::ORIGIN, usual, points, figures, micros)
                    || self.put_where_it_stood(CpIndex::ORIGIN, usual, points)
            });
        // Nobody goes on with it from here.
        if is_placed {
            points.set_velocity(CpIndex::ORIGIN, FxVec3::ZERO);
        }
        is_placed
    }

    /// Has the numbers told of a modifier and its bearer be those of the frame, for as long as they
    /// are there.
    fn tell_modifier(&mut self, figures: Figures<'_>, micros: i64) {
        let frame = figures.around.frame;
        let caster = figures.unit(self.parties.caster);
        self.parties.is_unhurt = caster.is_some_and(|unit| unit.hp >= unit.max_hp);
        self.parties.size = figures.size(self.parties.bearer);
        let worn = match (self.cause, figures.unit(self.parties.bearer)) {
            (Some(Cause::Worn { effect, caster, .. }), Some(bearer)) => {
                let mut effects = bearer.effects.iter();
                let worn = effects.find(|worn| worn.id == effect && worn.caster == caster);
                worn.map(|worn| (bearer, worn))
            }
            _ => None,
        };
        if let Some((bearer, worn)) = worn {
            self.parties.stacks = stacks_of(bearer, worn.id);
            if let Some(time) = worn.time {
                let tick = 1_000_000 / i64::from(frame.rate().per_second());
                let [left, total] = [time.left, time.total].map(|t| i64::from(t.count()) * tick);
                self.parties.ends_at = Some(frame.snapshot_time().micros() + left);
                self.parties.duration = Some(total as f32 / 1_000_000.0);
            }
        }
        let left = self.parties.ends_at.map(|end| (end - micros).max(0));
        self.parties.remaining = left.map(|left| left as f32 / 1_000_000.0);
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
            Trigger::Hit | Trigger::Blow | Trigger::Crit => Who::Target,
            Trigger::Effect
            | Trigger::EffectEnd
            | Trigger::Unit
            | Trigger::Channel
            | Trigger::Bought
            | Trigger::Heal
            | Trigger::Death
            | Trigger::Spawn
            | Trigger::Stack
            | Trigger::Struck
            | Trigger::Carried
            | Trigger::Bonus => Who::Bearer,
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
        // Two-endpoint wall ground zones place CP0 at `point` (`at`) and CP1 at `wall_end` (`end`)
        // directly so the effect spans the exact visible wall segment.
        if let (Some(start), Some(end)) = (self.parties.point, self.parties.wall_end)
            && matches!(self.cause, Some(Cause::Ground { .. }))
            && matches!(source, Source::Place(_) | Source::Ahead(_))
        {
            let lift = match source {
                Source::Place(place) => FxVec3::Z * place.lift,
                Source::Ahead(ahead) => FxVec3::Z * ahead.lift,
                _ => FxVec3::ZERO,
            };
            let rotation = self
                .parties
                .way
                .and_then(FxVec3::try_normalize)
                .map_or(Quat::IDENTITY, |dir| {
                    super::turn_about(FxVec3::Z, libm::atan2f(dir.y, dir.x))
                });
            if index == CpIndex::ORIGIN {
                points.set_transform(index, start + lift, rotation);
                return true;
            }
            if index.get() == 1 {
                points.set_transform(index, end + lift, rotation);
                return true;
            }
        }
        match source {
            Source::Place(place) => return self.put_at(index, place, points, figures),
            Source::Ahead(ahead) => return self.put_ahead(index, ahead, points, figures),
            Source::Orbit(orbit) => {
                return self.put_orbiting(index, orbit, points, figures, micros);
            }
            Source::Flown(flown) => {
                return self.put_flown(index, flown, points, figures, micros);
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

    /// Puts a point some way from the caster, or from where they aim.
    fn put_ahead(
        &self,
        index: CpIndex,
        ahead: &Ahead,
        points: &mut ControlPoints,
        figures: Figures<'_>,
    ) -> bool {
        let distance = self.amount(&ahead.distance).unwrap_or(0.0);
        let aside = self.amount(&ahead.aside).unwrap_or(0.0);
        let (place, basis) = if ahead.from_point {
            let anchor = self.parties.point.or(self.parties.target_left).or_else(|| {
                self.parties
                    .target
                    .and_then(|id| figures.around.frame.unit(id))
                    .map(|unit| root_of(&unit, figures.around.terrain).position)
            });
            let Some(anchor) = anchor else {
                return false;
            };
            let caster_pos = self
                .parties
                .left
                .or_else(|| self.caster_pose(figures).map(|(pos, _)| pos));
            let fallback = self.way(figures).unwrap_or(FxVec3::X);
            resolve_from_point(
                anchor,
                caster_pos,
                self.parties.landed,
                fallback,
                distance,
                aside,
            )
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
            (
                caster_pos + basis * FxVec3::new(distance, aside, 0.0),
                basis,
            )
        };
        let height = figures.ground_under(place) + ahead.lift;
        points.set_transform(index, place.truncate().extend(height), basis);
        true
    }

    /// Puts a point where it has come to by now on its way round the point aimed at or the bearer.
    fn put_orbiting(
        &self,
        index: CpIndex,
        orbit: &Orbit,
        points: &mut ControlPoints,
        figures: Figures<'_>,
        micros: i64,
    ) -> bool {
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
        let full_radius = self.amount(&orbit.radius).unwrap_or(0.0);
        let v0 = self.amount(&orbit.speed).unwrap_or(0.0);
        let accel = orbit.accel.as_ref().and_then(|a| self.amount(a));
        let vmax = orbit.max_speed.as_ref().and_then(|v| self.amount(v));
        let expand = orbit.expand.as_ref().and_then(|e| self.amount(e));
        let elapsed = ((micros - self.parties.started_at).max(0) as f32) / 1_000_000.0;
        let base_phase = self.parties.orbit_phase.unwrap_or(0.0);
        let params = OrbitParams {
            full_radius,
            v0,
            accel,
            vmax,
            ccw: orbit.ccw,
            expand,
        };
        let (radius, phase, tangent_yaw) = orbit_kinematics(params, base_phase, elapsed);
        let (sin, cos) = (libm::sinf(phase), libm::cosf(phase));
        let pos = center + FxVec3::new(radius * cos, radius * sin, 0.0);
        let height = figures.ground_under(pos) + orbit.lift;
        let rotation = super::turn_about(FxVec3::Z, tangent_yaw);
        points.set_transform(index, pos.truncate().extend(height), rotation);
        true
    }

    /// Puts a point where what the caster let go has flown to by now, over the ground there. False if
    /// nobody saw where it set out or which way.
    fn put_flown(
        &self,
        index: CpIndex,
        flown: &Flown,
        points: &mut ControlPoints,
        figures: Figures<'_>,
        micros: i64,
    ) -> bool {
        let since = (micros - self.parties.started_at).max(0) as f32 / 1_000_000.0;
        let aimed = self.parties.way.and_then(FxVec3::try_normalize);
        let faced = self.stood.map(|_| self.faced * FxVec3::X);
        let (Some(from), Some(way)) = (self.stood.or(self.parties.left), aimed.or(faced)) else {
            return false;
        };
        let speed = self.amount(&flown.speed).unwrap_or(0.0);
        let place = from + way * speed * since;
        let height = figures.ground_under(place) + flown.lift;
        let facing = super::turn_about(FxVec3::Z, libm::atan2f(way.y, way.x));
        points.set_transform(index, place.truncate().extend(height), facing);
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
            Who::Aimed => self.parties.aimed,
        };
        let unit = id.and_then(|id| figures.around.frame.unit(id));
        let left = if !place.follows {
            match place.who {
                Who::Caster => self.parties.left,
                Who::Target => self.parties.target_left,
                _ => None,
            }
        } else {
            None
        };
        if let Some(unit) = &unit {
            let pose = if left.is_some() {
                root_of(unit, figures.around.terrain)
            } else {
                spot_on(unit, &place.spot, figures)
            };
            let body = self
                .entry
                .tree
                .definition
                .covers_model(index)
                .then(|| figures.around.poses.body(unit, figures.around.terrain))
                .flatten();
            put_unit_at(
                index,
                pose,
                lift,
                left,
                figures.around.poses.scale(unit),
                body,
                points,
            );
            // Where a unit was does not go anywhere.
            let pace = if place.follows {
                super::missile::pace_of(unit, figures.around.frame)
            } else {
                FxVec3::ZERO
            };
            points.set_velocity(index, pace);
        } else if let Some(point) = self.parties.point.filter(|_| id.is_none()) {
            points.set_transform(index, point + lift, self.faced);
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
            Who::Bearer if self.parties.bearer == self.parties.target => self.parties.target_stood,
            Who::Previous => self.parties.previous_stood,
            _ => None,
        };
        let Some(stood) = stood else {
            return false;
        };
        let stood = match place.spot {
            Spot::Origin => stood.ground,
            Spot::Attachment(_) => stood.hit,
            Spot::Overhead => stood.over_head,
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

/// Evaluated numeric parameters for an orbiting control point.
#[derive(Clone, Copy)]
struct OrbitParams {
    full_radius: f32,
    v0: f32,
    accel: Option<f32>,
    vmax: Option<f32>,
    ccw: bool,
    expand: Option<f32>,
}

/// Places a unit-anchored control point at `left + lift` (when the unit jumped on this tick and
/// the cue does not follow it) or at `pose.position + lift`, applying `scale` and model cover on
/// both branches so `C_INIT_CreateOnModel` spawns on the unit's pre-jump pose.
fn put_unit_at(
    index: CpIndex,
    pose: AttachmentPose,
    lift: FxVec3,
    left: Option<FxVec3>,
    scale: Option<f32>,
    body: Option<crate::cast::Body>,
    points: &mut ControlPoints,
) {
    let (position, cover_origin) = match left {
        Some(left) => {
            let pos = left + lift;
            (pos, Some((pos, pose.rotation)))
        }
        None => (pose.position + lift, None),
    };
    points.set_transform(index, position, pose.rotation);
    points.set_object_scale(index, scale);
    if let Some(body) = body {
        super::missile::apply_body_cover(index, body, cover_origin, points);
    }
}

/// Resolves a point/target-anchored `Source::Ahead` offset, honoring the caster's actual
/// discontinuity landing position on `toward_caster:` (`distance < 0, aside == 0`) when the
/// caster jumped on the same tick (e.g. Reality Rift against a debuff-immune target with pull=0).
fn resolve_from_point(
    anchor: FxVec3,
    caster: Option<FxVec3>,
    caster_landed: Option<FxVec3>,
    fallback_way: FxVec3,
    distance: f32,
    aside: f32,
) -> (FxVec3, Quat) {
    if distance < 0.0
        && aside == 0.0
        && let Some(landed) = caster_landed
    {
        let (_, basis) = anchored_ahead(anchor, caster, fallback_way, 0.0, 0.0);
        (landed, basis)
    } else {
        anchored_ahead(anchor, caster, fallback_way, distance, aside)
    }
}

/// Places an offset from `anchor` (ground point or target) along the caster->anchor ray.
/// Negative `distance` pulls from `anchor` back toward `caster`, clamped at `caster` so short-range
/// pulls (such as Reality Rift) never overshoot behind the caster.
fn anchored_ahead(
    anchor: FxVec3,
    caster: Option<FxVec3>,
    fallback_way: FxVec3,
    distance: f32,
    aside: f32,
) -> (FxVec3, Quat) {
    let (dir, span) = if let Some(caster_pos) = caster {
        let delta = FxVec3::new(anchor.x - caster_pos.x, anchor.y - caster_pos.y, 0.0);
        let len = delta.length();
        if len > 1e-3 {
            (delta / len, Some(len))
        } else {
            (fallback_way, Some(0.0))
        }
    } else {
        (fallback_way, None)
    };
    let clamped = match span {
        Some(span) if distance < 0.0 => -(-distance).min(span),
        _ => distance,
    };
    let basis = super::turn_about(FxVec3::Z, libm::atan2f(dir.y, dir.x));
    (anchor + basis * FxVec3::new(clamped, aside, 0.0), basis)
}

/// Evaluates radius, angular phase, and tangent yaw for an orbiting point at `elapsed` seconds.
fn orbit_kinematics(params: OrbitParams, base_phase: f32, elapsed: f32) -> (f32, f32, f32) {
    let OrbitParams {
        full_radius,
        v0,
        accel,
        vmax,
        ccw,
        expand,
    } = params;
    let radius = match expand {
        Some(dur) if dur > 0.0 => full_radius * (elapsed / dur).clamp(0.0, 1.0),
        _ => full_radius,
    };
    let delta = match (accel, vmax) {
        (Some(a), Some(top)) if a > 0.0 && top > v0 => {
            let t_ramp = (top - v0) / a;
            if elapsed <= t_ramp {
                v0 * elapsed + 0.5 * a * elapsed * elapsed
            } else {
                v0 * t_ramp + 0.5 * a * t_ramp * t_ramp + top * (elapsed - t_ramp)
            }
        }
        _ => v0 * elapsed,
    };
    if ccw {
        let phase = base_phase + delta;
        (radius, phase, phase + core::f32::consts::FRAC_PI_2)
    } else {
        let phase = base_phase - delta;
        (radius, phase, phase - core::f32::consts::FRAC_PI_2)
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
            | Self::Ready { caster: unit, .. }
            | Self::Carried { bearer: unit, .. } => Some(unit),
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
            Self::Channelling { by, .. } => (Trigger::Channel, Subject::of(by)),
            Self::Ready { ability, .. } => (Trigger::Ready, Some(Subject::Ability(ability))),
            Self::Carried { item, .. } => (Trigger::Carried, Some(Subject::Item(item))),
        }
    }
}

/// What an event of the match says of an act that has systems.
fn act_of(
    event: &EventKind,
    view: &WorldView,
    terrain: &TerrainGrid,
    damaged_hits: &BTreeSet<(Inflictor, EntityId)>,
) -> Option<(Trigger, Inflictor, Parties)> {
    let sub = CueSubject::of(event, view);
    let inflictor = sub.of?;
    let on = match event {
        EventKind::AbilityCast { .. } | EventKind::ItemUsed { .. } => Trigger::Cast,
        EventKind::Damaged { .. } => Trigger::Hit,
        EventKind::Proc { .. } => Trigger::Proc,
        EventKind::Healed { .. } => Trigger::Heal,
        EventKind::Landed {
            missile: Some(id), ..
        } if view.tethers.iter().any(|tether| tether.id == *id)
            && sub
                .on
                .is_none_or(|caught| !damaged_hits.contains(&(inflictor, caught))) =>
        {
            Trigger::Hit
        }
        _ => return None,
    };
    let ground = |at: Vec2| world_pos(WorldPoint::at(at, terrain.height_at(at)));
    let caster_unit = sub.by.and_then(|id| view.unit(id));
    let target_unit = sub.on.and_then(|id| view.unit(id));
    let is_cast = on == Trigger::Cast;
    let way = is_cast
        .then(|| {
            let delta = target_unit.map(|u| u.pos).or(sub.at)? - caster_unit?.pos;
            Some(FxVec3::new(delta.x.to_f32(), delta.y.to_f32(), 0.0))
        })
        .flatten();
    let parties = Parties {
        caster: sub.by,
        target: sub.on,
        bearer: if is_cast || on == Trigger::Proc {
            sub.by
        } else {
            sub.on
        },
        kind: target_unit.map(Kind::of),
        foes: matches!(event, EventKind::ItemUsed { .. })
            && target_unit.is_some_and(|t| are_foes(t, caster_unit)),
        is_copy: matches!(event, EventKind::AbilityCast { .. }) && caster_unit.is_some_and(is_copy),
        point: sub.at.map(ground),
        way,
        level: sub.level,
        growth: sub
            .by
            .map_or_else(Growth::default, |id| Growth::of(view, id)),
        ..Parties::default()
    };
    Some((on, inflictor, parties))
}

/// Where a unit was before, and where it landed after, a discontinuity on this tick.
fn jump_of(ctx: &TickContext<'_>, unit: EntityId) -> (Option<Vec2>, Option<Vec2>) {
    ctx.facts()
        .find_map(|fact| match fact.event() {
            EventKind::PositionDiscontinuity {
                entity, from, to, ..
            } if *entity == unit => Some((*from, *to)),
            _ => None,
        })
        .unwrap_or((None, None))
}

/// Whether what a unit has comes from the other side. What does not tell whose it is does.
fn are_foes(bearer: &UnitView, caster: Option<&UnitView>) -> bool {
    caster.is_none_or(|caster| caster.team != bearer.team)
}

/// Whether a unit is one more of a hero that an ability has made, and does what that one can do.
pub(super) fn is_copy(unit: &UnitView) -> bool {
    unit.hero.is_some() && unit.summoned_by.is_some() && !unit.is_illusion
}

/// Whether a unit is something built, that stands where it is for the whole match.
const fn is_building(unit: &UnitView) -> bool {
    use UnitKind::{
        Ancient, Barracks, Filler, Fountain, LotusPool, Outpost, Shrine, Tower, Watcher,
    };
    matches!(
        unit.kind,
        Tower | Ancient | Barracks | Fountain | Filler | Outpost | Watcher | Shrine | LotusPool
    )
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

/// By how many levels a Scepter of its caster raises what an ability does.
pub(crate) fn levels_by_scepter(inflictor: Option<Inflictor>) -> u8 {
    let levels =
        inflictor.and_then(|of| book::value(of, "scepter_bonus_levels", None, Growth::default()));
    levels.map_or(0, |levels| levels as u8)
}

/// Whether what a point is given changes while its system goes on. What comes anew every so often
/// keeps the numbers it came with.
fn follows(source: &Source, comes_anew: bool) -> bool {
    match source {
        Source::Place(place) => place.follows,
        Source::Orbit(_) | Source::Flown(_) => true,
        Source::Numbers(Numbers { x, y, z }) => {
            !comes_anew && [x, y, z].into_iter().any(Amount::is_live)
        }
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
pub(super) fn set_numbers(
    entry: &Entry,
    level: Option<u8>,
    growth: Growth,
    points: &mut ControlPoints,
) {
    let parties = Parties {
        level,
        growth,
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

/// How many halves of a second a modifier lasts yet, to the nearest one.
fn halves_left(parties: &Parties) -> Option<u32> {
    Some(libm::roundf(parties.remaining? * 2.0) as u32)
}

/// How much of its time a modifier has left, of one.
fn share_left(parties: &Parties) -> Option<f32> {
    let whole = parties.duration.filter(|seconds| *seconds > 0.0)?;
    Some((parties.remaining? / whole).clamp(0.0, 1.0))
}

/// What a modifier tells of its count and of its time.
fn told_of_modifier(amount: &Amount, parties: &Parties) -> Option<f32> {
    match amount {
        Amount::Stacks => Some(parties.stacks as f32),
        Amount::StackTens => Some((parties.stacks / 10 % 10) as f32),
        Amount::StackOnes => Some((parties.stacks % 10) as f32),
        Amount::StacksOver(count) => Some(f32::from(u8::from(parties.stacks > u32::from(*count)))),
        Amount::Countdown => Some((halves_left(parties)? / 2) as f32),
        Amount::CountdownHalf => Some(if halves_left(parties)? % 2 == 0 {
            1.0
        } else {
            8.0
        }),
        Amount::CountdownDigits => {
            let whole = halves_left(parties)? / 2;
            Some(whole.checked_ilog10().unwrap_or(0) as f32 + 2.0)
        }
        Amount::Remaining(whole) => Some(whole * share_left(parties)?),
        _ => None,
    }
}

/// A value of an ability. How far it reaches is told by the ground that it covers, if any is.
fn value_of(name: &str, of: Inflictor, parties: &Parties) -> Option<f32> {
    let radius = parties.radius.filter(|_| book::is_area(of, name));
    radius.or_else(|| book::width(of, name, parties.level, parties.growth))
}

fn product_of(Product { of, by }: &Product, from: Inflictor, parties: &Parties) -> Option<f32> {
    let value = |name| book::value(from, name, parties.level, parties.growth);
    Some(value(of)? * value(by)?)
}

/// When an effect that starts at a time is over, unless something of the match says so.
fn end_of(entry: &Entry, parties: &Parties, cause: Option<&Cause>, start: i64) -> Option<i64> {
    let seconds = |amount: &Amount| amount_of(amount, entry.of, parties);
    let lasts = match &entry.cue.until {
        Until::Effect | Until::Flight | Until::Unit => return None,
        Until::Zone if matches!(cause, Some(Cause::Ground { .. })) => return None,
        Until::Itself => None,
        Until::After(amount) => seconds(amount).or(Some(0.0)),
        Until::Zone => zone_seconds(entry.of, parties),
        Until::Arrival(speed) => {
            let most = entry
                .of
                .and_then(|of| book::value(of, "range", parties.level, parties.growth));
            let way = parties.way.unwrap_or_default().length();
            seconds(speed).map(|speed| way.min(most.unwrap_or(f32::MAX)) / speed.max(1.0))
        }
    };
    Some(start + lasts.map_or(LONGEST_MICROS, in_micros))
}

/// How many of them go round, for a cue that has them in orbit.
fn copies_in_orbit(entry: &Entry, parties: &Parties) -> Option<usize> {
    let orbit = entry.cue.points.iter().find_map(|p| match &p.source {
        Source::Orbit(orbit) => Some(orbit),
        _ => None,
    })?;
    let raw = amount_of(&orbit.count, entry.of, parties).unwrap_or(1.0);
    Some((libm::roundf(raw) as i32).clamp(1, 16) as usize)
}

pub(super) fn amount_of(amount: &Amount, of: Option<Inflictor>, parties: &Parties) -> Option<f32> {
    match amount {
        Amount::Number(number) => Some(*number),
        Amount::Struck => Some(f32::from(parties.struck.count)),
        Amount::Unhurt => Some(f32::from(u8::from(parties.is_unhurt))),
        Amount::Stacks
        | Amount::StackTens
        | Amount::StackOnes
        | Amount::StacksOver(_)
        | Amount::Countdown
        | Amount::CountdownHalf
        | Amount::CountdownDigits
        | Amount::Remaining(_) => told_of_modifier(amount, parties),
        Amount::Gained(on_top) => Some(parties.gained as f32 + f32::from(*on_top)),
        Amount::Paid => Some(parties.paid as f32),
        Amount::PaidSigns => Some((parties.paid.checked_ilog10().unwrap_or(0) + 2) as f32),
        Amount::Size => parties.size,
        Amount::HalfSize => Some(parties.size? / 2.0),
        // An act has no modifier to ask, and is told for how long it will last.
        Amount::Duration => parties.duration.or_else(|| own_duration(of?, parties)),
        Amount::Quotient(Quotient { of: name, by }) => {
            let value = |name| book::value(of?, name, parties.level, parties.growth);
            Some(value(name)? / value(by).filter(|by| *by != 0.0)?)
        }
        Amount::Product(product) => product_of(product, of?, parties),
        Amount::Value(name) => value_of(name, of?, parties),
        Amount::Scaled(Scaled { name, factor }) => Some(value_of(name, of?, parties)? * factor),
        Amount::Sum(parts) => {
            let mut sum = 0.0_f32;
            for part in parts {
                sum += match part {
                    Term::Number(value) => *value,
                    Term::Value(name) => value_of(name, of?, parties)?,
                    Term::Quotient(Quotient { of: top, by }) => {
                        let of = of?;
                        let top = book::value(of, top, parties.level, parties.growth)?;
                        let by = book::value(of, by, parties.level, parties.growth)?;
                        if by <= 0.0 {
                            return None;
                        }
                        top / by
                    }
                    Term::Product(product) => product_of(product, of?, parties)?,
                    Term::Scaled(Scaled { name, factor }) => value_of(name, of?, parties)? * factor,
                };
            }
            Some(sum)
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
    let value = |name| book::value(of, name, parties.level, parties.growth);
    value("duration").or_else(|| value("AbilityDuration"))
}

/// How long an ability covers ground when nothing tells of the ground itself.
fn zone_seconds(of: Option<Inflictor>, parties: &Parties) -> Option<f32> {
    let of = of?;
    let channelled = || book::value(of, "AbilityChannelTime", parties.level, parties.growth);
    let said = own_duration(of, parties).or_else(channelled);
    said.filter(|seconds| *seconds > 0.0)
}

pub(super) fn over_head_of(unit: &UnitSample<'_>, figures: Figures<'_>) -> AttachmentPose {
    let root = root_of(unit, figures.around.terrain);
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

fn spot_on(unit: &UnitSample<'_>, spot: &Spot, figures: Figures<'_>) -> AttachmentPose {
    let terrain = figures.around.terrain;
    match spot {
        Spot::Origin => root_of(unit, terrain),
        Spot::Overhead => over_head_of(unit, figures),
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

pub(super) fn in_micros(seconds: f32) -> i64 {
    libm::roundf(seconds * 1_000_000.0) as i64
}

/// Whether `cue` requires a ground `Who::Point` that was withheld by visibility/disclosure rules.
/// Returning `true` aborts placement rather than substituting the caster's position.
pub(super) fn lacks_withheld_point(cue: &Cue, of: Option<Inflictor>, parties: &Parties) -> bool {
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

/// Extracts `(wall_end, radius)` from any [`dotaoss_proto::ZoneShape`].
fn ground_shape_parts(shape: dotaoss_proto::ZoneShape) -> (Option<Vec2>, i32) {
    match shape {
        dotaoss_proto::ZoneShape::Circle { radius } => (None, radius),
        dotaoss_proto::ZoneShape::Ring { outer, .. } => (None, outer),
        dotaoss_proto::ZoneShape::Wall { end, half_width } => (Some(end), half_width),
    }
}

/// Whether `cue` binds both CP0 and CP1 to spatial endpoints (such as `0=point 1=point` or
/// `0=ahead:... 1=ahead:...`) so a single wall instance stretches directly from `at` to `end`.
fn cue_stretches_wall(cue: &Cue) -> bool {
    let endpoint_at = |idx: u8| {
        cue.points.iter().any(|p| {
            p.index == idx
                && matches!(
                    &p.source,
                    Source::Ahead(_)
                        | Source::Place(Place {
                            who: Who::Point,
                            ..
                        })
                )
        })
    };
    endpoint_at(0) && endpoint_at(1)
}

/// Samples evenly spaced ground points along a wall segment `start..end`, spaced by
/// `half_width.max(64.0)` and capped at [`MAX_SPREAD_POINTS`], always including both endpoints.
fn wall_sample_points(
    start: FxVec3,
    end: FxVec3,
    half_width: f32,
    mut ground_under: impl FnMut(FxVec3) -> f32,
) -> Vec<FxVec3> {
    let delta = end - start;
    let len = delta.truncate().length();
    if len <= 1.0 {
        return vec![start];
    }
    let step = half_width.max(64.0);
    let steps = (libm::ceilf(len / step) as usize).clamp(1, MAX_SPREAD_POINTS - 1);
    let mut out = Vec::with_capacity(steps + 1);
    for s in 0..=steps {
        let t = (s as f32) / (steps as f32);
        let xy = start + delta * t;
        let z = ground_under(xy);
        out.push(xy.truncate().extend(z));
    }
    out
}

/// Shortest 2D XY distance from `p` to segment `a..b`.
fn point_segment_distance_2d(p: FxVec3, a: FxVec3, b: FxVec3) -> f32 {
    let ab = (b - a).truncate();
    let len_sq = ab.length_squared();
    if len_sq <= 1e-4 {
        return (p - a).truncate().length();
    }
    let t = ((p - a).truncate().dot(ab) / len_sq).clamp(0.0, 1.0);
    let closest = a.truncate() + ab * t;
    (p.truncate() - closest).length()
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
    use gemdota_assets::Bearers;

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
            fan_out: None,
            sector: None,
            given: None,
        }
    }

    #[test]
    fn scaled_and_sum_amounts_evaluate_ability_and_ground_radius_values() {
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

        let meteor = AbilityId::from_key("invoker_chaos_meteor").map(Inflictor::Ability);
        let sum = Amount::Sum(vec![
            Term::Value("land_time".to_owned()),
            Term::Quotient(Quotient {
                of: "travel_distance".to_owned(),
                by: "travel_speed".to_owned(),
            }),
        ]);
        let wex = AbilityId::from_key("invoker_wex").expect("wex ability");
        let at_wex_1 = Parties {
            growth: Growth {
                orbs: [Some((wex, 1)), None, None],
                ..Growth::default()
            },
            ..Parties::default()
        };
        let total = amount_of(&sum, meteor, &at_wex_1).expect("meteor land + roll");
        assert!(
            (total - (1.3 + 465.0 / 300.0)).abs() < 1e-3,
            "total={total}"
        );
    }

    #[test]
    fn what_a_modifier_tells_is_worked_out_from_its_count_and_its_time() {
        let parties = |stacks, remaining: f32| Parties {
            stacks,
            remaining: Some(remaining),
            duration: Some(5.0),
            size: Some(214.0),
            ..Parties::default()
        };
        let told = |amount: &Amount, parties: &Parties| amount_of(amount, None, parties);
        let digits = [Amount::StackTens, Amount::StackOnes, Amount::StacksOver(12)];
        let of_count = |stacks| {
            let parties = parties(stacks, 0.0);
            digits.each_ref().map(|digit| told(digit, &parties))
        };
        assert_eq!(of_count(7), [Some(0.0), Some(7.0), Some(0.0)]);
        assert_eq!(of_count(12), [Some(1.0), Some(2.0), Some(0.0)]);
        assert_eq!(of_count(120), [Some(2.0), Some(0.0), Some(1.0)]);
        let clock = [
            Amount::Countdown,
            Amount::CountdownHalf,
            Amount::CountdownDigits,
        ];
        let of_time = |left| {
            let parties = parties(1, left);
            clock.each_ref().map(|digit| told(digit, &parties))
        };
        // As public matches have a brew count: 5, 4 and a half, 4.
        assert_eq!(of_time(5.0), [Some(5.0), Some(1.0), Some(2.0)]);
        assert_eq!(of_time(4.53), [Some(4.0), Some(8.0), Some(2.0)]);
        assert_eq!(of_time(3.97), [Some(4.0), Some(1.0), Some(2.0)]);
        assert_eq!(of_time(12.0), [Some(12.0), Some(1.0), Some(3.0)]);
        let half = parties(1, 1.25);
        assert_eq!(told(&Amount::Remaining(100.0), &half), Some(25.0));
        assert_eq!(told(&Amount::HalfSize, &half), Some(107.0));
        assert_eq!(told(&Amount::Countdown, &Parties::default()), None);
    }

    /// Public matches end a stomp that struck 4, 5 and 6 times 3.1, 4.1 and 5.1 seconds in.
    #[test]
    fn a_stomp_lasts_until_its_last_pulse() {
        let of = AbilityId::from_key("largo_frogstomp").map(Inflictor::Ability);
        let entries = include_str!("../../../../gemdota_cooker/data/effects.tsv");
        let line = entries
            .lines()
            .find(|line| line.contains("/largo_frogstomp.vpcf\t"))
            .expect("the row of the stomp");
        let fields: Vec<_> = line.split('\t').collect();
        let cue = gemdota_assets::parse_cue_row(&fields).expect("a row").cue;
        let Until::After(lasts) = cue.until else {
            panic!("it lasts for some time");
        };
        let seconds = [1, 2, 3].map(|level| {
            let parties = Parties {
                level: Some(level),
                ..Parties::default()
            };
            amount_of(&lasts, of, &parties).expect("a time")
        });
        for (seconds, wanted) in seconds.into_iter().zip([3.1, 4.1, 5.1]) {
            assert!((seconds - wanted).abs() < 0.001, "{seconds} for {wanted}");
        }
    }

    #[test]
    fn orbit_kinematics_supports_ccw_acceleration_and_cw_radius_expansion() {
        // Counter-clockwise acceleration: v0=0.2, a=0.75, vmax=1.0 -> ramp finishes at 1.0667s.
        let ccw = OrbitParams {
            full_radius: 460.0,
            v0: 0.2,
            accel: Some(0.75),
            vmax: Some(1.0),
            ccw: true,
            expand: None,
        };
        let (r0, p0, y0) = orbit_kinematics(ccw, 0.0, 0.4);
        assert!((r0 - 460.0).abs() < 1e-4);
        let expected_p0 = 0.2 * 0.4 + 0.5 * 0.75 * 0.16;
        assert!((p0 - expected_p0).abs() < 1e-4);
        assert!((y0 - (p0 + core::f32::consts::FRAC_PI_2)).abs() < 1e-4);

        let (_, p1, _) = orbit_kinematics(ccw, 0.0, 2.0);
        assert!(p1 > p0, "CCW phase increases with time: {p0} -> {p1}");

        // Clockwise with outward radius expansion over 0.56s.
        let cw = OrbitParams {
            full_radius: 250.0,
            v0: 2.18,
            accel: None,
            vmax: None,
            ccw: false,
            expand: Some(0.56),
        };
        let (re, pe, ye) = orbit_kinematics(cw, 0.0, 0.28);
        assert!((re - 125.0).abs() < 1e-3, "half-expanded radius={re}");
        assert!(pe < 0.0, "CW phase decreases: {pe}");
        assert!((ye - (pe - core::f32::consts::FRAC_PI_2)).abs() < 1e-4);
        let (rf, _, _) = orbit_kinematics(cw, 0.0, 1.0);
        assert!((rf - 250.0).abs() < 1e-3, "full radius={rf}");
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
                    speed: Amount::Value("speed_initial".to_owned()),
                    accel: Some(Amount::Value("acceleration".to_owned())),
                    max_speed: Some(Amount::Value("speed_max".to_owned())),
                    ccw: true,
                    expand: None,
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
                source: Source::Ahead(Ahead {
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
    fn explicit_caster_or_ahead_origin_survives_withheld_point() {
        let fissure = cue_with(
            Trigger::Cast,
            "earthshaker_fissure",
            vec![CuePoint {
                index: 0,
                source: Source::Ahead(Ahead {
                    from_point: false,
                    distance: Amount::Number(64.0),
                    aside: Amount::Number(0.0),
                    lift: 0.0,
                }),
            }],
        );
        let tornado = cue_with(
            Trigger::Cast,
            "invoker_tornado",
            vec![
                point_cp(0, Who::Caster),
                CuePoint {
                    index: 1,
                    source: Source::Velocity(Amount::Value("travel_speed".to_owned())),
                },
            ],
        );
        let blink = cue_with(Trigger::Cast, "item_blink", vec![point_cp(0, Who::Caster)]);
        let withheld = Parties {
            caster: Some(EntityId::new(1, 0)),
            ..Parties::default()
        };
        assert!(!lacks_withheld_point(
            &fissure,
            AbilityId::from_key("earthshaker_fissure").map(Inflictor::Ability),
            &withheld,
        ));
        assert!(!lacks_withheld_point(
            &tornado,
            AbilityId::from_key("invoker_tornado").map(Inflictor::Ability),
            &withheld,
        ));
        assert!(!lacks_withheld_point(
            &blink,
            dotaoss_core::item_by_key("item_blink").map(Inflictor::Item),
            &withheld,
        ));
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

    #[test]
    fn reality_rift_cp2_pulls_from_target_toward_caster_and_clamps_at_caster() {
        // Long range: dist=750, pull=450 -> 450u from target toward caster (= 300u from caster).
        let caster = FxVec3::new(0.0, 0.0, 128.0);
        let far_target = FxVec3::new(750.0, 0.0, 128.0);
        let (place, _) = anchored_ahead(far_target, Some(caster), FxVec3::X, -450.0, 0.0);
        assert!(
            (place.x - 300.0).abs() < 1e-3 && place.y.abs() < 1e-3,
            "expected long-range rift at (300, 0), got {place:?}"
        );

        // Short range: dist=400, pull=450 -> clamped at caster (0, 0), zero overshoot behind caster.
        let near_target = FxVec3::new(400.0, 0.0, 128.0);
        let (clamped, _) = anchored_ahead(near_target, Some(caster), FxVec3::X, -450.0, 0.0);
        assert!(
            clamped.x.abs() < 1e-3 && clamped.y.abs() < 1e-3,
            "expected short-range rift clamped at caster (0, 0), got {clamped:?}"
        );

        // Diagonal: caster=(100, 200), target=(400, 600) (dist=500, dir=(0.6, 0.8)), pull=350 -> (190, 320).
        let diag_caster = FxVec3::new(100.0, 200.0, 128.0);
        let diag_target = FxVec3::new(400.0, 600.0, 128.0);
        let (diag, _) = anchored_ahead(diag_target, Some(diag_caster), FxVec3::X, -350.0, 0.0);
        assert!(
            (diag.x - 190.0).abs() < 1e-3 && (diag.y - 320.0).abs() < 1e-3,
            "expected diagonal rift at (190, 320), got {diag:?}"
        );

        // Unit-targeted Reality Rift cast cue survives without ground `point` when `target` is known,
        // and aborts cleanly when both `point` and `target` are withheld.
        let rift_cue = cue_with(
            Trigger::Cast,
            "chaos_knight_reality_rift",
            vec![
                CuePoint {
                    index: 0,
                    source: Source::Place(Place {
                        who: Who::Caster,
                        spot: Spot::Origin,
                        follows: false,
                        lift: 0.0,
                    }),
                },
                CuePoint {
                    index: 1,
                    source: Source::Place(Place {
                        who: Who::Target,
                        spot: Spot::Origin,
                        follows: false,
                        lift: 0.0,
                    }),
                },
                CuePoint {
                    index: 2,
                    source: Source::Ahead(Ahead {
                        from_point: true,
                        distance: Amount::Scaled(Scaled {
                            name: "pull_distance".to_owned(),
                            factor: -1.0,
                        }),
                        aside: Amount::Number(0.0),
                        lift: 0.0,
                    }),
                },
            ],
        );
        let rift_of = AbilityId::from_key("chaos_knight_reality_rift").map(Inflictor::Ability);
        let unit_aimed = Parties {
            caster: Some(EntityId::new(1, 0)),
            target: Some(EntityId::new(2, 0)),
            ..Parties::default()
        };
        assert!(!lacks_withheld_point(&rift_cue, rift_of, &unit_aimed));
        let withheld = Parties {
            caster: Some(EntityId::new(1, 0)),
            ..Parties::default()
        };
        assert!(lacks_withheld_point(&rift_cue, rift_of, &withheld));
    }

    #[test]
    fn put_at_left_branch_populates_model_cover_and_scale_at_pre_jump_origin() {
        use crate::cast::{AttachmentPose, Body};
        use gemdota_particles::{BonePose, CpuParticleSim, Hitbox, Hitboxes};

        let tree = crate::hydrate::synthetic_particle_tree(0, 16);
        assert!(tree.definition.covers_model(CpIndex::ORIGIN));

        let hitboxes = Hitboxes::new([(
            "default",
            Hitbox {
                bone: 0,
                min: FxVec3::new(-12.0, -12.0, 0.0),
                max: FxVec3::new(12.0, 12.0, 48.0),
            },
        )])
        .expect("hitboxes");
        let root_rotation = super::super::turn_about(FxVec3::Z, core::f32::consts::FRAC_PI_4);
        let landed_pose = AttachmentPose {
            position: FxVec3::new(500.0, 0.0, 128.0),
            rotation: root_rotation,
        };
        let body = Body {
            hitboxes,
            joints: Arc::from([BonePose::default()]),
            root: landed_pose,
        };
        let left = FxVec3::new(-300.0, 0.0, 128.0);
        let lift = FxVec3::Z * 10.0;
        let expected_origin = left + lift;
        let mut points = ControlPoints::default();
        put_unit_at(
            CpIndex::ORIGIN,
            landed_pose,
            lift,
            Some(left),
            Some(1.25),
            Some(body),
            &mut points,
        );
        points.complete();

        assert_eq!(points[CpIndex::ORIGIN].pos, expected_origin);
        assert_eq!(points[CpIndex::ORIGIN].object_scale, Some(1.25));
        assert!(
            points[CpIndex::ORIGIN].hitboxes.is_some(),
            "left branch must populate model hitboxes for CreateOnModel"
        );
        assert!(
            points.bone_transforms(CpIndex::ORIGIN).is_some(),
            "left branch must populate bone transforms for CreateOnModel"
        );

        // Verify C_INIT_CreateOnModel actually spawns particles at the pre-jump hitbox rather
        // than at the unit's landed position (x=500).
        let mut sim = CpuParticleSim::new(
            tree.definition,
            FxStart {
                at: GameTime::from_micros(0),
                id: FxEffectId::new(1).unwrap(),
                variation: 0,
                held: false,
            },
            &points,
        );
        sim.advance(GameTime::from_micros(33_333), &points)
            .expect("advance CreateOnModel");
        let spawned = sim.root().particles().pos();
        assert_eq!(spawned.len(), 16);
        for pos in spawned {
            assert!(
                (pos.x - left.x).abs() <= 20.0 && (pos.y - left.y).abs() <= 20.0,
                "expected particle near pre-jump origin {expected_origin:?}, got {pos:?}"
            );
        }
    }

    #[test]
    fn resolve_from_point_honors_caster_landed_for_debuff_immune_and_clamps_short_casts() {
        let caster = FxVec3::new(-300.0, 0.0, 128.0);
        let target = FxVec3::new(350.0, 0.0, 128.0);
        // Debuff-immune target (pull = 0): caster jumped onto target's origin.
        let (bkb_pos, _) =
            resolve_from_point(target, Some(caster), Some(target), FxVec3::X, -450.0, 0.0);
        assert!((bkb_pos - target).length() < 1e-3, "got {bkb_pos:?}");

        // Normal long pull: caster jumped to (-100, 0).
        let mid = FxVec3::new(-100.0, 0.0, 128.0);
        let (long_pos, _) =
            resolve_from_point(target, Some(caster), Some(mid), FxVec3::X, -450.0, 0.0);
        assert!((long_pos - mid).length() < 1e-3, "got {long_pos:?}");

        // Short-range non-immune cast (dist=300 < pull=450): caster stayed put (`landed=None`).
        let near_caster = FxVec3::new(50.0, 0.0, 128.0);
        let (short_pos, _) =
            resolve_from_point(target, Some(near_caster), None, FxVec3::X, -450.0, 0.0);
        assert!(
            (short_pos - near_caster).length() < 1e-3,
            "got {short_pos:?}"
        );
    }

    #[test]
    fn wall_ground_causes_key_by_zone_id_and_update_live_endpoints_without_restarting() {
        let ability = AbilityId::from_key("jakiro_macropyre").expect("macropyre");
        let start = Vec2::from_ints(1000, 2000);
        let end_east = Vec2::from_ints(2400, 2000);

        let cause_1 = Cause::Ground {
            id: 1,
            ability,
            radius: 250,
        };
        let cause_2 = Cause::Ground {
            id: 2,
            ability,
            radius: 250,
        };
        assert_ne!(
            cause_1, cause_2,
            "two ground zones with distinct ids must have distinct Cause::Ground keys"
        );

        let view = WorldView {
            ground_zones: vec![GroundZoneView {
                id: 1,
                inflictor: Inflictor::Ability(ability),
                team: dotaoss_proto::Team::Radiant,
                at: start,
                shape: dotaoss_proto::ZoneShape::Wall {
                    end: end_east,
                    half_width: 250,
                },
                host: None,
                remaining: Ticks::new(300),
                formation: Ticks::ZERO,
            }],
            ..WorldView::default()
        };
        assert!(cause_1.goes_on(&view));
        assert!(!cause_2.goes_on(&view));
        let mut hosted = view.clone();
        hosted.ground_zones[0].host = Some(EntityId::new(7, 0));
        assert!(
            !cause_1.goes_on(&hosted),
            "unit-hosted ground zones must not bind stationary ground cues"
        );

        let samples = wall_sample_points(
            FxVec3::new(1000.0, 2000.0, 128.0),
            FxVec3::new(2400.0, 2000.0, 128.0),
            250.0,
            |_| 128.0,
        );
        assert!(
            samples.len() >= 6,
            "1400u wall with 250u half-width must lay multiple points along at..end, got {}",
            samples.len()
        );
        assert!((samples[0] - FxVec3::new(1000.0, 2000.0, 128.0)).length() < 1e-3);
        assert!(
            (*samples.last().expect("end") - FxVec3::new(2400.0, 2000.0, 128.0)).length() < 1e-3
        );

        let mut two_point_wall = cue_with(
            Trigger::Ground,
            "jakiro_macropyre",
            vec![point_cp(0, Who::Point), point_cp(1, Who::Point)],
        );
        two_point_wall.until = Until::Zone;
        let one_point_ground = cue_with(
            Trigger::Ground,
            "jakiro_macropyre",
            vec![point_cp(0, Who::Point)],
        );
        assert!(cue_stretches_wall(&two_point_wall));
        assert!(!cue_stretches_wall(&one_point_ground));

        // Shifting a fog-clipped wall with stable zone.id = 7 must keep the exact same live
        // effect instance without restarting while smoothly updating CP0 (`at`) and CP1 (`end`).
        let mut stage = EffectStage::default();
        let entry = Arc::new(Entry {
            cue: two_point_wall,
            tree: crate::hydrate::synthetic_particle_tree(0, 4),
            of: Some(Inflictor::Ability(ability)),
            unit: None,
            number: 1,
            seed_key: 1,
        });
        stage
            .book
            .insert_test_entry(Trigger::Ground, Subject::Ability(ability), entry);

        let terrain = TerrainGrid::flat(dotaoss_proto::Fixed::from_int(128));
        let cast = crate::cast::Cast::default();
        let fog = crate::fog::FogGrid::new(1);
        let look = MapView {
            focus: Vec2::from_ints(1500, 2000),
            fog: &fog,
            bounds: None,
        };
        let combat_meta = BTreeMap::new();

        let rate = gemdota_engine::api::TickRate::new(30).expect("30 hz");
        let base_instant = gemdota_engine::api::Manual::instant(0);
        let mut app = gemdota_feed::synthetic::start_app(
            gemdota_feed::synthetic::SyntheticSession::recorded(
                rate,
                gemdota_engine::api::Perspective::Spectator,
                0,
                dotaoss_proto::Tick::new(10),
                dotaoss_proto::Tick::new(20),
            ),
            base_instant,
        );

        let mut run_frame = |stage: &mut EffectStage, tick: u32, zone: Option<(Vec2, Vec2)>| {
            let mut world = WorldView {
                tick: dotaoss_proto::Tick::new(tick),
                clock: dotaoss_proto::MatchClock {
                    game: tick as i32,
                    day: Ticks::new(tick),
                    ..dotaoss_proto::MatchClock::default()
                },
                ..WorldView::default()
            };
            if let Some((at, end)) = zone {
                world.ground_zones.push(GroundZoneView {
                    id: 7,
                    inflictor: Inflictor::Ability(ability),
                    team: dotaoss_proto::Team::Dire,
                    at,
                    shape: dotaoss_proto::ZoneShape::Wall {
                        end,
                        half_width: 250,
                    },
                    host: None,
                    remaining: Ticks::ZERO,
                    formation: Ticks::ZERO,
                });
            }
            let at = base_instant
                .after(gemdota_engine::api::Duration::from_nanos(
                    u64::from(tick.saturating_sub(10)) * 34_000_000,
                ))
                .expect("instant");
            gemdota_feed::synthetic::ingest_tick(&mut app, at, world, Vec::new(), |_| {})
                .expect("ingest tick");
            let frame = app.sample(at).expect("sample frame");
            assert_eq!(frame.header().tick, tick, "test must sample tick {tick}");
            let micros = i64::from(tick) * 33_333;
            let poses = crate::cast::ActorPoses::new(&cast, GameTime::from_micros(micros));
            let around = super::super::windup::Surroundings {
                frame: &frame,
                terrain: &terrain,
                poses: &poses,
            };
            let figures = Figures {
                around,
                combat_meta: &combat_meta,
            };
            stage.sync_lasting(figures, look, micros);
            for item in &mut stage.active {
                if let EffectBinding::Act(tie) = &mut item.binding {
                    let _ = tie.place(&mut item.points, figures, micros);
                }
            }
        };

        run_frame(
            &mut stage,
            10,
            Some((Vec2::from_ints(1000, 2000), Vec2::from_ints(1600, 2000))),
        );
        assert_eq!(stage.active.len(), 1);
        let first_id = stage.active[0].start.id;
        assert!(!stage.active[0].is_let_go());
        assert!((stage.active[0].points[CpIndex::ORIGIN].pos.x - 1000.0).abs() < 1e-2);
        assert!((stage.active[0].points[CpIndex::new(1).unwrap()].pos.x - 1600.0).abs() < 1e-2);

        // Shift visible wall endpoints across ticks 11..12 with the same zone.id = 7.
        run_frame(
            &mut stage,
            11,
            Some((Vec2::from_ints(1200, 2000), Vec2::from_ints(2000, 2000))),
        );
        assert_eq!(
            stage.active.len(),
            1,
            "shifting wall with stable zone.id must not spawn a duplicate effect"
        );
        assert_eq!(
            stage.active[0].start.id, first_id,
            "shifting wall with stable zone.id must keep the exact same live FxEffectId"
        );
        assert!(
            !stage.active[0].is_let_go(),
            "shifting wall with stable zone.id must not let go of its live effect"
        );
        assert!((stage.active[0].points[CpIndex::ORIGIN].pos.x - 1200.0).abs() < 1e-2);
        assert!((stage.active[0].points[CpIndex::new(1).unwrap()].pos.x - 2000.0).abs() < 1e-2);

        // Remove wall on tick 13 -> effect ends cleanly.
        run_frame(&mut stage, 13, None);
        assert!(
            stage.active[0].is_let_go(),
            "removing the ground zone must let go of its live effect"
        );

        let at_the_centre = (Vec2::ZERO, Vec2::from_ints(600, 0));
        run_frame(&mut stage, 14, Some(at_the_centre));
        let shown = stage.active.iter().filter(|item| !item.is_let_go());
        assert_eq!(
            shown.count(),
            1,
            "a zone at the centre of the map is shown like any other"
        );
    }

    #[test]
    fn ground_zone_fx_uses_caster_with_known_rank_for_burning_trail_duration() {
        let hammer = AbilityId::from_key("dawnbreaker_celestial_hammer").expect("hammer");
        let db = dotaoss_core::HEROES
            .iter()
            .find(|h| h.key.ends_with("_dawnbreaker"))
            .expect("dawnbreaker")
            .id;

        let make_unit = |id: EntityId, level: Option<u8>| dotaoss_proto::UnitView {
            id,
            kind: dotaoss_proto::UnitKind::Hero,
            team: dotaoss_proto::Team::Radiant,
            pos: Vec2::from_ints(1000, 2000),
            facing: dotaoss_proto::Angle::default(),
            hp: 1000,
            max_hp: 1000,
            mana: 500,
            max_mana: 500,
            move_speed: dotaoss_proto::Fixed::from_int(300),
            attack_damage: 50,
            attack_range: dotaoss_proto::Fixed::from_int(150),
            attack_time: dotaoss_proto::GameSpan::from_millis(1700),
            attack_point: dotaoss_proto::GameSpan::from_millis(300),
            attack_speed: dotaoss_proto::Fixed::from_int(100),
            armor: dotaoss_proto::Fixed::ZERO,
            magic_resist: dotaoss_proto::Fixed::ZERO,
            collision: dotaoss_proto::Fixed::from_int(24),
            bound: dotaoss_proto::Fixed::from_int(24),
            statuses: dotaoss_proto::StatusFlags::default(),
            attributes: dotaoss_proto::Attributes::default(),
            primary: None,
            hero: Some(db),
            owner: None,
            level: 18,
            abilities: vec![dotaoss_proto::AbilityView {
                id: hammer,
                level,
                max_level: 4,
                aim: dotaoss_proto::Aim::Point,
                passive: false,
                on: false,
                own: None,
            }],
            items: Vec::new(),
            effects: Vec::new(),
            attack_damage_min: 50,
            attack_damage_max: 50,
            hp_regen: dotaoss_proto::Fixed::ZERO,
            mana_regen: dotaoss_proto::Fixed::ZERO,
            town_portal: None,
            neutral_creep: None,
            status_resist: dotaoss_proto::Fixed::ZERO,
            evasion: dotaoss_proto::Fixed::ZERO,
            seen_by: None,
            hit_health: None,
            vision_grant: None,
            gathering: None,
            lit_for: None,
            forced: None,
            creep_tier: None,
            neutral: None,
            is_illusion: false,
            barriers: Vec::new(),
            activity: dotaoss_proto::ActivityView::default(),
            summoned_by: None,
            template: None,
            objective_ready: None,
            action: None,
            host: None,
            look: 0,
            upgrades: dotaoss_proto::UnitUpgrades::default(),
            own: None,
        };

        let eval_cp2_x = |units: Vec<dotaoss_proto::UnitView>| -> f32 {
            let mut cue = cue_with(
                Trigger::Ground,
                "dawnbreaker_celestial_hammer",
                vec![
                    point_cp(0, Who::Point),
                    CuePoint {
                        index: 2,
                        source: Source::Numbers(gemdota_assets::Numbers {
                            x: Amount::Value("flare_debuff_duration".to_owned()),
                            y: Amount::Number(0.0),
                            z: Amount::Number(0.0),
                        }),
                    },
                ],
            );
            cue.until = Until::Zone;
            let mut stage = EffectStage::default();
            let entry = Arc::new(Entry {
                cue,
                tree: crate::hydrate::synthetic_particle_tree(0, 4),
                of: Some(Inflictor::Ability(hammer)),
                unit: None,
                number: 1,
                seed_key: 1,
            });
            stage
                .book
                .insert_test_entry(Trigger::Ground, Subject::Ability(hammer), entry);

            let terrain = TerrainGrid::flat(dotaoss_proto::Fixed::from_int(128));
            let cast = crate::cast::Cast::default();
            let fog = crate::fog::FogGrid::new(1);
            let look = MapView {
                focus: Vec2::from_ints(1000, 2000),
                fog: &fog,
                bounds: None,
            };
            let combat_meta = BTreeMap::new();
            let rate = gemdota_engine::api::TickRate::new(30).expect("30 hz");
            let base_instant = gemdota_engine::api::Manual::instant(0);
            let mut app = gemdota_feed::synthetic::start_app(
                gemdota_feed::synthetic::SyntheticSession::recorded(
                    rate,
                    gemdota_engine::api::Perspective::Spectator,
                    0,
                    dotaoss_proto::Tick::new(10),
                    dotaoss_proto::Tick::new(12),
                ),
                base_instant,
            );
            let world = WorldView {
                tick: dotaoss_proto::Tick::new(10),
                clock: dotaoss_proto::MatchClock {
                    game: 10,
                    day: Ticks::new(10),
                    ..dotaoss_proto::MatchClock::default()
                },
                units,
                ground_zones: vec![GroundZoneView {
                    id: 9,
                    inflictor: Inflictor::Ability(hammer),
                    team: dotaoss_proto::Team::Radiant,
                    at: Vec2::from_ints(1000, 2000),
                    shape: dotaoss_proto::ZoneShape::Circle { radius: 200 },
                    host: None,
                    remaining: Ticks::new(120),
                    formation: Ticks::ZERO,
                }],
                ..WorldView::default()
            };
            gemdota_feed::synthetic::ingest_tick(&mut app, base_instant, world, Vec::new(), |_| {})
                .expect("ingest");
            let frame = app.sample(base_instant).expect("frame");
            let micros = 10 * 33_333;
            let poses = crate::cast::ActorPoses::new(&cast, GameTime::from_micros(micros));
            let around = super::super::windup::Surroundings {
                frame: &frame,
                terrain: &terrain,
                poses: &poses,
            };
            let figures = Figures {
                around,
                combat_meta: &combat_meta,
            };
            stage.sync_lasting(figures, look, micros);
            for item in &mut stage.active {
                if let EffectBinding::Act(tie) = &mut item.binding {
                    let _ = tie.place(&mut item.points, figures, micros);
                }
            }
            assert_eq!(stage.active.len(), 1);
            stage.active[0].points[CpIndex::new(2).unwrap()].pos.x
        };

        // Hidden-rank teammate first, rank-4 caster second -> must prefer known rank (4.0 s).
        let with_ranked_caster = eval_cp2_x(vec![
            make_unit(EntityId::new(1, 1), None),
            make_unit(EntityId::new(2, 1), Some(4)),
        ]);
        assert!(
            (with_ranked_caster - 4.0).abs() < 1e-4,
            "got {with_ranked_caster}"
        );

        // Without any known rank, falls back to rank 1 (2.5 s).
        let without_rank = eval_cp2_x(vec![make_unit(EntityId::new(1, 1), None)]);
        assert!((without_rank - 2.5).abs() < 1e-4, "got {without_rank}");
    }
}
