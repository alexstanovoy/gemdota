//! The installed columns own display order. A click names a registry product,
//! never a search row index. Costs come from the displayed seat's inventory.
use super::{HudPress, MatchHud};
use crate::api::{Input, Presented, WorldFrame};
use alloc::{format, vec::Vec};
use dotaoss_proto::{ItemId, SlotId};
use gemdota2_assets::{ShopCatalog, ShopTab};
use gemdota2_ui::{ActionId, Error, Image, PlayerText, Stock, hud};

// Ability slots use u8 keys. The small native controls use descending keys.
const FIRST_PRODUCT: u32 = 1 << 16;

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

#[derive(Default)]
pub(super) struct Shop {
    ids: Vec<ItemId>,
    offers: Vec<hud::Offer>,
    open: bool,
    tab: hud::ShopTab,
    query: Option<PlayerText>,
    revision: u64,
    last: Option<(Presented, SlotId)>,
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
        let mut ids = Vec::new();
        let locale = stock.locale();
        for column in &catalog.categories {
            let tab = match column.tab {
                ShopTab::Basic => hud::ShopTab::Basics,
                ShopTab::Upgrades => hud::ShopTab::Upgrades,
                _ => continue,
            };
            let category = locale.token(&format!("DOTA_SUBSHOP_{}", column.name))?;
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
                ids.push(item);
            }
        }
        let mut result = Self::new(hud::Hud::with_history(
            stock, abilities, &products, history,
        )?);
        result.shop.offers = Vec::with_capacity(ids.len());
        result.shop.ids = ids;
        Ok(result)
    }

    pub fn open_shop(&mut self, tab: hud::ShopTab, query: Option<PlayerText>) -> Result<(), Error> {
        if self.shop.ids.is_empty() {
            return Err(Error::InvalidBinding("no mounted products"));
        }
        if !self.shop.open || self.shop.tab != tab || self.shop.query != query {
            self.shop.revision = self
                .shop
                .revision
                .checked_add(1)
                .ok_or(Error::Limit("shop revision"))?;
            self.shop.last = None;
        }
        self.shop.open = true;
        self.shop.tab = tab;
        self.shop.query = query;
        Ok(())
    }

    pub fn close_shop(&mut self) {
        self.shop.open = false;
        self.shop.query = None;
        self.shop.last = None;
    }
}

fn handle(item: ItemId) -> hud::ItemId {
    hud::ItemId::new(u32::from(item.0) + 1).expect("nonzero registry handle")
}

impl Shop {
    pub fn bind<F>(
        &mut self,
        frame: &WorldFrame<'_>,
        seat: SlotId,
        quotes: Option<F>,
    ) -> Result<hud::ShopView<'_>, Error>
    where
        F: Fn(ItemId) -> Quote,
    {
        if !self.open {
            return Ok(hud::ShopView::default());
        }
        let stamp = frame.presented();
        let same_buyer = self.last.is_some_and(|(old, owner)| {
            owner == seat
                && old.match_id == stamp.match_id
                && old.viewer == stamp.viewer
                && old.epoch == stamp.epoch
        });
        if !same_buyer
            || self
                .last
                .is_none_or(|(old, _)| old.sequence != stamp.sequence)
        {
            let quote = quotes.ok_or(Error::InvalidBinding("missing buyer"))?;
            for (index, &id) in self.ids.iter().enumerate() {
                let terms = quote(id);
                let item = handle(id);
                let mut offer = hud::Offer {
                    item,
                    cost: terms.display_cost(),
                    stock: terms.stock.map(u16::from),
                    owned: terms.owned,
                    can_purchase: terms.available(),
                    action: ActionId::new(FIRST_PRODUCT + u32::from(id.0), self.revision),
                };
                if let Some(old) = self.offers.get_mut(index) {
                    if same_buyer
                        && old.cost == offer.cost
                        && old.can_purchase == offer.can_purchase
                    {
                        offer.action = old.action;
                    } else {
                        self.revision = self
                            .revision
                            .checked_add(1)
                            .ok_or(Error::Limit("shop revision"))?;
                        offer.action = ActionId::new(offer.action.key(), self.revision);
                    }
                    *old = offer;
                } else {
                    self.offers.push(offer);
                }
            }
            self.last = Some((stamp, seat));
        }
        Ok(hud::ShopView {
            open: true,
            tab: self.tab,
            query: self.query.clone(),
            offers: &self.offers,
        })
    }

    pub fn resolve(&self, action: ActionId, shown: Presented, seat: SlotId) -> Option<HudPress> {
        if !self.open {
            return None;
        }
        let row = self.offers.iter().find(|offer| offer.action == action)?;
        let item = ItemId(u16::try_from(action.key().checked_sub(FIRST_PRODUCT)?).ok()?);
        Some(HudPress::Command(Input::Buy(Purchase {
            shown,
            seat,
            item,
            cost: row.cost,
        })))
    }
}
