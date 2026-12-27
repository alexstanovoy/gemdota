//! The installed columns own display order. A click names a registry product,
//! never a search row index. Costs come from the displayed seat's inventory.
use super::{HudPress, MatchHud, neutrals};
use crate::api::{Input, Presented, WorldFrame};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::String,
    vec::Vec,
};
use dotaoss_core::ShopAccess;
use dotaoss_proto::{
    Cheat, EntityId, HeroId, ItemId, NeutralEquipmentView, SlotId, Team, UnitView,
};
use gemdota2_assets::{ShopCatalog, ShopTab};
use gemdota2_ui::{ActionId, Error, Image, PlayerText, Stock, hud};

// Ability slots use u8 keys. The small native controls use descending keys.
const FIRST_PRODUCT: u32 = 1 << 16;
const SHOP_TOGGLE_KEY: u32 = (1 << 17) + 1;
const SHOP_TAB_BASICS_KEY: u32 = (1 << 17) + 2;
const SHOP_TAB_UPGRADES_KEY: u32 = (1 << 17) + 3;
const SHOP_TAB_NEUTRALS_KEY: u32 = (1 << 17) + 7;
const SHOP_SEARCH_KEY: u32 = (1 << 17) + 4;
const SHOP_CLEAR_QB_KEY: u32 = (1 << 17) + 5;
const SHOP_CLEAR_SEARCH_KEY: u32 = (1 << 17) + 6;
const SHOP_VIEW_ALL_NEUTRALS_KEY: u32 = (1 << 17) + 8;
const SHOP_VIEW_CRAFTING_KEY: u32 = (1 << 17) + 9;
const SHOP_NEUTRAL_FILTER_ALL_KEY: u32 = (1 << 17) + 10;
const SHOP_NEUTRAL_FILTER_TEAM0_BASE: u32 = (1 << 17) + 16;
const SHOP_NEUTRAL_FILTER_TEAM1_BASE: u32 = (1 << 17) + 24;
const SHOP_COMBINE_SELECTED: u32 = (1 << 17) + 32;
const SHOP_COMBINE_PART_BASE: u32 = (1 << 17) + 40;
const SHOP_COMBINE_INTO_BASE: u32 = (1 << 17) + 48;

/// Whether a buyer can receive and pay for an item on the current snapshot.
#[must_use]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PurchaseAvailability {
    Available,
    NoBuyer,
    #[default]
    NotOffered,
    InsufficientGold,
    OutOfStock,
    NoPlacement,
    NoShop,
    NothingToBuy,
    Restricted,
}

impl PurchaseAvailability {
    #[must_use]
    pub const fn is_available(self) -> bool {
        matches!(self, Self::Available)
    }
}

/// Remaining leaf purchase components stored inline without heap allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuoteParts {
    items: [ItemId; dotaoss_core::MAX_PURCHASE_TREE],
    len: u8,
}

impl QuoteParts {
    pub const EMPTY: Self = {
        const { assert!(dotaoss_core::MAX_PURCHASE_TREE <= u8::MAX as usize) };
        Self {
            items: [ItemId(0); dotaoss_core::MAX_PURCHASE_TREE],
            len: 0,
        }
    };

    #[must_use]
    pub fn from_slice(slice: &[ItemId]) -> Self {
        let mut items = [ItemId(0); dotaoss_core::MAX_PURCHASE_TREE];
        debug_assert!(
            slice.len() <= items.len(),
            "QuoteParts truncated: {} > {}",
            slice.len(),
            items.len()
        );
        let len = slice.len().min(items.len());
        items[..len].copy_from_slice(&slice[..len]);
        Self {
            items,
            len: len as u8,
        }
    }

