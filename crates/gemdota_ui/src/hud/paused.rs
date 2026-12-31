//! The banner over a match that stands still, and the seconds until it goes on.
use crate::{Error, PanelId, Ui, UiText};

/// Why a match stands still, as whoever watches it is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paused {
    /// To those who play.
    ForPlayers,
    ForSpectators,
    /// It goes on in so many seconds.
    Resuming(u32),
}

impl Paused {
    const fn line(self) -> &'static str {
        match self {
            Self::ForPlayers => "DOTA_Hud_Paused",
            Self::ForSpectators => "DOTA_Hud_Paused_Spectating",
            Self::Resuming(_) => "DOTA_Hud_Unpausing",
        }
    }

    const fn seconds(self) -> Option<u32> {
        match self {
            Self::Resuming(seconds) => Some(seconds),
            Self::ForPlayers | Self::ForSpectators => None,
        }
    }
}

pub(super) struct Banner {
    panel: PanelId,
    text: PanelId,
    seconds: PanelId,
    shown: Option<Paused>,
}

impl Banner {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let panel = ui.named("PausedInfo")?;
        // The tips of the loading screen, which the game has under it, are not told here.
        let hides_tips = ui.class("HideTips")?;
        ui.set_class(panel, &hides_tips, true)?;
        Ok(Self {
            panel,
            text: ui.resolve(panel, "PausedLabel")?,
            seconds: ui.resolve(panel, "PausedCountdownLabel")?,
            shown: None,
        })
    }

    pub fn bind(&mut self, ui: &mut Ui, paused: Option<Paused>) -> Result<(), Error> {
        if self.shown == paused {
            return Ok(());
        }
        self.shown = paused;
        ui.toggle(self.panel, "Hidden", paused.is_none())?;
        let Some(paused) = paused else {
            return Ok(());
        };
        let line = ui.token(paused.line())?;
        ui.string(self.panel, "paused_text", UiText::Token(line))?;
        let seconds = paused.seconds();
        ui.toggle(self.text, "PausedTextMoved", seconds.is_some())?;
        ui.set_visible(self.seconds, seconds.is_some())?;
        ui.native_text(self.seconds, seconds.map(UiText::Unsigned))?;
        if seconds.is_some() {
            // Each second starts large and shrinks.
            ui.trigger_class(self.seconds, "ShrinkCountdown")?;
        }
        Ok(())
    }
}
