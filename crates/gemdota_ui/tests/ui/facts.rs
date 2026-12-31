//! What a server tells of a match and its items that the HUD has a place of its own for, bound into
//! the installed layouts: the banner of a pause, and what an item waits for.
use super::real::install;
use gemdota_ui::{
    DocumentId, Image, PanelId, TextureId, Ui, UiTime, Viewport,
    hud::{Cooldown, Hud, HudFacts, Inventory, ItemId, ItemSlot, Paused},
};

fn at(micros: u64) -> UiTime {
    UiTime::from_micros(micros)
}

fn mount(id: u32) -> Hud {
    let stock = install().mount(
        DocumentId::new(id).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    );
    Hud::mount(stock, 6).unwrap()
}

fn find(ui: &Ui, name: &str) -> PanelId {
    ui.resolve(ui.root(), name).unwrap()
}

#[test]
fn the_banner_of_a_pause_comes_with_it_and_counts_the_seconds_until_the_match_goes_on() {
    let mut hud = mount(75);
    let mut told = |now: u64, paused| {
        let facts = HudFacts {
            paused,
            ..HudFacts::default()
        };
        hud.bind(at(now), &facts).unwrap();
        hud.bind(at(now + 500_000), &facts).unwrap();
        let banner = hud.ui.panel(find(&hud.ui, "PausedInfo")).unwrap();
        let is_shown = banner.geometry.visible;
        let says = |name| {
            let label = hud.ui.panel(find(&hud.ui, name)).unwrap();
            let text = label.text.clone().filter(|_| label.geometry.visible);
            text.unwrap_or_default()
        };
        is_shown.then(|| (says("PausedLabel"), says("PausedCountdownLabel")))
    };
    assert_eq!(told(1_000_000, None), None);
    let paused = told(2_000_000, Some(Paused::ForPlayers)).expect("a banner");
    assert!(!paused.0.is_empty() && paused.1.is_empty(), "{paused:?}");
    let counting = [3, 2].map(|left| {
        let now = 5_000_000 - u64::from(left) * 1_000_000;
        told(now + 1_000_000, Some(Paused::Resuming(left)))
    });
    let seconds = counting.map(|told| told.expect("a banner").1);
    assert_eq!(seconds, ["3", "2"]);
    assert_eq!(told(9_000_000, None), None);
}

/// The game shrinks each second of the countdown, and there is none in a pause that nobody ends.
#[test]
fn a_pause_that_nobody_ends_starts_no_countdown() {
    let mut hud = mount(77);
    let mut is_shrinking = |now: u64, paused| {
        let facts = HudFacts {
            paused: Some(paused),
            ..HudFacts::default()
        };
        hud.bind(at(now), &facts).unwrap();
        let label = find(&hud.ui, "PausedCountdownLabel");
        let classes = &hud.ui.panel(label).unwrap().classes;
        classes.iter().any(|class| class == "ShrinkCountdown")
    };
    assert!(!is_shrinking(1_000_000, Paused::ForPlayers));
    assert!(is_shrinking(2_000_000, Paused::Resuming(3)));
}

/// An item just out of the backpack has the red clock of the game, and one that lies in it is grey.
#[test]
fn an_item_that_the_backpack_keeps_from_use_is_marked_as_the_game_marks_it() {
    let mut hud = mount(76);
    let mut inventory = Inventory::default();
    let held = |n| ItemSlot {
        content: ItemId::new(n),
        icon: Some(Image::loaded(TextureId::new(1).unwrap(), [32, 32]).unwrap()),
        learned: true,
        ..ItemSlot::default()
    };
    inventory.items[0] = ItemSlot {
        muted: true,
        cooldown: Some(Cooldown {
            remaining_micros: 3_000_000,
            duration_micros: 6_000_000,
        }),
        ..held(1)
    };
    inventory.items[1] = held(2);
    inventory.items[6] = ItemSlot {
        inactive: true,
        ..held(3)
    };
    let facts = HudFacts {
        inventory,
        ..HudFacts::default()
    };
    hud.bind(at(1000), &facts).unwrap();
    let classes = |slot: usize| {
        let slot = find(&hud.ui, &format!("inventory_slot_{slot}"));
        let classes = &hud.ui.panel(slot).unwrap().classes;
        ["muted", "ability_muted", "inactive_item"].map(|own| classes.iter().any(|c| c == own))
    };
    assert_eq!(classes(0), [true, true, false]);
    assert_eq!(classes(1), [false; 3]);
    assert_eq!(classes(6), [false, false, true]);
}
