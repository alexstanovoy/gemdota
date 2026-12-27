//! Stock center-screen channeling progress bar (`DOTAChannelBar` / `dota_hud_channelbar.vxml_c`).
use crate::{
    Document, Error, Image, PanelId, PanelPlacement, Ratio, Stock, Ui, UiText,
    stock::{element, root, widget},
};

/// Active channeling state of the inspected unit (channeled abilities, TP Scroll / Boots of
/// Travel, channeled items like Meteor Hammer, and objective channels).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelBar {
    pub icon: Option<Image>,
    /// Remaining channel fraction in `[0..=1]` (`Ratio::ONE` at start, `Ratio::ZERO` at finish).
    pub progress: Ratio,
    /// Remaining channel duration in tenths of a second (`23` -> `"2.3s"`).
    pub remaining_tenths: u16,
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut bar = stock.layout("DOTAChannelBar")?;
    // Stock `dota_hud_channelbar.vcss_c` styles `#ChannelbarContainer DOTAAbilityImage`, which
    // Dota's C++ `CDOTA_Hud_ChannelBar` creates dynamically at runtime.
    let container = element(root(&mut bar)?, "ChannelbarContainer")?;
    container
        .children
        .push(widget("DOTAAbilityImage", "ChannelBarIcon".into()));
    doc.register(bar)
}

pub(super) struct ChannelBarHud {
    host: PanelId,
    progress: PanelId,
    label: PanelId,
    icon: PanelId,
    last: Option<ChannelBar>,
}

impl ChannelBarHud {
    pub fn new(ui: &Ui) -> Result<Self, Error> {
        let host = ui.named("ChannelBar")?;
        Ok(Self {
            host,
            progress: ui.resolve(host, "ChannelBarProgress")?,
            label: ui.resolve(host, "ChannelBarLabel")?,
            icon: ui.resolve(host, "ChannelBarIcon")?,
            last: None,
        })
    }

    pub fn panel(&self) -> PanelId {
        self.host
    }

    pub fn bind(&mut self, ui: &mut Ui, state: Option<&ChannelBar>) -> Result<(), Error> {
        if self.last.as_ref() == state {
            return Ok(());
        }
        ui.toggle(self.host, "Hidden", state.is_none())?;
        if let Some(bar) = state {
            ui.bind_image(self.icon, bar.icon.clone())?;
            ui.set_panel_placement(
                self.progress,
                PanelPlacement {
                    width_percent: Some(bar.progress.clamp(Ratio::ZERO, Ratio::ONE)),
                    ..PanelPlacement::default()
                },
            )?;
            ui.string(
                self.label,
                "seconds_left",
                UiText::SecondsTenths(bar.remaining_tenths),
            )?;
        }
        self.last = state.cloned();
        Ok(())
    }
}
