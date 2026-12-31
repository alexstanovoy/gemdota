//! Tooltip content is bound by the native widget to a displayed target.
//! The same XML arrow, frame, cascade, layout and input tree cover every type.
use super::{
    AghanimStatus, HUD_CSS_INCLUDE, NEUTRAL_TIERS, NeutralItem, PrimaryAttribute, RoshanPit,
    RoshanStatus, TierTime, TormentorSide, TormentorStatus, Upgrade, aghanim, neutrals,
};
use crate::{
    Document, Error, Image, LocKey, Locale, PanelId, PlayerText, Ratio, SpecialValue, Stock,
    Target, Ui, UiText, UiTime,
    stock::{element, root, widget},
};
use heatel::panorama::{Attribute, StyleInclude};

const MAX_DESC_BLOCKS: usize = 4;

/// Hover-delay before a freshly hovered HUD tooltip starts its `.TooltipVisible` fade-in.
/// Stock `tooltip_base.vcss_c` sets `transition-delay: 0s` on `.TooltipContainer.TooltipVisible`;
/// Dota's Panorama CTooltipManager applies the 150 ms engine-side hover delay before toggling it.
pub const TOOLTIP_HOVER_DELAY_MICROS: i32 = 150_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Edge {
    Left,
    #[default]
    Right,
    Above,
    Below,
    /// Over the middle of its target, without an arrow.
    Over,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    pub name: Option<LocKey>,
    pub level: Option<u16>,
    pub icon: Option<Image>,
    pub description: Option<LocKey>,
    pub has_scepter: bool,
    pub scepter_description: Option<LocKey>,
    pub scepter_specials: Vec<SpecialValue>,
    pub has_shard: bool,
    pub shard_description: Option<LocKey>,
    pub shard_specials: Vec<SpecialValue>,
    pub lore: Option<LocKey>,
    pub cast_type: Option<LocKey>,
    pub target_type: Option<LocKey>,
    pub immunity: Option<LocKey>,
    pub dispel: Option<LocKey>,
    /// Whether Break suspends it.
    pub breakable: bool,
    /// How far an item is used.
    pub cast_range: Option<u16>,
    /// What is told only while Alt is held, and whether it is.
    pub notes: Vec<LocKey>,
    pub shows_notes: bool,
    pub mana: Vec<u16>,
    /// Cooldown values per level in tenths of a second (`5` -> `"0.5"`, `150` -> `"15"`).
    pub cooldown_tenths: Vec<u32>,
    /// Current learned-level mana cost for `#CurrentAbilityCosts` (omitted when unlearned or zero).
    pub current_mana: Option<u16>,
    /// Current learned-level cast cooldown in tenths for `#CurrentAbilityCosts` (omitted when
    /// unlearned, zero, or charge-restored rather than cast-cooldown gated).
    pub current_cooldown_tenths: Option<u32>,
    pub cost: Option<i32>,
    pub available_main_shop: bool,
    pub available_secret_shop: bool,
    pub gold_deficit: Option<i32>,
    /// What the shop has left of an item that it does not always have.
    pub stock: Option<StockLeft>,
    /// What stands under the name of an item that has something in it.
    pub subtitle: Option<PlayerText>,
    pub specials: Vec<SpecialValue>,
    /// What an item of Aghanim does for the hero that would buy it.
    pub upgrades: Vec<Upgrade>,
}

/// How many the shop has left, and how long it takes until it gets another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StockLeft {
    pub amount: u16,
    pub restock_seconds: i32,
}

/// The ability that a hero is born with, as its badge tells of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Innate {
    pub ability: Details,
    /// Whether it is one of the abilities on the bar too, and has their kind of icon.
    pub is_linked: bool,
}

/// A boss of the map, as the tooltip of its timer tells of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Boss {
    Roshan {
        status: RoshanStatus,
        pit: RoshanPit,
        /// Who holds the Aegis, with its portrait.
        holder: Option<(LocKey, Option<Image>)>,
        seconds: Option<u16>,
    },
    Tormentor {
        status: TormentorStatus,
        side: Option<TormentorSide>,
        seconds: Option<u16>,
    },
}

/// Detailed attack, defense, and attribute breakdown displayed in stock
/// `DOTATooltipUnitDamageArmor` when hovering `#stats_tooltip_region`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UnitDamageArmor {
    pub is_hero: bool,
    pub primary: Option<PrimaryAttribute>,
    pub attack_speed: i32,
    /// Attack interval in hundredths of a second (e.g. `142` -> `" (1.42s)"`).
    pub seconds_per_attack_hundredths: i32,
    pub base_damage_min: i32,
    pub base_damage_max: i32,
    pub bonus_damage: Option<i32>,
    pub base_attack_range: i32,
    pub bonus_attack_range: Option<i32>,
    pub base_move_speed: i32,
    pub bonus_move_speed: Option<i32>,
    pub base_spell_amp_tenths: i32,
    pub base_mana_regen_tenths: i32,
    pub bonus_mana_regen_tenths: Option<i32>,
    pub base_armor_tenths: i32,
    pub bonus_armor_tenths: Option<i32>,
    pub physical_resist_pct: i32,
    pub magic_resist_pct: i32,
    pub status_resist_pct: i32,
    pub slow_resist_pct: i32,
    pub evasion_pct: i32,
    pub base_health_regen_tenths: i32,
    pub bonus_health_regen_tenths: Option<i32>,
    pub base_strength: i32,
    pub bonus_strength: Option<i32>,
    pub strength_per_level_tenths: i32,
    pub base_agility: i32,
    pub bonus_agility: Option<i32>,
    pub agility_per_level_tenths: i32,
    pub base_intelligence: i32,
    pub bonus_intelligence: Option<i32>,
    pub intelligence_per_level_tenths: i32,
    pub all_per_level_tenths: i32,
    pub primary_attribute_damage: i32,
    pub strength_hp: i32,
    pub strength_hp_regen_tenths: i32,
    pub agility_armor_tenths: i32,
    pub agility_attack_speed: i32,
    pub intelligence_mana: i32,
    pub intelligence_mana_regen_tenths: i32,
    pub intelligence_magic_resist_tenths: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TooltipBody {
    Ability(Details),
    Item(Details),
    Buff {
        name: LocKey,
        description: Option<LocKey>,
        /// All that it was laid for, in tenths of a second. The ring of its icon has what is left.
        duration_tenths: Option<u32>,
        level: Option<u16>,
        is_undispellable: bool,
        specials: Vec<SpecialValue>,
    },
    Gold {
        reliable: i32,
        unreliable: i32,
        buyback_cost: i32,
        death_cost: i32,
        death_seconds: u16,
    },
    Glyph {
        charges: u16,
        cooldown_seconds: u16,
        use_cooldown_seconds: u16,
        base_cooldown_seconds: u16,
        hotkey: Option<PlayerText>,
    },
    Scan {
        charges: u16,
        cooldown_seconds: u16,
        base_cooldown_seconds: u16,
        hotkey: Option<PlayerText>,
    },
    Aghanim(Box<AghanimStatus>),
    Innate(Box<Innate>),
    Boss(Boss),
    Neutral(Box<NeutralItem>),
    NeutralCrafting([TierTime; NEUTRAL_TIERS]),
    UnitDamageArmor(Box<UnitDamageArmor>),
    Text {
        title: Option<LocKey>,
        text: LocKey,
        style_class: Option<String>,
    },
    /// A hero whose card is under the pointer: its film, over `portrait` until that is loaded.
    HeroCard {
        name: LocKey,
        portrait: Option<Image>,
    },
    /// The same of a hero that is one of many small pictures.
    Hero {
        name: LocKey,
        portrait: Option<Image>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tooltip {
    pub target: Target,
    pub side: Edge,
    pub body: TooltipBody,
}

impl TooltipBody {
    fn tag(&self) -> &'static str {
        match self {
            Self::Ability(_) | Self::Item(_) => "DOTATooltipAbility",
            Self::Gold { .. } => "DOTATooltipGold",
            Self::Buff { .. } => "DOTATooltipBuff",
            Self::Glyph { .. } => "DOTATooltipGlyph",
            Self::Scan { .. } => "DOTATooltipRadar",
            Self::UnitDamageArmor(_) => "DOTATooltipUnitDamageArmor",
            Self::Aghanim(_) => aghanim::STATUS_TAG,
            Self::Innate(_) => INNATE_TAG,
            Self::Neutral(_) => neutrals::ITEM_TAG,
            Self::NeutralCrafting(_) => neutrals::CRAFTING_TAG,
            Self::Boss(Boss::Roshan { .. }) => "DOTATooltipRoshanTimer",
            Self::Boss(Boss::Tormentor { .. }) => "DOTATooltipTormentorTimer",
            Self::Text { title: None, .. } => "TextTooltip",
            Self::Text { title: Some(_), .. } => "TitleTextTooltip",
            Self::HeroCard { .. } => HERO_CARD_TAG,
            Self::Hero { .. } => HERO_TAG,
        }
    }

    /// The name of its window. The stock style knows some by names of their own.
    fn window(&self) -> String {
        window_of(self.tag())
    }

    /// How long the pointer must rest before it appears.
    fn hover_delay_micros(&self) -> i32 {
        match self {
            Self::HeroCard { .. } => 0,
            _ => TOOLTIP_HOVER_DELAY_MICROS,
        }
    }
}

fn window_of(tag: &str) -> String {
    match tag {
        HERO_CARD_TAG => HERO_CARD_WINDOW.into(),
        aghanim::STATUS_TAG => aghanim::STATUS_WINDOW.into(),
        _ => format!("{tag}Window"),
    }
}

const INNATE_TAG: &str = "DOTATooltipInnate";
const HERO_TAG: &str = "DOTATooltipHero";
const HERO_CARD_TAG: &str = "DOTATooltipHeroCard";
const HERO_CARD_WINDOW: &str = "HeroCardTooltip";

pub(crate) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    compose_kinds(
        stock,
        doc,
        &[
            "DOTATooltipAbility",
            "DOTATooltipBuff",
            "DOTATooltipGold",
            "DOTATooltipGlyph",
            "DOTATooltipRadar",
            "DOTATooltipUnitDamageArmor",
            aghanim::STATUS_TAG,
            INNATE_TAG,
            "DOTATooltipRoshanTimer",
            "DOTATooltipTormentorTimer",
        ],
        true,
    )?;
    compose_hero(stock, doc)?;
    neutrals::compose(stock, doc)
}

