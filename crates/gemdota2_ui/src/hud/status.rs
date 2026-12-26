use super::{HUD_CSS_INCLUDE, HeroId};
use crate::{
    ActionId, Document, Error, Image, PanelId, PanelPlacement, Ratio, Stock, Ui, UiText,
    stock::{element, root, widget},
};
use heatel::panorama::StyleInclude;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resource {
    pub current: u32,
    pub maximum: u32,
    pub regen_tenths: i32,
}
impl Resource {
    pub(super) fn share(&self) -> Option<Ratio> {
        Ratio::fraction(self.current, self.maximum)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimaryAttribute {
    Strength,
    Agility,
    Intelligence,
    Universal,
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
    pub primary: Option<PrimaryAttribute>,
    pub bonus_damage: Option<i32>,
    pub bonus_armor: Option<i32>,
    pub bonus_movement: Option<i32>,
    pub bonus_strength: Option<i32>,
    pub bonus_agility: Option<i32>,
    pub bonus_intelligence: Option<i32>,
}

/// Remaining and maximum capacity of one damage-barrier kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Barrier {
    pub remaining: u32,
    pub maximum: u32,
}

impl Barrier {
    pub(super) fn share(self) -> Option<Ratio> {
        Ratio::fraction(self.remaining, self.maximum)
    }
}

/// Active damage barriers on the inspected unit's HUD health bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Barriers {
    pub all: Option<Barrier>,
    pub physical: Option<Barrier>,
    pub magical: Option<Barrier>,
}

