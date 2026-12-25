//! Which units a player has in hand, the ten groups they keep, and the bodies of their hero.
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use dotaoss_proto::{EntityId, HeroId, UnitTemplateId};

/// How many groups the keys call.
pub const GROUPS: usize = 10;
/// Two presses of one key, or on one unit, within this time look at what they took in hand. In build 7029
/// 0.45 s from press to press were seen to do it and 0.58 s not to, so the limit is between them.
pub const DOUBLE_PRESS_NANOS: u64 = 500_000_000;
/// How many units can be in hand at once.
const MOST: usize = 64;

/// What the settings say of selecting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SquadRules {
    /// Units that a script puts in one selection group are stepped to and kept as one.
    pub by_kind: bool,
    /// New summons come into the hand.
    pub adds_summoned: bool,
}

impl Default for SquadRules {
    fn default() -> Self {
        Self {
            by_kind: true,
            adds_summoned: false,
        }
    }
}

/// One unit controllable by the player, dead heroes among them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Own<'a> {
    pub id: EntityId,
    /// The group its script puts it in.
    pub kind: Option<&'a str>,
    /// Strictly owned by this seat on its own team (own hero, clones, Spirit Bear, own summons/illusions/courier),
    /// as opposed to units controllable only via shared-control or Hero Demo cheats.
    pub is_owned: bool,
    pub is_own_hero: bool,
    pub is_alive: bool,
    pub is_courier: bool,
    /// Its script keeps it out of the hand when it is summoned.
    pub is_left_out: bool,
    /// What stays the same when a hero's second body or a companion comes back as a new unit.
    /// Absent for a unit that has no row in the list of bodies.
    pub body: Option<BodyKind>,
}

/// What a body is a body of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BodyKind {
    pub hero: Option<HeroId>,
    pub template: Option<UnitTemplateId>,
}

/// What a key does with a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupAct {
    Select,
    /// The group becomes what is in hand.
    Assign,
    /// What is in hand joins the group.
    Add,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Member {
    Unit(EntityId),
    /// Every unit of a script's selection group, those to come included.
    Kind(String),
}

#[derive(Clone, Debug, Default)]
pub struct Squad {
    /// In hand, in the order the interface shows them.
    units: Vec<EntityId>,
    /// Those of `units` that a script puts in one selection group, by the same index.
    kinds: Vec<Option<String>>,
    active: usize,
    groups: [Vec<Member>; GROUPS],
    bodies: Vec<(EntityId, BodyKind)>,
    /// The player's units of the last look, and nothing before the first.
    known: Option<Vec<EntityId>>,
    match_id: Option<u64>,
    rules: SquadRules,
}

impl Squad {
    #[must_use]
    pub fn units(&self) -> &[EntityId] {
        &self.units
    }

    #[must_use]
    pub fn active(&self) -> Option<EntityId> {
        self.units.get(self.active).copied()
    }