/// Mount stock `DOTATooltipAbility` + `DOTAAbilityDetails` + `TextTooltip` / `TitleTextTooltip`
/// inside `#Tooltips` for Dashboard screens (e.g. `DOTAHeroPageNewV2` ability hover tooltips).
pub(crate) fn compose_ability_and_text(
    stock: &mut Stock<'_>,
    doc: &mut Document,
) -> Result<(), Error> {
    compose_kinds(stock, doc, &["DOTATooltipAbility"], false)?;
    compose_hero_card(stock, doc)
}

/// Mount the stock tooltip of a hero grid card inside `#Tooltips`.
pub(crate) fn compose_hero_card(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let base = stock.load_path("panorama/layout/tooltips/tooltip_base.vxml_c")?;
    let inner = stock.load_path("panorama/layout/tooltips/tooltip_hero_card.vxml_c")?;
    let window = HERO_CARD_WINDOW.to_owned();
    frame_tooltip(&base, doc, HERO_CARD_TAG, window, inner)
}

fn compose_hero(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let base = stock.load_path("panorama/layout/tooltips/tooltip_base.vxml_c")?;
    let mut inner = stock.load_path("panorama/layout/tooltips/tooltip_hero_stats.vxml_c")?;
    let film = widget("DOTAHeroMovie", "HeroMovie".into());
    element(root(&mut inner)?, "HeroMovieContainer")?
        .children
        .push(film);
    frame_tooltip(&base, doc, HERO_TAG, window_of(HERO_TAG), inner)
}

/// Puts the contents of a tooltip in the frame that all of them share.
pub(super) fn frame_tooltip(
    base: &heatel::panorama::Layout,
    doc: &mut Document,
    kind: &str,
    window: String,
    mut inner: heatel::panorama::Layout,
) -> Result<(), Error> {
    let content = inner.root.take().ok_or(Error::NoRoot)?;
    let mut framed = base.clone();
    framed.styles.extend(inner.styles);
    let outer = root(&mut framed)?;
    outer.kind = kind.into();
    let contents = element(outer, "Contents")?;
    contents.classes.extend(content.classes);
    contents.children.extend(content.children);
    element(root(&mut doc.layout)?, "Tooltips")?
        .children
        .push(widget(kind, window));
    doc.register(framed)
}

fn compose_kinds(
    stock: &mut Stock<'_>,
    doc: &mut Document,
    kinds: &[&str],
    include_hud_css: bool,
) -> Result<(), Error> {
    let base = stock.load_path("panorama/layout/tooltips/tooltip_base.vxml_c")?;
    for &kind in kinds {
        let inner = stock.layout(kind)?;
        frame_tooltip(&base, doc, kind, window_of(kind), inner)?;
    }
    for (kind, path) in [
        (
            "TextTooltip",
            "panorama/layout/tooltips/tooltip_text.vxml_c",
        ),
        (
            "TitleTextTooltip",
            "panorama/layout/tooltips/tooltip_title_text.vxml_c",
        ),
    ] {
        let inner = stock.load_path(path)?;
        frame_tooltip(&base, doc, kind, format!("{kind}Window"), inner)?;
    }
    let mut details = stock.layout("DOTAAbilityDetails")?;
    if include_hud_css {
        details.styles.push(StyleInclude {
            path: HUD_CSS_INCLUDE.into(),
        });
    }
    let mut aghs = stock.layout("DOTAAghsDescription")?;
    aghanim::add_rows(&mut aghs)?;
    let details_root = root(&mut details)?;
    let html_attr = || Attribute {
        name: "html".into(),
        value: "true".into(),
    };
    element(details_root, "AbilityDescriptionContainer")?
        .children
        .extend(description_rows());
    let scepter_hdr = aghs
        .snippets
        .iter()
        .find(|s| s.name == "InlineScepterHeader")
        .map(|s| s.panel.clone());
    let shard_hdr = aghs
        .snippets
        .iter()
        .find(|s| s.name == "InlineShardHeader")
        .map(|s| s.panel.clone());
    for (box_id, hdr_opt, body_id) in [
        (
            "ScepterUpgradeDescription",
            scepter_hdr,
            "ScepterUpgradeText",
        ),
        ("ShardUpgradeDescription", shard_hdr, "ShardUpgradeText"),
    ] {
        let box_panel = element(details_root, box_id)?;
        if box_panel.children.is_empty() {
            if let Some(hdr) = hdr_opt {
                box_panel.children.push(hdr);
            }
            let mut body = widget("Label", body_id.into());
            body.classes.push("AbilityDescription".into());
            body.attributes.push(html_attr());
            box_panel.children.push(body);
        }
    }
    doc.register(aghs)?;
    doc.register(details)
}

/// The labels that the text of an item or an ability is told in: one for all of it, or a header and
/// a body for each part.
pub(super) fn description_rows() -> Vec<heatel::panorama::Panel> {
    let label = |name: String| {
        let mut label = widget("Label", name);
        label.attributes.push(Attribute {
            name: "html".into(),
            value: "true".into(),
        });
        label
    };
    let mut rows = vec![label("DescriptionText".into())];
    for index in 0..MAX_DESC_BLOCKS {
        let mut header = label(format!("DescHeader{index}"));
        header.classes.push("Header".into());
        rows.push(header);
        rows.push(label(format!("DescBody{index}")));
    }
    rows
}

/// Tells an item in the parts of its text. Whether it is used up is what one of them says.
pub(super) fn bind_description(ui: &mut Ui, id: PanelId, item: &Details) -> Result<bool, Error> {
    let text = item.description.as_ref().and_then(|key| ui.locale.get(key));
    let (preamble, blocks) = text.map(split_description_blocks).unwrap_or_default();
    let consumable = blocks.iter().any(|block| block.kind == DescBlockKind::Use);
    let plain = ui.resolve(id, "DescriptionText")?;
    if blocks.is_empty() {
        ui.set_token(plain, item.description.clone())?;
        ui.set_visible(plain, item.description.is_some())?;
    } else {
        let shown = preamble.as_deref().is_some_and(|text| !text.is_empty());
        ui.set_rich_html(plain, preamble.as_deref())?;
        ui.set_visible(plain, shown)?;
    }
    for index in 0..MAX_DESC_BLOCKS {
        let header = ui.resolve(id, &format!("DescHeader{index}"));
        let body = ui.resolve(id, &format!("DescBody{index}"));
        let (Ok(header), Ok(body)) = (header, body) else {
            continue;
        };
        let block = blocks.get(index);
        ui.set_visible(header, block.is_some())?;
        ui.set_visible(body, block.is_some_and(|block| !block.body.is_empty()))?;
        let Some(block) = block else { continue };
        let active = block.kind != DescBlockKind::Passive;
        ui.toggle(header, "Active", active)?;
        ui.set_rich_html(header, Some(&format!("<h1>{}</h1>", block.header)))?;
        ui.toggle(body, "Active", active)?;
        let text = (!block.body.is_empty()).then_some(block.body.as_str());
        ui.set_rich_html(body, text)?;
    }
    Ok(consumable)
}

/// What the stock layout of details tells of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Subject {
    Ability,
    Item,
    Innate,
}

/// The cost at each level under an ability, of which the one of its own level is bright.
fn bind_cost(
    ui: &mut Ui,
    label: PanelId,
    level: Option<u16>,
    levels: Vec<std::sync::Arc<str>>,
) -> Result<(), Error> {
    let html = match level {
        Some(_) => format_levels_html(&levels, level, false),
        None => levels.join(" / "),
    };
    ui.set_rich_html(label, Some(&html))
}

