use super::ItemId;
use crate::{
    ActionId, Document, Error, Image, LocKey, Locale, PanelId, PlayerText, Stock, Ui, UiText,
    stock::{element, root, widget},
};
use std::collections::BTreeSet;

/// Fixed slot capacity for the `DOTAShopItemCombines` recipe component breakdown.
pub const MAX_COMBINE_PARTS: usize = 6;
/// Fixed slot capacity for the `DOTAShopItemCombines` builds-into row.
pub const MAX_COMBINE_UPGRADES: usize = 6;
/// Fixed slot capacity matching stock `DOTAQuickBuy` (`QuickBuySlot0..7`).
pub const MAX_QUICKBUY_SLOTS: usize = 8;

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
    pub secret_shop: bool,
    pub at_other_shop: bool,
    pub action: ActionId,
}

/// One node inside `DOTAShopItemCombines` (selected item, direct recipe part, or upgrade target).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CombineNode {
    pub item: ItemId,
    pub icon: Option<Image>,
    pub cost: u32,
    pub owned: bool,
    pub can_purchase: bool,
    pub secret_shop: bool,
    pub at_other_shop: bool,
    pub action: Option<ActionId>,
}

/// Recipe component tree displayed inside `#ItemCombines` (`DOTAShopItemCombines`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CombineTree {
    pub selected: Option<CombineNode>,
    pub parts: Vec<CombineNode>,
    pub builds_into: Vec<CombineNode>,
    pub recipe_gold: u32,
}

/// One slot in `DOTAQuickBuy` (`QuickBuySlot0..7` or `StickySlot`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuickBuySlot {
    pub item: ItemId,
    pub icon: Option<Image>,
    pub can_purchase: bool,
    pub secret_shop: bool,
    pub at_other_shop: bool,
    pub out_of_stock: bool,
    pub action: Option<ActionId>,
}

/// Quick-Buy queue & Sticky Slot presentation facts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickBuyView<'a> {
    pub slots: &'a [QuickBuySlot],
    pub sticky: Option<QuickBuySlot>,
    pub clear_action: Option<ActionId>,
    pub in_shop_range: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShopView<'a> {
    pub open: bool,
    pub tab: ShopTab,
    pub query: Option<PlayerText>,
    /// One current offer per product in catalog order when open.
    pub offers: &'a [Offer],
    pub basics_tab_action: Option<ActionId>,
    pub upgrades_tab_action: Option<ActionId>,
    pub search_action: Option<ActionId>,
    pub search_focused: bool,
    pub combines: Option<&'a CombineTree>,
    pub quickbuy: QuickBuyView<'a>,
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
    if let Ok(mut combines) = stock.layout("DOTAShopItemCombines") {
        let items_box = element(root(&mut combines)?, "ItemsContainer")?;
        let mut up_row = widget("Panel", "CombineUpgradesRow".into());
        up_row.classes.push("LeftRightFlow".into());
        for i in 0..MAX_COMBINE_UPGRADES {
            up_row
                .children
                .push(widget("DOTAShopItem", format!("CombineInto{i}")));
        }
        let mut sel_row = widget("Panel", "CombineSelectedRow".into());
        sel_row.classes.push("LeftRightFlow".into());
        sel_row
            .children
            .push(widget("DOTAShopItem", "CombineSelected".into()));
        sel_row
            .children
            .push(widget("Label", "CombineRecipeCost".into()));
        let mut parts_row = widget("Panel", "CombinePartsRow".into());
        parts_row.classes.push("LeftRightFlow".into());
        for i in 0..MAX_COMBINE_PARTS {
            parts_row
                .children
                .push(widget("DOTAShopItem", format!("CombinePart{i}")));
        }
        items_box.classes.push("TopBottomFlow".into());
        items_box.children.extend([up_row, sel_row, parts_row]);
        doc.register(combines)?;
    }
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

struct CombinePanels {
    host: PanelId,
    selected: PanelId,
    cost_label: PanelId,
    parts_row: PanelId,
    parts: Vec<PanelId>,
    upgrades_row: PanelId,
    upgrades: Vec<PanelId>,
}

