//! Numbers that rise from what the player hits and earns. Hits of one kind on one target add up
//! while they follow each other, and each of them makes the number jump.
//!
//! Everything moves by the game time on screen, so a pause holds the numbers and a recording shows
//! the ones of the match.
use crate::{effects::Marker, world_overlay::health_bar_z_offset};
use dotaoss_proto::{DamageKind, EntityId, EventKind, PlayerView, SlotId, Team};
use gemdota_assets::UnitCombatMeta;
use gemdota_engine::api::{Camera, TerrainGrid, TickContext, UnitSample, WorldFrame, gold_earned};
use gemdota_ui::{
    Ratio,
    hud::{Floater, FloaterKind, MAX_FLOATERS},
};
use outcry::Outcries;
use std::collections::{BTreeMap, VecDeque};

mod outcry;

/// A hit this long after the last one still adds to its number.
const STACK_MICROS: i64 = 900_000;
/// How long a number leaves the screen once nothing more adds to it.
const LEAVE_MICROS: i64 = 500_000;
/// How long a new number takes to come up from its unit.
const ENTER_MICROS: i64 = 200_000;
/// How long a number is larger after a hit.
const PUNCH_MICROS: i64 = 220_000;
/// How long gold is shown to a hero of the first level, as filmed in the game.
const GOLD_MICROS: i64 = 2_250_000;
/// How much sooner it goes with each level more. Filmed in the game at eight levels.
const GOLD_MICROS_A_LEVEL: i64 = 46_875;
/// The levels over which it goes sooner and sooner, until it is shown for half as long.
const LEVELS: std::ops::RangeInclusive<u8> = 1..=25;
/// It grows for the first quarter of its time, fast at first. [source:
/// vpk:particles/msg_fx/msg_gold.vpcf_c]
const GOLD_GROW_BIAS: i64 = 55_706;
/// It shrinks to nothing over the rest, slowly at first. [source:
/// vpk:particles/msg_fx/msg_gold.vpcf_c]
const GOLD_SHRINK_BIAS: i64 = 16_384;
/// How long gold takes to come to the top of its path, where it stays.
const GOLD_RISE_MICROS: i64 = 550_000;
/// How fast a mend rises from the health bar, in pixels a second, and how long it is shown whole
/// and in all.
const HEAL_SPEED: i64 = 71;
const HEAL_WHOLE_MICROS: i64 = 800_000;
const HEAL_MICROS: i64 = 1_300_000;
/// Mana given back starts here from the middle of the health bar, mostly behind it, and goes this
/// fast in pixels a second: left, and down until `MANA_PULL` takes it up behind the bar again.
const MANA_START: [i64; 2] = [-24, 6];
const MANA_SPEED: [i64; 2] = [-21, 29];
const MANA_PULL: i64 = 44;
const MANA_MICROS: i64 = 1_100_000;
/// The most that is told ahead of the picture.
const MAX_AHEAD: usize = 512;

/// Distances on a screen 1080 pixels high.
const SCREEN_HEIGHT: i64 = 1080;
const ABOVE_BAR: i64 = 50;
/// How high over the ground words are thrown up over a hero, in units of the world. Filmed in the
/// game over heroes of three sizes, for which it differs by three.
const HERO_WORD_HEIGHT: i64 = 109;
/// The same over whatever is no hero. Filmed over creeps of four sizes.
const WORD_HEIGHT: i64 = 129;
/// How far before the middle of its unit a word is, in the same units and films.
const WORD_BEFORE: i64 = 64;
/// Each kind of damage is at least so far beside the white one. Large numbers push them farther.
const KIND_APART: i64 = 54;
/// The dark edge of a number, on each side of it.
const EDGE: i64 = 2;
const ENTER_RISE: i64 = 26;
/// How high gold rises, or higher if damage is in its way.
const GOLD_RISE: i64 = 60;
const LEAVE_RISE: i64 = 64;
const SPREAD: [i64; 2] = [5, 3];

/// Whose numbers are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Audience {
    /// The seat whose units alone count, by the damage they deal and take (and heals in spectator
    /// mode). `None` (an unselected spectator) suppresses all floating damage and heal numbers.
    pub hitter: Option<SlotId>,
    /// The seat whose gold is shown.
    pub earner: Option<SlotId>,
    /// Whether the viewer is a seated player (as opposed to a spectator/observer).
    pub is_seated: bool,
    /// Reference-capture override: show all visible combat damage/heal numbers even when no seat
    /// is seated or focused. Always `false` in normal gameplay and spectator viewing.
    pub show_all: bool,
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
    /// The level of the hero that gold is paid to.
    level: u8,
}

/// Where a number starts, and whether that is over a hero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Spot {
    head: [i64; 3],
    hero: bool,
}

/// What a frame showed of a unit, kept for the one that no longer does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Body {
    id: EntityId,
    owner: Option<SlotId>,
    team: Team,
    /// Its `head` is the point the health bar hangs from.
    spot: Spot,
    /// Where words are thrown up over it.
    word: [i64; 3],
}