/// The box of what is told only while Alt is held, and the line that says that there is more.
fn bind_notes(ui: &mut Ui, id: PanelId, d: &Details) -> Result<(), Error> {
    ui.toggle(id, "AdditionalDetails", !d.notes.is_empty())?;
    let is_shown = d.shows_notes && !d.notes.is_empty();
    ui.toggle(id, "ShowExtraDescription", is_shown)?;
    let notes = d.notes.iter().filter_map(|note| ui.locale.get(note));
    let notes = notes.collect::<Vec<_>>().join("<br>");
    if let Ok(label) = ui.resolve(id, "AbilityExtraDescription") {
        ui.set_rich_html(label, is_shown.then_some(notes.as_str()))?;
    }
    Ok(())
}

pub(crate) struct Tooltips {
    manager: PanelId,
    current: Option<Tooltip>,
}

fn bind_stock(ui: &mut Ui, id: PanelId, stock: Option<StockLeft>) -> Result<(), Error> {
    let is_out = stock.is_some_and(|stock| stock.amount == 0);
    // Both have the same place.
    ui.toggle(id, "ShowStockAmount", stock.is_some() && !is_out)?;
    ui.toggle(id, "OutOfStock", is_out)?;
    let Some(stock) = stock else {
        return Ok(());
    };
    ui.number(id, "stock_amount", i32::from(stock.amount))?;
    ui.string(id, "restock_time", UiText::Clock(stock.restock_seconds))
}

