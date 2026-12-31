//! What a blow throws up over whom it is struck at: the number of a critical one, and the word over
//! one that misses. The game has effects of its own for both, which write from a sheet of digits and
//! symbols.
use super::MAX_AHEAD;
use crate::effects::Marker;
use dotaoss_proto::{EntityId, EventKind};
use gemdota_assets::constants::{CRITICAL_STRIKE_PARTICLE, MISS_PARTICLE};
use std::collections::VecDeque;

/// The most of them in the air at once.
const MAX_ALOFT: usize = 32;

/// Points of both systems by what they mean.
mod point {
    /// Where the word stands.
    pub const PLACE: u8 = 0;
    /// The symbol before the number, the number and the symbol after it.
    pub const TEXT: u8 = 1;
    /// How many seconds it lasts and how many places of the sheet it takes.
    pub const SPAN: u8 = 2;
    /// Its colour, of 255.
    pub const COLOUR: u8 = 3;
}

/// How the sheet spells a miss, among the symbols that go before a number: an arc, a gap and the
/// word itself. [source: vpk:materials/particle/msg/msg_01.vtex_c]
const MISS_WORD: f32 = 395.0;
/// How many places of the sheet those are.
const MISS_PLACES: u32 = 3;
/// The bolt among those that go after a number.
const BOLT_SYMBOL: f32 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cry {
    Miss,
    Critical(u32),
}

impl Cry {
    const fn system(self) -> &'static str {
        match self {
            Self::Miss => MISS_PARTICLE,
            Self::Critical(_) => CRITICAL_STRIKE_PARTICLE,
        }
    }

    /// How long it is in the air, as filmed in the game.
    const fn seconds(self) -> f32 {
        match self {
            Self::Miss => 1.5,
            Self::Critical(_) => 2.5,
        }
    }

    const fn micros(self) -> i64 {
        (self.seconds() * 1e6) as i64
    }

    fn points(self, place: [f32; 3]) -> Vec<(u8, [f32; 3])> {
        let (text, places) = match self {
            Self::Miss => ([MISS_WORD, 0.0, 0.0], MISS_PLACES),
            Self::Critical(amount) => {
                let digits = amount.checked_ilog10().unwrap_or(0) + 1;
                ([0.0, amount as f32, BOLT_SYMBOL], digits + 1)
            }
        };
        vec![
            (point::PLACE, place),
            (point::TEXT, text),
            (point::SPAN, [self.seconds(), places as f32, 0.0]),
            (point::COLOUR, [255.0, 0.0, 0.0]),
        ]
    }
}

/// What an event throws up, and over whom. Everybody in sight is told of a critical blow, and of one
/// that misses whoever has the unit that struck it, as filmed in the game.
pub(super) fn told(
    event: &EventKind,
    is_own: impl Fn(EntityId) -> bool,
) -> Option<(EntityId, Cry)> {
    match *event {
        EventKind::Missed {
            source: Some(source),
            target,
        } if is_own(source) => Some((target, Cry::Miss)),
        EventKind::Damaged {
            target,
            amount: amount @ 1..,
            critical: true,
            ..
        } => Some((target, Cry::Critical(amount.unsigned_abs()))),
        _ => None,
    }
}

/// One of them, from when it is told until it is over.
#[derive(Clone, Copy, Debug)]
struct Outcry {
    /// Counts them, and tells them apart.
    key: u64,
    at: i64,
    over: EntityId,
    cry: Cry,
    /// Where it was thrown up, once the picture got to it.
    place: Option<[f32; 3]>,
}

#[derive(Debug, Default)]
pub(super) struct Outcries {
    known: VecDeque<Outcry>,
    count: u64,
}

impl Outcries {
    pub fn clear(&mut self) {
        self.known.clear();
    }

    /// Forgets what began by this time. It is not thrown up again when the picture gets there once
    /// more.
    pub fn forget_begun(&mut self, until: i64) {
        self.known.retain(|outcry| outcry.at > until);
    }

    /// Takes down what was thrown up over which units at this time.
    pub fn hear(&mut self, at: i64, cries: impl IntoIterator<Item = (EntityId, Cry)>) {
        for (over, cry) in cries {
            if self.known.len() == MAX_AHEAD {
                self.known.pop_front();
            }
            self.known.push_back(Outcry {
                key: self.count,
                at,
                over,
                cry,
                place: None,
            });
            self.count += 1;
        }
    }

    /// Whether the picture has yet to get to something thrown up over this unit.
    pub fn wait_for(&self, unit: EntityId) -> bool {
        let waiting = |outcry: &Outcry| outcry.over == unit && outcry.place.is_none();
        self.known.iter().any(waiting)
    }