#[derive(Clone, Copy, Debug)]
struct Number {
    /// The strike it counted last.
    last: Strike,
    total: u32,
    /// Whether any strike it counted was a critical one, which makes the whole number larger.
    critical: bool,
    /// It counts what a hero took or gold, and stays when there is no room for all.
    dear: bool,
    /// The label that shows it from its first picture to its last.
    label: usize,
    born: i64,
    /// Counts numbers, and tells their places apart.
    order: u32,
    head: [i64; 3],
    /// How high it is on the last picture. Gold stays there once the damage it made way for is
    /// gone.
    risen: i64,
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
    audience: Option<(bool, bool, Option<SlotId>)>,
    ahead: VecDeque<Strike>,
    numbers: Vec<Number>,
    outcries: Outcries,
    /// The units of the last picture, and those a strike that is still ahead needs the place of.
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

/// Slow at one end and fast at the other, as the particles of the game are biased: a half becomes
/// `bias`.
fn biased(share: i64, bias: i64) -> i64 {
    let slope = 65536 * 65536 / bias - 2 * 65536;
    share * 65536 / (65536 + slope * (65536 - share) / 65536)
}

/// Slow at both ends.
fn eased(share: i64) -> i64 {
    let square = share * share / 65536;
    square * (3 * 65536 - 2 * share) / 65536
}

fn ratio(raw: i64) -> Ratio {
    Ratio::from_raw(raw.clamp(0, 4 * 65536) as i32)
}

/// Whether something between `source` and `target` is about the units of the seat being watched.
/// Without a seat (`None`, e.g. an unselected spectator), nothing matches.
fn concerns(
    audience: Audience,
    [source, target]: [Option<EntityId>; 2],
    known: impl Fn(EntityId) -> Option<(Option<SlotId>, Team)>,
) -> bool {
    if audience.show_all {
        return true;
    }
    audience.hitter.is_some_and(|seat| {
        let owner = |unit: Option<EntityId>| unit.and_then(&known).and_then(|(owner, _)| owner);
        owner(source) == Some(seat) || owner(target) == Some(seat)
    })
}

/// What a mend gives back of health and of mana. Seated players see mends over any unit in sight;
/// spectators see mends strictly filtered to the selected hero's seat (and none when unselected).
fn mend(
    event: &EventKind,
    audience: Audience,
    known: impl Fn(EntityId) -> Option<(Option<SlotId>, Team)>,
) -> Option<(EntityId, [(FloaterKind, u32); 2])> {
    let &EventKind::Healed {
        source,
        target,
        amount,
        mana,
        ..
    } = event
    else {
        return None;
    };
    if !audience.damage {
        return None;
    }
    if !audience.is_seated
        && !audience.show_all
        && !concerns(audience, [source, Some(target)], known)
    {
        return None;
    }
    let given = [(FloaterKind::Heal, amount), (FloaterKind::Mana, mana)];
    let given = given.map(|(kind, amount)| (kind, amount.max(0).unsigned_abs()));
    Some((target, given))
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
    let own = concerns(audience, [source, Some(target)], known);
    let shown = audience.damage && foreign && own;
    shown.then_some((target, colour(kind), amount as u32, critical))
}

/// What `audience` is shown of an event at this time: a hit, what a mend gives, or gold that the
/// hero of the `earner` gets.
fn strikes(
    event: &EventKind,
    at: i64,
    audience: Audience,
    earner: Option<&PlayerView>,
    known: impl Fn(EntityId) -> Option<(Option<SlotId>, Team)> + Copy,
) -> Vec<Strike> {
    let strike = |target, kind, amount| Strike {
        at,
        target,
        kind,
        amount,
        critical: false,
        earner: None,
        level: 1,
    };
    let mut told = Vec::new();
    if let Some((target, kind, amount, critical)) = hit(event, audience, known) {
        told.push(Strike {
            critical,
            ..strike(target, kind, amount)
        });
    }
    if let Some((target, given)) = mend(event, audience, known) {
        let given = given.into_iter().filter(|&(_, amount)| amount > 0);
        told.extend(given.map(|(kind, amount)| strike(target, kind, amount)));
    }
    if let Some(player) = earner
        && let gold @ 1.. = gold_earned(event, (player.slot, player.team), known)
        && let Some(target) = payer(event, player.unit)
    {
        told.push(Strike {
            earner: player.unit,
            level: player.level,
            ..strike(target, FloaterKind::Gold, gold as u32)
        });
    }
    told
}

/// The unit that gold rises over: the one that fell or was turned into it. A rune pays each hero
/// of a side by itself, so that gold is over the player's `own`, whoever took the rune.
fn payer(event: &EventKind, own: Option<EntityId>) -> Option<EntityId> {
    match event {
        EventKind::Paid { from, .. } => from.or(own),
        EventKind::ItemUsed { caster, target, .. } => target.or(*caster),
        EventKind::Died { unit, .. } => Some(*unit),
        _ => None,
    }
}

impl Stage<'_> {
    /// The point the health bar of `unit` hangs from.
    fn head(&self, unit: &UnitSample<'_>) -> [i64; 3] {
        let at = unit.position();
        let bar = health_bar_z_offset(unit.observation(), self.combat_meta);
        let height = i64::from(unit.elevation(self.terrain).raw) + (i64::from(bar) << 16);
        [i64::from(at.x.raw), i64::from(at.y.raw), height]
    }

    /// Where the game throws words up over `unit`: before it, at the height of its kind.
    fn word(&self, unit: &UnitSample<'_>) -> [i64; 3] {
        let at = unit.position();
        let height = match unit.observation().hero {
            Some(_) => HERO_WORD_HEIGHT,
            None => WORD_HEIGHT,
        };
        [
            i64::from(at.x.raw),
            i64::from(at.y.raw) - (WORD_BEFORE << 16),
            i64::from(unit.elevation(self.terrain).raw) + (height << 16),
        ]
    }

    fn spot(&self, unit: &UnitSample<'_>) -> Spot {
        Spot {
            head: self.head(unit),
            hero: unit.observation().hero.is_some(),
        }
    }
}

impl Strike {
    fn same_number(&self, other: &Self) -> bool {
        self.target == other.target && self.kind == other.kind
    }
}

impl Number {
    /// Whether nothing more can add to it. Each mend has a number of its own, and gold that is past
    /// its largest is on its way out.
    fn closed(&self, now: i64) -> bool {
        now - self.last.at > STACK_MICROS || self.is_mend() || self.is_spent(now)
    }

    fn is_spent(&self, now: i64) -> bool {
        self.last.kind == FloaterKind::Gold && now - self.born > self.stays() / 4
    }

    fn is_mend(&self) -> bool {
        matches!(self.last.kind, FloaterKind::Heal | FloaterKind::Mana)
    }

