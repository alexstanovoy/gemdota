//! Neutral items: the count of Madstone beside the inventory, and what is told of the items.
use super::tooltip::{
    Details, bind_description, description_rows, format_special_attributes, frame_tooltip,
};
use crate::{
    ActionId, Document, Error, Image, PanelId, PlayerText, Ratio, Stock, Ui, UiText,
    stock::{element, root},
};
use heatel::panorama::{Attribute, Panel};

/// How many tiers of neutral items there are.
pub const NEUTRAL_TIERS: usize = 4;

/// Where the Neutrals tab of the shop keeps an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NeutralShelf {
    pub part: NeutralPart,
    /// Counted from one.
    pub tier: u8,
}

pub(super) const ITEM_TAG: &str = "DOTATooltipNeutralItem";
/// The stock layout of this one has the tag of the other.
pub(super) const CRAFTING_TAG: &str = "DOTATooltipNeutralCrafting";
const CRAFTING_LAYOUT: &str = "panorama/layout/tooltips/tooltip_neutral_crafting.vxml_c";

/// What a hero has gathered for its next neutral item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Madstone {
    pub count: u16,
    /// How many the next item takes.
    pub cost: u16,
    /// Of the next item, counted from one.
    pub tier: u8,
    /// Whether the item can be made now.
    pub craftable: bool,
    /// In how many seconds more can be had, for a hero that has all it may until a tier opens.
    pub opens_in: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NeutralPart {
    Artifact,
    Enchantment,
    /// An artifact with its enchantment, as a hero has it.
    Whole,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NeutralItem {
    pub part: NeutralPart,
    pub tier: u8,
    pub item: Details,
    pub enchantment: Option<Details>,
}

/// When a tier opens, in seconds of the match, and whether it is the one that heroes craft now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TierTime {
    pub opens: u32,
    pub active: bool,
}

/// `15:00+`, as the game writes when a tier opens.
pub(super) fn opening(seconds: u32) -> Result<UiText, Error> {
    let text = format!("{}:{:02}+", seconds / 60, seconds % 60);
    PlayerText::new(&text).map(UiText::Player)
}

fn html(panel: &mut Panel) {
    panel.attributes.push(Attribute {
        name: "html".into(),
        value: "true".into(),
    });
}

/// Names the first label of a class, to bind it by.
fn name_label(panel: &mut Panel, class: &str, name: &str) {
    if panel.kind == "Label" && panel.classes.iter().any(|held| held == class) {
        panel.id = Some(name.into());
    }
    for child in &mut panel.children {
        name_label(child, class, name);
    }
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let base = stock.load_path("panorama/layout/tooltips/tooltip_base.vxml_c")?;
    let mut item = stock.layout(ITEM_TAG)?;
    let details = item
        .snippets
        .iter()
        .find(|snippet| snippet.name == "EnhancementDetails")
        .ok_or_else(|| Error::MissingSnippet("EnhancementDetails".into()))?;
    let mut details = details.panel.clone();
    details.classes.push("FirstEnhancementSnippet".into());
    name_label(&mut details, "NeutralBody", "EnchantmentText");
    let tooltip = root(&mut item)?;
    name_label(tooltip, "NeutralSubtitle", "NeutralSubtitle");
    element(tooltip, "EnhancementContainer")?
        .children
        .push(details);
    element(tooltip, "AbilityDescriptionContainer")?
        .children
        .extend(description_rows());
    html(element(tooltip, "AbilityLore")?);
    frame_tooltip(&base, doc, ITEM_TAG, format!("{ITEM_TAG}Window"), item)?;

    let mut crafting = stock.load_path(CRAFTING_LAYOUT)?;
    let tier = crafting
        .snippets
        .iter()
        .find(|snippet| snippet.name == "TierTimingInfo")
        .ok_or_else(|| Error::MissingSnippet("TierTimingInfo".into()))?;
    let tier = tier.panel.clone();
    let tiers = element(root(&mut crafting)?, "TierList")?;
    for number in 1..=NEUTRAL_TIERS {
        let mut tier = tier.clone();
        tier.id = Some(format!("Tier{number}"));
        tier.classes.push(format!("NeutralItemTier{number}"));
        // A line leads to it from the one before.
        if number > 1 {
            tier.classes.push("DisplaySeperator".into());
        }
        tiers.children.push(tier);
    }
    let window = format!("{CRAFTING_TAG}Window");
    frame_tooltip(&base, doc, CRAFTING_TAG, window, crafting)
}

