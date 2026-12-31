//! Stock HUD view models. Values describe one displayed observation, including
//! visibility and action bindings. No gameplay event is inferred from a delta.
mod aghanim;
mod channel_bar;
mod chat;
mod minimap;
pub use aghanim::{
    AghanimItem, AghanimStatus, Choice, MAX_OPTIONS, MAX_UPGRADES, Upgrade, UpgradeSet,
};
pub use channel_bar::ChannelBar;
pub use chat::{Channel, ChatView, Deed, Message};
pub use minimap::{MINIMAP_FOG_LIVE, Marker, Minimap, MinimapFog, MinimapPing};
mod controls;
mod cursor_cooldown;
pub use controls::{
    BossTimers, Buyback, Courier, CourierAbility, CourierState, Death, GameEnd, HudControls,
    RoshanPit, RoshanStatus, RoshanTimer, TeamAbility, TormentorSide, TormentorStatus,
    TormentorTimer, Winner,
};
mod feed;
mod floaters;
mod hero_demo;
mod items;
pub use items::STASH_SLOTS;
mod scoreboard;
pub use hero_demo::{
    DEMO_LANE_CREEP_CAPACITY, DEMO_NEUTRAL_CAMP_CAPACITY, DEMO_NEUTRAL_CAMP_COUNT,
    DEMO_PICKER_COLUMN_CAPACITY, DEMO_PICKER_COLUMNS, HeroDemoAdvanced, HeroDemoControlView,
    HeroDemoPickOption, HeroDemoSpawnerOption, HeroDemoView,
};
mod neutrals;
mod notice;
mod paused;
mod shop;
mod shop_search;
mod spell_card;
mod upgrade_picker;
pub use cursor_cooldown::Unready;
pub use neutrals::{
    Crafter, Madstone, NEUTRAL_TIERS, NeutralItem, NeutralPart, NeutralShelf, NeutralsView,
    TierTime,
};
pub use notice::Notice;
pub use scoreboard::{ScoreRow, Scoreboard};
pub use spell_card::{ORB_KINDS, ORBS_OF_SPELL, OrbKey, SpellCard, SpellRecipe};
pub use upgrade_picker::{PickerOption, UpgradeItem, UpgradePicker};
mod slots;
pub use feed::{Kill, LineValue, News, NewsLook, Participant, Side};
pub use floaters::{Floater, FloaterKind, MAX_FLOATERS};
pub use paused::Paused;
pub use shop::{
    CombineNode, CombineTree, MAX_COMBINE_PARTS, MAX_COMBINE_UPGRADES, MAX_QUICKBUY_SLOTS, Offer,
    Product, QuickBuyBuyback, QuickBuySlot, QuickBuyView, ShopTab, ShopView,
};
mod squad;
mod status;
mod talents;
pub(crate) mod tooltip;
mod transport;
mod world_bars;
pub use crate::SpecialValue;
use crate::{
    ActionId, Document, Error, LayoutUnit, PanelId, Ratio, Stock, Ui, UiTime, Work, stock::root,
};
use heatel::panorama::StyleInclude;
pub use items::{CarriedItem, ItemEntry, ItemHandling, ItemMenu, StashView};
use slots::Slots;
pub use world_bars::{
    BarArt, BarSprites, MAX_WORLD_PLATES, PlateBarriers, PlateKind, ShownPlate, WorldBars,
    WorldOverlayView, WorldPlate,
};

/// The class of a root by which the sheets of the game show it for Colorblind Mode.
pub(crate) const COLORBLIND_CLASS: &str = "ColorBlindModeEnabled";
const HUD_CSS: &str = include_str!("../assets/hud/hud.css");
pub(super) const HUD_CSS_INCLUDE: &str = "s2r://panorama/styles/gemdota/hud.css";
const HUD_CSS_PATH: &str = "panorama/styles/gemdota/hud.vcss_c";
pub use slots::{AbilitySlot, Automatic, Cooldown, Inventory, ItemSlot, Slot};
pub use squad::{Body, Cell, Hold, MAX_BODIES, STRIP_CELLS, STRIP_PAGES, SquadView, Strip};
pub use status::{
    Barrier, Barriers, BuffSlot, HeroStats, Lifetime, PrimaryAttribute, QuickStats, Resource,
    Stats, TopBar, TopPlayer, UltStatus,
};
pub use talents::{TalentChoice, TalentTier, TalentTreeView};
pub use tooltip::{
    Boss, Details, Edge, Innate, StockLeft, TOOLTIP_HOVER_DELAY_MICROS, Tooltip, TooltipBody,
    UnitDamageArmor,
};
pub use transport::{TRANSPORT_SPEED_QUARTERS, TransportPerspective, TransportView};