    /// How long it is shown after the last strike it counted.
    fn stays(&self) -> i64 {
        match self.last.kind {
            FloaterKind::Heal => HEAL_MICROS,
            FloaterKind::Mana => MANA_MICROS,
            FloaterKind::Gold => {
                let level = self.last.level.clamp(*LEVELS.start(), *LEVELS.end());
                GOLD_MICROS - GOLD_MICROS_A_LEVEL * i64::from(level - LEVELS.start())
            }
            _ => STACK_MICROS + LEAVE_MICROS,
        }
    }

    fn gone(&self, now: i64) -> bool {
        let since = match self.last.kind {
            FloaterKind::Gold => self.born,
            _ => self.last.at,
        };
        now - since >= self.stays()
    }

    fn count(&mut self, strike: Strike) {
        self.total = self.total.saturating_add(strike.amount);
        self.critical |= strike.critical;
        self.last = strike;
    }

    /// Two numbers never start at quite the same place, and always at the same one in a replay.
    fn spread(&self) -> [i64; 2] {
        let seed = (u64::from(self.last.target.index()) << 32)
            | (u64::from(self.last.kind as u8) << 24)
            | (u64::from(self.order) % (1 << 24));
        let mixed = (seed ^ (seed >> 29)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mixed = (mixed ^ (mixed >> 32)).wrapping_mul(0x94d0_49bb_1331_11eb);
        let side = |shift: u32, reach: i64| {
            let steps = (2 * reach + 1) as u64;
            (((mixed >> shift) & 0xffff) % steps) as i64 - reach
        };
        [side(8, SPREAD[0]), side(32, SPREAD[1])]
    }

    /// How much larger it is drawn than its type. Damage jumps at each strike; gold grows from nothing
    /// and shrinks to nothing, slowly at first.
    fn scale(&self, now: i64) -> i64 {
        if self.is_mend() {
            return 65536;
        }
        if self.last.kind == FloaterKind::Gold {
            let (age, whole) = (now - self.born, self.stays());
            let grows = whole / 4;
            if age < grows {
                return biased(share(age, grows), GOLD_GROW_BIAS);
            }
            let spent = share(age - grows, whole - grows);
            return 65536 - biased(spent, GOLD_SHRINK_BIAS);
        }
        let peak = if self.last.critical { 65536 } else { 26214 };
        let since_hit = share(now - self.last.at, PUNCH_MICROS);
        65536 + peak - peak * settle(since_hit) / 65536
    }

    /// Half the width and the height of it as it is drawn now. Digits of Radiance and its plus are
    /// three fifths as wide as the type is large, and three quarters as high.
    fn half(&self, now: i64) -> [i64; 2] {
        // The sizes of `floaters.css`.
        let size = match self.last.kind {
            FloaterKind::Gold => 32,
            _ if self.critical => 25,
            _ => 18,
        };
        let plus = i64::from(self.last.kind == FloaterKind::Gold);
        let digits = i64::from(self.total.checked_ilog10().unwrap_or(0)) + 1;
        let whole = [(plus + digits) * size * 3 / 5, size * 3 / 4];
        whole.map(|whole| (whole / 2 + EDGE) * self.scale(now) / 65536 + 1)
    }

    /// How much of its way off the screen is behind it, from zero to one.
    fn leaving(&self, now: i64) -> i64 {
        if self.is_mend() {
            let faded = now - self.last.at - HEAL_WHOLE_MICROS;
            return share(faded, self.stays() - HEAL_WHOLE_MICROS);
        }
        if self.last.kind == FloaterKind::Gold {
            return eased(share(now - self.born, self.stays()));
        }
        share(now - self.last.at - STACK_MICROS, LEAVE_MICROS)
    }

    /// How far it has come up since it began, with nothing in its way.
    fn rise(&self, now: i64) -> i64 {
        if self.last.kind == FloaterKind::Gold {
            return GOLD_RISE * settle(share(now - self.born, GOLD_RISE_MICROS)) / 65536;
        }
        let entered = settle(share(now - self.born, ENTER_MICROS));
        (ENTER_RISE * entered + LEAVE_RISE * self.leaving(now)) / 65536
    }

    /// How far damage reaches to each side of its column, and above the place it began at.
    fn reach(&self, now: i64) -> [i64; 2] {
        let [across, up] = self.half(now);
        [across, up + self.rise(now)]
    }

    /// How far from its own the middle of a number has to be along an axis to clear `damage` that
    /// has this reach, wherever the two were spread to.
    fn clearance(&self, now: i64, damage: Option<[i64; 2]>, axis: usize) -> i64 {
        damage.map_or(0, |damage| {
            damage[axis] + self.half(now)[axis] + 2 * SPREAD[axis]
        })
    }

    /// How high it is, around the damage over the same target that has this reach. Gold keeps above
    /// that damage, also while it leaves, and never sinks.
    fn lifted(&self, now: i64, damage: Option<[i64; 2]>) -> i64 {
        let rise = self.rise(now);
        match self.last.kind {
            FloaterKind::Gold => rise.max(self.clearance(now, damage, 1)).max(self.risen),
            _ => rise,
        }
    }

    /// Where it is drawn, around the damage over the same target that has this `reach`.
    fn pose(&self, now: i64, damage: Option<[i64; 2]>) -> Pose {
        if self.is_mend() {
            let age = now - self.born;
            let gone = |speed: i64| speed * age / 1_000_000;
            let offset = match self.last.kind {
                FloaterKind::Mana => [
                    MANA_START[0] + gone(MANA_SPEED[0]),
                    MANA_START[1] + gone(MANA_SPEED[1]) - gone(gone(MANA_PULL)),
                ],
                _ => [0, -gone(HEAL_SPEED)],
            };
            return Pose {
                offset,
                scale: ratio(65536),
                opacity: ratio(65536 - self.leaving(now)),
            };
        }
        let [x, y] = self.spread();
        // Each kind of damage has a column of its own over the target.
        let aside = self.clearance(now, damage, 0).max(KIND_APART);
        let column = match self.last.kind {
            FloaterKind::Physical | FloaterKind::Gold => 0,
            FloaterKind::Heal | FloaterKind::Mana => 0,
            FloaterKind::Magical => aside,
            FloaterKind::Pure => -aside,
        };
        Pose {
            offset: [column + x, y - self.lifted(now, damage) - ABOVE_BAR],
            scale: ratio(self.scale(now)),
            opacity: ratio(65536 - self.leaving(now)),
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
        let key = (audience.is_seated, audience.show_all, audience.hitter);
        if self.audience != Some(key) {
            self.ahead.clear();
            self.numbers.clear();
            self.outcries.clear();
            self.shown.clear();
            self.audience = Some(key);
        }
        let known = |id: EntityId| {
            let seen = view.unit(id).map(|unit| (unit.owner, unit.team));
            seen.or_else(|| self.body(id).map(|body| (body.owner, body.team)))
        };
        let earner = audience.earner.and_then(|seat| view.player(seat));
        let events = tick.facts().map(|fact| fact.event());
        let told = events.flat_map(|event| strikes(event, at.micros(), audience, earner, known));
        let told: Vec<_> = told.collect();
        let own = |unit: EntityId| {
            let owner = known(unit).and_then(|(owner, _)| owner);
            audience.show_all || owner.is_some() && owner == audience.hitter
        };
        let events = tick.facts().filter(|_| audience.damage);
        let cries = events.filter_map(|fact| outcry::told(fact.event(), own));
        let cries: Vec<_> = cries.collect();
        self.outcries.hear(at.micros(), cries);
        for strike in told {
            if self.ahead.len() == MAX_AHEAD {
                self.ahead.pop_front();
            }
            self.ahead.push_back(strike);
        }
    }

    /// Bring the numbers to the time `stage` shows and find their places on it.
    pub(crate) fn advance(&mut self, stage: &Stage<'_>) {
        let now = stage.frame.game_time().micros();
        self.turn_to(stage.frame.presented().scope(), now);
        self.follow(stage);
        while let Some(strike) = self.ahead.pop_front_if(|strike| strike.at <= now) {
            self.land(strike, |strike, all| all.place(strike, stage));
        }
        self.lift();
        self.draw(stage);
        self.remember(stage);
    }

    /// The match goes on at this time out of sight. What is thrown up meanwhile was not seen, and
    /// what was in the air does not come up from its middle once the match is in sight again.
    pub(crate) fn look_away(&mut self, now: i64) {
        self.outcries.forget_begun(now);
    }

    /// What the blows of the picture throw up over whom they were struck at.
    pub(crate) fn outcries(&mut self, stage: &Stage<'_>) -> Vec<Marker> {
        let mut outcries = std::mem::take(&mut self.outcries);
        let markers = outcries.aloft(self.now, |unit| {
            let seen = stage.frame.unit(unit).map(|unit| stage.word(&unit));
            let place = seen.or_else(|| self.body(unit).map(|body| body.word))?;
            Some(place.map(|raw| raw as f32 / 65536.0))
        });
        self.outcries = outcries;
        markers
    }

    /// The picture shows this moment of this match now.
    fn turn_to(&mut self, epoch: (u64, u64), now: i64) {
        self.enter(epoch);
        // It went back, so what is on screen has not happened yet.
        if now < self.now {
            self.numbers.clear();
            self.outcries.forget_begun(self.now);
        }
        self.now = now;
        self.numbers.retain(|number| !number.gone(now));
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
            if let Some(unit) = stage.frame.unit(number.last.target)
                && unit.observation().hp > 0
            {
                number.head = stage.head(&unit);
            }
        }
    }

    /// Where a number starts: over its target, where that was on the last picture of it, or over
    /// the hero that earns the gold of something never seen.
    fn place(&self, strike: &Strike, stage: &Stage<'_>) -> Option<Spot> {
        let seen = |id: EntityId| {
            let unit = stage.frame.unit(id).map(|unit| stage.spot(&unit));
            unit.or_else(|| self.body(id).map(|body| body.spot))
        };
        seen(strike.target).or_else(|| strike.earner.and_then(seen))
    }

    /// Count `strike`, in a number that is still open or in a new one where `place` puts it.
    fn land(&mut self, strike: Strike, place: impl FnOnce(&Strike, &Self) -> Option<Spot>) {
        if self.now - strike.at >= STACK_MICROS {
            return;
        }
        let open = |number: &&mut Number| {
            number.last.same_number(&strike)
                && !number.is_mend()
                && strike.at - number.last.at <= STACK_MICROS
        };
        if let Some(number) = self.numbers.iter_mut().rev().find(open) {
            number.count(strike);
            return;
        }
        let Some(spot) = place(&strike, self) else {
            return;
        };
        if strike.kind == FloaterKind::Gold {
            // Gold rises to where an older blow on the same target is just leaving.
            let leaves = |number: &Number| {
                number.last.target == strike.target && number.closed(strike.at) && !number.is_mend()
            };
            self.numbers.retain(|number| !leaves(number));
        }
        let dear = spot.hero || strike.kind == FloaterKind::Gold;
        let Some(label) = self.free_label(dear) else {
            return;
        };
        self.numbers.push(Number {
            last: strike,
            total: strike.amount,
            critical: strike.critical,
            dear,
            label,
            born: strike.at,
            order: self.count,
            head: spot.head,
            risen: 0,
        });
        self.count = self.count.wrapping_add(1);
    }

    /// A label for a new number. When all are taken one gets that of a number that is leaving, and
    /// a `dear` one that of any other that is not. A number that still adds up is worth more than
    /// another one like it.
    fn free_label(&mut self, dear: bool) -> Option<usize> {
        let mut taken = [false; MAX_FLOATERS];
        for number in &self.numbers {
            taken[number.label] = true;
        }
        if let Some(free) = taken.iter().position(|taken| !taken) {
            return Some(free);
        }
        let now = self.now;
        let numbers = self.numbers.iter().enumerate();
        let spare = numbers.filter(|(_, number)| number.closed(now) || (dear && !number.dear));
        let (first, _) = spare.min_by_key(|(_, number)| {
            (
                !number.closed(now),
                number.dear,
                number.last.at,
                number.order,
            )
        })?;
        Some(self.numbers.remove(first).label)
    }

    /// Take each number to the height it has now.
    fn lift(&mut self) {
        for index in 0..self.numbers.len() {
            let number = &self.numbers[index];
            let risen = number.lifted(self.now, self.damage_around(number));
            self.numbers[index].risen = risen;
        }
    }

    fn draw(&mut self, stage: &Stage<'_>) {
        self.shown.clear();
        for number in &self.numbers {
            let Some(([x, y], _)) = stage.camera.project_screen_q6(number.head) else {
                continue;
            };
            let pose = number.pose(self.now, self.damage_around(number));
            let height = i64::from(stage.viewport[1]);
            let [dx, dy] = pose
                .offset
                .map(|offset| (offset * 64 * height / SCREEN_HEIGHT) as i32);
            self.shown.push(Floater {
                label: number.label,
                center_q6: [x.saturating_add(dx), y.saturating_add(dy)],
                kind: number.last.kind,
                amount: number.total,
                critical: number.critical,
                scale: pose.scale,
                opacity: pose.opacity,
            });
        }
    }

    /// The reach of what `number` keeps clear of over its target: of the latest white number, and
    /// for gold of all damage.
    fn damage_around(&self, number: &Number) -> Option<[i64; 2]> {
        let same = |other: &&Number| other.last.target == number.last.target;
        let mut over = self.numbers.iter().filter(same);
        if number.last.kind != FloaterKind::Gold {
            let white = over.rfind(|other| other.last.kind == FloaterKind::Physical);
            return white.map(|white| white.reach(self.now));
        }
        let damage = over.filter(|other| other.last.kind.is_damage());
        let reach = damage.map(|damage| damage.reach(self.now));
        reach.reduce(|a, b| [a[0].max(b[0]), a[1].max(b[1])])
    }

    fn remember(&mut self, stage: &Stage<'_>) {
        // The world lets go of a unit as soon as its fall is received, and the picture gets to
        // that fall a tick or two later.
        let (ahead, outcries) = (&self.ahead, &self.outcries);
        self.bodies.retain(|body| {
            let named =
                |strike: &Strike| strike.target == body.id || strike.earner == Some(body.id);
            let is_named = ahead.iter().any(named) || outcries.wait_for(body.id);
            is_named && stage.frame.unit(body.id).is_none()
        });
        self.bodies.extend(stage.frame.units().map(|unit| {
            let seen = unit.observation();
            Body {
                id: seen.id,
                owner: seen.owner,
                team: seen.team,
                spot: stage.spot(&unit),
                word: stage.word(&unit),
            }
        }));
    }

    fn body(&self, id: EntityId) -> Option<&Body> {
        self.bodies.iter().find(|body| body.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::{outcry::Cry, *};

    const TARGET: EntityId = EntityId::new(7, 1);
    const CREEP: Spot = Spot {
        head: [1, 2, 3],
        hero: false,
    };
    const HERO: Spot = Spot {
        hero: true,
        ..CREEP
    };

    fn strike(at_millis: i64, kind: FloaterKind, amount: u32) -> Strike {
        Strike {
            at: at_millis * 1000,
            target: TARGET,
            kind,
            amount,
            critical: false,
            earner: None,
            level: 1,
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
                    spot: CREEP,
                    word: CREEP.head,
                }],
                ..CombatFloaters::default()
            })
        }