impl Tooltips {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let manager = ui.named("Tooltips")?;
        let children = ui
            .descendants(manager)?
            .iter()
            .filter(|p| p.parent == Some(manager))
            .map(|p| p.id)
            .collect::<Vec<_>>();
        for id in children {
            // Keep tooltip containers structurally mounted so CSS `.TooltipVisible`
            // opacity transitions (`tooltip_base.vcss_c`: 0.175s) run smoothly without
            // `set_visible(false)` wiping active tracks. Base `opacity: 0.0` ensures zero
            // drawn quads and zero layout visibility until `.TooltipVisible` activates.
            ui.set_visible(id, true)?;
            ui.pointer_active(id, false)?;
            ui.toggle(id, "TooltipVisible", false)?;
        }
        Ok(Self {
            manager,
            current: None,
        })
    }

    pub fn bind(
        &mut self,
        ui: &mut Ui,
        at: UiTime,
        raw_data: Option<&Tooltip>,
    ) -> Result<(), Error> {
        let valid_target = |tip: &Tooltip| {
            ui.panel(tip.target.panel)
                .is_ok_and(|p| p.action == tip.target.action)
        };
        let stale_rebind = raw_data.is_some_and(|tip| !valid_target(tip))
            || self.current.as_ref().is_some_and(|tip| !valid_target(tip));
        let data = raw_data.filter(|tip| valid_target(tip));

        if self.current.as_ref() == data {
            if self.current.is_none()
                && let Some((window, _, _, _)) = ui.tooltip_anchor
                && !ui.panel_moving(window)
                && ui
                    .panel(window)
                    .is_ok_and(|p| p.style.opacity == Ratio::ZERO)
            {
                ui.tooltip_anchor = None;
            }
            return Ok(());
        }

        let Some(tip) = data else {
            self.current = None;
            if let Some((window, _, _, _)) = ui.tooltip_anchor {
                let was_set = ui
                    .panel(window)
                    .is_ok_and(|p| p.classes.iter().any(|c| c == "TooltipVisible"));
                ui.toggle(window, "TooltipVisible", false)?;
                if stale_rebind {
                    ui.cancel_motion(window)?;
                    ui.tooltip_anchor = None;
                } else if was_set {
                    let leave_at = ui.hover_since().unwrap_or(at).min(at);
                    ui.set_transition_origin(window, leave_at, 0)?;
                }
            }
            return Ok(());
        };

        let id = ui.resolve(self.manager, &tip.body.window())?;
        let was_visible = ui
            .tooltip_anchor
            .is_some_and(|(w, _, _, _)| ui.panel(w).is_ok_and(|p| p.style.opacity > Ratio::ZERO));
        if let Some((prev_window, _, _, _)) = ui.tooltip_anchor
            && prev_window != id
        {
            ui.toggle(prev_window, "TooltipVisible", false)?;
            ui.cancel_motion(prev_window)?;
        }
        ui.set_visible(id, true)?;
        let already_showing = ui
            .panel(id)
            .is_ok_and(|p| p.classes.iter().any(|c| c == "TooltipVisible"));
        ui.toggle(id, "TooltipVisible", true)?;
        if !already_showing {
            let hover_start = ui.hover_since().unwrap_or(at).min(at);
            let delay = if was_visible {
                0
            } else {
                tip.body.hover_delay_micros()
            };
            ui.set_transition_origin(id, hover_start, delay)?;
        }
        point_arrow(ui, id, tip.side)?;
        match &tip.body {
            TooltipBody::Ability(info) | TooltipBody::Item(info) => {
                ui.set_visible(ui.resolve(id, "AbilityDetailsV2")?, false)?;
                let details = ui.resolve(id, "AbilityDetails")?;
                let subject = match tip.body {
                    TooltipBody::Item(_) => Subject::Item,
                    _ => Subject::Ability,
                };
                Self::details(ui, id, details, info, subject)?;
            }
            TooltipBody::Buff {
                name,
                description,
                duration_tenths,
                level,
                is_undispellable,
                specials,
            } => {
                ui.set_specials(id, *level, specials.clone())?;
                ui.set_token(ui.resolve(id, "BuffName")?, Some(name.clone()))?;
                // The game goes on in the same line where the text of an effect has a break.
                let text = description.as_ref().and_then(|key| ui.locale().get(key));
                let text = text.map(|text| text.replace('\n', " "));
                ui.set_rich_html(ui.resolve(id, "BuffDescription")?, text.as_deref())?;
                ui.toggle(id, "is_undispellable", *is_undispellable)?;
                let duration = duration_tenths.map(|time| format!("{}.{}", time / 10, time % 10));
                let level = level.map(|level| level.to_string());
                for (label, pattern, number) in [
                    ("BuffDuration", "DOTA_Hero_Tooltip_Duration", duration),
                    ("BuffLevel", "DOTA_Hero_Tooltip_Level", level),
                ] {
                    let label = ui.resolve(id, label)?;
                    let text = number.map(|number| filled(ui, pattern, &number));
                    let text = text.transpose()?;
                    ui.native_text(label, text)?;
                }
            }
            TooltipBody::Gold {
                reliable,
                unreliable,
                buyback_cost,
                death_cost,
                death_seconds,
            } => {
                for (key, value) in [
                    ("reliable_gold", reliable),
                    ("unreliable_gold", unreliable),
                    ("buyback_cost", buyback_cost),
                    ("death_cost", death_cost),
                ] {
                    ui.number(id, key, *value)?;
                }
                ui.string(id, "death_time", UiText::Clock(i32::from(*death_seconds)))?;
                let total = reliable.saturating_add(*unreliable);
                let deficit = buyback_cost.saturating_sub(total);
                let surplus = total.saturating_sub(*buyback_cost);
                ui.number(id, "buyback_gold_needed", deficit.max(0))?;
                ui.number(id, "buyback_gold_surplus", surplus.max(0))?;
                ui.toggle(id, "ShowDeathCost", *death_cost > 0)?;
                ui.toggle(id, "ShowDeathTime", *death_seconds > 0)?;
                ui.toggle(id, "ShowBuybackCost", *buyback_cost > 0)?;
                ui.toggle(id, "CooldownReady", true)?;
                ui.toggle(id, "BuybackGoldRequired", total < *buyback_cost)?;
            }
            TooltipBody::Glyph {
                charges,
                cooldown_seconds,
                use_cooldown_seconds,
                base_cooldown_seconds,
                hotkey,
            } => {
                ui.number(id, "charges_available", i32::from(*charges))?;
                ui.string(
                    id,
                    "cooldown_time",
                    UiText::Clock(i32::from(*cooldown_seconds)),
                )?;
                ui.string(id, "glyph_hotkey", in_brackets(hotkey.as_ref())?)?;
                ui.number(id, "glyph_use_cooldown", i32::from(*use_cooldown_seconds))?;
                let glyph_base = if base_cooldown_seconds.is_multiple_of(60) {
                    UiText::Number(i32::from(*base_cooldown_seconds / 60))
                } else {
                    UiText::Fixed {
                        millis: i32::from(*base_cooldown_seconds) * 1000 / 60,
                        precision: 1,
                    }
                };
                ui.string(id, "glyph_base_cooldown", glyph_base)?;
                ui.toggle(id, "CooldownReady", *cooldown_seconds == 0)?;
            }
            TooltipBody::Scan {
                charges,
                cooldown_seconds,
                base_cooldown_seconds,
                hotkey,
            } => {
                ui.number(id, "charges_available", i32::from(*charges))?;
                ui.string(
                    id,
                    "cooldown_time",
                    UiText::Clock(i32::from(*cooldown_seconds)),
                )?;
                ui.string(id, "scan_hotkey", in_brackets(hotkey.as_ref())?)?;
                ui.toggle(id, "CooldownReady", *cooldown_seconds == 0)?;
                ui.string(
                    id,
                    "scan_base_cooldown",
                    UiText::Clock(i32::from(*base_cooldown_seconds)),
                )?;
            }
            TooltipBody::UnitDamageArmor(info) => {
                Self::unit_damage_armor(ui, id, info)?;
            }
            TooltipBody::Aghanim(status) => aghanim::bind(ui, id, status)?,
            TooltipBody::Innate(innate) => Self::innate(ui, id, innate)?,
            TooltipBody::Boss(boss) => Self::boss(ui, id, boss)?,
            TooltipBody::Neutral(item) => neutrals::bind_item(ui, id, item)?,
            TooltipBody::NeutralCrafting(tiers) => neutrals::bind_crafting(ui, id, tiers)?,
            TooltipBody::Text {
                title,
                text,
                style_class,
            } => {
                ui.copy_ancestor_vars(tip.target.panel, id)?;
                if let Some(title_tok) = title {
                    ui.set_token(ui.resolve(id, "TitleLabel")?, Some(title_tok.clone()))?;
                }
                ui.set_token(ui.resolve(id, "TextLabel")?, Some(text.clone()))?;
                for known in [
                    "ShortTextTooltip",
                    "LongTextTooltip",
                    "BindingsTooltip",
                    "GameModeTooltip",
                    "RecommendedUpgradeTooltip",
                ] {
                    ui.toggle(id, known, style_class.as_deref() == Some(known))?;
                }
            }
            TooltipBody::Hero { name, portrait } => {
                let film = ui.resolve(id, "HeroMovie")?;
                ui.bind_image(film, portrait.clone())?;
                ui.set_film_hero(film, Some(name.as_str()))?;
                ui.set_token(ui.resolve(id, "HeroName")?, Some(name.clone()))?;
                // Nobody has a record with a hero here.
                ui.toggle(id, "NoRecord", true)?;
            }
            TooltipBody::HeroCard { name, portrait } => {
                let image = ui.resolve(id, "HeroImage")?;
                ui.bind_hero_image(image, Some(name.as_str()), portrait.clone())?;
                ui.set_film_hero(ui.resolve(id, "HeroMovie")?, Some(name.as_str()))?;
                ui.set_token(ui.resolve(id, "HeroName")?, Some(name.clone()))?;
                // Nobody has a tier with a hero here, and the sheet hides the badge of those.
                ui.toggle(ui.resolve(id, "HeroBadge")?, "NoTier", true)?;
            }
        }
        let side = roomy_side(ui, id, tip)?;
        point_arrow(ui, id, side)?;
        let arrow = ui.resolve(
            id,
            match side {
                Edge::Right => "LeftArrow",
                Edge::Left => "RightArrow",
                Edge::Below | Edge::Over => "TopArrow",
                Edge::Above => "BottomArrow",
            },
        )?;
        ui.tooltip_anchor = Some((id, tip.target.panel, arrow, side));
        ui.invalidate(id.index(), false);
        self.current = Some(tip.clone());
        Ok(())
    }

    fn boss(ui: &mut Ui, window: PanelId, boss: &Boss) -> Result<(), Error> {
        let (label, token, seconds) = match boss {
            Boss::Roshan {
                status,
                pit,
                holder,
                seconds,
            } => {
                ui.toggle(window, "AegisHeld", *status == RoshanStatus::AegisHeld)?;
                let place = ui.token(match pit {
                    RoshanPit::Top => "DOTA_Location_Name_TopLane",
                    RoshanPit::Bottom => "DOTA_Location_Name_BotLane",
                })?;
                ui.set_tooltip_var(window, "roshan_cave_location", Some(UiText::Token(place)))?;
                let name = holder.as_ref().map(|(name, _)| UiText::Token(name.clone()));
                ui.set_tooltip_var(window, "aegis_holder", name)?;
                let face = ui.resolve(window, "AegisHolderHeroImage")?;
                ui.bind_image(face, holder.as_ref().and_then(|(_, face)| face.clone()))?;
                let token = match status {
                    RoshanStatus::Alive => "DOTA_Tooltip_RoshanTimerMessage_RoshanIsAlive",
                    RoshanStatus::BaseTimer => "DOTA_Tooltip_RoshanTimerMessage_BaseTime",
                    RoshanStatus::VariableTimer => "DOTA_Tooltip_RoshanTimerMessage_VariableTime",
                    RoshanStatus::AegisHeld => "DOTA_Tooltip_RoshanTimerMessage_AegisHeld",
                };
                ("RoshanStatusText", token, *seconds)
            }
            Boss::Tormentor {
                status,
                side,
                seconds,
            } => {
                ui.toggle(window, "TormentorTop", *side == Some(TormentorSide::Top))?;
                let bottom = *side == Some(TormentorSide::Bottom);
                ui.toggle(window, "TormentorBottom", bottom)?;
                let place = ui.token(if bottom {
                    "DOTA_Location_Name_BotLane"
                } else {
                    "DOTA_Location_Name_TopLane"
                })?;
                ui.set_tooltip_var(window, "tormentor_location", Some(UiText::Token(place)))?;
                let token = match status {
                    TormentorStatus::Alive => "DOTA_Tooltip_TormentorTimerMessage_Alive",
                    TormentorStatus::NotSpawned | TormentorStatus::Respawning => {
                        "DOTA_Tooltip_TormentorTimerMessage_Respawning"
                    }
                };
                ("TormentorStatusText", token, *seconds)
            }
        };
        let token = ui.token(token)?;
        let text = ui.locale.get(&token).unwrap_or_default();
        let gap = if BOSS_TIMES.iter().any(|time| is_glued(text, time)) {
            " "
        } else {
            ""
        };
        let time = seconds.map(|seconds| {
            let time = format!("{gap}{}:{:02}", seconds / 60, seconds % 60);
            PlayerText::new(&time).map(UiText::Player)
        });
        let time = time.transpose()?;
        for name in BOSS_TIMES {
            ui.set_tooltip_var(window, name, time.clone())?;
        }
        ui.set_token(ui.resolve(window, label)?, Some(token))
    }

    fn innate(ui: &mut Ui, window: PanelId, innate: &Innate) -> Result<(), Error> {
        let ability = &innate.ability;
        let name = ability.name.clone();
        let name = name.ok_or(Error::InvalidBinding("an innate without a name"))?;
        ui.string(window, "innate_ability_name", UiText::Token(name))?;
        ui.toggle(window, "TrueInnateAbility", !innate.is_linked)?;
        ui.toggle(window, "NoFacet", true)?;
        let icon = ability.icon.clone().filter(|_| innate.is_linked);
        ui.bind_image(ui.resolve(window, "InnateImage")?, icon)?;
        let details = ui.resolve(window, "InnateAbilityDetails")?;
        Self::details(ui, window, details, ability, Subject::Innate)
    }

    fn details(
        ui: &mut Ui,
        window: PanelId,
        id: PanelId,
        d: &Details,
        subject: Subject,
    ) -> Result<(), Error> {
        let item = subject == Subject::Item;
        ui.toggle(window, "IsItem", item)?;
        ui.toggle(id, "Item", item)?;
        if let Ok(class) = ui.class("IsAbility") {
            ui.set_class(id, &class, !item)?;
        }
        ui.toggle(id, "HideLore", d.lore.is_none())?;
        let has_target = d.cast_type.is_some()
            || d.target_type.is_some()
            || d.immunity.is_some()
            || d.dispel.is_some()
            || d.breakable;
        ui.toggle(id, "TargetHasContent", has_target)?;
        ui.toggle(id, "is_breakable", d.breakable)?;
        bind_notes(ui, id, d)?;
        let cast_range = d.cast_range.filter(|_| item);
        ui.toggle(window, "HasCastRange", cast_range.is_some())?;
        let cast_range = cast_range.map(|range| UiText::Levels([range].into()));
        ui.optional(id, "current_castrange", cast_range)?;
        // The game tells it in the head of a use alone.
        if let Ok(range) = ui.resolve(id, "CurrentAbilityCosts2") {
            ui.set_visible(range, false)?;
        }
        ui.toggle(window, "ShowItemCost", item && d.cost.is_some())?;
        ui.toggle(window, "HasCooldown", item && !d.cooldown_tenths.is_empty())?;
        ui.toggle(window, "HasManaCost", item && !d.mana.is_empty())?;
        ui.toggle(id, "AvailableAtMainShop", item && d.available_main_shop)?;
        ui.toggle(id, "AvailableAtSecretShop", item && d.available_secret_shop)?;
        bind_stock(ui, id, d.stock.filter(|_| item))?;
        let deficit = d
            .gold_deficit
            .filter(|&v| item && v > 0 && d.cost.is_some());
        ui.toggle(id, "NotEnoughGold", deficit.is_some())?;
        if let Ok(deficit_lbl) = ui.resolve(id, "BuyCostDeficit") {
            let text = deficit
                .and_then(|v| PlayerText::new(&format!("(-{v})")).ok())
                .map(UiText::Player);
            ui.set_synth_native_text(deficit_lbl, text)?;
        }
        let name = d
            .name
            .as_ref()
            .ok_or(Error::InvalidBinding("missing tooltip title"))?;
        ui.string(id, "name", UiText::Token(name.clone()))?;
        let subtitle = d.subtitle.clone().map(UiText::Player);
        ui.toggle(id, "ShowItemSubtitle", subtitle.is_some())?;
        ui.optional(id, "item_subtitle", subtitle)?;
        let level = ui.resolve(id, "AbilityLevel")?;
        let show_level = d.level.filter(|&n| !item || n > 1);
        ui.set_visible(level, show_level.is_some())?;
        if let Some(n) = show_level {
            ui.string(level, "level", UiText::Number(i32::from(n)))?;
        }
        ui.set_specials(id, d.level, d.specials.clone())?;
        ui.bind_image(ui.resolve(id, "ItemImage")?, d.icon.clone())?;

        // Dota tells the parts of an item, its uses and what it does by itself, under headers.
        let consumable = if item {
            bind_description(ui, id, d)?
        } else {
            let whole = Details {
                description: None,
                ..Details::default()
            };
            bind_description(ui, id, &whole)?;
            let plain = ui.resolve(id, "DescriptionText")?;
            ui.set_token(plain, d.description.clone())?;
            ui.set_visible(plain, d.description.is_some())?;
            false
        };
        ui.toggle(window, "Consumable", consumable)?;

        // Format cooked special values into stock `#AbilityAttributes` (`+3 All Attributes`)
        // and `#AbilityExtraAttributes` (`RADIUS: 315`, `DURATION: 1.8 / 2.2 / ...`).
        // The cost of an innate ability is in the list as well, where the texts have a line for it.
        let lists_costs = subject == Subject::Innate;
        let listed = d.specials.iter();
        let listed = listed.filter(|value| lists_costs || !value.is_cost());
        let (attrs_html, extra_html) =
            format_special_attributes(&ui.locale, name.as_str(), d.level, listed);
        if let Ok(attrs_panel) = ui.resolve(id, "AbilityAttributes") {
            let show = !attrs_html.is_empty();
            ui.set_visible(attrs_panel, show)?;
            ui.set_rich_html(attrs_panel, show.then_some(attrs_html.as_str()))?;
        }
        if let Ok(extra_panel) = ui.resolve(id, "AbilityExtraAttributes") {
            let show = !extra_html.is_empty();
            ui.set_visible(extra_panel, show)?;
            ui.set_rich_html(extra_panel, show.then_some(extra_html.as_str()))?;
        }

        for (box_id, body_id, inline_cls, owned_cls, owned, desc_tok, upgrade_specials) in [
            (
                "ScepterUpgradeDescription",
                "ScepterUpgradeText",
                "InlineScepterDescription",
                "HeroHasScepter",
                d.has_scepter,
                &d.scepter_description,
                &d.scepter_specials,
            ),
            (
                "ShardUpgradeDescription",
                "ShardUpgradeText",
                "InlineShardDescription",
                "HeroHasShard",
                d.has_shard,
                &d.shard_description,
                &d.shard_specials,
            ),
        ] {
            if let Ok(box_panel) = ui.resolve(id, box_id) {
                let show = !item && desc_tok.is_some();
                let rows: &[Upgrade] = if box_id == "ScepterUpgradeDescription" {
                    &d.upgrades
                } else {
                    &[]
                };
                ui.set_visible(box_panel, show || !rows.is_empty())?;
                aghanim::bind_rows(ui, box_panel, rows, false)?;
                ui.toggle(box_panel, inline_cls, show)?;
                ui.toggle(box_panel, owned_cls, show && owned)?;
                if show {
                    ui.set_specials(box_panel, d.level, upgrade_specials.clone())?;
                }
                if let Ok(body_lbl) = ui.resolve(box_panel, body_id) {
                    ui.set_token(body_lbl, show.then(|| desc_tok.clone()).flatten())?;
                }
            }
        }

        for (key, field, token) in [
            ("AbilityCastType", "casttype", &d.cast_type),
            ("AbilityTargetType", "targettype", &d.target_type),
            ("AbilitySpellImmunityType", "spellimmunity", &d.immunity),
            ("AbilityDispelType", "dispeltype", &d.dispel),
            ("AbilityLore", "lore", &d.lore),
        ] {
            let panel = ui.resolve(id, key)?;
            ui.set_visible(panel, token.is_some())?;
            ui.optional(panel, field, token.clone().map(UiText::Token))?;
        }
        let mana_panel = ui.resolve(id, "AbilityManaCost")?;
        ui.set_visible(mana_panel, !d.mana.is_empty())?;
        if !d.mana.is_empty() {
            let costs = d.mana.iter().map(|cost| cost.to_string().into());
            bind_cost(ui, mana_panel, d.level, costs.collect())?;
        }
        let cd_panel = ui.resolve(id, "AbilityCooldown")?;
        ui.set_visible(cd_panel, !d.cooldown_tenths.is_empty())?;
        if !d.cooldown_tenths.is_empty() {
            let seconds = d.cooldown_tenths.iter().map(|&tenths| match tenths % 10 {
                0 => (tenths / 10).to_string().into(),
                tenth => format!("{}.{tenth}", tenths / 10).into(),
            });
            bind_cost(ui, cd_panel, d.level, seconds.collect())?;
        }
        let ability_learned = subject == Subject::Ability && d.level.is_some_and(|n| n > 0);
        let ability_cd = ability_learned
            .then_some(d.current_cooldown_tenths)
            .flatten()
            .filter(|&c| c > 0);
        let ability_mana = ability_learned
            .then_some(d.current_mana)
            .flatten()
            .filter(|&m| m > 0);
        let current_cd = if item {
            (!d.cooldown_tenths.is_empty())
                .then(|| UiText::TenthsLevels(d.cooldown_tenths.clone().into()))
        } else {
            ability_cd.map(|c| UiText::TenthsLevels([c].into()))
        };
        let current_mana = if item {
            (!d.mana.is_empty()).then(|| UiText::Levels(d.mana.clone().into()))
        } else {
            ability_mana.map(|m| UiText::Levels([m].into()))
        };
        ui.optional(id, "current_cooldown", current_cd)?;
        ui.optional(id, "current_manacost", current_mana)?;
        if let Ok(costs) = ui.resolve(id, "CurrentAbilityCosts") {
            let show_costs = ability_mana.is_some() || ability_cd.is_some();
            ui.set_visible(costs, show_costs)?;
            if let Ok(mana_lbl) = ui.resolve(costs, "CurrentAbilityManaCost") {
                ui.set_visible(mana_lbl, ability_mana.is_some())?;
            }
            if let Ok(cd_lbl) = ui.resolve(costs, "CurrentAbilityCooldown") {
                ui.set_visible(cd_lbl, ability_cd.is_some())?;
            }
            if let Ok(hp_lbl) = ui.resolve(costs, "CurrentAbilityHealthCost") {
                ui.set_visible(hp_lbl, false)?;
            }
        }
        ui.optional(id, "buy_cost", d.cost.map(UiText::Number))?;
        Ok(())
    }

    fn unit_damage_armor(
        ui: &mut Ui,
        window: PanelId,
        info: &UnitDamageArmor,
    ) -> Result<(), Error> {
        let tenths = |t: i32| UiText::Fixed {
            millis: t.saturating_mul(100),
            precision: 1,
        };
        ui.toggle(window, "Hero", info.is_hero)?;
        ui.number(window, "attack_speed", info.attack_speed)?;
        let secs_abs = info.seconds_per_attack_hundredths.unsigned_abs();
        let secs_text = format!(" ({}.{:02}s)", secs_abs / 100, secs_abs % 100);
        ui.string(
            window,
            "seconds_per_attack",
            UiText::Player(PlayerText::new(&secs_text)?),
        )?;
        ui.number(window, "base_damage_min", info.base_damage_min)?;
        ui.number(window, "base_damage_max", info.base_damage_max)?;
        ui.number(window, "base_attack_range", info.base_attack_range)?;
        ui.number(window, "base_move_speed", info.base_move_speed)?;
        ui.string(window, "base_spell_amp", tenths(info.base_spell_amp_tenths))?;
        ui.string(
            window,
            "base_mana_regen",
            tenths(info.base_mana_regen_tenths),
        )?;
        ui.string(window, "base_armor", tenths(info.base_armor_tenths))?;
        ui.number(window, "base_physical_resist", info.physical_resist_pct)?;
        ui.number(window, "base_magic_resistance", info.magic_resist_pct)?;
        ui.string(
            window,
            "status_resistance",
            UiText::Number(info.status_resist_pct),
        )?;
        ui.string(
            window,
            "slow_resistance",
            UiText::Number(info.slow_resist_pct),
        )?;
        ui.number(window, "evasion", info.evasion_pct)?;
        ui.string(
            window,
            "base_health_regen",
            tenths(info.base_health_regen_tenths),
        )?;

        let bind_int_bonus =
            |ui: &mut Ui, row_id: &str, var: &str, bonus: Option<i32>| -> Result<(), Error> {
                let row = ui.resolve(window, row_id)?;
                let active = bonus.filter(|&v| v != 0);
                ui.toggle(row, "NoBonus", active.is_none())?;
                ui.toggle(row, "NegativeValue", active.is_some_and(|v| v < 0))?;
                let formatted = match active {
                    Some(v) => {
                        let s = if v > 0 {
                            format!(" +{v}")
                        } else {
                            format!(" {v}")
                        };
                        Some(UiText::Player(PlayerText::new(&s)?))
                    }
                    None => None,
                };
                ui.optional(window, var, formatted)
            };
        let bind_tenths_bonus =
            |ui: &mut Ui, row_id: &str, var: &str, bonus: Option<i32>| -> Result<(), Error> {
                let row = ui.resolve(window, row_id)?;
                let active = bonus.filter(|&v| v != 0);
                ui.toggle(row, "NoBonus", active.is_none())?;
                ui.toggle(row, "NegativeValue", active.is_some_and(|v| v < 0))?;
                let formatted = match active {
                    Some(t) => {
                        let sign = if t > 0 { "+" } else { "-" };
                        let abs = t.unsigned_abs();
                        let s = format!(" {sign}{}.{}", abs / 10, abs % 10);
                        Some(UiText::Player(PlayerText::new(&s)?))
                    }
                    None => None,
                };
                ui.optional(window, var, formatted)
            };

        bind_int_bonus(ui, "DamageRow", "bonus_damage", info.bonus_damage)?;
        bind_int_bonus(
            ui,
            "AttackRangeRow",
            "bonus_attack_range",
            info.bonus_attack_range,
        )?;
        bind_int_bonus(
            ui,
            "MoveSpeedRow",
            "bonus_move_speed",
            info.bonus_move_speed,
        )?;
        bind_tenths_bonus(
            ui,
            "ManaRegenRow",
            "bonus_mana_regen",
            info.bonus_mana_regen_tenths,
        )?;
        bind_tenths_bonus(ui, "ArmorRow", "bonus_armor", info.bonus_armor_tenths)?;
        bind_tenths_bonus(
            ui,
            "HealthRegenRow",
            "bonus_health_regen",
            info.bonus_health_regen_tenths,
        )?;

        if info.is_hero {
            ui.number(window, "base_strength", info.base_strength)?;
            ui.number(window, "base_agility", info.base_agility)?;
            ui.number(window, "base_intelligence", info.base_intelligence)?;
            let all_base = info
                .base_strength
                .saturating_add(info.base_agility)
                .saturating_add(info.base_intelligence);
            let all_bonus = match (
                info.bonus_strength,
                info.bonus_agility,
                info.bonus_intelligence,
            ) {
                (Some(a), Some(b), Some(c)) => Some(a.saturating_add(b).saturating_add(c)),
                _ => None,
            };
            ui.number(window, "base_all", all_base)?;
            bind_int_bonus(
                ui,
                "StrengthContainer",
                "bonus_strength",
                info.bonus_strength,
            )?;
            bind_int_bonus(ui, "AgilityContainer", "bonus_agility", info.bonus_agility)?;
            bind_int_bonus(
                ui,
                "IntelligenceContainer",
                "bonus_intelligence",
                info.bonus_intelligence,
            )?;
            bind_int_bonus(ui, "AllContainer", "bonus_all", all_bonus)?;

            for (row_id, attr) in [
                ("StrengthContainer", PrimaryAttribute::Strength),
                ("AgilityContainer", PrimaryAttribute::Agility),
                ("IntelligenceContainer", PrimaryAttribute::Intelligence),
                ("AllContainer", PrimaryAttribute::Universal),
            ] {
                let row = ui.resolve(window, row_id)?;
                ui.toggle(row, "PrimaryAttribute", info.primary == Some(attr))?;
            }

            ui.string(
                window,
                "strength_per_level",
                tenths(info.strength_per_level_tenths),
            )?;
            ui.string(
                window,
                "agility_per_level",
                tenths(info.agility_per_level_tenths),
            )?;
            ui.string(
                window,
                "intelligence_per_level",
                tenths(info.intelligence_per_level_tenths),
            )?;
            ui.string(window, "all_per_level", tenths(info.all_per_level_tenths))?;
            ui.number(
                window,
                "primary_attribute_damage",
                info.primary_attribute_damage,
            )?;
            ui.number(window, "strength_hp", info.strength_hp)?;
            ui.string(
                window,
                "strength_hp_regen",
                tenths(info.strength_hp_regen_tenths),
            )?;
            ui.string(window, "agility_armor", tenths(info.agility_armor_tenths))?;
            ui.number(window, "agility_attack_speed", info.agility_attack_speed)?;
            ui.number(window, "intelligence_mana", info.intelligence_mana)?;
            ui.string(
                window,
                "intelligence_mana_regen",
                tenths(info.intelligence_mana_regen_tenths),
            )?;
            ui.string(
                window,
                "intelligence_magic_resist",
                tenths(info.intelligence_magic_resist_tenths),
            )?;
        }
        Ok(())
    }
}

