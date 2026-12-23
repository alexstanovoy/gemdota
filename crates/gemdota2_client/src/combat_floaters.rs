//! Numbers that rise from what the player hits and earns. Hits of one kind on one target add up
//! while they follow each other, and each of them makes the number jump.
//!
//! Everything moves by the game time on screen, so a pause holds the numbers and a recording shows
//! the ones of the match.
use crate::world_overlay::health_bar_z_offset;
use dotaoss_proto::{DamageKind, EntityId, EventKind, SlotId, Team};
use gemdota2_assets::UnitCombatMeta;
use gemdota2_engine::api::{Camera, TerrainGrid, TickContext, UnitSample, WorldFrame, gold_earned};
use gemdota2_ui::{
    Ratio,
    hud::{Floater, FloaterKind, MAX_FLOATERS},
};
use std::collections::{BTreeMap, VecDeque};

/// A hit this long after the last one still adds to its number.
const STACK_MICROS: i64 = 900_000;
/// How long a number leaves the screen once nothing more adds to it.
const LEAVE_MICROS: i64 = 500_000;
/// How long a new number takes to come up from its unit.
const ENTER_MICROS: i64 = 200_000;
/// How long a number is larger after a hit.
const PUNCH_MICROS: i64 = 220_000;
/// The most that is told ahead of the picture.
const MAX_AHEAD: usize = 512;

/// Distances on a screen 1080 pixels high.
const SCREEN_HEIGHT: i64 = 1080;
const ABOVE_BAR: i64 = 58;
const LINE: i64 = 46;
const KIND_APART: i64 = 108;
const ENTER_RISE: i64 = 26;
const LEAVE_RISE: i64 = 64;
const SPREAD: [i64; 2] = [9, 6];

/// Whose numbers are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Audience {
    /// The seat whose damage alone counts. Without one all that is seen does.
    pub hitter: Option<SlotId>,
    /// The seat whose gold is shown.
    pub earner: Option<SlotId>,
    /// Whether the settings show damage at all.
    pub damage: bool,
}

/// Something that adds to a number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Strike {
    at: i64,
    target: EntityId,
    kind: FloaterKind,
    amount: u32,
    critical: bool,
    /// Where the number goes if the target was never on screen.
    earner: Option<EntityId>,
}

/// What a frame showed of a unit, kept for the one that no longer does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Body {
    id: EntityId,
    owner: Option<SlotId>,
    team: Team,
    /// The point its health bar hangs from.
    head: [i64; 3],
}

#[derive(Clone, Copy, Debug)]
struct Number {
    strike: Strike,
    born: i64,
    /// Counts numbers, and tells their places apart.
    order: u32,
    head: [i64; 3],
}

/// Where and how large a number is drawn, on a screen 1080 pixels high.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pose {
    offset: [i64; 2],
    scale: Ratio,
    opacity: Ratio,
}

#[derive(Default)]
pub struct CombatFloaters {
    epoch: Option<(u64, u64)>,
    ahead: VecDeque<Strike>,
    numbers: Vec<Number>,
    /// The units of the last picture.
    bodies: Vec<Body>,
    shown: Vec<Floater>,
    count: u32,
    now: i64,
}

/// What a frame puts under the numbers.
pub(crate) struct Stage<'a> {
    pub frame: &'a WorldFrame<'a>,
    pub camera: &'a Camera,
    pub terrain: &'a TerrainGrid,
    pub viewport: [u32; 2],
    pub combat_meta: &'a BTreeMap<String, UnitCombatMeta>,
}

const fn colour(kind: DamageKind) -> FloaterKind {
    match kind {
        DamageKind::Physical => FloaterKind::Physical,
        DamageKind::Magical => FloaterKind::Magical,
        DamageKind::Pure => FloaterKind::Pure,
    }
}

/// `part` of `whole`, from zero to one.
fn share(part: i64, whole: i64) -> i64 {
    part.clamp(0, whole) * 65536 / whole
}

/// Fast at first and slow at the end.
fn settle(share: i64) -> i64 {
    let left = 65536 - share;
    65536 - left * left / 65536
}

fn ratio(raw: i64) -> Ratio {
    Ratio::from_raw(raw.clamp(0, 4 * 65536) as i32)
}

