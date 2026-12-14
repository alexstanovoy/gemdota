use super::TopBar;
use crate::{
    Document, Error, Image, LocKey, PanelId, PlayerText, Stock, Ui, UiText,
    stock::{element, root, widget},
};

/// Only the fields authorized for the displayed viewer. Optional values
/// disappear from both the panel table and the text runs on revocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScoreRow {
    pub name: PlayerText,
    pub hero_name: Option<LocKey>,
    pub avatar: Option<Image>,
    pub local: bool,
    pub enemy: bool,
    pub level: Option<u16>,
    pub kills: u16,
    pub deaths: u16,
    pub assists: u16,
    pub gold: Option<u32>,
    pub net_worth: Option<u32>,
    pub respawn_seconds: Option<u16>,
    pub ultimate_seconds: Option<u16>,
    pub buyback: Option<bool>,
    pub items: [Option<Image>; 6],
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scoreboard {
    pub radiant: [Option<ScoreRow>; 5],
    pub dire: [Option<ScoreRow>; 5],
}

impl Scoreboard {
    fn seat(&self, index: usize) -> Option<&ScoreRow> {
        if index < 5 {
            self.radiant[index].as_ref()
        } else {
            self.dire[index - 5].as_ref()
        }
    }
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut sheet = stock.layout("DOTAScoreboard")?;
    let board = root(&mut sheet)?;
    board
        .children
        .retain(|p| p.id.as_deref() == Some("Background"));
    let bg = element(board, "Background")?;
    bg.children
        .retain(|p| p.id.as_deref() != Some("NestedMenuButtons"));
    for side in ["Radiant", "Dire"] {
        let team = element(bg, &format!("{side}TeamContainer"))?;
        for n in 0..5 {
            team.children
                .push(widget("DOTAScoreboardPlayer", format!("{side}Score{n}")));
        }
    }
    doc.register(sheet)?;
    let mut player = stock.layout("DOTAScoreboardPlayer")?;
    root(&mut player)?.children.retain(|p| {
        !matches!(
            p.id.as_deref(),
            Some("TipControls" | "GiftControls" | "BountyControls" | "ArcanaContent")
        )
    });
    doc.register(player)
}

pub(super) struct Scores {
    host: PanelId,
    rows: Vec<PanelId>,
    current: Option<Scoreboard>,
    portraits: [Option<Image>; 10],
}

impl Scores {
    pub fn new(ui: &Ui) -> Result<Self, Error> {
        let host = ui.named("scoreboard")?;
        let rows = ui
            .descendants(host)?
            .iter()
            .filter(|p| p.kind == "DOTAScoreboardPlayer")
            .map(|p| p.id)
            .collect();
        Ok(Self {
            host,
            rows,
            current: None,
            portraits: Default::default(),
        })
    }
    pub fn bind(
        &mut self,
        ui: &mut Ui,
        scoreboard: Option<&Scoreboard>,
        top: &TopBar,
    ) -> Result<(), Error> {
        let opening = self.current.is_none() && scoreboard.is_some();
        if self.current.is_some() != scoreboard.is_some() {
            ui.toggle(self.host, "ScoreboardClosed", scoreboard.is_none())?;
        }
        if self.current.is_none() && scoreboard.is_none() {
            return Ok(());
        }
        ui.number(self.host, "radiant_score", i32::from(top.radiant_score))?;
        ui.number(self.host, "dire_score", i32::from(top.dire_score))?;
        for (i, (&row, player)) in self
            .rows
            .iter()
            .zip(top.radiant.iter().chain(&top.dire))
            .enumerate()
        {
            let score = scoreboard.and_then(|s| s.seat(i));
            let portrait = score.and(player.portrait.as_ref());
            if !opening
                && self.current.as_ref().and_then(|s| s.seat(i)) == score
                && self.portraits[i].as_ref() == portrait
            {
                continue;
            }
            ui.bind_image(ui.resolve(row, "HeroImage")?, portrait.cloned())?;
            self.portraits[i] = portrait.cloned();
            Self::line(ui, row, score)?;
        }
        if self.current.as_ref() != scoreboard {
            self.current = scoreboard.cloned();
        }
        Ok(())
    }

    fn line(ui: &mut Ui, row: PanelId, line: Option<&ScoreRow>) -> Result<(), Error> {
        let empty = line.is_none();
        let local = line.is_some_and(|v| v.local);
        ui.toggle(row, "EmptyPlayerRow", empty)?;
        ui.toggle(row, "LocalPlayer", local)?;
        ui.toggle(row, "EnemyTeam", line.is_some_and(|v| v.enemy))?;
        // Empty rows hide stock slot chrome (.HideElement + visibility collapse).
        for id in [
            "AvatarImage",
            "AghsStatusContainer",
            "TalentTree",
            "ScoreboardUltIndicator",
        ] {
            if let Ok(child) = ui.resolve(row, id) {
                set_optional_class(ui.toggle(child, "HideElement", empty))?;
                ui.set_visible(child, !empty)?;
            }
        }
        // Overwatch report and player mute buttons are hidden when reporting/muting
        // is unsupported (including empty rows and local player rows).
        for id in ["OverwatchReportButton", "PlayerMuteButton"] {
            if let Ok(child) = ui.resolve(row, id) {
                set_optional_class(ui.toggle(child, "HideElement", true))?;
                ui.set_visible(child, false)?;
            }
        }
        ui.bind_image(
            ui.resolve(row, "AvatarImage")?,
            line.and_then(|v| v.avatar.clone()),
        )?;
        ui.optional(
            row,
            "player_id",
            line.map(|v| UiText::Player(v.name.clone())),
        )?;
        ui.optional(
            row,
            "hero_id",
            line.and_then(|v| v.hero_name.clone()).map(UiText::Token),
        )?;
        let gold = line.and_then(|v| v.gold);
        ui.optional(row, "gold", gold.map(UiText::Unsigned))?;
        let ultimate = line.and_then(|v| v.ultimate_seconds);
        ui.toggle(row, "UltLearned", ultimate.is_some())?;
        ui.toggle(row, "UltOnCooldown", ultimate.is_some_and(|s| s > 0))?;
        let buyback = ui.resolve(row, "ScoreboardBuybackIndicator")?;
        ui.set_visible(buyback, line.is_some_and(|v| v.buyback == Some(true)))?;
        if let Ok(hero_img) = ui.resolve(row, "HeroImage") {
            let dead = line.is_some_and(|v| v.respawn_seconds.is_some());
            set_optional_class(ui.toggle(hero_img, "HeroDead", dead))?;
        }
        for (key, value) in [
            ("level", line.and_then(|v| v.level)),
            ("kills", line.map(|v| v.kills)),
            ("deaths", line.map(|v| v.deaths)),
            ("assists", line.map(|v| v.assists)),
            ("ult_cooldown", ultimate),
        ] {
            ui.optional(row, key, value.map(|v| UiText::Number(i32::from(v))))?;
        }
        Ok(())
    }
}

fn set_optional_class(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::UnknownClass(_)) => Ok(()),
        Err(err) => Err(err),
    }
}
