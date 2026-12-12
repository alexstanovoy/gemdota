//! Activity resolution works exclusively on ASEQ activity rows and active modifier ids.
use crate::{DrawKey, Purpose, SequenceGraph, SequenceId};
use heatel::anim::ActivityEntry;
use std::num::NonZeroU64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivityId(usize);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModifierId(usize);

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
    rows: Vec<(String, Vec<Variant>)>,
    modifiers: Vec<String>,
}

impl Activities {
    pub fn insert(
        &mut self,
        sequence: SequenceId,
        entries: &[ActivityEntry],
    ) -> Result<(), String> {
        let mut current: Option<&mut Variant> = None;
        for entry in entries {
            if entry.is_activity() {
                let index = self
                    .rows
                    .iter()
                    .position(|(name, _)| name == &entry.name)
                    .unwrap_or_else(|| {
                        self.rows.push((entry.name.clone(), Vec::new()));
                        self.rows.len() - 1
                    });
                let variants = &mut self.rows[index].1;
                variants.push(Variant {
                    sequence,
                    weight: u32::try_from(entry.weight)
                        .map_err(|_| format!("invalid activity weight on {}", entry.name))?,
                    required: Vec::new(),
                });
                current = variants.last_mut();
            } else if let Some(row) = &mut current {
                let id = ModifierId(
                    self.modifiers
                        .iter()
                        .position(|name| name == &entry.name)
                        .unwrap_or_else(|| {
                            self.modifiers.push(entry.name.clone());
                            self.modifiers.len() - 1
                        }),
                );
                // Repeated cosmetic tags count once.
                if !row.required.contains(&id) {
                    row.required.push(id);
                }
            }
        }
        Ok(())
    }
}

impl SequenceGraph {
    pub fn activity(&self, name: &str) -> Option<ActivityId> {
        self.activities
            .rows
            .iter()
            .position(|(n, _)| n == name)
            .map(ActivityId)
    }

    pub fn modifier(&self, name: &str) -> Option<ModifierId> {
        self.activities
            .modifiers
            .iter()
            .position(|n| n == name)
            .map(ModifierId)
    }

    pub fn variants(&self, activity: ActivityId) -> Option<&[Variant]> {
        self.activities
            .rows
            .get(activity.0)
            .map(|(_, v)| v.as_slice())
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