pub(super) fn bind_item(ui: &mut Ui, window: PanelId, told: &NeutralItem) -> Result<(), Error> {
    for tier in 1..=NEUTRAL_TIERS {
        let own = usize::from(told.tier) == tier;
        ui.toggle(window, &format!("NeutralItemTier{tier}"), own)?;
    }
    let item = &told.item;
    let name = item
        .name
        .clone()
        .ok_or(Error::InvalidBinding("a neutral item without a name"))?;
    ui.string(window, "item_name", UiText::Token(name.clone()))?;
    ui.bind_image(ui.resolve(window, "BaseItem")?, item.icon.clone())?;
    let subtitle = ui.token(match told.part {
        NeutralPart::Artifact => "DOTA_NeutralTooltip_Subtitle_Trinket",
        NeutralPart::Enchantment => "DOTA_NeutralTooltip_Subtitle_Enhancement",
        NeutralPart::Whole => "DOTA_NeutralTooltip_Subtitle_Both",
    })?;
    ui.set_token(ui.resolve(window, "NeutralSubtitle")?, Some(subtitle))?;
    ui.number(window, "neutral_item_tier", i32::from(told.tier))?;
    ui.set_visible(ui.resolve(window, "ItemSubtitleRow")?, false)?;

    let active = ui.resolve(window, "AbilityDescriptionContainer")?;
    ui.set_specials(active, item.level, item.specials.clone())?;
    bind_description(ui, active, item)?;
    ui.toggle(window, "HasCooldown", !item.cooldown_tenths.is_empty())?;
    ui.toggle(window, "HasManaCost", !item.mana.is_empty())?;
    let cooldown = (!item.cooldown_tenths.is_empty())
        .then(|| UiText::TenthsLevels(item.cooldown_tenths.clone().into()));
    ui.optional(window, "current_cooldown", cooldown)?;
    let mana = (!item.mana.is_empty()).then(|| UiText::Levels(item.mana.clone().into()));
    ui.optional(window, "current_manacost", mana)?;
    let mut specials = item.specials.iter();
    let range = specials.find(|special| special.name.as_ref() == "abilitycastrange");
    let range = range.and_then(|special| special.levels.first());
    let range = range.map(|range| PlayerText::new(range).map(UiText::Player));
    let range = range.transpose()?;
    ui.toggle(window, "HasCastRange", range.is_some())?;
    ui.optional(window, "current_castrange", range)?;

    let lore = ui.resolve(window, "AbilityLore")?;
    ui.toggle(lore, "HasLoreText", item.lore.is_some())?;
    ui.set_token(lore, item.lore.clone())?;

    let whole = told.enchantment.is_some();
    ui.toggle(window, "HasPassiveDesc", whole)?;
    ui.toggle(window, "HasActiveDesc", whole)?;
    // An enchantment has no other text than what it adds.
    let gives = match (&told.enchantment, told.part) {
        (Some(enchantment), _) => Some(enchantment),
        (None, NeutralPart::Enchantment) => Some(item),
        (None, _) => None,
    };
    let given = ui.resolve(window, "EnhancementContainer")?;
    ui.set_visible(given, gives.is_some())?;
    if let Some(gives) = gives {
        let name = gives.name.clone().unwrap_or(name);
        let (adds, lists) =
            format_special_attributes(&ui.locale, name.as_str(), gives.level, &gives.specials);
        let text = [adds, lists].join("<br>");
        let text = text.trim_start_matches("<br>").trim_end_matches("<br>");
        ui.set_rich_html(ui.resolve(given, "EnchantmentText")?, Some(text))?;
        ui.bind_image(ui.resolve(given, "Enhancement")?, gives.icon.clone())?;
        ui.string(given, "item_affix", UiText::Token(name))?;
    }
    Ok(())
}

