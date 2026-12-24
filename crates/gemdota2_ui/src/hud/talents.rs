//! Interactive Talent Tree (`DOTAHudTalentDisplay` pips + `DOTAStatBranch` drawer).
//! Driven strictly by authoritative `TalentView` and `dotaoss_core` data, mode-blind.
use crate::{
    ActionId, Document, Error, LocKey, PanelId, Ratio, SpecialValue, Stock, Ui, UiText,
    stock::{element, root, widget},
};
use heatel::panorama::Panel;

/// One selectable talent branch on a tier row (left or right).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TalentChoice {
    pub name: Option<LocKey>,
    pub specials: Vec<SpecialValue>,
    pub learned: bool,
    pub learnable: bool,
    pub action: Option<ActionId>,
}

/// One talent tier (level 10, 15, 20, or 25).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TalentTier {
    pub left: TalentChoice,
    pub right: TalentChoice,
}

/// Complete Talent Tree presentation facts for the currently inspected hero.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TalentTreeView {
    /// Whether the inspected hero has a talent tree at all.
    pub has_tree: bool,
    /// Drawer explicitly toggled open (click or Learn hotkey).
    pub open: bool,
    /// Hovering `#StatBranch` shows the tree as a non-interactive preview tooltip.
    pub hover_preview: bool,
    /// Action bound to `#StatBranch` / `#StatBranchBG` to toggle the drawer.
    pub toggle_action: Option<ActionId>,
    /// Tiers in ascending order: `[lvl 10, lvl 15, lvl 20, lvl 25]`.
    pub tiers: [TalentTier; 4],
    /// Progress bar fill inside `#StatBranch` (0..=1 across tiers 10..25).
    pub level_progress: Option<Ratio>,
    /// Number of attribute bonus levels learned (0..=7).
    pub attribute_bonus_level: u8,
    /// Whether attribute bonus can currently be leveled.
    pub attribute_bonus_available: bool,
    /// Action bound to `#UpgradeStat` when authorized and learnable.
    pub attribute_bonus_action: Option<ActionId>,
    /// Active keybind display string for `#StatBranchHotkey` (`LearnStats`), when bound.
    pub hotkey: Option<String>,
    /// The keys that learn while the tree is open: the left talent, the right one and the attributes.
    pub pick_keys: [Option<UiText>; 3],
    /// True iff `#StatBranchHotkey` should be shown (controlled hero with bound key).
    pub show_hotkey: bool,
}

/// How many levels the Attribute Bonus has.
const ATTRIBUTE_LEVELS: u8 = 7;

/// Degrees between the marks of the Attribute Bonus in `attributes_pips_mask_7`, and from where the
/// stock sector begins to the first of them.
const ATTRIBUTE_PIP_PITCH: u32 = 18;
const ATTRIBUTE_PIPS_BEGIN: u32 = 27;

/// How much of a turn the sector over the marks takes to show so many of them.
fn attribute_pips_sweep(level: u8) -> Option<Ratio> {
    match level {
        0 => Some(Ratio::ZERO),
        level => Ratio::fraction(
            ATTRIBUTE_PIPS_BEGIN + ATTRIBUTE_PIP_PITCH * u32::from(level),
            360,
        ),
    }
}

/// Stock Dota `dota_hud_stat_branch.vxml_c` upgrade slot mapping per tier `[lvl 10, 15, 20, 25]`:
/// `(option_panel, left_num, right_num, pip_row_panel)`.
const TIER_IDS: [(&str, u8, u8, &str); 4] = [
    ("UpgradeOption1", 2, 1, "StatRow10"),
    ("UpgradeOption2", 4, 3, "StatRow15"),
    ("UpgradeOption3", 6, 5, "StatRow20"),
    ("UpgradeOption4", 8, 7, "StatRow25"),
];

/// What each key of the open tree learns, by the class of its badge in the stock layout and the one
/// that shows it.
const PICKS: [(&str, &str); 3] = [
    ("LeftBranch", "LeftBranchActive"),
    ("RightBranch", "RightBranchActive"),
    ("StatChoice", "AttributeChoiceActive"),
];

