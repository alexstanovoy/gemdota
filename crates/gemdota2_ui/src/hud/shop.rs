use super::{HUD_CSS_INCLUDE, ItemId, NeutralPart, NeutralShelf, NeutralsView, neutrals};
use crate::{
    ActionId, Document, Error, Image, LocKey, Locale, PanelId, PlayerText, Stock, Ui, UiText,
    stock::{element, root, widget},
};
use heatel::panorama::StyleInclude;
use std::collections::BTreeSet;

/// Fixed slot capacity for the `DOTAShopItemCombines` recipe component breakdown.
pub const MAX_COMBINE_PARTS: usize = 6;
/// Fixed slot capacity for the `DOTAShopItemCombines` builds-into row.
pub const MAX_COMBINE_UPGRADES: usize = 6;
/// Fixed slot capacity matching stock `DOTAQuickBuy` (`QuickBuySlot0..7`).
pub const MAX_QUICKBUY_SLOTS: usize = 8;

const COMBINE_CANVAS_W: i32 = 384;
const COMBINE_CENTER_X: i32 = COMBINE_CANVAS_W / 2;
const COMBINE_SIDE_INSET: i32 = 14;
const COMBINE_MIN_GAP: i32 = 8;
const COMBINE_MAX_PITCH: i32 = 108;
const CONNECTOR_THICKNESS: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CombineMetrics {
    item_w: i32,
    item_h: i32,
    up_y: i32,
    sel_y: i32,
    part_y: i32,
}

const fn combine_metrics(has_up: bool, has_parts: bool) -> CombineMetrics {
    match (has_up, has_parts) {
        (true, true) => CombineMetrics {
            item_w: 32,
            item_h: 23,
            up_y: 0,
            sel_y: 30,
            part_y: 59,
        },
        (true, false) => CombineMetrics {
            item_w: 40,
            item_h: 29,
            up_y: 4,
            sel_y: 49,
            part_y: 0,
        },
        (false, true) => CombineMetrics {
            item_w: 40,
            item_h: 29,
            up_y: 0,
            sel_y: 4,
            part_y: 49,
        },
        (false, false) => CombineMetrics {
            item_w: 40,
            item_h: 29,
            up_y: 0,
            sel_y: 26,
            part_y: 0,
        },
    }
}

const CORDIC_ATAN_TENTHOUSANDTHS_DEG: [i64; 20] = [
    450000, 265651, 140362, 71250, 35763, 17899, 8952, 4476, 2238, 1119, 560, 280, 140, 70, 35, 17,
    9, 4, 2, 1,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShopTab {
    #[default]
    Basics,
    Upgrades,
    Neutrals,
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
    /// Of what the Neutrals tab has. An enchantment is there once for each tier that has it.
    pub neutral: Option<NeutralShelf>,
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
            neutral: None,
        })
    }

    #[must_use]
    pub fn on_shelf(self, shelf: NeutralShelf) -> Self {
        Self {
            neutral: Some(shelf),
            ..self
        }
    }

    fn is_enchantment(&self) -> bool {
        let shelf = self.neutral;
        shelf.is_some_and(|shelf| shelf.part == NeutralPart::Enchantment)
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

/// Buyback surplus/deficit/cooldown summary displayed in `DOTAQuickBuy` (`#BuybackHeader`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuickBuyBuyback {
    pub surplus: i32,
    pub cooldown_seconds: u16,
    pub can_buyback: bool,
    pub unit_dead: bool,
}

/// Quick-Buy queue & Sticky Slot presentation facts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuickBuyView<'a> {
    pub slots: &'a [QuickBuySlot],
    pub sticky: Option<QuickBuySlot>,
    pub clear_action: Option<ActionId>,
    pub in_shop_range: bool,
    pub buyback: Option<QuickBuyBuyback>,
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
    pub neutrals_tab_action: Option<ActionId>,
    pub search_action: Option<ActionId>,
    pub search_focused: bool,
    pub combines: Option<&'a CombineTree>,
    pub neutrals: NeutralsView<'a>,
    pub quickbuy: QuickBuyView<'a>,
}

