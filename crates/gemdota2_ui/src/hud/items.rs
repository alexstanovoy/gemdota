//! What is done with items by hand: the stock menu of one, the picture that hangs at the pointer
//! while one is carried, and the stash.
use super::HUD_CSS_INCLUDE;
use crate::{
    ActionId, Document, Error, Image, LayoutUnit, PanelId, PanelPlacement, Stock, Ui, UiText,
    stock::{element, root, widget},
};
use heatel::panorama::{Attribute, StyleInclude};

/// An entry of the menu, by its button in the stock layout and the class that shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemEntry {
    ShowInShop,
    LockCombining,
    UnlockCombining,
    Sell,
    Disassemble,
    MarkForSell,
    UnmarkForSell,
    DropFromStash,
    MoveToStash,
}

impl ItemEntry {
    pub const ALL: [Self; 9] = [
        Self::ShowInShop,
        Self::LockCombining,
        Self::UnlockCombining,
        Self::Sell,
        Self::Disassemble,
        Self::MarkForSell,
        Self::UnmarkForSell,
        Self::DropFromStash,
        Self::MoveToStash,
    ];

    const fn button(self) -> &'static str {
        match self {
            Self::ShowInShop => "ShowInShop",
            Self::LockCombining => "CombineLock",
            Self::UnlockCombining => "CombineUnlock",
            Self::Sell => "Sell",
            Self::Disassemble => "Disassemble",
            Self::MarkForSell => "MarkForSell",
            Self::UnmarkForSell => "UnmarkForSell",
            Self::DropFromStash => "DropFromStash",
            Self::MoveToStash => "MoveToStash",
        }
    }

    const fn class(self) -> &'static str {
        match self {
            Self::ShowInShop => "bShowInShop",
            Self::LockCombining => "bShowCombineLock",
            Self::UnlockCombining => "bShowCombineUnlock",
            Self::Sell => "bSellable",
            Self::Disassemble => "bDisassemble",
            Self::MarkForSell => "bCanBeMarkedForSell",
            Self::UnmarkForSell => "bCanBeUnmarkedForSell",
            Self::DropFromStash => "bDropFromStash",
            Self::MoveToStash => "bMoveToStash",
        }
    }
}

/// The menu of an item: the slot it belongs to and what each of its entries does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemMenu {
    pub slot: usize,
    pub entries: Vec<(ItemEntry, ActionId)>,
}

/// An item that is carried from its slot, at the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CarriedItem {
    pub slot: usize,
    pub icon: Option<Image>,
    pub at: [LayoutUnit; 2],
}

/// What the hand does with items now. Slots are counted as the game counts them: the inventory,
/// the backpack and the stash.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemHandling {
    pub menu: Option<ItemMenu>,
    pub carried: Option<CarriedItem>,
}

/// The stash beside the shop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StashView {
    pub shown: bool,
    /// Whether the player reaches it.
    pub open: bool,
    pub name: Option<UiText>,
    pub take_all: Option<ActionId>,
}

const STASH_SLOTS: usize = 6;
/// How far below and right of the pointer the carried picture hangs.
const CARRY_OFFSET: i32 = 6;

/// Puts the contents of a context menu inside stock `context_menu_base` `#Contents` so
/// translucent button hover styles composite over its opaque dark backdrop as in Dota 7029.
pub(super) fn frame_context_menu(
    stock: &mut Stock<'_>,
    doc: &mut Document,
    kind: &str,
) -> Result<(), Error> {
    let mut framed = stock.load_path("panorama/layout/context_menus/context_menu_base.vxml_c")?;
    let mut inner = stock.layout(kind)?;
    let content = inner.root.take().ok_or(Error::NoRoot)?;
    framed.styles.extend(inner.styles);
    framed.styles.push(StyleInclude {
        path: HUD_CSS_INCLUDE.into(),
    });
    let outer = root(&mut framed)?;
    outer.kind = kind.into();
    // `ContextMenu` in `dotastyles` forces 100%x100% for the full-screen modal backdrop layer;
    // the anchored menu box itself sizes to fit `#Contents`.
    outer.classes.retain(|class| class != "ContextMenu");
    let contents = element(outer, "Contents")?;
    contents.classes.extend(content.classes);
    contents.children.extend(content.children);
    doc.register(framed)
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let mut stash = stock.layout("DOTAStash")?;
    let row = element(root(&mut stash)?, "stash_row")?;
    for slot in 0..STASH_SLOTS {
        let mut item = widget("DOTAAbilityPanel", format!("stash_slot_{slot}"));
        item.classes
            .extend(["InventoryItem", "Stash"].map(String::from));
        row.children.push(item);
    }
    doc.register(stash)?;
    frame_context_menu(stock, doc, "DOTAContextMenuInventoryItem")?;
    let hud = root(&mut doc.layout)?;
    hud.children
        .push(widget("DOTAContextMenuInventoryItem", "ItemMenu".into()));
    let mut carried = widget("Image", "CarriedItem".into());
    carried.attributes.push(Attribute {
        name: "hittest".into(),
        value: "false".into(),
    });
    hud.children.push(carried);
    Ok(())
}

