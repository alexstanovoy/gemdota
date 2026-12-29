//! The window in which a hero chooses what an item of Aghanim does for it.
use super::aghanim::{self, MAX_OPTIONS, Upgrade};
use crate::{
    ActionId, Document, Error, PanelId, Stock, Ui, UiText,
    stock::{element, root},
};

/// Which of the two items the choice is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpgradeItem {
    Scepter,
    Shard,
}

/// One of the things that the item may do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerOption {
    pub upgrades: Vec<Upgrade>,
    pub selected: bool,
    pub action: ActionId,
}

/// The open window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpgradePicker {
    pub item: UpgradeItem,
    pub options: Vec<PickerOption>,
    /// Absent until an option is selected.
    pub confirm: Option<ActionId>,
    pub close: ActionId,
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut picker = stock.layout("DOTAAghanimUpgradePicker")?;
    let mut options = Vec::new();
    for index in 0..MAX_OPTIONS {
        let mut option = aghanim::snippet(&picker, "UpgradeOption")?;
        option.id = Some(format!("Option{index}"));
        options.push(option);
    }
    let list = element(root(&mut picker)?, "UpgradeList")?;
    list.children.extend(options);
    doc.register(picker)
}

pub(super) struct Picker {
    window: PanelId,
    close: PanelId,
    confirm: PanelId,
    options: Vec<(PanelId, PanelId)>,
    shown: Option<UpgradePicker>,
}

impl Picker {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let window = ui.named("AghanimUpgradePicker")?;
        let mut options = Vec::new();
        for index in 0..MAX_OPTIONS {
            let option = ui.resolve(window, &format!("Option{index}"))?;
            options.push((option, ui.resolve(option, "AghsScepterContainer")?));
        }
        ui.set_visible(window, false)?;
        Ok(Self {
            window,
            close: ui.resolve(window, "CloseButton")?,
            confirm: ui.resolve(window, "ConfirmButton")?,
            options,
            shown: None,
        })
    }

    /// A closed window keeps what it told until it has faded.
    pub fn bind(&mut self, ui: &mut Ui, now: Option<&UpgradePicker>) -> Result<(), Error> {
        let fades = now.is_none() && ui.is_moving(self.window)?;
        ui.set_visible(self.window, now.is_some() || self.shown.is_some() || fades)?;
        if self.shown.as_ref() == now {
            return Ok(());
        }
        ui.toggle(self.window, "ShowPicker", now.is_some())?;
        ui.bind_action(self.close, now.map(|picker| picker.close))?;
        let confirm = now.and_then(|picker| picker.confirm);
        ui.bind_action(self.confirm, confirm)?;
        if let Some(picker) = now {
            ui.set_enabled(self.confirm, confirm.is_some())?;
            self.tell(ui, picker)?;
        }
        for (index, &(option, _)) in self.options.iter().enumerate() {
            let choice = now.and_then(|picker| picker.options.get(index));
            ui.bind_action(option, choice.map(|choice| choice.action))?;
        }
        self.shown = now.cloned();
        Ok(())
    }

    fn tell(&self, ui: &mut Ui, picker: &UpgradePicker) -> Result<(), Error> {
        let is_scepter = picker.item == UpgradeItem::Scepter;
        ui.toggle(self.window, "IsScepter", is_scepter)?;
        ui.toggle(self.window, "IsShard", !is_scepter)?;
        let title = ui.token(if is_scepter {
            "DOTA_ChooseUpgrade_ScepterUpgrade"
        } else {
            "DOTA_ChooseUpgrade_ShardUpgrade"
        })?;
        ui.string(self.window, "choose_upgrade_title", UiText::Token(title))?;
        for (index, &(option, description)) in self.options.iter().enumerate() {
            let choice = picker.options.get(index);
            ui.set_visible(option, choice.is_some())?;
            let Some(choice) = choice else { continue };
            ui.set_selected(option, choice.selected)?;
            aghanim::bind_option(ui, description, index, &choice.upgrades)?;
        }
        Ok(())
    }
}