pub(super) fn compose(
    stock: &mut Stock<'_>,
    doc: &mut Document,
    products: &[Product],
) -> Result<(), Error> {
    let mut sheet = stock.layout("DOTAHUDShop")?;
    sheet.styles.push(StyleInclude {
        path: HUD_CSS_INCLUDE.into(),
    });
    let column = sheet
        .snippets
        .iter()
        .find(|s| s.name == "ShopItemsLayout")
        .ok_or_else(|| Error::MissingSnippet("ShopItemsLayout".into()))?
        .panel
        .clone();
    let neutral_tier_snippet = sheet
        .snippets
        .iter()
        .find(|s| s.name == "NeutralItemsTier")
        .ok_or_else(|| Error::MissingSnippet("NeutralItemsTier".into()))?
        .panel
        .clone();
    neutrals::compose_crafters(&mut sheet)?;
    let shop = root(&mut sheet)?;
    shop.classes.push("ShowMainShop".into());
    shop.classes.push("ShopLarge".into());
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
    let mut basic_cols: Vec<heatel::panorama::Panel> = Vec::new();
    let mut upgrade_cols: Vec<heatel::panorama::Panel> = Vec::new();
    let mut neutral_tiers: Vec<heatel::panorama::Panel> = Vec::new();
    for (index, p) in products.iter().enumerate() {
        if !seen.insert((p.id, p.neutral.map(|shelf| shelf.tier))) {
            return Err(Error::InvalidBinding("duplicate catalog item"));
        }
        let cell = widget("DOTAShopItem", format!("Product{index}"));
        match p.tab {
            ShopTab::Basics | ShopTab::Upgrades => {
                let rows = if p.tab == ShopTab::Basics {
                    &mut basic_cols
                } else {
                    &mut upgrade_cols
                };
                if previous != Some((&p.category, p.tab)) {
                    previous = Some((&p.category, p.tab));
                    let col_in_tab = rows.len();
                    let mut row = column.clone();
                    row.id = Some(format!("ShopColumn{index}"));
                    if col_in_tab.is_multiple_of(2) {
                        row.classes.push("LeftRow".into());
                    }
                    rows.push(row);
                }
                let row = rows.last_mut().ok_or(Error::NoRoot)?;
                element(row, "ShopItemsContainer")?.children.push(cell);
            }
            ShopTab::Neutrals => {
                if previous != Some((&p.category, p.tab)) {
                    previous = Some((&p.category, p.tab));
                    let mut tier = neutral_tier_snippet.clone();
                    tier.id = Some(format!("ShopColumn{index}"));
                    tier.classes
                        .push(format!("NeutralTier{}", neutral_tiers.len() + 1));
                    neutral_tiers.push(tier);
                }
                let tier = neutral_tiers.last_mut().ok_or(Error::NoRoot)?;
                let list = if p.is_enchantment() {
                    "NeutralEnhancementsList"
                } else {
                    "NeutralItemsList"
                };
                element(tier, list)?.children.push(cell);
            }
        }
        if p.is_enchantment() {
            continue;
        }
        let mut result = template.clone();
        result.id = Some(format!("Result{index}"));
        results.children.push(result);
    }
    if !basic_cols.is_empty() {
        element(shop, "GridBasicItems")?.children.extend(basic_cols);
    }
    if !upgrade_cols.is_empty() {
        element(shop, "GridUpgradeItems")?
            .children
            .extend(upgrade_cols);
    }
    if !neutral_tiers.is_empty() {
        element(shop, "GridNeutralItems")?
            .children
            .extend(neutral_tiers);
    }
    doc.register(sheet)?;
    doc.register(search)?;
    let mut combines = stock.layout("DOTAShopItemCombines")?;
    combines.styles.push(StyleInclude {
        path: HUD_CSS_INCLUDE.into(),
    });
    {
        let no_hit = || heatel::panorama::Attribute {
            name: "hittest".into(),
            value: "false".into(),
        };
        let make_connector = |id: String| {
            let mut panel = widget("Panel", id);
            panel.classes.push("Connector".into());
            panel.attributes.push(no_hit());
            panel
        };
        {
            let connectors_box = element(root(&mut combines)?, "ConnectorsContainer")?;
            let mut inner = widget("Panel", "CombineConnectorsInner".into());
            inner.attributes.push(no_hit());
            for i in 0..MAX_COMBINE_UPGRADES {
                inner
                    .children
                    .push(make_connector(format!("CombineUpConn{i}")));
            }
            for i in 0..MAX_COMBINE_PARTS {
                inner
                    .children
                    .push(make_connector(format!("CombinePartConn{i}")));
            }
            connectors_box.children.push(inner);
        }
        {
            let items_box = element(root(&mut combines)?, "ItemsContainer")?;
            let mut inner = widget("Panel", "CombineItemsInner".into());
            inner.attributes.push(no_hit());
            let mut up_row = widget("Panel", "CombineUpgradesRow".into());
            up_row.attributes.push(no_hit());
            for i in 0..MAX_COMBINE_UPGRADES {
                up_row
                    .children
                    .push(widget("DOTAShopItem", format!("CombineInto{i}")));
            }
            let mut sel_row = widget("Panel", "CombineSelectedRow".into());
            sel_row.attributes.push(no_hit());
            sel_row
                .children
                .push(widget("DOTAShopItem", "CombineSelected".into()));
            let mut cost = widget("Label", "CombineRecipeCost".into());
            cost.attributes.push(no_hit());
            sel_row.children.push(cost);
            let mut parts_row = widget("Panel", "CombinePartsRow".into());
            parts_row.attributes.push(no_hit());
            for i in 0..MAX_COMBINE_PARTS {
                parts_row
                    .children
                    .push(widget("DOTAShopItem", format!("CombinePart{i}")));
            }
            inner.children.extend([up_row, sel_row, parts_row]);
            items_box.children.push(inner);
        }
        doc.register(combines)?;
    }
    let mut quickbuy = stock.layout("DOTAQuickBuy")?;
    quickbuy.styles.push(StyleInclude {
        path: HUD_CSS_INCLUDE.into(),
    });
    doc.register(quickbuy)?;
    Ok(())
}

