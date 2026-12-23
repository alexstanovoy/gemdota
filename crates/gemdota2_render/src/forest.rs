//! The trees of a world. Each has a slot standing and another as the stump it leaves, one of which
//! is shown, so to fell one costs two slots written and no draw more.
use crate::{Renderer, upload::static_slot};
use gemdota2_assets::{StaticPropInstance, TreeSpot};
use gemdota2_draw::Forest;
use std::{cmp::Ordering, ops::Range};

/// Most trees put up during a match that are shown at once.
pub(crate) const PLANTED_TREES: usize = 512;

/// Where the trees of an admitted world are among the slots, and how they are shown now.
#[derive(Clone, Debug, Default)]
pub struct ForestSlots {
    /// Of every tree group, by its place in the world. Empty where its assets could not be bound.
    pub(crate) standing: Vec<Range<u32>>,
    pub(crate) stumps: Vec<Range<u32>>,
    pub(crate) planted: Range<u32>,
    shown: Forest,
}

impl ForestSlots {
    pub(crate) fn new(groups: usize) -> Self {
        Self {
            standing: vec![0..0; groups],
            stumps: vec![0..0; groups],
            ..Self::default()
        }
    }

    /// The trees as the last frame had them.
    #[must_use]
    pub fn shown(&self) -> &Forest {
        &self.shown
    }

    fn slot(of: &[Range<u32>], spot: TreeSpot) -> Option<u32> {
        let slots = of.get(spot.group as usize)?.clone();
        slots.into_iter().nth(spot.tree as usize)
    }
}

impl Renderer {
    /// Shows the trees of the world as a frame has them. Returns how many of those put up during
    /// the match there was no room for.
    pub fn show_forest(&mut self, slots: &mut ForestSlots, forest: &Forest) -> usize {
        for (spot, is_felled) in changes(&slots.shown.felled, &forest.felled) {
            for (of, is_shown) in [(&slots.standing, !is_felled), (&slots.stumps, is_felled)] {
                if let Some(slot) = ForestSlots::slot(of, spot) {
                    self.state
                        .change_static_slot(slot, |slot| slot.live = u32::from(is_shown));
                }
            }
        }
        if slots.shown.planted != forest.planted {
            let mut planted = forest.planted.iter();
            let was_shown = slots.shown.planted.len();
            for (index, slot) in slots.planted.clone().enumerate() {
                let place = planted.next();
                if place.is_none() && index >= was_shown {
                    break;
                }
                let slot_now = planted_slot(place);
                self.state.change_static_slot(slot, |slot| *slot = slot_now);
            }
        }
        if slots.shown != *forest {
            slots.shown.clone_from(forest);
        }
        forest.planted.len().saturating_sub(slots.planted.len())
    }
}

/// Hidden for none.
pub(crate) fn planted_slot(place: Option<&StaticPropInstance>) -> crate::gpu::GpuSlot {
    place.map_or_else(Default::default, |place| {
        let StaticPropInstance {
            origin_q16,
            rotation,
            scale,
            radius,
            tint,
        } = *place;
        static_slot(origin_q16, rotation, scale, radius, tint, false)
    })
}

/// The trees in one of two ascending lists alone, and whether that is the later one.
fn changes(before: &[TreeSpot], after: &[TreeSpot]) -> Vec<(TreeSpot, bool)> {
    let (mut before, mut after) = (before.iter().peekable(), after.iter().peekable());
    let mut changes = Vec::new();
    loop {
        let order = match (before.peek(), after.peek()) {
            (Some(old), Some(new)) => old.cmp(new),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => return changes,
        };
        match order {
            Ordering::Less => changes.extend(before.next().map(|&spot| (spot, false))),
            Ordering::Greater => changes.extend(after.next().map(|&spot| (spot, true))),
            Ordering::Equal => {
                before.next();
                after.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_trees_that_fell_or_grew_back_change() {
        let spots = |trees: &[u32]| -> Vec<_> {
            let spot = |&tree| TreeSpot { group: 0, tree };
            trees.iter().map(spot).collect()
        };
        let changed = changes(&spots(&[1, 3, 4]), &spots(&[2, 3, 7]));
        let changed: Vec<_> = changed
            .iter()
            .map(|(spot, fell)| (spot.tree, *fell))
            .collect();
        assert_eq!(changed, [(1, false), (2, true), (4, false), (7, true)]);
        assert_eq!(changes(&spots(&[5]), &spots(&[5])), []);
    }
}
