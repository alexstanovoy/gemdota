//! The line that tells the player why something they asked for was turned down.
use crate::{Error, LocKey, PanelId, Ui, UiText, UiTime};

/// How long the line stays before it fades. The layout of build 7029 does not say.
const HOLD_MICROS: u64 = 2_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub at: UiTime,
    pub text: LocKey,
}

pub(super) struct Notices {
    panel: PanelId,
    label: PanelId,
    shown: Option<Notice>,
}

impl Notices {
    pub fn new(ui: &Ui) -> Result<Self, Error> {
        let panel = ui.named("ErrorMessages")?;
        Ok(Self {
            panel,
            label: ui.resolve(panel, "ErrorMsg")?,
            shown: None,
        })
    }

    pub fn bind(&mut self, ui: &mut Ui, at: UiTime, last: Option<&Notice>) -> Result<(), Error> {
        let age = |notice: &Notice| at.as_micros().saturating_sub(notice.at.as_micros());
        let current = last.filter(|notice| age(notice) < HOLD_MICROS);
        if self.shown.as_ref() == current {
            return Ok(());
        }
        if let Some(notice) = current {
            let text = UiText::Token(notice.text.clone());
            ui.string(self.label, "error_msg", text)?;
            ui.trigger_class(self.panel, "PopOutEffect")?;
        }
        ui.toggle(self.panel, "ShowErrorMsg", current.is_some())?;
        self.shown = current.cloned();
        Ok(())
    }
}
