//! What the items of Aghanim do for a hero, as its badge and the shop tell it.
use super::tooltip::format_special_attributes;
use crate::{Error, Image, LocKey, PanelId, SpecialValue, Ui, UiText, stock::root};
use heatel::panorama::{Layout, Panel};

/// How many upgrades one option may list. No hero of 7029 has more.
pub const MAX_UPGRADES: usize = 3;
/// How many options a hero may choose from.
pub const MAX_OPTIONS: usize = 3;

pub(super) const STATUS_TAG: &str = "DOTATooltipAghsStatus";
/// The stock style lights the icons of what a hero has by this name.
pub(super) const STATUS_WINDOW: &str = "DOTAHUDAghsStatusTooltip";

const SECTIONS: [(&str, &str); 2] = [
    ("HasScepter", "AghsScepterContainer"),
    ("HasShard", "AghsShardContainer"),
];

/// An ability that an item changes, or gives to its hero.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upgrade {
    pub icon: Option<Image>,
    pub name: LocKey,
    pub description: LocKey,
    pub level: Option<u16>,
    /// What the description names.
    pub specials: Vec<SpecialValue>,
    /// What is listed under it.
    pub listed: Vec<SpecialValue>,
    /// Whether the hero has the ability by the item alone.
    pub granted: bool,
    pub mana: Vec<u16>,
    pub cooldown_tenths: Vec<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Open,
    Chosen,
    Declined,
}

/// One set of upgrades. A hero without a choice has a single one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradeSet {
    pub choice: Option<Choice>,
    pub upgrades: Vec<Upgrade>,
}

/// What one of the items does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AghanimItem {
    pub owned: bool,
    pub sets: Vec<UpgradeSet>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AghanimStatus {
    pub scepter: AghanimItem,
    pub shard: AghanimItem,
}

pub(super) fn snippet(layout: &Layout, name: &str) -> Result<Panel, Error> {
    let found = layout.snippets.iter().find(|snippet| snippet.name == name);
    found
        .map(|snippet| snippet.panel.clone())
        .ok_or_else(|| Error::MissingLayout(name.into()))
}

/// Gives the labels of a stock snippet names of their own to bind them by.
fn name_labels(panel: &mut Panel) {
    for (class, name) in [
        ("AbilityName", "UpgradeName"),
        ("TypeTitle", "UpgradeKind"),
        ("AbilityDescription", "UpgradeDescription"),
        ("AbilitySpecialKeys", "UpgradeValues"),
        ("ManaCost", "UpgradeManaCost"),
        ("Cooldown", "UpgradeCooldown"),
    ] {
        if panel.kind == "Label" && panel.classes.iter().any(|held| held == class) {
            panel.id = Some(name.into());
        }
    }
    panel.children.iter_mut().for_each(name_labels);
}

/// Gives every description its rows, which show what is bound to them.
pub(super) fn add_rows(aghs: &mut Layout) -> Result<(), Error> {
    let mut children = Vec::new();
    for index in 0..MAX_UPGRADES {
        let mut row = snippet(aghs, "AghsScepterNewAbilitySnippet")?;
        row.id = Some(format!("Upgrade{index}"));
        name_labels(&mut row);
        children.push(row);
    }
    children.push(snippet(aghs, "NoUpgradeSnippet")?);
    let mut choice = snippet(aghs, "ChoiceLabel")?;
    choice.id = Some("Choice".into());
    children.push(choice);
    root(aghs)?.children.extend(children);
    Ok(())
}