    #[must_use]
    pub fn as_slice(&self) -> &[ItemId] {
        &self.items[..usize::from(self.len)]
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Default for QuoteParts {
    fn default() -> Self {
        Self::EMPTY
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Quote {
    /// Gold charged on purchase (`0` when `free_purchases` is active).
    pub gold: u32,
    /// Remaining component price before `free_purchases` (displayed shop cost).
    pub recipe_gold: u32,
    /// Leaf components that buying the item still purchases, inline with zero heap allocations.
    pub parts: QuoteParts,
    pub access: dotaoss_core::ShopAccess,
    pub availability: PurchaseAvailability,
    pub stock: Option<u8>,
    pub owned: bool,
}

impl Quote {
    /// Displayed shop cost (uses `recipe_gold` so free-purchase modes still show
    /// remaining component cost and invalidate stale clicks when a component is owned).
    #[must_use]
    pub const fn display_cost(&self) -> u32 {
        self.recipe_gold
    }

    #[must_use]
    pub const fn available(&self) -> bool {
        self.availability.is_available()
    }
}

#[derive(Debug)]
pub struct Purchase {
    pub(crate) shown: Presented,
    pub(crate) seat: SlotId,
    pub(crate) item: ItemId,
    pub(crate) cost: u32,
}

#[cfg(feature = "snapshot")]
impl Purchase {
    #[must_use]
    pub const fn synthetic(shown: Presented, seat: SlotId, item: ItemId, cost: u32) -> Self {
        Self {
            shown,
            seat,
            item,
            cost,
        }
    }
}

/// What the demo gives to a hero, whoever plays it, for nothing.
#[derive(Debug)]
pub struct Gift {
    pub(crate) shown: Presented,
    pub(crate) to: EntityId,
    pub(crate) cheat: Cheat,
}

/// The hero of the demo that what is taken from the shop goes to.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Recipient {
    unit: EntityId,
    /// Whether the player buys for it as in any match.
    own: bool,
    items: Vec<ItemId>,
    neutral: Option<NeutralEquipmentView>,
}

impl Recipient {
    pub fn new(unit: &UnitView, own: bool) -> Self {
        Self {
            unit: unit.id,
            own,
            items: unit.items.iter().flatten().map(|item| item.id).collect(),
            neutral: unit.neutral,
        }
    }
}

struct Stocked {
    item: ItemId,
    secret: bool,
    neutral: Option<hud::NeutralShelf>,
}

pub(super) struct Shop {
    stock: Vec<Stocked>,
    /// What gold buys, by the numbers that the game has for its items.
    numbered: Vec<ItemId>,
    recipient: Option<Recipient>,
    /// Whether the Neutrals tab lists all the items.
    all_neutrals: bool,
    crafters: [Vec<hud::Crafter>; 2],
    crafter_meta: [Vec<neutrals::CrafterMeta>; 2],
    /// Active hero filter by seat identity in `View All Neutral Items` (`None` = `ALL`).
    neutral_filter: Option<SlotId>,
    /// Per-tier enchantment display order for the active hero filter (empty in `ALL` view).
    neutral_enchantment_order: [Vec<hud::ItemId>; hud::NEUTRAL_TIERS],
    offers: Vec<hud::Offer>,
    open: bool,
    tab: hud::ShopTab,
    query: Option<PlayerText>,
    search_text: String,
    search_focused: bool,
    selected: Option<ItemId>,
    quick_buy: Option<ItemId>,
    sticky: Option<ItemId>,
    combines: Option<hud::CombineTree>,
    qb_slots: Vec<hud::QuickBuySlot>,
    qb_item_costs: Vec<(ItemId, u32, bool)>,
    sticky_slot: Option<hud::QuickBuySlot>,
    sticky_cost: u32,
    in_shop_range: bool,
    pending_sound: Option<&'static str>,
    revision: u64,
    last: Option<(Presented, SlotId, bool, Option<EntityId>)>,
}

impl Default for Shop {
    fn default() -> Self {
        Self {
            stock: Vec::new(),
            numbered: Vec::new(),
            recipient: None,
            all_neutrals: false,
            crafters: [Vec::new(), Vec::new()],
            crafter_meta: [Vec::new(), Vec::new()],
            neutral_filter: None,
            neutral_enchantment_order: Default::default(),
            offers: Vec::new(),
            open: false,
            tab: hud::ShopTab::Basics,
            query: None,
            search_text: String::new(),
            search_focused: false,
            selected: None,
            quick_buy: None,
            sticky: Some(ItemId::TOWN_PORTAL_SCROLL),
            combines: None,
            qb_slots: Vec::new(),
            qb_item_costs: Vec::new(),
            sticky_slot: None,
            sticky_cost: 0,
            in_shop_range: false,
            pending_sound: None,
            revision: 1,
            last: None,
        }
    }
}

impl MatchHud {
    pub fn with_shop(
        stock: Stock<'_>,
        abilities: usize,
        history: usize,
        catalog: &ShopCatalog,
        mut icon: impl FnMut(ItemId) -> Option<Image>,
    ) -> Result<Self, Error> {
        let mut products = Vec::new();
        let mut stocked = Vec::new();
        let mut stocked_ids = BTreeSet::new();
        let mut numbers = BTreeMap::new();
        let mut upgrade_category = None;
        let locale = stock.locale();
        for column in &catalog.categories {
            let tab = match column.tab {
                // Build 7029 has the Secret Shop as the last column of the basics.
                ShopTab::Basic | ShopTab::Secret => hud::ShopTab::Basics,
                ShopTab::Upgrades => hud::ShopTab::Upgrades,
                _ => continue,
            };
            let category = locale.token(&format!("DOTA_SUBSHOP_{}", column.name))?;
            if tab == hud::ShopTab::Upgrades || upgrade_category.is_none() {
                upgrade_category = Some(category.clone());
            }
            for entry in &column.items {
                let item = ItemId(entry.item_id);
                if dotaoss_core::item_def(item).is_none() {
                    return Err(Error::InvalidBinding("shop product absent from registry"));
                }
                products.push(hud::Product::from_key(
                    locale,
                    handle(item),
                    &entry.key,
                    category.clone(),
                    tab,
                    icon(item),
                )?);
                numbers.insert(entry.game_number, item);
                stocked_ids.insert(item);
                stocked.push(Stocked {
                    item,
                    secret: entry.secret_shop,
                    neutral: None,
                });
            }
        }
        let neutral_ids: BTreeSet<ItemId> = neutrals::shelves().map(|(_, item)| item).collect();
        let mut extra_numbered = Vec::new();
        if let Some(category) = upgrade_category {
            for item in craftable_catalog_upgrades(&stocked_ids, &neutral_ids) {
                let Some(def) = dotaoss_core::item_def(item) else {
                    continue;
                };
                let Ok(product) = hud::Product::from_key(
                    locale,
                    handle(item),
                    def.key,
                    category.clone(),
                    hud::ShopTab::Upgrades,
                    icon(item),
                ) else {
                    continue;
                };
                products.push(product.search_only());
                stocked.push(Stocked {
                    item,
                    secret: def.secret_shop,
                    neutral: None,
                });
                extra_numbered.push(item);
            }
        }
        for (shelf, item) in neutrals::shelves() {
            let category = locale.token(&format!("DOTA_HUD_Shop_Neutral_Tier{}", shelf.tier))?;
            let def = dotaoss_core::item_def(item)
                .ok_or(Error::InvalidBinding("neutral item absent from registry"))?;
            let product = hud::Product::from_key(
                locale,
                handle(item),
                def.key,
                category,
                hud::ShopTab::Neutrals,
                icon(item),
            )?;
            products.push(product.on_shelf(shelf));
            stocked.push(Stocked {
                item,
                secret: false,
                neutral: Some(shelf),
            });
        }
        let mut result = Self::new(hud::Hud::with_history(
            stock, abilities, &products, history,
        )?);
        result.shop.offers = Vec::with_capacity(stocked.len());
        result.shop.stock = stocked;
        result.shop.numbered = numbers.into_values().chain(extra_numbered).collect();
        Ok(result)
    }

    pub fn open_shop(&mut self, tab: hud::ShopTab, query: Option<PlayerText>) -> Result<(), Error> {
        if self.shop.stock.is_empty() {
            return Err(Error::InvalidBinding("no mounted products"));
        }
        if !self.shop.open || self.shop.tab != tab || self.shop.query != query {
            self.shop.bump_revision()?;
            self.shop.last = None;
        }
        self.shop.open = true;
        self.shop.tab = tab;
        self.shop.search_text = query
            .as_ref()
            .map(|q| String::from(q.as_str()))
            .unwrap_or_default();
        self.shop.query = query;
        Ok(())
    }

    pub fn toggle_shop(&mut self) -> Result<(), Error> {
        if self.shop.open {
            self.close_shop();
            Ok(())
        } else if !self.shop.stock.is_empty() {
            self.open_shop(self.shop.tab, None)
        } else {
            Ok(())
        }
    }

    #[must_use]
    pub fn shop_open(&self) -> bool {
        self.shop.open
    }

    #[must_use]
    pub fn shop_search_focused(&self) -> bool {
        self.shop.open && self.shop.search_focused
    }

    pub fn set_shop_search_focused(&mut self, focused: bool) {
        self.shop.search_focused = self.shop.open && focused;
    }

    pub fn shop_search_push_char(&mut self, ch: char) -> Result<(), Error> {
        if !self.shop.open || self.shop.search_text.len() >= 64 {
            return Ok(());
        }
        self.shop.search_text.push(ch);
        self.shop.query = if self.shop.search_text.is_empty() {
            None
        } else {
            Some(PlayerText::new(&self.shop.search_text)?)
        };
        Ok(())
    }

    pub fn shop_search_backspace(&mut self) -> Result<(), Error> {
        if !self.shop.open {
            return Ok(());
        }
        self.shop.search_text.pop();
        self.shop.query = if self.shop.search_text.is_empty() {
            None
        } else {
            Some(PlayerText::new(&self.shop.search_text)?)
        };
        Ok(())
    }

    pub fn buy_quickbuy_input(&self) -> Option<Input> {
        let displayed = self.shown?;
        let seat = displayed.command_seat?;
        let (item, cost, _) = self
            .shop
            .qb_item_costs
            .iter()
            .copied()
            .find(|&(_, _, avail)| avail)
            .or_else(|| self.shop.qb_item_costs.first().copied())?;
        Some(self.shop.order(displayed.stamp, seat, item, cost))
    }

    pub fn buy_sticky_input(&self) -> Option<Input> {
        let displayed = self.shown?;
        let seat = displayed.command_seat?;
        let item = self.shop.sticky?;
        let cost = self.shop.sticky_cost;
        Some(self.shop.order(displayed.stamp, seat, item, cost))
    }

    pub fn close_shop(&mut self) {
        self.shop.close();
    }

    /// Take the interface sound raised by the latest shop or quickbuy action, if any.
    pub fn take_interface_sound(&mut self) -> Option<&'static str> {
        self.shop.pending_sound.take()
    }
}

fn handle(item: ItemId) -> hud::ItemId {
    hud::ItemId::new(u32::from(item.0) + 1).expect("nonzero registry handle")
}

impl Shop {
    pub(super) fn clear_pending_sound(&mut self) {
        self.pending_sound = None;
        self.neutral_filter = None;
        self.neutral_enchantment_order = Default::default();
    }

    fn close(&mut self) {
        self.open = false;
        self.last = None;
        self.clear_search();
    }

    /// Empties the search and leaves it, so that keys go to the match again.
    fn clear_search(&mut self) {
        self.search_focused = false;
        self.search_text.clear();
        self.query = None;
    }

    pub fn toggle_action(&self) -> Option<ActionId> {
        (!self.stock.is_empty()).then(|| ActionId::new(SHOP_TOGGLE_KEY, self.revision))
    }

    /// Whether the player could buy an item now, if the shop has it at all.
    pub fn sells(&self, item: hud::ItemId) -> Option<bool> {
        let offer = self.offers.iter().find(|offer| offer.item == item)?;
        Some(offer.can_purchase)
    }

    /// Whether the shop has an item at all.
    pub fn has(&self, item: ItemId) -> bool {
        self.stock.iter().any(|stocked| stocked.item == item)
    }

    /// Open the shop at an item.
    pub fn show(&mut self, item: ItemId) {
        self.open = true;
        self.selected = Some(item);
        self.last = None;
    }

    /// Take an item, as a purchase of the player's own hero or as a gift to another of the demo.
    fn order(&self, shown: Presented, seat: SlotId, item: ItemId, cost: u32) -> Input {
        match &self.recipient {
            Some(other) if !other.own => Input::Give(Gift {
                shown,
                to: other.unit,
                cheat: Cheat::Item { item },
            }),
            _ => Input::Buy(Purchase {
                shown,
                seat,
                item,
                cost,
            }),
        }
    }

    /// Whether what is taken goes to another hero of the demo, which pays nothing.
    pub fn gives(&self) -> bool {
        self.recipient.as_ref().is_some_and(|other| !other.own)
    }

    /// Have the hero of the demo hold a neutral item. A match has no such thing to buy.
    fn equip(&self, shown: Presented, shelf: hud::NeutralShelf, item: ItemId) -> Option<Input> {
        let recipient = self.recipient.as_ref()?;
        Some(Input::Give(Gift {
            shown,
            to: recipient.unit,
            cheat: neutrals::equip(recipient.neutral.as_ref(), shelf, item)?,
        }))
    }

    pub fn offer_cost(&self, item: ItemId) -> Option<u32> {
        let target = handle(item);
        if let Some(o) = self.offers.iter().find(|o| o.item == target) {
            return Some(o.cost);
        }
        if let Some((_, cost, _)) = self.qb_item_costs.iter().find(|&&(id, _, _)| id == item) {
            return Some(*cost);
        }
        if self.sticky == Some(item) {
            return Some(self.sticky_cost);
        }
        None
    }

    fn bump_revision(&mut self) -> Result<(), Error> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(Error::Limit("shop revision"))?;
        Ok(())
    }

    pub fn sync<F>(
        &mut self,
        frame: &WorldFrame<'_>,
        seat: Option<SlotId>,
        can_command: bool,
        quotes: Option<F>,
        item_icons: &BTreeMap<ItemId, Image>,
        recipient: Option<Recipient>,
    ) -> Result<(), Error>
    where
        F: Fn(ItemId) -> Quote,
    {
        self.recipient = recipient;
        let gift = self.recipient.clone().filter(|recipient| !recipient.own);
        let gift_to = gift.as_ref().map(|recipient| recipient.unit);
        let stamp = frame.presented();
        let owner_seat = seat.unwrap_or(SlotId::of::<0>());
        let same_buyer = self.last.is_some_and(|(old, owner, prev_cmd, old_gift)| {
            owner == owner_seat
                && old_gift == gift_to
                && prev_cmd == can_command
                && old.match_id == stamp.match_id
                && old.viewer == stamp.viewer
                && old.epoch == stamp.epoch
        });
        let needs_refresh = !same_buyer
            || self
                .last
                .is_none_or(|(old, ..)| old.sequence != stamp.sequence);

        if needs_refresh {
            let primary = seat
                .and_then(|s| frame.shop_view().player(s))
                .and_then(|p| dotaoss_core::hero_def(p.hero))
                .and_then(|h| h.unit.primary);
            let eval_quote = |id: ItemId| -> Quote {
                if let Some(q) = quotes.as_ref().filter(|_| gift.is_none()) {
                    return q(id);
                }
                let def = dotaoss_core::item_def(id);
                let cost = def.map_or(0, |d| d.cost.max(0) as u32);
                let unbuyable = Quote {
                    gold: cost,
                    recipe_gold: cost,
                    parts: fallback_leaf_parts(id, primary),
                    access: ShopAccess {
                        base: false,
                        secret: false,
                    },
                    availability: PurchaseAvailability::NoBuyer,
                    stock: None,
                    owned: false,
                };
                // The demo asks a hero that it gives to for nothing, wherever the hero is.
                match &gift {
                    Some(recipient) => Quote {
                        gold: 0,
                        access: ShopAccess {
                            base: true,
                            secret: true,
                        },
                        availability: PurchaseAvailability::Available,
                        owned: recipient.items.contains(&id),
                        ..unbuyable
                    },
                    None => unbuyable,
                }
            };
            let is_secret_item =
                |id: ItemId| dotaoss_core::item_def(id).is_some_and(|d| d.secret_shop);

            // Quick-buy + Sticky Slot update (always active even when shop panel is closed).
            self.in_shop_range = if quotes.is_some() {
                self.sticky
                    .map(|id| {
                        let q = eval_quote(id);
                        q.access.base || q.access.secret
                    })
                    .unwrap_or(false)
            } else {
                false
            };
            self.qb_slots.clear();
            self.qb_item_costs.clear();
            if let Some(target_item) = self.quick_buy {
                let root_q = eval_quote(target_item);
                let parts = root_q.parts.as_slice();
                if parts.is_empty() && root_q.owned {
                    self.quick_buy = None;
                } else {
                    let slice = if parts.is_empty() {
                        core::slice::from_ref(&target_item)
                    } else {
                        parts
                    };
                    for &part_id in slice.iter().take(hud::MAX_QUICKBUY_SLOTS) {
                        let pq = eval_quote(part_id);
                        let secret = is_secret_item(part_id);
                        let at_other = pq.availability == PurchaseAvailability::NoShop;
                        let avail = can_command && pq.available();
                        self.qb_item_costs.push((part_id, pq.display_cost(), avail));
                        self.qb_slots.push(hud::QuickBuySlot {
                            item: handle(part_id),
                            icon: item_icons.get(&part_id).cloned(),
                            can_purchase: avail,
                            secret_shop: secret,
                            at_other_shop: at_other,
                            out_of_stock: pq.stock == Some(0),
                        });
                    }
                }
            }
            self.sticky_slot = self.sticky.map(|id| {
                let sq = eval_quote(id);
                self.sticky_cost = sq.display_cost();
                hud::QuickBuySlot {
                    item: handle(id),
                    icon: item_icons.get(&id).cloned(),
                    can_purchase: can_command && sq.available(),
                    secret_shop: is_secret_item(id),
                    at_other_shop: sq.availability == PurchaseAvailability::NoShop,
                    out_of_stock: sq.stock == Some(0),
                }
            });

            if self.open {
                if quotes.is_none() && can_command {
                    return Err(Error::InvalidBinding("missing buyer"));
                }
                if let Some(slot) = self.neutral_filter
                    && self.crafter_slot_pos(slot).is_none()
                {
                    self.neutral_filter = None;
                }
                let filtered = self
                    .neutral_filter
                    .and_then(|slot| self.crafter_slot_pos(slot))
                    .and_then(|(team_idx, idx)| self.crafter_meta[team_idx].get(idx))
                    .cloned();
                self.neutral_enchantment_order = match filtered.as_ref() {
                    Some(meta) => core::array::from_fn(|tier_idx| {
                        neutrals::enchantments_for_hero(tier_idx as u8 + 1, Some(meta.hero))
                            .into_iter()
                            .map(handle)
                            .collect()
                    }),
                    None => Default::default(),
                };
                for index in 0..self.stock.len() {
                    let id = self.stock[index].item;
                    let item = handle(id);
                    let mut terms = eval_quote(id);
                    let mut neutral_match = None;
                    let mut neutral_selected = None;
                    if let Some(shelf) = self.stock[index].neutral {
                        if self.recipient.is_some() {
                            terms.availability = PurchaseAvailability::Available;
                        }
                        if let Some(meta) = filtered.as_ref() {
                            let is_offer_tier = meta.offer_tier == Some(shelf.tier);
                            neutral_match = Some(match shelf.part {
                                hud::NeutralPart::Artifact => {
                                    if is_offer_tier && !meta.offered_artifacts.is_empty() {
                                        meta.offered_artifacts.contains(&id)
                                            || (meta.crafted_tier > 0
                                                && meta
                                                    .held
                                                    .is_some_and(|h| h.artifact == Some(id)))
                                    } else {
                                        true
                                    }
                                }
                                hud::NeutralPart::Enchantment => {
                                    if is_offer_tier && !meta.offered_enchantments.is_empty() {
                                        meta.offered_enchantments.contains(&id)
                                    } else {
                                        self.neutral_enchantment_order
                                            .get(usize::from(shelf.tier).saturating_sub(1))
                                            .is_some_and(|list| list.contains(&item))
                                    }
                                }
                                hud::NeutralPart::Whole => true,
                            });
                            // Dota 7029 draws `.NeutralChoiceSelected` only when filtering by a
                            // specific hero and only for items that hero has crafted.
                            neutral_selected = Some(
                                meta.crafted_tier > 0
                                    && meta.held.is_some_and(|held| match shelf.part {
                                        hud::NeutralPart::Artifact => held.artifact == Some(id),
                                        hud::NeutralPart::Enchantment => {
                                            held.enchantment.is_some_and(|ench| {
                                                ench.item == id
                                                    && neutrals::tier_of(&held) == Some(shelf.tier)
                                                    && dotaoss_core::neutral_enchantment_level(
                                                        shelf.tier, id,
                                                    ) == Some(ench.level)
                                            })
                                        }
                                        hud::NeutralPart::Whole => false,
                                    }),
                            );
                        } else {
                            // In `ALL` view Dota 7029 shows every item with no selection highlight.
                            neutral_match = Some(true);
                            neutral_selected = Some(false);
                        }
                    }
                    let secret_shop = self.stock[index].secret || is_secret_item(id);
                    let at_other_shop = terms.availability == PurchaseAvailability::NoShop;
                    let mut offer = hud::Offer {
                        item,
                        cost: terms.display_cost(),
                        stock: terms.stock.map(u16::from),
                        owned: neutral_selected.unwrap_or(terms.owned),
                        can_purchase: neutral_match
                            .unwrap_or_else(|| can_command && terms.available()),
                        secret_shop,
                        at_other_shop,
                        action: ActionId::new(FIRST_PRODUCT + index as u32, self.revision),
                    };
                    if let Some(old) = self.offers.get(index) {
                        if same_buyer
                            && old.cost == offer.cost
                            && old.can_purchase == offer.can_purchase
                        {
                            offer.action = old.action;
                        } else {
                            self.bump_revision()?;
                            offer.action = ActionId::new(offer.action.key(), self.revision);
                        }
                        self.offers[index] = offer;
                    } else {
                        self.offers.push(offer);
                    }
                }
                self.combines = self.selected.map(|sel_id| {
                    let sel_q = eval_quote(sel_id);
                    let mut remaining = sel_q.parts.as_slice().to_vec();
                    let make_node = |item_id: ItemId,
                                     q: Quote,
                                     owned_override: Option<bool>,
                                     action: Option<ActionId>| {
                        // Nobody buys a neutral item, and the game has it in the frame of what
                        // can be bought.
                        let is_neutral = neutrals::shelves().any(|(_, item)| item == item_id);
                        hud::CombineNode {
                            item: handle(item_id),
                            icon: item_icons.get(&item_id).cloned(),
                            owned: owned_override.unwrap_or(q.owned),
                            can_purchase: is_neutral || can_command && q.available(),
                            secret_shop: is_secret_item(item_id),
                            at_other_shop: !is_neutral
                                && q.availability == PurchaseAvailability::NoShop,
                            action,
                        }
                    };
                    let selected_node = make_node(
                        sel_id,
                        sel_q,
                        None,
                        Some(ActionId::new(SHOP_COMBINE_SELECTED, self.revision)),
                    );
                    let mut parts = Vec::new();
                    if let Some(recipe) =
                        select_recipe_for_quote(sel_id, &sel_q, primary, &eval_quote)
                    {
                        for (idx, &part_id) in
                            recipe.parts.iter().take(hud::MAX_COMBINE_PARTS).enumerate()
                        {
                            let pq = eval_quote(part_id);
                            let part_owned = if quotes.is_none() {
                                false
                            } else if sel_q.parts.is_empty() {
                                sel_q.owned
                                    || sel_q.availability == PurchaseAvailability::NothingToBuy
                                    || pq.owned
                            } else {
                                let any_missing = consume_part_leaves(part_id, &mut remaining);
                                !any_missing
                            };
                            parts.push(make_node(
                                part_id,
                                pq,
                                Some(part_owned),
                                Some(ActionId::new(
                                    SHOP_COMBINE_PART_BASE + idx as u32,
                                    self.revision,
                                )),
                            ));
                        }
                    }
                    let mut builds_into = Vec::new();
                    for &cand_id in &self.numbered {
                        if builds_into.len() >= hud::MAX_COMBINE_UPGRADES {
                            break;
                        }
                        if cand_id == sel_id {
                            continue;
                        }
                        let uses = dotaoss_core::item_def(cand_id)
                            .is_some_and(|d| d.recipes().any(|r| r.parts.contains(&sel_id)));
                        if uses {
                            let cq = eval_quote(cand_id);
                            let idx = builds_into.len() as u32;
                            builds_into.push(make_node(
                                cand_id,
                                cq,
                                None,
                                Some(ActionId::new(SHOP_COMBINE_INTO_BASE + idx, self.revision)),
                            ));
                        }
                    }
                    hud::CombineTree {
                        selected: Some(selected_node),
                        parts,
                        builds_into,
                    }
                });
            }
            self.last = Some((stamp, owner_seat, can_command, gift_to));
        }
        Ok(())
    }

    #[must_use]
    pub fn view(&self) -> hud::ShopView<'_> {
        let quickbuy = hud::QuickBuyView {
            slots: &self.qb_slots,
            sticky: self.sticky_slot.clone(),
            clear_action: self
                .quick_buy
                .map(|_| ActionId::new(SHOP_CLEAR_QB_KEY, self.revision)),
            in_shop_range: self.in_shop_range,
            buyback: None,
        };
        if !self.open {
            return hud::ShopView {
                quickbuy,
                ..hud::ShopView::default()
            };
        }
        hud::ShopView {
            open: true,
            tab: self.tab,
            query: self.query.clone(),
            offers: &self.offers,
            basics_tab_action: Some(ActionId::new(SHOP_TAB_BASICS_KEY, self.revision)),
            upgrades_tab_action: Some(ActionId::new(SHOP_TAB_UPGRADES_KEY, self.revision)),
            neutrals_tab_action: Some(ActionId::new(SHOP_TAB_NEUTRALS_KEY, self.revision)),
            search_action: Some(ActionId::new(SHOP_SEARCH_KEY, self.revision)),
            search_focused: self.search_focused,
            clear_search_action: self
                .query
                .as_ref()
                .map(|_| ActionId::new(SHOP_CLEAR_SEARCH_KEY, self.revision)),
            combines: self.combines.as_ref(),
            neutrals: hud::NeutralsView {
                all: self.all_neutrals,
                view_all_action: Some(ActionId::new(SHOP_VIEW_ALL_NEUTRALS_KEY, self.revision)),
                view_team_action: Some(ActionId::new(SHOP_VIEW_CRAFTING_KEY, self.revision)),
                filter_all_action: Some(ActionId::new(SHOP_NEUTRAL_FILTER_ALL_KEY, self.revision)),
                selected_crafter: self
                    .neutral_filter
                    .and_then(|slot| self.crafter_slot_pos(slot)),
                enchantment_order: self.neutral_enchantment_order.each_ref().map(Vec::as_slice),
                opens: neutrals::tier_times(None).map(|tier| tier.opens),
                crafters: self.crafters.each_ref().map(Vec::as_slice),
            },
            quickbuy,
        }
    }