/// Shows the arrow of a tooltip that is on `side` of its target.
fn point_arrow(ui: &mut Ui, window: PanelId, side: Edge) -> Result<(), Error> {
    for (name, edge) in [
        ("LeftArrowVisible", Edge::Right),
        ("RightArrowVisible", Edge::Left),
        ("BottomArrowVisible", Edge::Above),
        ("TopArrowVisible", Edge::Below),
    ] {
        ui.toggle(window, name, side == edge)?;
    }
    Ok(())
}

/// The side that a tooltip asks for, or the opposite one if only that has the room for it.
fn roomy_side(ui: &mut Ui, window: PanelId, tip: &Tooltip) -> Result<Edge, Error> {
    let (opposite, axis) = match tip.side {
        Edge::Left => (Edge::Right, 0),
        Edge::Right => (Edge::Left, 0),
        Edge::Above => (Edge::Below, 1),
        Edge::Below => (Edge::Above, 1),
        Edge::Over => return Ok(tip.side),
    };
    let size = ui.settled_size(window)?[axis];
    let target = ui.panel(tip.target.panel)?.geometry.bounds();
    let before = target.origin[axis];
    let after = ui.viewport().bounds().end(axis) - target.end(axis);
    let (wanted, other) = match tip.side {
        Edge::Left | Edge::Above => (before, after),
        _ => (after, before),
    };
    Ok(if size > wanted && size <= other {
        opposite
    } else {
        tip.side
    })
}

