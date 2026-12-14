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
pub struct BuffSlot {
    pub icon: Option<Image>,
    pub harmful: bool,
    pub stacks: Option<u32>,
    pub duration: Option<Ratio>,
    pub undispellable: bool,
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
    pub selected: bool,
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
    doc.register(stock.layout("DOTAInnateIcon")?)?;
    doc.register(stock.layout("DOTAFacetIcon")?)?;
    doc.register(stock.layout("DOTAAghsStatusDisplay")?)?;
    doc.register(stock.layout("DOTAHudTalentDisplay")?)?;
    if let Ok(portrait) = stock.layout("DOTAPortrait") {
        doc.register(portrait)?;
    }
    if let Ok(list) = stock.layout("DOTABuffList") {
        doc.register(list)?;
    }
    if let Ok(buff) = stock.layout("DOTABuff") {
        doc.register(buff)?;
    }
    Ok(())
}

pub(super) struct Status {
    center_block: PanelId,
    xp: PanelId,
    health: PanelId,
    stats: PanelId,
    attrs: PanelId,
    top: PanelId,
    portrait: Option<PanelId>,
    aghs: Option<PanelId>,
    aghs_shard: Option<PanelId>,
    innate: Option<PanelId>,
    buff_panels: Vec<PanelId>,
    debuff_panels: Vec<PanelId>,
    players: Vec<PanelId>,
    previous: Option<TopBar>,
    last_hero: Option<Option<HeroStats>>,
    last_portrait: Option<Image>,
    last_hero_class: Option<String>,
    last_aghs: Option<(bool, bool)>,
    last_has_innate: Option<bool>,
    last_buffs: Vec<BuffSlot>,
}

