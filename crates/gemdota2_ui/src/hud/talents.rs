//! Interactive Talent Tree (`DOTAHudTalentDisplay` pips + `DOTAStatBranch` drawer).
//! Driven strictly by authoritative `TalentView` + cooked `AbilitySpecials`, mode-blind.
use crate::{
    ActionId, Document, Error, LocKey, PanelId, Ratio, SpecialValue, Stock, Ui,
    stock::{element, root, widget},
};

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
    /// True iff `#StatBranchHotkey` should be shown (controlled hero with bound key).
    pub show_hotkey: bool,
}

/// Stock Dota `dota_hud_stat_branch.vxml_c` upgrade slot mapping per tier `[lvl 10, 15, 20, 25]`:
/// `(option_panel, left_num, right_num, pip_row_panel)`.
const TIER_IDS: [(&str, u8, u8, &str); 4] = [
    ("UpgradeOption1", 2, 1, "StatRow10"),
    ("UpgradeOption2", 4, 3, "StatRow15"),
    ("UpgradeOption3", 6, 5, "StatRow20"),
    ("UpgradeOption4", 8, 7, "StatRow25"),
];

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let branch_layout = stock.load_path("panorama/layout/hud/dota_hud_stat_branch.vxml_c");
    let Ok(mut branch) = branch_layout else {
        return Ok(());
    };
    let branch_root = root(&mut branch)?;
    if let Ok(column) = element(branch_root, "StatBranchColumn") {
        for &(option_id, left_n, right_n, _) in &TIER_IDS {
            if let Ok(opt) = element(column, option_id) {
                for (num, side_class) in [(left_n, "LeftBranch"), (right_n, "RightBranch")] {
                    if let Ok(container) = element(opt, &format!("Upgrade{num}Container"))
                        && container.children.is_empty()
                    {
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
        }
    }
    if let Ok(drawer) = element(root(&mut doc.layout)?, "StatBranchDrawer")
        && !drawer.children.iter().any(|c| c.kind == "DOTAStatBranch")
    {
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
    attribute_pips: Option<PanelId>,
    drawer: Option<PanelId>,
    dialog: Option<PanelId>,
    level_bar: Option<PanelId>,
    level_bar_blur: Option<PanelId>,
    upgrade_stat: Option<PanelId>,
    tiers: Vec<TierPanels>,
    last: Option<TalentTreeView>,
}

impl Talents {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let center_block = ui.named("center_block").ok();
        let stat_branch = ui.named("StatBranch").ok();
        let stat_branch_bg = stat_branch.and_then(|sb| ui.resolve(sb, "StatBranchBG").ok());
        let stat_branch_hotkey = ui.named("StatBranchHotkey").ok();
        let attribute_pips =
            stat_branch.and_then(|sb| ui.resolve(sb, "AttributePipsContainer").ok());
        let drawer = ui.named("StatBranchDrawer").ok();
        let dialog = ui.named("statbranchdialog").ok();
        let level_bar = stat_branch.and_then(|sb| ui.resolve(sb, "StatLevelProgressBar").ok());
        let level_bar_blur =
            stat_branch.and_then(|sb| ui.resolve(sb, "StatLevelProgressBarBlur").ok());
        let upgrade_stat = dialog.and_then(|d| ui.resolve(d, "UpgradeStat").ok());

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
            attribute_pips,
            drawer,
            dialog,
            level_bar,
            level_bar_blur,
            upgrade_stat,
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
            set_optional_class(ui.toggle(sb, "ShowStatBranch", view.has_tree && view.open))?;
            set_optional_class(ui.toggle(sb, "TreeHasHighlight", any_learnable))?;
            ui.bind_action(sb, view.has_tree.then_some(view.toggle_action).flatten())?;
        }
        if let Some(bg) = self.stat_branch_bg {
            ui.bind_action(bg, view.toggle_action)?;
        }
        if let Some(pips) = self.attribute_pips {
            set_optional_class(ui.toggle(
                pips,
                "HideAttributePips",
                view.attribute_bonus_level == 0,
            ))?;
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
            set_optional_class(ui.toggle(drawer, "ShowStatBranch", view.has_tree && view.open))?;
            set_optional_class(ui.toggle(
                drawer,
                "ShowStatBranchAsTooltip",
                view.has_tree && !view.open && view.hover_preview,
            ))?;
        }
        if let Some(dlg) = self.dialog {
            set_optional_class(ui.toggle(dlg, "ShowStatBranch", view.has_tree && view.open))?;
            set_optional_class(ui.toggle(
                dlg,
                "ShowStatBranchAsTooltip",
                view.has_tree && !view.open && view.hover_preview,
            ))?;
            set_optional_class(ui.toggle(dlg, "HideStatUpgradeOption", !view.has_tree))?;
        }
        let show_hotkey = view.has_tree
            && view.show_hotkey
            && view.hotkey.as_deref().is_some_and(|s| !s.is_empty());
        if let Some(cb) = self.center_block {
            set_optional_class(ui.toggle(cb, "HideStatBranchHotkey", !show_hotkey))?;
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

            set_optional_class(ui.toggle(
                tier_panels.pip_row,
                "LeftBranchSelected",
                left_selected,
            ))?;
            set_optional_class(ui.toggle(
                tier_panels.pip_row,
                "RightBranchSelected",
                right_selected,
            ))?;
            set_optional_class(ui.toggle(
                tier_panels.pip_row,
                "LeftBranchHighlighted",
                left_selected && (view.open || view.hover_preview),
            ))?;
            set_optional_class(ui.toggle(
                tier_panels.pip_row,
                "RightBranchHighlighted",
                right_selected && (view.open || view.hover_preview),
            ))?;

            set_optional_class(ui.toggle(tier_panels.option_row, "BranchActive", tier_active))?;
            set_optional_class(ui.toggle(
                tier_panels.option_row,
                "LeftBranchActive",
                tier.left.learnable,
            ))?;
            set_optional_class(ui.toggle(
                tier_panels.option_row,
                "RightBranchActive",
                tier.right.learnable,
            ))?;

            for (btn, lbl, choice) in [
                (tier_panels.left_btn, tier_panels.left_label, &tier.left),
                (tier_panels.right_btn, tier_panels.right_label, &tier.right),
            ] {
                ui.set_selected(btn, choice.learned)?;
                set_optional_class(ui.toggle(btn, "BranchChosen", choice.learned))?;
                set_optional_class(ui.toggle(btn, "Disabled", !choice.learnable))?;
                ui.set_enabled(btn, choice.action.is_some())?;
                ui.bind_action(btn, choice.action)?;
                if show_drawer {
                    ui.set_specials(lbl, Some(1), choice.specials.clone())?;
                    ui.set_token(lbl, choice.name.clone())?;
                }
            }
        }

        if let Some(btn) = self.upgrade_stat {
            set_optional_class(ui.toggle(btn, "could_level_up", view.attribute_bonus_available))?;
            set_optional_class(ui.toggle(btn, "TalentBranchActive", any_talent_active))?;
            set_optional_class(ui.toggle(
                btn,
                "StatBranchComplete",
                view.attribute_bonus_level >= 7,
            ))?;
            ui.set_enabled(btn, view.attribute_bonus_action.is_some())?;
            ui.bind_action(btn, view.attribute_bonus_action)?;
        }

        self.last = Some(view.clone());
        Ok(())
    }
}

fn set_optional_class(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::UnknownClass(_)) => Ok(()),
        Err(err) => Err(err),
    }
}
