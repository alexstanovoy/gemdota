use super::ItemId;
use crate::{
    ActionId, Document, Error, Image, LocKey, Locale, PanelId, PlayerText, Stock, Ui, UiText,
    stock::{element, root, widget},
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShopTab {
    #[default]
    Basics,
    Upgrades,
}

/// Catalog order is authored column order within each tab. The engine
/// supplies the catalog from the pack, independent of the current buyer.
#[derive(Clone, Debug)]
pub struct Product {
    pub id: ItemId,
    pub name: LocKey,
    pub alias: Option<LocKey>,
    pub category: LocKey,
    pub tab: ShopTab,
    pub icon: Option<Image>,
}

impl Product {
    pub fn from_key(
        locale: &Locale,
        id: ItemId,
        key: &str,
        category: LocKey,
        tab: ShopTab,
        icon: Option<Image>,
    ) -> Result<Self, Error> {
        Ok(Self {
            id,
            name: locale.token(&format!("DOTA_Tooltip_ability_{key}"))?,
            alias: locale
                .token(&format!("DOTA_SearchAlias_Ability_{key}"))
                .ok(),
            category,
            tab,
            icon,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Offer {
    pub item: ItemId,
    pub cost: u32,
    pub stock: Option<u16>,
    pub owned: bool,
    pub can_purchase: bool,
    pub action: ActionId,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShopView<'a> {
    pub open: bool,
    pub tab: ShopTab,
    pub query: Option<PlayerText>,
    /// One current offer per product in catalog order when open.
    pub offers: &'a [Offer],
}

pub(super) fn compose(
    stock: &mut Stock<'_>,
    doc: &mut Document,
    products: &[Product],
) -> Result<(), Error> {
    let mut sheet = stock.layout("DOTAHUDShop")?;
    let column = sheet
        .snippets
        .iter()
        .find(|s| s.name == "ShopItemsLayout")
        .ok_or_else(|| Error::MissingSnippet("ShopItemsLayout".into()))?
        .panel
        .clone();
    let shop = root(&mut sheet)?;
    shop.classes.push("ShowMainShop".into());
    // The DotaOSS shop has neither the guide flyout nor the buttons beside search.
    shop.children.retain(|c| c.id.as_deref() == Some("Main"));
    element(shop, "SearchAndButtonsContainer")?
        .children
        .retain(|c| c.id.as_deref() == Some("SearchContainer"));
    element(shop, "MainShopContentsVersionContainer")?
        .children
        .retain(|c| c.id.as_deref() == Some("GridMainShopContents"));
    element(shop, "GridMainShopContents")?.children.retain(|c| {
        matches!(
            c.id.as_deref(),
            Some("GridBasicItemsCategory" | "GridUpgradesCategory")
        )
    });
    element(shop, "GridMainTabs")?
        .children
        .retain(|c| matches!(c.id.as_deref(), Some("GridBasicsTab" | "GridUpgradesTab")));
    let mut search = stock.layout("DOTAHUDShopSearchResults")?;
    let template = search
        .snippets
        .iter()
        .find(|s| s.name == "SearchResult")
        .ok_or_else(|| Error::MissingSnippet("SearchResult".into()))?
        .panel
        .clone();
    let results = element(root(&mut search)?, "SearchResultsContents")?;
    let mut seen = BTreeSet::new();
    let mut previous = None;
    for (index, p) in products.iter().enumerate() {
        if !seen.insert(p.id) {
            return Err(Error::InvalidBinding("duplicate catalog item"));
        }
        let section = match p.tab {
            ShopTab::Basics => "GridBasicItems",
            ShopTab::Upgrades => "GridUpgradeItems",
        };
        let rows = &mut element(shop, section)?.children;
        if previous != Some((&p.category, p.tab)) {
            previous = Some((&p.category, p.tab));
            let mut row = column.clone();
            row.id = Some(format!("ShopColumn{index}"));
            rows.push(row);
        }
        let cell = widget("DOTAShopItem", format!("Product{index}"));
        let row = rows.last_mut().ok_or(Error::NoRoot)?;
        element(row, "ShopItemsContainer")?.children.push(cell);
        let mut result = template.clone();
        result.id = Some(format!("Result{index}"));
        results.children.push(result);
    }
    doc.register(sheet)?;
    doc.register(search)?;
    doc.register(stock.layout("DOTAShopItem")?)
}

struct Listing {
    item: ItemId,
    grid: PanelId,
    result: PanelId,
    purchase: PanelId,
    searchable: String,
    last: Option<Offer>,
}

pub(super) struct Shop {
    host: PanelId,
    grid: PanelId,
    search: PanelId,
    results: PanelId,
    listings: Vec<Listing>,
    filter: Option<(ShopTab, Option<PlayerText>)>,
    open: Option<bool>,
}

impl Shop {
    pub fn new(ui: &mut Ui, catalog: &[Product]) -> Result<Self, Error> {
        let host = ui.named("shop")?;
        let grid = ui.resolve(host, "GridMainShop")?;
        let search = ui.resolve(host, "SearchTextEntry")?;
        let results = ui.resolve(host, "SearchResults")?;
        let mut listings = Vec::new();
        let mut previous = None;
        for (index, item) in catalog.iter().enumerate() {
            if previous != Some((&item.category, item.tab)) {
                previous = Some((&item.category, item.tab));
                let column = ui.resolve(grid, &format!("ShopColumn{index}"))?;
                ui.string(
                    column,
                    "shop_row_title",
                    UiText::Token(item.category.clone()),
                )?;
            }
            let cell = ui.resolve(grid, &format!("Product{index}"))?;
            let result = ui.resolve(results, &format!("Result{index}"))?;
            let purchase = ui.resolve(result, "ShopItem")?;
            for panel in [cell, purchase] {
                ui.bind_image(ui.resolve(panel, "ItemImage")?, item.icon.clone())?;
            }
            ui.string(result, "item_name", UiText::Token(item.name.clone()))?;
            let mut searchable = ui.locale.get(&item.name).unwrap_or_default().to_lowercase();
            if let Some(alias) = item.alias.as_ref().and_then(|key| ui.locale.get(key)) {
                searchable.push(' ');
                searchable.push_str(&alias.to_lowercase());
            }
            listings.push(Listing {
                item: item.id,
                grid: cell,
                result,
                purchase,
                searchable,
                last: None,
            });
        }
        Ok(Self {
            host,
            grid,
            search,
            results,
            listings,
            filter: None,
            open: None,
        })
    }

    pub fn validate(&self, view: &ShopView<'_>) -> Result<(), Error> {
        if view.open
            && (view.offers.len() != self.listings.len()
                || view
                    .offers
                    .iter()
                    .zip(&self.listings)
                    .any(|(fact, row)| fact.item != row.item || fact.cost > i32::MAX as u32))
        {
            return Err(Error::InvalidBinding(
                "shop offers must match the mounted catalog",
            ));
        }
        Ok(())
    }

    pub fn bind(&mut self, ui: &mut Ui, view: &ShopView<'_>) -> Result<(), Error> {
        if self.open != Some(view.open) {
            ui.toggle(self.host, "ShopOpen", view.open)?;
            self.open = Some(view.open);
        }
        if !view.open {
            return Ok(());
        }
        if self
            .filter
            .as_ref()
            .is_none_or(|(tab, query)| *tab != view.tab || *query != view.query)
        {
            self.filter(ui, view)?;
            self.filter = Some((view.tab, view.query.clone()));
        }
        for (row, &fact) in self.listings.iter_mut().zip(view.offers) {
            if row.last == Some(fact) {
                continue;
            }
            for cell in [row.grid, row.purchase] {
                ui.bind_action(cell, Some(fact.action))?;
                ui.toggle(cell, "CanPurchase", fact.can_purchase)?;
                ui.toggle(cell, "OutOfStock", fact.stock == Some(0))?;
                ui.toggle(cell, "Purchased", fact.owned)?;
                ui.toggle(cell, "ShowStockAmount", fact.stock.is_some())?;
                ui.number(cell, "stock_amount", i32::from(fact.stock.unwrap_or(0)))?;
            }
            ui.number(row.result, "item_cost", fact.cost as i32)?;
            row.last = Some(fact);
        }
        Ok(())
    }

    fn filter(&self, ui: &mut Ui, view: &ShopView<'_>) -> Result<(), Error> {
        let query = view
            .query
            .as_ref()
            .map_or("", PlayerText::as_str)
            .trim()
            .to_lowercase();
        let searching = !query.is_empty();
        ui.native_text(self.search, view.query.clone().map(UiText::Player))?;
        ui.toggle(self.search, "HasInput", searching)?;
        ui.toggle(self.host, "ShowSearchResults", searching)?;
        ui.set_visible(self.results, searching)?;
        ui.set_visible(
            ui.resolve(self.grid, "GridHeaderAndMainContent")?,
            !searching,
        )?;
        for (tab, control, panel) in [
            (ShopTab::Basics, "GridBasicsTab", "GridBasicItemsCategory"),
            (ShopTab::Upgrades, "GridUpgradesTab", "GridUpgradesCategory"),
        ] {
            let selected = view.tab == tab;
            ui.set_selected(ui.resolve(self.grid, control)?, selected)?;
            let contents = ui.resolve(self.grid, panel)?;
            ui.set_visible(contents, selected)?;
            ui.set_selected(contents, selected)?;
        }
        if searching {
            let mut empty = true;
            for item in &self.listings {
                let show = query
                    .split_whitespace()
                    .all(|s| item.searchable.contains(s));
                ui.set_visible(item.result, show)?;
                empty &= !show;
            }
            ui.toggle(self.results, "Empty", empty)?;
            ui.toggle(
                ui.resolve(self.results, "SearchResultsContents")?,
                "Empty",
                empty,
            )?;
        }
        Ok(())
    }
}