macro_rules! id {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(std::num::NonZeroU32);
        impl $name {
            pub fn new(value: u32) -> Option<Self> {
                std::num::NonZeroU32::new(value).map(Self)
            }
            pub fn get(self) -> u32 {
                self.0.get()
            }
        }
    };
}
id!(AbilityId);
id!(ItemId);
id!(HeroId);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HudFacts<'a> {
    pub tooltip: Option<&'a Tooltip>,
    pub chat: ChatView<'a>,
    pub map: Option<std::sync::Arc<Minimap>>,
    pub controls: HudControls,
    pub scoreboard: Option<&'a Scoreboard>,
    pub shop: ShopView<'a>,
    /// Visible events, oldest first.
    pub kills: &'a [Kill],
    pub news: &'a [News],
    pub paused: Option<Paused>,
    pub abilities: &'a [AbilitySlot],
    pub inventory: Inventory,
    /// What the hand does with items.
    pub handling: ItemHandling,
    pub stash: StashView,
    pub hero: Option<HeroStats>,
    pub portrait: Option<crate::Image>,
    pub unit_name: Option<crate::UiText>,
    pub quick_stats: Option<QuickStats>,
    pub hero_class: Option<&'a str>,
    /// Whether what is shown is another unit than a hero.
    pub is_no_hero: bool,
    pub scepter: bool,
    pub shard: bool,
    /// The numbers of what the hero has chosen of the Scepter and of the Shard.
    pub upgrade_options: [Option<u8>; 2],
    /// What the badge does, for a hero with an upgrade that waits for its choice and that no item
    /// stands for.
    pub choose_upgrade: Option<ActionId>,
    pub upgrade_picker: Option<&'a UpgradePicker>,
    pub spell_card: Option<&'a SpellCard>,
    /// Absent for one that has none, or does not tell.
    pub madstone: Option<Madstone>,
    /// Whether the inspected unit has an innate ability (`None` defaults to `hero.is_some()`).
    pub has_innate: Option<bool>,
    pub buffs: &'a [BuffSlot],
    pub squad: SquadView,
    pub top: TopBar,
    pub talents: TalentTreeView,
    pub transport: TransportView,
    pub hero_demo: HeroDemoView,
    pub gold: i32,
    pub flipped: bool,
    /// Whether what is told apart by green and red has other colours.
    pub is_colorblind: bool,
    pub minimap_is_large: bool,
    /// The minimap has no picture of the ground.
    pub minimap_is_bare: bool,
    /// What was turned down last.
    pub notice: Option<&'a Notice>,
    /// What was asked for last before it was ready.
    pub unready: Option<&'a Unready>,
    /// Active channeling progress of the inspected unit, if any.
    pub channel_bar: Option<ChannelBar>,
}

pub struct Hud {
    pub ui: Ui,
    slots: Slots,
    items: items::Items,
    feed: feed::Feed,
    notices: notice::Notices,
    paused: paused::Banner,
    cursor_cooldown: cursor_cooldown::CursorCooldown,
    channel_bar: channel_bar::ChannelBarHud,
    upgrade_picker: upgrade_picker::Picker,
    spell_card: spell_card::Card,
    shop: shop::Shop,
    scores: scoreboard::Scores,
    buttons: controls::Controls,
    chat: chat::Chat,
    tooltips: tooltip::Tooltips,
    status: status::Status,
    squad: squad::Squad,
    talents: talents::Talents,
    madstone: neutrals::Counter,
    transport: transport::Transport,
    hero_demo: hero_demo::HeroDemo,
    minimap: PanelId,
    minimap_frame: PanelId,
    coin: PanelId,
    last_gold: Option<i32>,
}

