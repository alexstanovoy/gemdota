//! The pool of labels that shows damage dealt and gold earned over the units they belong to. What
//! is shown, where and for how long is up to the client: this only draws it.
use super::world_bars::node;
use crate::{Error, PanelId, PanelPlacement, PlayerText, Ratio, Ui, UiText};
use heatel::panorama::Panel as Xml;

/// The most numbers on screen at once.
pub const MAX_FLOATERS: usize = 48;

/// The size of `.Floater` in `floaters.css`.
const ROOT: [i32; 2] = [320, 80];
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
    labels: [PanelId; EDGES + 1],
    /// What the labels say.
    written: Option<(FloaterKind, u32)>,
}

pub(super) struct Floaters {
    slots: Vec<Slot>,
    shown: usize,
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
    let coin = node("Panel", "FloaterCoin", &["FloaterCoin"], Vec::new());
    let stack = node("Panel", "FloaterStack", &["FloaterStack"], labels);
    let row = node("Panel", "FloaterRow", &["FloaterRow"], vec![coin, stack]);
    node("Panel", &format!("Floater{index}"), &["Floater"], vec![row])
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
        Ok(Self { slots, shown: 0 })
    }

    pub fn bind(&mut self, ui: &mut Ui, floaters: &[Floater]) -> Result<(), Error> {
        let count = floaters.len().min(self.slots.len());
        for slot in &self.slots[count..self.shown.max(count)] {
            ui.set_visible(slot.root, false)?;
        }
        for (slot, floater) in self.slots.iter_mut().zip(floaters) {
            slot.bind(ui, floater)?;
        }
        self.shown = count;
        Ok(())
    }

    /// The text of every number on screen and the panel that carries it, in the order drawn.
    pub fn shown<'a>(&'a self, ui: &'a Ui) -> impl Iterator<Item = &'a crate::Panel> {
        let numbers = self.slots[..self.shown]
            .iter()
            .map(|slot| slot.labels[EDGES]);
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