impl Barriers {
    #[must_use]
    pub const fn is_any(self) -> bool {
        self.all.is_some() || self.physical.is_some() || self.magical.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lifetime {
    pub remaining_seconds: u16,
    pub progress: Ratio,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeroStats {
    pub hero: HeroId,
    pub health: Option<Resource>,
    pub mana: Option<Resource>,
    pub barriers: Barriers,
    pub level: u16,
    pub experience: Option<Ratio>,
    pub lifetime: Option<Lifetime>,
    pub dead: bool,
    pub stats: Stats,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuickStats {
    pub kills: u16,
    pub deaths: u16,
    pub assists: u16,
    pub last_hits: u16,
    pub denies: u16,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuffSlot {
    pub icon: Option<Image>,
    pub harmful: bool,
    pub stacks: Option<u32>,
    pub duration: Option<Ratio>,
    pub undispellable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UltStatus {
    #[default]
    Unlearned,
    Ready,
    ReadyNoMana,
    OnCooldown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopPlayer {
    pub hero: Option<HeroId>,
    pub portrait: Option<Image>,
    pub respawn_seconds: Option<u16>,
    pub disconnected: bool,
    pub health: Option<Ratio>,
    pub mana: Option<Ratio>,
    pub enemy: bool,
    pub ult: UltStatus,
    pub buyback_ready: bool,
    pub action: Option<ActionId>,
    pub selected: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TopBar {
    pub game_seconds: Option<i32>,
    pub night: bool,
    pub alt_pressed: bool,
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
            let player = widget("DOTATopBarPlayer", format!("{team}Player{slot}"));
            parent.children.push(player);
        }
    }
    doc.register(top)?;
    let mut top_player = stock.layout("DOTATopBarPlayer")?;
    top_player.styles.push(StyleInclude {
        path: HUD_CSS_INCLUDE.into(),
    });
    doc.register(top_player)?;
    let mut buff_list = stock.layout("DOTABuffList")?;
    let buffs_root = root(&mut buff_list)?;
    if buffs_root.children.is_empty() {
        for slot in 0..16 {
            buffs_root
                .children
                .push(widget("DOTABuff", format!("Buff{slot}")));
        }
    }
    doc.register(buff_list)?;
    doc.register(stock.layout("DOTABuff")?)?;
    Ok(())
}

/// What the stock layout names the three options after.
const OPTION_ORBS: [&str; 3] = ["Quas", "Wex", "Exort"];

/// What the badge of Aghanim's items shows and does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Aghs {
    scepter: bool,
    shard: bool,
    options: [Option<u8>; 2],
    choose: Option<ActionId>,
}

pub(super) struct Status {
    center_block: PanelId,
    xp: PanelId,
    health: PanelId,
    stats: PanelId,
    attrs: PanelId,
    stats_tooltip_region: PanelId,
    top: PanelId,
    portrait: Option<PanelId>,
    unit_name: Option<PanelId>,
    quick_stats: Option<PanelId>,
    /// The badges of Aghanim: the common one, and that of a hero that chooses its upgrades.
    aghs: Vec<PanelId>,
    innate: Option<PanelId>,
    /// What tells of the innate. The panel around it is as high as the whole bar.
    innate_icon: Option<PanelId>,
    buff_panels: Vec<PanelId>,
    debuff_panels: Vec<PanelId>,
    players: Vec<PanelId>,
    previous: Option<TopBar>,
    last_hero: Option<Option<HeroStats>>,
    last_portrait: Option<Image>,
    last_unit_name: Option<Option<UiText>>,
    last_quick_stats: Option<(Option<QuickStats>, bool)>,
    last_hero_class: Option<String>,
    /// The orbs that tell the options of a hero that chooses, in the order of the options.
    aghs_orbs: Vec<PanelId>,
    last_aghs: Option<Aghs>,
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
        let unit_name = ui
            .resolve(center_block, "UnitNameLabel")
            .ok()
            .or_else(|| ui.named("UnitNameLabel").ok());
        let quick_stats = ui.named("quickstats").ok().or_else(|| {
            ui.descendants(ui.root()).ok()?.iter().find_map(|p| {
                matches!(p.kind.as_str(), "DOTAHudQuickStats" | "DOTAQuickStats").then_some(p.id)
            })
        });
        if let Ok(stack) = ui.named("stackable_side_panels") {
            let hide_siblings: Vec<PanelId> = ui
                .descendants(stack)?
                .iter()
                .filter(|p| p.parent == Some(stack) && Some(p.id) != quick_stats)
                // The bodies of a hero stand below the room of a quest, which nobody sees.
                .filter(|p| !matches!(p.kind.as_str(), "DOTAPlusStatus" | "DOTAHeroDisplay"))
                .map(|p| p.id)
                .collect();
            for sib in hide_siblings {
                ui.set_visible(sib, false)?;
            }
            ui.set_visible(stack, quick_stats.is_some())?;
        }
        let named = ui.descendants(center_block)?.iter();
        let aghs = named
            .filter(|p| p.name.as_deref() == Some("AghsStatusContainer"))
            .map(|p| p.id)
            .collect();
        let aghs_orbs = OPTION_ORBS
            .iter()
            .filter_map(|orb| ui.resolve(center_block, &format!("InvokerAghs{orb}")).ok())
            .collect();
        let innate = ui
            .descendants(center_block)?
            .iter()
            .find_map(|p| (p.kind == "DOTAInnateDisplay").then_some(p.id));
        let innate_icon = innate.map(|innate| ui.resolve(innate, "InnateIcon"));
        let innate_icon = innate_icon.transpose()?;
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
            stats_tooltip_region: ui.named("stats_tooltip_region")?,
            top,
            portrait,
            unit_name,
            quick_stats,
            aghs,
            aghs_orbs,
            innate,
            innate_icon,
            buff_panels,
            debuff_panels,
            players,
            previous: None,
            last_hero: None,
            last_portrait: None,
            last_unit_name: None,
            last_quick_stats: None,
            last_hero_class: None,
            last_aghs: None,
            last_has_innate: None,
            last_buffs: Vec::new(),
        })
    }

    fn bind_aghs(&mut self, ui: &mut Ui, state: Aghs) -> Result<(), Error> {
        if self.last_aghs == Some(state) {
            return Ok(());
        }
        let Aghs {
            scepter,
            shard,
            options: [scepter_option, shard_option],
            choose,
        } = state;
        let chosen = |choice: Option<u8>, option: usize| choice.map(usize::from) == Some(option);
        for &badge in &self.aghs {
            ui.bind_action(badge, choose)?;
            ui.toggle(badge, "HasScepter", scepter)?;
            ui.toggle(badge, "HasShard", shard)?;
            for (orb, option) in OPTION_ORBS.iter().zip(1..) {
                let scepter = scepter && chosen(scepter_option, option);
                ui.toggle(badge, &format!("Scepter{orb}"), scepter)?;
                let shard = shard && chosen(shard_option, option);
                ui.toggle(badge, &format!("Shard{orb}"), shard)?;
            }
        }
        for (&orb, option) in self.aghs_orbs.iter().zip(1..) {
            ui.toggle(orb, "HasScepter", scepter && chosen(scepter_option, option))?;
            ui.toggle(orb, "HasShard", shard && chosen(shard_option, option))?;
        }
        self.last_aghs = Some(state);
        Ok(())
    }

    pub fn top_players(&self) -> &[PanelId] {
        &self.players
    }
    pub fn aghs_panels(&self) -> &[PanelId] {
        &self.aghs
    }
    pub fn innate_icon(&self) -> Option<PanelId> {
        self.innate_icon
    }
    pub fn portrait_panel(&self) -> Option<PanelId> {
        self.portrait
    }
    pub fn stats_tooltip_panel(&self) -> PanelId {
        self.stats_tooltip_region
    }
    pub fn buff_panels(&self) -> &[PanelId] {
        &self.buff_panels
    }
    pub fn debuff_panels(&self) -> &[PanelId] {
        &self.debuff_panels
    }

    fn hero(&self, ui: &mut Ui, hero: Option<&HeroStats>) -> Result<(), Error> {
        let has_body = hero.is_some_and(|h| h.health.is_some());
        ui.toggle(self.health, "ValidUnit", has_body)?;
        ui.toggle(self.stats, "ShowDamageArmorMovement", has_body)?;
        let has_attributes = has_body && hero.is_some_and(|h| h.stats.primary.is_some());
        ui.toggle(self.attrs, "ShowStrAgiInt", has_attributes)?;
        ui.set_visible(self.attrs, has_attributes)?;
        ui.set_visible(self.xp, hero.is_some())?;
        let lifetime = hero.and_then(|h| h.lifetime);
        let show_xp = hero.is_some_and(|h| h.experience.is_some());
        ui.toggle(self.xp, "ShowXPBar", show_xp)?;
        ui.toggle(self.xp, "ShowLifetimeBar", lifetime.is_some())?;
        if let Ok(bar) = ui.resolve(self.xp, "LifetimeProgress") {
            ui.set_progress(bar, lifetime.map(|l| l.progress))?;
        }
        if let Ok(label) = ui.resolve(self.xp, "LifetimeLabel") {
            ui.set_synth_native_text(
                label,
                lifetime.map(|l| UiText::Clock(i32::from(l.remaining_seconds))),
            )?;
        }
        let Some(hero) = hero else {
            for class in [
                "AnyBarrier",
                "AllBarrier",
                "PhysicalBarrier",
                "MagicBarrier",
            ] {
                ui.toggle(self.health, class, false)?;
            }
            return Ok(());
        };
        ui.toggle(
            self.health,
            "ShowMana",
            hero.mana.is_some_and(|m| m.maximum > 0),
        )?;
        ui.toggle(self.health, "Dead", hero.dead)?;
        self.bind_barriers(ui, hero.barriers)?;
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
            ("health", "HealthProgress", hero.health.unwrap_or_default()),
            ("mana", "ManaProgress", hero.mana.unwrap_or_default()),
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
        ui.toggle(
            self.attrs,
            "HighlightStrength",
            s.primary == Some(PrimaryAttribute::Strength),
        )?;
        ui.toggle(
            self.attrs,
            "HighlightAgility",
            s.primary == Some(PrimaryAttribute::Agility),
        )?;
        ui.toggle(
            self.attrs,
            "HighlightIntelligence",
            s.primary == Some(PrimaryAttribute::Intelligence),
        )?;
        for (name, label_id, value, bonus) in [
            (
                "strength",
                "StrengthModifierLabel",
                s.strength,
                s.bonus_strength,
            ),
            (
                "agility",
                "AgilityModifierLabel",
                s.agility,
                s.bonus_agility,
            ),
            (
                "intelligence",
                "IntelligenceModifierLabel",
                s.intelligence,
                s.bonus_intelligence,
            ),
        ] {
            ui.string(self.attrs, name, UiText::Number(value))?;
            ui.string(self.attrs, &format!("{name}_total"), UiText::Number(value))?;
            let shown_bonus = bonus.filter(|&b| b != 0);
            ui.optional(
                self.attrs,
                &format!("{name}_bonus"),
                shown_bonus.map(UiText::Signed),
            )?;
            let mod_lbl = ui.resolve(self.attrs, label_id)?;
            ui.toggle(mod_lbl, "StatPositive", shown_bonus.is_some_and(|b| b > 0))?;
            ui.toggle(mod_lbl, "StatNegative", shown_bonus.is_some_and(|b| b < 0))?;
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
        for (var_key, label_id, bonus) in [
            ("bonus_damage", "DamageLabelModifier", s.bonus_damage),
            ("bonus_armor", "ArmorModifierLabel", s.bonus_armor),
            (
                "bonus_move_speed",
                "MoveSpeedModifierLabel",
                s.bonus_movement,
            ),
        ] {
            let shown_bonus = bonus.filter(|&b| b != 0);
            ui.optional(self.stats, var_key, shown_bonus.map(UiText::Signed))?;
            let mod_lbl = ui.resolve(self.stats, label_id)?;
            ui.toggle(mod_lbl, "StatPositive", shown_bonus.is_some_and(|b| b > 0))?;
            ui.toggle(mod_lbl, "StatNegative", shown_bonus.is_some_and(|b| b < 0))?;
        }
        Ok(())
    }

    fn bind_barriers(&self, ui: &mut Ui, barriers: Barriers) -> Result<(), Error> {
        ui.toggle(self.health, "AnyBarrier", barriers.is_any())?;
        let total_max = [barriers.all, barriers.physical, barriers.magical]
            .into_iter()
            .flatten()
            .fold(0u32, |sum, b| sum.saturating_add(b.maximum.max(1)));
        for (barrier, class, container, progress, var) in [
            (
                barriers.all,
                "AllBarrier",
                "AllBarrierContainer",
                "AllBarrierProgress",
                "all_barrier",
            ),
            (
                barriers.physical,
                "PhysicalBarrier",
                "PhysicalBarrierContainer",
                "PhysicalBarrierProgress",
                "physical_barrier",
            ),
            (
                barriers.magical,
                "MagicBarrier",
                "MagicBarrierContainer",
                "MagicBarrierProgress",
                "magic_barrier",
            ),
        ] {
            ui.toggle(self.health, class, barrier.is_some())?;
            let Some(b) = barrier else {
                continue;
            };
            let amount = i32::try_from(b.remaining).unwrap_or(i32::MAX);
            ui.number(self.health, var, amount)?;
            ui.set_progress(ui.resolve(self.health, progress)?, b.share())?;
            let weight = Ratio::fraction(b.maximum.max(1), total_max.max(1)).unwrap_or(Ratio::ONE);
            ui.set_panel_placement(
                ui.resolve(self.health, container)?,
                PanelPlacement {
                    width_fill: Some(weight),
                    ..PanelPlacement::default()
                },
            )?;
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
                        ui.set_countdown_progress(ring, buff.duration)?;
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
        if let Some(label_id) = self.unit_name
            && self.last_unit_name.as_ref() != Some(&facts.unit_name)
        {
            ui.set_synth_native_text(label_id, facts.unit_name.clone())?;
            ui.set_visible(label_id, facts.unit_name.is_some())?;
            self.last_unit_name = Some(facts.unit_name.clone());
        }
        if let Some(qs_id) = self.quick_stats {
            let key = (facts.quick_stats, facts.shop.open);
            if self.last_quick_stats != Some(key) {
                let show = facts.quick_stats.is_some() && !facts.shop.open;
                ui.set_visible(qs_id, show)?;
                ui.toggle(qs_id, "Hidden", !show)?;
                if let Some(qs) = facts.quick_stats {
                    for (name, val) in [
                        ("kills", i32::from(qs.kills)),
                        ("deaths", i32::from(qs.deaths)),
                        ("assists", i32::from(qs.assists)),
                        ("last_hits", i32::from(qs.last_hits)),
                        ("denies", i32::from(qs.denies)),
                    ] {
                        ui.number(qs_id, name, val)?;
                    }
                }
                self.last_quick_stats = Some(key);
            }
        }
        ui.toggle(
            self.center_block,
            "NonHero",
            facts.hero.is_some() && facts.is_no_hero,
        )?;
        if self.last_hero_class.as_deref() != hero_class {
            let old = self.last_hero_class.take();
            for (name, on) in [(old.as_deref(), false), (hero_class, true)] {
                let Some(class) = name.and_then(|name| ui.class(name).ok()) else {
                    continue;
                };
                for &panel in [self.center_block].iter().chain(&self.aghs) {
                    ui.set_class(panel, &class, on)?;
                }
            }
            self.last_hero_class = hero_class.map(str::to_owned);
        }
        let aghs = Aghs {
            scepter,
            shard,
            options: facts.upgrade_options,
            choose: facts.choose_upgrade,
        };
        self.bind_aghs(ui, aghs)?;
        let has_innate = facts.has_innate.unwrap_or(facts.hero.is_some());
        if let Some(innate_id) = self.innate
            && self.last_has_innate != Some(has_innate)
        {
            ui.toggle(innate_id, "HasNothing", !has_innate)?;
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
        if previous.is_none_or(|p| p.alt_pressed != board.alt_pressed) {
            ui.toggle(ui.root(), "AltPressed", board.alt_pressed)?;
            if let Ok(death_panel) = ui.named("death_panel_buyback") {
                ui.toggle(death_panel, "AltPressed", board.alt_pressed)?;
            }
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
            // A place that nobody has is white.
            let colour = format!("PlayerColor{index}");
            ui.toggle(id, &colour, player.hero.is_some())?;
            let portrait = ui.resolve(id, "HeroImage")?;
            ui.bind_image(portrait, player.portrait.clone())?;
            ui.bind_action(portrait, player.action)?;
            ui.set_selected(id, player.selected)?;
            ui.set_selected(portrait, player.selected)?;
            ui.toggle(id, "Dead", player.respawn_seconds.is_some())?;
            ui.toggle(id, "Disconnected", player.disconnected)?;
            ui.toggle(id, "EnemyTeam", player.enemy)?;
            ui.number(
                id,
                "respawn_seconds",
                i32::from(player.respawn_seconds.unwrap_or(0)),
            )?;
            let health_bar = ui.resolve(id, "HealthBar")?;
            ui.set_progress(health_bar, player.health)?;
            ui.set_visible(health_bar, player.hero.is_some() && player.health.is_some())?;
            let mana_bar = ui.resolve(id, "ManaBar")?;
            ui.set_progress(mana_bar, player.mana)?;
            ui.set_visible(mana_bar, player.hero.is_some() && player.mana.is_some())?;
            if let Ok(ult_panel) = ui.resolve(id, "TopBarUltIndicator") {
                let show_ult = !player.enemy && player.ult != UltStatus::Unlearned;
                ui.toggle(ult_panel, "UltLearned", show_ult)?;
                ui.toggle(
                    ult_panel,
                    "UltReady",
                    show_ult && player.ult == UltStatus::Ready,
                )?;
                ui.toggle(
                    ult_panel,
                    "UltReadyNoMana",
                    show_ult && player.ult == UltStatus::ReadyNoMana,
                )?;
                ui.toggle(
                    ult_panel,
                    "UltOnCooldown",
                    show_ult && player.ult == UltStatus::OnCooldown,
                )?;
            }
            if let Ok(respawn_container) = ui.resolve(id, "RespawnContainer") {
                ui.toggle(
                    respawn_container,
                    "BuybackReady",
                    !player.enemy && player.buyback_ready,
                )?;
            }
        }
        self.previous = Some(board.clone());
        Ok(())
    }
}
