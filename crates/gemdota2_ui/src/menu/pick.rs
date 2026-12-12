use super::{Controls, keep, remove};
use crate::{
    Document, Error, Image, LocKey, PanelId, Stock, Target, Ui, UiText, UiTime, Work,
    hud::HeroId,
    stock::{element, root},
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attribute {
    Strength,
    Agility,
    Intelligence,
    Universal,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hero {
    pub id: HeroId,
    pub attribute: Attribute,
    pub name: LocKey,
    pub portrait: Option<Image>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Availability {
    Available,
    Picked,
    Banned,
    Unavailable,
}

pub struct PickView<'a> {
    /// One fact per hero in the mounted catalog's order.
    pub availability: &'a [Availability],
    pub inspected: Option<HeroId>,
    pub can_lock: bool,
    pub locked: bool,
    pub remaining_seconds: u32,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickAction {
    Inspect(HeroId),
    LockIn(HeroId),
    Settings,
    Dashboard,
}

pub struct HeroPick {
    pub ui: Ui,
    cards: Vec<(HeroId, LocKey, PanelId)>,
    controls: Controls<PickAction>,
    button: PanelId,
    clock: PanelId,
    revision: Option<u64>,
}

fn grid(stock: &mut Stock<'_>, heroes: &[Hero]) -> Result<heatel::panorama::Layout, Error> {
    let mut layout = stock.layout("DOTAHeroGridNew")?;
    let snippet = |name: &str| {
        layout
            .snippets
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.panel.clone())
            .ok_or_else(|| Error::MissingSnippet(name.into()))
    };
    let template = snippet("HeroCategory")?;
    let mut card = snippet("HeroCard")?;
    remove(
        &mut card,
        &[
            "MonsterHunterHeroAtlasProgressionOverlay",
            "MonsterHunterHeroAtlasProgressionCheck",
            "BottomRightIcons",
            "NewHeroOverlay",
            "PlaytestHeroOverlay",
            "HeroBadgeStatus",
            "AssignedStickerContainer",
        ],
    );
    let panel = root(&mut layout)?;
    panel
        .classes
        .extend(["ConfigType_Preset", "ConfigPreset_Attributes"].map(String::from));
    keep(panel, &["MainContents"]);
    keep(element(panel, "MainContents")?, &["GridCategories"]);
    let categories = element(panel, "GridCategories")?;
    let mut seen = BTreeSet::new();
    for (kind, name, icon) in [
        (Attribute::Strength, "Strength", "StrengthIcon"),
        (Attribute::Agility, "Agility", "AgilityIcon"),
        (Attribute::Intelligence, "Intelligence", "IntelligenceIcon"),
        (Attribute::Universal, "All", "BalanceIcon"),
    ] {
        let mut group = template.clone();
        group.id = Some(format!("Category{name}"));
        group
            .classes
            .extend(["HasCategoryIcon".into(), icon.into()]);
        let children = &mut element(&mut group, "HeroList")?.children;
        for hero in heroes.iter().filter(|hero| hero.attribute == kind) {
            if !seen.insert(hero.id) {
                return Err(Error::InvalidBinding("duplicate hero"));
            }
            let mut instance = card.clone();
            instance.id = Some(format!("Card{}", hero.id.get()));
            children.push(instance);
        }
        categories.children.push(group);
    }
    Ok(layout)
}

impl HeroPick {
    pub fn mount(mut stock: Stock<'_>, heroes: &[Hero]) -> Result<Self, Error> {
        let mut layout = stock.layout("DOTAHudPreGame")?;
        let tree = root(&mut layout)?;
        tree.classes.retain(|s| s != "Hidden");
        tree.classes
            .push("DOTA_GAMERULES_STATE_HERO_SELECTION".into());
        keep(
            tree,
            &[
                "PreGameBackgroundImage",
                "PregameBGStatic",
                "PregameBG",
                "MainContents",
                "Header",
                "DashboardButton",
                "SettingsRebornButton",
            ],
        );
        keep(element(tree, "MainContents")?, &["ScreenContainer"]);
        keep(element(tree, "ScreenContainer")?, &["HeroPickScreen"]);
        keep(
            element(tree, "HeroPickScreenContents")?,
            &["MainHeroPickScreenContents"],
        );
        keep(element(tree, "HeroPickControls")?, &["LockInButton"]);
        remove(
            tree,
            &[
                "CaptainsModePicksBans",
                "AlreadyBanned",
                "BanButton",
                "HitBlocker",
            ],
        );
        let mut document = Document::from(layout);
        document.register(grid(&mut stock, heroes)?)?;
        document.register(stock.layout("DOTAHeroInspect")?)?;
        let mut ui = stock.mount(document)?;
        let button = ui.named("LockInButton")?;
        let clock = ui.named("ClockLabel")?;
        ui.set_token(
            ui.named("HeroSelectionText")?,
            Some(ui.token("DOTA_Hero_Selection_ChooseHero")?),
        )?;
        for category in ["Strength", "Agility", "Intelligence", "All"] {
            let id = ui.named(&format!("Category{category}"))?;
            let name = ui.token(&format!(
                "DOTA_HeroSelectorCategory_PrimaryAttribute_{category}"
            ))?;
            ui.string(id, "hero_category_name", UiText::Token(name))?;
        }
        let mut controls = Controls::new();
        let mut cards = Vec::with_capacity(heroes.len());
        for hero in heroes {
            let card = ui.named(&format!("Card{}", hero.id.get()))?;
            ui.bind_image(ui.resolve(card, "HeroImage")?, hero.portrait.clone())?;
            controls.bind(&mut ui, card, PickAction::Inspect(hero.id), 0)?;
            cards.push((hero.id, hero.name.clone(), card));
        }
        for (name, action) in [
            ("SettingsRebornButton", PickAction::Settings),
            ("DashboardButton", PickAction::Dashboard),
        ] {
            let panel = ui.named(name)?;
            controls.bind(&mut ui, panel, action, 0)?;
        }
        ui.set_enabled(button, false)?;
        ui.flush();
        Ok(Self {
            ui,
            button,
            clock,
            cards,
            controls,
            revision: None,
        })
    }

    pub fn action(&self, target: Target) -> Option<PickAction> {
        self.controls.resolve(&self.ui, target)
    }
    pub fn card(&self, hero: HeroId) -> Option<PanelId> {
        self.cards.iter().find(|c| c.0 == hero).map(|c| c.2)
    }

    pub fn bind(&mut self, at: UiTime, state: PickView<'_>) -> Result<Work, Error> {
        if at < self.ui.time() {
            return Err(Error::TimeRegression);
        }
        if state.availability.len() != self.cards.len() {
            return Err(Error::InvalidBinding("incomplete hero availability"));
        }
        let selected = self.cards.iter().find(|c| Some(c.0) == state.inspected);
        if selected.is_none() && (state.inspected.is_some() || state.can_lock) {
            return Err(Error::InvalidBinding("invalid inspected hero"));
        }
        let ui = &mut self.ui;
        if self.revision != Some(state.revision) {
            for ((id, _, panel), &fact) in self.cards.iter().zip(state.availability) {
                ui.toggle(*panel, "Banned", fact == Availability::Banned)?;
                ui.toggle(*panel, "AlreadyPicked", fact == Availability::Picked)?;
                ui.toggle(*panel, "Unavailable", fact == Availability::Unavailable)?;
                ui.set_selected(*panel, Some(*id) == state.inspected)?;
                ui.set_enabled(*panel, fact == Availability::Available)?;
            }
            for (name, active) in [
                ("LocalPlayerInControl", !state.locked),
                ("InspectingHero", selected.is_some()),
                ("InspectedHeroAvailableToPick", state.can_lock),
                ("HasSelectedHero", state.locked),
            ] {
                ui.toggle(ui.root(), name, active)?;
            }
            ui.toggle(
                ui.named("HeroInspect")?,
                "NoHeroesSelected",
                selected.is_none(),
            )?;
            ui.set_enabled(self.button, state.can_lock && !state.locked)?;
            if let Some((id, name, _)) = selected {
                ui.string(ui.root(), "inspect_hero_id", UiText::Token(name.clone()))?;
                self.controls
                    .bind(ui, self.button, PickAction::LockIn(*id), state.revision)?;
            } else {
                ui.bind_action(self.button, None)?;
            }
            self.revision = Some(state.revision);
        }
        ui.native_text(self.clock, Some(UiText::Unsigned(state.remaining_seconds)))?;
        ui.present(at)
    }
}