/// The names under which the texts of the bosses have the time that is left.
const BOSS_TIMES: [&str; 2] = ["roshan_respawn_time", "tormentor_spawn_time"];

/// Whether a text has a value right behind a word. Some of them lack the space there.
fn is_glued(text: &str, value: &str) -> bool {
    let before = text.split_once(&format!("{{s:{value}}}"));
    before.is_some_and(|(before, _)| before.ends_with(|last: char| !last.is_whitespace()))
}

/// A stock text with `number` where it leaves a place for one.
fn filled(ui: &Ui, pattern: &str, number: &str) -> Result<UiText, Error> {
    let pattern = ui.token(pattern)?;
    let text = ui.locale().get(&pattern).unwrap_or_default();
    PlayerText::new(&text.replace("%s1", number)).map(UiText::Player)
}

/// The key of an order as the titles of the game have it behind its name.
fn in_brackets(hotkey: Option<&PlayerText>) -> Result<UiText, Error> {
    let text = hotkey.map(|key| format!("({})", key.as_str()));
    PlayerText::new(&text.unwrap_or_default()).map(UiText::Player)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DescBlockKind {
    Passive,
    Active,
    Use,
}

struct DescBlock {
    header: String,
    body: String,
    kind: DescBlockKind,
}

fn find_tag_ci(s: &str, needle: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > bytes.len() {
        return None;
    }
    (0..=bytes.len() - nb.len()).find(|&i| bytes[i..i + nb.len()].eq_ignore_ascii_case(nb))
}

fn trim_edge_breaks(mut s: &str) -> &str {
    loop {
        let t = s.trim();
        let next = t
            .strip_prefix("<br>")
            .or_else(|| t.strip_prefix("<br/>"))
            .or_else(|| t.strip_prefix("<BR>"))
            .or_else(|| t.strip_prefix("\\n"))
            .or_else(|| t.strip_suffix("<br>"))
            .or_else(|| t.strip_suffix("<br/>"))
            .or_else(|| t.strip_suffix("<BR>"))
            .or_else(|| t.strip_suffix("\\n"));
        match next {
            Some(trimmed) => s = trimmed,
            None => return t,
        }
    }
}

fn classify_header_block(header: &str) -> DescBlockKind {
    let trimmed = header.trim_start();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("use:") || lower.starts_with("consume:") {
        DescBlockKind::Use
    } else if lower.starts_with("active:") || lower.starts_with("toggle:") {
        DescBlockKind::Active
    } else {
        DescBlockKind::Passive
    }
}

fn split_description_blocks(raw: &str) -> (Option<String>, Vec<DescBlock>) {
    let mut blocks = Vec::new();
    let mut rest = raw;
    let Some(first_h1) = find_tag_ci(rest, "<h1>") else {
        return (None, blocks);
    };
    let preamble = trim_edge_breaks(&rest[..first_h1]);
    let preamble = (!preamble.is_empty()).then(|| preamble.to_owned());
    rest = &rest[first_h1..];
    while let Some(open) = find_tag_ci(rest, "<h1>") {
        let after_open = &rest[open + 4..];
        let Some(close) = find_tag_ci(after_open, "</h1>") else {
            break;
        };
        let header = after_open[..close].trim().to_owned();
        let after_close = &after_open[close + 5..];
        let next_open = find_tag_ci(after_close, "<h1>");
        let body_raw = match next_open {
            Some(pos) => &after_close[..pos],
            None => after_close,
        };
        let body = trim_edge_breaks(body_raw).to_owned();
        let kind = classify_header_block(&header);
        blocks.push(DescBlock { header, body, kind });
        match next_open {
            Some(pos) => rest = &after_close[pos..],
            None => break,
        }
    }
    (preamble, blocks)
}

fn format_levels_html(levels: &[std::sync::Arc<str>], active: Option<u16>, pct: bool) -> String {
    let suffix = if pct { "%" } else { "" };
    if let [level] = levels {
        // It is dim while the ability is not learned.
        let class = match active {
            Some(0) => "GameplayValues",
            _ => "GameplayValues GameplayVariable",
        };
        return format!("<span class=\"{class}\">{level}{suffix}</span>");
    }
    let active_idx = active.and_then(|l| usize::from(l).checked_sub(1));
    let mut out = String::new();
    for (idx, val) in levels.iter().enumerate() {
        if idx > 0 {
            out.push_str(" / ");
        }
        let class = match active_idx {
            Some(a) if a == idx => "GameplayValues GameplayVariable",
            None => "GameplayVariable",
            _ => "GameplayValues",
        };
        out.push_str(&format!("<span class=\"{class}\">{val}{suffix}</span>"));
    }
    out
}

pub(super) fn format_special_attributes<'a>(
    locale: &Locale,
    name_key: &str,
    level: Option<u16>,
    specials: impl IntoIterator<Item = &'a SpecialValue>,
) -> (String, String) {
    let prefix = crate::dialog::strip_noun_suffix(name_key);
    let mut attrs = Vec::new();
    let mut extras = Vec::new();
    for spec in specials {
        // What only an upgrade or a talent brings is not told of without it.
        if spec.levels.iter().all(|level| &**level == "0") {
            continue;
        }
        let tok_name = format!("{prefix}_{}", spec.name);
        let Ok(tok) = locale.token(&tok_name) else {
            continue;
        };
        let Some(raw_label) = locale.get(&tok).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        // Marks tell how a value is written: `+` for a bonus, `%` for a share, in any order.
        let label = raw_label.trim_start_matches(['+', '%']);
        let marks = &raw_label[..raw_label.len() - label.len()];
        let vals = format_levels_html(&spec.levels, level, marks.contains('%'));
        if marks.contains('+') {
            let label = match label.strip_prefix('$') {
                Some(var_name) => {
                    let var_key = format!("dota_ability_variable_{}", var_name.trim());
                    let known = locale.token(&var_key).ok();
                    known.and_then(|key| locale.get(&key)).unwrap_or(var_name)
                }
                None => label,
            };
            attrs.push(format!("+ {vals} {label}"));
        } else {
            extras.push(format!("{label} {vals}"));
        }
    }
    (attrs.join("<br>"), extras.join("<br>"))
}