/// Gives the labels of the badges names of their own to bind them by, in place of the stock binding.
fn name_pick_keys(area: &mut Panel) -> Result<(), Error> {
    for (pick, (class, _)) in PICKS.into_iter().enumerate() {
        let has = |panel: &Panel, class: &str| panel.classes.iter().any(|held| held == class);
        let mut badges = area.children.iter_mut();
        let badge = badges.find(|panel| has(panel, "StatHotkey") && has(panel, class));
        let label = badge.and_then(|badge| badge.children.first_mut());
        let label = label.ok_or_else(|| Error::MissingPanel(class.into()))?;
        label.id = Some(format!("PickKey{pick}"));
        let mut attributes = label.attributes.iter_mut();
        if let Some(text) = attributes.find(|attribute| attribute.name == "text") {
            text.value.clear();
        }
    }
    Ok(())
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut branch = stock.load_path("panorama/layout/hud/dota_hud_stat_branch.vxml_c")?;
    let branch_root = root(&mut branch)?;
    let column = element(branch_root, "StatBranchColumn")?;
    for &(option_id, left_n, right_n, _) in &TIER_IDS {
        let opt = element(column, option_id)?;
        for (num, side_class) in [(left_n, "LeftBranch"), (right_n, "RightBranch")] {
            let container = element(opt, &format!("Upgrade{num}Container"))?;
            if container.children.is_empty() {
                let mut btn = widget("Button", format!("Upgrade{num}"));
                btn.classes
                    .extend(["BranchChoice", side_class].map(String::from));
                let mut lbl = widget("Label", format!("UpgradeName{num}"));
                lbl.classes.push("StatBonusLabel".into());
                btn.children.push(lbl);
                container.children.push(btn);
            }
        }
    }
    name_pick_keys(element(branch_root, "LowerTalentArea")?)?;
    let drawer = element(root(&mut doc.layout)?, "StatBranchDrawer")?;
    if !drawer.children.iter().any(|c| c.kind == "DOTAStatBranch") {
        drawer
            .children
            .push(widget("DOTAStatBranch", "statbranchdialog".into()));
    }
    doc.register(branch)
}

struct TierPanels {
    pip_row: PanelId,
    option_row: PanelId,
    left_btn: PanelId,
    left_label: PanelId,
    right_btn: PanelId,
    right_label: PanelId,
}

pub(super) struct Talents {
    center_block: Option<PanelId>,
    stat_branch: Option<PanelId>,
    stat_branch_bg: Option<PanelId>,
    stat_branch_hotkey: Option<PanelId>,
    /// The golden light around the tree while there is something to choose, and the tab over it.
    level_frame: Option<PanelId>,
    level_up_tab: Option<PanelId>,
    /// The dark marks of the Attribute Bonus, and the golden ones over them.
    attribute_pips: Option<[PanelId; 2]>,
    drawer: Option<PanelId>,
    dialog: Option<PanelId>,
    level_bar: Option<PanelId>,
    level_bar_blur: Option<PanelId>,
    upgrade_stat: Option<PanelId>,
    /// The marks of the levels of the Attribute Bonus in the tree.
    stat_levels: Vec<PanelId>,
    /// Where the badges of the keys stand, and the label of each.
    pick_keys: Option<(PanelId, [PanelId; 3])>,
    tiers: Vec<TierPanels>,
    last: Option<TalentTreeView>,
}

impl Talents {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let center_block = ui.named("center_block").ok();
        let stat_branch = ui.named("StatBranch").ok();
        let stat_branch_bg = stat_branch.and_then(|sb| ui.resolve(sb, "StatBranchBG").ok());
        let stat_branch_hotkey = ui.named("StatBranchHotkey").ok();
        let level_frame = ui.named("level_stats_frame").ok();
        let level_up_tab = level_frame.and_then(|frame| ui.resolve(frame, "LevelUpTab").ok());
        let attribute_pips = stat_branch.and_then(|sb| {
            let marks = ui.resolve(sb, "AttributePipsContainer").ok()?;
            Some([marks, ui.resolve(marks, "AttributePips").ok()?])
        });
        let drawer = ui.named("StatBranchDrawer").ok();
        let dialog = ui.named("statbranchdialog").ok();
        let level_bar = stat_branch.and_then(|sb| ui.resolve(sb, "StatLevelProgressBar").ok());
        let level_bar_blur =
            stat_branch.and_then(|sb| ui.resolve(sb, "StatLevelProgressBarBlur").ok());
        let upgrade_stat = dialog.and_then(|d| ui.resolve(d, "UpgradeStat").ok());
        let stat_levels = upgrade_stat.into_iter().flat_map(|stat| {
            let ui = &ui;
            (0..ATTRIBUTE_LEVELS).filter_map(move |n| ui.resolve(stat, &format!("StatUp{n}")).ok())
        });
        let stat_levels = stat_levels.collect();

