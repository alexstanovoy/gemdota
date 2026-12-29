//! Wall-segment spread (`Cue.spread`) and cast-time area target fan-out (`Cue.fan_out`).

use super::{CpIndex, EffectBinding, EffectStage, FxVec3, MAX_SPREAD_POINTS, Parties, amount_of};
use crate::effects::{book::Entry, missile::Figures};
use dotaoss_proto::{AbilityId, EntityId, Inflictor, UnitKind};
use std::sync::Arc;

/// Most enemies targeted by a single cast-time `Cue.fan_out`.
const MAX_FAN_OUT_TARGETS: usize = 32;

/// Wall-spread emission queued by `Cue.spread` until newly cast walls are placed this frame.
#[derive(Clone, Debug)]
pub(in crate::effects) struct PendingSpread {
    pub(super) entry: Arc<Entry>,
    pub(super) parties: Parties,
    pub(super) began: i64,
    pub(super) now: i64,
}

/// Area target fan-out emission queued by `Cue.fan_out` until the frame's visible units are ready.
#[derive(Clone, Debug)]
pub(in crate::effects) struct PendingFanOut {
    pub(super) entry: Arc<Entry>,
    pub(super) parties: Parties,
    pub(super) began: i64,
    pub(super) now: i64,
}

impl EffectStage {
    /// Resolves queued `Cue.spread` emissions along any active placed wall effects of the same
    /// caster.
    pub(in crate::effects) fn drain_spreads(&mut self, figures: Figures<'_>, micros: i64) {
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
                        true,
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

    /// Resolves queued `Cue.fan_out` emissions across visible living enemies within the configured
    /// radius of the cast origin (or the nearest such enemy when `fan_out.nearest` is true).
    pub(in crate::effects) fn drain_fan_outs(&mut self, figures: Figures<'_>, micros: i64) {
        if self.pending_fan_outs.is_empty() {
            return;
        }
        let pending = std::mem::take(&mut self.pending_fan_outs);
        for PendingFanOut {
            entry,
            parties,
            began,
            now,
        } in pending
        {
            let Some(fan_out) = &entry.cue.fan_out else {
                continue;
            };
            let Some(caster_unit) = figures.unit(parties.caster) else {
                continue;
            };
            let Some(radius) = amount_of(&fan_out.radius, entry.of, &parties) else {
                continue;
            };
            if radius <= 0.0 || !radius.is_finite() {
                continue;
            }
            let origin = parties.point.unwrap_or_else(|| {
                FxVec3::new(caster_unit.pos.x.to_f32(), caster_unit.pos.y.to_f32(), 0.0)
            });
            let r_sq = radius * radius;
            let mut candidates: Vec<(f32, EntityId)> = figures
                .around
                .frame
                .units()
                .filter_map(|sample| {
                    let u = sample.observation();
                    if u.hp <= 0
                        || u.team == caster_unit.team
                        || matches!(
                            u.kind,
                            UnitKind::Tower
                                | UnitKind::Barracks
                                | UnitKind::Ancient
                                | UnitKind::Fountain
                                | UnitKind::Filler
                                | UnitKind::Outpost
                                | UnitKind::Watcher
                                | UnitKind::Ward
                                | UnitKind::Courier
                        )
                    {
                        return None;
                    }
                    let dx = u.pos.x.to_f32() - origin.x;
                    let dy = u.pos.y.to_f32() - origin.y;
                    let d_sq = dx * dx + dy * dy;
                    (d_sq <= r_sq).then_some((d_sq, u.id))
                })
                .collect();
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            if fan_out.nearest {
                candidates.truncate(1);
            } else {
                candidates.truncate(MAX_FAN_OUT_TARGETS);
            }
            for (idx, (_, target_id)) in candidates.into_iter().enumerate() {
                let before_len = self.active.len();
                self.spawn_cue_instance(
                    Arc::clone(&entry),
                    Parties {
                        target: Some(target_id),
                        foes: true,
                        ..parties
                    },
                    None,
                    [began, now],
                    true,
                    (idx as u32) + 1,
                );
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