#[cfg(test)]
mod tests {
    use super::{Details, Edge, Tooltip, TooltipBody, Tooltips};
    use crate::{ActionId, DocumentId, Locale, Ratio, SpecialValue, Target, Ui, UiTime, Viewport};
    use heatel::panorama::{Attribute, Layout, Panel, StyleInclude, parse_css};
    use std::sync::Arc;

    fn panel(kind: &str, id: &str, classes: &[&str], children: Vec<Panel>) -> Panel {
        Panel {
            kind: kind.into(),
            id: Some(id.into()),
            classes: classes.iter().map(|c| (*c).into()).collect(),
            children,
            ..Panel::default()
        }
    }

    fn label(id: &str, text: &str) -> Panel {
        Panel {
            kind: "Label".into(),
            id: Some(id.into()),
            attributes: vec![Attribute {
                name: "text".into(),
                value: text.into(),
            }],
            ..Panel::default()
        }
    }

    #[test]
    fn a_time_is_glued_to_the_word_before_it_in_any_language() {
        let glued = |text| super::is_glued(text, "time");
        assert!(glued("Respawns in{s:time}"));
        assert!(glued("Возродится через{s:time}"));
        assert!(!glued("Respawns in {s:time}"));
        assert!(!glued("Respawns\u{a0}in\u{a0}{s:time}"));
        assert!(!glued("{s:time} until it respawns"));
        assert!(!glued("Respawns in{s:other}"));
    }