        let pick_keys = dialog.and_then(|dialog| {
            let area = ui.resolve(dialog, "LowerTalentArea").ok()?;
            let label = |pick: usize| ui.resolve(area, &format!("PickKey{pick}")).ok();
            Some((area, [label(0)?, label(1)?, label(2)?]))
        });
        let mut tiers = Vec::new();
        if let (Some(sb), Some(dlg)) = (stat_branch, dialog)
            && let Ok(column) = ui.resolve(dlg, "StatBranchColumn")
        {
            for &(opt_id, left_n, right_n, pip_id) in &TIER_IDS {
                let (Ok(pip_row), Ok(option_row)) =
                    (ui.resolve(sb, pip_id), ui.resolve(column, opt_id))
                else {
                    continue;
                };
                let (Ok(left_btn), Ok(left_label), Ok(right_btn), Ok(right_label)) = (
                    ui.resolve(option_row, &format!("Upgrade{left_n}")),
                    ui.resolve(option_row, &format!("UpgradeName{left_n}")),
                    ui.resolve(option_row, &format!("Upgrade{right_n}")),
                    ui.resolve(option_row, &format!("UpgradeName{right_n}")),
                ) else {
                    continue;
                };
                tiers.push(TierPanels {
                    pip_row,
                    option_row,
                    left_btn,
                    left_label,
                    right_btn,
                    right_label,
                });
            }
        }
        if let Some(d) = drawer {
            ui.pointer_active(d, false)?;
        }
        Ok(Self {
            center_block,
            stat_branch,
            stat_branch_bg,
            stat_branch_hotkey,
            level_frame,
            level_up_tab,
            attribute_pips,
            drawer,
            dialog,
            level_bar,
            level_bar_blur,
            upgrade_stat,
            stat_levels,
            pick_keys,
            tiers,
            last: None,
        })
    }

    pub fn stat_branch_panel(&self) -> Option<PanelId> {
        self.stat_branch
    }

    pub fn bind(&mut self, ui: &mut Ui, view: &TalentTreeView) -> Result<(), Error> {
        if self.last.as_ref() == Some(view) {
            return Ok(());
        }
        if let Some(sb) = self.stat_branch {
            let any_learnable = view.has_tree
                && view
                    .tiers
                    .iter()
                    .any(|t| t.left.learnable || t.right.learnable);
            // The trunk of the icon shows the level by this name, whether or not the tree is open.
            ui.toggle(sb, "ShowStatBranch", view.has_tree)?;
            ui.toggle(sb, "TreeHasHighlight", any_learnable)?;
            ui.bind_action(sb, view.has_tree.then_some(view.toggle_action).flatten())?;
        }
        if let Some(bg) = self.stat_branch_bg {
            ui.bind_action(bg, view.toggle_action)?;
        }
        let choices = view.tiers.iter().flat_map(|tier| [&tier.left, &tier.right]);
        let can_choose = view.has_tree && choices.into_iter().any(|choice| choice.action.is_some());
        let can_add = view.has_tree && view.attribute_bonus_action.is_some();
        if let Some(frame) = self.level_frame {
            ui.toggle(frame, "CanLevelStats", can_choose)?;
            ui.toggle(frame, "SkillUpgradable", can_add)?;
        }
        if let Some(tab) = self.level_up_tab {
            ui.bind_action(tab, view.toggle_action.filter(|_| can_choose))?;
        }
        if let Some([marks, learned]) = self.attribute_pips {
            ui.toggle(marks, "HideAttributePips", !view.has_tree)?;
            ui.set_progress(learned, attribute_pips_sweep(view.attribute_bonus_level))?;
        }
        if let Some(bar) = self.level_bar {
            ui.set_progress(bar, view.level_progress)?;
        }
        if let Some(bar) = self.level_bar_blur {
            ui.set_progress(bar, view.level_progress)?;
        }
        let show_drawer = view.has_tree && (view.open || view.hover_preview);
        if let Some(drawer) = self.drawer {
            ui.pointer_active(drawer, view.has_tree && view.open)?;
            ui.toggle(drawer, "ShowStatBranch", view.has_tree && view.open)?;
            ui.toggle(
                drawer,
                "ShowStatBranchAsTooltip",
                view.has_tree && !view.open && view.hover_preview,
            )?;
        }
        if let Some(dlg) = self.dialog {
            ui.toggle(dlg, "ShowStatBranch", view.has_tree && view.open)?;
            ui.toggle(
                dlg,
                "ShowStatBranchAsTooltip",
                view.has_tree && !view.open && view.hover_preview,
            )?;
            ui.toggle(dlg, "HideStatUpgradeOption", !view.has_tree)?;
        }
        let show_hotkey = view.has_tree
            && view.show_hotkey
            && view.hotkey.as_deref().is_some_and(|s| !s.is_empty());
        if let Some(cb) = self.center_block {
            ui.toggle(cb, "HideStatBranchHotkey", !show_hotkey)?;
        }
        if let Some(hk) = self.stat_branch_hotkey {
            ui.set_hotkey(hk, show_hotkey.then_some(view.hotkey.as_deref()).flatten())?;
        }
        if !view.has_tree {
            self.last = Some(view.clone());
            return Ok(());
        }

        let mut any_talent_active = false;
        for (tier_panels, tier) in self.tiers.iter().zip(&view.tiers) {
            let left_selected = tier.left.learned;
            let right_selected = tier.right.learned;
            let tier_active = tier.left.learnable || tier.right.learnable;
            any_talent_active |= tier_active;

            ui.toggle(tier_panels.pip_row, "LeftBranchSelected", left_selected)?;
            ui.toggle(tier_panels.pip_row, "RightBranchSelected", right_selected)?;
            ui.toggle(
                tier_panels.pip_row,
                "LeftBranchHighlighted",
                left_selected && (view.open || view.hover_preview),
            )?;
            ui.toggle(
                tier_panels.pip_row,
                "RightBranchHighlighted",
                right_selected && (view.open || view.hover_preview),
            )?;

            ui.toggle(tier_panels.option_row, "BranchActive", tier_active)?;
            ui.toggle(
                tier_panels.option_row,
                "LeftBranchActive",
                tier.left.learnable,
            )?;
            ui.toggle(
                tier_panels.option_row,
                "RightBranchActive",
                tier.right.learnable,
            )?;

            for (btn, lbl, choice) in [
                (tier_panels.left_btn, tier_panels.left_label, &tier.left),
                (tier_panels.right_btn, tier_panels.right_label, &tier.right),
            ] {
                ui.set_selected(btn, choice.learned)?;
                ui.toggle(btn, "BranchChosen", choice.learned)?;
                ui.toggle(btn, "Disabled", !choice.learnable)?;
                ui.set_enabled(btn, choice.action.is_some())?;
                ui.bind_action(btn, choice.action)?;
                if show_drawer {
                    tell(ui, lbl, choice)?;
                }
            }
        }

        if let Some((area, labels)) = self.pick_keys {
            let offered = |side: fn(&TalentTier) -> &TalentChoice| {
                let mut choices = view.tiers.iter().map(side);
                choices.any(|choice| choice.action.is_some())
            };
            let offers = [
                offered(|tier| &tier.left),
                offered(|tier| &tier.right),
                view.attribute_bonus_action.is_some(),
            ];
            for (pick, (_, shows)) in PICKS.into_iter().enumerate() {
                let key = view.pick_keys[pick].clone();
                ui.toggle(area, shows, offers[pick] && key.is_some())?;
                ui.native_text(labels[pick], key)?;
            }
        }
        if let Some(btn) = self.upgrade_stat {
            ui.toggle(btn, "could_level_up", view.attribute_bonus_available)?;
            ui.toggle(btn, "TalentBranchActive", any_talent_active)?;
            let level = view.attribute_bonus_level;
            ui.toggle(btn, "StatBranchComplete", level >= ATTRIBUTE_LEVELS)?;
            for (mark, n) in self.stat_levels.iter().zip(0..) {
                ui.toggle(*mark, "active_level", n < level)?;
                ui.toggle(*mark, "next_level", n == level)?;
            }
            ui.set_enabled(btn, view.attribute_bonus_action.is_some())?;
            ui.bind_action(btn, view.attribute_bonus_action)?;
        }

        self.last = Some(view.clone());
        Ok(())
    }
}

