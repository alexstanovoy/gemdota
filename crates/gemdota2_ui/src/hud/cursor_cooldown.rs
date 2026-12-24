//! What appears at the cursor when something is asked for that is not ready: how long it still
//! takes, to a tenth of a second, or that there is no mana for it.
use crate::{Error, LayoutUnit, PanelId, PanelPlacement, Ratio, Ui, UiText, UiTime};

/// The ring closes over the last of these. The sheet of build 7029 says so (`cooldownThreshold`).
const SWEEP_MICROS: u32 = 5_000_000;
const TENTH_MICROS: u32 = 100_000;

/// Something that was asked for before it was ready.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unready {
    pub at: UiTime,
    /// Where the cursor was.
    pub cursor: [LayoutUnit; 2],
    /// How long it took then. It is told as it was, and does not run on.
    pub cooldown_micros: Option<u32>,
    pub lacks_mana: bool,
}

pub(super) struct CursorCooldown {
    panel: PanelId,
    sweep: PanelId,
    /// How far beside the cursor the stock sheet has it.
    aside: LayoutUnit,
    shown: Option<Unready>,
}

impl CursorCooldown {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let panel = ui.named("CursorCooldown")?;
        ui.set_visible(panel, false)?;
        Ok(Self {
            panel,
            aside: ui.panel(panel)?.style.layout.margin[3].resolve(LayoutUnit::ZERO),
            sweep: ui.resolve(panel, "CursorCooldownRadialSweep")?,
            shown: None,
        })
    }

    pub fn bind(&mut self, ui: &mut Ui, last: Option<&Unready>) -> Result<(), Error> {
        if self.shown.as_ref() == last {
            return Ok(());
        }
        ui.set_visible(self.panel, last.is_some())?;
        let Some(unready) = last else {
            self.shown = None;
            return Ok(());
        };
        let left = unready.cooldown_micros.filter(|&left| left > 0);
        ui.toggle(self.panel, "InCooldown", left.is_some())?;
        ui.toggle(self.panel, "NotEnoughMana", unready.lacks_mana)?;
        let left = left.unwrap_or(0);
        ui.toggle(self.panel, "OverCooldownThreshold", left > SWEEP_MICROS)?;
        ui.set_progress(self.sweep, Some(over(left)))?;
        let millis = tenths(left).saturating_mul(100);
        let text = UiText::Fixed {
            millis: i32::try_from(millis).map_err(|_| Error::Limit("cooldown"))?,
            precision: 1,
        };
        ui.string(self.panel, "cd", text)?;
        let screen = ui.panel(ui.root())?.geometry.rect;
        let size = ui.settled_size(self.panel)?;
        let place = |axis: usize, at: LayoutUnit| at.min(screen.end(axis) - size[axis]);
        ui.set_panel_placement(
            self.panel,
            PanelPlacement {
                margin_left: Some(place(0, unready.cursor[0] + self.aside)),
                margin_top: Some(place(1, unready.cursor[1])),
                ..PanelPlacement::default()
            },
        )?;
        ui.trigger_class(self.panel, "ShowCooldown")?;
        self.shown = Some(*unready);
        Ok(())
    }
}

/// The tenths that are the nearest to a time.
fn tenths(micros: u32) -> u32 {
    micros.saturating_add(TENTH_MICROS / 2) / TENTH_MICROS
}

/// How much of the last seconds is over. A thing without a cooldown has the whole ring.
fn over(left: u32) -> Ratio {
    Ratio::fraction(SWEEP_MICROS.saturating_sub(left), SWEEP_MICROS).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_told_by_the_tenth_that_is_the_nearest() {
        let times = [11_800_000, 5_933_000, 3_440_000, 3_460_000, 40_000];
        assert_eq!(times.map(tenths), [118, 59, 34, 35, 0]);
    }

    #[test]
    fn the_ring_closes_over_the_last_five_seconds() {
        let half = Ratio::fraction(1, 2).expect("a half");
        assert_eq!(over(2_500_000), half);
        assert_eq!(over(5_000_000), Ratio::ZERO);
        assert_eq!(over(7_000_000), Ratio::ZERO);
        assert_eq!(over(0), Ratio::ONE);
    }
}