    #[test]
    fn tooltip_state_machine_handles_delay_fade_switch_and_stale_rebind() {
        let css = r#"
            #Root { width: 1920px; height: 1080px; }
            #BtnA { x: 100px; y: 100px; width: 64px; height: 64px; background-color: #333333ff; }
            #BtnB { x: 200px; y: 100px; width: 64px; height: 64px; background-color: #444444ff; }
            #Tooltips { width: 1920px; height: 1080px; }
            .TooltipRow {
                opacity: 0.0;
                transition-property: opacity;
                transition-duration: 0.175s;
                transition-timing-function: ease-in-out;
            }
            .TooltipRow.TooltipVisible { opacity: 1.0; }
            .LeftArrowVisible {}
            .RightArrowVisible {}
            .BottomArrowVisible {}
            .TopArrowVisible {}
            .IsItem {}
            .Item {}
            .IsAbility {}
            .HideLore {}
            .Consumable {}
            .TargetHasContent {}
            .ShowItemCost {}
            .HasCooldown {}
            .HasManaCost {}
            .Header {}
            .Active {}
            .ShowDeathCost {}
            .ShowDeathTime {}
            .ShowBuybackCost {}
            .CooldownReady {}
            .BuybackGoldRequired {}
            #AbilityDetails { width: 320px; height: 180px; }
        "#;
        let ability_window = panel(
            "Panel",
            "DOTATooltipAbilityWindow",
            &["TooltipRow"],
            vec![
                panel("Panel", "LeftArrow", &[], vec![]),
                panel("Panel", "RightArrow", &[], vec![]),
                panel("Panel", "TopArrow", &[], vec![]),
                panel("Panel", "BottomArrow", &[], vec![]),
                panel("Panel", "AbilityDetailsV2", &[], vec![]),
                panel(
                    "Panel",
                    "AbilityDetails",
                    &[],
                    vec![
                        panel("Panel", "ItemImage", &[], vec![]),
                        label("AbilityName", "{s:name}"),
                        label("AbilityLevel", "{s:level}"),
                        label("DescriptionText", ""),
                        label("AbilityCastType", "{s:casttype}"),
                        label("AbilityTargetType", "{s:targettype}"),
                        label("AbilitySpellImmunityType", "{s:spellimmunity}"),
                        label("AbilityDispelType", "{s:dispeltype}"),
                        label("AbilityLore", "{s:lore}"),
                        label("AbilityManaCost", "{s:manacost}"),
                        label("AbilityCooldown", "{s:cooldown}"),
                        label("AbilityCost", "{s:buy_cost}"),
                    ],
                ),
            ],
        );
        let gold_window = panel(
            "Panel",
            "DOTATooltipGoldWindow",
            &["TooltipRow"],
            vec![
                panel("Panel", "LeftArrow", &[], vec![]),
                panel("Panel", "RightArrow", &[], vec![]),
                panel("Panel", "TopArrow", &[], vec![]),
                panel("Panel", "BottomArrow", &[], vec![]),
                label(
                    "GoldText",
                    "{d:reliable_gold}/{d:unreliable_gold}/{d:buyback_cost}/{d:death_cost}/{s:death_time}/{d:buyback_gold_needed}/{d:buyback_gold_surplus}",
                ),
            ],
        );
        let layout = Layout {
            styles: vec![StyleInclude {
                path: "test.css".into(),
            }],
            root: Some(panel(
                "Panel",
                "Root",
                &[],
                vec![
                    panel("Panel", "BtnA", &[], vec![]),
                    panel("Panel", "BtnB", &[], vec![]),
                    panel("Panel", "Tooltips", &[], vec![ability_window, gold_window]),
                ],
            )),
            ..Layout::default()
        };
        let sheet = parse_css(css).unwrap();
        let mut ui = Ui::from_styles(
            DocumentId::new(403).unwrap(),
            Viewport::new(1920, 1080).unwrap(),
            layout,
            |_| Ok(sheet.clone()),
        )
        .unwrap();
        let mut locale = Locale::new("english");
        locale
            .extend(
                br#""lang" { "Tokens" {
                    "name_a" "Alpha Strike"
                    "desc_a" "Deals %dmg% damage."
                    "desc_a_up" "Deals %dmg% upgraded damage."
                }}"#,
            )
            .unwrap();
        let locale = Arc::new(locale);
        let name_a = locale.token("name_a").unwrap();
        let desc_a = locale.token("desc_a").unwrap();
        let desc_a_up = locale.token("desc_a_up").unwrap();
        ui.set_locale(locale);
        ui.flush();
        let btn_a = ui.resolve(ui.root(), "BtnA").unwrap();
        let btn_b = ui.resolve(ui.root(), "BtnB").unwrap();
        let act_a = ActionId::new(1, 0);
        let act_b = ActionId::new(2, 0);
        let act_c = ActionId::new(3, 0);
        ui.bind_action(btn_a, Some(act_a)).unwrap();
        ui.bind_action(btn_b, Some(act_b)).unwrap();

        let ability_win = ui.resolve(ui.root(), "DOTATooltipAbilityWindow").unwrap();
        let gold_win = ui.resolve(ui.root(), "DOTATooltipGoldWindow").unwrap();
        let desc_id = ui.resolve(ability_win, "DescriptionText").unwrap();

        let mut tips = Tooltips::new(&mut ui).unwrap();
        ui.present(UiTime::from_micros(0)).unwrap();

        let make_a = |dmg: &str, desc: crate::LocKey| Tooltip {
            target: Target {
                panel: btn_a,
                action: Some(act_a),
            },
            side: Edge::Above,
            body: TooltipBody::Ability(Details {
                name: Some(name_a.clone()),
                description: Some(desc),
                level: Some(1),
                specials: vec![SpecialValue {
                    name: Arc::from("dmg"),
                    levels: vec![Arc::from(dmg)],
                }],
                ..Details::default()
            }),
        };
        let tip_gold = Tooltip {
            target: Target {
                panel: btn_b,
                action: Some(act_b),
            },
            side: Edge::Above,
            body: TooltipBody::Gold {
                reliable: 100,
                unreliable: 50,
                buyback_cost: 200,
                death_cost: 40,
                death_seconds: 12,
            },
        };

        // 1) Hover begins at t=0: stays opacity 0 during 150ms hover delay.
        tips.bind(
            &mut ui,
            UiTime::from_micros(0),
            Some(&make_a("100", desc_a.clone())),
        )
        .unwrap();
        ui.present(UiTime::from_micros(149_000)).unwrap();
        assert_eq!(ui.panel(ability_win).unwrap().style.opacity, Ratio::ZERO);

        // 2) After 150ms delay, fades in over 175ms with expanded %dmg%.
        ui.present(UiTime::from_micros(250_000)).unwrap();
        let mid = ui.panel(ability_win).unwrap().style.opacity;
        assert!(mid > Ratio::ZERO && mid < Ratio::ONE);
        assert_eq!(
            ui.panel(desc_id).unwrap().text.as_deref(),
            Some("Deals 100 damage.")
        );
        ui.present(UiTime::from_micros(400_000)).unwrap();
        assert_eq!(ui.panel(ability_win).unwrap().style.opacity, Ratio::ONE);

        // 3) Rebinding content on same target updates expanded specials cleanly.
        tips.bind(
            &mut ui,
            UiTime::from_micros(450_000),
            Some(&make_a("180", desc_a_up.clone())),
        )
        .unwrap();
        ui.present(UiTime::from_micros(450_000)).unwrap();
        assert_eq!(
            ui.panel(desc_id).unwrap().text.as_deref(),
            Some("Deals 180 upgraded damage.")
        );

        // 4) Switching to another tooltip window snaps previous window closed and starts new one immediately (0 delay).
        tips.bind(&mut ui, UiTime::from_micros(500_000), Some(&tip_gold))
            .unwrap();
        ui.present(UiTime::from_micros(500_000)).unwrap();
        assert_eq!(ui.panel(ability_win).unwrap().style.opacity, Ratio::ZERO);
        ui.present(UiTime::from_micros(580_000)).unwrap();
        assert!(ui.panel(gold_win).unwrap().style.opacity > Ratio::ZERO);
        ui.present(UiTime::from_micros(700_000)).unwrap();
        assert_eq!(ui.panel(gold_win).unwrap().style.opacity, Ratio::ONE);

        // 5) Rapid leave and re-enter mid-fade smoothly reverses without snapping.
        tips.bind(&mut ui, UiTime::from_micros(800_000), None)
            .unwrap();
        ui.present(UiTime::from_micros(880_000)).unwrap();
        let fading = ui.panel(gold_win).unwrap().style.opacity;
        assert!(fading > Ratio::ZERO && fading < Ratio::ONE);

        tips.bind(&mut ui, UiTime::from_micros(900_000), Some(&tip_gold))
            .unwrap();
        ui.present(UiTime::from_micros(1_150_000)).unwrap();
        assert_eq!(ui.panel(gold_win).unwrap().style.opacity, Ratio::ONE);

        // 6) Stale rebind (panel action changed under pointer) cancels motion immediately.
        ui.bind_action(btn_b, Some(act_c)).unwrap();
        tips.bind(&mut ui, UiTime::from_micros(1_200_000), Some(&tip_gold))
            .unwrap();
        ui.present(UiTime::from_micros(1_200_000)).unwrap();
        assert_eq!(ui.panel(gold_win).unwrap().style.opacity, Ratio::ZERO);
        assert!(!ui.has_motion());
    }

    #[test]
    fn split_description_blocks_classifies_case_insensitive_headers_and_preamble() {
        use super::{DescBlockKind, split_description_blocks};
        let raw = "Intro line<br><h1>Active: Blink</h1>Teleport %blink_range% units.<br><H1>Passive: Bonus</H1>Grants stats.<br><h1>Use: Consume</h1>Restores HP.";
        let (preamble, blocks) = split_description_blocks(raw);
        assert_eq!(preamble.as_deref(), Some("Intro line"));
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[0].kind, DescBlockKind::Active);
        assert_eq!(blocks[0].header, "Active: Blink");
        assert_eq!(blocks[0].body, "Teleport %blink_range% units.");
        assert_eq!(blocks[1].kind, DescBlockKind::Passive);
        assert_eq!(blocks[1].header, "Passive: Bonus");
        assert_eq!(blocks[1].body, "Grants stats.");
        assert_eq!(blocks[2].kind, DescBlockKind::Use);
        assert_eq!(blocks[2].header, "Use: Consume");
        assert_eq!(blocks[2].body, "Restores HP.");
    }

    #[test]
    fn format_special_attributes_splits_plus_bonuses_and_extra_stats() {
        use super::format_special_attributes;
        let mut locale = Locale::new("en");
        locale
            .extend(
                br#""lang" { "Tokens" {
                    "DOTA_Tooltip_ability_item_test_bonus_str" "+$str"
                    "DOTA_Tooltip_ability_item_test_bonus_evasion" "+%Evasion"
                    "DOTA_Tooltip_ability_item_test_duration" "DURATION:"
                    "DOTA_Tooltip_ability_item_test_drain" "%+$lifesteal"
                    "dota_ability_variable_str" "Strength"
                    "dota_ability_variable_lifesteal" "Lifesteal"
                } }"#,
            )
            .unwrap();
        let specials = vec![
            SpecialValue {
                name: "bonus_str".into(),
                levels: vec!["10".into()],
            },
            SpecialValue {
                name: "bonus_evasion".into(),
                levels: vec!["25".into()],
            },
            SpecialValue {
                name: "drain".into(),
                levels: vec!["16".into()],
            },
            SpecialValue {
                name: "duration".into(),
                levels: vec!["3".into(), "4".into(), "5".into()],
            },
            SpecialValue {
                name: "abilitymanacost".into(),
                levels: vec!["50".into()],
            },
        ];
        let (attrs, extras) = format_special_attributes(
            &locale,
            "DOTA_Tooltip_ability_item_test:n",
            Some(2),
            &specials,
        );
        assert!(
            attrs.contains("+ <span class=\"GameplayValues GameplayVariable\">10</span> Strength")
        );
        assert!(
            attrs.contains("+ <span class=\"GameplayValues GameplayVariable\">25%</span> Evasion")
        );
        assert!(
            attrs
                .contains("+ <span class=\"GameplayValues GameplayVariable\">16%</span> Lifesteal")
        );
        assert!(extras.contains("DURATION: "));
        assert!(extras.contains("<span class=\"GameplayValues GameplayVariable\">4</span>"));
        assert!(!attrs.contains("50") && !extras.contains("50"));
    }

    #[test]
    fn tenths_levels_formats_fractional_and_whole_cooldowns() {
        let layout = Layout {
            root: Some(heatel::panorama::Panel {
                kind: "Panel".into(),
                id: Some("Root".into()),
                children: vec![label("Cd", "{s:cd}")],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut ui = Ui::new(
            DocumentId::new(9).unwrap(),
            Viewport::new(640, 480).unwrap(),
            layout,
            |_| None,
        )
        .unwrap();
        let cd = ui.named("Cd").unwrap();
        for (vals, want) in [
            (&[5u32][..], "0.5"),
            (&[150u32][..], "15"),
            (&[900u32][..], "90"),
            (&[15u32, 125, 100][..], "1.5 / 12.5 / 10"),
        ] {
            ui.string(cd, "cd", crate::UiText::TenthsLevels(vals.into()))
                .unwrap();
            ui.flush();
            assert_eq!(ui.panel(cd).unwrap().text.as_deref(), Some(want));
        }
    }
}