struct Listing {
    grid: PanelId,
    found: Option<Found>,
    last: Option<Offer>,
}

/// A row among what a search finds.
struct Found {
    row: PanelId,
    purchase: PanelId,
    searchable: String,
}

struct CombinePanels {
    host: PanelId,
    items_inner: PanelId,
    selected: PanelId,
    cost_label: PanelId,
    parts_row: PanelId,
    parts: Vec<PanelId>,
    upgrades_row: PanelId,
    upgrades: Vec<PanelId>,
    up_connectors: Vec<PanelId>,
    part_connectors: Vec<PanelId>,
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
    buyback: Option<QuickBuyBuyback>,
}

pub(super) struct Shop {
    host: PanelId,
    grid: PanelId,
    basics_tab: PanelId,
    upgrades_tab: PanelId,
    neutrals_tab: Option<PanelId>,
    search: PanelId,
    results: PanelId,
    catalog: Vec<Product>,
    listings: Vec<Listing>,
    catalog_bound: bool,
    combines: Option<CombinePanels>,
    quickbuy: Option<QuickBuyPanels>,
    crafting: neutrals::Crafting,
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
        let neutrals_tab = ui.resolve(grid, "GridNeutralsTab").ok();
        let search = ui.resolve(host, "SearchTextEntry")?;
        let results = ui.resolve(host, "SearchResults")?;
        let combines = ui.resolve(host, "ItemCombines").ok().and_then(|c| {
            let items_inner = ui.resolve(c, "CombineItemsInner").ok()?;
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
            let up_connectors = (0..MAX_COMBINE_UPGRADES)
                .filter_map(|i| ui.resolve(c, &format!("CombineUpConn{i}")).ok())
                .collect();
            let part_connectors = (0..MAX_COMBINE_PARTS)
                .filter_map(|i| ui.resolve(c, &format!("CombinePartConn{i}")).ok())
                .collect();
            Some(CombinePanels {
                host: c,
                items_inner,
                selected,
                cost_label,
                parts_row,
                parts,
                upgrades_row,
                upgrades,
                up_connectors,
                part_connectors,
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
        let crafting = neutrals::Crafting::new(ui, host)?;
        Ok(Self {
            host,
            grid,
            basics_tab,
            upgrades_tab,
            neutrals_tab,
            search,
            results,
            catalog: catalog.to_vec(),
            listings: Vec::new(),
            catalog_bound: catalog.is_empty(),
            combines,
            quickbuy,
            crafting,
            filter: None,
            open: None,
            last_combines: None,
            last_quickbuy: None,
            combine_items: Vec::new(),
            quickbuy_items: Vec::new(),
        })
    }

    /// What the shop itself has at a panel, or around it.
    pub fn product_at_panel(&self, ui: &Ui, panel: PanelId) -> Option<&Product> {
        let mut cursor = Some(panel);
        while let Some(id) = cursor {
            let holds = |row: &Listing| {
                let mut found = row.found.iter();
                row.grid == id || found.any(|found| found.row == id || found.purchase == id)
            };
            if let Some(index) = self.listings.iter().position(holds) {
                return self.catalog.get(index);
            }
            cursor = ui.panel(id).ok()?.parent;
        }
        None
    }

    /// Resolve which `ItemId` is bound to a hovered `DOTAShopItem` (or its child) across
    /// the main shop grid, search results, recipe component tree, quick-buy, and sticky slot.
    pub fn item_at_panel(&self, ui: &Ui, panel: PanelId) -> Option<ItemId> {
        if let Some(product) = self.product_at_panel(ui, panel) {
            return Some(product.id);
        }
        let mut cursor = Some(panel);
        while let Some(id) = cursor {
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

    fn ensure_catalog_bound(&mut self, ui: &mut Ui, view: &ShopView<'_>) -> Result<(), Error> {
        if self.catalog_bound {
            return Ok(());
        }
        let everyone = ui.resolve(self.grid, "NeutralItemsSelectAllButton")?;
        ui.toggle(everyone, "Active", true)?;
        let mut grid_columns: std::collections::BTreeMap<usize, PanelId> =
            std::collections::BTreeMap::new();
        let mut grid_products: std::collections::BTreeMap<usize, PanelId> =
            std::collections::BTreeMap::new();
        for panel in ui.descendants(self.grid)? {
            if let Some(name) = panel.name.as_deref() {
                if let Some(rest) = name.strip_prefix("Product")
                    && let Ok(idx) = rest.parse::<usize>()
                {
                    grid_products.insert(idx, panel.id);
                } else if let Some(rest) = name.strip_prefix("ShopColumn")
                    && let Ok(idx) = rest.parse::<usize>()
                {
                    grid_columns.insert(idx, panel.id);
                }
            }
        }
        let mut result_rows: std::collections::BTreeMap<usize, PanelId> =
            std::collections::BTreeMap::new();
        for panel in ui.descendants(self.results)? {
            if let Some(rest) = panel
                .name
                .as_deref()
                .and_then(|name| name.strip_prefix("Result"))
                && let Ok(idx) = rest.parse::<usize>()
            {
                result_rows.insert(idx, panel.id);
            }
        }
        let mut listings = Vec::with_capacity(self.catalog.len());
        let mut previous = None;
        for (index, item) in self.catalog.iter().enumerate() {
            if previous != Some((&item.category, item.tab)) {
                previous = Some((&item.category, item.tab));
                let column = grid_columns
                    .get(&index)
                    .copied()
                    .ok_or_else(|| Error::MissingPanel(format!("ShopColumn{index}")))?;
                if let Some(shelf) = item.neutral {
                    let opens = usize::from(shelf.tier).checked_sub(1);
                    let opens = opens.and_then(|tier| view.neutrals.opens.get(tier));
                    let opens = opens.ok_or(Error::InvalidBinding("no such neutral tier"))?;
                    ui.number(column, "tier_number", i32::from(shelf.tier))?;
                    ui.string(column, "tier_times", neutrals::opening(*opens)?)?;
                } else {
                    ui.string(
                        column,
                        "shop_row_title",
                        UiText::Token(item.category.clone()),
                    )?;
                }
            }
            let cell = grid_products
                .get(&index)
                .copied()
                .ok_or_else(|| Error::MissingPanel(format!("Product{index}")))?;
            ui.bind_image(ui.resolve(cell, "ItemImage")?, item.icon.clone())?;
            let found = result_rows.get(&index).map(|&row| {
                let purchase = ui.resolve(row, "ShopItem")?;
                ui.bind_image(ui.resolve(purchase, "ItemImage")?, item.icon.clone())?;
                ui.string(row, "item_name", UiText::Token(item.name.clone()))?;
                let mut searchable = ui.locale.get(&item.name).unwrap_or_default().to_lowercase();
                if let Some(alias) = item.alias.as_ref().and_then(|key| ui.locale.get(key)) {
                    searchable.push(' ');
                    searchable.push_str(&alias.to_lowercase());
                }
                Ok::<_, Error>(Found {
                    row,
                    purchase,
                    searchable,
                })
            });
            listings.push(Listing {
                grid: cell,
                found: found.transpose()?,
                last: None,
            });
        }
        self.listings = listings;
        self.catalog_bound = true;
        Ok(())
    }

    pub fn validate(&self, view: &ShopView<'_>) -> Result<(), Error> {
        if view.open
            && (view.offers.len() != self.catalog.len()
                || view
                    .offers
                    .iter()
                    .zip(&self.catalog)
                    .any(|(fact, prod)| fact.item != prod.id || fact.cost > i32::MAX as u32))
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
            // The stock stylesheet hears a shop close by this class.
            ui.toggle(self.host, "ShopClosing", self.open == Some(true))?;
            if view.open {
                ui.set_visible(self.grid, true)?;
            }
            self.open = Some(view.open);
        }
        if !view.open {
            return Ok(());
        }
        self.ensure_catalog_bound(ui, view)?;
        ui.bind_action(self.basics_tab, view.basics_tab_action)?;
        ui.bind_action(self.upgrades_tab, view.upgrades_tab_action)?;
        if let Some(neutrals_tab) = self.neutrals_tab {
            ui.bind_action(neutrals_tab, view.neutrals_tab_action)?;
        }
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
        let products = self.catalog.iter().zip(view.offers);
        for (row, (product, &fact)) in self.listings.iter_mut().zip(products) {
            if row.last == Some(fact) {
                continue;
            }
            // Nobody buys a neutral item, so that no frame tells whether it can be bought.
            let sold = product.neutral.is_none();
            let purchase = row.found.as_ref().map(|found| found.purchase);
            for cell in [Some(row.grid), purchase].into_iter().flatten() {
                ui.bind_action(cell, Some(fact.action))?;
                bind_shop_item_classes(
                    ui,
                    cell,
                    ShopItemState {
                        can_purchase: fact.can_purchase && sold,
                        secret_shop: fact.secret_shop,
                        at_other_shop: fact.at_other_shop && sold,
                        out_of_stock: fact.stock == Some(0),
                        owned: fact.owned,
                        stock: fact.stock,
                    },
                )?;
            }
            if let Some(found) = &row.found {
                ui.number(found.row, "item_cost", fact.cost as i32)?;
            }
            row.last = Some(fact);
        }
        self.crafting.bind(ui, &view.neutrals)?;
        self.bind_combines(ui, view.combines)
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

        let up_count = tree.builds_into.len().min(panels.upgrades.len());
        let part_count = tree.parts.len().min(panels.parts.len());
        let has_up = up_count > 0;
        let has_parts = part_count > 0;

        // Tier row heights, vertical offsets, item sizes, and centered selected/cost positions are
        // driven declaratively by `.CombineHasUpgrades`/`.CombineHasParts` in `assets/hud/hud.css`;
        // Rust only computes per-item horizontal spread and diagonal connector transforms.
        ui.toggle(panels.items_inner, "CombineHasUpgrades", has_up)?;
        ui.toggle(panels.items_inner, "CombineHasParts", has_parts)?;
        let m = combine_metrics(has_up, has_parts);
        let up_pitch = adaptive_combine_pitch(up_count, m.item_w);
        let part_pitch = adaptive_combine_pitch(part_count, m.item_w);
        let sel_center_y = m.sel_y + m.item_h / 2;
        let sel_gold = tree
            .selected
            .as_ref()
            .is_some_and(|s| s.owned || s.can_purchase);

        if let Some(sel) = &tree.selected {
            bind_combine_node(ui, panels.selected, Some(sel))?;
            self.combine_items.push((panels.selected, sel.item));
            let show_cost = tree.recipe_gold > 0;
            ui.set_visible(panels.cost_label, show_cost)?;
            ui.native_text(
                panels.cost_label,
                show_cost.then_some(UiText::Unsigned(tree.recipe_gold)),
            )?;
        }

        ui.set_visible(panels.upgrades_row, has_up)?;
        for (idx, &slot_panel) in panels.upgrades.iter().enumerate() {
            let node = tree.builds_into.get(idx);
            bind_combine_node(ui, slot_panel, node)?;
            if let Some(n) = node {
                let cx = combine_slot_center_x(up_count, idx, up_pitch);
                ui.set_panel_placement(
                    slot_panel,
                    crate::PanelPlacement {
                        margin_left: Some(crate::LayoutUnit::px(cx - m.item_w / 2)),
                        ..crate::PanelPlacement::default()
                    },
                )?;
                self.combine_items.push((slot_panel, n.item));
            }
        }
        bind_diagonal_connectors(
            ui,
            &panels.up_connectors,
            &tree.builds_into[..up_count],
            sel_gold,
            sel_center_y,
            m.up_y + m.item_h / 2,
            up_pitch,
        )?;

        ui.set_visible(panels.parts_row, has_parts)?;
        for (idx, &slot_panel) in panels.parts.iter().enumerate() {
            let node = tree.parts.get(idx);
            bind_combine_node(ui, slot_panel, node)?;
            if let Some(n) = node {
                let cx = combine_slot_center_x(part_count, idx, part_pitch);
                ui.set_panel_placement(
                    slot_panel,
                    crate::PanelPlacement {
                        margin_left: Some(crate::LayoutUnit::px(cx - m.item_w / 2)),
                        ..crate::PanelPlacement::default()
                    },
                )?;
                self.combine_items.push((slot_panel, n.item));
            }
        }
        bind_diagonal_connectors(
            ui,
            &panels.part_connectors,
            &tree.parts[..part_count],
            sel_gold,
            sel_center_y,
            m.part_y + m.item_h / 2,
            part_pitch,
        )?;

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
            buyback: qb.buyback,
        };
        if self.last_quickbuy.as_ref() == Some(&key) {
            return Ok(());
        }
        self.quickbuy_items.clear();
        let empty = qb.slots.is_empty();
        ui.toggle(panels.host, "ShowHint", empty)?;
        ui.toggle(panels.host, "ShopInRange", qb.in_shop_range)?;
        let has_cost = qb.buyback.is_some();
        let on_cooldown = qb.buyback.is_some_and(|b| b.cooldown_seconds > 0);
        let disabled = qb.buyback.is_none_or(|b| !b.can_buyback);
        let unit_dead = qb.buyback.is_some_and(|b| b.unit_dead);
        ui.toggle(panels.host, "HasBuybackCost", has_cost)?;
        ui.toggle(panels.host, "HasBuybackCooldown", on_cooldown)?;
        ui.toggle(panels.host, "BuybackDisabled", disabled)?;
        ui.toggle(panels.host, "UnitDead", unit_dead)?;
        ui.optional(
            panels.host,
            "buyback_gold_surplus",
            qb.buyback.map(|b| UiText::Number(b.surplus)),
        )?;
        ui.optional(
            panels.host,
            "buyback_cooldown",
            qb.buyback
                .filter(|b| b.cooldown_seconds > 0)
                .map(|b| UiText::Clock(i32::from(b.cooldown_seconds))),
        )?;
        ui.set_visible(panels.row0, !empty)?;
        ui.set_visible(panels.row1, qb.slots.len() > 4)?;
        if let Some(overflow_panel) = panels.overflow {
            let extra = qb.slots.len().saturating_sub(MAX_QUICKBUY_SLOTS);
            ui.toggle(overflow_panel, "Hidden", extra == 0)?;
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
        for (tab, control, panel, tab_class) in [
            (
                ShopTab::Basics,
                "GridBasicsTab",
                "GridBasicItemsCategory",
                "ShowBasicItemsTab",
            ),
            (
                ShopTab::Upgrades,
                "GridUpgradesTab",
                "GridUpgradesCategory",
                "ShowUpgradeItemsTab",
            ),
            (
                ShopTab::Neutrals,
                "GridNeutralsTab",
                "GridNeutralsCategory",
                "ShowNeutralItemsTab",
            ),
        ] {
            let selected = view.tab == tab;
            ui.toggle(self.grid, tab_class, selected)?;
            if let Ok(tab_panel) = ui.resolve(self.grid, control) {
                ui.set_selected(tab_panel, selected)?;
            }
            if let Ok(contents) = ui.resolve(self.grid, panel) {
                ui.set_visible(contents, selected)?;
                ui.set_selected(contents, selected)?;
            }
        }
        if searching {
            let mut empty = true;
            for item in self.listings.iter().filter_map(|row| row.found.as_ref()) {
                let show = query
                    .split_whitespace()
                    .all(|s| item.searchable.contains(s));
                ui.set_visible(item.row, show)?;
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
    ui.toggle(cell, "MainShopItem", !s.secret_shop)?;
    ui.toggle(cell, "SecretShopItem", s.secret_shop)?;
    ui.toggle(cell, "CanPurchase", s.can_purchase)?;
    ui.toggle(
        cell,
        "AvailableAtOtherShop",
        s.at_other_shop && !s.secret_shop,
    )?;
    ui.toggle(
        cell,
        "AvailableAtOtherShopSecretShop",
        s.at_other_shop && s.secret_shop,
    )?;
    ui.toggle(cell, "OutOfStock", s.out_of_stock)?;
    ui.toggle(cell, "Purchased", s.owned)?;
    ui.toggle(cell, "ShowStockAmount", s.stock.is_some())?;
    ui.number(cell, "stock_amount", i32::from(s.stock.unwrap_or(0)))?;
    Ok(())
}

fn bind_combine_node(ui: &mut Ui, panel: PanelId, node: Option<&CombineNode>) -> Result<(), Error> {
    ui.set_visible(panel, node.is_some())?;
    ui.toggle(panel, "Visible", node.is_some())?;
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

fn adaptive_combine_pitch(count: usize, item_w: i32) -> i32 {
    if count <= 1 {
        return 0;
    }
    let usable = COMBINE_CANVAS_W - item_w - 2 * COMBINE_SIDE_INSET;
    (usable / count as i32).clamp(item_w + COMBINE_MIN_GAP, COMBINE_MAX_PITCH)
}

fn combine_slot_center_x(count: usize, index: usize, pitch: i32) -> i32 {
    let span = (count.saturating_sub(1) as i32) * pitch;
    COMBINE_CENTER_X - span / 2 + (index as i32) * pitch
}

/// Integer `round(10 * hypot(dx, dy))` via `i64::isqrt`, zero float arithmetic.
fn hypot_tenths(dx: i32, dy: i32) -> i32 {
    let sq = (i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy)) * 400;
    if sq == 0 {
        return 0;
    }
    ((sq.isqrt() + 1) / 2) as i32
}

/// Integer `round(100 * degrees(atan2(dy, dx)))` via 20-step CORDIC vectoring (<0.01° error).
fn atan2_hundredths_deg(dy: i32, dx: i32) -> i32 {
    if dx == 0 && dy == 0 {
        return 0;
    }
    let mut x = i64::from(dx.unsigned_abs()) << 24;
    let mut y = i64::from(dy.unsigned_abs()) << 24;
    let mut ang = 0i64;
    for (k, &step) in CORDIC_ATAN_TENTHOUSANDTHS_DEG.iter().enumerate() {
        let (nx, ny) = if y > 0 {
            ang += step;
            (x + (y >> k), y - (x >> k))
        } else {
            ang -= step;
            (x - (y >> k), y + (x >> k))
        };
        x = nx;
        y = ny;
    }
    let mut deg100 = ((ang + 50) / 100) as i32;
    if dx < 0 {
        deg100 = 18000 - deg100;
    }
    if dy < 0 {
        deg100 = -deg100;
    }
    deg100
}

/// Lay out stock diagonal `.Connector` beams (`transform-origin: 0% 50%` + `rotateZ(atan2)`)
/// connecting the selected item center straight to each upgrade/component item center.
fn bind_diagonal_connectors(
    ui: &mut Ui,
    connectors: &[PanelId],
    nodes: &[CombineNode],
    start_gold: bool,
    start_y: i32,
    end_y: i32,
    pitch: i32,
) -> Result<(), Error> {
    let count = nodes.len().min(connectors.len());
    let half_t = CONNECTOR_THICKNESS / 2;
    for (idx, &panel) in connectors.iter().enumerate() {
        let Some(node) = (idx < count).then(|| &nodes[idx]) else {
            ui.set_visible(panel, false)?;
            ui.toggle(panel, "Visible", false)?;
            continue;
        };
        let end_x = combine_slot_center_x(count, idx, pitch);
        let dx = end_x - COMBINE_CENTER_X;
        let dy = end_y - start_y;
        let len_tenths = hypot_tenths(dx, dy).max(10);
        let deg100 = atan2_hundredths_deg(dy, dx);
        let end_gold = node.owned || node.can_purchase;
        ui.set_visible(panel, true)?;
        ui.toggle(panel, "Visible", true)?;
        ui.toggle(panel, "GoldtoGold", start_gold && end_gold)?;
        ui.toggle(panel, "GoldtoNothing", start_gold && !end_gold)?;
        ui.toggle(panel, "NothingtoGold", !start_gold && end_gold)?;
        ui.toggle(panel, "NothingtoNothing", !start_gold && !end_gold)?;
        ui.set_panel_placement(
            panel,
            crate::PanelPlacement {
                margin_left: Some(crate::LayoutUnit::px(COMBINE_CENTER_X)),
                margin_top: Some(crate::LayoutUnit::px(start_y - half_t)),
                width: Some(crate::LayoutUnit::px(len_tenths).scaled(1, 10)),
                rotate_z: Some(crate::PanelPlacement::rotate_z_hundredths_deg(deg100)),
                ..crate::PanelPlacement::default()
            },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DocumentId, LayoutUnit, Viewport};
    use heatel::panorama::{Layout, Panel as XmlPanel, parse_css};

    #[test]
    fn hypot_tenths_matches_exact_integer_pythagorean_and_rounded_lengths() {
        assert_eq!(hypot_tenths(0, 0), 0);
        assert_eq!(hypot_tenths(3, 4), 50);
        assert_eq!(hypot_tenths(-5, 12), 130);
        assert_eq!(hypot_tenths(10, 10), 141);
        assert_eq!(hypot_tenths(54, -45), 703);
    }

    #[test]
    fn atan2_hundredths_deg_covers_all_quadrants_and_axes() {
        assert_eq!(atan2_hundredths_deg(0, 0), 0);
        assert_eq!(atan2_hundredths_deg(0, 10), 0);
        assert_eq!(atan2_hundredths_deg(10, 0), 9000);
        assert_eq!(atan2_hundredths_deg(-10, 0), -9000);
        assert_eq!(atan2_hundredths_deg(0, -10), 18000);
        assert!((atan2_hundredths_deg(10, 10) - 4500).abs() <= 2);
        assert!((atan2_hundredths_deg(-10, 10) + 4500).abs() <= 2);
        assert!((atan2_hundredths_deg(10, -10) - 13500).abs() <= 2);
        assert!((atan2_hundredths_deg(-10, -10) + 13500).abs() <= 2);
    }

    #[test]
    fn combine_hud_css_matches_rust_canvas_and_tier_metrics() {
        let sheet = parse_css(super::super::HUD_CSS).unwrap();
        let make = |kind: &str, id: &str, children: Vec<XmlPanel>| XmlPanel {
            kind: kind.into(),
            id: Some(id.into()),
            children,
            ..XmlPanel::default()
        };
        let root_panel = make(
            "DOTAShopItemCombines",
            "ItemCombines",
            vec![make(
                "Panel",
                "CombineItemsInner",
                vec![
                    make("Panel", "CombineUpgradesRow", vec![]),
                    make(
                        "Panel",
                        "CombineSelectedRow",
                        vec![
                            make("DOTAShopItem", "CombineSelected", vec![]),
                            make("Label", "CombineRecipeCost", vec![]),
                        ],
                    ),
                    make("Panel", "CombinePartsRow", vec![]),
                ],
            )],
        );
        let layout = Layout {
            styles: vec![StyleInclude {
                path: HUD_CSS_INCLUDE.into(),
            }],
            root: Some(root_panel),
            ..Layout::default()
        };
        let mut doc = Document::from(layout);
        doc.register(Layout {
            root: Some(make("DOTAShopItem", "ShopItemRoot", vec![])),
            ..Layout::default()
        })
        .unwrap();
        let mut ui = Ui::from_styles(
            DocumentId::new(1).unwrap(),
            Viewport::new(400, 120).unwrap(),
            doc,
            |_| Ok(sheet.clone()),
        )
        .unwrap();
        let inner = ui.resolve(ui.root(), "CombineItemsInner").unwrap();
        let up_row = ui.resolve(inner, "CombineUpgradesRow").unwrap();
        let sel_row = ui.resolve(inner, "CombineSelectedRow").unwrap();
        let part_row = ui.resolve(inner, "CombinePartsRow").unwrap();
        let sel = ui.resolve(sel_row, "CombineSelected").unwrap();
        let cost = ui.resolve(sel_row, "CombineRecipeCost").unwrap();

        for (has_up, has_parts) in [(false, false), (true, false), (false, true), (true, true)] {
            ui.toggle(inner, "CombineHasUpgrades", has_up).unwrap();
            ui.toggle(inner, "CombineHasParts", has_parts).unwrap();
            ui.flush();
            let m = combine_metrics(has_up, has_parts);
            let inner_rect = ui.panel(inner).unwrap().geometry.rect;
            assert_eq!(inner_rect.size[0], LayoutUnit::px(COMBINE_CANVAS_W));
            assert_eq!(inner_rect.size[1], LayoutUnit::px(82));
            let sel_row_rect = ui.panel(sel_row).unwrap().geometry.rect;
            assert_eq!(sel_row_rect.size[1], LayoutUnit::px(m.item_h));
            assert_eq!(
                sel_row_rect.origin[1] - inner_rect.origin[1],
                LayoutUnit::px(m.sel_y)
            );
            let sel_rect = ui.panel(sel).unwrap().geometry.rect;
            assert_eq!(
                sel_rect.size,
                [LayoutUnit::px(m.item_w), LayoutUnit::px(m.item_h)]
            );
            assert_eq!(
                sel_rect.origin[0] - inner_rect.origin[0],
                LayoutUnit::px(COMBINE_CENTER_X - m.item_w / 2)
            );
            let cost_rect = ui.panel(cost).unwrap().geometry.rect;
            assert_eq!(
                cost_rect.origin[0] - inner_rect.origin[0],
                LayoutUnit::px(COMBINE_CENTER_X + m.item_w / 2 + 8)
            );
            if has_up {
                let r = ui.panel(up_row).unwrap().geometry.rect;
                assert_eq!(r.size[1], LayoutUnit::px(m.item_h));
                assert_eq!(r.origin[1] - inner_rect.origin[1], LayoutUnit::px(m.up_y));
            }
            if has_parts {
                let r = ui.panel(part_row).unwrap().geometry.rect;
                assert_eq!(r.size[1], LayoutUnit::px(m.item_h));
                assert_eq!(r.origin[1] - inner_rect.origin[1], LayoutUnit::px(m.part_y));
            }
        }
    }
}