/// Whose damage a hit is, and how much of which kind, if `audience` is shown it.
fn hit(
    event: &EventKind,
    audience: Audience,
    known: impl Fn(EntityId) -> Option<(Option<SlotId>, Team)>,
) -> Option<(EntityId, FloaterKind, u32, bool)> {
    let &EventKind::Damaged {
        source,
        target,
        amount: amount @ 1..,
        kind,
        critical,
        ..
    } = event
    else {
        return None;
    };
    // What a unit does to itself is a cost and no hit.
    let foreign = source != Some(target);
    let own = audience.hitter.is_none_or(|seat| {
        let owner = source.and_then(&known).and_then(|(owner, _)| owner);
        owner == Some(seat)
    });
    let shown = audience.damage && foreign && own;
    shown.then_some((target, colour(kind), amount as u32, critical))
}

/// The unit that gold came from: the one that fell or was turned into it, or the hero that took a
/// rune.
fn payer(event: &EventKind) -> Option<EntityId> {
    match event {
        EventKind::ItemUsed { caster, target, .. } => target.or(*caster),
        EventKind::Died { unit, .. } | EventKind::RuneActivated { unit, .. } => Some(*unit),
        _ => None,
    }
}

impl Stage<'_> {
    /// The point the health bar of `unit` hangs from.
    fn head(&self, unit: &UnitSample<'_>) -> [i64; 3] {
        let at = unit.position();
        let bar = health_bar_z_offset(unit.observation(), self.combat_meta);
        let height = i64::from(unit.ground(self.terrain).raw) + (i64::from(bar) << 16);
        [i64::from(at.x.raw), i64::from(at.y.raw), height]
    }
}

impl Strike {
    fn same_number(&self, other: &Self) -> bool {
        self.target == other.target && self.kind == other.kind
    }
}

impl Number {
    fn gone(&self, now: i64) -> bool {
        now - self.strike.at >= STACK_MICROS + LEAVE_MICROS
    }

    /// Two numbers never start at quite the same place, and always at the same one in a replay.
    fn spread(&self) -> [i64; 2] {
        let seed = (u64::from(self.strike.target.index()) << 32)
            | (u64::from(self.strike.kind as u8) << 24)
            | (u64::from(self.order) % (1 << 24));
        let mixed = (seed ^ (seed >> 29)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ (mixed >> 32)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let side = |shift: u32, reach: i64| {
            let steps = (2 * reach + 1) as u64;
            (((mixed >> shift) & 0xffff) % steps) as i64 - reach
        };
        [side(8, SPREAD[0]), side(32, SPREAD[1])]
    }

    fn pose(&self, now: i64) -> Pose {
        let since_hit = now - self.strike.at;
        let peak = if self.strike.critical { 65536 } else { 26214 };
        let punch = peak - peak * settle(share(since_hit, PUNCH_MICROS)) / 65536;
        let enter = settle(share(now - self.born, ENTER_MICROS));
        let leave = share(since_hit - STACK_MICROS, LEAVE_MICROS);
        let rise = (ENTER_RISE * enter + LEAVE_RISE * leave) / 65536;
        let [x, y] = self.spread();
        // Each kind has a column of its own over the target, and gold a line above them.
        let (column, line) = match self.strike.kind {
            FloaterKind::Physical => (0, 0),
            FloaterKind::Magical => (KIND_APART, 0),
            FloaterKind::Pure => (-KIND_APART, 0),
            FloaterKind::Gold => (0, LINE),
        };
        Pose {
            offset: [column + x, y - rise - line - ABOVE_BAR],
            scale: ratio(65536 + punch),
            opacity: ratio(65536 - leave),
        }
    }
}

impl CombatFloaters {
    pub fn clear(&mut self) {
        *self = Self {
            shown: std::mem::take(&mut self.shown),
            ..Self::default()
        };
        self.shown.clear();
    }

    /// The numbers as they were last drawn.
    #[must_use]
    pub fn shown(&self) -> &[Floater] {
        &self.shown
    }

    /// Take down what a tick tells of `audience`, to be shown once the picture gets there.
    pub(crate) fn observe(&mut self, tick: &TickContext<'_>, audience: Audience) {
        let (Some(at), Some(view)) = (tick.game_time(), tick.view()) else {
            return;
        };
        self.enter((tick.match_id(), tick.epoch()));
        let known = |id: EntityId| {
            let seen = view.unit(id).map(|unit| (unit.owner, unit.team));
            seen.or_else(|| self.body(id).map(|body| (body.owner, body.team)))
        };
        let earner = audience.earner.and_then(|seat| view.player(seat));
        let mut told = Vec::new();
        for fact in tick.facts() {
            let event = fact.event();
            if let Some((target, kind, amount, critical)) = hit(event, audience, known) {
                told.push(Strike {
                    at: at.micros(),
                    target,
                    kind,
                    amount,
                    critical,
                    earner: None,
                });
            }
            if let Some(player) = earner
                && let gold @ 1.. = gold_earned(event, (player.slot, player.team), known)
                && let Some(target) = payer(event)
            {
                told.push(Strike {
                    at: at.micros(),
                    target,
                    kind: FloaterKind::Gold,
                    amount: gold as u32,
                    critical: false,
                    earner: player.unit,
                });
            }
        }
        for strike in told {
            if self.ahead.len() == MAX_AHEAD {
                self.ahead.pop_front();
            }
            self.ahead.push_back(strike);
        }
    }

