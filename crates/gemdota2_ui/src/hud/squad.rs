//! The bodies of a player's hero down the left edge, and the units in hand in place of the portrait.
use super::Resource;
use crate::{
    ActionId, Document, Error, PanelId, Stock, Ui,
    stock::{element, root, widget},
};
use std::sync::Arc;

/// As many rows as the stock column is high for.
pub const MAX_BODIES: usize = 6;
/// The frames of one page of the stock strip.
pub const STRIP_CELLS: usize = 12;
/// The stock strip has a button for each page.
pub const STRIP_PAGES: usize = 5;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SquadView {
    /// Nothing for a hero with one body alone.
    pub bodies: Vec<Body>,
    /// Nothing for one unit in hand alone.
    pub strip: Option<Strip>,
}

/// How a unit is held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hold {
    #[default]
    Out,
    InHand,
    Active,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Body {
    /// The unit's name in the game, which its picture is called after.
    pub unit: Arc<str>,
    pub health: Option<Resource>,
    pub mana: Option<Resource>,
    pub hold: Hold,
    pub action: Option<ActionId>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Strip {
    /// Those of the page that is shown.
    pub cells: Vec<Cell>,
    pub page: usize,
    /// What the button of each page does. Nothing for one page alone.
    pub pages: Vec<ActionId>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub unit: Arc<str>,
    pub health: Option<Resource>,
    pub mana: Option<Resource>,
    /// Whether it acts with the active unit.
    pub is_active: bool,
    pub action: Option<ActionId>,
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut list = stock.layout("DOTAHeroDisplay")?;
    let rows = element(root(&mut list)?, "HeroDisplayRowContainer")?;
    for row in 0..MAX_BODIES {
        let row = widget("DOTAHeroDisplayRow", format!("Body{row}"));
        rows.children.push(row);
    }
    doc.register(list)
}

struct Row {
    panel: PanelId,
    image: PanelId,
    health: PanelId,
    mana: PanelId,
}

struct Frame {
    panel: PanelId,
    health: PanelId,
    mana: PanelId,
}

pub(super) struct Squad {
    list: PanelId,
    rows: Vec<Row>,
    strip: PanelId,
    frames: Vec<Frame>,
    pages: Vec<PanelId>,
    portrait: PanelId,
    last: Option<SquadView>,
}

impl Squad {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let list = ui.named("HeroDisplay")?;
        let row = |at: usize| {
            let panel = ui.resolve(list, &format!("Body{at}"))?;
            Ok(Row {
                panel,
                image: ui.resolve(panel, "HeroDisplayImage")?,
                health: ui.resolve(panel, "HealthProgress")?,
                mana: ui.resolve(panel, "ManaProgress")?,
            })
        };
        let rows = (0..MAX_BODIES)
            .map(row)
            .collect::<Result<Vec<_>, Error>>()?;
        let strip = ui.named("multiunit")?;
        let frame = |at: usize| {
            let panel = ui.resolve(strip, &format!("Unit{at}"))?;
            Ok(Frame {
                panel,
                health: ui.resolve(panel, "HealthBar")?,
                mana: ui.resolve(panel, "ManaBar")?,
            })
        };
        let frames = (0..STRIP_CELLS)
            .map(frame)
            .collect::<Result<Vec<_>, Error>>()?;
        let page = |at: usize| ui.resolve(strip, &format!("PageButton{at}"));
        let pages = (0..STRIP_PAGES).map(page).collect::<Result<Vec<_>, _>>()?;
        let portrait = ui.named("PortraitGroup")?;
        Ok(Self {
            list,
            rows,
            strip,
            frames,
            pages,
            portrait,
            last: None,
        })
    }

    /// The panel of a cell of the page that is shown.
    pub fn cell(&self, at: usize) -> Option<PanelId> {
        self.frames.get(at).map(|frame| frame.panel)
    }

    /// The panel of a row of the list.
    pub fn body(&self, at: usize) -> Option<PanelId> {
        self.rows.get(at).map(|row| row.panel)
    }

    pub fn bind(&mut self, ui: &mut Ui, view: &SquadView) -> Result<(), Error> {
        if self.last.as_ref() == Some(view) {
            return Ok(());
        }
        ui.toggle(self.list, "Hidden", view.bodies.is_empty())?;
        for (at, row) in self.rows.iter().enumerate() {
            let body = view.bodies.get(at);
            ui.set_visible(row.panel, body.is_some())?;
            ui.bind_action(row.panel, body.and_then(|body| body.action))?;
            let Some(body) = body else {
                continue;
            };
            ui.bind_hero_image(row.image, Some(&body.unit), None)?;
            ui.set_progress(row.health, share(body.health))?;
            // The game keeps the mana of one that is gone as a full bar, and empties its health alone.
            let mana = body
                .mana
                .map_or(Some(crate::Ratio::ONE), |mana| share(Some(mana)));
            ui.set_progress(row.mana, mana)?;
            ui.toggle(row.panel, "Selected", body.hold == Hold::InHand)?;
            ui.toggle(row.panel, "MainSelected", body.hold == Hold::Active)?;
        }
        self.bind_strip(ui, view.strip.as_ref())?;
        self.last = Some(view.clone());
        Ok(())
    }

    fn bind_strip(&self, ui: &mut Ui, strip: Option<&Strip>) -> Result<(), Error> {
        ui.set_visible(self.strip, strip.is_some())?;
        ui.toggle(self.strip, "ShowMultiUnit", strip.is_some())?;
        ui.set_visible(self.portrait, strip.is_none())?;
        let cells = strip.map_or(&[][..], |strip| &strip.cells);
        let is_paged = strip.is_some_and(|strip| strip.pages.len() > 1);
        let count = if is_paged { STRIP_CELLS } else { cells.len() };
        ui.toggle(self.strip, "TwoColumns", count == 2)?;
        ui.toggle(self.strip, "ThreeColumns", (3..=6).contains(&count))?;
        for (at, frame) in self.frames.iter().enumerate() {
            let cell = cells.get(at);
            ui.toggle(frame.panel, "Hidden", cell.is_none())?;
            ui.bind_action(frame.panel, cell.and_then(|cell| cell.action))?;
            ui.set_scene_unit(frame.panel, cell.map(|cell| &*cell.unit))?;
            ui.toggle(
                frame.panel,
                "ActiveGroup",
                cell.is_some_and(|cell| cell.is_active),
            )?;
            if let Some(cell) = cell {
                ui.set_progress(frame.health, share(cell.health))?;
                ui.set_progress(frame.mana, share(cell.mana))?;
            }
        }
        for (at, &button) in self.pages.iter().enumerate() {
            let action = strip.and_then(|strip| strip.pages.get(at)).copied();
            ui.toggle(button, "ShowButton", action.is_some())?;
            ui.bind_action(button, action)?;
            let is_shown = strip.is_some_and(|strip| strip.page == at);
            ui.set_selected(button, is_shown)?;
        }
        Ok(())
    }
}

/// A unit without any, or one that is gone, has an empty bar.
fn share(resource: Option<Resource>) -> Option<crate::Ratio> {
    let share = resource.and_then(|resource| resource.share());
    share.or(Some(crate::Ratio::ZERO))
}
