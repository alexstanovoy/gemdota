//! Stock HUD view models. Values describe one displayed observation, including
//! visibility and action bindings. No gameplay event is inferred from a delta.
mod chat;
mod minimap;
pub use chat::{Channel, ChatView, Message};
pub use minimap::{Marker, Minimap, MinimapFog, MinimapPing};
mod controls;
pub use controls::{
    BossTimers, Buyback, Courier, CourierAbility, CourierState, Death, GameEnd, HudControls,
    RoshanStatus, RoshanTimer, TeamAbility, TormentorSide, TormentorStatus, TormentorTimer, Winner,
};
mod feed;
mod scoreboard;
mod shop;
pub use scoreboard::{ScoreRow, Scoreboard};
mod slots;
pub use feed::{Kill, Participant, Side};
pub use shop::{
    CombineNode, CombineTree, MAX_COMBINE_PARTS, MAX_COMBINE_UPGRADES, MAX_QUICKBUY_SLOTS, Offer,
    Product, QuickBuySlot, QuickBuyView, ShopTab, ShopView,
};
mod status;
mod talents;
mod tooltip;
mod transport;
pub use crate::SpecialValue;
use crate::{
    Document, Error, LayoutUnit, PanelId, Ratio, Stock, Ui, UiTime, Work,
    stock::{element, root},
};
use slots::Slots;
pub use slots::{AbilitySlot, Cooldown, Inventory, ItemSlot, Slot};
pub use status::{BuffSlot, HeroStats, Resource, Stats, TopBar, TopPlayer};
pub use talents::{TalentChoice, TalentTier, TalentTreeView};
pub use tooltip::{Details, Edge, TOOLTIP_HOVER_DELAY_MICROS, Tooltip, TooltipBody};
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
    pub abilities: &'a [AbilitySlot],
    pub inventory: Inventory,
    pub hero: Option<HeroStats>,
    pub portrait: Option<crate::Image>,
    pub hero_class: Option<&'a str>,
    pub scepter: bool,
    pub shard: bool,
    /// Whether the inspected unit has an innate ability (`None` defaults to `hero.is_some()`).
    pub has_innate: Option<bool>,
    pub buffs: &'a [BuffSlot],
    pub top: TopBar,
    pub talents: TalentTreeView,
    pub transport: TransportView,
    pub gold: i32,
    pub flipped: bool,
}

pub struct Hud {
    pub ui: Ui,
    slots: Slots,
    feed: feed::Feed,
    shop: shop::Shop,
    scores: scoreboard::Scores,
    buttons: controls::Controls,
    chat: chat::Chat,
    tooltips: tooltip::Tooltips,
    status: status::Status,
    talents: talents::Talents,
    transport: transport::Transport,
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
        let tree = root(&mut hud)?;
        tree.classes
            .extend(["Reborn", "IsInGame", "ShowLowerHUD", "ShowMinimap"].map(String::from));
        tree.children.retain(|child| {
            matches!(
                child.id.as_deref(),
                Some("HUDElements" | "GameEndContainer" | "Tooltips" | "spectator_options")
            )
        });
        let elements = element(tree, "HUDElements")?;
        elements.children.retain(|child| {
            matches!(
                child.id.as_deref(),
                Some(
                    "HudChat"
                        | "scoreboard"
                        | "topbar"
                        | "combat_events"
                        | "shop"
                        | "minimap_container"
                        | "lower_hud"
                )
            )
        });
        let lower = element(elements, "lower_hud")?;
        lower.children.retain(|child| {
            matches!(
                child.id.as_deref(),
                Some("center_with_stats" | "shop_launcher_block" | "StatBranchDrawer")
            )
        });
        let mut doc = Document::from(hud);
        slots::compose(&mut stock, &mut doc, ability_capacity)?;
        status::compose(&mut stock, &mut doc)?;
        doc.register(stock.layout("DOTAQuickBuy")?)?;
        shop::compose(&mut stock, &mut doc, catalog)?;
        feed::compose(&mut stock, &mut doc)?;
        controls::compose(&mut stock, &mut doc)?;
        scoreboard::compose(&mut stock, &mut doc)?;
        chat::compose(&mut stock, &mut doc, chat_capacity)?;
        talents::compose(&mut stock, &mut doc)?;
        transport::compose(&mut stock, &mut doc)?;
        tooltip::compose(&mut stock, &mut doc)?;
        let mut ui = stock.mount(doc)?;
        // This binding presents a single inspected unit. The native group
        // surface has no selected rows and must not intercept commands.
        ui.pointer_active(ui.named("multiunit")?, false)?;
        let tooltips = tooltip::Tooltips::new(&mut ui)?;
        let chat = chat::Chat::new(&mut ui, chat_capacity)?;
        let buttons = controls::Controls::new(&ui)?;
        let scores = scoreboard::Scores::new(&ui)?;
        let shop = shop::Shop::new(&mut ui, catalog)?;
        let feed = feed::Feed::new(&mut ui)?;
        let slots = Slots::new(&ui, ability_capacity)?;
        let minimap = ui.named("minimap")?;
        let minimap_frame = ui.named("minimap_block")?;
        let coin = ui.named("GoldLabel")?;
        let status = status::Status::new(&mut ui)?;
        let talents = talents::Talents::new(&mut ui)?;
        let transport = transport::Transport::new(&mut ui)?;
        Ok(Self {
            ui,
            slots,
            feed,
            shop,
            scores,
            buttons,
            tooltips,
            chat,
            status,
            talents,
            transport,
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
    pub fn minimap(&self) -> PanelId {
        self.minimap
    }
    pub fn ability_buttons(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.slots.buttons()
    }
    pub fn ability_hosts(&self) -> impl Iterator<Item = PanelId> + '_ {
        self.slots.hosts()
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
    pub fn aghs_panel(&self) -> Option<PanelId> {
        self.status.aghs_panel()
    }
    pub fn aghs_shard_panel(&self) -> Option<PanelId> {
        self.status.aghs_shard_panel()
    }
    pub fn innate_panel(&self) -> Option<PanelId> {
        self.status.innate_panel()
    }
    pub fn portrait_panel(&self) -> Option<PanelId> {
        self.status.portrait_panel()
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
    pub fn transport_panel(&self) -> Option<PanelId> {
        self.transport.panel()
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
    pub fn shop_item_at_panel(&self, panel: PanelId) -> Option<ItemId> {
        self.shop.item_at_panel(&self.ui, panel)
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
        self.slots
            .bind(&mut self.ui, facts.abilities, &facts.inventory)?;
        self.ui.set_map(self.minimap, facts.map.as_ref())?;
        self.chat.bind(&mut self.ui, &facts.chat)?;
        self.buttons
            .bind(&mut self.ui, &facts.controls, facts.shop.open)?;
        self.scores
            .bind(&mut self.ui, facts.scoreboard, &facts.top)?;
        self.shop.bind(&mut self.ui, &facts.shop)?;
        self.feed.bind(&mut self.ui, at, facts.kills)?;
        self.status.bind(&mut self.ui, facts)?;
        self.talents.bind(&mut self.ui, &facts.talents)?;
        let root_panel = self.ui.root();
        self.transport
            .bind(&mut self.ui, root_panel, &facts.transport)?;
        if self.last_gold != Some(facts.gold) {
            self.ui.number(self.coin, "gold", facts.gold)?;
            self.last_gold = Some(facts.gold);
        }
        self.ui
            .toggle(self.ui.root(), "HUDFlipped", facts.flipped)?;
        self.tooltips.bind(&mut self.ui, at, facts.tooltip)?;
        self.ui.present(at)
    }
}