/// Tells what a talent does. Where the rules have no number for it, its words stand alone.
fn tell(ui: &mut Ui, label: PanelId, choice: &TalentChoice) -> Result<(), Error> {
    ui.set_specials(label, Some(1), choice.specials.clone())?;
    let text = choice.name.as_ref().and_then(|name| ui.locale.get(name));
    let words = text.and_then(|text| words_alone(text, &choice.specials));
    if let Some(words) = words {
        return ui.set_rich_html(label, Some(&words));
    }
    ui.set_token(label, choice.name.clone())
}

/// A text without the numbers that `known` does not have, and without the signs beside them. None if
/// it has them all.
fn words_alone(text: &str, known: &[SpecialValue]) -> Option<String> {
    let mut words = String::new();
    let mut rest = text;
    let mut is_whole = true;
    while let Some((before, (name, after))) = rest
        .split_once("{s:")
        .and_then(|(before, tail)| Some((before, tail.split_once('}')?)))
    {
        if known
            .iter()
            .any(|value| value.name.eq_ignore_ascii_case(name))
        {
            words.push_str(before);
            words.push_str(&format!("{{s:{name}}}"));
            rest = after;
        } else {
            is_whole = false;
            words.push_str(before.trim_end_matches(['+', '-']));
            rest = after.trim_start_matches('%');
        }
    }
    words.push_str(rest);
    (!is_whole).then(|| words.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_talent_keeps_its_words_when_its_number_is_not_known() {
        assert_eq!(
            words_alone("+{s:chance}% Dodge Chance", &[]).as_deref(),
            Some("Dodge Chance")
        );
    }

    #[test]
    fn a_talent_whose_numbers_are_known_is_told_as_it_is() {
        let known = SpecialValue {
            name: "chance".into(),
            levels: vec!["20".into()],
        };
        assert_eq!(words_alone("+{s:Chance}% Dodge Chance", &[known]), None);
    }
}