struct QuickBuyPanels {
    host: PanelId,
    row0: PanelId,
    row1: PanelId,
    sticky: PanelId,
    clear: PanelId,
    overflow: Option<PanelId>,
    slots: Vec<PanelId>,
}

#[derive(PartialEq, Eq)]
struct QuickBuyKey {
    slots: Vec<QuickBuySlot>,
    sticky: Option<QuickBuySlot>,
    clear_action: Option<ActionId>,
    in_shop_range: bool,
}

pub(super) struct Shop {
    host: PanelId,
    grid: PanelId,
    basics_tab: PanelId,
    upgrades_tab: PanelId,
    search: PanelId,
    results: PanelId,
    listings: Vec<Listing>,
    combines: Option<CombinePanels>,
    quickbuy: Option<QuickBuyPanels>,
    filter: Option<(ShopTab, Option<PlayerText>)>,
    open: Option<bool>,
    last_combines: Option<Option<CombineTree>>,
    last_quickbuy: Option<QuickBuyKey>,
    combine_items: Vec<(PanelId, ItemId)>,
    quickbuy_items: Vec<(PanelId, ItemId)>,
}

impl Shop {
    pub fn new(ui: &mut Ui, catalog: &[Product]) -> Result<Self, Error> {
        let host = ui.named("shop")?;
        let grid = ui.resolve(host, "GridMainShop")?;
        let basics_tab = ui.resolve(grid, "GridBasicsTab")?;
        let upgrades_tab = ui.resolve(grid, "GridUpgradesTab")?;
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
        let combines = ui.resolve(host, "ItemCombines").ok().and_then(|c| {
            let selected = ui.resolve(c, "CombineSelected").ok()?;
            let cost_label = ui.resolve(c, "CombineRecipeCost").ok()?;
            let parts_row = ui.resolve(c, "CombinePartsRow").ok()?;
            let upgrades_row = ui.resolve(c, "CombineUpgradesRow").ok()?;
            let parts = (0..MAX_COMBINE_PARTS)
                .filter_map(|i| ui.resolve(c, &format!("CombinePart{i}")).ok())
                .collect();
            let upgrades = (0..MAX_COMBINE_UPGRADES)
                .filter_map(|i| ui.resolve(c, &format!("CombineInto{i}")).ok())
                .collect();
            Some(CombinePanels {
                host: c,
                selected,
                cost_label,
                parts_row,
                parts,
                upgrades_row,
                upgrades,
            })
        });
        let quickbuy = ui.named("quickbuy").ok().and_then(|qb| {
            let row0 = ui.resolve(qb, "Row0").ok()?;
            let row1 = ui.resolve(qb, "Row1").ok()?;
            let sticky = ui.resolve(qb, "StickySlot").ok()?;
            let clear = ui.resolve(qb, "ClearQuickBuy").ok()?;
            let overflow = ui.resolve(qb, "OverflowIndicator").ok();
            let slots = (0..MAX_QUICKBUY_SLOTS)
                .filter_map(|i| ui.resolve(qb, &format!("QuickBuySlot{i}")).ok())
                .collect();
            Some(QuickBuyPanels {
                host: qb,
                row0,
                row1,
                sticky,
                clear,
                overflow,
                slots,
            })
        });
        Ok(Self {
            host,
            grid,
            basics_tab,
            upgrades_tab,
            search,
            results,
            listings,
            combines,
            quickbuy,
            filter: None,
            open: None,
            last_combines: None,
            last_quickbuy: None,
            combine_items: Vec::new(),
            quickbuy_items: Vec::new(),
        })
    }