pub(super) fn bind_crafting(
    ui: &mut Ui,
    window: PanelId,
    tiers: &[TierTime; NEUTRAL_TIERS],
) -> Result<(), Error> {
    for (tier, number) in tiers.iter().zip(1..) {
        let panel = ui.resolve(window, &format!("Tier{number}"))?;
        ui.toggle(panel, "TierActive", tier.active)?;
        ui.number(panel, "neutral_item_tier", number)?;
        ui.string(panel, "tier_timing", opening(tier.opens)?)?;
    }
    Ok(())
}

/// The counter over the slot of the neutral item.
pub(super) struct Counter {
    scope: PanelId,
    ring: PanelId,
    last: Option<Option<Madstone>>,
}

impl Counter {
    pub fn new(ui: &Ui) -> Result<Self, Error> {
        Ok(Self {
            scope: ui.named("center_block")?,
            ring: ui.named("inventory_neutral_madstone_progress")?,
            last: None,
        })
    }

    pub fn bind(&mut self, ui: &mut Ui, madstone: Option<Madstone>) -> Result<(), Error> {
        if self.last == Some(madstone) {
            return Ok(());
        }
        ui.toggle(self.scope, "HideMadstoneProgress", madstone.is_none())?;
        let craftable = madstone.is_some_and(|madstone| madstone.craftable);
        ui.toggle(self.scope, "NeutralCraftAvailable", craftable)?;
        let opens_in = madstone.and_then(|madstone| madstone.opens_in);
        let opens_in = opens_in.filter(|_| !craftable);
        ui.toggle(self.scope, "AtMadstoneLimit", opens_in.is_some())?;
        let opens_in = opens_in.map(|seconds| UiText::Clock(seconds as i32));
        ui.optional(self.scope, "madstone_unlock_time", opens_in)?;
        for tier in 1..=NEUTRAL_TIERS {
            let own = madstone.is_some_and(|madstone| usize::from(madstone.tier) == tier);
            ui.toggle(self.scope, &format!("NeutralCraftingTier{tier}"), own)?;
        }
        if let Some(madstone) = madstone {
            let count = i32::from(madstone.count);
            ui.number(self.scope, "current_madstone", count)?;
            let cost = i32::from(madstone.cost);
            ui.number(self.scope, "madstone_craft_amount", cost)?;
            let share = Ratio::fraction(u32::from(madstone.count), u32::from(madstone.cost));
            ui.set_progress(self.ring, share.or(Some(Ratio::ZERO)))?;
        }
        self.last = Some(madstone);
        Ok(())
    }
}

/// How many heroes of a side craft at most.
const MAX_CRAFTERS: usize = 5;
const TIMELINES: [&str; 2] = ["Team0TimelineHolder", "Team1TimelineHolder"];
const FILTER_GROUPS: [&str; 2] = [
    "NeutralItemsPlayerButtonsTeam0",
    "NeutralItemsPlayerButtonsTeam1",
];