impl Hud {
    /// Pass the maximum number of visible slots for this view at mount.
    pub fn mount(stock: Stock<'_>, ability_capacity: usize) -> Result<Self, Error> {
        Self::with_shop(stock, ability_capacity, &[])
    }
    pub fn with_shop(
        stock: Stock<'_>,
        ability_capacity: usize,
        catalog: &[Product],
    ) -> Result<Self, Error> {
        Self::with_history(stock, ability_capacity, catalog, 0)
    }
    /// The caller specifies its maximum retained chat window at mount.
    pub fn with_history(
        mut stock: Stock<'_>,
        ability_capacity: usize,
        catalog: &[Product],
        chat_capacity: usize,
    ) -> Result<Self, Error> {
        if ability_capacity > heatel::panorama::MAX_PANELS {
            return Err(Error::Limit("ability capacity"));
        }
        let mut hud = stock.layout("DOTAHud")?;
        hud.styles.push(StyleInclude {
            path: HUD_CSS_INCLUDE.into(),
        });
        let tree = root(&mut hud)?;
        tree.classes
            .extend(["Reborn", "IsInGame", "ShowLowerHUD", "ShowMinimap"].map(String::from));
        let mut doc = Document::from(hud);
        slots::compose(&mut stock, &mut doc, ability_capacity)?;
        status::compose(&mut stock, &mut doc)?;
        squad::compose(&mut stock, &mut doc)?;
        shop::compose(&mut stock, &mut doc, catalog)?;
        feed::compose(&mut stock, &mut doc)?;
        controls::compose(&mut stock, &mut doc)?;
        items::compose(&mut stock, &mut doc)?;
        scoreboard::compose(&mut stock, &mut doc)?;
        chat::compose(&mut stock, &mut doc, chat_capacity)?;
        talents::compose(&mut stock, &mut doc)?;
        upgrade_picker::compose(&mut stock, &mut doc)?;
        spell_card::compose(&mut stock, &mut doc)?;
        transport::compose(&mut stock, &mut doc)?;
        hero_demo::compose(&mut stock, &mut doc)?;
        channel_bar::compose(&mut stock, &mut doc)?;
        tooltip::compose(&mut stock, &mut doc)?;
        let mut ui =
            stock.mount_with_styles(doc, |path| (path == HUD_CSS_PATH).then_some(HUD_CSS))?;
        let tooltips = tooltip::Tooltips::new(&mut ui)?;
        let chat = chat::Chat::new(&mut ui, chat_capacity)?;
        let buttons = controls::Controls::new(&mut ui)?;
        let scores = scoreboard::Scores::new(&ui)?;
        let shop = shop::Shop::new(&mut ui, catalog)?;
        let feed = feed::Feed::new(&mut ui)?;
        let notices = notice::Notices::new(&ui)?;
        let paused = paused::Banner::new(&mut ui)?;
        let cursor_cooldown = cursor_cooldown::CursorCooldown::new(&mut ui)?;
        let channel_bar = channel_bar::ChannelBarHud::new(&ui)?;
        let upgrade_picker = upgrade_picker::Picker::new(&mut ui)?;
        let spell_card = spell_card::Card::new(&mut ui)?;
        let slots = Slots::new(&ui, ability_capacity)?;
        let items = items::Items::new(&mut ui, slots.held_item_hosts().collect())?;
        let minimap = ui.named("minimap")?;
        let minimap_frame = ui.named("minimap_block")?;
        let coin = ui.named("GoldLabel")?;
        let status = status::Status::new(&mut ui)?;
        let squad = squad::Squad::new(&mut ui)?;
        let talents = talents::Talents::new(&mut ui)?;
        let madstone = neutrals::Counter::new(&ui)?;
        let transport = transport::Transport::new(&mut ui)?;
        let hero_demo = hero_demo::HeroDemo::new(&mut ui)?;
        Ok(Self {
            ui,
            slots,
            items,
            feed,
            notices,
            paused,
            cursor_cooldown,
            channel_bar,
            upgrade_picker,
            spell_card,
            shop,
            scores,
            buttons,
            tooltips,
            chat,
            status,
            squad,
            talents,
            madstone,
            transport,
            hero_demo,
            minimap,
            minimap_frame,
            coin,
            last_gold: None,
        })
    }