    fn crafter_slot_pos(&self, slot: SlotId) -> Option<(usize, usize)> {
        self.crafter_meta
            .iter()
            .enumerate()
            .find_map(|(team_idx, team)| {
                team.iter()
                    .position(|meta| meta.slot == slot)
                    .map(|idx| (team_idx, idx))
            })
    }

    /// Look at how the heroes come along with their neutral items.
    pub fn watch_crafters(
        &mut self,
        frame: &WorldFrame<'_>,
        faces: &BTreeMap<HeroId, Image>,
        items: &BTreeMap<ItemId, Image>,
    ) {
        if !self.open || self.tab != hud::ShopTab::Neutrals {
            return;
        }
        let viewer = frame.perspective().viewer();
        let bases = [
            (Team::Radiant, SHOP_NEUTRAL_FILTER_TEAM0_BASE),
            (Team::Dire, SHOP_NEUTRAL_FILTER_TEAM1_BASE),
        ];
        for (team_idx, (team, base)) in bases.into_iter().enumerate() {
            self.crafters[team_idx].clear();
            self.crafter_meta[team_idx].clear();
            if viewer.is_some_and(|viewer| viewer != team) {
                continue;
            }
            for (crafter, meta) in
                neutrals::crafters(frame, team, faces, items, base, self.revision)
            {
                self.crafters[team_idx].push(crafter);
                self.crafter_meta[team_idx].push(meta);
            }
        }
    }