        fn land(&mut self, strike: Strike) {
            self.0.now = strike.at;
            let place = |strike: &Strike, all: &CombatFloaters| {
                let seen = |id| all.body(id).map(|body| body.spot);
                seen(strike.target).or_else(|| strike.earner.and_then(seen))
            };
            self.0.land(strike, place);
        }

        /// What is on screen at a time: kind, total and whether it was critical.
        fn at(&mut self, millis: i64) -> Vec<(FloaterKind, u32, bool)> {
            self.0.now = millis * 1000;
            let now = self.0.now;
            self.0.numbers.retain(|number| !number.gone(now));
            let numbers = self.0.numbers.iter();
            numbers
                .map(|number| (number.last.kind, number.total, number.critical))
                .collect()
        }

        /// A strike on a target of its own that stands at `spot`.
        fn land_on(&mut self, target: u32, spot: Spot, strike: Strike) {
            self.0.now = strike.at;
            let target = EntityId::new(100 + target, 1);
            self.0.land(Strike { target, ..strike }, |_, _| Some(spot));
        }
    }

    const OWN: EntityId = EntityId::new(3, 0);
    const SEAT: SlotId = SlotId::of::<2>();

    fn owner_of(id: EntityId) -> Option<(Option<SlotId>, Team)> {
        Some(if id == OWN {
            (Some(SEAT), Team::Radiant)
        } else {
            (None, Team::Dire)
        })
    }

    fn damage(source: EntityId, target: EntityId) -> EventKind {
        EventKind::Damaged {
            source: Some(source),
            inflictor: None,
            target,
            amount: 40,
            kind: DamageKind::Physical,
            removal: false,
            critical: false,
        }
    }

    #[test]
    fn a_player_is_shown_damage_that_the_units_of_the_player_deal_and_take() {
        let audience = Audience {
            hitter: Some(SEAT),
            damage: true,
            ..Audience::default()
        };
        let other = EntityId::new(9, 0);
        let shown = |source, target| hit(&damage(source, target), audience, owner_of).is_some();
        assert!(shown(OWN, TARGET), "dealt");
        assert!(shown(TARGET, OWN), "taken");
        assert!(!shown(TARGET, other), "between others");
    }

    #[test]
    fn a_mend_has_a_number_of_its_own_and_mana_another() {
        let seated = Audience {
            hitter: Some(SEAT),
            earner: Some(SEAT),
            is_seated: true,
            damage: true,
            ..Audience::default()
        };
        let healed = EventKind::Healed {
            source: Some(TARGET),
            target: TARGET,
            amount: 250,
            mana: 150,
            inflictor: None,
        };
        let given = [(FloaterKind::Heal, 250), (FloaterKind::Mana, 150)];
        assert_eq!(mend(&healed, seated, owner_of), Some((TARGET, given)));
        let mut bench = Bench::new();
        bench.land(strike(0, FloaterKind::Heal, 250));
        bench.land(strike(100, FloaterKind::Heal, 100));
        let shown = [
            (FloaterKind::Heal, 250, false),
            (FloaterKind::Heal, 100, false),
        ];
        assert_eq!(bench.at(200), shown);
        assert_eq!(bench.at(1350), shown[1..]);
        assert_eq!(bench.at(1500), []);
    }

    #[test]
    fn mana_comes_out_left_under_the_bar_and_goes_back_up_behind_it() {
        let mut bench = Bench::new();
        bench.land(strike(0, FloaterKind::Mana, 85));
        let number = bench.0.numbers[0];
        let places = [0, 250, 600, 1_000].map(|at| number.pose(at * 1000, None).offset);
        assert_eq!(places, [[-24, 6], [-29, 11], [-36, 8], [-45, -9]]);
        assert_eq!(bench.at(1_099), [(FloaterKind::Mana, 85, false)]);
        assert_eq!(bench.at(1_100), []);
    }

    #[test]
    fn gold_takes_the_place_of_a_blow_that_leaves_and_of_no_mend() {
        let mut bench = Bench::new();
        bench.land(strike(0, FloaterKind::Physical, 50));
        bench.land(strike(1_000, FloaterKind::Heal, 250));
        bench.land(strike(1_000, FloaterKind::Mana, 150));
        bench.land(strike(1_100, FloaterKind::Gold, 41));
        let shown = [
            (FloaterKind::Heal, 250, false),
            (FloaterKind::Mana, 150, false),
            (FloaterKind::Gold, 41, false),
        ];
        assert_eq!(bench.at(1_100), shown);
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
            .map(|n| n.pose(0, None).offset[0])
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
            let pose = bench.0.numbers[0].pose((500 + since) * 1000, None);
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
        let pose = |millis: i64| bench.0.numbers[0].pose(millis * 1000, None);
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
    fn a_plain_hit_after_a_critical_one_jumps_like_a_plain_one_and_the_number_stays_large() {
        let mut bench = Bench::new();
        bench.land(Strike {
            critical: true,
            ..strike(0, FloaterKind::Physical, 50)
        });
        bench.land(strike(500, FloaterKind::Physical, 50));
        let scale = bench.0.numbers[0].pose(500_000, None).scale.raw();
        assert_eq!(scale, 91_750);
        assert_eq!(bench.at(500), [(FloaterKind::Physical, 100, true)]);
    }

    #[test]
    fn five_waves_over_sixty_creeps_add_up_on_as_many_as_there_are_labels() {
        let mut bench = Bench::new();
        for (wave, target) in (0..5).flat_map(|wave| (0..60).map(move |target| (wave, target))) {
            let wave = strike(wave * 200, FloaterKind::Magical, 10);
            bench.land_on(target, CREEP, wave);
        }
        let shown = bench.at(800);
        assert_eq!(shown, [(FloaterKind::Magical, 50, false); MAX_FLOATERS]);
        let first = bench.0.numbers.iter().map(|number| number.last.target);
        assert!(first.eq((0..MAX_FLOATERS as u32).map(|target| EntityId::new(100 + target, 1))));
    }

    #[test]
    fn a_hero_and_gold_take_the_label_of_the_creep_hit_longest_ago() {
        let mut bench = Bench::new();
        for target in 0..MAX_FLOATERS as u32 {
            let at = i64::from(target);
            bench.land_on(target, CREEP, strike(at, FloaterKind::Physical, 1));
        }
        let given = [0, 1].map(|index| bench.0.numbers[index].label);
        bench.land_on(200, HERO, strike(60, FloaterKind::Physical, 70));
        bench.land_on(201, CREEP, strike(61, FloaterKind::Gold, 41));
        let last = bench.0.numbers[MAX_FLOATERS - 2..].iter();
        let last: Vec<_> = last.map(|number| (number.total, number.label)).collect();
        assert_eq!(last, [(70, given[0]), (41, given[1])]);
        let creeps = bench.0.numbers.iter().filter(|number| !number.dear);
        assert_eq!(creeps.map(|number| number.last.at).min(), Some(2000));
    }

    #[test]
    fn a_screen_full_of_heroes_gives_up_only_a_number_that_is_leaving() {
        let mut bench = Bench::new();
        for target in 0..MAX_FLOATERS as u32 {
            let at = i64::from(target);
            bench.land_on(target, HERO, strike(at, FloaterKind::Physical, 1));
        }
        let hit = |at| strike(at, FloaterKind::Physical, 70);
        bench.land_on(200, HERO, hit(900));
        assert!(bench.0.numbers.iter().all(|number| number.total == 1));
        bench.land_on(200, CREEP, hit(902));
        let first = bench.0.numbers.iter().map(|number| number.last.at).min();
        assert_eq!((bench.0.numbers.len(), first), (MAX_FLOATERS, Some(1000)));
        assert_eq!(bench.0.numbers[MAX_FLOATERS - 1].total, 70);
    }

    #[test]
    fn numbers_keep_their_labels_while_others_come_and_go() {
        let mut bench = Bench::new();
        bench.0.turn_to((0, 0), 0);
        for target in 0..12 {
            let at = i64::from(target) * 100;
            bench.land_on(target, CREEP, strike(at, FloaterKind::Physical, 1));
        }
        let labels = |bench: &Bench| -> BTreeMap<EntityId, usize> {
            let numbers = bench.0.numbers.iter();
            numbers
                .map(|number| (number.last.target, number.label))
                .collect()
        };
        let mut before = labels(&bench);
        assert_eq!(before.len(), 12);
        for at in 0..11 {
            bench.0.turn_to((0, 0), (1500 + at * 100) * 1000);
            bench.land_on(
                50 + at as u32,
                CREEP,
                strike(1500 + at * 100, FloaterKind::Pure, 1),
            );
            let now = labels(&bench);
            let stayed = now.iter().filter(|(target, _)| before.contains_key(target));
            assert!(stayed.clone().count() > 0);
            assert!(
                stayed
                    .into_iter()
                    .all(|(target, label)| before[target] == *label)
            );
            let distinct: std::collections::BTreeSet<_> = now.values().collect();
            assert_eq!(distinct.len(), now.len());
            before = now;
        }
    }

    #[test]
    fn large_numbers_push_the_ones_around_them_away_at_every_size() {
        let white = |critical, total, order| Number {
            last: Strike {
                critical,
                ..strike(0, FloaterKind::Physical, total)
            },
            total,
            critical,
            dear: true,
            label: 0,
            born: 0,
            order,
            head: [0; 3],
            risen: 0,
        };
        let beside = |kind, total, order| Number {
            last: strike(0, kind, total),
            ..white(false, total, order)
        };
        let orders = 0..60;
        for (order, total) in orders.flat_map(|order| [7, 812, 2155, 99_999].map(|n| (order, n))) {
            for at in (0..1400).step_by(33).map(|millis| millis * 1000) {
                let white = white(true, total, order);
                let half = white.half(at);
                let reach = white.reach(at);
                let [x, y] = white.pose(at, None).offset;
                for kind in [FloaterKind::Magical, FloaterKind::Pure, FloaterKind::Gold] {
                    let other = beside(kind, 1280, order + 7);
                    let [other_x, other_y] = other.pose(at, Some(reach)).offset;
                    let other_half = other.half(at);
                    let apart = [(x - other_x).abs(), (y - other_y).abs()];
                    let clear = (0..2).any(|axis| apart[axis] >= half[axis] + other_half[axis]);
                    assert!(clear, "{total} and {kind:?} at {at}: {apart:?}");
                }
            }
        }
    }

    #[test]
    fn gold_grows_rises_and_shrinks_as_a_recording_of_the_game_shows() {
        let mut bench = Bench::new();
        // Of a hero whose gold stays for as long as it did in that recording.
        bench.land(Strike {
            level: 11,
            ..strike(0, FloaterKind::Gold, 35)
        });
        let pose = |millis: i64| bench.0.numbers[0].pose(millis * 1000, None);
        let start = pose(0).offset[1];
        // Milliseconds and pixels up, measured in pictures of the game. There it falls after that,
        // through the damage; here it stays up.
        for (millis, up) in [(220, 38), (300, 48), (440, 58), (550, 60)] {
            let pose = pose(millis);
            assert!(
                (start - pose.offset[1] - up).abs() <= 1,
                "{millis}: {pose:?}"
            );
        }
        // Milliseconds and percent of its full size, measured in the same pictures.
        for (millis, size) in [
            (220, 84),
            (300, 95),
            (440, 100),
            (550, 100),
            (960, 84),
            (1060, 74),
        ] {
            let drawn = i64::from(pose(millis).scale.raw()) * 100 / 65536;
            assert!((drawn - size).abs() <= 3, "{millis}: {drawn}");
        }
    }

    /// Milliseconds from its first picture to its last, filmed in the game.
    #[test]
    fn gold_goes_sooner_the_higher_the_level_of_the_hero_who_gets_it() {
        let filmed = [
            (1, 2240),
            (2, 2180),
            (3, 2160),
            (6, 2000),
            (18, 1420),
            (25, 1110),
            (30, 1110),
        ];
        for (level, millis) in filmed {
            let mut bench = Bench::new();
            bench.land(Strike {
                level,
                ..strike(0, FloaterKind::Gold, 35)
            });
            let is_shown = [millis - 5, millis + 45].map(|at| !bench.at(at).is_empty());
            assert_eq!(is_shown, [true, false], "level {level}");
        }
    }

    #[test]
    fn gold_stays_above_every_kind_of_damage_over_what_paid_it_and_never_sinks() {
        let kinds = [
            FloaterKind::Physical,
            FloaterKind::Magical,
            FloaterKind::Pure,
        ];
        let before = [0, 200, 300, 500, 800];
        for (kind, before) in kinds.iter().flat_map(|kind| before.map(|n| (*kind, n))) {
            let mut bench = Bench::new();
            bench.land(strike(0, kind, 40));
            bench.land(strike(1000 - before, kind, 40));
            bench.land(strike(1000, FloaterKind::Gold, 35));
            let mut last = i64::MAX;
            for millis in (1000..2400).step_by(33) {
                bench.at(millis);
                bench.0.lift();
                let at = bench.0.now;
                let pose = |n: &Number| n.pose(at, bench.0.damage_around(n)).offset[1];
                let (gold, damage): (Vec<_>, Vec<_>) = {
                    let numbers = bench.0.numbers.iter();
                    numbers.partition(|number| number.last.kind == FloaterKind::Gold)
                };
                let height = pose(gold[0]);
                assert!(
                    height <= last,
                    "{kind:?} {before} at {at}: sinks to {height}"
                );
                last = height;
                for blow in damage {
                    let apart = blow.half(at)[1] + gold[0].half(at)[1];
                    let clear = pose(blow) - height >= apart;
                    assert!(clear, "{kind:?} {before} at {at}: {height}");
                }
            }
        }
    }

    #[test]
    fn the_picture_going_back_or_to_another_match_takes_the_numbers_with_it() {
        let shown = |epoch, millis: i64| {
            let mut bench = Bench::new();
            bench.0.turn_to((1, 1), 4_000_000);
            bench.land_on(0, CREEP, strike(4000, FloaterKind::Physical, 50));
            bench.0.turn_to(epoch, millis * 1000);
            bench.0.numbers.len()
        };
        assert_eq!(shown((1, 1), 4100), 1);
        assert_eq!(shown((1, 1), 3999), 0);
        assert_eq!([shown((1, 2), 4100), shown((2, 1), 4100)], [0, 0]);
    }

    #[test]
    fn the_picture_going_back_takes_the_words_it_has_shown_and_none_that_are_yet_to_come() {
        let mut bench = Bench::new();
        let floaters = &mut bench.0;
        floaters.turn_to((1, 1), 4_000_000);
        for at in [3_900_000, 4_200_000] {
            floaters.outcries.hear(at, [(TARGET, Cry::Miss)]);
        }
        let mut aloft = |now: i64| {
            floaters.turn_to((1, 1), now);
            let words = floaters.outcries.aloft(now, |_| Some([0.0; 3]));
            words.iter().map(|word| word.key).collect::<Vec<_>>()
        };
        assert_eq!(aloft(4_000_000), [0]);
        assert_eq!(aloft(3_950_000), [0_u64; 0]);
        assert_eq!(aloft(4_300_000), [1]);
    }

    #[test]
    fn gold_of_a_rune_is_over_the_players_hero_and_other_gold_over_what_paid_it() {
        let [_taker, own] = [1, 2].map(|id| EntityId::new(id, 1));
        let rune_paid = EventKind::Paid {
            to: SlotId::of::<0>(),
            team: Team::Radiant,
            payment: dotaoss_proto::Payment::Gold {
                amount: 40,
                gross: 40,
                why: dotaoss_proto::GoldWhy::Rune,
            },
            from: None,
        };
        assert_eq!(payer(&rune_paid, Some(own)), Some(own));
        assert_eq!(payer(&rune_paid, None), None);
        let nothing = damaged(Some(1), 7, 30, DamageKind::Pure);
        assert_eq!(payer(&nothing, Some(own)), None);
    }

    #[test]
    fn a_strike_told_long_after_it_happened_is_not_shown() {
        let mut bench = Bench::new();
        bench.0.now = 10_000_000;
        let place = |_: &Strike, _: &CombatFloaters| Some(CREEP);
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
            1 | 2 => Some((Some(SlotId::of::<0>()), Team::Radiant)),
            3 => Some((Some(SlotId::of::<5>()), Team::Dire)),
            _ => None,
        }
    }

    #[test]
    fn unselected_spectator_sees_no_damage_or_heal_and_selected_hero_spectator_filters_both() {
        let seated = Audience {
            hitter: Some(SlotId::of::<0>()),
            earner: Some(SlotId::of::<0>()),
            is_seated: true,
            damage: true,
            ..Audience::default()
        };
        let spectator_unselected = Audience {
            hitter: None,
            earner: None,
            is_seated: false,
            damage: true,
            ..Audience::default()
        };
        let spectator_selected = Audience {
            hitter: Some(SlotId::of::<0>()),
            earner: Some(SlotId::of::<0>()),
            is_seated: false,
            damage: true,
            ..Audience::default()
        };
        let shown_damage = |audience| {
            let sources = [Some(1), Some(2), Some(3), Some(9), None];
            sources.map(|source| {
                let event = damaged(source, 7, 30, DamageKind::Physical);
                hit(&event, audience, known).is_some()
            })
        };
        assert_eq!(shown_damage(seated), [true, true, false, false, false]);
        assert_eq!(shown_damage(spectator_unselected), [false; 5]);
        assert_eq!(
            shown_damage(spectator_selected),
            [true, true, false, false, false]
        );
        let heal = |source: Option<u32>, target: u32| EventKind::Healed {
            source: source.map(|id| EntityId::new(id, 1)),
            target: EntityId::new(target, 1),
            amount: 120,
            mana: 45,
            inflictor: None,
        };
        // Unselected spectator sees zero heals/mana for any unit.
        assert_eq!(mend(&heal(Some(1), 1), spectator_unselected, known), None);
        assert_eq!(mend(&heal(Some(3), 3), spectator_unselected, known), None);
        // Selected hero spectator sees heals involving selected seat (dealt or received) and hides others.
        assert!(mend(&heal(Some(1), 1), spectator_selected, known).is_some());
        assert!(mend(&heal(Some(3), 1), spectator_selected, known).is_some());
        assert!(mend(&heal(Some(1), 3), spectator_selected, known).is_some());
        assert_eq!(mend(&heal(Some(3), 3), spectator_selected, known), None);
        assert_eq!(mend(&heal(Some(9), 7), spectator_selected, known), None);
        // Seated player still sees enemy mends in sight.
        assert!(mend(&heal(Some(3), 3), seated, known).is_some());
        let hidden = Audience {
            damage: false,
            ..spectator_selected
        };
        assert_eq!(shown_damage(hidden), [false; 5]);
        assert_eq!(mend(&heal(Some(1), 1), hidden, known), None);
    }

    #[test]
    fn nothing_and_what_a_unit_does_to_itself_are_no_hits() {
        let own = Audience {
            hitter: Some(SlotId::of::<0>()),
            earner: Some(SlotId::of::<0>()),
            is_seated: true,
            damage: true,
            ..Audience::default()
        };
        let hits = [
            damaged(Some(1), 7, 0, DamageKind::Physical),
            damaged(Some(1), 7, -4, DamageKind::Physical),
            damaged(Some(1), 1, 40, DamageKind::Physical),
        ];
        assert!(hits.iter().all(|event| hit(event, own, known).is_none()));
    }

    #[test]
    fn each_kind_of_damage_has_its_own_colour() {
        let own = Audience {
            hitter: Some(SlotId::of::<0>()),
            earner: Some(SlotId::of::<0>()),
            is_seated: true,
            damage: true,
            ..Audience::default()
        };
        let kinds = [DamageKind::Physical, DamageKind::Magical, DamageKind::Pure];
        let colours = kinds.map(|kind| hit(&damaged(Some(1), 7, 5, kind), own, known));
        let expected = [
            FloaterKind::Physical,
            FloaterKind::Magical,
            FloaterKind::Pure,
        ];
        let target = EntityId::new(7, 1);
        assert_eq!(colours, expected.map(|kind| Some((target, kind, 5, false))));
    }
}
