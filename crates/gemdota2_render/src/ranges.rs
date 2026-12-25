//! Which rows of a table are taken, for whoever comes later to have the rows of those who have left.
use std::ops::Range;

/// A table that grows at its end once no gap in it is large enough.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Ranges {
    end: u32,
    /// The gaps before the end, in order, with taken rows between any two of them.
    free: Vec<Range<u32>>,
}

impl Ranges {
    /// How many rows the table has to have.
    pub(crate) const fn end(&self) -> u32 {
        self.end
    }

    /// How many of them are taken.
    pub(crate) fn taken(&self) -> u32 {
        self.end - self.free.iter().map(ExactSizeIterator::len).sum::<usize>() as u32
    }

    fn gap(&self, count: u32) -> Option<usize> {
        let mut gaps = self.free.iter();
        gaps.position(|gap| gap.end - gap.start >= count)
    }

    /// How many rows the table has to have once `count` more in a row are taken.
    pub(crate) fn end_with(&self, count: u32) -> u64 {
        let grown = u64::from(self.end) + u64::from(count);
        self.gap(count).map_or(grown, |_| u64::from(self.end))
    }

    /// Take the first `count` free rows in a row. None when their numbers would not fit.
    pub(crate) fn take(&mut self, count: u32) -> Option<Range<u32>> {
        let Some(gap) = self.gap(count) else {
            let first = self.end;
            self.end = first.checked_add(count)?;
            return Some(first..self.end);
        };
        let first = self.free[gap].start;
        self.free[gap].start += count;
        if self.free[gap].is_empty() {
            self.free.remove(gap);
        }
        Some(first..first + count)
    }

    /// Give back rows that were taken.
    pub(crate) fn give(&mut self, rows: Range<u32>) {
        if rows.is_empty() {
            return;
        }
        debug_assert!(rows.end <= self.end, "{rows:?} of {self:?}");
        let at = self.free.partition_point(|gap| gap.start < rows.start);
        debug_assert!(at == 0 || self.free[at - 1].end <= rows.start);
        debug_assert!(self.free.get(at).is_none_or(|gap| rows.end <= gap.start));
        self.free.insert(at, rows);
        if at + 1 < self.free.len() && self.free[at].end == self.free[at + 1].start {
            self.free[at].end = self.free.remove(at + 1).end;
        }
        if at > 0 && self.free[at - 1].end == self.free[at].start {
            self.free[at - 1].end = self.free.remove(at).end;
        }
        if let Some(gap) = self.free.pop_if(|gap| gap.end == self.end) {
            self.end = gap.start;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_comes_later_has_the_rows_of_those_who_left() {
        let mut rows = Ranges::default();
        let [a, b, c] = [4, 2, 3].map(|count| rows.take(count).expect("rows"));
        assert_eq!([&a, &b, &c], [&(0..4), &(4..6), &(6..9)]);
        rows.give(a);
        assert_eq!((rows.end(), rows.taken()), (9, 5));
        assert_eq!(rows.end_with(4), 9);
        assert_eq!(rows.end_with(5), 14, "a gap that is too small is none");
        assert_eq!(rows.take(3), Some(0..3));
        assert_eq!(rows.take(2), Some(9..11), "one row is left before the end");
        assert_eq!(rows.take(1), Some(3..4));
        assert_eq!(rows.taken(), rows.end());
    }

    #[test]
    fn gaps_beside_each_other_are_one_and_those_at_the_end_are_gone() {
        for order in [[0, 1, 2, 3], [3, 2, 1, 0], [1, 3, 0, 2], [2, 0, 3, 1]] {
            let mut rows = Ranges::default();
            let taken = [5, 1, 7, 2].map(|count| rows.take(count).expect("rows"));
            for left in order {
                rows.give(taken[left].clone());
            }
            assert_eq!(rows, Ranges::default(), "{order:?}");
        }
        let mut rows = Ranges::default();
        let [a, b, _] = [2, 2, 2].map(|count| rows.take(count).expect("rows"));
        rows.give(a);
        rows.give(b);
        assert_eq!(rows.take(4), Some(0..4), "two gaps have become one");
    }

    /// Ten rows that are taken but for `gaps`.
    fn ten_but_for(gaps: &[Range<u32>]) -> Ranges {
        let mut rows = Ranges::default();
        assert_eq!(rows.take(10), Some(0..10));
        for gap in gaps {
            rows.give(gap.clone());
        }
        rows
    }

    #[test]
    fn contiguous_slot_precheck_accounts_for_fragmentation() {
        let end_after = |gaps: &[Range<u32>], groups: &[u32]| {
            let mut rows = ten_but_for(gaps);
            assert!(groups.iter().all(|&count| rows.take(count).is_some()));
            rows.end()
        };
        // Two non-adjacent 1-slot holes cannot satisfy a single 2-slot contiguous group.
        let free = [2..3, 5..6];
        assert_eq!(end_after(&free, &[2]), 12);
        // Two separate 1-slot groups DO fit into the two 1-slot holes with zero tail growth.
        assert_eq!(end_after(&free, &[1, 1]), 10);
        // One 2-slot group fits inside a 3-slot hole, leaving 1 slot for a subsequent 1-slot group.
        let bigger = 2..5;
        let bigger = std::slice::from_ref(&bigger);
        assert_eq!(end_after(bigger, &[2, 1]), 10);
        assert_eq!(end_after(bigger, &[2, 2]), 12);
    }

    #[test]
    fn a_table_that_is_full_gives_no_rows() {
        let mut rows = Ranges::default();
        assert_eq!(rows.take(u32::MAX), Some(0..u32::MAX));
        assert_eq!(rows.take(1), None);
        assert_eq!(rows.end_with(1), 1 << 32);
        assert_eq!(rows.taken(), u32::MAX);
    }

    #[test]
    fn matches_that_come_and_go_need_no_more_rows_than_the_largest_two() {
        let mut rows = Ranges::default();
        let mut last = Vec::new();
        for round in 0..200_u32 {
            let sizes = (0..12).map(|nth| 1 + (round * 7 + nth * 13) % 64);
            let next: Vec<_> = sizes.map(|size| rows.take(size).expect("rows")).collect();
            for left in std::mem::replace(&mut last, next) {
                rows.give(left);
            }
            assert!(rows.end() <= 3 * 12 * 64, "{round}: {rows:?}");
        }
    }
}