    /// What is in the air at `now`, each where `find` had the unit when it was thrown up. Over one that
    /// was out of sight then nothing is, wherever it comes into sight later.
    pub fn aloft(&mut self, now: i64, find: impl Fn(EntityId) -> Option<[f32; 3]>) -> Vec<Marker> {
        self.known.retain_mut(|outcry| {
            let has_begun = outcry.at <= now;
            if has_begun {
                outcry.place = outcry.place.or_else(|| find(outcry.over));
            }
            let is_over = now - outcry.at >= outcry.cry.micros();
            !has_begun || (outcry.place.is_some() && !is_over)
        });
        let shown = self.known.iter().rev().filter(|outcry| outcry.at <= now);
        let markers = shown.filter_map(|outcry| {
            Some(Marker {
                key: outcry.key,
                system: outcry.cry.system(),
                points: outcry.cry.points(outcry.place?),
            })
        });
        markers.take(MAX_ALOFT).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::DamageKind;

    const OWN: EntityId = EntityId::new(1, 1);
    const FOE: EntityId = EntityId::new(2, 1);

    fn blow(amount: i32, critical: bool) -> EventKind {
        EventKind::Damaged {
            source: Some(FOE),
            target: OWN,
            amount,
            kind: DamageKind::Physical,
            inflictor: None,
            removal: false,
            critical,
        }
    }

    fn miss(source: EntityId, target: EntityId) -> EventKind {
        let source = Some(source);
        EventKind::Missed { source, target }
    }

    fn told_of(event: &EventKind) -> Option<(EntityId, Cry)> {
        told(event, |unit| unit == OWN)
    }

    #[test]
    fn any_critical_blow_is_thrown_up_and_of_misses_those_of_the_viewers_own_units_alone() {
        assert_eq!(told_of(&blow(137, true)), Some((OWN, Cry::Critical(137))));
        assert_eq!(told_of(&blow(137, false)), None);
        assert_eq!(told_of(&miss(OWN, FOE)), Some((FOE, Cry::Miss)));
        assert_eq!(told_of(&miss(FOE, OWN)), None);
        let unseen = EventKind::Missed {
            source: None,
            target: FOE,
        };
        assert_eq!(told_of(&unseen), None);
    }

    #[test]
    fn a_number_is_written_with_its_bolt_and_a_miss_with_its_arc_and_its_gap() {
        let points = |cry: Cry| {
            let points = cry.points([1.0, 2.0, 3.0]).into_iter();
            points.map(|(_, at)| at).collect::<Vec<_>>()
        };
        let red = [255.0, 0.0, 0.0];
        let at = [1.0, 2.0, 3.0];
        assert_eq!(
            points(Cry::Critical(137)),
            [at, [0.0, 137.0, 4.0], [2.5, 4.0, 0.0], red]
        );
        assert_eq!(
            points(Cry::Miss),
            [at, [395.0, 0.0, 0.0], [1.5, 3.0, 0.0], red]
        );
    }

    #[test]
    fn an_outcry_stays_where_it_began_for_as_long_as_it_lasts() {
        let mut outcries = Outcries::default();
        outcries.hear(1_000_000, [(FOE, Cry::Miss)]);
        assert!(outcries.wait_for(FOE) && !outcries.wait_for(OWN));
        let mut places = |now: i64, place: Option<[f32; 3]>| {
            let markers = outcries.aloft(now, |_| place).into_iter();
            markers.map(|marker| marker.points[0].1).collect::<Vec<_>>()
        };
        assert_eq!(places(900_000, Some([1.0; 3])), [[0.0; 3]; 0]);
        assert_eq!(places(1_000_000, Some([2.0; 3])), [[2.0; 3]]);
        assert_eq!(places(1_700_000, Some([9.0; 3])), [[2.0; 3]]);
        assert_eq!(places(2_499_999, None), [[2.0; 3]]);
        assert_eq!(places(2_500_000, None), [[0.0; 3]; 0]);
        assert!(!outcries.wait_for(FOE));
    }

    #[test]
    fn what_was_out_of_sight_as_it_was_struck_has_nothing_thrown_up_when_it_comes_into_sight() {
        let mut outcries = Outcries::default();
        outcries.hear(1_000_000, [(FOE, Cry::Critical(5))]);
        let mut count = |now, is_seen: bool| {
            let place = |_| is_seen.then_some([4.0; 3]);
            outcries.aloft(now, place).len()
        };
        assert_eq!([count(900_000, false), count(1_100_000, false)], [0, 0]);
        assert_eq!(count(1_200_000, true), 0);
        assert!(!outcries.wait_for(FOE));
    }

    #[test]
    fn nothing_is_thrown_up_over_what_was_never_in_sight() {
        let mut outcries = Outcries::default();
        outcries.hear(0, [(FOE, Cry::Critical(5)), (OWN, Cry::Critical(6))]);
        let place = |unit| (unit == OWN).then_some([4.0; 3]);
        let markers = outcries.aloft(0, place);
        assert_eq!(markers.len(), 1);
        assert_eq!(
            (markers[0].key, markers[0].system),
            (1, CRITICAL_STRIKE_PARTICLE)
        );
    }
}
