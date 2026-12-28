//! What the hand does with items: it carries one from its slot to another, out of the bag or into
//! the shop, and asks for the menu of one.
use super::{
    Action, ActionId, DisplayedHud, EntityId, Error, HudPress, Input, ItemArt, ItemId, ItemSlot,
    ItemView, LayoutUnit, MatchHud, Pointer, PointerEvent, SlotId, UiText, UnitView, Vec,
    WorldFrame, hud, item_slot, ui_time,
};
use crate::api::Instant;
use hud::ItemEntry;

const ITEM_MENU_BASE: u32 = (1 << 18) + 256;
const TAKE_ALL_KEY: u32 = ITEM_MENU_BASE + 64;
/// The inventory and the backpack come first, then the stash, as the slots of an order do.
const BAG_SLOTS: usize = dotaoss_core::rules::INVENTORY_SLOTS + dotaoss_core::rules::BACKPACK_SLOTS;
const STASH_SLOTS: usize = dotaoss_proto::STASH_SLOTS;
const _: () = assert!(STASH_SLOTS == hud::STASH_SLOTS);
const SLOTS: usize = BAG_SLOTS + STASH_SLOTS;
/// How far the hand goes before a press on an item is no click but carries it.
const CARRY_AFTER: i32 = 5;

type Point = [LayoutUnit; 2];

/// An item in the hand, or one that is pressed and may yet be carried.
#[derive(Clone, Copy, Debug)]
struct Held {
    slot: usize,
    from: Point,
    at: Point,
    carried: bool,
}

#[derive(Default)]
pub(super) struct ItemHands {
    held: Option<Held>,
    menu: Option<usize>,
    /// The unit whose bag is shown.
    holder: Option<EntityId>,
    revision: u64,
    /// What lies in each slot that is shown.
    items: [Option<ItemView>; SLOTS],
    entries: Vec<ItemEntry>,
    /// Whether the player reaches the stash, and what is sold at once.
    at_shop: bool,
}

/// The slot of an order that a place among the shown slots stands for.
fn order_slot(slot: usize) -> Option<ItemSlot> {
    u8::try_from(slot).ok().and_then(ItemSlot::new)
}

fn moved(from: Point, to: Point) -> bool {
    let far = LayoutUnit::px(CARRY_AFTER);
    (0..2).any(|axis| {
        let way = to[axis] - from[axis];
        way >= far || way <= LayoutUnit::ZERO - far
    })
}

impl ItemHands {
    pub(super) fn is_menu_open(&self) -> bool {
        self.menu.is_some()
    }

    pub(super) fn is_carrying(&self) -> bool {
        self.held.is_some_and(|held| held.carried)
    }

    /// Takes in what the shown unit and the stash of the player hold now.
    pub(super) fn see(
        &mut self,
        frame: &WorldFrame<'_>,
        unit: Option<&UnitView>,
        seat: Option<SlotId>,
        is_sold: impl Fn(ItemId) -> bool,
    ) {
        let player = seat.and_then(|seat| frame.players().iter().find(|p| p.slot == seat));
        let bag = unit.map_or(&[][..], |unit| &unit.items);
        let stash = player.and_then(|player| player.stash());
        let stash = stash.unwrap_or_default();
        self.holder = unit.map(|unit| unit.id);
        self.items = core::array::from_fn(|slot| match slot.checked_sub(BAG_SLOTS) {
            None => bag.get(slot).copied().flatten(),
            Some(slot) => stash.get(slot).copied().flatten(),
        });
        let map = dotaoss_core::map_of(frame.map_id());
        let map = dotaoss_core::MapShop::new(map, &dotaoss_core::default_rules(map));
        self.at_shop =
            unit.is_some_and(|unit| dotaoss_core::reaches_stash(&map, unit.pos, unit.bound));
        if self.menu.is_some_and(|slot| self.items[slot].is_none()) {
            self.menu = None;
        }
        if (self.held).is_some_and(|held| self.items[held.slot].is_none()) {
            self.held = None;
        }
        self.entries = self
            .menu
            .map_or_else(Vec::new, |slot| self.entries_of(slot, is_sold));
    }