    /// What a left click does. As in the game it buys nothing: on an item it shows what the item is
    /// made of and goes into, and with Shift it puts the item into the quick buy.
    pub fn resolve(&mut self, action: ActionId, shift: bool) -> Option<HudPress> {
        let key = action.key();
        if key == SHOP_TOGGLE_KEY {
            if self.open {
                self.close();
            } else if !self.stock.is_empty() {
                self.open = true;
            }
            self.last = None;
            return Some(HudPress::HudStateChanged);
        }
        if key == SHOP_CLEAR_QB_KEY {
            if self.quick_buy.take().is_some() {
                self.pending_sound = Some("quickbuy_clear");
            }
            self.last = None;
            return Some(HudPress::HudStateChanged);
        }
        if !self.open {
            return None;
        }
        match key {
            SHOP_TAB_BASICS_KEY => self.turn_to(hud::ShopTab::Basics),
            SHOP_TAB_UPGRADES_KEY => self.turn_to(hud::ShopTab::Upgrades),
            SHOP_TAB_NEUTRALS_KEY => self.turn_to(hud::ShopTab::Neutrals),
            SHOP_VIEW_ALL_NEUTRALS_KEY | SHOP_VIEW_CRAFTING_KEY => {
                self.all_neutrals = key == SHOP_VIEW_ALL_NEUTRALS_KEY;
                self.last = None;
            }
            SHOP_NEUTRAL_FILTER_ALL_KEY => {
                self.neutral_filter = None;
                self.last = None;
            }
            key if (SHOP_NEUTRAL_FILTER_TEAM0_BASE..SHOP_NEUTRAL_FILTER_TEAM0_BASE + 5)
                .contains(&key) =>
            {
                let idx = (key - SHOP_NEUTRAL_FILTER_TEAM0_BASE) as usize;
                self.neutral_filter = self.crafter_meta[0].get(idx).map(|meta| meta.slot);
                self.last = None;
            }
            key if (SHOP_NEUTRAL_FILTER_TEAM1_BASE..SHOP_NEUTRAL_FILTER_TEAM1_BASE + 5)
                .contains(&key) =>
            {
                let idx = (key - SHOP_NEUTRAL_FILTER_TEAM1_BASE) as usize;
                self.neutral_filter = self.crafter_meta[1].get(idx).map(|meta| meta.slot);
                self.last = None;
            }
            SHOP_SEARCH_KEY => self.search_focused = true,
            SHOP_CLEAR_SEARCH_KEY => self.clear_search(),
            _ => {
                let item = self.item_of(action)?;
                self.selected = Some(item);
                if shift && self.is_for_gold(item) {
                    self.quick_buy = Some(item);
                    self.pending_sound = Some("quickbuy_add");
                }
                self.last = None;
            }
        }
        Some(HudPress::HudStateChanged)
    }

