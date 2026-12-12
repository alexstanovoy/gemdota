use super::HeroId;
use crate::{
    ActionId, Document, Error, Image, PanelId, Ratio, Stock, Ui, UiText,
    stock::{element, root, widget},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resource {
    pub current: u32,
    pub maximum: u32,
    pub regen_tenths: i32,
}
impl Resource {
    fn share(&self) -> Option<Ratio> {
        Ratio::fraction(self.current, self.maximum)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub strength: i32,
    pub agility: i32,
    pub intelligence: i32,
    pub damage: i32,
    pub armor: i32,
    pub movement: i32,
    pub attack_speed: i32,
    pub physical_resistance: i32,
    pub magic_resistance: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeroStats {
    pub hero: HeroId,
    pub health: Resource,
    pub mana: Resource,
    pub level: u16,
    pub experience: Option<Ratio>,
    pub dead: bool,
    pub stats: Stats,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopPlayer {
    pub hero: Option<HeroId>,
    pub portrait: Option<Image>,
    pub respawn_seconds: Option<u16>,
    pub disconnected: bool,
    pub health: Option<Ratio>,
    pub mana: Option<Ratio>,
    pub action: Option<ActionId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopBar {
    pub game_seconds: Option<i32>,
    pub night: bool,
    pub radiant_score: u16,
    pub dire_score: u16,
    pub radiant: [TopPlayer; 5],
    pub dire: [TopPlayer; 5],
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut top = stock.layout("DOTATopBar")?;
    for team in ["Radiant", "Dire"] {
        let parent = element(root(&mut top)?, &format!("TopBar{team}PlayersContainer"))?;
        for slot in 0..5 {
            parent
                .children
                .push(widget("DOTATopBarPlayer", format!("{team}Player{slot}")));
        }
    }
    doc.register(top)?;
    let mut player = stock.layout("DOTATopBarPlayer")?;
    root(&mut player)?.children.retain(|p| {
        !matches!(
            p.id.as_deref(),
            Some("AbilityDraftHitBox" | "BountyButton" | "Bounties")
        )
    });
    doc.register(player)?;
    doc.register(stock.layout("DOTAXP")?)?;
    doc.register(stock.layout("DOTAStatsRegion")?)?;
    doc.register(stock.layout("DOTAHUDStrAgiInt")?)?;
    doc.register(stock.layout("DOTAHealthMana")?)?;
    doc.register(stock.layout("DOTAInnateDisplay")?)?;
    doc.register(stock.layout("DOTAAghsStatusDisplay")?)?;
    doc.register(stock.layout("DOTAHudTalentDisplay")?)
}

pub(super) struct Status {
    health: PanelId,
    stats: PanelId,
    attrs: PanelId,
    top: PanelId,
    players: Vec<PanelId>,
    previous: Option<TopBar>,
    last_hero: Option<Option<HeroStats>>,
}

impl Status {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let health = ui.named("health_mana")?;
        for (label, token) in [
            ("HealthLabel", "#DOTA_Hud_Health"),
            ("ManaLabel", "#DOTA_Hud_Mana"),
        ] {
            let panel = ui.resolve(health, label)?;
            ui.set_token(panel, Some(ui.token(token)?))?;
        }
        let top = ui.named("topbar")?;
        let players = ui
            .descendants(top)?
            .iter()
            .filter(|p| p.kind == "DOTATopBarPlayer")
            .map(|p| p.id)
            .collect();
        Ok(Self {
            health,
            stats: ui.named("stats")?,
            attrs: ui.named("stragiint")?,
            top,
            players,
            previous: None,
            last_hero: None,
        })
    }

    fn hero(&self, ui: &mut Ui, hero: Option<&HeroStats>) -> Result<(), Error> {
        ui.toggle(self.health, "ValidUnit", hero.is_some())?;
        ui.toggle(self.stats, "ShowDamageArmorMovement", hero.is_some())?;
        ui.set_visible(self.attrs, hero.is_some())?;
        ui.set_visible(ui.named("xp")?, hero.is_some())?;
        let Some(hero) = hero else { return Ok(()) };
        ui.toggle(self.health, "ShowMana", hero.mana.maximum > 0)?;
        ui.toggle(self.health, "Dead", hero.dead)?;
        ui.number(
            ui.resolve(ui.named("xp")?, "LevelLabel")?,
            "level",
            i32::from(hero.level),
        )?;
        ui.set_progress(
            ui.resolve(ui.named("xp")?, "CircularXPProgress")?,
            hero.experience,
        )?;
        for (key, bar, resource) in [
            ("health", "HealthProgress", hero.health),
            ("mana", "ManaProgress", hero.mana),
        ] {
            ui.number(
                self.health,
                key,
                resource
                    .current
                    .try_into()
                    .map_err(|_| Error::Limit("resource value"))?,
            )?;
            ui.number(
                self.health,
                &format!("max_{key}"),
                resource
                    .maximum
                    .try_into()
                    .map_err(|_| Error::Limit("resource maximum"))?,
            )?;
            ui.string(
                self.health,
                &format!("{key}_regen"),
                UiText::RegenTenths(resource.regen_tenths),
            )?;
            ui.set_progress(ui.resolve(self.health, bar)?, resource.share())?;
        }
        let s = hero.stats;
        for (name, value) in [
            ("strength", s.strength),
            ("agility", s.agility),
            ("intelligence", s.intelligence),
        ] {
            ui.string(self.attrs, name, UiText::Number(value))?;
            ui.string(self.attrs, &format!("{name}_total"), UiText::Number(value))?;
        }
        ui.number(self.stats, "damage", s.damage)?;
        ui.number(self.stats, "physical_resistance", s.physical_resistance)?;
        ui.number(self.stats, "base_move_speed", s.movement)?;
        for (key, value) in [
            ("attack_speed", s.attack_speed),
            ("armor", s.armor),
            ("combined_armor", s.armor),
            ("combined_damage", s.damage),
            ("magic_resistance", s.magic_resistance),
        ] {
            ui.string(self.stats, key, UiText::Number(value))?;
        }
        Ok(())
    }

    pub fn bind(
        &mut self,
        ui: &mut Ui,
        hero: Option<&HeroStats>,
        board: &TopBar,
    ) -> Result<(), Error> {
        if self.last_hero.as_ref().map(Option::as_ref) != Some(hero) {
            self.hero(ui, hero)?;
            self.last_hero = Some(hero.cloned());
        }
        let previous = self.previous.as_ref();
        if previous == Some(board) {
            return Ok(());
        }
        if previous.is_none_or(|p| p.night != board.night) {
            ui.toggle(self.top, "DayTime", !board.night)?;
            ui.toggle(self.top, "NightTime", board.night)?;
        }
        ui.number(self.top, "radiant_score", i32::from(board.radiant_score))?;
        ui.number(self.top, "dire_score", i32::from(board.dire_score))?;
        let time = ui.resolve(self.top, "GameTime")?;
        ui.set_visible(time, board.game_seconds.is_some())?;
        if let Some(seconds) = board.game_seconds {
            ui.string(time, "time_of_day", UiText::Clock(seconds))?;
        }
        for ((&id, player), index) in self
            .players
            .iter()
            .zip(board.radiant.iter().chain(&board.dire))
            .zip(0..)
        {
            if previous.is_some_and(|p| p.radiant.iter().chain(&p.dire).nth(index) == Some(player))
            {
                continue;
            }
            let portrait = ui.resolve(id, "HeroImage")?;
            ui.bind_image(portrait, player.portrait.clone())?;
            ui.bind_action(portrait, player.action)?;
            ui.toggle(id, "Dead", player.respawn_seconds.is_some())?;
            ui.toggle(id, "Disconnected", player.disconnected)?;
            ui.number(
                id,
                "respawn_seconds",
                i32::from(player.respawn_seconds.unwrap_or(0)),
            )?;
            ui.set_progress(ui.resolve(id, "HealthBar")?, player.health)?;
            ui.set_progress(ui.resolve(id, "ManaBar")?, player.mana)?;
        }
        self.previous = Some(board.clone());
        Ok(())
    }
}
