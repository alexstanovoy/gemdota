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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quote {
    pub cost: u32,
    pub stock: Option<u16>,
    pub owned: bool,
    pub available: bool,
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
                    cost: terms.cost,
                    stock: terms.stock,
                    owned: terms.owned,
                    can_purchase: terms.available,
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
