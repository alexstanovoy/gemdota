//! Which of the items that are switched are on. The view does not say so of an item in a bag, but
//! other facts settle it: every use of one that is seen, and what its aura does to those around. What
//! none of them settles stays open, and is never taken for either side.
use alloc::collections::{BTreeMap, BTreeSet};
use dotaoss_core::{ItemAura, UseSpec, Whom, item_def, kind_def, rules::INVENTORY_SLOTS};
use dotaoss_proto::{
    EntityId, EventKind, Fixed, Inflictor, ItemId, ItemView, SlotId, StatusFlags, Team, UnitKind,
    UnitView, WorldView,
};

/// More than the seats of a match can have of them.
const MAX_SWITCHES: usize = 64;
/// An item by the seat that bought it, as it goes from the stash to a courier and to a hero.
type Key = (SlotId, ItemId);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Known {
    Is(bool),
    /// As it was at the first view, or the other way round. The ticks before that can settle it.
    AsAtFirst {
        flipped: bool,
    },
    /// It may have been switched where nobody told of it.
    Lost,
}

impl Known {
    fn flipped(self) -> Self {
        match self {
            Self::Is(on) => Self::Is(!on),
            Self::AsAtFirst { flipped } => Self::AsAtFirst { flipped: !flipped },
            Self::Lost => Self::Lost,
        }
    }

    /// The same, by what was known at the first view.
    fn after(self, first: Self) -> Self {
        match self {
            Self::AsAtFirst { flipped: false } => first,
            Self::AsAtFirst { flipped: true } => first.flipped(),
            settled => settled,
        }
    }
}

/// What a run of views and their events tells of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Switches(BTreeMap<Key, Known>);

impl Switches {
    /// Whether an item is on, if that is settled.
    #[must_use]
    pub fn is_on(&self, item: &ItemView) -> Option<bool> {
        match self.0.get(&(item.owner, item.id))? {
            Known::Is(on) => Some(*on),
            Known::AsAtFirst { .. } | Known::Lost => None,
        }
    }

    /// Whether the ticks before the first view could settle more.
    #[must_use]
    pub fn is_open(&self) -> bool {
        let mut known = self.0.values();
        known.any(|known| matches!(known, Known::AsAtFirst { .. }))
    }

    /// Settles by a run that ended with the first view of this one what this one left open.
    pub(crate) fn settle(&mut self, before: &Self) {
        for (key, known) in &mut self.0 {
            if let Some(first) = before.0.get(key) {
                *known = known.after(*first);
            }
        }
    }

    /// What is known after one more view, and all that happened since the one before it. What
    /// happened up to the first view is not asked for: it is already as that view has it.
    #[must_use]
    pub fn read<'a>(
        &self,
        before: Option<&WorldView>,
        view: &WorldView,
        events: impl Iterator<Item = &'a EventKind>,
    ) -> Self {
        let mut next = self.clone();
        for item in switched_items(view) {
            let key = (item.owner, item.id);
            if !next.0.contains_key(&key) && next.0.len() < MAX_SWITCHES {
                next.0.insert(key, first_seen(before, view, item));
            }
        }
        if next.0.is_empty() {
            return next;
        }
        let mut switched = BTreeSet::new();
        if let Some(before) = before {
            for (caster, item) in events.filter_map(used) {
                let user = view.unit(caster).or_else(|| before.unit(caster));
                let owner = user.and_then(|unit| unit.owner);
                for (key, known) in &mut next.0 {
                    if key.1 == item && owner.is_none_or(|owner| owner == key.0) {
                        *known = owner.map_or(Known::Lost, |_| known.flipped());
                        switched.insert(*key);
                    }
                }
            }
        }
        for (key, known) in &mut next.0 {
            if !is_followed(view, *key) {
                *known = Known::Lost;
            } else if !switched.contains(key)
                && let Some(on) = is_seen_on(before, view, *key)
            {
                *known = Known::Is(on);
            }
        }
        next
    }
}

/// What is known of an item that no view had before. Each of them is on when it is bought.
fn first_seen(before: Option<&WorldView>, view: &WorldView, item: &ItemView) -> Known {
    let as_at_first = Known::AsAtFirst { flipped: false };
    let Some(before) = before else {
        return as_at_first;
    };
    let owner = view.player(item.owner);
    if owner.is_none_or(|owner| !is_told_all(view, owner.team)) {
        return Known::Lost;
    }
    // A hero that was not there may have had it all the while, and so may the ground.
    let hero = owner.and_then(|owner| owner.unit);
    let was_there = hero.is_some_and(|hero| before.unit(hero).is_some());
    let was_loot = before.loot.iter().any(|loot| loot.item == item.id);
    match was_there && !was_loot {
        true => Known::Is(true),
        false => as_at_first,
    }
}

