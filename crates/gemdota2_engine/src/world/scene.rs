//! Publish a contiguous stream at record rate. A reader losing a predecessor
//! rebuilds from the oldest retained cut so the delayed bracket still exists.
use super::{Record, World};
use alloc::vec::Vec;
use dotaoss_proto::{EntityId, Team, UnitView};
use gemdota2_gpu_types::{FrameHeader, Instance, InstanceKey, SceneChange, TemplateId, Transform};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Scope {
    pub match_id: u64,
    pub viewer: Option<Team>,
    pub epoch: u64,
}

/// The view and time mapping agree on one immutable cut. Present it only
/// at its delayed tick and apply all later visibility revocations immediately.
pub struct SceneBatch<'a> {
    playout: Option<crate::api::PlayoutMap>,
    baseline: bool,
    cut: FrameHeader,
    game_tick: i64,
    changes: &'a [SceneChange],
}

impl SceneBatch<'_> {
    pub fn playout(&self) -> crate::api::PlayoutMap {
        self.playout
            .expect("live scene batches always carry a transport playout map")
    }
    pub fn live_playout(&self) -> Option<crate::api::PlayoutMap> {
        self.playout
    }
    pub fn baseline(&self) -> bool {
        self.baseline
    }
    pub fn cut(&self) -> FrameHeader {
        self.cut
    }
    pub fn game_tick(&self) -> i64 {
        self.game_tick
    }
    pub fn changes(&self) -> &[SceneChange] {
        self.changes
    }
}

#[derive(Default)]
pub struct SceneReader {
    last: Option<(Scope, u64)>,
    changes: Vec<SceneChange>,
}

impl SceneReader {
    /// Ask for a complete replacement on device loss or downstream overflow.
    pub fn invalidate(&mut self) {
        self.last = None;
    }

    pub fn next(&mut self, world: &World) -> Option<SceneBatch<'_>> {
        let first = world.records.front()?;
        let previous = self.last.and_then(|(scope, last)| {
            if scope != world.scope {
                return None;
            }
            let offset = usize::try_from(last.checked_sub(first.sequence)?).ok()?;
            world.records.get(offset).map(|record| (offset, record))
        });
        let index = previous.map_or(0, |(index, _)| index + 1);
        let current = world.records.get(index)?;
        self.changes.clear();
        let before = previous.map(|(_, record)| record);
        write_changes(before, current, &mut self.changes);
        self.last = Some((world.scope, current.sequence));
        Some(SceneBatch {
            playout: current.playout,
            baseline: before.is_none(),
            cut: FrameHeader {
                epoch: world.scope.epoch,
                sequence: current.sequence,
                tick: current.view.tick.index(),
                fraction: 0,
            },
            game_tick: i64::from(current.view.game_tick().index()) - i64::from(world.pregame),
            changes: &self.changes,
        })
    }
}

pub(super) fn key(id: EntityId) -> InstanceKey {
    InstanceKey {
        slot: id.index(),
        generation: id.generation(),
    }
}

pub(super) fn transform(unit: &UnitView) -> Transform {
    Transform {
        xy: [unit.pos.x.raw, unit.pos.y.raw],
        facing: unit.facing.brads,
    }
}

fn instance(unit: &UnitView, record: &Record) -> Instance {
    Instance {
        key: key(unit.id),
        template: unit.template.map(|id| TemplateId(id.0)),
        transform: transform(unit),
        discontinuity: record.jumps.contains(&unit.id),
    }
}

fn write_changes(previous: Option<&Record>, current: &Record, out: &mut Vec<SceneChange>) {
    let mut old = previous
        .into_iter()
        .flat_map(|record| record.view.units.iter())
        .peekable();
    for unit in &current.view.units {
        while let Some(left) = old.next_if(|left| left.id < unit.id) {
            out.push(SceneChange::Revoke(key(left.id)));
        }
        let new = instance(unit, current);
        if let Some(prior) = old.next_if(|left| left.id == unit.id) {
            if new.discontinuity
                || transform(prior) != new.transform
                || prior.template != unit.template
            {
                out.push(SceneChange::Update(new));
            }
        } else {
            out.push(SceneChange::Spawn(new));
        }
    }
    out.extend(old.map(|left| SceneChange::Revoke(key(left.id))));
}