    /// What the menu of an item offers, as the game does.
    fn entries_of(&self, slot: usize, is_sold: impl Fn(ItemId) -> bool) -> Vec<ItemEntry> {
        let Some(item) = &self.items[slot] else {
            return Vec::new();
        };
        let in_stash = slot >= BAG_SLOTS;
        let is_part = dotaoss_core::is_part_of_a_recipe(item.id);
        let sells = item.sell_price().is_some();
        let now = in_stash || self.at_shop;
        let room = self.items[BAG_SLOTS..].iter().any(Option::is_none);
        let offered = |entry: &ItemEntry| match entry {
            ItemEntry::ShowInShop => is_sold(item.id),
            ItemEntry::LockCombining => is_part && item.locked() == Some(false),
            ItemEntry::UnlockCombining => is_part && item.locked() == Some(true),
            ItemEntry::Sell => sells && now,
            ItemEntry::MarkForSell => sells && !now && item.selling() == Some(false),
            ItemEntry::UnmarkForSell => item.selling() == Some(true),
            ItemEntry::Disassemble => item.disassembly().is_some(),
            ItemEntry::DropFromStash => in_stash,
            ItemEntry::MoveToStash => !in_stash && self.at_shop && room,
        };
        ItemEntry::ALL.into_iter().filter(offered).collect()
    }

    pub(super) fn handling(&self, art: ItemArt<'_>) -> hud::ItemHandling {
        let action = |entry: &ItemEntry| {
            let place = ItemEntry::ALL.iter().position(|other| other == entry);
            let key = ITEM_MENU_BASE + place.unwrap_or_default() as u32;
            (*entry, ActionId::new(key, self.revision.max(1)))
        };
        let menu = self.menu.map(|slot| hud::ItemMenu {
            slot,
            entries: self.entries.iter().map(action).collect(),
        });
        let carried = self.held.filter(|held| held.carried);
        let carried = carried.map(|held| hud::CarriedItem {
            slot: held.slot,
            icon: self.items[held.slot]
                .and_then(|item| art.icon_of(&item))
                .cloned(),
            at: held.at,
        });
        hud::ItemHandling { menu, carried }
    }

    /// What an entry of the open menu orders. The menu closes with it.
    fn choose(&mut self, entry: ItemEntry) -> Option<Choice> {
        let slot = self.menu.take()?;
        let item = self.items[slot]?;
        let from = order_slot(slot)?;
        let action = match entry {
            ItemEntry::ShowInShop => return Some(Choice::Show(item.id)),
            ItemEntry::LockCombining => Action::LockCombining(from, true),
            ItemEntry::UnlockCombining => Action::LockCombining(from, false),
            ItemEntry::Sell | ItemEntry::MarkForSell | ItemEntry::UnmarkForSell => {
                Action::Sell(from)
            }
            ItemEntry::Disassemble => Action::Disassemble(from),
            ItemEntry::DropFromStash => Action::DropFromStash(from),
            ItemEntry::MoveToStash => {
                let free = self.items[BAG_SLOTS..].iter().position(Option::is_none)?;
                Action::MoveItem(from, order_slot(BAG_SLOTS + free)?)
            }
        };
        Some(Choice::Order(action))
    }
}

enum Choice {
    Show(ItemId),
    Order(Action),
}

impl MatchHud {
    /// Takes in the items of `unit` and of the stash, and shows the stash while the shop is open
    /// or something lies in it.
    pub(super) fn see_items(
        &mut self,
        shown: &mut hud::Inventory,
        frame: &WorldFrame<'_>,
        user: Option<(&UnitView, SlotId)>,
    ) -> Result<hud::StashView, Error> {
        let (unit, seat) = user.unzip();
        let shop = &self.shop;
        self.items.see(frame, unit, seat, |item| shop.has(item));
        let stash = &self.items.items[BAG_SLOTS..];
        let art = self.item_art(unit);
        for (slot, item) in shown.stash.iter_mut().zip(stash) {
            if let Some(item) = item {
                *slot = item_slot(item, i32::MAX, frame.rate(), art)?;
                slot.enabled = true;
            }
        }
        let (full, open) = (stash.iter().any(Option::is_some), self.items.at_shop);
        let is_shown = unit.is_some() && (full || self.shop_open());
        Ok(hud::StashView {
            shown: is_shown,
            open,
            name: self.hud.ui.token("DOTA_Stash").ok().map(UiText::Token),
            take_all: (is_shown && full && open)
                .then(|| ActionId::new(TAKE_ALL_KEY, self.items.revision.max(1))),
        })
    }

    /// Moves all of the stash into the free slots of the bag, for as long as there are any.
    fn take_all(&self, shown: DisplayedHud) -> HudPress {
        let free = (0..BAG_SLOTS).filter(|&slot| self.items.items[slot].is_none());
        let full = (BAG_SLOTS..SLOTS).filter(|&slot| self.items.items[slot].is_some());
        let moves = full.zip(free).filter_map(|(from, to)| {
            let action = Action::MoveItem(order_slot(from)?, order_slot(to)?);
            Some(Input::Play(shown.stamp, action))
        });
        HudPress::Commands(moves.collect())
    }

    /// Which slot with items is at a point of the screen.
    fn item_slot_at(&self, point: Point) -> Option<usize> {
        let mut over = self.hud.ui.hit_test(point);
        while let Some(id) = over {
            let slot = self.hud.held_item_hosts().position(|host| host == id);
            if slot.is_some() {
                return slot;
            }
            over = self.hud.ui.panel(id).ok()?.parent;
        }
        None
    }