    fn turn_to(&mut self, tab: hud::ShopTab) {
        self.tab = tab;
        self.search_focused = false;
        self.last = None;
    }

    /// Whether gold buys an item, wherever the shop shows it. It buys no neutral item. A recipe has
    /// no place of its own in the shop, only in a tree.
    fn is_for_gold(&self, item: ItemId) -> bool {
        let mut places = self.stock.iter().filter(|stocked| stocked.item == item);
        places.all(|stocked| stocked.neutral.is_none())
    }

    /// The item that an action of the open shop stands for.
    fn item_of(&self, action: ActionId) -> Option<ItemId> {
        let key = action.key();
        if key == SHOP_COMBINE_SELECTED {
            return self.selected;
        }
        let within = |base: u32, count: usize| {
            let index = key.checked_sub(base)? as usize;
            (index < count).then_some(index)
        };
        let tree = self.combines.as_ref();
        let node = if let Some(index) = within(SHOP_COMBINE_PART_BASE, hud::MAX_COMBINE_PARTS) {
            Some(tree?.parts.get(index)?)
        } else if let Some(index) = within(SHOP_COMBINE_INTO_BASE, hud::MAX_COMBINE_UPGRADES) {
            Some(tree?.builds_into.get(index)?)
        } else {
            None
        };
        if let Some(node) = node {
            return Some(ItemId(u16::try_from(node.item.get() - 1).ok()?));
        }
        let index = key.checked_sub(FIRST_PRODUCT)? as usize;
        self.offers
            .get(index)
            .filter(|offer| offer.action == action)?;
        Some(self.stock.get(index)?.item)
    }

