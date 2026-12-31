//! What units have just done and what has just come over them, kept for as long as their bodies show
//! it. A jump in a recording takes in what led up to the tick it goes to, so whoever looks at a moment
//! from there sees the same as who has watched it come.
use alloc::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    vec::Vec,
};
use dotaoss_proto::{
    CooldownView, EffectId, EffectView, EntityId, EventKind, Inflictor, TickRate, UnitView,
    WorldView,
};
use gemdota_gpu_types::Transform;

mod news;
use news::News;

/// How long one is kept, in microseconds: no longer than what a jump takes in.
const KEPT_MICROS: i64 = 2_000_000;
/// More than a fight of ten heroes with their summons gives in that time. The oldest give way.
const MAX_MOMENTS: usize = 1_024;

/// What has just happened to a unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moment {
    /// Its spell or its item took effect.
    Cast(Inflictor),
    /// It wound up for this, which then took effect. When is the start of that.
    WoundUp(Inflictor),
    /// It gave up winding up for this.
    BrokeOff(Inflictor),
    /// It is done channelling this.
    Channelled(Inflictor),
    /// It is where this has carried or sent it.
    Arrived(Inflictor),
    /// It was brought into being by this.
    Summoned(Inflictor),
    /// This has come over it, and has no clock to tell since when. It may be gone again.
    Gained(EffectId),
    /// This has left it.
    Lost(EffectId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    unit: EntityId,
    moment: Moment,
    at: i64,
    /// When it was told.
    told: i64,
}

impl Entry {
    fn is_kept(&self, now: i64) -> bool {
        (0..=KEPT_MICROS).contains(&now.saturating_sub(self.told))
    }
}

/// For how long a change of an effect is kept, in microseconds. A body takes half of that to its new
/// size, and sets out from the size at which another change had it.
const CHANGE_KEPT_MICROS: i64 = 5_000_000;
/// More than a fight of ten heroes with their summons gives in that time. The oldest give way.
const MAX_CHANGES: usize = 4_096;

/// How an effect on a unit has changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EffectChange {
    pub effect: EffectId,
    pub inflictor: Option<Inflictor>,
    pub caster: Option<EntityId>,
    /// How many were held before it and after it, zero for what is not counted. None for one that was
    /// not on the unit.
    pub before: Option<u32>,
    pub after: Option<u32>,
    /// Its clock when it was last seen on the unit.
    pub time: Option<CooldownView>,
}

impl EffectChange {
    fn between(before: Option<&EffectView>, after: Option<&EffectView>) -> Option<Self> {
        let known = after.or(before)?;
        let held = |worn: Option<&EffectView>| worn.map(|worn| worn.stacks.unwrap_or(0));
        let (before, after) = (held(before), held(after));
        (before != after).then_some(Self {
            effect: known.id,
            inflictor: known.inflictor,
            caster: known.caster,
            before,
            after,
            time: known.time,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Changed {
    unit: EntityId,
    change: EffectChange,
    at: i64,
}

impl Changed {
    fn is_kept(&self, now: i64) -> bool {
        (0..=CHANGE_KEPT_MICROS).contains(&now.saturating_sub(self.at))
    }
}

/// A ball rolls for twenty seconds at the most, and all else that is held up may stay there.
const MAX_WAY: usize = 1_024;

/// Many frames hold on to what was known on their tick, so neither part is copied but to change it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Moments {
    log: Arc<Log>,
    /// Where each unit that is held up over the ground has been since it was all the way up.
    ways: Arc<BTreeMap<EntityId, Arc<Vec<Transform>>>>,
}

/// In the order it came in.
#[derive(Clone, Debug, Default)]
struct Log {
    acts: VecDeque<Entry>,
    changes: VecDeque<Changed>,
}

impl Moments {
    /// What has just happened to `unit` and when, the oldest first.
    pub fn of(&self, unit: EntityId) -> impl Iterator<Item = (Moment, i64)> + '_ {
        let own = self.log.acts.iter().filter(move |entry| entry.unit == unit);
        own.map(|entry| (entry.moment, entry.at))
    }

    /// How the effects on units have just changed and when, the oldest first.
    pub fn changes(&self) -> impl Iterator<Item = (EntityId, EffectChange, i64)> + '_ {
        let told = self.log.changes.iter();
        told.map(|told| (told.unit, told.change, told.at))
    }

    /// Where `unit` has been since it was held up all the way over the ground.
    pub fn way(&self, unit: EntityId) -> &[Transform] {
        self.ways.get(&unit).map_or(&[], |way| way)
    }

    /// Take in the tick at `now` that shows `view`, after the one that showed `before`.
    pub fn record(
        &mut self,
        before: Option<&WorldView>,
        view: &WorldView,
        events: &[EventKind],
        now: i64,
        rate: TickRate,
    ) {
        let news = News::read(&self.log, (before, view), events, now, rate);
        if self.is_changed_by(&news, now) {
            Arc::make_mut(&mut self.log).take(news, now);
        }
    }

    /// Whether there is anything to add at `now` or to leave out. On most ticks there is not.
    fn is_changed_by(&self, news: &News, now: i64) -> bool {
        let Log { acts, changes } = &*self.log;
        !news.is_empty()
            || !acts.iter().all(|entry| entry.is_kept(now))
            || !changes.iter().all(|told| told.is_kept(now))
    }

    /// Take in where the units are that `is_up` finds held up all the way.
    pub fn follow(&mut self, view: &WorldView, is_up: impl Fn(&UnitView) -> bool) {
        let up: Vec<_> = view.units.iter().filter(|unit| is_up(unit)).collect();
        let stays = |unit: &&UnitView| {
            let last = self.ways.get(&unit.id).and_then(|way| way.last());
            last.is_some_and(|last| last.xy == place(unit))
        };
        if up.len() == self.ways.len() && up.iter().all(stays) {
            return;
        }
        let ways = Arc::make_mut(&mut self.ways);
        ways.retain(|id, _| up.iter().any(|unit| unit.id == *id));
        for unit in up {
            let way = ways.entry(unit.id).or_default();
            if way.last().is_none_or(|last| last.xy != place(unit)) {
                lead_on(Arc::make_mut(way), unit);
            }
        }
    }
}

fn place(unit: &UnitView) -> [i32; 2] {
    [unit.pos.x.raw, unit.pos.y.raw]
}

/// Add where `unit` is to its way. Of one without an end every other spot goes now and then, and the
/// rest still tells where it began and how it went, the longer ago the less closely.
fn lead_on(way: &mut Vec<Transform>, unit: &UnitView) {
    if way.len() == MAX_WAY {
        let mut stays = false;
        way.retain(|_| {
            stays = !stays;
            stays
        });
    }
    way.push(Transform {
        xy: place(unit),
        facing: unit.facing.brads,
    });
}

impl Log {
    fn take(&mut self, news: News, now: i64) {
        self.acts.retain(|entry| entry.is_kept(now));
        self.changes
            .retain(|told| told.is_kept(now) && !news.arrived.contains(&told.unit));
        for entry in news.acts {
            if self.acts.len() == MAX_MOMENTS {
                self.acts.pop_front();
            }
            self.acts.push_back(entry);
        }
        for told in news.changes {
            if self.changes.len() == MAX_CHANGES {
                self.changes.pop_front();
            }
            self.changes.push_back(told);
        }
    }
}

#[cfg(all(test, feature = "snapshot"))]
mod tests;
