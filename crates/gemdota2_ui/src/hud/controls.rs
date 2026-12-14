use crate::{
    ActionId, Document, Error, PanelId, Ratio, Stock, Ui, UiText,
    stock::{element, root, widget},
};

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Courier {
    pub select: Option<ActionId>,
    pub deliver: Option<ActionId>,
    pub burst: Option<CourierAbility>,
    pub shield: Option<CourierAbility>,
    pub items: u16,
    pub respawn_seconds: Option<u16>,
    pub state: CourierState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Buyback {
    pub cost: u32,
    pub cooldown_seconds: u16,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HudControls {
    pub courier: Option<Courier>,
    pub glyph: Option<TeamAbility>,
    pub scan: Option<TeamAbility>,
    pub death: Option<Death>,
    pub end: Option<GameEnd>,
    pub shop: Option<ActionId>,
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    doc.register(stock.layout("DOTACourier")?)?;
    doc.register(stock.layout("DOTAGlyph")?)?;
    doc.register(stock.layout("DOTARadarButton")?)?;
    doc.register(stock.layout("DOTAHUDDeathPanel")?)?;
    element(root(&mut doc.layout)?, "GameEndContainer")?
        .children
        .push(widget("DOTAGameEnd", "GameEnd".into()));
    doc.register(stock.layout("DOTAGameEnd")?)
}

fn command(ui: &mut Ui, id: PanelId, action: Option<ActionId>) -> Result<(), Error> {
    ui.bind_action(id, action)?;
    ui.set_enabled(id, action.is_some())
}

pub(super) struct Controls {
    last: Option<HudControls>,
    center: PanelId,
    courier: PanelId,
    glyph: PanelId,
    scan: PanelId,
    death: PanelId,
    end: PanelId,
    shop: PanelId,
}

impl Controls {
    pub fn new(ui: &Ui) -> Result<Self, Error> {
        let quick = ui.named("quickbuy")?;
        Ok(Self {
            last: None,
            center: ui.named("center_block")?,
            courier: ui.resolve(quick, "courier")?,
            glyph: ui.named("glyph")?,
            scan: ui.named("RadarButton")?,
            death: ui.named("death_panel_buyback")?,
            end: ui.named("GameEnd")?,
            shop: ui.resolve(quick, "ShopButton")?,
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

    pub fn bind(&mut self, ui: &mut Ui, state: HudControls, shop_open: bool) -> Result<(), Error> {
        ui.set_selected(self.shop, shop_open)?;
        if self.last == Some(state) {
            return Ok(());
        }
        self.team(ui, self.glyph, state.glyph)?;
        self.team(ui, self.scan, state.scan)?;
        self.courier(ui, state.courier)?;
        self.death(ui, state.death)?;
        self.end(ui, state.end)?;
        ui.bind_action(self.shop, state.shop)?;
        self.last = Some(state);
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

    fn courier(&self, ui: &mut Ui, fact: Option<Courier>) -> Result<(), Error> {
        let id = self.courier;
        let state = fact.unwrap_or_default();
        ui.toggle(id, "NoCourier", fact.is_none())?;
        ui.toggle(id, "CourierDead", state.respawn_seconds.is_some())?;
        ui.toggle(id, "HasItemsOnCourier", state.items > 0)?;
        ui.toggle(id, "NoItemsOnCourier", state.items == 0)?;
        ui.toggle(
            id,
            "DeliveringToHero",
            state.state == CourierState::DeliveringToHero,
        )?;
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
        ui.number(id, "num_courier_items", i32::from(state.items))?;
        ui.optional(
            id,
            "respawn_time",
            state.respawn_seconds.map(|n| UiText::Clock(i32::from(n))),
        )?;
        command(ui, ui.resolve(id, "SelectCourierButton")?, state.select)?;
        command(ui, ui.resolve(id, "DeliverItemsButton")?, state.deliver)?;
        for (name, key, value) in [
            ("Burst", "burst_cooldown", state.burst),
            ("Shield", "shield_cooldown", state.shield),
        ] {
            ui.toggle(id, &format!("Has{name}Ability"), value.is_some())?;
            ui.toggle(
                id,
                &format!("{name}Ready"),
                value.is_some_and(|a| a.cooldown_seconds == 0),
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
        ui.toggle(id, "BuybackDisabled", action.is_none())?;
        ui.toggle(
            id,
            "BuybackOnCooldown",
            buyback.is_some_and(|s| s.cooldown_seconds > 0),
        )?;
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