    /// Takes the item under the pointer, wherever the shop or the quick buy shows it.
    pub fn buy_hovered(
        &mut self,
        item: ItemId,
        shelf: Option<hud::NeutralShelf>,
        shown: Presented,
        seat: SlotId,
    ) -> Option<HudPress> {
        if let Some(shelf) = shelf {
            return self.equip(shown, shelf, item).map(HudPress::Command);
        }
        let cost = self
            .offer_cost(item)
            .or_else(|| dotaoss_core::item_def(item).map(|d| d.cost.max(0) as u32))?;
        // The tree of an item closes once the item is bought.
        if self.selected == Some(item) && self.sells(handle(item)) != Some(false) {
            self.selected = None;
            self.last = None;
        }
        Some(HudPress::Command(self.order(shown, seat, item, cost)))
    }
}

fn first_recipe_parts(def: &dotaoss_core::ItemDef) -> &'static [ItemId] {
    if !def.components.is_empty() {
        def.components
    } else if !def.alternatives.is_empty() {
        def.alternatives[0].parts
    } else if !def.charge_recipes.is_empty() {
        def.charge_recipes[0]
    } else {
        &[]
    }
}

/// Depth-first leaf expansion matching `dotaoss_core::economy::parts_beyond` (bounded, no recursion).
fn expand_item_leaves(root: ItemId, out: &mut Vec<ItemId>) {
    let mut stack = [ItemId(0); dotaoss_core::MAX_PURCHASE_TREE];
    stack[0] = root;
    let mut len = 1usize;
    for _ in 0..dotaoss_core::MAX_PURCHASE_TREE {
        if len == 0 {
            break;
        }
        len -= 1;
        let cur = stack[len];
        let children = dotaoss_core::item_def(cur).map_or(&[][..], first_recipe_parts);
        if children.is_empty() {
            out.push(cur);
        } else {
            for &child in children.iter().rev() {
                if len < stack.len() {
                    stack[len] = child;
                    len += 1;
                }
            }
        }
    }
}