impl Status {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let center_block = ui.named("center_block")?;
        let xp = ui.named("xp")?;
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
        let portrait = ui.resolve(center_block, "portraitHUD").ok();
        let invoker_aghs = ui.resolve(center_block, "InvokerAghsStatusContainer").ok();
        let aghs = ui.descendants(center_block)?.iter().find_map(|p| {
            (p.name.as_deref() == Some("AghsStatusContainer") && p.parent != invoker_aghs)
                .then_some(p.id)
        });
        let aghs_shard = aghs.and_then(|id| ui.resolve(id, "AghsStatusShard").ok());
        let innate = ui
            .descendants(center_block)?
            .iter()
            .find_map(|p| (p.kind == "DOTAInnateDisplay").then_some(p.id));
        let mut collect_buffs = |list_name: &str| -> Result<Vec<PanelId>, Error> {
            let Ok(list_id) = ui.named(list_name) else {
                return Ok(Vec::new());
            };
            let ids: Vec<PanelId> = ui
                .descendants(list_id)?
                .iter()
                .filter(|p| p.kind == "DOTABuff")
                .map(|p| p.id)
                .collect();
            for &id in &ids {
                ui.set_visible(id, false)?;
            }
            Ok(ids)
        };
        let buff_panels = collect_buffs("buffs")?;
        let debuff_panels = collect_buffs("debuffs")?;
        Ok(Self {
            center_block,
            xp,
            health,
            stats: ui.named("stats")?,
            attrs: ui.named("stragiint")?,
            top,
            portrait,
            aghs,
            aghs_shard,
            innate,
            buff_panels,
            debuff_panels,
            players,
            previous: None,
            last_hero: None,
            last_portrait: None,
            last_hero_class: None,
            last_aghs: None,
            last_has_innate: None,
            last_buffs: Vec::new(),
        })
    }

    pub fn top_players(&self) -> &[PanelId] {
        &self.players
    }
    pub fn aghs_panel(&self) -> Option<PanelId> {
        self.aghs
    }
    pub fn aghs_shard_panel(&self) -> Option<PanelId> {
        self.aghs_shard
    }
    pub fn innate_panel(&self) -> Option<PanelId> {
        self.innate
    }
    pub fn portrait_panel(&self) -> Option<PanelId> {
        self.portrait
    }
    pub fn buff_panels(&self) -> &[PanelId] {
        &self.buff_panels
    }
    pub fn debuff_panels(&self) -> &[PanelId] {
        &self.debuff_panels
    }

    fn hero(&self, ui: &mut Ui, hero: Option<&HeroStats>) -> Result<(), Error> {
        ui.toggle(self.health, "ValidUnit", hero.is_some())?;
        ui.toggle(self.stats, "ShowDamageArmorMovement", hero.is_some())?;
        ui.set_visible(self.attrs, hero.is_some())?;
        ui.set_visible(self.xp, hero.is_some())?;
        let show_xp = hero.is_some_and(|h| h.experience.is_some());
        ui.toggle(self.xp, "ShowXPBar", show_xp)?;
        let Some(hero) = hero else { return Ok(()) };
        ui.toggle(self.health, "ShowMana", hero.mana.maximum > 0)?;
        ui.toggle(self.health, "Dead", hero.dead)?;
        ui.number(
            ui.resolve(self.xp, "LevelLabel")?,
            "level",
            i32::from(hero.level),
        )?;
        ui.set_progress(ui.resolve(self.xp, "CircularXPProgress")?, hero.experience)?;
        if let Ok(blur_ring) = ui.resolve(self.xp, "CircularXPProgressBlur") {
            ui.set_progress(blur_ring, hero.experience)?;
        }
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

    fn bind_buffs(&mut self, ui: &mut Ui, buffs: &[BuffSlot]) -> Result<(), Error> {
        if self.last_buffs == buffs {
            return Ok(());
        }
        for (panels, harmful) in [(&self.buff_panels, false), (&self.debuff_panels, true)] {
            let mut entries = buffs.iter().filter(|b| b.harmful == harmful);
            for &id in panels {
                if let Some(buff) = entries.next() {
                    ui.set_visible(id, true)?;
                    ui.toggle(id, "Hidden", false)?;
                    ui.toggle(id, "is_debuff", harmful)?;
                    ui.toggle(id, "has_stacks", buff.stacks.is_some())?;
                    ui.toggle(id, "is_undispellable", buff.undispellable)?;
                    if let Ok(img) = ui.resolve(id, "BuffImage") {
                        ui.bind_image(img, buff.icon.clone())?;
                    }
                    if let Ok(ring) = ui.resolve(id, "CircularDuration") {
                        ui.set_progress(ring, buff.duration)?;
                    }
                    if let Some(stacks) = buff.stacks {
                        ui.number(id, "stack_count", stacks as i32)?;
                    }
                } else {
                    ui.set_visible(id, false)?;
                }
            }
        }
        self.last_buffs.clear();
        self.last_buffs.extend_from_slice(buffs);
        Ok(())
    }

    pub fn bind(&mut self, ui: &mut Ui, facts: &super::HudFacts<'_>) -> Result<(), Error> {
        let hero = facts.hero.as_ref();
        let portrait = facts.portrait.as_ref();
        let hero_class = facts.hero_class;
        let scepter = facts.scepter;
        let shard = facts.shard;
        let buffs = facts.buffs;
        let board = &facts.top;
        if self.last_hero.as_ref().map(Option::as_ref) != Some(hero) {
            self.hero(ui, hero)?;
            self.last_hero = Some(hero.cloned());
        }
        if let Some(pid) = self.portrait
            && self.last_portrait.as_ref() != portrait
        {
            ui.bind_image(pid, portrait.cloned())?;
            self.last_portrait = portrait.cloned();
        }
        if self.last_hero_class.as_deref() != hero_class {
            if let Some(old) = self.last_hero_class.take()
                && let Ok(cls) = ui.class(&old)
            {
                ui.set_class(self.center_block, &cls, false)?;
            }
            if let Some(new) = hero_class {
                if let Ok(cls) = ui.class(new) {
                    ui.set_class(self.center_block, &cls, true)?;
                }
                self.last_hero_class = Some(new.to_owned());
            }
        }
        if let Some(aghs_id) = self.aghs
            && self.last_aghs != Some((scepter, shard))
        {
            ui.toggle(aghs_id, "HasScepter", scepter)?;
            ui.toggle(aghs_id, "HasShard", shard)?;
            self.last_aghs = Some((scepter, shard));
        }
        let has_innate = facts.has_innate.unwrap_or(facts.hero.is_some());
        if let Some(innate_id) = self.innate
            && self.last_has_innate != Some(has_innate)
        {
            if let Err(err) = ui.toggle(innate_id, "HasNothing", !has_innate)
                && !matches!(err, Error::UnknownClass(_))
            {
                return Err(err);
            }
            self.last_has_innate = Some(has_innate);
        }
        self.bind_buffs(ui, buffs)?;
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
            ui.set_selected(id, player.selected)?;
            ui.set_selected(portrait, player.selected)?;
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
