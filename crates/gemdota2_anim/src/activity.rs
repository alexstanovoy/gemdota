//! Activity resolution works exclusively on ASEQ activity rows and active modifier ids.
use crate::{DecodeError, DrawKey, Purpose, SequenceGraph, SequenceId};
use heatel::anim::ActivityEntry;
use std::{collections::BTreeMap, num::NonZeroU64};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityId(usize);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModifierId(pub(crate) usize);

#[derive(Debug)]
pub struct Variant {
    pub sequence: SequenceId,
    pub weight: u32,
    pub required: Vec<ModifierId>,
}

impl Variant {
    fn rank(&self, active: &[ModifierId]) -> Option<(usize, u64)> {
        if self.weight == 0 {
            return None;
        }
        let mut priority = 0;
        for modifier in &self.required {
            let position = active.iter().position(|m| m == modifier)?;
            priority |= 1_u64 << (63 - position);
        }
        Some((self.required.len(), priority))
    }
}

#[derive(Default)]
pub(crate) struct Activities {
    names: BTreeMap<String, ActivityId>,
    rows: Vec<Vec<Variant>>,
    modifiers: BTreeMap<String, ModifierId>,
}

impl Activities {
    pub fn insert(
        &mut self,
        sequence: SequenceId,
        entries: &[ActivityEntry],
    ) -> Result<(), DecodeError> {
        let mut current: Option<&mut Variant> = None;
        for entry in entries {
            if entry.is_activity() {
                let id = *self.names.entry(entry.name.clone()).or_insert_with(|| {
                    let id = ActivityId(self.rows.len());
                    self.rows.push(Vec::new());
                    id
                });
                let variants = &mut self.rows[id.0];
                variants.push(Variant {
                    sequence,
                    weight: u32::try_from(entry.weight).map_err(|_| {
                        DecodeError::InvalidValue(format!(
                            "invalid activity weight on {}",
                            entry.name
                        ))
                    })?,
                    required: Vec::new(),
                });
                current = variants.last_mut();
            } else if let Some(row) = &mut current {
                let next = ModifierId(self.modifiers.len());
                let id = *self.modifiers.entry(entry.name.clone()).or_insert(next);
                // Repeated cosmetic tags count once.
                if !row.required.contains(&id) {
                    if row.required.len() == 64 {
                        return Err(DecodeError::BudgetExceeded(
                            "activity has too many required modifiers",
                        ));
                    }
                    row.required.push(id);
                }
            }
        }
        Ok(())
    }
}

/// Resting portrait activities that always loop continuously whenever held.
const PORTRAIT_LOOP_ACTIVITIES: [&str; 2] = ["ACT_DOTA_CAPTURE", "ACT_DOTA_LOADOUT"];

/// Resting activities (portraits + world idle) whose single-sequence playback must loop
/// continuously even when a Source 2 `.vmdl`/`.vseq` clip omits the looping flag.
const RESTING_LOOP_ACTIVITIES: [&str; 3] =
    ["ACT_DOTA_CAPTURE", "ACT_DOTA_LOADOUT", "ACT_DOTA_IDLE"];

impl SequenceGraph {
    /// Names in lexical order with model-local handles. Variant order remains ASEQ order.
    pub fn activities(&self) -> impl Iterator<Item = (&str, ActivityId)> {
        self.activities
            .names
            .iter()
            .map(|(n, &id)| (n.as_str(), id))
    }

    pub fn activity(&self, name: &str) -> Option<ActivityId> {
        self.activities.names.get(name).copied()
    }

    /// Whether `activity` should force-loop when started via `Selection::Activity`:
    /// - `ACT_DOTA_CAPTURE` and `ACT_DOTA_LOADOUT` always loop.
    /// - `ACT_DOTA_IDLE` force-loops when none of its active candidates are authored looping
    ///   (preserving authored non-looping weighted rare-idle variants when a looping primary
    ///   idle exists for `Animator::vary` to return to).
    #[must_use]
    pub fn should_force_loop_activity(&self, activity: ActivityId, active: &[ModifierId]) -> bool {
        if PORTRAIT_LOOP_ACTIVITIES
            .iter()
            .any(|name| self.activity(name) == Some(activity))
        {
            return true;
        }
        if self.activity("ACT_DOTA_IDLE") == Some(activity) {
            return self.candidates(activity, active).is_some_and(|mut cands| {
                !cands.any(|v| {
                    self.sequence(v.sequence)
                        .is_some_and(|seq| seq.flags.looping)
                })
            });
        }
        false
    }

    /// Whether `sequence` is bound to any resting portrait or idle activity that must loop
    /// when played directly as a named resting clip (`Selection::Named` + `Phase::Rest`).
    #[must_use]
    pub fn is_resting_loop_sequence(&self, sequence: SequenceId) -> bool {
        RESTING_LOOP_ACTIVITIES.iter().any(|name| {
            self.activity(name)
                .and_then(|act| self.variants(act))
                .is_some_and(|variants| variants.iter().any(|v| v.sequence == sequence))
        })
    }

    pub fn modifier(&self, name: &str) -> Option<ModifierId> {
        self.activities.modifiers.get(name).copied()
    }

    pub fn variants(&self, activity: ActivityId) -> Option<&[Variant]> {
        self.activities.rows.get(activity.0).map(Vec::as_slice)
    }

    /// Most required tags wins, then earliest active tag in caller priority order.
    /// Tied rows retain model order. The priority bitset accepts up to 64 active tags.
    pub fn candidates<'a>(
        &'a self,
        activity: ActivityId,
        active: &'a [ModifierId],
    ) -> Option<impl Iterator<Item = &'a Variant> + Clone> {
        if active.len() > 64 {
            return None;
        }
        let variants = self.variants(activity)?;
        let best = variants.iter().filter_map(|v| v.rank(active)).max()?;
        Some(
            variants
                .iter()
                .filter(move |v| v.rank(active) == Some(best)),
        )
    }

    pub fn select(
        &self,
        activity: ActivityId,
        active: &[ModifierId],
        key: DrawKey,
    ) -> Option<SequenceId> {
        let mut candidates = self.candidates(activity, active)?;
        let first = candidates.next()?;
        let rest: u64 = candidates.clone().map(|v| u64::from(v.weight)).sum();
        if rest == 0 {
            return Some(first.sequence);
        }
        let total = NonZeroU64::new(u64::from(first.weight) + rest)?;
        let mut ticket = key.bucket(Purpose::VARIANT, total);
        for candidate in std::iter::once(first).chain(candidates) {
            let weight = u64::from(candidate.weight);
            if ticket < weight {
                return Some(candidate.sequence);
            }
            ticket -= weight;
        }
        None
    }
}