    /// Bring the numbers to the time `stage` shows and find their places on it.
    pub(crate) fn advance(&mut self, stage: &Stage<'_>) {
        self.enter(stage.frame.presented().scope());
        let now = stage.frame.game_time().micros();
        // The picture went back, so what is on screen has not happened yet.
        if now < self.now {
            self.numbers.clear();
        }
        self.now = now;
        self.follow(stage);
        while let Some(strike) = self.ahead.pop_front_if(|strike| strike.at <= now) {
            self.land(strike, |strike, all| all.place(strike, stage));
        }
        self.numbers.retain(|number| !number.gone(now));
        self.draw(stage);
        self.remember(stage);
    }

    /// Forget everything of another match, or of this one before a jump.
    fn enter(&mut self, epoch: (u64, u64)) {
        if self.epoch != Some(epoch) {
            self.clear();
            self.epoch = Some(epoch);
        }
    }

    /// Keep each number over its target for as long as that is seen.
    fn follow(&mut self, stage: &Stage<'_>) {
        for number in &mut self.numbers {
            if let Some(unit) = stage.frame.unit(number.strike.target)
                && unit.observation().hp > 0
            {
                number.head = stage.head(&unit);
            }
        }
    }

    /// Where a number starts: over its target, where that was on the last picture of it, or over
    /// the hero that earns the gold of something never seen.
    fn place(&self, strike: &Strike, stage: &Stage<'_>) -> Option<[i64; 3]> {
        let seen = |id: EntityId| {
            let unit = stage.frame.unit(id).map(|unit| stage.head(&unit));
            unit.or_else(|| self.body(id).map(|body| body.head))
        };
        seen(strike.target).or_else(|| strike.earner.and_then(seen))
    }

    /// Count `strike`, in a number that is still open or in a new one where `place` puts it.
    fn land(&mut self, strike: Strike, place: impl FnOnce(&Strike, &Self) -> Option<[i64; 3]>) {
        if self.now - strike.at >= STACK_MICROS {
            return;
        }
        let open = |number: &&mut Number| {
            number.strike.same_number(&strike) && strike.at - number.strike.at <= STACK_MICROS
        };
        if let Some(number) = self.numbers.iter_mut().rev().find(open) {
            number.strike = Strike {
                amount: number.strike.amount.saturating_add(strike.amount),
                critical: number.strike.critical || strike.critical,
                ..strike
            };
            return;
        }
        let Some(head) = place(&strike, self) else {
            return;
        };
        if self.numbers.len() == MAX_FLOATERS {
            let mut numbers = self.numbers.iter().enumerate();
            let first = numbers.by_ref().min_by_key(|(_, number)| number.strike.at);
            if let Some(oldest) = first.map(|(index, _)| index) {
                self.numbers.remove(oldest);
            }
        }
        self.numbers.push(Number {
            strike,
            born: strike.at,
            order: self.count,
            head,
        });
        self.count = self.count.wrapping_add(1);
    }

    fn draw(&mut self, stage: &Stage<'_>) {
        self.shown.clear();
        for number in &self.numbers {
            let Some(([x, y], _)) = stage.camera.project_screen_q6(number.head) else {
                continue;
            };
            let pose = number.pose(self.now);
            let height = i64::from(stage.viewport[1]);
            let [dx, dy] = pose
                .offset
                .map(|offset| (offset * 64 * height / SCREEN_HEIGHT) as i32);
            self.shown.push(Floater {
                center_q6: [x.saturating_add(dx), y.saturating_add(dy)],
                kind: number.strike.kind,
                amount: number.strike.amount,
                critical: number.strike.critical,
                scale: pose.scale,
                opacity: pose.opacity,
            });
        }
    }

    fn remember(&mut self, stage: &Stage<'_>) {
        self.bodies.clear();
        self.bodies.extend(stage.frame.units().map(|unit| {
            let seen = unit.observation();
            Body {
                id: seen.id,
                owner: seen.owner,
                team: seen.team,
                head: stage.head(&unit),
            }
        }));
    }

