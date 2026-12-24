//! The card that tells which orbs make which spell, over the slot of the ability that mixes them.
use crate::{
    ActionId, Document, Error, Image, LocKey, PanelId, Stock, Ui, UiText,
    stock::{element, root, widget},
};

/// How many kinds of orbs there are, and how many of them make a spell.
pub const ORB_KINDS: usize = 3;
pub const ORBS_OF_SPELL: usize = 3;
/// The stock names of the columns, by the orb that prevails in their spells, and how many spells
/// each has. The one that takes an orb of each kind stands under the second.
const COLUMNS: [(&str, usize); ORB_KINDS] = [
    ("SpellColumn0", 3),
    ("SpellColumn3", 4),
    ("SpellColumn6", 3),
];
const ORB_COLOURS: [&str; ORB_KINDS] = ["QuasColor", "WexColor", "ExortColor"];

/// The key that takes an orb.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrbKey {
    pub key: Option<UiText>,
    pub modifier: Option<UiText>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellRecipe {
    pub name: LocKey,
    pub icon: Option<Image>,
    /// Each of its orbs, by the number of its kind.
    pub orbs: [usize; ORBS_OF_SPELL],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpellCard {
    pub open: bool,
    pub shows_names: bool,
    /// The spells by the orb that prevails, from the top. Only an open card needs them.
    pub columns: [Vec<SpellRecipe>; ORB_KINDS],
    pub keys: [OrbKey; ORB_KINDS],
    pub toggle: ActionId,
    pub toggle_names: ActionId,
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut card = stock.layout("DOTASpellCard")?;
    let mut columns = widget("Panel", "SpellRow0".into());
    columns.classes.push("SpellRow".into());
    for (index, (name, spells)) in COLUMNS.into_iter().enumerate() {
        let mut column = widget("Panel", name.into());
        column.classes.push("SpellColumn".into());
        if (1..COLUMNS.len() - 1).contains(&index) {
            column.classes.push("SpellRowInsideBorder".into());
        }
        let spells = 0..spells;
        let rows = spells.map(|spell| widget("DOTASpellCardRow", format!("Spell{spell}")));
        column.children.extend(rows);
        columns.children.push(column);
    }
    let container = element(root(&mut card)?, "SpellRowContainer")?;
    container.children.push(columns);
    doc.register(stock.layout("DOTASpellCardRow")?)?;
    doc.register(card)
}

struct Row {
    panel: PanelId,
    icon: PanelId,
    keys: [KeyPanels; ORBS_OF_SPELL],
}

struct KeyPanels {
    container: PanelId,
    key: PanelId,
    modifier: PanelId,
}

pub(super) struct Card {
    card: PanelId,
    close: PanelId,
    names: PanelId,
    columns: Vec<Vec<Row>>,
    shown: Option<SpellCard>,
}

fn row(ui: &Ui, column: PanelId, spell: usize) -> Result<Row, Error> {
    let panel = ui.resolve(column, &format!("Spell{spell}"))?;
    let key = |orb: usize| -> Result<KeyPanels, Error> {
        Ok(KeyPanels {
            container: ui.resolve(panel, &format!("KeyContainer{orb}"))?,
            key: ui.resolve(panel, &format!("InvokeKey{orb}"))?,
            modifier: ui.resolve(panel, &format!("InvokeModifier{orb}"))?,
        })
    };
    Ok(Row {
        panel,
        icon: ui.resolve(panel, "AbilityIcon")?,
        keys: [key(0)?, key(1)?, key(2)?],
    })
}

impl Card {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let card = ui.named("InvokerSpellCard")?;
        let mut columns = Vec::new();
        for (name, spells) in COLUMNS {
            let column = ui.resolve(card, name)?;
            let rows: Result<Vec<_>, Error> = (0..spells).map(|n| row(ui, column, n)).collect();
            columns.push(rows?);
        }
        ui.set_visible(card, false)?;
        Ok(Self {
            card,
            close: ui.resolve(card, "CloseSpellCard")?,
            names: ui.resolve(card, "HideNames")?,
            columns,
            shown: None,
        })
    }

    pub fn bind(&mut self, ui: &mut Ui, now: Option<&SpellCard>) -> Result<(), Error> {
        if self.shown.as_ref() == now {
            return Ok(());
        }
        ui.set_visible(self.card, now.is_some())?;
        let is_open = now.is_some_and(|card| card.open);
        ui.toggle(self.card, "Hidden", !is_open)?;
        ui.pointer_active(self.card, is_open)?;
        if let Some(card) = now {
            ui.toggle(self.card, "HideNames", !card.shows_names)?;
            ui.bind_action(self.close, is_open.then_some(card.toggle))?;
            ui.bind_action(self.names, is_open.then_some(card.toggle_names))?;
            // A card that closes keeps its spells until it has faded.
            for (rows, spells) in self.columns.iter().zip(&card.columns).filter(|_| is_open) {
                for (index, row) in rows.iter().enumerate() {
                    tell(ui, row, spells.get(index), &card.keys)?;
                }
            }
        } else {
            ui.cancel_motion(self.card)?;
        }
        self.shown = now.cloned();
        Ok(())
    }
}

fn tell(
    ui: &mut Ui,
    row: &Row,
    spell: Option<&SpellRecipe>,
    keys: &[OrbKey; ORB_KINDS],
) -> Result<(), Error> {
    ui.set_visible(row.panel, spell.is_some())?;
    let Some(spell) = spell else { return Ok(()) };
    ui.bind_image(row.icon, spell.icon.clone())?;
    let name = UiText::Token(spell.name.clone());
    ui.string(row.panel, "ability_name", name)?;
    for (panels, &orb) in row.keys.iter().zip(&spell.orbs) {
        for (kind, colour) in ORB_COLOURS.into_iter().enumerate() {
            ui.toggle(panels.container, colour, kind == orb)?;
        }
        let key = keys.get(orb).ok_or(Error::InvalidBinding("unknown orb"))?;
        ui.toggle(panels.container, "HasModifier", key.modifier.is_some())?;
        ui.native_text(panels.key, key.key.clone())?;
        ui.native_text(panels.modifier, key.modifier.clone())?;
    }
    Ok(())
}
