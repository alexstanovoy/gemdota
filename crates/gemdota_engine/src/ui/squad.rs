//! What the list of bodies and the strip of units in hand show, and what a press on them does.
use super::HudPress;
use crate::api::{Input, Instant, Presented, WorldFrame};
use crate::squad::{DOUBLE_PRESS_NANOS, Squad};
use alloc::{sync::Arc, vec::Vec};
use dotaoss_proto::{EntityId, UnitView, Vec2};
use gemdota_ui::{ActionId, hud};

const BODY_BASE: u32 = (1 << 21) + 16;
const CELL_BASE: u32 = (1 << 21) + 64;
const PAGE_BASE: u32 = (1 << 21) + 128;

#[derive(Clone)]
struct Shown {
    id: EntityId,
    /// Of its kind, in the game.
    name: Option<Arc<str>>,
    place: Option<Vec2>,
}

#[derive(Default)]
pub(super) struct SquadPanels {
    bodies: Vec<Shown>,
    /// Of every page.
    hand: Vec<Shown>,
    active: Option<EntityId>,
    page: usize,
    revision: u64,
    last_press: Option<(EntityId, Instant)>,
    /// Whether CTRL is down, which makes a press take all of one kind.
    pub ctrl_held: bool,
}

impl SquadPanels {
    pub fn view(&mut self, squad: &Squad, frame: &WorldFrame<'_>) -> hud::SquadView {
        let find = |id| frame.unit(id).map(|unit| unit.observation());
        let shown = |id| Shown {
            id,
            name: find(id).and_then(unit_name),
            place: find(id).map(|unit| unit.pos),
        };
        // The strip gives way to the portrait of whoever is looked at.
        let hand = squad.shown_units();
        let active = squad.shown();
        let changed = |old: &[Shown], new: &[EntityId]| {
            old.len() != new.len() || old.iter().zip(new).any(|(old, &new)| old.id != new)
        };
        let bodies: Vec<_> = squad.bodies().collect();
        if changed(&self.hand, hand) || changed(&self.bodies, &bodies) {
            self.revision += 1;
        }
        // The page follows the active unit, and stays where a button put it meanwhile.
        if changed(&self.hand, hand) || self.active != active {
            let at = hand.iter().position(|&id| Some(id) == active);
            self.page = at.unwrap_or(0) / hud::STRIP_CELLS;
        }
        self.active = active;
        self.hand = hand.iter().copied().map(shown).collect();
        self.bodies = bodies.iter().copied().map(shown).collect();

        let action = |base: u32, at: usize| ActionId::new(base + at as u32, self.revision);
        let hold = |id: EntityId| match (Some(id) == active, squad.units().contains(&id)) {
            (true, _) => hud::Hold::Active,
            (_, true) => hud::Hold::InHand,
            _ => hud::Hold::Out,
        };
        let row = |(at, &id): (usize, &EntityId)| {
            let unit = find(id);
            Some(hud::Body {
                unit: gemdota_assets::unit_picture_name(squad.name_of_body(at)?).into(),
                health: unit.map(|unit| resource(unit.hp, unit.max_hp)),
                mana: unit.map(|unit| resource(unit.mana, unit.max_mana)),
                hold: hold(id),
                action: Some(action(BODY_BASE, at)),
            })
        };
        let rows = bodies.iter().enumerate().filter_map(row);
        let bodies = rows.take(hud::MAX_BODIES).collect::<Vec<_>>();
        let first = self.page * hud::STRIP_CELLS;
        let acting: Vec<_> = squad.active_cell().collect();
        let cell = |(at, &id): (usize, &EntityId)| {
            let unit = find(id)?;
            Some(hud::Cell {
                unit: unit_name(unit)?,
                health: Some(resource(unit.hp, unit.max_hp)),
                mana: (unit.max_mana > 0).then(|| resource(unit.mana, unit.max_mana)),
                is_active: acting.contains(&id),
                action: Some(action(CELL_BASE, at)),
            })
        };
        let cells = hand.iter().enumerate().skip(first).take(hud::STRIP_CELLS);
        let pages = hand.len().div_ceil(hud::STRIP_CELLS).min(hud::STRIP_PAGES);
        let pages = (0..pages).filter(|_| pages > 1);
        let strip = (hand.len() > 1).then(|| hud::Strip {
            cells: cells.filter_map(cell).collect(),
            page: self.page,
            pages: pages.map(|at| action(PAGE_BASE, at)).collect(),
        });
        hud::SquadView {
            bodies: if bodies.len() > 1 { bodies } else { Vec::new() },
            strip,
        }
    }

    /// Those in hand that the page has room for.
    pub fn on_page(&self) -> impl Iterator<Item = EntityId> {
        let count = if self.hand.len() > 1 {
            hud::STRIP_CELLS
        } else {
            0
        };
        let hand = self.hand.iter().skip(self.page * hud::STRIP_CELLS);
        hand.take(count).map(|unit| unit.id)
    }

    /// What a press does, if it was on one of these panels.
    pub fn press(
        &mut self,
        action: ActionId,
        stamp: Presented,
        at: Instant,
        shift: bool,
    ) -> Option<Option<HudPress>> {
        let place = |base: u32, count: usize| {
            let at = action.key().checked_sub(base)? as usize;
            (at < count).then_some(at)
        };
        if let Some(page) = place(PAGE_BASE, hud::STRIP_PAGES) {
            self.page = page;
            return Some(Some(HudPress::HudStateChanged));
        }
        let unit = place(BODY_BASE, hud::MAX_BODIES).and_then(|at| self.bodies.get(at));
        let cell = place(CELL_BASE, self.hand.len()).and_then(|at| self.hand.get(at));
        let unit = unit.or(cell)?;
        if action.revision() != self.revision {
            return Some(None);
        }
        let is_plain = !shift && !self.ctrl_held;
        let last = core::mem::replace(&mut self.last_press, is_plain.then_some((unit.id, at)));
        let is_double = is_plain
            && last.is_some_and(|(last, since)| {
                let since = at.nanos().saturating_sub(since.nanos());
                last == unit.id && since <= DOUBLE_PRESS_NANOS
            });
        if is_double && let Some(place) = unit.place {
            return Some(Some(HudPress::FocusWorld(place)));
        }
        let input = if shift {
            Input::ToggleSelect(stamp, unit.id)
        } else if self.ctrl_held && cell.is_some() {
            let same = self.hand.iter().filter(|other| other.name == unit.name);
            Input::SelectGroup(stamp, same.map(|unit| unit.id).collect())
        } else {
            Input::Select(stamp, unit.id)
        };
        Some(Some(HudPress::Command(input)))
    }
}

/// What the game calls a unit.
pub(super) fn unit_name(unit: &UnitView) -> Option<Arc<str>> {
    let hero = unit
        .hero
        .and_then(dotaoss_core::hero_def)
        .map(|def| def.key);
    let name = hero.or_else(|| unit.template.and_then(|template| template.key()));
    name.map(Arc::from)
}

fn resource(current: i32, maximum: i32) -> hud::Resource {
    hud::Resource {
        current: current.max(0) as u32,
        maximum: maximum.max(0) as u32,
        regen_tenths: 0,
    }
}
