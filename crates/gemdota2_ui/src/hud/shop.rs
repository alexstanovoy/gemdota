use super::{
    HUD_CSS_INCLUDE, ItemId, NeutralPart, NeutralShelf, NeutralsView, neutrals, shop_search,
};
use crate::{
    ActionId, Document, Error, Image, LayoutUnit, LocKey, Locale, PanelId, PanelPlacement,
    PlayerText, Stock, Ui, UiText,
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

const CONNECTOR_THICKNESS: i32 = 3;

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
    /// Present in search results and combine trees, without adding a cell to the tab grid.
    pub search_only: bool,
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
            search_only: false,
        })
    }

    #[must_use]
    pub fn on_shelf(self, shelf: NeutralShelf) -> Self {
        Self {
            neutral: Some(shelf),
            ..self
        }
    }

    #[must_use]
    pub fn search_only(self) -> Self {
        Self {
            search_only: true,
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
    /// Empties the search, while there is something in it.
    pub clear_search_action: Option<ActionId>,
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
        if !p.search_only {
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
    let connectors = element(root(&mut combines)?, "ConnectorsContainer")?;
    for (part, count) in [
        ("CombineUpConn", MAX_COMBINE_UPGRADES),
        ("CombinePartConn", MAX_COMBINE_PARTS),
    ] {
        connectors.children.extend((0..count).map(|i| {
            let mut connector = widget("Panel", format!("{part}{i}"));
            connector.classes.push("Connector".into());
            connector.attributes.push(heatel::panorama::Attribute {
                name: "hittest".into(),
                value: "false".into(),
            });
            connector
        }));
    }
    let items = element(root(&mut combines)?, "ItemsContainer")?;
    let upgrades = (0..MAX_COMBINE_UPGRADES).map(|i| format!("CombineInto{i}"));
    let parts = (0..MAX_COMBINE_PARTS).map(|i| format!("CombinePart{i}"));
    let ids = upgrades.chain(["CombineSelected".into()]).chain(parts);
    items
        .children
        .extend(ids.map(|id| widget("DOTAShopItem", id)));
    doc.register(combines)?;
    let mut quickbuy = stock.layout("DOTAQuickBuy")?;
    quickbuy.styles.push(StyleInclude {
        path: HUD_CSS_INCLUDE.into(),
    });
    doc.register(quickbuy)?;
    Ok(())
}

struct Listing {
    grid: Option<PanelId>,
    /// Absent for what no search finds.
    entry: Option<shop_search::Entry>,
    last: Option<Offer>,
}

/// A row among what a search finds, and what of the catalogue it shows as it was offered then.
struct ResultRow {
    row: PanelId,
    purchase: PanelId,
    shown: Option<(usize, Offer)>,
}

struct CombinePanels {
    /// What the items stand in, and under it their lines to the chosen one.
    area: PanelId,
    connectors: PanelId,
    selected: PanelId,
    /// The places of a row, each with its line.
    parts: Vec<[PanelId; 2]>,
    upgrades: Vec<[PanelId; 2]>,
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

struct NeutralEnchantmentTier {
    list: PanelId,
    cells: Vec<(ItemId, PanelId)>,
}

pub(super) struct Shop {
    host: PanelId,
    grid: PanelId,
    basics_tab: PanelId,
    upgrades_tab: PanelId,
    neutrals_tab: Option<PanelId>,
    search: PanelId,
    clear_search: PanelId,
    results: PanelId,
    catalog: Vec<Product>,
    listings: Vec<Listing>,
    rows: Vec<ResultRow>,
    /// What the search finds, by the places in the catalogue.
    found: Vec<usize>,
    focus: Option<PanelId>,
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
    neutral_enchantment_lists: [Option<NeutralEnchantmentTier>; neutrals::NEUTRAL_TIERS],
    last_enchantment_order: [Vec<ItemId>; neutrals::NEUTRAL_TIERS],
}

impl Shop {
    pub fn new(ui: &mut Ui, catalog: &[Product]) -> Result<Self, Error> {
        let host = ui.named("shop")?;
        let grid = ui.resolve(host, "GridMainShop")?;
        let basics_tab = ui.resolve(grid, "GridBasicsTab")?;
        let upgrades_tab = ui.resolve(grid, "GridUpgradesTab")?;
        let neutrals_tab = ui.resolve(grid, "GridNeutralsTab").ok();
        let search = ui.resolve(host, "SearchTextEntry")?;
        let clear_search = ui.resolve(host, "ClearSearchButton")?;
        let results = ui.resolve(host, "SearchResults")?;
        let combines = ui.resolve(host, "ItemCombines").ok().and_then(|c| {
            let named = |name: &str| ui.resolve(c, name).ok();
            let row = |count, item: &str, line: &str| -> Option<Vec<[PanelId; 2]>> {
                let numbered = |part: &str, i| named(&format!("{part}{i}"));
                let places = (0..count).map(|i| Some([numbered(item, i)?, numbered(line, i)?]));
                places.collect()
            };
            Some(CombinePanels {
                area: named("ItemsContainer")?,
                connectors: named("ConnectorsContainer")?,
                selected: named("CombineSelected")?,
                parts: row(MAX_COMBINE_PARTS, "CombinePart", "CombinePartConn")?,
                upgrades: row(MAX_COMBINE_UPGRADES, "CombineInto", "CombineUpConn")?,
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
            clear_search,
            results,
            catalog: catalog.to_vec(),
            listings: Vec::new(),
            rows: Vec::new(),
            found: Vec::new(),
            focus: None,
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
            neutral_enchantment_lists: Default::default(),
            last_enchantment_order: Default::default(),
        })
    }

    /// What the shop itself has at a panel, or around it.
    pub fn product_at_panel(&self, ui: &Ui, panel: PanelId) -> Option<&Product> {
        let mut cursor = Some(panel);
        while let Some(id) = cursor {
            let row = self
                .rows
                .iter()
                .find(|row| row.row == id || row.purchase == id);
            let found = row.and_then(|row| Some(row.shown?.0));
            let index = found.or_else(|| self.listings.iter().position(|row| row.grid == Some(id)));
            if let Some(index) = index {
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
            let grid = if item.search_only {
                None
            } else {
                if previous != Some((&item.category, item.tab)) {
                    previous = Some((&item.category, item.tab));
                    let column = grid_columns
                        .get(&index)
                        .copied()
                        .ok_or_else(|| Error::MissingPanel(format!("ShopColumn{index}")))?;
                    if let Some(shelf) = item.neutral {
                        let tier_idx = usize::from(shelf.tier).checked_sub(1);
                        let opens = tier_idx.and_then(|tier| view.neutrals.opens.get(tier));
                        let opens = opens.ok_or(Error::InvalidBinding("no such neutral tier"))?;
                        ui.number(column, "tier_number", i32::from(shelf.tier))?;
                        ui.string(column, "tier_times", neutrals::opening(*opens)?)?;
                        if let Some(tier_idx) = tier_idx
                            && let Ok(list) = ui.resolve(column, "NeutralEnhancementsList")
                        {
                            self.neutral_enchantment_lists[tier_idx] =
                                Some(NeutralEnchantmentTier {
                                    list,
                                    cells: Vec::new(),
                                });
                        }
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
                if let Some(shelf) = item.neutral
                    && shelf.part == NeutralPart::Enchantment
                    && let Some(tier_idx) = usize::from(shelf.tier).checked_sub(1)
                    && let Some(tier) = self.neutral_enchantment_lists[tier_idx].as_mut()
                {
                    tier.cells.push((item.id, cell));
                }
                Some(cell)
            };
            let is_found = !item.is_enchantment();
            listings.push(Listing {
                grid,
                entry: is_found.then(|| shop_search::Entry::new(&ui.locale, item)),
                last: None,
            });
        }
        for row in result_rows.into_values() {
            ui.set_visible(row, false)?;
            self.rows.push(ResultRow {
                row,
                purchase: ui.resolve(row, "ShopItem")?,
                shown: None,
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
        ui.bind_action(self.clear_search, view.clear_search_action)?;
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
            if let Some(cell) = row.grid {
                bind_offer(ui, cell, product, fact)?;
            }
            row.last = Some(fact);
        }
        self.bind_results(ui, view)?;
        self.crafting.bind(ui, &view.neutrals)?;
        self.bind_neutral_enchantment_order(ui, &view.neutrals.enchantment_order)?;
        self.bind_combines(ui, view.combines)
    }

    /// Reorders each tier's `NeutralEnhancementsList` children so hero-filtered views show
    /// global enchantments before own-attribute enchantments while `ALL` keeps catalog order.
    fn bind_neutral_enchantment_order(
        &mut self,
        ui: &mut Ui,
        order: &[&[ItemId]; neutrals::NEUTRAL_TIERS],
    ) -> Result<(), Error> {
        for (tier_idx, wanted) in order.iter().enumerate() {
            if self.last_enchantment_order[tier_idx].as_slice() == *wanted {
                continue;
            }
            if let Some(tier) = &self.neutral_enchantment_lists[tier_idx] {
                let mut ordered = Vec::with_capacity(tier.cells.len());
                if wanted.is_empty() {
                    ordered.extend(tier.cells.iter().map(|&(_, panel)| panel));
                } else {
                    for &item in *wanted {
                        if let Some(&(_, panel)) = tier.cells.iter().find(|&&(id, _)| id == item)
                            && !ordered.contains(&panel)
                        {
                            ordered.push(panel);
                        }
                    }
                    for &(_, panel) in &tier.cells {
                        if !ordered.contains(&panel) {
                            ordered.push(panel);
                        }
                    }
                }
                ui.reorder_children(tier.list, &ordered)?;
            }
            self.last_enchantment_order[tier_idx] = wanted.to_vec();
        }
        Ok(())
    }

    /// Shows what the search found, the best of it first and marked as the one that is chosen.
    fn bind_results(&mut self, ui: &mut Ui, view: &ShopView<'_>) -> Result<(), Error> {
        for (place, row) in self.rows.iter_mut().enumerate() {
            let shown = self
                .found
                .get(place)
                .map(|&index| (index, view.offers[index]));
            if row.shown == shown {
                continue;
            }
            ui.set_visible(row.row, shown.is_some())?;
            if let Some((index, offer)) = shown {
                let product = &self.catalog[index];
                let icon = ui.resolve(row.purchase, "ItemImage")?;
                ui.bind_image(icon, product.icon.clone())?;
                ui.string(row.row, "item_name", UiText::Token(product.name.clone()))?;
                ui.number(row.row, "item_cost", offer.cost as i32)?;
                ui.toggle(row.row, "Even", place % 2 == 0)?;
                let tier = product.neutral.map(|shelf| shelf.tier);
                ui.toggle(row.row, "NeutralItem", tier.is_some())?;
                for other in 1..=neutrals::NEUTRAL_TIERS as u8 {
                    let class = format!("NeutralTier{other}");
                    ui.toggle(row.row, &class, tier == Some(other))?;
                }
                ui.number(row.row, "tier_number", i32::from(tier.unwrap_or(0)))?;
                bind_offer(ui, row.purchase, product, offer)?;
            }
            row.shown = shown;
        }
        // As in the game, what is found takes the focus from the field, which goes on being written in.
        let best = self.rows.first().filter(|row| row.shown.is_some());
        let field = view.search_focused.then_some(self.search);
        let focus = best.map(|best| best.row).or(field);
        if self.focus != focus {
            ui.set_focus(focus)?;
            self.focus = focus;
        }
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
        // The ground of the tree stays without one, and the shop over it where it is.
        let tree = tree.and_then(|tree| Some((tree, tree.selected.as_ref()?)));
        ui.set_visible(panels.connectors, tree.is_some())?;
        ui.set_visible(panels.area, tree.is_some())?;
        let Some((tree, selected)) = tree else {
            self.last_combines = Some(None);
            return Ok(());
        };
        bind_combine_node(ui, panels.selected, Some(selected))?;
        ui.flush();
        let above = i32::from(!tree.builds_into.is_empty());
        let place = CombinePlace {
            area: ui.panel(panels.area)?.geometry.content_box.size,
            item: ui.panel(panels.selected)?.geometry.rect.size,
            rows: above + 1 + i32::from(!tree.parts.is_empty()),
        };
        let middle = place.middle(0, 1, above);
        place.put(ui, panels.selected, middle)?;
        self.combine_items.push((panels.selected, selected.item));
        let is_gold = |node: &CombineNode| node.owned || node.can_purchase;
        let rows = [
            (0, &panels.upgrades, &tree.builds_into),
            (above + 1, &panels.parts, &tree.parts),
        ];
        for (row, slots, nodes) in rows {
            let count = nodes.len().min(slots.len()) as i32;
            for (idx, &[slot, connector]) in slots.iter().enumerate() {
                let node = nodes.get(idx);
                bind_combine_node(ui, slot, node)?;
                ui.set_visible(connector, node.is_some())?;
                ui.toggle(connector, "Visible", node.is_some())?;
                let Some(node) = node else {
                    continue;
                };
                let at = place.middle(idx as i32, count, row);
                place.put(ui, slot, at)?;
                self.combine_items.push((slot, node.item));
                bind_connector(ui, connector, [selected, node].map(is_gold), middle, at)?;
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
            }
        }

        ui.set_visible(panels.sticky, qb.sticky.is_some())?;
        if let Some(s) = &qb.sticky {
            ui.bind_image(ui.resolve(panels.sticky, "ItemImage")?, s.icon.clone())?;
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
        }
        self.last_quickbuy = Some(key);
        Ok(())
    }

    fn filter(&mut self, ui: &mut Ui, view: &ShopView<'_>) -> Result<(), Error> {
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
        self.found = if searching {
            let listings = self.listings.iter().zip(view.offers).enumerate();
            let entries = listings.filter_map(|(index, (listing, offer))| {
                Some((index, listing.entry.as_ref()?, offer.cost))
            });
            shop_search::find(entries, &query)
        } else {
            Vec::new()
        };
        if searching {
            let empty = self.found.is_empty();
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

/// Shows on one panel what the shop offers of a product.
fn bind_offer(ui: &mut Ui, cell: PanelId, product: &Product, offer: Offer) -> Result<(), Error> {
    // Nobody buys a neutral item, so that no frame tells whether it can be bought.
    let sold = product.neutral.is_none();
    ui.bind_action(cell, Some(offer.action))?;
    if !sold {
        ui.toggle(cell, "NeutralChoiceSelected", offer.owned)?;
        ui.toggle(cell, "NeutralItemFound", offer.can_purchase)?;
    }
    let state = ShopItemState {
        can_purchase: offer.can_purchase && sold,
        secret_shop: offer.secret_shop,
        at_other_shop: offer.at_other_shop && sold,
        out_of_stock: offer.stock == Some(0),
        owned: offer.owned && sold,
        stock: offer.stock,
    };
    bind_shop_item_classes(ui, cell, state)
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

/// Where the items of a combine tree stand, as build 7029 has them: those of a row each in the middle
/// of an equal share of the width, and the rows with the same room between, above and under them.
struct CombinePlace {
    area: [LayoutUnit; 2],
    item: [LayoutUnit; 2],
    rows: i32,
}

impl CombinePlace {
    fn middle(&self, index: i32, count: i32, row: i32) -> [LayoutUnit; 2] {
        let height = self.item[1].raw();
        let free = self.area[1].raw() - self.rows * height;
        let above = free * (row + 1) / (self.rows + 1) + row * height;
        [
            self.area[0].scaled(2 * index + 1, 2 * count),
            LayoutUnit::from_raw(above + height / 2),
        ]
    }

    fn put(&self, ui: &mut Ui, item: PanelId, middle: [LayoutUnit; 2]) -> Result<(), Error> {
        ui.set_panel_placement(
            item,
            PanelPlacement {
                margin_left: Some(middle[0] - self.item[0].scaled(1, 2)),
                margin_top: Some(middle[1] - self.item[1].scaled(1, 2)),
                ..PanelPlacement::default()
            },
        )
    }
}

/// The length of a way, in integers alone.
fn length(way: [LayoutUnit; 2]) -> LayoutUnit {
    let [x, y] = way.map(|side| i64::from(side.raw()));
    LayoutUnit::from_raw((x * x + y * y).isqrt() as i32)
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

/// Lays a stock `.Connector` (`transform-origin: 0% 50%`) from the middle of the selected item to that
/// of another. `ends` tells which of the two are gold: owned, or in reach of the purse.
fn bind_connector(
    ui: &mut Ui,
    connector: PanelId,
    ends: [bool; 2],
    from: [LayoutUnit; 2],
    to: [LayoutUnit; 2],
) -> Result<(), Error> {
    for (class, held) in [
        ("GoldtoGold", [true, true]),
        ("GoldtoNothing", [true, false]),
        ("NothingtoGold", [false, true]),
        ("NothingtoNothing", [false, false]),
    ] {
        ui.toggle(connector, class, ends == held)?;
    }
    let way = [to[0] - from[0], to[1] - from[1]];
    ui.toggle(connector, "VerticalConnector", way[0] == LayoutUnit::ZERO)?;
    let turn = atan2_hundredths_deg(way[1].raw(), way[0].raw());
    ui.set_panel_placement(
        connector,
        PanelPlacement {
            margin_left: Some(from[0]),
            margin_top: Some(from[1] - LayoutUnit::px(CONNECTOR_THICKNESS).scaled(1, 2)),
            width: Some(length(way)),
            rotate_z: Some(PanelPlacement::rotate_z_hundredths_deg(turn)),
            ..PanelPlacement::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_way_is_as_long_as_its_sides_say() {
        let long = |x, y| length([x, y].map(LayoutUnit::px));
        assert_eq!(long(0, 0), LayoutUnit::ZERO);
        assert_eq!(long(3, 4), LayoutUnit::px(5));
        assert_eq!(long(-5, 12), LayoutUnit::px(13));
        // The root of 200, in parts of 64.
        assert_eq!(long(10, 10), LayoutUnit::from_raw(905));
        assert_eq!(long(54, -45), LayoutUnit::from_raw(4498));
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

    /// Left and top edges of the frames in pictures of build 7029, where the tree has 512 by 94 pixels:
    /// Boots of Speed, Divine Rapier, Yasha and Magic Wand.
    #[test]
    fn the_items_of_a_tree_stand_where_the_game_has_them() {
        let edges = |rows, row, count: i32| -> Vec<[i32; 2]> {
            let place = CombinePlace {
                area: [512, 94].map(LayoutUnit::px),
                item: [LayoutUnit::px(40), LayoutUnit::from_raw(1861)],
                rows,
            };
            let corner = |index| {
                let middle = place.middle(index, count, row);
                [0, 1].map(|axis| {
                    let edge = middle[axis] - place.item[axis].scaled(1, 2);
                    (edge.raw() + 32) >> 6
                })
            };
            (0..count).map(corner).collect()
        };
        assert_eq!(edges(2, 0, 5), [31, 134, 236, 338, 441].map(|x| [x, 12]));
        assert_eq!(edges(2, 1, 1), [[236, 53]]);
        assert_eq!(edges(2, 1, 2), [[108, 53], [364, 53]]);
        assert_eq!(edges(3, 0, 3), [[65, 2], [236, 2], [407, 2]]);
        assert_eq!(edges(3, 1, 1), [[236, 32]]);
        assert_eq!(edges(3, 2, 4), [44, 172, 300, 428].map(|x| [x, 63]));
    }
}
