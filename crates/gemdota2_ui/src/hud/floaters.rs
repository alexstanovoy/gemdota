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
}

impl FloaterKind {
    const ALL: [Self; 4] = [Self::Physical, Self::Magical, Self::Pure, Self::Gold];

    const fn class(self) -> &'static str {
        match self {
            Self::Physical => "FloaterPhysical",
            Self::Magical => "FloaterMagical",
            Self::Pure => "FloaterPure",
            Self::Gold => "FloaterGold",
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
    /// The plus before the coin of gold, empty before damage.
    sign: [PanelId; EDGES + 1],
    digits: [PanelId; EDGES + 1],
    /// What the digits say.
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
    let coin = node("Panel", "FloaterCoin", &["FloaterCoin"], Vec::new());
    let parts = vec![stack_xml("FloaterSign"), coin, stack_xml("FloaterDigits")];
    let row = node("Panel", "FloaterRow", &["FloaterRow"], parts);
    node("Panel", &format!("Floater{index}"), &["Floater"], vec![row])
}

/// A text over the dark copies that are its edge.
fn stack_xml(id: &str) -> Xml {
    let label = |class: &str| node("Label", class, &[class], Vec::new());
    let mut labels: Vec<Xml> = (0..EDGES)
        .map(|edge| label(&format!("FloaterEdge{edge}")))
        .collect();
    labels.push(label("FloaterNumber"));
    node("Panel", id, &["FloaterStack", id], labels)
}

/// The labels of a stack, the one in its own colour last.
fn stack(ui: &mut Ui, root: PanelId, id: &str) -> Result<[PanelId; EDGES + 1], Error> {
    let stack = ui.resolve(root, id)?;
    let mut labels = [ui.resolve(stack, "FloaterNumber")?; EDGES + 1];
    for (edge, label) in labels.iter_mut().take(EDGES).enumerate() {
        *label = ui.resolve(stack, &format!("FloaterEdge{edge}"))?;
    }
    for label in labels {
        ui.set_synth_native_text(label, None)?;
    }
    Ok(labels)
}

impl Floaters {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let mut slots = Vec::with_capacity(MAX_FLOATERS);
        for index in 0..MAX_FLOATERS {
            let root = ui.named(&format!("Floater{index}"))?;
            let sign = stack(ui, root, "FloaterSign")?;
            let digits = stack(ui, root, "FloaterDigits")?;
            ui.set_visible(root, false)?;
            slots.push(Slot {
                root,
                sign,
                digits,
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

    /// The panel that carries the digits of every number on screen, in the order they were given.
    pub fn shown<'a>(&'a self, ui: &'a Ui) -> impl Iterator<Item = &'a crate::Panel> {
        let numbers = self.shown.iter();
        let numbers = numbers.map(|&index| self.slots[index].digits[EDGES]);
        numbers.filter_map(|label| ui.panel(label).ok())
    }
}

impl Slot {
    fn bind(&mut self, ui: &mut Ui, floater: &Floater) -> Result<(), Error> {
        let written = (floater.kind, floater.amount);
        if self.written != Some(written) {
            let sign = match floater.kind {
                FloaterKind::Gold => "+",
                _ => "",
            };
            let amount = floater.amount.to_string();
            for (labels, text) in [(self.sign, sign), (self.digits, &amount)] {
                let text = PlayerText::new(text)?;
                for label in labels {
                    ui.set_synth_native_text(label, Some(UiText::Player(text.clone())))?;
                }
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