    /// The active unit and those in hand that act with it.
    pub fn active_cell(&self) -> impl Iterator<Item = EntityId> + '_ {
        let cell = self.cell_at(self.active);
        self.units
            .iter()
            .enumerate()
            .filter(move |&(at, _)| cell.is_some() && self.cell_at(at) == cell)
            .map(|(_, &id)| id)
    }

    /// The hero and the bodies it fights with besides, the dead ones too, in the order they came.
    pub fn bodies(&self) -> impl ExactSizeIterator<Item = EntityId> + '_ {
        self.bodies.iter().map(|&(id, _)| id)
    }

    /// What the game calls one of `bodies`, which a unit that is gone cannot tell itself.
    #[must_use]
    pub fn name_of_body(&self, at: usize) -> Option<&'static str> {
        let (_, kind) = self.bodies.get(at)?;
        let hero = kind
            .hero
            .and_then(dotaoss_core::hero_def)
            .map(|def| def.key);
        hero.or_else(|| kind.template.and_then(|template| template.key()))
    }

    pub fn set_rules(&mut self, rules: SquadRules) {
        self.rules = rules;
    }

    /// Begins a match, or goes on with it after a break. The groups of another one are forgotten.
    pub(crate) fn enter(&mut self, match_id: u64) {
        self.put_down();
        if self.match_id.replace(match_id) != Some(match_id) {
            self.groups = Default::default();
            self.bodies.clear();
        }
    }

    /// Take nothing in hand, and keep the groups: the match is the same after a break.
    pub(crate) fn put_down(&mut self) {
        self.units.clear();
        self.kinds.clear();
        self.active = 0;
        self.known = None;
    }

    /// Any one unit, be it the player's or not.
    pub(crate) fn select(&mut self, id: EntityId, own: &[Own<'_>]) {
        self.take([id], own);
    }

    /// Takes a unit of the player's into the hand, or out of it. Others stay out, unless what is in
    /// hand is not the player's either.
    pub(crate) fn toggle(&mut self, id: EntityId, own: &[Own<'_>]) {
        let is_own = |id: EntityId| own.iter().any(|unit| unit.id == id && unit.is_alive);
        if !is_own(id) {
            if !self.units.iter().any(|&id| is_own(id)) {
                self.select(id, own);
            }
            return;
        }
        let mut units = self.units.clone();
        units.retain(|&id| is_own(id));
        if let Some(at) = units.iter().position(|&unit| unit == id) {
            if units.len() > 1 {
                units.remove(at);
            }
        } else if units.len() < MOST {
            units.push(id);
        }
        self.keep(units, own);
    }

    /// The player's units among `ids`. None of them changes nothing.
    pub(crate) fn take_own(&mut self, ids: &[EntityId], own: &[Own<'_>]) {
        let units = own
            .iter()
            .filter(|unit| unit.is_alive && ids.contains(&unit.id));
        let units: Vec<_> = units.map(|unit| unit.id).collect();
        if !units.is_empty() {
            self.take(units, own);
        }
    }

    /// Every unit of the player's but couriers, with or without the hero.
    pub(crate) fn take_all(&mut self, own: &[Own<'_>], with_hero: bool) {
        let units = ready(own).filter(|unit| with_hero || !unit.is_own_hero);
        let units: Vec<_> = units.map(|unit| unit.id).collect();
        if !units.is_empty() {
            self.take(units, own);
        }
    }

    /// Step to the next cell of those in hand, or put the next cell of all in the hand when there is
    /// one alone.
    pub(crate) fn step(&mut self, own: &[Own<'_>], is_forward: bool) {
        let next = |at: Option<usize>, count: usize| match (at, is_forward) {
            (None, _) => 0,
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
        };
        let cells = self.cells();
        if cells.len() > 1 {
            let at = self.cell_at(self.active);
            let at = cells.iter().position(|&(_, cell)| Some(cell) == at);
            self.active = cells[next(at, cells.len())].0;
            return;
        }
        let everyone: Vec<Own<'_>> = ready(own).copied().collect();
        let mut cells: Vec<Cell<'_>> = Vec::new();
        for unit in &everyone {
            let cell = self.rules.cell(unit.id, unit.kind);
            if !cells.contains(&cell) {
                cells.push(cell);
            }
        }
        if cells.is_empty() {
            return;
        }
        let at = self.cell_at(self.active);
        let at = cells.iter().position(|cell| Some(*cell) == at);
        let cell = cells[next(at, cells.len())];
        let rules = self.rules;
        let units = everyone
            .iter()
            .filter(|unit| rules.cell(unit.id, unit.kind) == cell);
        let units: Vec<_> = units.map(|unit| unit.id).collect();
        self.take(units, own);
    }

    /// `number` counts from zero.
    pub(crate) fn group(&mut self, number: u8, act: GroupAct, own: &[Own<'_>]) {
        let Some(group) = self.groups.get(usize::from(number)) else {
            return;
        };
        if act == GroupAct::Select {
            let is_member = |unit: &&Own<'_>| {
                unit.is_alive
                    && group.iter().any(|member| match member {
                        Member::Unit(id) => *id == unit.id,
                        Member::Kind(kind) => unit.is_owned && Some(kind.as_str()) == unit.kind,
                    })
            };
            let units: Vec<_> = own.iter().filter(is_member).map(|unit| unit.id).collect();
            self.take_own(&units, own);
            return;
        }
        let in_hand = own.iter().filter(|unit| self.units.contains(&unit.id));
        let in_hand: Vec<_> = in_hand
            .map(
                |unit| match unit.kind.filter(|_| self.rules.by_kind && unit.is_owned) {
                    Some(kind) => Member::Kind(kind.to_string()),
                    None => Member::Unit(unit.id),
                },
            )
            .collect();
        if in_hand.is_empty() {
            return;
        }
        let group = &mut self.groups[usize::from(number)];
        if act == GroupAct::Assign {
            group.clear();
        }
        for member in in_hand {
            if !group.contains(&member) && group.len() < MOST {
                group.push(member);
            }
        }
    }

    /// Goes on with a new look at the world: what is gone leaves the hand, what came back as a new
    /// unit takes the place of the old one, and new summons join when the settings say so. With
    /// nothing left the hero is in hand, a dead one too.
    pub(crate) fn watch(
        &mut self,
        own: &[Own<'_>],
        hero: Option<EntityId>,
        is_seen: impl Fn(EntityId) -> bool,
    ) {
        self.watch_bodies(own, hero);
        let mut units = self.units.clone();
        units.retain(|&id| is_seen(id));
        if self.rules.adds_summoned
            && let Some(known) = &self.known
            && units
                .iter()
                .any(|&id| own.iter().any(|unit| unit.is_owned && unit.id == id))
        {
            let is_new = |unit: &&Own<'_>| {
                !known.contains(&unit.id) && !unit.is_left_out && !unit.is_own_hero
            };
            let new = ready(own).filter(is_new).map(|unit| unit.id);
            units.extend(new.take(MOST.saturating_sub(units.len())));
        }
        self.known = Some(
            own.iter()
                .filter(|unit| unit.is_owned)
                .map(|unit| unit.id)
                .collect(),
        );
        self.keep(units, own);
        if self.units.is_empty()
            && let Some(hero) = hero
        {
            self.select(hero, own);
        }
    }

    fn watch_bodies(&mut self, own: &[Own<'_>], hero: Option<EntityId>) {
        for unit in own {
            let Some(kind) = unit.body else {
                continue;
            };
            if self.bodies.iter().any(|&(id, _)| id == unit.id) {
                continue;
            }
            // A dead hero is out of sight and keeps its place.
            let is_gone =
                |id| Some(id) != hero && !own.iter().any(|unit| unit.is_owned && unit.id == id);
            let mut bodies = self.bodies.iter_mut();
            let former = bodies.find(|(id, former)| *former == kind && is_gone(*id));
            let Some(former) = former else {
                let at = if unit.is_own_hero {
                    0
                } else {
                    self.bodies.len()
                };
                self.bodies.insert(at, (unit.id, kind));
                continue;
            };
            let old = core::mem::replace(&mut former.0, unit.id);
            for member in self.groups.iter_mut().flatten() {
                if *member == Member::Unit(old) {
                    *member = Member::Unit(unit.id);
                }
            }
        }
    }

    /// Puts `units` in hand and makes the first the active one.
    fn take(&mut self, units: impl IntoIterator<Item = EntityId>, own: &[Own<'_>]) {
        self.active = 0;
        self.units.clear();
        self.keep(units.into_iter().collect(), own);
        self.active = 0;
    }

    /// Changes what is in hand and keeps the active unit while it is there.
    fn keep(&mut self, mut units: Vec<EntityId>, own: &[Own<'_>]) {
        let active = self.active();
        let find = |id: EntityId| own.iter().find(|unit| unit.id == id);
        units.sort_by_key(|&id| (!find(id).is_some_and(|unit| unit.is_own_hero), id));
        units.dedup();
        units.truncate(MOST);
        let kind = |&id: &EntityId| find(id).and_then(|unit| unit.kind).map(str::to_string);
        self.kinds = units.iter().map(kind).collect();
        self.active = active
            .and_then(|active| units.iter().position(|&id| id == active))
            .unwrap_or(0);
        self.units = units;
    }

    fn cell_at(&self, at: usize) -> Option<Cell<'_>> {
        let &id = self.units.get(at)?;
        Some(self.rules.cell(id, self.kinds.get(at)?.as_deref()))
    }

    /// The first unit of each cell in hand.
    fn cells(&self) -> Vec<(usize, Cell<'_>)> {
        let mut cells: Vec<(usize, Cell<'_>)> = Vec::new();
        for at in 0..self.units.len() {
            if let Some(cell) = self.cell_at(at)
                && !cells.iter().any(|&(_, known)| known == cell)
            {
                cells.push((at, cell));
            }
        }
        cells
    }
}

/// What is stepped to at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cell<'a> {
    Unit(EntityId),
    Kind(&'a str),
}

impl SquadRules {
    fn cell(self, id: EntityId, kind: Option<&str>) -> Cell<'_> {
        kind.filter(|_| self.by_kind)
            .map_or(Cell::Unit(id), Cell::Kind)
    }
}

/// The player's own units that a key steps to: those owned by the player that live and are no couriers.
fn ready<'a, 'b>(own: &'a [Own<'b>]) -> impl Iterator<Item = &'a Own<'b>> {
    own.iter()
        .filter(|unit| unit.is_owned && unit.is_alive && !unit.is_courier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn eid(idx: u32) -> EntityId {
        EntityId::new(idx, 1)
    }

    fn own_unit<'a>(
        id: u32,
        is_owned: bool,
        is_own_hero: bool,
        kind: Option<&'a str>,
        body: Option<BodyKind>,
    ) -> Own<'a> {
        Own {
            id: eid(id),
            kind,
            is_owned,
            is_own_hero,
            is_alive: true,
            is_courier: false,
            is_left_out: false,
            body,
        }
    }

    #[test]
    fn non_owned_controllable_units_never_pollute_own_squad_or_kind_groups() {
        let hero_body = Some(BodyKind {
            hero: Some(HeroId::AXE),
            template: None,
        });
        let own_hero = own_unit(1, true, true, None, hero_body);
        let own_treant = own_unit(2, true, false, Some("furion_treants"), None);
        let demo_enemy = own_unit(10, false, false, None, None);
        let demo_enemy_treant = own_unit(11, false, false, Some("furion_treants"), None);
        let all = [own_hero, own_treant, demo_enemy, demo_enemy_treant];

        let mut squad = Squad::default();
        squad.enter(1);
        squad.set_rules(SquadRules {
            by_kind: true,
            adds_summoned: true,
        });

        // Initial watch: only own hero exists.
        squad.watch(&[own_hero], Some(eid(1)), |_| true);
        assert_eq!(squad.units(), &[eid(1)]);
        assert_eq!(squad.bodies().collect::<Vec<_>>(), vec![eid(1)]);

        // Demo enemy & enemy treant appear: auto-select summoned ignores them.
        squad.watch(
            &[own_hero, demo_enemy, demo_enemy_treant],
            Some(eid(1)),
            |_| true,
        );
        assert_eq!(squad.units(), &[eid(1)]);

        // SelectAll / SelectAllOthers / Tab ignore non-owned units.
        squad.take_all(&[own_hero, demo_enemy, demo_enemy_treant], true);
        assert_eq!(squad.units(), &[eid(1)]);
        squad.take_all(&[own_hero, demo_enemy, demo_enemy_treant], false);
        assert_eq!(squad.units(), &[eid(1)]);
        squad.step(&[own_hero, demo_enemy, demo_enemy_treant], true);
        assert_eq!(squad.units(), &[eid(1)]);

        // Own summon appears: auto-select adds ONLY own_treant.
        squad.watch(&all, Some(eid(1)), |_| true);
        assert_eq!(squad.units(), &[eid(1), eid(2)]);

        // Binding own treant to group 0 stores Member::Kind scoped to owned units only.
        squad.select(eid(2), &all);
        squad.group(0, GroupAct::Assign, &all);
        squad.select(eid(1), &all);
        squad.group(0, GroupAct::Select, &all);
        assert_eq!(squad.units(), &[eid(2)]);

        // Explicitly selecting demo enemy and binding group 1 recalls demo enemy only.
        squad.select(eid(10), &all);
        squad.group(1, GroupAct::Assign, &all);
        squad.select(eid(1), &all);
        squad.group(1, GroupAct::Select, &all);
        assert_eq!(squad.units(), &[eid(10)]);
    }
}