/// Tells the upgrades in the rows of `parent`, which says whether they are one of several options.
pub(super) fn bind_rows(
    ui: &mut Ui,
    parent: PanelId,
    upgrades: &[Upgrade],
    is_option: bool,
) -> Result<(), Error> {
    ui.set_visible(ui.resolve(parent, "Choice")?, is_option)?;
    for index in 0..MAX_UPGRADES {
        let row = ui.resolve(parent, &format!("Upgrade{index}"))?;
        let upgrade = upgrades.get(index);
        ui.set_visible(row, upgrade.is_some())?;
        let Some(upgrade) = upgrade else { continue };
        ui.toggle(row, "GrantedAbility", upgrade.granted)?;
        let icon = ui.resolve(row, "ScepterAbilityImage")?;
        ui.bind_image(icon, upgrade.icon.clone())?;
        let kind = ui.token(if upgrade.granted {
            "DOTA_AbilityTooltip_Aghs_New_Ability"
        } else {
            "DOTA_AbilityTooltip_Upgrade"
        })?;
        ui.set_specials(row, upgrade.level, upgrade.specials.clone())?;
        for (label, token) in [
            ("UpgradeName", &upgrade.name),
            ("UpgradeKind", &kind),
            ("UpgradeDescription", &upgrade.description),
        ] {
            ui.set_token(ui.resolve(row, label)?, Some(token.clone()))?;
        }
        let (_, listed) = format_special_attributes(
            &ui.locale,
            upgrade.name.as_str(),
            upgrade.level,
            &upgrade.listed,
        );
        ui.toggle(row, "HasAbilitySpecialKeys", !listed.is_empty())?;
        let values = ui.resolve(row, "UpgradeValues")?;
        ui.set_rich_html(values, (!listed.is_empty()).then_some(listed.as_str()))?;
        costs(ui, row, upgrade)?;
    }
    Ok(())
}

/// Tells one of several options, counted from zero, with its number.
pub(super) fn bind_option(
    ui: &mut Ui,
    parent: PanelId,
    option: usize,
    upgrades: &[Upgrade],
) -> Result<(), Error> {
    bind_rows(ui, parent, upgrades, true)?;
    mark_option(ui, parent, option, true)?;
    ui.number(parent, "option_index", option as i32 + 1)
}

fn mark_option(ui: &mut Ui, parent: PanelId, option: usize, is_one: bool) -> Result<(), Error> {
    ui.toggle(parent, "MultipleOptions", is_one)?;
    ui.toggle(parent, &format!("Option{}", option + 1), is_one)
}

fn costs(ui: &mut Ui, row: PanelId, upgrade: &Upgrade) -> Result<(), Error> {
    let mana = (!upgrade.mana.is_empty()).then(|| UiText::Levels(upgrade.mana.clone().into()));
    let cooldown = (!upgrade.cooldown_tenths.is_empty())
        .then(|| UiText::TenthsLevels(upgrade.cooldown_tenths.clone().into()));
    let costs = ui.resolve(row, "AbilityCosts")?;
    ui.set_visible(costs, mana.is_some() || cooldown.is_some())?;
    for (label, field, cost) in [
        ("UpgradeManaCost", "manacost", mana),
        ("UpgradeCooldown", "cooldown", cooldown),
    ] {
        let label = ui.resolve(row, label)?;
        ui.set_visible(label, cost.is_some())?;
        ui.optional(label, field, cost)?;
    }
    Ok(())
}

pub(super) fn bind(ui: &mut Ui, window: PanelId, status: &AghanimStatus) -> Result<(), Error> {
    for ((owned, container), item) in SECTIONS.into_iter().zip([&status.scepter, &status.shard]) {
        ui.toggle(window, owned, item.owned)?;
        for option in 0..MAX_OPTIONS {
            let panel = ui.resolve(window, &format!("{container}{}", option + 1))?;
            let set = item.sets.get(option);
            ui.set_visible(panel, set.is_some() || option == 0)?;
            ui.toggle(panel, "NoUpgrade", set.is_none())?;
            let choice = set.and_then(|set| set.choice);
            let upgrades = set.map_or(&[][..], |set| &set.upgrades);
            if choice.is_some() {
                bind_option(ui, panel, option, upgrades)?;
            } else {
                bind_rows(ui, panel, upgrades, false)?;
                mark_option(ui, panel, option, false)?;
            }
            ui.toggle(panel, "Choosen", choice == Some(Choice::Chosen))?;
            ui.toggle(panel, "Inactive", choice == Some(Choice::Declined))?;
        }
    }
    Ok(())
}
