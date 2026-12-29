//! What could not be put on the GPU, and when another try is worth its while.
use std::collections::BTreeMap;

/// A try reads all of a model or a picture again, so there has to be this much more room than there
/// was. That also bounds how many tries there can be, whatever the room does from frame to frame.
pub(crate) const MORE_ROOM: u64 = 1 << 20;

/// Each is refused for want of room, or for good.
#[derive(Debug)]
pub(crate) struct Refusals<K> {
    /// The room there was at the last try. None where no room would help.
    room_then: BTreeMap<K, Option<u64>>,
}

impl<K> Default for Refusals<K> {
    fn default() -> Self {
        Self {
            room_then: BTreeMap::new(),
        }
    }
}

/// What there was room for as a round of tries began, with the room at the last try of each.
pub(crate) struct Due<K>(Vec<(K, u64)>);

impl<K: Copy + Ord> Refusals<K> {
    /// Whether `key` was refused, and would be again with this much room.
    pub(crate) fn stands(&self, key: &K, room: u64) -> bool {
        match self.room_then.get(key) {
            Some(Some(then)) => room < then.saturating_add(MORE_ROOM),
            Some(None) => true,
            None => false,
        }
    }

    /// Whether there is room by now for a try of any of them.
    pub(crate) fn any_is_due(&self, room: u64) -> bool {
        self.room_then.keys().any(|key| !self.stands(key, room))
    }

    pub(crate) fn due(&self, room: u64) -> Due<K> {
        let refused = self.room_then.iter();
        let due = refused.filter(|(key, _)| !self.stands(key, room));
        Due(due
            .filter_map(|(key, then)| Some((*key, (*then)?)))
            .collect())
    }

    /// A whole round of tries is over. Those of `due` that it has not touched are what nobody asks
    /// for any more, and would call for another round for good.
    pub(crate) fn forget_unasked(&mut self, due: Due<K>) {
        for (key, then) in due.0 {
            if self.room_then.get(&key) == Some(&Some(then)) {
                self.room_then.remove(&key);
            }
        }
    }

    /// `key` has been taken in after all.
    pub(crate) fn forget(&mut self, key: &K) {
        self.room_then.remove(key);
    }

    /// Keep only refusals for keys matching `keep`.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K) -> bool) {
        self.room_then.retain(|key, _| keep(key));
    }

    /// There was not enough room for `key`. Whether that is news.
    pub(crate) fn refuse(&mut self, key: K, room: u64) -> bool {
        self.room_then.insert(key, Some(room)).is_none()
    }

    /// `key` is broken, is not there, or has nothing to show.
    pub(crate) fn give_up(&mut self, key: K) {
        self.room_then.insert(key, None);
    }

    pub(crate) fn forget_all(&mut self) {
        self.room_then.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: u64 = 64 << 20;

    #[test]
    fn what_was_refused_is_tried_again_only_with_clearly_more_room() {
        let mut refusals = Refusals::default();
        assert!(!refusals.stands(&"hero", ROOM), "nobody has refused it");
        assert!(refusals.refuse("hero", ROOM), "it is news");
        for room in [0, ROOM, ROOM + MORE_ROOM - 1] {
            assert!(refusals.stands(&"hero", room), "{room}");
        }
        assert!(!refusals.stands(&"hero", ROOM + MORE_ROOM));
        assert!(!refusals.stands(&"creep", ROOM), "each has its own");
    }

    #[test]
    fn what_nobody_asks_for_any_more_calls_for_no_further_round_of_tries() {
        let mut refusals = Refusals::default();
        for key in ["gone", "asked for", "broken", "too large still"] {
            refusals.refuse(key, ROOM);
        }
        refusals.refuse("too large still", ROOM + MORE_ROOM);
        let more = ROOM + MORE_ROOM;
        assert!(refusals.any_is_due(more));
        let due = refusals.due(more);
        refusals.refuse("asked for", more);
        refusals.give_up("broken");
        refusals.forget_unasked(due);
        assert!(!refusals.any_is_due(more), "the round is over");
        let stand = ["gone", "asked for", "broken", "too large still"];
        let stand = stand.map(|key| refusals.stands(&key, more));
        assert_eq!(stand, [false, true, true, true]);
        assert!(
            refusals.any_is_due(more + MORE_ROOM),
            "for what is asked for"
        );
    }

    #[test]
    fn room_that_comes_and_goes_brings_no_more_tries_than_it_has_grown() {
        let mut refusals = Refusals::default();
        let mut tries = 0;
        for frame in 0..10_000 {
            let room = ROOM + (frame % 9) * (MORE_ROOM / 4);
            if !refusals.stands(&"hero", room) {
                refusals.refuse("hero", room);
                tries += 1;
            }
        }
        assert_eq!(tries, 3, "at first, and for each time it had grown enough");
    }

    #[test]
    fn a_try_is_due_as_long_as_one_that_may_fit_is_not_taken_in() {
        let mut refusals = Refusals::default();
        refusals.give_up("broken");
        refusals.refuse("hero", ROOM);
        assert!(!refusals.any_is_due(ROOM));
        assert!(refusals.any_is_due(2 * ROOM));
        refusals.forget(&"hero");
        assert!(!refusals.any_is_due(2 * ROOM));
    }

    #[test]
    fn a_second_refusal_is_no_news() {
        let mut refusals = Refusals::default();
        assert!(refusals.refuse("hero", ROOM));
        assert!(!refusals.refuse("hero", 2 * ROOM));
    }

    #[test]
    fn no_room_helps_what_is_broken() {
        let mut refusals = Refusals::default();
        refusals.give_up("hero");
        assert!(refusals.stands(&"hero", u64::MAX));
        refusals.forget_all();
        assert!(!refusals.stands(&"hero", 0));
    }
}