    /// The part of a pointer's way that carries an item. `None` leaves it to the rest of the HUD.
    pub(super) fn carry(
        &mut self,
        at: Instant,
        source: Pointer,
        event: PointerEvent,
    ) -> Result<Option<Option<HudPress>>, Error> {
        let shown = self.shown.filter(|shown| shown.command_seat.is_some());
        match event {
            PointerEvent::Lost => self.items.held = None,
            PointerEvent::Down(point) => {
                if self.items.menu.is_some() && !self.hud.is_on_item_menu(point) {
                    self.items.menu = None;
                }
                if self.controls.courier_menu && !self.hud.is_on_courier_menu(point) {
                    self.controls.courier_menu = false;
                }
                let slot = shown.and_then(|_| self.item_slot_at(point));
                let slot = slot.filter(|&slot| self.items.items[slot].is_some());
                self.items.held = slot.map(|slot| Held {
                    slot,
                    from: point,
                    at: point,
                    carried: false,
                });
            }
            PointerEvent::Move(point) => {
                let Some(held) = &mut self.items.held else {
                    return Ok(None);
                };
                held.at = point;
                held.carried |= moved(held.from, point);
                if held.carried {
                    // The press is no click any more.
                    let _ = self
                        .hud
                        .ui
                        .pointer(ui_time(at), source, PointerEvent::Lost)?;
                    return Ok(Some(Some(HudPress::HudStateChanged)));
                }
            }
            PointerEvent::Up(point) => {
                // What the press was on still does what it says.
                self.controls.courier_menu = false;
                let held = self.items.held.take().filter(|held| held.carried);
                let (Some(held), Some(shown)) = (held, shown) else {
                    return Ok(None);
                };
                return Ok(Some(self.let_go(held.slot, point, shown)));
            }
        }
        Ok(None)
    }

    fn let_go(&self, slot: usize, point: Point, shown: DisplayedHud) -> Option<HudPress> {
        let from = order_slot(slot)?;
        let play = |action| Some(HudPress::Command(Input::Play(shown.stamp, action)));
        if let Some(to) = self.item_slot_at(point) {
            return (to != slot)
                .then(|| play(Action::MoveItem(from, order_slot(to)?)))
                .flatten();
        }
        if self.hud.is_on_shop(point) {
            return play(Action::Sell(from));
        }
        if self.hud.ui.hit_test(point).is_some() {
            return None;
        }
        if slot >= BAG_SLOTS {
            return play(Action::DropFromStash(from));
        }
        let holder = self.items.holder?;
        Some(HudPress::PutItem { holder, slot: from })
    }

    /// Opens the menu of the item under the pointer, or closes the open one.
    pub(super) fn ask_for_item_menu(&mut self, point: Point) -> Option<HudPress> {
        let slot = self.item_slot_at(point);
        let slot = slot.filter(|&slot| self.items.items[slot].is_some())?;
        self.items.menu = Some(slot);
        self.items.revision = self.items.revision.checked_add(1)?;
        Some(HudPress::HudStateChanged)
    }

    /// Opens the menu of the other places the courier goes to, over the button that sends it.
    pub(super) fn ask_for_courier_menu(&mut self, point: Point) -> Option<HudPress> {
        let asked = self.hud.is_on_deliver(point);
        asked.then(|| {
            self.controls.courier_menu = true;
            HudPress::HudStateChanged
        })
    }

    /// Closes the menu of an item or of the courier, if one is open.
    pub fn close_menus(&mut self) -> bool {
        let of_upgrade = self.close_upgrade_choice();
        let of_courier = core::mem::take(&mut self.controls.courier_menu);
        self.items.menu.take().is_some() || of_courier || of_upgrade
    }

    pub(super) fn choose_item_entry(&mut self, action: ActionId) -> Option<Option<HudPress>> {
        let shown = self.shown.filter(|shown| shown.command_seat.is_some());
        if action.key() == TAKE_ALL_KEY {
            return Some(shown.map(|shown| self.take_all(shown)));
        }
        let place = action.key().checked_sub(ITEM_MENU_BASE)? as usize;
        let &entry = ItemEntry::ALL.get(place)?;
        if action.revision() != self.items.revision.max(1) {
            return Some(None);
        }
        let chosen = self.items.choose(entry);
        Some(match (chosen, shown) {
            (Some(Choice::Order(action)), Some(shown)) => {
                Some(HudPress::Command(Input::Play(shown.stamp, action)))
            }
            (Some(Choice::Show(item)), _) => {
                self.shop.show(item);
                Some(HudPress::HudStateChanged)
            }
            _ => None,
        })
    }
}