/// A hero on its way through the tiers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crafter {
    pub hero: Option<Image>,
    /// How much of what each tier costs has been gathered.
    pub progress: [Ratio; NEUTRAL_TIERS],
    /// The tier, counted from one, of which an item can be crafted now.
    pub craftable: Option<u8>,
    /// The tier of the item the hero has crafted, and that item.
    pub crafted: Option<(u8, Option<Image>)>,
    /// Action bound to this hero's filter button in `View All Neutral Items`.
    pub filter_action: Option<ActionId>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NeutralsView<'a> {
    /// Whether all neutral items are listed, and not how the heroes come along with theirs.
    pub all: bool,
    pub view_all_action: Option<ActionId>,
    pub view_team_action: Option<ActionId>,
    pub filter_all_action: Option<ActionId>,
    /// Which `(team, crafter_index)` filter button is active in `View All` (`None` = `ALL`).
    pub selected_crafter: Option<(usize, usize)>,
    /// Per-tier display order for enchantment cells in `View All` when a hero filter is active
    /// (global enchantments first, then the hero's primary-attribute enchantments). Empty slices
    /// restore the default `ALL` shelf order.
    pub enchantment_order: [&'a [super::ItemId]; NEUTRAL_TIERS],
    /// When each tier opens, in seconds of the match.
    pub opens: [u32; NEUTRAL_TIERS],
    /// The heroes of each side. None of a side that does not tell.
    pub crafters: [&'a [Crafter]; 2],
}

/// Lays out the lines of the heroes and player filter buttons in the layout of the shop.
pub(super) fn compose_crafters(shop: &mut heatel::panorama::Layout) -> Result<(), Error> {
    let named = |name: &str| {
        shop.snippets
            .iter()
            .find(|snippet| snippet.name == name)
            .map(|snippet| snippet.panel.clone())
            .ok_or_else(|| Error::MissingSnippet(name.into()))
    };
    let line = named("HeroMadstoneTimeline")?;
    let filter_btn = named("NeutralItemsPlayerButton")?;
    for holder in TIMELINES {
        let holder = element(root(shop)?, holder)?;
        for index in 0..MAX_CRAFTERS {
            let mut line = line.clone();
            line.id = Some(format!("Crafter{index}"));
            holder.children.push(line);
        }
    }
    for group in FILTER_GROUPS {
        let group = element(root(shop)?, group)?;
        for index in 0..MAX_CRAFTERS {
            let mut btn = filter_btn.clone();
            btn.id = Some(format!("PlayerFilter{index}"));
            group.children.push(btn);
        }
    }
    Ok(())
}

/// The Neutrals tab of the shop, apart from the lists of its items.
#[derive(PartialEq, Eq)]
struct CraftingSnapshot {
    crafters: [Vec<Crafter>; 2],
    selected: Option<(usize, usize)>,
}

pub(super) struct Crafting {
    tab: PanelId,
    status: PanelId,
    view_all: PanelId,
    view_team: PanelId,
    selector: PanelId,
    select_all: PanelId,
    lines: [Vec<PanelId>; 2],
    filters: [Vec<PanelId>; 2],
    last: Option<CraftingSnapshot>,
}

impl Crafting {
    pub fn new(ui: &mut Ui, shop: PanelId) -> Result<Self, Error> {
        let tab = ui.resolve(shop, "GridNeutralsCategory")?;
        let view_all = ui.resolve(tab, "ViewAllButton")?;
        let label = UiText::Token(ui.token("DOTA_TeamNeutralItems_ViewAll")?);
        ui.string(view_all, "view_all_neutral_items_label", label)?;
        let selector = ui.resolve(tab, "NeutralItemsPlayerSelector")?;
        let select_all = ui.resolve(selector, "NeutralItemsSelectAllButton")?;
        let mut lines = [Vec::new(), Vec::new()];
        for (lines, holder) in lines.iter_mut().zip(TIMELINES) {
            let holder = ui.resolve(tab, holder)?;
            for index in 0..MAX_CRAFTERS {
                lines.push(ui.resolve(holder, &format!("Crafter{index}"))?);
            }
        }
        let mut filters = [Vec::new(), Vec::new()];
        for (buttons, group) in filters.iter_mut().zip(FILTER_GROUPS) {
            let group = ui.resolve(selector, group)?;
            for index in 0..MAX_CRAFTERS {
                buttons.push(ui.resolve(group, &format!("PlayerFilter{index}"))?);
            }
        }
        Ok(Self {
            tab,
            status: ui.resolve(tab, "CraftingStatusHolder")?,
            view_all,
            view_team: ui.resolve(tab, "ViewTeamButton")?,
            selector,
            select_all,
            lines,
            filters,
            last: None,
        })
    }

    pub fn bind(&mut self, ui: &mut Ui, view: &NeutralsView<'_>) -> Result<(), Error> {
        ui.toggle(self.tab, "ShowAllNeutralItems", view.all)?;
        ui.toggle(
            self.tab,
            "HideUndiscoveredNeutralItems",
            view.selected_crafter.is_some(),
        )?;
        ui.bind_action(self.view_all, view.view_all_action)?;
        ui.bind_action(self.view_team, view.view_team_action)?;
        ui.bind_action(self.select_all, view.filter_all_action)?;
        ui.toggle(self.select_all, "Active", view.selected_crafter.is_none())?;
        let state = CraftingSnapshot {
            crafters: view.crafters.map(<[Crafter]>::to_vec),
            selected: view.selected_crafter,
        };
        if self.last.as_ref() == Some(&state) {
            return Ok(());
        }
        let crafters = &state.crafters;
        let selected_crafter = &state.selected;
        for (opens, number) in view.opens.into_iter().zip(1..) {
            ui.string(
                self.tab,
                &format!("shop_tier_timing_{number}"),
                opening(opens)?,
            )?;
        }
        let alone = crafters.iter().any(Vec::is_empty);
        ui.toggle(self.status, "SingleTeam", alone)?;
        let both = !crafters[0].is_empty() && !crafters[1].is_empty();
        ui.toggle(self.selector, "ShowBothTeamGroups", both)?;
        for (lines, crafters) in self.lines.iter().zip(crafters) {
            for (index, &line) in lines.iter().enumerate() {
                let crafter = crafters.get(index);
                ui.set_visible(line, crafter.is_some())?;
                if let Some(crafter) = crafter {
                    bind_crafter(ui, line, crafter)?;
                }
            }
        }
        let groups: [(usize, &[Crafter]); 2] = if crafters[0].is_empty() && !crafters[1].is_empty()
        {
            [(1, crafters[1].as_slice()), (0, &[])]
        } else {
            [(0, crafters[0].as_slice()), (1, crafters[1].as_slice())]
        };
        for (buttons, (team_idx, team_crafters)) in self.filters.iter().zip(groups) {
            for (index, &button) in buttons.iter().enumerate() {
                let crafter = team_crafters.get(index);
                ui.set_visible(button, crafter.is_some())?;
                ui.bind_action(button, crafter.and_then(|c| c.filter_action))?;
                ui.toggle(
                    button,
                    "Active",
                    crafter.is_some() && *selected_crafter == Some((team_idx, index)),
                )?;
                if let Some(crafter) = crafter {
                    ui.bind_image(ui.resolve(button, "HeroImage")?, crafter.hero.clone())?;
                }
            }
        }
        self.last = Some(state);
        Ok(())
    }
}

fn bind_crafter(ui: &mut Ui, line: PanelId, crafter: &Crafter) -> Result<(), Error> {
    ui.bind_image(ui.resolve(line, "HeroImage")?, crafter.hero.clone())?;
    for (tier, &progress) in crafter.progress.iter().enumerate() {
        let number = tier as u8 + 1;
        let bar = ui.resolve(line, &format!("TimelineProgress{number}"))?;
        ui.set_progress(bar, Some(progress))?;
        let pip = ui.resolve(line, &format!("TimelinePip{number}"))?;
        let craftable = crafter.craftable == Some(number);
        ui.toggle(pip, "CraftingAvailable", craftable)?;
        let crafted = crafter.crafted.as_ref();
        let crafted = crafted.filter(|&&(tier, _)| tier == number);
        ui.toggle(pip, "HasCraftedChoice", crafted.is_some())?;
        let icon = crafted.and_then(|(_, icon)| icon.clone());
        ui.bind_image(ui.resolve(pip, "TimelinePipItem")?, icon)?;
    }
    Ok(())
}