pub(super) struct Items {
    menu: PanelId,
    entries: Vec<(ItemEntry, PanelId)>,
    carried: PanelId,
    /// The inventory, the backpack and the stash, slot by slot.
    slots: Vec<PanelId>,
    /// Where the classes go that dim the other slots.
    scopes: Vec<PanelId>,
    stash: PanelId,
    take_all: PanelId,
    last: Option<(ItemHandling, StashView)>,
}

impl Items {
    pub fn new(ui: &mut Ui, slots: Vec<PanelId>) -> Result<Self, Error> {
        let menu = ui.named("ItemMenu")?;
        let entry = |entry: ItemEntry| Ok((entry, ui.resolve(menu, entry.button())?));
        let entries: Result<Vec<_>, Error> = ItemEntry::ALL.into_iter().map(entry).collect();
        let entries = entries?;
        let carried = ui.named("CarriedItem")?;
        let scopes = ["inventory", "stash"].map(|name| ui.named(name));
        let stash = ui.named("stash")?;
        let take_all = ui.resolve(stash, "grab_all_button")?;
        ui.set_visible(menu, false)?;
        ui.set_visible(carried, false)?;
        Ok(Self {
            menu,
            entries,
            carried,
            slots,
            scopes: scopes.into_iter().flatten().collect(),
            stash,
            take_all,
            last: None,
        })
    }

    /// Whether a point of the screen is on the open menu.
    pub fn is_on_menu(&self, ui: &Ui, point: [LayoutUnit; 2]) -> bool {
        let menu = ui.panel(self.menu).ok();
        menu.is_some_and(|menu| menu.geometry.visible && menu.geometry.bounds().contains(point))
    }

    pub fn bind(
        &mut self,
        ui: &mut Ui,
        now: &ItemHandling,
        stash: &StashView,
    ) -> Result<(), Error> {
        let last = self.last.as_ref();
        if last.is_some_and(|(handling, before)| (handling, before) == (now, stash)) {
            return Ok(());
        }
        self.bind_stash(ui, stash)?;
        let menu = now.menu.as_ref().map(|menu| menu.slot);
        let carried = now.carried.as_ref().map(|item| item.slot);
        for (slot, &panel) in self.slots.iter().enumerate() {
            ui.toggle(panel, "ShowingItemContextMenu", menu == Some(slot))?;
            ui.toggle(panel, "dragging_from", carried == Some(slot))?;
        }
        for &scope in &self.scopes {
            ui.toggle(scope, "SomeItemContextMenuOpen", menu.is_some())?;
        }
        self.bind_menu(ui, now.menu.as_ref())?;
        self.bind_carried(ui, now.carried.as_ref())?;
        self.last = Some((now.clone(), stash.clone()));
        Ok(())
    }

    fn bind_stash(&self, ui: &mut Ui, stash: &StashView) -> Result<(), Error> {
        ui.set_visible(self.stash, stash.shown)?;
        ui.toggle(self.stash, "StashVisible", stash.shown)?;
        ui.toggle(self.stash, "StashActive", stash.open)?;
        if let Some(name) = &stash.name {
            ui.string(self.stash, "stash_name", name.clone())?;
        }
        ui.bind_action(self.take_all, stash.take_all)
    }

    /// The menu stands beside its slot, in the middle of it, and wholly on the screen.
    fn bind_menu(&self, ui: &mut Ui, menu: Option<&ItemMenu>) -> Result<(), Error> {
        ui.set_visible(self.menu, menu.is_some())?;
        let Some(menu) = menu else {
            return Ok(());
        };
        for &(entry, button) in &self.entries {
            let found = menu.entries.iter().find(|(shown, _)| *shown == entry);
            ui.toggle(self.menu, entry.class(), found.is_some())?;
            ui.bind_action(button, found.map(|&(_, action)| action))?;
        }
        ui.flush();
        let Some(&slot) = self.slots.get(menu.slot) else {
            return Ok(());
        };
        let slot = ui.panel(slot)?.geometry.bounds();
        let size = ui.panel(self.menu)?.geometry.rect.size;
        let screen = ui.panel(ui.root())?.geometry.rect;
        let middle = slot.origin[1] + slot.size[1].scaled(1, 2);
        let lowest = screen.end(1) - size[1];
        let top = (middle - size[1].scaled(1, 2))
            .min(lowest)
            .max(LayoutUnit::ZERO);
        let right = slot.end(0) + LayoutUnit::px(1);
        let left = right.min(screen.end(0) - size[0]);
        ui.set_panel_placement(
            self.menu,
            PanelPlacement {
                margin_left: Some(left),
                margin_top: Some(top),
                ..PanelPlacement::default()
            },
        )
    }

    fn bind_carried(&self, ui: &mut Ui, item: Option<&CarriedItem>) -> Result<(), Error> {
        ui.set_visible(self.carried, item.is_some())?;
        let Some(item) = item else {
            return ui.bind_image(self.carried, None);
        };
        ui.bind_image(self.carried, item.icon.clone())?;
        let offset = LayoutUnit::px(CARRY_OFFSET);
        ui.set_panel_placement(
            self.carried,
            PanelPlacement {
                margin_left: Some(item.at[0] + offset),
                margin_top: Some(item.at[1] + offset),
                ..PanelPlacement::default()
            },
        )
    }
}
