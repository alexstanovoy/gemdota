//! Periodic cue re-emission (`Cue.repeat`) for multi-wave and channeled artillery effects.

use super::{
    Cause, EffectStage, MAX_PENDING_REPEATS, MIN_REPEAT_STEP_MICROS, MOST_MISSED_MICROS, Parties,
    amount_of, in_micros, lacks_withheld_point,
};
use crate::effects::book::Entry;
use gemdota2_assets::Amount;
use std::sync::Arc;

/// Periodic re-emission schedule queued by `Cue.repeat`.
#[derive(Clone, Debug)]
pub(in crate::effects) struct PendingRepeat {
    pub(super) entry: Arc<Entry>,
    pub(super) parties: Parties,
    pub(super) cause: Option<Cause>,
    pub(super) next_at: i64,
    pub(super) step_micros: i64,
    pub(super) remaining: Option<u32>,
    pub(super) emitted: u32,
}

impl EffectStage {
    pub(super) fn schedule_repeat(
        &mut self,
        entry: Arc<Entry>,
        parties: Parties,
        cause: Option<Cause>,
        [began, now]: [i64; 2],
    ) {
        let Some(repeat) = &entry.cue.repeat else {
            return;
        };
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
        self.spawn_cue_instance(Arc::clone(&entry), parties, cause, [began, now], true, 0);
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
    }

    /// Emits due periodic re-emissions scheduled by `Cue.repeat`, cancelling any whose owning cause
    /// has ended. Only channeled or buff-owned repeats re-read the caster's live aim; fixed ground
    /// casts preserve their original cast point even if cast again elsewhere.
    pub(in crate::effects) fn sync_repeats(&mut self, game_micros: i64) {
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
                if matches!(
                    rep.cause,
                    Some(Cause::Channelling { .. } | Cause::Worn { .. })
                ) && let (Some(caster), Some(of)) = (parties.caster, rep.entry.of)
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
                false,
                item.seq,
            );
        }
    }
}
