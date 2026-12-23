//! The pool of labels that shows damage dealt and gold earned over the units they belong to. What
//! is shown, where and for how long is up to the client: this only draws it.
use super::world_bars::node;
use crate::{Error, PanelId, PanelPlacement, PlayerText, Ratio, Ui, UiText};
use heatel::panorama::Panel as Xml;

/// The most numbers on screen at once.
pub const MAX_FLOATERS: usize = 48;

/// The size of `.Floater` in `floaters.css`.
const ROOT: [i32; 2] = [160, 40];
const EDGES: usize = 4;

/// What a number counts, which decides its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FloaterKind {
    Physical,
    Magical,
    Pure,
    Gold,
    Heal,
    Mana,
}

impl FloaterKind {
    const ALL: [Self; 6] = [
        Self::Physical,
        Self::Magical,
        Self::Pure,
        Self::Gold,
        Self::Heal,
        Self::Mana,
    ];

    /// Whether it takes something from its unit, and is written without a plus.
    #[must_use]
    pub const fn is_damage(self) -> bool {
        matches!(self, Self::Physical | Self::Magical | Self::Pure)
    }

    const fn class(self) -> &'static str {
        match self {
            Self::Physical => "FloaterPhysical",
            Self::Magical => "FloaterMagical",
            Self::Pure => "FloaterPure",
            Self::Gold => "FloaterGold",
            Self::Heal => "FloaterHeal",
            Self::Mana => "FloaterMana",
        }
    }
}

/// One number on screen this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Floater {
    /// Which of the [`MAX_FLOATERS`] labels shows it. A number that keeps its label is written
    /// again only when it changes, whatever others come and go.
    pub label: usize,
    /// Where its middle is, in physical Q26.6 pixels.
    pub center_q6: [i32; 2],
    pub kind: FloaterKind,
    pub amount: u32,
    pub critical: bool,
    pub scale: Ratio,
    pub opacity: Ratio,
}

struct Slot {
    root: PanelId,
    /// The dark copies that are the edge of the number, and the number in its own colour last.
    labels: [PanelId; EDGES + 1],
    /// What the labels say.
    written: Option<(FloaterKind, u32)>,
}

pub(super) struct Floaters {
    slots: Vec<Slot>,
    /// The slots on screen, in the order of the numbers they were given.
    shown: Vec<usize>,
}

pub(super) fn compose(tree: &mut Xml) {
    tree.children.extend((0..MAX_FLOATERS).map(floater_xml));
}

fn floater_xml(index: usize) -> Xml {
    let label = |id: &str| node("Label", id, &[id], Vec::new());
    let mut labels: Vec<Xml> = (0..EDGES)
        .map(|edge| label(&format!("FloaterEdge{edge}")))
        .collect();
    labels.push(label("FloaterNumber"));
    let stack = node("Panel", "FloaterStack", &["FloaterStack"], labels);
    let id = format!("Floater{index}");
    node("Panel", &id, &["Floater"], vec![stack])
}

impl Floaters {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let mut slots = Vec::with_capacity(MAX_FLOATERS);
        for index in 0..MAX_FLOATERS {
            let root = ui.named(&format!("Floater{index}"))?;
            let number = ui.resolve(root, "FloaterNumber")?;
            let mut labels = [number; EDGES + 1];
            for (edge, label) in labels.iter_mut().take(EDGES).enumerate() {
                *label = ui.resolve(root, &format!("FloaterEdge{edge}"))?;
            }
            for label in labels {
                ui.set_synth_native_text(label, None)?;
            }
            ui.set_visible(root, false)?;
            slots.push(Slot {
                root,
                labels,
                written: None,
            });
        }
        let shown = Vec::with_capacity(MAX_FLOATERS);
        Ok(Self { slots, shown })
    }

    pub fn bind(&mut self, ui: &mut Ui, floaters: &[Floater]) -> Result<(), Error> {
        for &index in &self.shown {
            if floaters.iter().all(|floater| floater.label != index) {
                ui.set_visible(self.slots[index].root, false)?;
            }
        }
        self.shown.clear();
        for floater in floaters.iter().take(MAX_FLOATERS) {
            let slot = self.slots.get_mut(floater.label);
            slot.ok_or(Error::Limit("numbers"))?.bind(ui, floater)?;
            self.shown.push(floater.label);
        }
        Ok(())
    }

    /// The panel that carries the text of every number on screen, in the order they were given.
    pub fn shown<'a>(&'a self, ui: &'a Ui) -> impl Iterator<Item = &'a crate::Panel> {
        let numbers = self.shown.iter();
        let numbers = numbers.map(|&index| self.slots[index].labels[EDGES]);
        numbers.filter_map(|label| ui.panel(label).ok())
    }
}

impl Slot {
    fn bind(&mut self, ui: &mut Ui, floater: &Floater) -> Result<(), Error> {
        let written = (floater.kind, floater.amount);
        if self.written != Some(written) {
            let sign = if floater.kind.is_damage() { "" } else { "+" };
            let text = PlayerText::new(&format!("{sign}{}", floater.amount))?;
            for label in self.labels {
                ui.set_synth_native_text(label, Some(UiText::Player(text.clone())))?;
            }
            for kind in FloaterKind::ALL {
                ui.toggle(self.root, kind.class(), kind == floater.kind)?;
            }
            self.written = Some(written);
        }
        ui.toggle(self.root, "FloaterCritical", floater.critical)?;
        let [x, y] = floater.center_q6;
        let [x, y] = ui.viewport().point_q6(x, y);
        let half = ROOT.map(|size| crate::LayoutUnit::px(size / 2));
        ui.set_panel_placement(
            self.root,
            PanelPlacement {
                margin_left: Some(x - half[0]),
                margin_top: Some(y - half[1]),
                scale: Some(floater.scale),
                opacity: Some(floater.opacity),
                ..PanelPlacement::default()
            },
        )?;
        ui.set_visible(self.root, true)
    }
}
