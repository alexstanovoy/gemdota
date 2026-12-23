use super::HUD_CSS_INCLUDE;
use crate::{
    ActionId, Document, Error, Image, LayoutUnit, PanelId, PanelPlacement, Ratio, Stock, Ui,
    UiText,
    stock::{element, root, widget},
};
use heatel::panorama::StyleInclude;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TeamAbility {
    pub action: Option<ActionId>,
    pub charges: Option<u16>,
    pub recharging: Option<Ratio>,
    pub active: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CourierAbility {
    pub action: Option<ActionId>,
    /// Whether the courier is of a level that has it. It is dim before.
    pub learned: bool,
    pub cooldown_seconds: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CourierState {
    #[default]
    Idle,
    DeliveringToHero,
    GoingToFountain,
    GoingToSecretShop,
    Moving,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Courier {
    pub select: Option<ActionId>,
    pub deliver: Option<ActionId>,
    /// Whether the menu of the other places it can go to is open, and what its entries do.
    pub menu: bool,
    pub home: Option<ActionId>,
    pub secret_shop: Option<ActionId>,
    pub burst: Option<CourierAbility>,
    pub shield: Option<CourierAbility>,
    pub select_hotkey: Option<String>,
    pub deliver_hotkey: Option<String>,
    pub burst_hotkey: Option<String>,
    pub shield_hotkey: Option<String>,
    pub items: u16,
    pub respawn_seconds: Option<u16>,
    pub state: CourierState,
    pub hero_portrait: Option<Image>,
    pub auto_mode: bool,
    pub manual_order: bool,
    pub has_other_hero_items: bool,
    pub at_secret_shop: bool,
    pub paused: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RoshanStatus {
    #[default]
    Alive,
    BaseTimer,
    VariableTimer,
    AegisHeld,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RoshanPit {
    #[default]
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RoshanTimer {
    pub status: RoshanStatus,
    pub spectator: bool,
    pub pit: RoshanPit,
    /// Hero localization key (`hero_def.key`) holding Aegis of the Immortal, if any.
    pub aegis_holder: Option<&'static str>,
    pub exact_seconds: Option<u16>,
    pub progress: Option<Ratio>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TormentorStatus {
    #[default]
    NotSpawned,
    Alive,
    Respawning,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TormentorSide {
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TormentorTimer {
    pub status: TormentorStatus,
    pub side: Option<TormentorSide>,
    pub progress: Option<Ratio>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BossTimers {
    pub roshan: Option<RoshanTimer>,
    pub tormentor: Option<TormentorTimer>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buyback {
    pub cost: u32,
    pub cooldown_seconds: u16,
    pub not_enough_gold: bool,
    pub action: Option<ActionId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Death {
    pub respawn_seconds: u16,
    pub buyback: Option<Buyback>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Winner {
    Radiant,
    Dire,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GameEnd {
    pub winner: Winner,
    pub continue_action: Option<ActionId>,
    pub signout_delayed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HudControls {
    pub courier: Option<Courier>,
    pub glyph: Option<TeamAbility>,
    pub scan: Option<TeamAbility>,
    pub bosses: BossTimers,
    pub death: Option<Death>,
    pub end: Option<GameEnd>,
    pub shop: Option<ActionId>,
    pub dashboard: Option<ActionId>,
    pub settings: Option<ActionId>,
    pub scoreboard: Option<ActionId>,
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    element(root(&mut doc.layout)?, "GameEndContainer")?
        .children
        .push(widget("DOTAGameEnd", "GameEnd".into()));
    let mut courier = stock.layout("DOTACourier")?;
    courier.styles.push(StyleInclude {
        path: HUD_CSS_INCLUDE.into(),
    });
    doc.register(courier)?;
    let mut menu = stock.layout("DOTACourierContextMenu")?;
    menu.styles.push(StyleInclude {
        path: HUD_CSS_INCLUDE.into(),
    });
    doc.register(menu)?;
    root(&mut doc.layout)?
        .children
        .push(widget("DOTACourierContextMenu", "CourierMenu".into()));
    Ok(())
}

fn command(ui: &mut Ui, id: PanelId, action: Option<ActionId>) -> Result<(), Error> {
    ui.bind_action(id, action)?;
    ui.set_enabled(id, action.is_some())
}

pub(super) struct Controls {
    last: Option<HudControls>,
    center: PanelId,
    courier: PanelId,
    courier_select: PanelId,
    courier_hero_image: Option<PanelId>,
    courier_menu: PanelId,
    glyph: PanelId,
    scan: PanelId,
    roshan_container: Option<PanelId>,
    roshan_timer: Option<PanelId>,
    tormentor_container: Option<PanelId>,
    tormentor_timer: Option<PanelId>,
    death: PanelId,
    end: PanelId,
    shop: PanelId,
    dashboard_btn: Option<PanelId>,
    settings_btn: Option<PanelId>,
    scoreboard_btn: Option<PanelId>,
}

impl Controls {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let quick = ui.named("quickbuy")?;
        let courier = ui.resolve(quick, "courier")?;
        let courier_select = ui.resolve(courier, "SelectCourierButton")?;
        let courier_hero_image = ui
            .resolve(courier, "DeliverItemsButton")
            .ok()
            .and_then(|btn| ui.resolve(btn, "HeroImage").ok());
        let roshan_container = ui.named("RoshanTimerContainer").ok();
        let roshan_timer = ui.named("RoshanTimer").ok();
        let tormentor_container = ui.named("TormentorTimerContainer").ok();
        let tormentor_timer = ui.named("TormentorTimer").ok();
        let menu_bar = ui.named("MenuButtons").ok();
        let dashboard_btn = menu_bar.and_then(|m| ui.resolve(m, "DashboardButton").ok());
        let settings_btn = menu_bar.and_then(|m| ui.resolve(m, "SettingsButton").ok());
        let scoreboard_btn = menu_bar.and_then(|m| ui.resolve(m, "ToggleScoreboardButton").ok());
        if let Some(btn) = settings_btn {
            ui.toggle(btn, "ActiveSettingsButton", true)?;
        }
        if let Some(reborn_btn) = menu_bar.and_then(|m| ui.resolve(m, "SettingsRebornButton").ok())
        {
            ui.set_visible(reborn_btn, false)?;
        }
        if let Some(log_btn) = menu_bar.and_then(|m| ui.resolve(m, "ToggleCombatLogButton").ok()) {
            ui.set_visible(log_btn, false)?;
        }
        let courier_menu = ui.named("CourierMenu")?;
        ui.set_visible(courier_menu, false)?;
        // Whether couriers go by themselves is not for one player to say here.
        ui.set_visible(ui.resolve(courier_menu, "ToggleAutoDeliver")?, false)?;
        Ok(Self {
            last: None,
            courier_menu,
            center: ui.named("center_block")?,
            courier,
            courier_select,
            courier_hero_image,
            glyph: ui.named("glyph")?,
            scan: ui.named("RadarButton")?,
            roshan_container,
            roshan_timer,
            tormentor_container,
            tormentor_timer,
            death: ui.named("death_panel_buyback")?,
            end: ui.named("GameEnd")?,
            shop: ui.resolve(quick, "ShopButton")?,
            dashboard_btn,
            settings_btn,
            scoreboard_btn,
        })
    }

    pub fn shop_panel(&self) -> PanelId {
        self.shop
    }
    pub fn glyph_panel(&self) -> PanelId {
        self.glyph
    }
    pub fn scan_panel(&self) -> PanelId {
        self.scan
    }
    pub fn courier_panel(&self) -> PanelId {
        self.courier
    }
    pub fn courier_select_panel(&self) -> PanelId {
        self.courier_select
    }

    pub fn bind(&mut self, ui: &mut Ui, state: &HudControls, shop_open: bool) -> Result<(), Error> {
        ui.set_selected(self.shop, shop_open)?;
        if self.last.as_ref() == Some(state) {
            return Ok(());
        }
        self.team(ui, self.glyph, state.glyph)?;
        self.team(ui, self.scan, state.scan)?;
        self.bosses(ui, state.bosses)?;
        self.courier(ui, state.courier.as_ref())?;
        self.death(ui, state.death)?;
        self.end(ui, state.end)?;
        ui.bind_action(self.shop, state.shop)?;
        if let Some(btn) = self.dashboard_btn {
            command(ui, btn, state.dashboard)?;
        }
        if let Some(btn) = self.settings_btn {
            command(ui, btn, state.settings)?;
        }
        if let Some(btn) = self.scoreboard_btn {
            command(ui, btn, state.scoreboard)?;
        }
        self.last = Some(state.clone());
        Ok(())
    }

    fn bosses(&self, ui: &mut Ui, bosses: BossTimers) -> Result<(), Error> {
        if let Some(container) = self.roshan_container {
            ui.set_visible(container, bosses.roshan.is_some())?;
        }
        if let Some(id) = self.roshan_timer {
            ui.set_visible(id, bosses.roshan.is_some())?;
            if let Some(r) = bosses.roshan {
                ui.toggle(id, "RoshanAlive", r.status == RoshanStatus::Alive)?;
                ui.toggle(id, "RoshanBaseTimer", r.status == RoshanStatus::BaseTimer)?;
                ui.toggle(
                    id,
                    "RoshanVariableTimer",
                    r.status == RoshanStatus::VariableTimer,
                )?;
                ui.toggle(id, "AegisHeld", r.status == RoshanStatus::AegisHeld)?;
                ui.toggle(id, "Spectator", r.spectator)?;
                ui.toggle(
                    id,
                    "SeeExactTimer",
                    r.spectator && r.exact_seconds.is_some(),
                )?;
                let radial = ui.resolve(id, "RoshanTimerRadial")?;
                ui.set_progress(radial, r.progress)?;
                ui.optional(
                    id,
                    "roshan_timer_text",
                    r.exact_seconds.map(|s| UiText::Clock(i32::from(s))),
                )?;
                let cave_key = match r.pit {
                    RoshanPit::Top => "DOTA_Location_Name_TopLane",
                    RoshanPit::Bottom => "DOTA_Location_Name_BotLane",
                };
                if let Ok(tok) = ui.token(cave_key) {
                    ui.set_tooltip_var(id, "roshan_cave_location", Some(UiText::Token(tok)))?;
                }
                let holder = r
                    .aegis_holder
                    .and_then(|key| ui.token(key).ok())
                    .map(UiText::Token);
                ui.set_tooltip_var(id, "aegis_holder", holder)?;
                ui.set_tooltip_var(
                    id,
                    "roshan_respawn_time",
                    r.exact_seconds.map(|s| UiText::Clock(i32::from(s))),
                )?;
            }
        }
        if let Some(container) = self.tormentor_container {
            ui.set_visible(container, bosses.tormentor.is_some())?;
        }
        if let Some(id) = self.tormentor_timer {
            ui.set_visible(id, bosses.tormentor.is_some())?;
            if let Some(t) = bosses.tormentor {
                ui.toggle(id, "TormentorTop", t.side == Some(TormentorSide::Top))?;
                ui.toggle(id, "TormentorBottom", t.side == Some(TormentorSide::Bottom))?;
                ui.toggle(
                    id,
                    "TormentorHasNotSpawned",
                    t.status == TormentorStatus::NotSpawned,
                )?;
                ui.toggle(id, "TormentorAlive", t.status == TormentorStatus::Alive)?;
                ui.toggle(
                    id,
                    "TormentorRespawning",
                    t.status == TormentorStatus::Respawning,
                )?;
                let radial = ui.resolve(id, "TormentorTimerRadial")?;
                ui.set_progress(radial, t.progress)?;
            }
        }
        Ok(())
    }

    fn team(&self, ui: &mut Ui, id: PanelId, fact: Option<TeamAbility>) -> Result<(), Error> {
        let scan = id == self.scan;
        ui.set_visible(id, fact.is_some())?;
        let state = fact.unwrap_or_default();
        let (button, fill) = if scan {
            ui.toggle(id, "ShowRadar", fact.is_some())?;
            ("NormalRoot", "CooldownCover")
        } else {
            ui.toggle(id, "GlyphActive", state.active)?;
            ("GlyphButton", "GlyphCooldown")
        };
        ui.toggle(id, "NoCharges", state.charges.is_none())?;
        ui.toggle(id, "MissingCharges", state.recharging.is_some())?;
        ui.toggle(
            id,
            "CoolingDown",
            state.charges == Some(0) && state.recharging.is_some(),
        )?;
        ui.set_progress(ui.resolve(id, fill)?, state.recharging)?;
        ui.number(id, "charges", i32::from(state.charges.unwrap_or_default()))?;
        let button_id = ui.resolve(id, button)?;
        ui.set_selected(button_id, state.active)?;
        command(ui, button_id, state.action)
    }

    fn courier(&self, ui: &mut Ui, fact: Option<&Courier>) -> Result<(), Error> {
        let id = self.courier;
        let default = Courier::default();
        let state = fact.unwrap_or(&default);
        ui.toggle(id, "NoCourier", fact.is_none())?;
        ui.toggle(id, "CourierDead", state.respawn_seconds.is_some())?;
        ui.toggle(id, "HasItemsOnCourier", state.items > 0)?;
        ui.toggle(id, "NoItemsOnCourier", state.items == 0)?;
        let delivering = state.state == CourierState::DeliveringToHero;
        ui.toggle(id, "DeliveringToHero", delivering)?;
        ui.toggle(
            id,
            "GoingToFountain",
            state.state == CourierState::GoingToFountain,
        )?;
        ui.toggle(
            id,
            "GoingToSecretShop",
            state.state == CourierState::GoingToSecretShop,
        )?;
        ui.toggle(id, "Moving", state.state == CourierState::Moving)?;
        ui.toggle(id, "AutoModeOn", state.auto_mode)?;
        ui.toggle(id, "ExecutingManualOrder", state.manual_order)?;
        ui.toggle(id, "HasOtherHeroItems", state.has_other_hero_items)?;
        ui.toggle(id, "AtSecretShop", state.at_secret_shop)?;
        ui.toggle(id, "Paused", state.paused)?;
        for (class, var, raw, allow) in [
            (
                "HasSelectCourierHotkey",
                "select_courier_hotkey",
                state.select_hotkey.as_deref(),
                fact.is_some(),
            ),
            (
                "HasCourierDeliverHotkey",
                "courier_deliver_hotkey",
                state.deliver_hotkey.as_deref(),
                fact.is_some(),
            ),
            (
                "HasCourierBurstHotkey",
                "courier_burst_hotkey",
                state.burst_hotkey.as_deref(),
                state.burst.is_some(),
            ),
            (
                "HasCourierShieldHotkey",
                "courier_shield_hotkey",
                state.shield_hotkey.as_deref(),
                state.shield.is_some(),
            ),
        ] {
            let text = raw.filter(|s| allow && !s.is_empty());
            ui.toggle(id, class, text.is_some())?;
            let bound = match text {
                Some(s) => Some(UiText::Player(crate::PlayerText::new(s)?)),
                None => None,
            };
            ui.optional(id, var, bound)?;
        }
        if let Some(hero_img) = self.courier_hero_image {
            ui.bind_image(
                hero_img,
                delivering.then(|| state.hero_portrait.clone()).flatten(),
            )?;
        }
        ui.number(id, "num_courier_items", i32::from(state.items))?;
        ui.optional(
            id,
            "respawn_time",
            state.respawn_seconds.map(|n| UiText::Clock(i32::from(n))),
        )?;
        command(ui, self.courier_select, state.select)?;
        let deliver = ui.resolve(id, "DeliverItemsButton")?;
        command(ui, deliver, state.deliver)?;
        self.courier_menu(ui, deliver, state)?;
        for (name, key, value) in [
            ("Burst", "burst_cooldown", state.burst),
            ("Shield", "shield_cooldown", state.shield),
        ] {
            ui.toggle(id, &format!("Has{name}Ability"), value.is_some())?;
            let ready = value.is_some_and(|a| a.learned && a.cooldown_seconds == 0);
            ui.toggle(id, &format!("{name}Ready"), ready)?;
            ui.toggle(
                id,
                &format!("Hide{name}Cooldown"),
                value.is_none_or(|a| a.cooldown_seconds == 0),
            )?;
            ui.optional(
                id,
                key,
                value
                    .filter(|a| a.cooldown_seconds > 0)
                    .map(|a| UiText::Number(i32::from(a.cooldown_seconds))),
            )?;
            command(
                ui,
                ui.resolve(id, &format!("Courier{name}Button"))?,
                value.and_then(|a| a.action),
            )?;
        }
        Ok(())
    }

    /// The menu stands over the button that asks for it, wholly on the screen.
    fn courier_menu(&self, ui: &mut Ui, button: PanelId, state: &Courier) -> Result<(), Error> {
        let menu = self.courier_menu;
        ui.set_visible(menu, state.menu)?;
        for (entry, action) in [("Home", state.home), ("SecretShop", state.secret_shop)] {
            let entry = ui.resolve(menu, entry)?;
            ui.set_visible(entry, action.is_some())?;
            ui.bind_action(entry, action)?;
        }
        if !state.menu {
            return Ok(());
        }
        ui.flush();
        let button = ui.panel(button)?.geometry.bounds();
        let size = ui.panel(menu)?.geometry.rect.size;
        let screen = ui.panel(ui.root())?.geometry.rect;
        let middle = button.origin[0] + button.size[0].scaled(1, 2);
        let left = middle - size[0].scaled(1, 2);
        ui.set_panel_placement(
            menu,
            PanelPlacement {
                margin_left: Some(left.min(screen.end(0) - size[0]).max(LayoutUnit::ZERO)),
                margin_top: Some(button.origin[1] - size[1]),
                ..PanelPlacement::default()
            },
        )
    }

    /// Whether a point of the screen is on the open menu of the courier.
    pub fn is_on_courier_menu(&self, ui: &Ui, point: [LayoutUnit; 2]) -> bool {
        ui.panel(self.courier_menu)
            .is_ok_and(|menu| menu.geometry.visible && menu.geometry.bounds().contains(point))
    }

    /// Whether a point of the screen is on the button that sends the courier with the items.
    pub fn is_on_deliver(&self, ui: &Ui, point: [LayoutUnit; 2]) -> bool {
        let button = ui.resolve(self.courier, "DeliverItemsButton");
        let button = button.and_then(|button| ui.panel(button));
        button
            .is_ok_and(|button| button.geometry.visible && button.geometry.bounds().contains(point))
    }

    fn death(&self, ui: &mut Ui, fact: Option<Death>) -> Result<(), Error> {
        let id = self.death;
        let buyback = fact.and_then(|s| s.buyback);
        ui.toggle(self.center, "UnitDead", fact.is_some())?;
        ui.toggle(id, "Dead", fact.is_some())?;
        ui.toggle(id, "ValidUnit", fact.is_some())?;
        ui.toggle(id, "ShowRespawnLabel", fact.is_some())?;
        ui.native_text(
            ui.resolve(id, "RespawnLabel")?,
            fact.map(|s| UiText::Number(i32::from(s.respawn_seconds))),
        )?;
        ui.toggle(id, "BuybackVisible", buyback.is_some())?;
        let action = buyback.and_then(|s| s.action);
        let on_cooldown = buyback.is_some_and(|s| s.cooldown_seconds > 0);
        let not_enough_gold = buyback.is_some_and(|s| s.not_enough_gold);
        ui.toggle(
            id,
            "BuybackDisabled",
            action.is_none() || on_cooldown || not_enough_gold,
        )?;
        ui.toggle(id, "BuybackOnCooldown", on_cooldown)?;
        ui.toggle(id, "BuybackNotEnoughGold", not_enough_gold)?;
        ui.optional(
            id,
            "buyback_cost",
            buyback.map(|s| UiText::Unsigned(s.cost)),
        )?;
        ui.optional(
            id,
            "buyback_cooldown",
            buyback.map(|s| UiText::Clock(i32::from(s.cooldown_seconds))),
        )?;
        command(ui, ui.resolve(id, "BuybackButton")?, action)
    }

    fn end(&self, ui: &mut Ui, fact: Option<GameEnd>) -> Result<(), Error> {
        let id = self.end;
        ui.set_visible(id, fact.is_some())?;
        let continue_action = fact.and_then(|s| s.continue_action);
        let button = ui.resolve(id, "ContinueButton")?;
        command(ui, button, continue_action)?;
        if let Some(state) = fact {
            let radiant = state.winner == Winner::Radiant;
            ui.toggle(id, "RadiantWin", radiant)?;
            ui.toggle(id, "DireWin", !radiant)?;
            ui.toggle(id, "ShowVictory", true)?;
            ui.toggle(id, "ContinueVisible", continue_action.is_some())?;
            ui.toggle(id, "MatchSignoutDelayed", state.signout_delayed)?;
            let title = ui.token(if radiant {
                "dota_game_end_victory_title_radiant"
            } else {
                "dota_game_end_victory_title_dire"
            })?;
            ui.string(id, "victory_title", UiText::Token(title))?;
        }
        Ok(())
    }
}