/// Whether nothing can have switched the item since the last view without being told. Two that belong
/// to one seat cannot be told apart.
fn is_followed(view: &WorldView, key: Key) -> bool {
    let is_this = |item: &&ItemView| (item.owner, item.id) == key;
    match switched_items(view).filter(is_this).count() {
        1 => true,
        0 => {
            // A hero that is dead has it with it. The other side may be switching it in the fog.
            let owner = view.player(key.0);
            owner.is_some_and(|owner| {
                let hero = owner.unit.and_then(|hero| view.unit(hero));
                is_told_all(view, owner.team) && hero.is_none()
            })
        }
        _ => false,
    }
}

/// Whether all that a side does is told to the viewer.
fn is_told_all(view: &WorldView, team: Team) -> bool {
    view.viewer.is_none_or(|viewer| viewer == team)
}

/// Those that heroes and couriers carry and that lie in a stash, but not the copies of illusions.
fn switched_items(view: &WorldView) -> impl Iterator<Item = &ItemView> {
    let units = view.units.iter().filter(|unit| !unit.is_illusion);
    let carried = units.flat_map(|unit| unit.items.iter().flatten());
    let stashes = view
        .players
        .iter()
        .filter_map(|player| player.stash.as_ref());
    let items = carried.chain(stashes.flat_map(|stash| stash.iter().flatten()));
    items.filter(|item| is_switched(item.id))
}

fn is_switched(item: ItemId) -> bool {
    item_def(item).is_some_and(|def| matches!(def.effect, UseSpec::Toggle))
}

fn used(event: &EventKind) -> Option<(EntityId, ItemId)> {
    match event {
        EventKind::ItemUsed { caster, item, .. } if is_switched(*item) => Some(((*caster)?, *item)),
        _ => None,
    }
}

/// Whether an item is on by what its aura does. While it is on, whoever is in reach has its effect,
/// which is put on anew each tick and runs out once that ends. Whoever stands well within reach
/// through two views without it shows that the item is off. A single view shows neither: the item may
/// have been used in its tick, after its aura was laid.
fn is_seen_on(before: Option<&WorldView>, view: &WorldView, key: Key) -> Option<bool> {
    let [aura] = item_def(key.1)?.auras else {
        return None;
    };
    let before = before?;
    let bearer = bearer(view, key)?;
    let bearer_before = self::bearer(before, key).filter(|unit| unit.id == bearer.id)?;
    let laid_by_it = |unit: &UnitView| {
        let mut effects = unit.effects.iter();
        effects.any(|effect| {
            effect.inflictor == Some(Inflictor::Item(key.1))
                && effect.caster == Some(bearer.id)
                && effect.ticks_left.is_some()
                && effect.ticks_left == effect.ticks_total
        })
    };
    if view.units.iter().any(laid_by_it) {
        return Some(true);
    }
    let is_spared = |unit: &UnitView| {
        let then = before.unit(unit.id);
        is_reached(aura, bearer, unit, key.1)
            && then.is_some_and(|unit| is_reached(aura, bearer_before, unit, key.1))
    };
    view.units.iter().any(is_spared).then_some(false)
}

/// The unit in whose hands the item works.
fn bearer(view: &WorldView, key: Key) -> Option<&UnitView> {
    let works = |item: &ItemView| (item.owner, item.id) == key && item.mute_left.is_zero();
    view.units.iter().find(|unit| {
        let mut bag = unit.items.iter().take(INVENTORY_SLOTS).flatten();
        unit.kind == UnitKind::Hero
            && !unit.is_illusion
            && unit.owner == Some(key.0)
            && is_in_play(unit)
            && bag.any(works)
    })
}

/// Whether a unit would have the effect of the aura for sure, and has none of its kind.
fn is_reached(aura: &ItemAura, bearer: &UnitView, unit: &UnitView, item: ItemId) -> bool {
    let is_meant = match aura.whom {
        Whom::Allies => unit.team == bearer.team,
        Whom::Enemies => unit.team != bearer.team,
    };
    let is_combatant = unit.kind == UnitKind::Hero || kind_def(unit.kind).creep;
    // A unit walks on after the aura was laid.
    let reach = Fixed::from_int(aura.radius / 4 * 3);
    let mut effects = unit.effects.iter();
    is_meant
        && is_combatant
        && aura.health_below_pct.is_none()
        && is_in_play(unit)
        && unit.pos.within(bearer.pos, reach)
        && !effects.any(|effect| effect.inflictor == Some(Inflictor::Item(item)))
}

/// Whether nothing keeps auras from a unit.
fn is_in_play(unit: &UnitView) -> bool {
    const OUT_OF_PLAY: u32 = StatusFlags::INVULNERABLE
        | StatusFlags::OUT_OF_GAME
        | StatusFlags::HIDDEN_BODY
        | StatusFlags::MAGIC_IMMUNE
        | StatusFlags::DEBUFF_IMMUNE;
    unit.hp > 0 && unit.statuses.bits & OUT_OF_PLAY == 0
}