fn fallback_leaf_parts(item: ItemId, primary: Option<dotaoss_proto::Attribute>) -> QuoteParts {
    let Some(def) = dotaoss_core::item_def(item) else {
        return QuoteParts::EMPTY;
    };
    let recipe = def
        .recipes()
        .find(|r| r.mode.is_some() && r.mode == primary)
        .or_else(|| def.recipes().next());
    let Some(recipe) = recipe else {
        return QuoteParts::EMPTY;
    };
    let mut leaves = Vec::new();
    for &part in recipe.parts {
        expand_item_leaves(part, &mut leaves);
    }
    QuoteParts::from_slice(&leaves)
}

fn multiset_contains(superset: &[ItemId], subset: &[ItemId]) -> bool {
    let mut pool = superset.to_vec();
    for &need in subset {
        let Some(pos) = pool.iter().position(|&p| p == need) else {
            return false;
        };
        pool.remove(pos);
    }
    true
}

/// Pick the recipe of `sel_id` that matches the quote's recursive leaf parts (`sel_q.parts`),
/// preferring recipes whose non-missing components are owned and matching `primary` attribute.
fn select_recipe_for_quote(
    sel_id: ItemId,
    sel_q: &Quote,
    primary: Option<dotaoss_proto::Attribute>,
    eval_quote: &impl Fn(ItemId) -> Quote,
) -> Option<dotaoss_core::Recipe<'static>> {
    let def = dotaoss_core::item_def(sel_id)?;
    let mut recipes = def.recipes();
    let first = recipes.next()?;
    let second = recipes.next();
    let Some(second) = second else {
        return Some(first);
    };
    let missing = sel_q.parts.as_slice();
    let mut best: Option<(bool, usize, bool, dotaoss_core::Recipe<'static>)> = None;
    for recipe in core::iter::once(first)
        .chain(core::iter::once(second))
        .chain(recipes)
    {
        let mut leaves = Vec::new();
        for &part in recipe.parts {
            expand_item_leaves(part, &mut leaves);
        }
        let compatible =
            missing.is_empty() || missing == [sel_id] || multiset_contains(&leaves, missing);
        let owned_parts = recipe
            .parts
            .iter()
            .filter(|&&part| eval_quote(part).owned)
            .count();
        let matches_primary = recipe.mode.is_some() && recipe.mode == primary;
        let better = match &best {
            None => true,
            Some((best_compat, best_owned, best_primary, _)) => {
                (compatible, owned_parts, matches_primary)
                    > (*best_compat, *best_owned, *best_primary)
            }
        };
        if better {
            best = Some((compatible, owned_parts, matches_primary, recipe));
        }
    }
    best.map(|(_, _, _, recipe)| recipe)
}