    fn body(&self, id: EntityId) -> Option<&Body> {
        self.bodies.iter().find(|body| body.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: EntityId = EntityId::new(7, 1);

    fn strike(at_millis: i64, kind: FloaterKind, amount: u32) -> Strike {
        Strike {
            at: at_millis * 1000,
            target: TARGET,
            kind,
            amount,
            critical: false,
            earner: None,
        }
    }

    /// Numbers over a target that is where it was on the last picture, with no picture since.
    struct Bench(CombatFloaters);

    impl Bench {
        fn new() -> Self {
            Self(CombatFloaters {
                bodies: vec![Body {
                    id: TARGET,
                    owner: None,
                    team: Team::Dire,
                    head: [1, 2, 3],
                }],
                ..CombatFloaters::default()
            })
        }

        fn land(&mut self, strike: Strike) {
            self.0.now = strike.at;
            let place = |strike: &Strike, all: &CombatFloaters| {
                let seen = |id| all.body(id).map(|body| body.head);
                seen(strike.target).or_else(|| strike.earner.and_then(seen))
            };
            self.0.land(strike, place);
        }

        /// What is on screen at a time: kind, total and whether it was critical.
        fn at(&mut self, millis: i64) -> Vec<(FloaterKind, u32, bool)> {
            self.0.now = millis * 1000;
            let now = self.0.now;
            self.0.numbers.retain(|number| !number.gone(now));
            let numbers = self.0.numbers.iter().map(|number| number.strike);
            numbers
                .map(|strike| (strike.kind, strike.amount, strike.critical))
                .collect()
        }
    }

    #[test]
    fn hits_that_follow_each_other_add_up_and_each_keeps_the_number_longer() {
        let mut bench = Bench::new();
        for at in [0, 800, 1600] {
            bench.land(strike(at, FloaterKind::Physical, 50));
        }
        assert_eq!(bench.at(2999), [(FloaterKind::Physical, 150, false)]);
        assert_eq!(bench.at(3000), []);
    }

    #[test]
    fn a_hit_after_the_window_starts_a_number_of_its_own() {
        let mut bench = Bench::new();
        bench.land(strike(0, FloaterKind::Physical, 50));
        bench.land(strike(901, FloaterKind::Physical, 60));
        let physical = |amount| (FloaterKind::Physical, amount, false);
        assert_eq!(bench.at(901), [physical(50), physical(60)]);
    }

    #[test]
    fn each_kind_of_damage_adds_up_by_itself_in_its_own_column() {
        let mut bench = Bench::new();
        let kinds = [
            FloaterKind::Physical,
            FloaterKind::Magical,
            FloaterKind::Pure,
        ];
        for (at, kind) in kinds.into_iter().chain(kinds).enumerate() {
            bench.land(strike(at as i64 * 10, kind, 20));
        }
        assert_eq!(bench.at(60), kinds.map(|kind| (kind, 40, false)));
        let mut columns: Vec<i64> = bench
            .0
            .numbers
            .iter()
            .map(|n| n.pose(0).offset[0])
            .collect();
        columns.sort_unstable();
        let apart = columns.windows(2).map(|pair| pair[1] - pair[0]);
        assert!(apart.min() > Some(40), "{columns:?}");
    }

    #[test]
    fn a_hit_makes_the_number_jump_and_a_critical_one_makes_it_jump_higher() {
        let scale = |critical, since: i64| {
            let mut bench = Bench::new();
            bench.land(strike(0, FloaterKind::Physical, 50));
            bench.land(Strike {
                critical,
                ..strike(500, FloaterKind::Physical, 50)
            });
            let pose = bench.0.numbers[0].pose((500 + since) * 1000);
            pose.scale.raw()
        };
        assert_eq!([scale(false, 0), scale(true, 0)], [91_750, 131_072]);
        assert!(scale(false, 100) < scale(false, 0));
        assert_eq!([scale(false, 220), scale(true, 220)], [65_536; 2]);
    }

    #[test]
    fn a_number_holds_its_place_then_rises_and_fades() {
        let mut bench = Bench::new();
        bench.land(strike(0, FloaterKind::Pure, 9));
        let pose = |millis: i64| bench.0.numbers[0].pose(millis * 1000);
        let heights = [0, 200, 900, 1150, 1400].map(|millis| pose(millis).offset[1]);
        assert_eq!(
            heights.map(|height| heights[0] - height),
            [0, 26, 26, 58, 90]
        );
        let opacity = [0, 900, 1150, 1400].map(|millis| pose(millis).opacity.raw());
        assert_eq!(opacity, [65_536, 65_536, 32_768, 0]);
    }

    #[test]
    fn the_place_of_a_number_is_the_same_every_time_and_never_quite_that_of_the_next() {
        let places = || {
            let mut bench = Bench::new();
            for at in 0..6 {
                bench.land(strike(at * 1000, FloaterKind::Physical, 5));
            }
            let numbers = bench.0.numbers.iter();
            numbers.map(Number::spread).collect::<Vec<_>>()
        };
        assert_eq!(places(), places());
        let distinct: std::collections::BTreeSet<_> = places().into_iter().collect();
        assert_eq!(distinct.len(), 6);
    }

    #[test]
    fn a_number_for_a_target_no_one_saw_starts_over_the_hero_that_earned_it() {
        let mut bench = Bench::new();
        let unseen = Strike {
            target: EntityId::new(8, 1),
            ..strike(0, FloaterKind::Gold, 41)
        };
        bench.land(unseen);
        assert_eq!(bench.at(0), []);
        bench.land(Strike {
            earner: Some(TARGET),
            ..unseen
        });
        assert_eq!(bench.at(0), [(FloaterKind::Gold, 41, false)]);
        assert_eq!(bench.0.numbers[0].head, [1, 2, 3]);
    }

    #[test]
    fn a_full_screen_gives_up_the_number_that_was_hit_longest_ago() {
        let mut bench = Bench::new();
        for at in 0..=MAX_FLOATERS as i64 {
            let target = EntityId::new(100 + at as u32, 1);
            let earner = Some(TARGET);
            bench.land(Strike {
                target,
                earner,
                ..strike(at, FloaterKind::Physical, 1)
            });
        }
        let first = bench.0.numbers.iter().map(|number| number.strike.at).min();
        assert_eq!((bench.0.numbers.len(), first), (MAX_FLOATERS, Some(1000)));
    }

    #[test]
    fn a_strike_told_long_after_it_happened_is_not_shown() {
        let mut bench = Bench::new();
        bench.0.now = 10_000_000;
        let place = |_: &Strike, _: &CombatFloaters| Some([0; 3]);
        bench.0.land(strike(0, FloaterKind::Physical, 50), place);
        assert_eq!(bench.0.numbers.len(), 0);
    }

    fn damaged(source: Option<u32>, target: u32, amount: i32, kind: DamageKind) -> EventKind {
        EventKind::Damaged {
            source: source.map(|id| EntityId::new(id, 1)),
            target: EntityId::new(target, 1),
            amount,
            kind,
            inflictor: None,
            removal: false,
            critical: false,
        }
    }

    fn known(id: EntityId) -> Option<(Option<SlotId>, Team)> {
        match id.index() {
            // The hero of the seat and what it summoned.
            1 | 2 => Some((Some(SlotId(0)), Team::Radiant)),
            3 => Some((Some(SlotId(5)), Team::Dire)),
            _ => None,
        }
    }

    #[test]
    fn the_player_sees_the_damage_of_their_own_units_and_a_spectator_all_of_it() {
        let own = Audience {
            hitter: Some(SlotId(0)),
            earner: Some(SlotId(0)),
            damage: true,
        };
        let spectator = Audience {
            hitter: None,
            ..own
        };
        let shown = |audience| {
            let sources = [Some(1), Some(2), Some(3), Some(9), None];
            sources.map(|source| {
                let event = damaged(source, 7, 30, DamageKind::Physical);
                hit(&event, audience, known).is_some()
            })
        };
        assert_eq!(shown(own), [true, true, false, false, false]);
        assert_eq!(shown(spectator), [true; 5]);
        let hidden = Audience {
            damage: false,
            ..spectator
        };
        assert_eq!(shown(hidden), [false; 5]);
    }

    #[test]
    fn nothing_and_what_a_unit_does_to_itself_are_no_hits() {
        let all = Audience {
            damage: true,
            ..Audience::default()
        };
        let hits = [
            damaged(Some(1), 7, 0, DamageKind::Physical),
            damaged(Some(1), 7, -4, DamageKind::Physical),
            damaged(Some(1), 1, 40, DamageKind::Physical),
        ];
        assert!(hits.iter().all(|event| hit(event, all, known).is_none()));
    }

    #[test]
    fn each_kind_of_damage_has_its_own_colour() {
        let all = Audience {
            damage: true,
            ..Audience::default()
        };
        let kinds = [DamageKind::Physical, DamageKind::Magical, DamageKind::Pure];
        let colours = kinds.map(|kind| hit(&damaged(Some(1), 7, 5, kind), all, known));
        let expected = [
            FloaterKind::Physical,
            FloaterKind::Magical,
            FloaterKind::Pure,
        ];
        let target = EntityId::new(7, 1);
        assert_eq!(colours, expected.map(|kind| Some((target, kind, 5, false))));
    }
}