    /// Resolve which `ItemId` is bound to a hovered `DOTAShopItem` (or its child) across
    /// the main shop grid, search results, recipe component tree, quick-buy, and sticky slot.
    pub fn item_at_panel(&self, ui: &Ui, panel: PanelId) -> Option<ItemId> {
        let mut cursor = Some(panel);
        while let Some(id) = cursor {
            if let Some(row) = self
                .listings
                .iter()
                .find(|r| r.grid == id || r.purchase == id || r.result == id)
            {
                return Some(row.item);
            }
            if let Some((_, item)) = self.combine_items.iter().find(|&&(p, _)| p == id) {
                return Some(*item);
            }
            if let Some((_, item)) = self.quickbuy_items.iter().find(|&&(p, _)| p == id) {
                return Some(*item);
            }
            cursor = ui.panel(id).ok().and_then(|p| p.parent);
        }
        None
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
        self.bind_quickbuy(ui, &view.quickbuy)?;
        if self.open != Some(view.open) {
            ui.toggle(self.host, "ShopOpen", view.open)?;
            self.open = Some(view.open);
        }
        if !view.open {
            return Ok(());
        }
        ui.bind_action(self.basics_tab, view.basics_tab_action)?;
        ui.bind_action(self.upgrades_tab, view.upgrades_tab_action)?;
        ui.bind_action(self.search, view.search_action)?;
        ui.set_selected(self.search, view.search_focused)?;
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
                bind_shop_item_classes(
                    ui,
                    cell,
                    ShopItemState {
                        can_purchase: fact.can_purchase,
                        secret_shop: fact.secret_shop,
                        at_other_shop: fact.at_other_shop,
                        out_of_stock: fact.stock == Some(0),
                        owned: fact.owned,
                        stock: fact.stock,
                    },
                )?;
            }
            ui.number(row.result, "item_cost", fact.cost as i32)?;
            row.last = Some(fact);
        }
        self.bind_combines(ui, view.combines)?;
        Ok(())
    }

    fn bind_combines(&mut self, ui: &mut Ui, tree: Option<&CombineTree>) -> Result<(), Error> {
        let Some(panels) = &self.combines else {
            return Ok(());
        };
        let owned_tree = tree.cloned();
        if self.last_combines.as_ref() == Some(&owned_tree) {
            return Ok(());
        }
        self.combine_items.clear();
        let Some(tree) = tree.filter(|t| t.selected.is_some()) else {
            ui.set_visible(panels.host, false)?;
            self.last_combines = Some(None);
            return Ok(());
        };
        ui.set_visible(panels.host, true)?;
        if let Some(sel) = &tree.selected {
            bind_combine_node(ui, panels.selected, Some(sel))?;
            self.combine_items.push((panels.selected, sel.item));
            ui.native_text(panels.cost_label, Some(UiText::Unsigned(tree.recipe_gold)))?;
        }
        ui.set_visible(panels.parts_row, !tree.parts.is_empty())?;
        for (idx, &slot_panel) in panels.parts.iter().enumerate() {
            let node = tree.parts.get(idx);
            bind_combine_node(ui, slot_panel, node)?;
            if let Some(n) = node {
                self.combine_items.push((slot_panel, n.item));
            }
        }
        ui.set_visible(panels.upgrades_row, !tree.builds_into.is_empty())?;
        for (idx, &slot_panel) in panels.upgrades.iter().enumerate() {
            let node = tree.builds_into.get(idx);
            bind_combine_node(ui, slot_panel, node)?;
            if let Some(n) = node {
                self.combine_items.push((slot_panel, n.item));
            }
        }
        self.last_combines = Some(owned_tree);
        Ok(())
    }

    fn bind_quickbuy(&mut self, ui: &mut Ui, qb: &QuickBuyView<'_>) -> Result<(), Error> {
        let Some(panels) = &self.quickbuy else {
            return Ok(());
        };
        let key = QuickBuyKey {
            slots: qb.slots.to_vec(),
            sticky: qb.sticky.clone(),
            clear_action: qb.clear_action,
            in_shop_range: qb.in_shop_range,
        };
        if self.last_quickbuy.as_ref() == Some(&key) {
            return Ok(());
        }
        self.quickbuy_items.clear();
        let empty = qb.slots.is_empty();
        set_optional_class(ui.toggle(panels.host, "ShowHint", empty))?;
        set_optional_class(ui.toggle(panels.host, "ShopInRange", qb.in_shop_range))?;
        ui.set_visible(panels.row0, !empty)?;
        ui.set_visible(panels.row1, qb.slots.len() > 4)?;
        if let Some(overflow_panel) = panels.overflow {
            let extra = qb.slots.len().saturating_sub(MAX_QUICKBUY_SLOTS);
            set_optional_class(ui.toggle(overflow_panel, "Hidden", extra == 0))?;
            if extra > 0 {
                ui.number(overflow_panel, "overflow_amount", extra as i32)?;
            }
        }
        ui.bind_action(panels.clear, qb.clear_action)?;
        ui.set_visible(panels.clear, !empty && qb.clear_action.is_some())?;

        for (idx, &slot_panel) in panels.slots.iter().enumerate() {
            let entry = qb.slots.get(idx);
            ui.set_visible(slot_panel, entry.is_some())?;
            if let Some(s) = entry {
                ui.bind_image(ui.resolve(slot_panel, "ItemImage")?, s.icon.clone())?;
                ui.bind_action(slot_panel, s.action)?;
                bind_shop_item_classes(
                    ui,
                    slot_panel,
                    ShopItemState {
                        can_purchase: s.can_purchase,
                        secret_shop: s.secret_shop,
                        at_other_shop: s.at_other_shop,
                        out_of_stock: s.out_of_stock,
                        owned: false,
                        stock: None,
                    },
                )?;
                self.quickbuy_items.push((slot_panel, s.item));
            } else {
                ui.bind_action(slot_panel, None)?;
            }
        }

        ui.set_visible(panels.sticky, qb.sticky.is_some())?;
        if let Some(s) = &qb.sticky {
            ui.bind_image(ui.resolve(panels.sticky, "ItemImage")?, s.icon.clone())?;
            ui.bind_action(panels.sticky, s.action)?;
            bind_shop_item_classes(
                ui,
                panels.sticky,
                ShopItemState {
                    can_purchase: s.can_purchase,
                    secret_shop: s.secret_shop,
                    at_other_shop: s.at_other_shop,
                    out_of_stock: s.out_of_stock,
                    owned: false,
                    stock: None,
                },
            )?;
            self.quickbuy_items.push((panels.sticky, s.item));
        } else {
            ui.bind_action(panels.sticky, None)?;
        }
        self.last_quickbuy = Some(key);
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

struct ShopItemState {
    can_purchase: bool,
    secret_shop: bool,
    at_other_shop: bool,
    out_of_stock: bool,
    owned: bool,
    stock: Option<u16>,
}

fn bind_shop_item_classes(ui: &mut Ui, cell: PanelId, s: ShopItemState) -> Result<(), Error> {
    set_optional_class(ui.toggle(cell, "MainShopItem", !s.secret_shop))?;
    set_optional_class(ui.toggle(cell, "SecretShopItem", s.secret_shop))?;
    ui.toggle(cell, "CanPurchase", s.can_purchase)?;
    set_optional_class(ui.toggle(
        cell,
        "AvailableAtOtherShop",
        s.at_other_shop && !s.secret_shop,
    ))?;
    set_optional_class(ui.toggle(
        cell,
        "AvailableAtOtherShopSecretShop",
        s.at_other_shop && s.secret_shop,
    ))?;
    ui.toggle(cell, "OutOfStock", s.out_of_stock)?;
    ui.toggle(cell, "Purchased", s.owned)?;
    ui.toggle(cell, "ShowStockAmount", s.stock.is_some())?;
    ui.number(cell, "stock_amount", i32::from(s.stock.unwrap_or(0)))?;
    Ok(())
}

fn bind_combine_node(ui: &mut Ui, panel: PanelId, node: Option<&CombineNode>) -> Result<(), Error> {
    ui.set_visible(panel, node.is_some())?;
    set_optional_class(ui.toggle(panel, "Visible", node.is_some()))?;
    if let Some(n) = node {
        ui.bind_image(ui.resolve(panel, "ItemImage")?, n.icon.clone())?;
        ui.bind_action(panel, n.action)?;
        bind_shop_item_classes(
            ui,
            panel,
            ShopItemState {
                can_purchase: n.can_purchase,
                secret_shop: n.secret_shop,
                at_other_shop: n.at_other_shop,
                out_of_stock: false,
                owned: n.owned,
                stock: None,
            },
        )?;
    } else {
        ui.bind_action(panel, None)?;
    }
    Ok(())
}

fn set_optional_class(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::UnknownClass(_)) => Ok(()),
        Err(err) => Err(err),
    }
}