/// Fixed-point closure of sold craftable upgrades whose parts are all in the shop catalog
/// (or sold recipe scrolls), such as multi-level item tiers absent from `scripts/shops.txt`.
fn craftable_catalog_upgrades(
    base_stocked: &BTreeSet<ItemId>,
    neutrals: &BTreeSet<ItemId>,
) -> Vec<ItemId> {
    let mut known = base_stocked.clone();
    let mut discovered = Vec::new();
    for _ in 0..8 {
        let mut added = false;
        for item in dotaoss_core::sold_items() {
            if known.contains(&item) || neutrals.contains(&item) {
                continue;
            }
            let Some(def) = dotaoss_core::item_def(item) else {
                continue;
            };
            if def.cost <= 0 || def.key.starts_with("item_recipe_") {
                continue;
            }
            let craftable = def.recipes().any(|recipe| {
                !recipe.by_charges
                    && !recipe.parts.is_empty()
                    && recipe.parts.iter().all(|&part| {
                        known.contains(&part)
                            || dotaoss_core::sold(part)
                                .is_some_and(|pd| pd.key.starts_with("item_recipe_"))
                    })
            });
            if craftable {
                known.insert(item);
                discovered.push(item);
                added = true;
            }
        }
        if !added {
            break;
        }
    }
    discovered
}

/// Consume all leaves of `part_id` (or `part_id` itself) present in `remaining`.
/// Returns `true` if at least one leaf of `part_id` was still missing.
fn consume_part_leaves(part_id: ItemId, remaining: &mut Vec<ItemId>) -> bool {
    if let Some(pos) = remaining.iter().position(|&p| p == part_id) {
        remaining.remove(pos);
        return true;
    }
    let mut leaves = Vec::new();
    expand_item_leaves(part_id, &mut leaves);
    let mut any_missing = false;
    for leaf in leaves {
        if let Some(pos) = remaining.iter().position(|&p| p == leaf) {
            remaining.remove(pos);
            any_missing = true;
        }
    }
    any_missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn craftable_catalog_upgrades_discovers_multilevel_chains_generically() {
        let base: BTreeSet<ItemId> = ["item_dagon", "item_travel_boots", "item_boots"]
            .into_iter()
            .map(|k| dotaoss_core::item_by_key(k).expect(k))
            .collect();
        let neutrals = BTreeSet::new();
        let found: Vec<&'static str> = craftable_catalog_upgrades(&base, &neutrals)
            .into_iter()
            .filter_map(|id| dotaoss_core::item_def(id).map(|d| d.key))
            .collect();
        assert_eq!(
            found.as_slice(),
            &[
                "item_dagon_2",
                "item_dagon_3",
                "item_dagon_4",
                "item_dagon_5",
                "item_travel_boots_2",
            ]
        );
    }
}