    pub fn next_kill_expiry(&self) -> Option<UiTime> {
        self.feed.deadline()
    }
    pub fn chat_capacity(&self) -> usize {
        self.chat.capacity()
    }
    pub fn chat_max_chars(&self) -> usize {
        self.chat.max_chars()
    }
    pub fn minimap_frame(&self) -> PanelId {
        self.minimap_frame
    }
    /// Whether a press at a point of the screen is one on the portrait of the selected unit.
    pub fn is_on_portrait(&self, point: [LayoutUnit; 2]) -> bool {
        self.is_within("PortraitGroup", point)
    }
    /// Whether what a press at a point would meet is in the panel of this name.
    fn is_within(&self, name: &str, point: [LayoutUnit; 2]) -> bool {
        let Ok(group) = self.ui.named(name) else {
            return false;
        };
        let mut over = self.ui.hit_test(point);
        while let Some(id) = over {
            if id == group {
                return true;
            }
            over = self.ui.panel(id).ok().and_then(|panel| panel.parent);
        }
        false
    }
    /// The panels of the inventory, the backpack and the stash, as their slots are numbered.
    pub fn held_item_hosts(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.slots.held_item_hosts()
    }
    pub fn is_on_item_menu(&self, point: [LayoutUnit; 2]) -> bool {
        self.items.is_on_menu(&self.ui, point)
    }
    pub fn is_on_courier_menu(&self, point: [LayoutUnit; 2]) -> bool {
        self.buttons.is_on_courier_menu(&self.ui, point)
    }
    pub fn is_on_deliver(&self, point: [LayoutUnit; 2]) -> bool {
        self.buttons.is_on_deliver(&self.ui, point)
    }
    /// Whether a point of the screen is on the open shop.
    pub fn is_on_shop(&self, point: [LayoutUnit; 2]) -> bool {
        self.is_within("shop", point)
    }
    pub fn minimap(&self) -> PanelId {
        self.minimap
    }
    pub fn ability_buttons(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.slots.buttons()
    }
    /// The part of each slot that has the tooltip of its ability.
    pub fn ability_hosts(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.slots.told_parts()
    }
    pub fn ability_level_up_tabs(&self) -> impl Iterator<Item = Option<PanelId>> + '_ {
        self.slots.level_up_tabs()
    }
    pub fn item_buttons(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.slots.item_buttons()
    }
    pub fn item_hosts(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.slots.item_hosts()
    }
    pub fn top_player_panels(&self) -> &[PanelId] {
        self.status.top_players()
    }
    pub fn gold_panel(&self) -> PanelId {
        self.buttons.shop_panel()
    }
    pub fn glyph_panel(&self) -> PanelId {
        self.buttons.glyph_panel()
    }
    pub fn scan_panel(&self) -> PanelId {
        self.buttons.scan_panel()
    }
    pub fn courier_panel(&self) -> PanelId {
        self.buttons.courier_panel()
    }
    pub fn courier_select_panel(&self) -> PanelId {
        self.buttons.courier_select_panel()
    }
    pub fn stats_tooltip_panel(&self) -> PanelId {
        self.status.stats_tooltip_panel()
    }
    pub fn aghs_panels(&self) -> &[PanelId] {
        self.status.aghs_panels()
    }
    pub fn innate_icon(&self) -> Option<PanelId> {
        self.status.innate_icon()
    }
    pub fn portrait_panel(&self) -> Option<PanelId> {
        self.status.portrait_panel()
    }
    /// The frame of a unit in hand, by its place on the page.
    pub fn strip_cell(&self, at: usize) -> Option<PanelId> {
        self.squad.cell(at)
    }
    /// The row of a body of the hero.
    pub fn body_row(&self, at: usize) -> Option<PanelId> {
        self.squad.body(at)
    }
    pub fn buff_panels(&self) -> &[PanelId] {
        self.status.buff_panels()
    }
    pub fn debuff_panels(&self) -> &[PanelId] {
        self.status.debuff_panels()
    }
    pub fn stat_branch_panel(&self) -> Option<PanelId> {
        self.talents.stat_branch_panel()
    }
    pub fn transport_visible(&self) -> bool {
        self.transport.visible()
    }
    pub fn channel_bar_panel(&self) -> PanelId {
        self.channel_bar.panel()
    }
    pub fn scrubber_panel(&self) -> Option<PanelId> {
        self.transport.scrubber_panel()
    }
    pub fn scrubber_fraction(&self, point: [LayoutUnit; 2]) -> Option<Ratio> {
        self.transport.scrubber_fraction(&self.ui, point)
    }
    pub fn scrubber_hit_fraction(&self, point: [LayoutUnit; 2]) -> Option<Ratio> {
        self.transport.scrubber_hit_fraction(&self.ui, point)
    }
    pub fn shop_product_at_panel(&self, panel: PanelId) -> Option<&Product> {
        self.shop.product_at_panel(&self.ui, panel)
    }
    pub fn shop_item_at_panel(&self, panel: PanelId) -> Option<ItemId> {
        self.shop.item_at_panel(&self.ui, panel)
    }
    pub fn hero_demo_pick_at_panel(&self, panel: PanelId) -> Option<&HeroDemoPickOption> {
        self.hero_demo.hero_at_panel(panel)
    }
    pub fn hero_demo_controls(&self) -> &[String] {
        self.hero_demo.control_onactivates()
    }

    pub fn resize(&mut self, viewport: crate::Viewport) {
        self.ui.resize(viewport);
    }

    pub fn bind(&mut self, at: UiTime, facts: &HudFacts<'_>) -> Result<Work, Error> {
        if at < self.ui.time() {
            return Err(Error::TimeRegression);
        }
        self.shop.validate(&facts.shop)?;
        self.chat.validate(&facts.chat)?;
        if facts.kills.last().is_some_and(|k| k.at > at) || !facts.kills.is_sorted_by_key(|k| k.at)
        {
            return Err(Error::InvalidBinding(
                "kill times must be ordered and presented",
            ));
        }
        if facts.news.last().is_some_and(|news| news.at > at)
            || !facts.news.is_sorted_by_key(|news| news.at)
        {
            return Err(Error::InvalidBinding(
                "news times must be ordered and presented",
            ));
        }
        self.slots
            .bind(&mut self.ui, facts.abilities, &facts.inventory)?;
        self.ui.set_map(self.minimap, facts.map.as_ref())?;
        let ground = facts.map.as_ref().filter(|_| !facts.minimap_is_bare);
        let ground = ground.map(|map| map.terrain.clone());
        self.ui.bind_image(self.minimap, ground)?;
        self.items
            .bind(&mut self.ui, &facts.handling, &facts.stash)?;
        self.chat.bind(&mut self.ui, &facts.chat)?;
        self.buttons
            .bind(&mut self.ui, &facts.controls, facts.shop.open)?;
        self.scores
            .bind(&mut self.ui, facts.scoreboard, &facts.top)?;
        self.shop.bind(&mut self.ui, &facts.shop)?;
        self.feed.bind(&mut self.ui, at, facts.kills, facts.news)?;
        self.notices.bind(&mut self.ui, at, facts.notice)?;
        self.paused.bind(&mut self.ui, facts.paused)?;
        self.cursor_cooldown.bind(&mut self.ui, facts.unready)?;
        self.channel_bar
            .bind(&mut self.ui, facts.channel_bar.as_ref())?;
        self.upgrade_picker
            .bind(&mut self.ui, facts.upgrade_picker)?;
        self.spell_card.bind(&mut self.ui, facts.spell_card)?;
        self.status.bind(&mut self.ui, facts)?;
        self.squad.bind(&mut self.ui, &facts.squad)?;
        self.talents.bind(&mut self.ui, &facts.talents)?;
        self.madstone.bind(&mut self.ui, facts.madstone)?;
        let root_panel = self.ui.root();
        self.transport
            .bind(&mut self.ui, root_panel, &facts.transport)?;
        self.hero_demo.bind(&mut self.ui, &facts.hero_demo)?;
        if self.last_gold != Some(facts.gold) {
            self.ui.number(self.coin, "gold", facts.gold)?;
            self.last_gold = Some(facts.gold);
        }
        self.ui
            .toggle(self.ui.root(), "HUDFlipped", facts.flipped)?;
        let root = self.ui.root();
        self.ui
            .toggle(root, COLORBLIND_CLASS, facts.is_colorblind)?;
        self.ui
            .toggle(root, "MinimapExtraLarge", facts.minimap_is_large)?;
        self.tooltips.bind(&mut self.ui, at, facts.tooltip)?;
        self.ui.present(at)
    }
}
