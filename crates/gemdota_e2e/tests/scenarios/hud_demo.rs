//! The tools of the hero demo as a hand uses them: the panel at the left, and a shop that gives
//! things to whichever hero is selected. What they must look like was measured on build 7029.
use super::{
    hud_heroes::{colourfulness, demo_of, expect_that, hover, panel, place, place_of, texts},
    screen::Screen,
};
use dotaoss_proto::{
    Attribute, Cheat, EntityId, HeroId, ItemId, ItemSlot, SlotId, Target, Team, UnitView,
};
use gemdota_engine::api::{Action, AllyClick, Gesture, Input, Phase};
use gemdota_testkit::{Expected, expect};
use gemdota_ui::{PanelId, hud::Hud};

const PANEL: &str = "HudHeroDemoRoot";

fn now(screen: &Screen) -> gemdota_engine::api::Instant {
    super::screen::at(screen.now)
}

pub(super) fn wait(screen: &mut Screen, frames: usize) {
    for _ in 0..frames {
        screen.settle();
    }
}

fn pixel_of(screen: &Screen, id: PanelId) -> [u32; 2] {
    let [x, y, width, height] = place_of(screen.ui(), id);
    [(x + width / 2) as u32, (y + height / 2) as u32]
}

pub(super) fn press(screen: &mut Screen, id: PanelId) {
    for gesture in [Gesture::Move, Gesture::Down, Gesture::Up] {
        let pixel = pixel_of(screen, id);
        screen.hand(gesture, pixel);
        screen.settle();
    }
    wait(screen, 14);
}

/// The control of the demo panel that calls `handler`.
fn control(screen: &Screen, handler: &str) -> PanelId {
    let ui = screen.ui();
    let mut rows = ui.descendants(panel(ui, &[PANEL])).unwrap().iter();
    let found = rows.find(|row| {
        let call = row.attr("onactivate");
        call.is_some_and(|call| call.contains(handler))
    });
    found.expect(handler).id
}

pub(super) fn press_control(screen: &mut Screen, handler: &str) {
    let id = control(screen, handler);
    press(screen, id);
}

pub(super) fn type_in(screen: &mut Screen, letters: &str) {
    for letter in letters.to_ascii_uppercase().chars() {
        let code = format!("Key{letter}");
        screen.key(&code, Default::default(), true);
        screen.key(&code, Default::default(), false);
        screen.settle();
    }
    wait(screen, 14);
}

fn press_escape(screen: &mut Screen) {
    screen.key("Escape", Default::default(), true);
    screen.key("Escape", Default::default(), false);
    wait(screen, 14);
}

/// A hero as the player sees it now.
pub(super) fn hero(screen: &Screen, hero: HeroId) -> UnitView {
    let seen = screen.presenter.match_snapshot(now(screen));
    let frame = seen.frame.as_ref().expect("a match is on");
    let mut units = frame.units().map(|unit| unit.observation());
    let found = units.find(|unit| unit.hero == Some(hero));
    found.expect("the hero is in sight").clone()
}

pub(super) fn select(screen: &mut Screen, id: EntityId) {
    let moment = now(screen);
    let seen = screen.presenter.match_snapshot(moment);
    let stamp = seen.frame.as_ref().unwrap().presented();
    let selected = screen.presenter.input(moment, Input::Select(stamp, id));
    selected.expect("select the unit");
    wait(screen, 2);
}

/// The cards of the hero picker that are shown, column by column.
fn cards(screen: &Screen) -> Vec<Vec<PanelId>> {
    let ui = screen.ui();
    let column = |index| {
        let column = panel(ui, &[PANEL, "HeroList", &format!("DemoHeroes{index}")]);
        let rows = ui.descendants(column).unwrap().iter();
        rows.filter(|row| row.parent == Some(column) && row.geometry.visible)
            .map(|row| row.id)
            .collect()
    };
    (0..4).map(column).collect()
}

/// The heroes as the picker has them: by their attributes, and by name.
fn picker_order(screen: &Screen) -> [Vec<HeroId>; 4] {
    let locale = screen.ui().locale();
    let attributes = [
        Some(Attribute::Strength),
        Some(Attribute::Agility),
        Some(Attribute::Intelligence),
        None,
    ];
    attributes.map(|attribute| {
        let heroes = dotaoss_core::HEROES.iter();
        let mut heroes: Vec<_> = heroes
            .filter(|hero| hero.unit.primary == attribute)
            .map(|hero| {
                let name = locale.token(hero.key).unwrap();
                (locale.get(&name).unwrap().to_lowercase(), hero.id)
            })
            .collect();
        heroes.sort();
        heroes.into_iter().map(|(_, id)| id).collect()
    })
}

fn card(screen: &Screen, hero: HeroId) -> PanelId {
    let order = picker_order(screen);
    let place = order.iter().enumerate().find_map(|(column, heroes)| {
        let row = heroes.iter().position(|&id| id == hero)?;
        Some((column, row))
    });
    let (column, row) = place.unwrap();
    cards(screen)[column][row]
}

/// Has the demo add a hero, which stands beside the player's own.
fn add(screen: &mut Screen, id: HeroId, side: &str) {
    press_control(screen, "ToggleHeroPicker");
    let card = card(screen, id);
    press(screen, card);
    press_control(screen, side);
    let added = hero(screen, id).id;
    select(screen, added);
}

pub(super) fn item(key: &str) -> ItemId {
    dotaoss_core::item_by_key(key).expect(key)
}

pub(super) fn has(screen: &Screen, id: HeroId, item: ItemId) -> bool {
    let unit = hero(screen, id);
    unit.items.iter().flatten().any(|held| held.id == item)
}

/// The cell of the open shop that has an item, in a tier if it is a neutral one.
pub(super) fn cell(screen: &Screen, key: &str, tier: Option<u8>) -> PanelId {
    let hud = screen.presenter.client().match_hud().unwrap().hud();
    find_cell(hud, key, tier).unwrap_or_else(|| panic!("the shop does not show {key}"))
}

pub(super) fn find_cell(hud: &Hud, key: &str, tier: Option<u8>) -> Option<PanelId> {
    let wanted = u32::from(item(key).0) + 1;
    let rows = hud
        .ui
        .descendants(panel(&hud.ui, &["shop"]))
        .unwrap()
        .iter();
    let mut cells = rows.filter(|row| row.kind == "DOTAShopItem" && row.geometry.visible);
    let found = cells.find(|row| {
        let product = hud.shop_product_at_panel(row.id);
        product.is_some_and(|product| {
            product.id.get() == wanted && product.neutral.map(|shelf| shelf.tier) == tier
        })
    });
    found.map(|row| row.id)
}

pub(super) fn point_at(screen: &mut Screen, id: PanelId) {
    let pixel = pixel_of(screen, id);
    screen.hand(Gesture::Move, pixel);
    wait(screen, 30);
}

/// Takes an item out of the shop with the right button.
pub(super) fn take(screen: &mut Screen, key: &str, tier: Option<u8>) {
    let pixel = pixel_of(screen, cell(screen, key, tier));
    screen.hand(Gesture::Move, pixel);
    screen.settle();
    screen.hand(Gesture::Context(AllyClick::Follow), pixel);
    wait(screen, 14);
}

pub(super) fn open_shop(screen: &mut Screen, tab: &str) {
    screen.click(&["quickbuy", "ShopButton"], 30);
    screen.click(&["shop", tab], 30);
}

/// What the tooltip of an item of the shop says.
pub(super) fn told_in_shop(screen: &mut Screen, key: &str) -> Vec<String> {
    open_shop(screen, "GridUpgradesTab");
    let hud = screen.presenter.client().match_hud().unwrap().hud();
    if find_cell(hud, key, None).is_none() {
        screen.click(&["shop", "GridBasicsTab"], 30);
    }
    let id = cell(screen, key, None);
    point_at(screen, id);
    texts(screen.ui(), &["Tooltips"])
}

#[test]
fn a_hero_is_picked_with_a_click_before_anything_is_typed() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    press_control(&mut screen, "ToggleHeroPicker");
    screen.save("demo_picker");
    expect(
        place(screen.ui(), &[PANEL, "HeroPicker"]),
        Expected::contract("the picker is where Dota has it", [280, 140, 960, 604]),
    );
    let columns = cards(&screen);
    let sizes = picker_order(&screen).map(|heroes| heroes.len());
    expect(
        columns.iter().map(Vec::len).collect::<Vec<_>>(),
        Expected::contract(
            "each attribute has a column of all its heroes",
            sizes.to_vec(),
        ),
    );
    let first = columns.iter().map(|column| {
        let [x, y, width, height] = place_of(screen.ui(), column[0]);
        // A picture stands in a card with 4 pixels around.
        [x + 4, y + 4, width - 8, height - 8]
    });
    expect(
        first.collect::<Vec<_>>(),
        Expected::contract(
            "the first pictures are where Dota has them",
            [304, 554, 804, 1054].map(|x| [x, 224, 48, 48]).to_vec(),
        ),
    );
    let lina = card(&screen, HeroId::LINA);
    press(&mut screen, lina);
    screen.save("demo_picked");
    expect(
        texts(screen.ui(), &[PANEL, "SpawnHeroButton"]),
        Expected::contract("the click picks the hero", vec!["LINA".to_owned()]),
    );
    let picker = panel(screen.ui(), &[PANEL, "SelectHeroContainer"]);
    expect(
        screen.ui().panel(picker).unwrap().geometry.visible,
        Expected::contract("the picker closes with it", false),
    );
}

#[test]
fn the_picker_shows_a_hero_large_beside_its_card() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    press_control(&mut screen, "ToggleHeroPicker");
    let drow = card(&screen, HeroId::DROW_RANGER);
    point_at(&mut screen, drow);
    screen.save("demo_picker_card");
    expect(
        texts(screen.ui(), &["Tooltips"]),
        Expected::contract(
            "the card has the hero's name",
            vec!["DROW RANGER".to_owned()],
        ),
    );
    expect(
        place(screen.ui(), &["DOTATooltipHeroWindow", "HeroPanel"]),
        Expected::contract("the picture is where Dota has it", [695, 176, 192, 256]),
    );
    let colour = colourfulness(&screen, [745, 226, 92, 128]);
    expect_that(
        colour,
        colour > 25,
        "the picture has the colours of the hero",
    );
}

#[test]
fn a_search_dims_the_heroes_that_it_does_not_find() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    press_control(&mut screen, "ToggleHeroPicker");
    type_in(&mut screen, "ax");
    screen.save("demo_picker_search");
    let order = picker_order(&screen);
    let cards = cards(&screen);
    let picture = |card: PanelId| {
        let [x, y, width, height] = place_of(screen.ui(), card);
        [x + 5, y + 5, width - 10, height - 10]
    };
    let mut found = Vec::new();
    for (hero, card) in order.iter().flatten().zip(cards.iter().flatten()) {
        if colourfulness(&screen, picture(*card)) > 20 {
            found.push(*hero);
        }
    }
    // Drow Ranger goes by the name of Traxex.
    let wanted = vec![HeroId::AXE, HeroId::DROW_RANGER];
    expect(
        found,
        Expected::contract("only what players call so keeps its colours", wanted),
    );
    let [x, y, ..] = picture(card(&screen, HeroId::AXE));
    let glow = screen.colours([x + 15, y - 5, 10, 3]);
    let [r, _, b] = glow[glow.len() / 2];
    expect_that(glow, r > b + 40, "a hero that is found has a yellow glow");
}

#[test]
fn escape_leaves_the_search_of_the_picker_before_it_closes_it() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    press_control(&mut screen, "ToggleHeroPicker");
    type_in(&mut screen, "ax");
    let state = |screen: &Screen| {
        let ui = screen.ui();
        let picker = panel(ui, &[PANEL, "SelectHeroContainer"]);
        let search = panel(ui, &[PANEL, "HeroSearchTextEntry"]);
        let is_open = ui.panel(picker).unwrap().geometry.visible;
        (is_open, ui.panel(search).unwrap().state.selected)
    };
    let mut seen = vec![state(&screen)];
    for _ in 0..2 {
        press_escape(&mut screen);
        seen.push(state(&screen));
    }
    let wanted = vec![(true, true), (true, false), (false, false)];
    expect(
        seen,
        Expected::contract("the search is left, then the picker", wanted),
    );
}

#[test]
fn the_shop_of_the_demo_gives_to_the_hero_that_is_selected() {
    let _gpu = super::gpu_permit();
    let bar = item("item_black_king_bar");
    for (side, spawn) in [("enemy", "SpawnEnemy"), ("ally", "SpawnAlly")] {
        let mut screen = demo_of(HeroId::AXE);
        add(&mut screen, HeroId::LINA, spawn);
        open_shop(&mut screen, "GridUpgradesTab");
        take(&mut screen, "item_black_king_bar", None);
        screen.save(&format!("demo_shop_{side}"));
        expect(
            [HeroId::LINA, HeroId::AXE].map(|id| has(&screen, id, bar)),
            Expected::contract("only the selected hero has it", [true, false]),
        );
        let slot = place(screen.ui(), &["inventory_slot_0"]);
        let colour = colourfulness(&screen, slot);
        expect_that((side, colour), colour > 20, "the slot shows the item");
    }
}

#[test]
fn the_shop_of_the_demo_serves_the_players_own_hero_once_it_is_selected_again() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    add(&mut screen, HeroId::LINA, "SpawnEnemy");
    let own = hero(&screen, HeroId::AXE).id;
    select(&mut screen, own);
    open_shop(&mut screen, "GridUpgradesTab");
    take(&mut screen, "item_black_king_bar", None);
    screen.save("demo_shop_own");
    let bar = item("item_black_king_bar");
    expect(
        [HeroId::LINA, HeroId::AXE].map(|id| has(&screen, id, bar)),
        Expected::contract("only the selected hero has it", [false, true]),
    );
}

/// An illusion can hold nothing that it is given, and the demo gives to heroes alone.
#[test]
fn the_shop_of_the_demo_serves_the_players_own_hero_while_its_illusion_is_selected() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    let manta = item("item_manta");
    screen.act(Action::Setup(Cheat::Item { item: manta }));
    screen.act(Action::Use(ItemSlot::of::<0>(), Target::None));
    wait(&mut screen, 60);
    let bodies = |screen: &Screen| {
        let seen = screen.presenter.match_snapshot(now(screen));
        let units = seen.frame.as_ref().expect("a match is on").units();
        let units = units.map(|unit| unit.observation().clone());
        let (illusions, own): (Vec<_>, Vec<_>) = units
            .filter(|unit| unit.hero == Some(HeroId::AXE))
            .partition(|unit| unit.is_illusion);
        (own, illusions)
    };
    let (own, illusions) = bodies(&screen);
    expect(
        (own.len(), illusions.len()),
        Expected::contract("Manta Style makes two illusions", (1, 2)),
    );
    select(&mut screen, illusions[0].id);
    open_shop(&mut screen, "GridBasicsTab");
    take(&mut screen, "item_branches", None);
    for button in ["GridNeutralsTab", "ViewAllButton"] {
        screen.click(&["shop", button], 30);
    }
    take(&mut screen, "item_chipped_vest", Some(1));
    screen.save("demo_shop_illusion");
    let (own, illusions) = bodies(&screen);
    let holds = |unit: &UnitView| {
        let mut items = unit.items.iter().flatten();
        let has_branch = items.any(|held| held.id == item("item_branches"));
        (has_branch, unit.neutral.and_then(|held| held.artifact))
    };
    expect(
        holds(&own[0]),
        Expected::contract(
            "the hero has what was taken",
            (true, Some(item("item_chipped_vest"))),
        ),
    );
    expect_that(
        illusions.iter().map(holds).collect::<Vec<_>>(),
        illusions.iter().all(|unit| !holds(unit).0),
        "its illusions do not",
    );
}

#[test]
fn the_neutrals_tab_tells_how_the_side_crafts_and_lists_all_items() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    add(&mut screen, HeroId::LINA, "SpawnAlly");
    open_shop(&mut screen, "GridNeutralsTab");
    screen.save("demo_neutrals_crafting");
    let told = texts(screen.ui(), &["shop", "TeamNeutralItems"]);
    let head = "CRAFTING STATUS/TIER 1/0:00+/TIER 2/15:00+/TIER 3/30:00+/TIER 4/50:00+/\
                VIEW ALL NEUTRAL ITEMS/MADSTONE";
    expect(
        told[..11].join("/"),
        Expected::contract("the page tells when each tier opens", head.to_owned()),
    );
    let lines = |screen: &Screen| {
        let ui = screen.ui();
        let holder = panel(ui, &["shop", "Team0TimelineHolder"]);
        let rows = ui.descendants(holder).unwrap().iter();
        rows.filter(|row| row.parent == Some(holder) && row.geometry.visible)
            .count()
    };
    expect(
        lines(&screen),
        Expected::contract("each hero of the side has a line", 2),
    );

    screen.click(&["shop", "ViewAllButton"], 30);
    screen.save("demo_neutrals_all");
    let shown = |screen: &Screen, list: &str, column: usize| {
        let ui = screen.ui();
        let rows = ui
            .descendants(panel(ui, &["shop", "GridNeutralItems"]))
            .unwrap();
        let lists = rows.iter().filter(|row| row.name.as_deref() == Some(list));
        let list = lists.map(|row| row.id).nth(column).unwrap();
        let cells = ui.descendants(list).unwrap().iter();
        let cells = cells.filter(|row| row.kind == "DOTAShopItem" && row.geometry.visible);
        let colours = cells.map(|row| colourfulness(screen, place_of(ui, row.id)));
        colours.filter(|&colour| colour > 5).count()
    };
    let tiers = |list| [0, 1, 2, 3].map(|tier| shown(&screen, list, tier));
    expect(
        (tiers("NeutralItemsList"), tiers("NeutralEnhancementsList")),
        Expected::contract(
            "each tier has the items that Dota lists",
            ([12, 12, 12, 12], [6, 10, 10, 8]),
        ),
    );
    screen.click(&["shop", "ViewTeamButton"], 30);
    expect(lines(&screen), Expected::contract("the page is back", 2));
}

#[test]
fn the_shop_of_the_demo_has_the_selected_hero_hold_any_neutral_item() {
    let _gpu = super::gpu_permit();
    for (side, spawn) in [
        ("own", None),
        ("enemy", Some("SpawnEnemy")),
        ("ally", Some("SpawnAlly")),
    ] {
        let mut screen = demo_of(HeroId::AXE);
        if let Some(spawn) = spawn {
            add(&mut screen, HeroId::LINA, spawn);
        }
        let taker = spawn.map_or(HeroId::AXE, |_| HeroId::LINA);
        open_shop(&mut screen, "GridNeutralsTab");
        screen.click(&["shop", "ViewAllButton"], 30);
        let held = |screen: &Screen| {
            let held = hero(screen, taker).neutral.expect("a neutral item");
            let enchantment = held.enchantment.map(|it| (it.item, it.level));
            (held.artifact, enchantment)
        };
        take(&mut screen, "item_chipped_vest", Some(1));
        expect(
            held(&screen).0,
            Expected::contract(
                "the hero holds the artifact",
                Some(item("item_chipped_vest")),
            ),
        );
        take(&mut screen, "item_enhancement_brawny", Some(1));
        let brawny = item("item_enhancement_brawny");
        expect(
            held(&screen),
            Expected::contract(
                "an enchantment joins the artifact",
                (Some(item("item_chipped_vest")), Some((brawny, 1))),
            ),
        );
        take(&mut screen, "item_psychic_headband", Some(2));
        expect(
            held(&screen),
            Expected::contract(
                "another artifact keeps the enchantment, as good as its tier has it",
                (Some(item("item_psychic_headband")), Some((brawny, 2))),
            ),
        );
        let slot = place(screen.ui(), &["inventory_neutral_slot"]);
        let colour = colourfulness(&screen, slot);
        expect_that((side, colour), colour > 20, "the slot shows the item");
        hover(&mut screen, &["inventory_neutral_slot"]);
        screen.save(&format!("demo_neutrals_held_{side}"));
        let told = texts(screen.ui(), &["Tooltips"]);
        let wanted = [
            "PSYCHIC HEADBAND",
            "Tier 2 Neutral Item",
            "ENCHANTMENT",
            "BRAWNY",
        ];
        for text in wanted {
            let is_told = told.iter().any(|told| told == text);
            expect_that((text, &told), is_told, "the tooltip tells both parts");
        }
    }
}

#[test]
fn a_neutral_item_is_told_by_its_tier_in_the_shop() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridNeutralsTab");
    screen.click(&["shop", "ViewAllButton"], 30);
    for (key, wanted) in [
        (
            "item_chipped_vest",
            "CHIPPED VEST/Tier 1 Artifact/Passive: Chipper/Every time you are attacked, you return \
             40 damage to heroes and 20 damage to creeps./\
             It doesn't look like much, but it's oddly comfy.",
        ),
        (
            "item_enhancement_brawny",
            "BRAWNY/Tier 1 Enchantment/+ 110 Health",
        ),
    ] {
        let id = cell(&screen, key, Some(1));
        point_at(&mut screen, id);
        screen.save(&format!("demo_neutrals_{key}"));
        expect(
            texts(screen.ui(), &["Tooltips"]).join("/"),
            Expected::contract("the tooltip says what Dota's does", wanted.to_owned()),
        );
    }
}

/// Verified against Dota 7029 (`shop_neutrals_all_1hero.png`, `shop_neutrals_all_2allies.png`,
/// `shop_neutrals_all_3allies.png`, `shop_neutrals_filter_hero0_empty.png`,
/// `shop_neutrals_filter_hero1.png`, `shop_neutrals_all_after_craft.png`):
/// `View All` populates ally hero filter buttons beside `ALL`, tracks the selected hero by seat
/// identity across Demo removals, filters rolled/hero-eligible items and draws
/// `.NeutralChoiceSelected` (without `.Purchased`) only when filtering by a hero who has crafted,
/// draws zero selection highlight in `ALL` view, preserves higher-tier enchantments when swapping
/// to a lower-tier artifact, and never silently swaps or invents an artifact on incompatible clicks.
#[test]
fn shop_neutrals_header_filters_by_hero_and_demo_preserves_incompatible_artifacts() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    add(&mut screen, HeroId::LINA, "SpawnAlly");
    add(&mut screen, HeroId::SVEN, "SpawnAlly");
    // Select own hero (Axe) so demo actions apply to Axe.
    let axe_id = hero(&screen, HeroId::AXE).id;
    let lina_id = hero(&screen, HeroId::LINA).id;
    let sven_id = hero(&screen, HeroId::SVEN).id;
    select(&mut screen, axe_id);
    // Grant 6 Madstone so Axe's Tier 1 rolled 4-artifact + 4-enchantment offer is disclosed.
    screen.act(Action::Setup(dotaoss_proto::Cheat::Madstone {
        amount: dotaoss_proto::CheatMadstone::of::<6>(),
    }));
    wait(&mut screen, 15);
    open_shop(&mut screen, "GridNeutralsTab");
    screen.click(&["shop", "ViewAllButton"], 30);

    let has_class = |screen: &Screen, id, cls: &str| {
        screen
            .ui()
            .panel(id)
            .unwrap()
            .classes
            .iter()
            .any(|c| c.as_str() == cls)
    };
    let visible_hero_filters = |screen: &Screen| -> Vec<gemdota_ui::PanelId> {
        let ui = screen.ui();
        let team0 = panel(ui, &["shop", "NeutralItemsPlayerButtonsTeam0"]);
        ui.descendants(team0)
            .unwrap()
            .iter()
            .filter(|row| row.parent == Some(team0) && row.geometry.visible)
            .map(|row| row.id)
            .collect()
    };
    let click_panel_id = |screen: &mut Screen, id: gemdota_ui::PanelId| {
        let [x, y, w, h] = place_of(screen.ui(), id);
        let mid = [(x + w / 2) as u32, (y + h / 2) as u32];
        screen.hand(Gesture::Move, mid);
        screen.hand(Gesture::Down, mid);
        screen.hand(Gesture::Up, mid);
        wait(screen, 10);
    };
    let visible_in_lists = |screen: &Screen, list_name: &str| -> Vec<usize> {
        let ui = screen.ui();
        let grid = panel(ui, &["shop", "GridNeutralItems"]);
        ui.descendants(grid)
            .unwrap()
            .iter()
            .filter(|row| row.name.as_deref() == Some(list_name))
            .map(|list| {
                ui.descendants(list.id)
                    .unwrap()
                    .iter()
                    .filter(|cell| cell.kind == "DOTAShopItem" && cell.geometry.visible)
                    .count()
            })
            .collect()
    };
    let visible_item_order_in_lists = |screen: &Screen, list_name: &str| -> Vec<Vec<ItemId>> {
        let ui = screen.ui();
        let hud = screen.presenter.client().match_hud().unwrap().hud();
        let grid = panel(ui, &["shop", "GridNeutralItems"]);
        ui.descendants(grid)
            .unwrap()
            .iter()
            .filter(|row| row.name.as_deref() == Some(list_name))
            .map(|list| {
                let mut cells: Vec<(i32, i32, ItemId)> = ui
                    .descendants(list.id)
                    .unwrap()
                    .iter()
                    .filter(|cell| cell.kind == "DOTAShopItem" && cell.geometry.visible)
                    .map(|cell| {
                        let bounds = cell.geometry.bounds();
                        let id =
                            ItemId((hud.shop_item_at_panel(cell.id).unwrap().get() - 1) as u16);
                        (bounds.origin[1].raw(), bounds.origin[0].raw(), id)
                    })
                    .collect();
                cells.sort_unstable();
                cells.into_iter().map(|(_, _, id)| id).collect()
            })
            .collect()
    };
    let expected_all_ench_order: Vec<Vec<ItemId>> = (0..4)
        .map(|tier| {
            let e = &dotaoss_core::NEUTRAL_CRAFTING.tiers[tier].enchantments;
            let mut order = Vec::new();
            for list in [e.strength, e.agility, e.intelligence, e.universal, e.global] {
                for &entry in list {
                    if !order.contains(&entry.item) {
                        order.push(entry.item);
                    }
                }
            }
            order
        })
        .collect();
    let expected_hero_ench_order = |hero_id: HeroId| -> Vec<Vec<ItemId>> {
        let primary = dotaoss_core::hero_def(hero_id).and_then(|d| d.unit.primary);
        (0..4)
            .map(|tier| {
                let e = &dotaoss_core::NEUTRAL_CRAFTING.tiers[tier].enchantments;
                let own = match primary {
                    Some(Attribute::Strength) => e.strength,
                    Some(Attribute::Agility) => e.agility,
                    Some(Attribute::Intelligence) => e.intelligence,
                    None => e.universal,
                };
                let mut order = Vec::new();
                for list in [e.global, own] {
                    for &entry in list {
                        if !order.contains(&entry.item) {
                            order.push(entry.item);
                        }
                    }
                }
                order
            })
            .collect()
    };

    // Part A: Header shows [ALL] + [Axe] + [Lina] + [Sven]. Clicking Axe narrows Tier 1 artifacts
    // to Axe's 4 rolled choices, narrows enchantments to Axe's Strength + Global pool (4+5+5+5 =
    // 19), and orders each tier's enchantments global-first then own primary attribute (matching
    // Dota 7029), while `ALL` preserves the default attribute shelf order.
    let filters = visible_hero_filters(&screen);
    let all_btn = panel(screen.ui(), &["shop", "NeutralItemsSelectAllButton"]);
    let all_active_initial = has_class(&screen, all_btn, "Active");
    let filter_count = filters.len();
    let total_t1_arts_all = visible_in_lists(&screen, "NeutralItemsList")[0];
    let total_ench_all: usize = visible_in_lists(&screen, "NeutralEnhancementsList")
        .into_iter()
        .sum();
    let all_ench_order_initial = visible_item_order_in_lists(&screen, "NeutralEnhancementsList");

    click_panel_id(&mut screen, filters[0]);
    let hero0_active =
        has_class(&screen, filters[0], "Active") && !has_class(&screen, all_btn, "Active");
    let hero0_t1_arts = visible_in_lists(&screen, "NeutralItemsList")[0];
    let hero0_ench_counts = visible_in_lists(&screen, "NeutralEnhancementsList");
    let hero0_ench_order = visible_item_order_in_lists(&screen, "NeutralEnhancementsList");

    click_panel_id(&mut screen, filters[1]);
    let hero1_ench_order = visible_item_order_in_lists(&screen, "NeutralEnhancementsList");

    screen.click(&["shop", "NeutralItemsSelectAllButton"], 10);
    let all_restored = has_class(&screen, all_btn, "Active")
        && !has_class(&screen, filters[0], "Active")
        && visible_in_lists(&screen, "NeutralItemsList")[0] == total_t1_arts_all
        && visible_in_lists(&screen, "NeutralEnhancementsList")
            .into_iter()
            .sum::<usize>()
            == total_ench_all;
    let all_ench_order_restored = visible_item_order_in_lists(&screen, "NeutralEnhancementsList");

    // Part B: Hero filter tracks seat identity, not positional slot index.
    // Select Sven (index 2), remove Lina (index 1) -> Sven shifts to index 1 and stays Active;
    // then remove Sven -> filter cleanly resets to ALL.
    click_panel_id(&mut screen, filters[2]);
    let sven_selected_before = has_class(&screen, filters[2], "Active");
    select(&mut screen, lina_id);
    press_control(&mut screen, "RemoveSelectedHeroes");
    wait(&mut screen, 15);
    let filters_after_lina_removed = visible_hero_filters(&screen);
    let sven_tracked_after_shift = filters_after_lina_removed.len() == 2
        && has_class(&screen, filters_after_lina_removed[1], "Active")
        && !has_class(&screen, all_btn, "Active");
    select(&mut screen, sven_id);
    press_control(&mut screen, "RemoveSelectedHeroes");
    wait(&mut screen, 15);
    let reset_to_all_when_removed =
        visible_hero_filters(&screen).len() == 1 && has_class(&screen, all_btn, "Active");
    select(&mut screen, axe_id);
    wait(&mut screen, 10);

    // Part C: Safe Demo neutral pairing — never invent or silently swap an unclicked artifact.
    // 1. Clicking an enchantment while empty leaves the slot empty (does NOT equip Chipped Vest).
    take(&mut screen, "item_enhancement_brawny", Some(1));
    let after_ench_on_empty = hero(&screen, HeroId::AXE).neutral;

    // 2. Tier 1 artifact + Tier 4 enchantment, then swap to Tier 2 artifact keeping Tier 4 enchantment.
    take(&mut screen, "item_chipped_vest", Some(1));
    take(&mut screen, "item_enhancement_timeless", Some(4));
    take(&mut screen, "item_psychic_headband", Some(2));
    let after_t2_art_keeps_t4_ench = hero(&screen, HeroId::AXE)
        .neutral
        .map(|n| (n.artifact, n.enchantment.map(|e| (e.item, e.level))));

    // 3. Tier 4 artifact + Tier 1 enchantment click must NEVER silently swap the Tier 4 artifact!
    let t4_art_id = dotaoss_core::NEUTRAL_CRAFTING.tiers[3].artifact_pools[0].artifacts[0].item;
    let t4_art_key = dotaoss_core::item_def(t4_art_id).unwrap().key;
    take(&mut screen, t4_art_key, Some(4));
    let before_incompat_ench = hero(&screen, HeroId::AXE).neutral.and_then(|n| n.artifact);
    take(&mut screen, "item_enhancement_brawny", Some(1));
    let after_incompat_ench = hero(&screen, HeroId::AXE).neutral.and_then(|n| n.artifact);

    // Part D: `.NeutralChoiceSelected` parity with Dota 7029.
    // In `ALL` view, ZERO `.NeutralChoiceSelected` highlight; when filtering by Axe (who crafted),
    // Axe's crafted artifact + enchantment show `.NeutralChoiceSelected` (and NOT `.Purchased`).
    craft_tier_one(&mut screen);
    take(&mut screen, "item_chipped_vest", Some(1));
    take(&mut screen, "item_enhancement_timeless", Some(4));
    wait(&mut screen, 10);
    let art_cell = cell(&screen, "item_chipped_vest", Some(1));
    let ench_cell = cell(&screen, "item_enhancement_timeless", Some(4));
    let highlighted_in_all = has_class(&screen, art_cell, "NeutralChoiceSelected")
        || has_class(&screen, ench_cell, "NeutralChoiceSelected");
    screen.save("shop_neutrals_demo");

    let filters_axe = visible_hero_filters(&screen);
    click_panel_id(&mut screen, filters_axe[0]);
    let art_cell_filtered = cell(&screen, "item_chipped_vest", Some(1));
    let ench_cell_filtered = cell(&screen, "item_enhancement_timeless", Some(4));
    let highlighted_in_hero_filter = has_class(&screen, art_cell_filtered, "NeutralChoiceSelected")
        && has_class(&screen, ench_cell_filtered, "NeutralChoiceSelected")
        && !has_class(&screen, art_cell_filtered, "Purchased")
        && !has_class(&screen, ench_cell_filtered, "Purchased");
    screen.save("shop_neutrals_demo_filtered");

    expect(
        (
            (
                all_active_initial,
                filter_count,
                hero0_active,
                hero0_t1_arts,
                hero0_ench_counts,
                all_restored,
            ),
            (
                sven_selected_before,
                sven_tracked_after_shift,
                reset_to_all_when_removed,
            ),
            (
                after_ench_on_empty.and_then(|n| n.artifact).is_none(),
                after_t2_art_keeps_t4_ench,
                before_incompat_ench == Some(t4_art_id) && after_incompat_ench == Some(t4_art_id),
            ),
            (highlighted_in_all, highlighted_in_hero_filter),
            (
                all_ench_order_initial == expected_all_ench_order,
                hero0_ench_order == expected_hero_ench_order(HeroId::AXE),
                hero1_ench_order == expected_hero_ench_order(HeroId::LINA),
                all_ench_order_restored == expected_all_ench_order,
            ),
        ),
        Expected::contract(
            "Neutrals View All hero filter matches Dota 7029 pools/ordering/highlights/seat-identity and Demo never silently swaps incompatible artifacts",
            (
                (true, 3, true, 4, vec![4, 5, 5, 5], true),
                (true, true, true),
                (
                    true,
                    Some((
                        Some(item("item_psychic_headband")),
                        Some((item("item_enhancement_timeless"), 1)),
                    )),
                    true,
                ),
                (false, true),
                (true, true, true, true),
            ),
        ),
    );
}

/// How much of a ring around a panel is lit, in percent.
fn lit_ring(screen: &Screen, path: &[&str]) -> usize {
    let [x, y, width, height] = place(screen.ui(), path);
    let brightness = screen.brightness([x, y, width, height]);
    let middle = [width, height].map(|size| size as f32 / 2.0);
    let steps = 72;
    let lit = (0..steps).filter(|step| {
        let turn = (*step as f32 + 0.5) / steps as f32 * std::f32::consts::TAU;
        // The line is two pixels wide, and does not run through the middles of them.
        [0.5, 1.0, 1.5, 2.0].into_iter().any(|inside| {
            let across = middle[0] + (middle[0] - inside) * turn.sin();
            let down = middle[1] - (middle[1] - inside) * turn.cos();
            brightness[down as usize * width + across as usize] > 300.0
        })
    });
    lit.count() * 100 / steps
}

#[test]
fn the_madstone_counter_fills_until_an_item_can_be_crafted() {
    const COUNTER: [&str; 1] = ["inventory_neutral_madstone_holder"];
    const RING: [&str; 1] = ["inventory_neutral_madstone_progress"];
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    // How much more red than blue the ground right over the hammer is.
    let redness = |screen: &Screen| {
        let colours = screen.colours([1350, 894, 26, 8]);
        let difference = |[red, _, blue]: &[u8; 3]| i32::from(*red) - i32::from(*blue);
        colours.iter().map(difference).sum::<i32>() / colours.len() as i32
    };
    let ground = redness(&screen);
    press_control(&mut screen, "ToggleAdvancedSettings(2)");
    for (gathered, share) in [("0", 0), ("2", 33), ("4", 67)] {
        screen.save(&format!("demo_madstone_{gathered}"));
        expect(
            texts(screen.ui(), &COUNTER),
            Expected::contract(
                "Madstone is counted",
                vec![gathered.to_owned(), "/6".to_owned()],
            ),
        );
        let lit = lit_ring(&screen, &RING);
        expect_that(
            (gathered, lit),
            lit.abs_diff(share) <= 6,
            "as much of the ring is lit as is gathered",
        );
        press_control(&mut screen, "GiveMadstone");
    }
    wait(&mut screen, 60);
    screen.save("demo_madstone_6");
    // The stock styles have an orange glow stand out over the hammer, on the ground of the map.
    let [plain, glowing] = [ground, redness(&screen)];
    expect_that(
        (plain, glowing),
        glowing > plain + 6,
        "the ground over the hammer is lit orange",
    );
    let ui = screen.ui();
    let counter = ui.panel(panel(ui, &COUNTER)).unwrap().geometry.visible;
    expect(
        counter,
        Expected::contract("the hammer takes the place of the count", false),
    );
    let [x, y, width, _] = place(ui, &["CraftNeutral"]);
    let gold = screen.colours([x + width / 2, y + 8, 1, 1])[0];
    let is_gold = gold[0] > 150 && gold[2] < gold[0] - 20;
    expect_that(gold, is_gold, "the hammer is gold");
}

#[test]
fn the_madstone_counter_tells_when_the_tiers_open() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    hover(&mut screen, &["inventory_neutral_madstone_holder"]);
    screen.save("demo_madstone_tiers");
    let told = texts(screen.ui(), &["Tooltips"]).join("/");
    let wanted = "NEUTRAL ITEMS/Fully clear neutral creep camps to earn Madstone for your team to \
                  craft Neutral Items./TIER 1/0:00+/TIER 2/15:00+/TIER 3/30:00+/TIER 4/50:00+/\
                  Timings & team status";
    expect(
        told,
        Expected::contract("the tooltip says what Dota's does", wanted.to_owned()),
    );
}

/// Earn six Madstone and craft a Tier 1 neutral item so `crafted_tier` advances to 1.
fn craft_tier_one(screen: &mut Screen) {
    let amount = dotaoss_proto::CheatMadstone::new(6).expect("valid madstone");
    screen.act(Action::Setup(Cheat::Madstone { amount }));
    wait(screen, 10);
    screen.act(Action::CraftNeutral(
        dotaoss_proto::ArtifactIndex::new(0).expect("artifact 0"),
        dotaoss_proto::EnchantmentIndex::new(0).expect("enchantment 0"),
    ));
    wait(screen, 10);
}

#[test]
fn the_counter_waits_for_the_next_tier_once_all_that_is_open_is_crafted() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    craft_tier_one(&mut screen);
    screen.save("demo_madstone_at_limit");
    let told = texts(screen.ui(), &["inventory_neutral_craft_holder"]);
    let is_countdown = |text: &String| text.starts_with("14:");
    let is_alone = told.len() == 1 && told.iter().all(is_countdown);
    expect_that(told, is_alone, "only the time to the second tier is told");
}

#[test]
fn no_counter_is_shown_for_a_hero_of_the_enemy() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    add(&mut screen, HeroId::LINA, "SpawnEnemy");
    screen.save("demo_madstone_enemy");
    let ui = screen.ui();
    let counter = panel(ui, &["inventory_neutral_craft_holder"]);
    expect(
        ui.panel(counter).unwrap().geometry.visible,
        Expected::contract("nobody is told what the enemy has gathered", false),
    );
}

/// The side that the player is on, by the scores, by what is seen, and by who is selected.
fn sides(screen: &Screen) -> (Team, Option<Team>, Option<Team>) {
    let seen = screen.presenter.match_snapshot(now(screen));
    let frame = seen.frame.as_ref().unwrap();
    let mut players = frame.players().iter();
    let own = players
        .find(|player| player.slot == SlotId::of::<0>())
        .unwrap();
    let selected = seen.selected_units.first().and_then(|&id| frame.unit(id));
    let selected = selected.map(|unit| unit.observation());
    expect(
        selected.and_then(|unit| unit.owner),
        Expected::contract("the player's own hero is selected", Some(SlotId::of::<0>())),
    );
    let selected = selected.map(|unit| unit.team);
    (own.team, frame.perspective().viewer(), selected)
}

#[test]
fn the_player_changes_sides_again_and_again_while_other_heroes_are_there() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    add(&mut screen, HeroId::LINA, "SpawnEnemy");
    add(&mut screen, HeroId::LINA, "SpawnAlly");
    let own = hero(&screen, HeroId::AXE).id;
    select(&mut screen, own);
    for turn in 0..6 {
        let side = [Team::Dire, Team::Radiant][turn % 2];
        press_control(&mut screen, "ChangeTeam");
        expect(
            screen.presenter.phase(),
            Expected::contract("the demo goes on", Phase::Playing),
        );
        screen.save(&format!("demo_swapped_{turn}"));
        expect(
            sides(&screen),
            Expected::contract(
                "all of it is on the other side",
                (side, Some(side), Some(side)),
            ),
        );

        let before = hero(&screen, HeroId::AXE);
        let mut to = before.pos;
        to.x.raw += 300 << 16;
        screen.order(Action::Move(to));
        wait(&mut screen, 40);
        let after = hero(&screen, HeroId::AXE);
        expect(
            after.pos != before.pos,
            Expected::contract("the hero heeds its player on either side", true),
        );
    }
}

#[test]
fn an_enemy_changes_sides_alone() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    add(&mut screen, HeroId::LINA, "SpawnEnemy");
    for side in [Team::Radiant, Team::Dire] {
        let lina = hero(&screen, HeroId::LINA).id;
        select(&mut screen, lina);
        press_control(&mut screen, "ChangeTeam");
        screen.save(&format!("demo_enemy_swapped_{side:?}"));
        expect(
            [HeroId::LINA, HeroId::AXE].map(|id| hero(&screen, id).team),
            Expected::contract("only the selected hero changes", [side, Team::Radiant]),
        );
    }
}

/// The box of a switch: the lit square in its middle, and the frame around it.
fn switch(screen: &Screen, id: PanelId) -> ([u8; 3], [u8; 3]) {
    let ui = screen.ui();
    let mut rows = ui.descendants(id).unwrap().iter();
    let mark = rows.find(|row| row.classes.iter().any(|class| class == "TickBox"));
    let [x, y, width, height] = place_of(ui, mark.expect("a box").id);
    let middle = screen.colours([x + width / 2, y + height / 2, 1, 1])[0];
    let beside = screen.colours([x - 2, y + height / 2, 1, 1])[0];
    (middle, beside)
}

#[test]
fn a_switch_of_the_demo_is_lit_while_what_it_switches_is_on() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    for (name, handler, is_on) in [
        ("free_spells", "FreeSpellsButtonPressed", false),
        ("creeps", "SpawnCreepsButtonPressed", false),
        ("towers", "TowersEnabledButtonPressed", true),
        ("night", "ToggleDayNight", false),
    ] {
        let id = control(&screen, handler);
        for (turn, is_on) in [is_on, !is_on, is_on].into_iter().enumerate() {
            if turn > 0 {
                press(&mut screen, id);
            }
            // The hand is away, so that nothing is lit for being under it.
            screen.hand(Gesture::Move, [960, 400]);
            wait(&mut screen, 20);
            screen.save(&format!("demo_switch_{name}_{turn}"));
            let (middle, beside) = switch(&screen, id);
            // As it was filmed. The row of its gradient may be the next one.
            let wanted: [u8; 3] = if is_on { [194, 228, 228] } else { [0, 0, 0] };
            let is_near = wanted
                .iter()
                .zip(middle)
                .all(|(one, other)| one.abs_diff(other) < 6);
            expect_that(
                (name, turn, middle, wanted),
                is_near,
                "the square has the colour that was filmed",
            );
            let glows = beside[2] > beside[0] + 40;
            expect(
                (name, turn, glows),
                Expected::contract("a lit square has a blue glow", (name, turn, is_on)),
            );
        }
    }
}

#[test]
fn pause_and_invulnerability_look_the_same_whether_they_are_on() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    for (name, handler) in [
        ("pause", "PauseButtonPressed"),
        ("invulnerable", "ToggleInvulnerability"),
    ] {
        let id = control(&screen, handler);
        let part = place_of(screen.ui(), id);
        screen.hand(Gesture::Move, [960, 400]);
        wait(&mut screen, 20);
        let off = screen.colours(part);
        press(&mut screen, id);
        screen.hand(Gesture::Move, [960, 400]);
        wait(&mut screen, 20);
        screen.save(&format!("demo_{name}_on"));
        // The styles of the game draw a selected button like any other, so that the picture alone
        // would hide a wrong state.
        expect(
            (name, screen.ui().panel(id).unwrap().state.selected),
            Expected::contract("the button is not selected", (name, false)),
        );
        let on = screen.colours(part);
        let other = off.iter().zip(&on).filter(|(off, on)| off != on).count();
        expect(
            (name, other),
            Expected::contract("the button is not marked", (name, 0)),
        );
        press(&mut screen, id);
    }
}

#[test]
fn quitting_the_demo_leaves_nothing_to_come_back_to() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    press_control(&mut screen, "Disconnect");
    wait(&mut screen, 60);
    screen.save("demo_quit");
    expect(
        screen.presenter.phase(),
        Expected::contract("no match goes on", Phase::Offline),
    );
    let seen = screen.presenter.match_snapshot(now(&screen));
    expect(
        seen.frame.is_none(),
        Expected::contract("no match is there", true),
    );
    let ui = screen.ui();
    for name in ["ReconnectButton", "AbandonButton"] {
        let button = panel(ui, &[name]);
        expect(
            (name, ui.panel(button).unwrap().geometry.visible),
            Expected::contract("the menu offers no match", (name, false)),
        );
    }
    expect(
        screen.presenter.is_presenting_match_hud(),
        Expected::contract("the menu has the screen", false),
    );
}

#[test]
fn spawning_more_than_five_heroes_per_team_renders_topbar_scoreboard_and_minimap() {
    let _gpu = super::gpu_permit();
    // 1. Spawn 9 enemy heroes (1 Radiant + 9 Dire = 10 total seats, >5 on Dire).
    let mut screen = demo_of(HeroId::AXE);
    let own = hero(&screen, HeroId::AXE).pos;
    for idx in 0..9i32 {
        let angle_x = (idx % 3 - 1) * 180;
        let angle_y = (idx / 3 - 1) * 180;
        let at = dotaoss_proto::Vec2 {
            x: dotaoss_proto::Fixed {
                raw: own.x.raw + ((320 + angle_x) << 16),
            },
            y: dotaoss_proto::Fixed {
                raw: own.y.raw + (angle_y << 16),
            },
        };
        screen.act(Action::Setup(Cheat::CreateHero {
            hero: HeroId::SVEN,
            enemy: true,
            at,
        }));
    }
    wait(&mut screen, 30);
    let seen = screen.presenter.match_snapshot(now(&screen));
    let frame = seen.frame.as_ref().expect("a match is on");
    let enemy_count = frame
        .players()
        .iter()
        .filter(|p| p.team == Team::Dire)
        .count();
    expect(
        enemy_count,
        Expected::contract("nine enemy heroes are present in the demo", 9),
    );
    // TopBar shows 5 Dire slots cleanly without overflowing; open Scoreboard too.
    let ui = screen.ui();
    let dire_top_shown = (0..5)
        .filter(|i| {
            let slot = panel(
                ui,
                &["TopBarDirePlayersContainer", &format!("DirePlayer{i}")],
            );
            ui.panel(slot).is_ok_and(|p| p.geometry.visible)
        })
        .count();
    expect(
        dire_top_shown,
        Expected::contract("five Dire TopBar slots render without error", 5),
    );
    // All 9 Dire heroes + 1 Radiant hero appear as minimap markers (no Dire #6..#9 dropped).
    let minimap = panel(ui, &["minimap"]);
    let dire_tints = &gemdota_assets::constants::PLAYER_RGBA[5..10];
    let dire_markers = ui
        .panel(minimap)
        .expect("minimap panel")
        .map
        .as_ref()
        .expect("minimap data")
        .markers
        .iter()
        .filter(|m| dire_tints.contains(&m.tint))
        .count();
    expect(
        dire_markers,
        Expected::contract("all nine Dire heroes remain visible on the minimap", 9),
    );
    screen.save("demo_6plus_heroes");
    // Open Scoreboard (`) and verify clean render with >5 enemies.
    screen.key("Backquote", Default::default(), true);
    wait(&mut screen, 10);
    screen.save("demo_6plus_scoreboard");
    screen.key("Backquote", Default::default(), false);
    wait(&mut screen, 10);

    // 2. Also test spawning 6 allied heroes (7 Radiant + 2 Dire = 9 heroes) and verify no panic
    //    and Radiant #6/#7 keep Radiant colors (never colliding into Dire colors on the minimap).
    let mut ally_screen = demo_of(HeroId::AXE);
    let own = hero(&ally_screen, HeroId::AXE).pos;
    for idx in 0..6i32 {
        let at = dotaoss_proto::Vec2 {
            x: dotaoss_proto::Fixed {
                raw: own.x.raw + ((idx % 3 * 160 - 160) << 16),
            },
            y: dotaoss_proto::Fixed {
                raw: own.y.raw + ((220 + idx / 3 * 160) << 16),
            },
        };
        ally_screen.act(Action::Setup(Cheat::CreateHero {
            hero: HeroId::LINA,
            enemy: false,
            at,
        }));
    }
    for idx in 0..2 {
        let at = dotaoss_proto::Vec2 {
            x: dotaoss_proto::Fixed {
                raw: own.x.raw + ((360 + idx * 140) << 16),
            },
            y: own.y,
        };
        ally_screen.act(Action::Setup(Cheat::CreateHero {
            hero: HeroId::SVEN,
            enemy: true,
            at,
        }));
    }
    wait(&mut ally_screen, 30);
    let seen = ally_screen.presenter.match_snapshot(now(&ally_screen));
    let frame = seen.frame.as_ref().expect("a match is on");
    let radiant_count = frame
        .players()
        .iter()
        .filter(|p| p.team == Team::Radiant)
        .count();
    expect(
        radiant_count,
        Expected::contract("seven allied Radiant heroes are present in the demo", 7),
    );
    let ally_ui = ally_screen.ui();
    let ally_minimap = panel(ally_ui, &["minimap"]);
    let radiant_tints = &gemdota_assets::constants::PLAYER_RGBA[0..5];
    let map = ally_ui
        .panel(ally_minimap)
        .expect("minimap panel")
        .map
        .as_ref()
        .expect("minimap data");
    let radiant_markers = map
        .markers
        .iter()
        .filter(|m| radiant_tints.contains(&m.tint))
        .count();
    let enemy_markers = map
        .markers
        .iter()
        .filter(|m| dire_tints.contains(&m.tint))
        .count();
    expect(
        (radiant_markers, enemy_markers),
        Expected::contract(
            "all seven Radiant heroes keep Radiant tints and only the two Dire heroes use Dire tints",
            (7, 2),
        ),
    );
}

/// These start a browser. Gates find them by the name of this module.
mod chromium {
    use crate::scenarios::{
        deterministic_capture::{capture_out_dir, native_harness},
        gpu_permit,
        hud_heroes::demo_pack_dir,
    };
    use gemdota_testkit::{
        Expected,
        capture::{
            CaptureBackend, ParityPolicy, WebHarness, compare_captures, hud_demo::DemoStage,
            save_comparison_artifacts,
        },
        expect,
    };

    #[test]
    fn the_demo_and_its_tooltips_look_alike_on_native_vulkan_and_chromium_webgpu() {
        let pack = demo_pack_dir();
        let specs = DemoStage::ALL.map(|stage| stage.spec(pack));
        let _gpu = gpu_permit();
        let native = native_harness().capture_batch(&specs);
        let native = native.expect("capture the demo on the desktop");
        let web = WebHarness::discover().expect("Chromium WebGPU harness");
        let web = web.capture_batch(&specs);
        let web = web.expect("capture the demo in the browser");
        let mut failures = Vec::new();
        for ((stage, native), web) in DemoStage::ALL.iter().zip(&native).zip(&web) {
            let is_shown = stage.shown().is_none_or(|name| {
                let mut panels = native.ui.panels.iter();
                panels.any(|panel| panel.id == name && panel.visible)
            });
            if !is_shown {
                failures.push(format!("{}: what it is of is not there", stage.id()));
            }
            let compared = compare_captures(native, web, &ParityPolicy::native_vs_web());
            if let Some(out) = capture_out_dir() {
                save_comparison_artifacts(&out, stage.id(), native, web, &compared)
                    .expect("write the comparison");
            }
            let told = compared.failures.iter();
            failures.extend(told.map(|why| format!("{}: {why}", stage.id())));
        }
        expect(
            failures,
            Expected::contract(
                "the browser draws the same demo as the desktop",
                Vec::<String>::new(),
            ),
        );
    }

    #[test]
    fn hud_shop_ux_polish_surfaces_match_between_native_vulkan_and_chromium_webgpu() {
        use dotaoss_proto::{Cheat, HeroId, ItemId};
        use gemdota_present::capture::{
            CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, DuelPlace, DuelStep,
            FrameCapture, PointerGesture, PointerStep,
        };
        use gemdota_testkit::capture::FrameSpec;

        const VIEWPORT: [u32; 2] = [1920, 1080];
        const SETTLED: u64 = 250_000_000;
        const ASIDE: [u32; 2] = [960, 700];

        let item = |key: &str| dotaoss_core::item_by_key(key).expect(key);
        let pack = demo_pack_dir();
        let make =
            |id: &str, hero: HeroId, script: Vec<DuelStep>, pointer_steps: Vec<PointerStep>| {
                FrameSpec {
                    id: id.to_owned(),
                    scene: CaptureScene::Duel {
                        hero_id: hero.0,
                        script,
                    },
                    replay_path: None,
                    replay_bytes: None,
                    pack_dir: pack.to_path_buf(),
                    tick: 0,
                    play_from_tick: None,
                    fraction_q16: 0,
                    perspective: CapturePerspective::Radiant,
                    viewport: VIEWPORT,
                    camera: CameraTarget::KeepInitial,
                    zoom_steps: 0,
                    key_steps: Vec::new(),
                    pointer_steps,
                    batching: CaptureBatching::Indirect,
                }
            };
        let click_steps = |path: &[&str]| {
            [
                PointerStep::panel_gesture(path, PointerGesture::Down, 0),
                PointerStep::panel_gesture(path, PointerGesture::Up, SETTLED),
            ]
        };

        // 1. demo_6plus_heroes: 9 Dire heroes + 1 Radiant Axe in Demo.
        let extra_enemies = [
            HeroId::LINA,
            HeroId::SNIPER,
            HeroId::JUGGERNAUT,
            HeroId::INVOKER,
            HeroId::KUNKKA,
            HeroId::MEEPO,
            HeroId::HUSKAR,
            HeroId::AXE,
            HeroId::LION,
        ];
        let mut many_script = vec![DuelStep::Wait(4)];
        for (i, hero_id) in extra_enemies.into_iter().enumerate() {
            let dx = ((i % 3) as i32 - 1) * 140 + 200;
            let dy = (i / 3) as i32 * 140 - 120;
            many_script.push(DuelStep::Enemy {
                hero: hero_id.0,
                beside: [dx, dy],
            });
        }
        many_script.push(DuelStep::Wait(12));

        // 2. barriers_phys_mag_all: All (Safety Bubble) + Physical (Pavise) + Magical (Pipe).
        let barriers_script = vec![
            DuelStep::Wait(4),
            DuelStep::Cheat(Cheat::Levels { count: 24 }),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_pavise"),
            }),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_pipe"),
            }),
            DuelStep::Cheat(Cheat::EquipNeutral {
                tier: Some(dotaoss_proto::CheatNeutralTier::of::<2>()),
                artifact: Some(item("item_safety_bubble")),
                enchantment: None,
                curio_boost: false,
            }),
            DuelStep::Wait(160),
            DuelStep::Cheat(Cheat::Refresh),
            DuelStep::click_panel(&["inventory_slot_0", "AbilityButton"]),
            DuelStep::Point(DuelPlace::Hero),
            DuelStep::Click,
            DuelStep::click_panel(&["inventory_slot_1", "AbilityButton"]),
            DuelStep::Wait(12),
        ];

        // 3. item_rmb_hover: Inventory RMB context menu with hovered Sell entry.
        let rmb_script = vec![
            DuelStep::Wait(4),
            DuelStep::Cheat(Cheat::Item {
                item: ItemId::CHAINMAIL,
            }),
            DuelStep::Wait(6),
        ];
        let rmb_pointer = vec![
            PointerStep::hover_panel(&["inventory_slot_0"], 0),
            PointerStep::panel_gesture(&["inventory_slot_0"], PointerGesture::Context, SETTLED),
            PointerStep::hover_panel(&["ItemMenu", "Sell"], SETTLED),
        ];

        // 4. neutral_slot_hotkey: bind InventoryNeutral to G via Settings, equip active neutral, aim with G.
        let neutral_script = vec![
            DuelStep::Wait(4),
            DuelStep::click_panel(&["MenuButtons", "SettingsButton"]),
            DuelStep::Wait(6),
            DuelStep::click_panel(&["InventoryNeutral"]),
            DuelStep::Wait(2),
            DuelStep::key("KeyG"),
            DuelStep::Wait(2),
            DuelStep::key("Escape"),
            DuelStep::Wait(6),
            DuelStep::Cheat(Cheat::EquipNeutral {
                tier: Some(dotaoss_proto::CheatNeutralTier::of::<2>()),
                artifact: Some(item("item_psychic_headband")),
                enchantment: None,
                curio_boost: false,
            }),
            DuelStep::Wait(10),
            DuelStep::key("KeyG"),
            DuelStep::Wait(8),
        ];

        // 5. shop_neutrals_demo: Neutrals View All with 2 allied hero filters and equipped neutral
        // (matching Dota 7029 `shop_neutrals_all_2allies.png` — zero highlight in ALL view).
        let neutrals_demo_script = vec![
            DuelStep::Wait(4),
            DuelStep::click_panel(&["SpawnAllyButton"]),
            DuelStep::Wait(10),
            DuelStep::Cheat(Cheat::EquipNeutral {
                tier: Some(dotaoss_proto::CheatNeutralTier::of::<4>()),
                artifact: Some(item("item_chipped_vest")),
                enchantment: Some(dotaoss_proto::NeutralEnchantmentView {
                    item: item("item_enhancement_timeless"),
                    level: dotaoss_core::neutral_enchantment_level(
                        4,
                        item("item_enhancement_timeless"),
                    )
                    .expect("timeless level"),
                }),
                curio_boost: false,
            }),
            DuelStep::Wait(10),
        ];
        let mut neutrals_demo_pointer = Vec::new();
        neutrals_demo_pointer.extend(click_steps(&["quickbuy", "ShopButton"]));
        neutrals_demo_pointer.extend(click_steps(&["shop", "GridNeutralsTab"]));
        neutrals_demo_pointer.extend(click_steps(&["shop", "ViewAllButton"]));
        neutrals_demo_pointer.push(PointerStep::move_pixel(ASIDE, SETTLED));

        // 6 & 7. autocast_glow_f0 / f15: Huskar Burning Spears enabled autocast particle glow.
        let autocast_script = |wait_ticks: u32| {
            vec![
                DuelStep::Wait(4),
                DuelStep::Cheat(Cheat::Levels { count: 4 }),
                DuelStep::key("KeyO"),
                DuelStep::key("KeyW"),
                DuelStep::Wait(4),
                DuelStep::Key {
                    code: "KeyW".to_owned(),
                    alt: true,
                },
                DuelStep::Wait(wait_ticks),
            ]
        };

        // 8. shop_dagon_bot2: Search "travel" + Boots of Travel -> Boots of Travel 2 combine tree.
        let mut shop_bot2_script = vec![
            DuelStep::Wait(4),
            DuelStep::click_panel(&["quickbuy", "ShopButton"]),
            DuelStep::Wait(4),
            DuelStep::click_panel(&["shop", "SearchTextEntry"]),
        ];
        for code in ["KeyT", "KeyR", "KeyA", "KeyV", "KeyE", "KeyL"] {
            shop_bot2_script.push(DuelStep::key(code));
        }
        shop_bot2_script.push(DuelStep::Wait(6));
        shop_bot2_script.push(DuelStep::click_panel(&[
            "shop",
            "SearchResults",
            "SearchResultsContents",
            "@first:DOTAShopItem",
        ]));
        shop_bot2_script.push(DuelStep::Wait(6));

        // 9. buff_ring_cw: Disperser self-buff at ~50% elapsed emptying clockwise from 12 o'clock.
        let buff_cw_script = vec![
            DuelStep::Wait(4),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_disperser"),
            }),
            DuelStep::Wait(4),
            DuelStep::click_panel(&["inventory_slot_0", "AbilityButton"]),
            DuelStep::Point(DuelPlace::Hero),
            DuelStep::Click,
            DuelStep::Wait(60),
        ];

        let specs = [
            make(
                "demo_6plus_heroes",
                HeroId::AXE,
                many_script,
                vec![PointerStep::move_pixel(ASIDE, 0)],
            ),
            make(
                "barriers_phys_mag_all",
                HeroId::AXE,
                barriers_script,
                vec![PointerStep::move_pixel(ASIDE, SETTLED)],
            ),
            make("item_rmb_hover", HeroId::AXE, rmb_script, rmb_pointer),
            make(
                "neutral_slot_hotkey",
                HeroId::AXE,
                neutral_script,
                vec![PointerStep::move_pixel(ASIDE, 0)],
            ),
            make(
                "shop_neutrals_demo",
                HeroId::AXE,
                neutrals_demo_script,
                neutrals_demo_pointer,
            ),
            make(
                "autocast_glow_f0",
                HeroId::HUSKAR,
                autocast_script(24),
                vec![PointerStep::move_pixel(ASIDE, 0)],
            ),
            make(
                "autocast_glow_f15",
                HeroId::HUSKAR,
                autocast_script(39),
                vec![PointerStep::move_pixel(ASIDE, 0)],
            ),
            make(
                "shop_dagon_bot2",
                HeroId::AXE,
                shop_bot2_script,
                vec![PointerStep::move_pixel(ASIDE, SETTLED)],
            ),
            make(
                "buff_ring_cw",
                HeroId::AXE,
                buff_cw_script,
                vec![PointerStep::move_pixel(ASIDE, 0)],
            ),
        ];

        let _gpu = gpu_permit();
        let native = native_harness()
            .capture_batch(&specs)
            .expect("capture UX polish surfaces on Native Vulkan");
        let web = WebHarness::discover()
            .expect("Chromium WebGPU harness")
            .capture_batch(&specs)
            .expect("capture UX polish surfaces on Chromium WebGPU");

        let q6_rect = |q6: [i32; 4]| -> [usize; 4] {
            [
                (q6[0].max(0) >> 6) as usize,
                (q6[1].max(0) >> 6) as usize,
                (q6[2].max(0) >> 6) as usize,
                (q6[3].max(0) >> 6) as usize,
            ]
        };
        let panel_rect = |frame: &FrameCapture, id: &str| -> Option<[usize; 4]> {
            frame
                .ui
                .panels
                .iter()
                .find(|p| p.id == id && p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0)
                .map(|p| q6_rect(p.rect_q6))
        };
        let rect_pixels = |frame: &FrameCapture, [x, y, w, h]: [usize; 4]| -> Vec<[u8; 3]> {
            let stride = frame.image.width as usize;
            let mut out = Vec::with_capacity(w * h);
            for py in y..(y + h).min(frame.image.height as usize) {
                for px in x..(x + w).min(stride) {
                    let off = (py * stride + px) * 4;
                    out.push([frame.rgba8[off], frame.rgba8[off + 1], frame.rgba8[off + 2]]);
                }
            }
            out
        };

        let mut failures = Vec::new();
        for ((spec, nat), wb) in specs.iter().zip(&native).zip(&web) {
            let compared = compare_captures(nat, wb, &ParityPolicy::native_vs_web());
            if let Some(out) = capture_out_dir() {
                save_comparison_artifacts(&out, &spec.id, nat, wb, &compared)
                    .expect("write Native vs Chromium comparison artifacts");
            }
            failures.extend(
                compared
                    .failures
                    .iter()
                    .map(|why| format!("{}: {why}", spec.id)),
            );
        }

        // Verify Chromium WebGPU rendered real surface invariants (not blank-on-both parity).
        let by_id = |id: &str| -> &FrameCapture {
            let idx = specs.iter().position(|s| s.id == id).expect(id);
            &web[idx]
        };

        // 1. demo_6plus_heroes: >= 10 heroes rendered in world snapshot.
        let hero_count = by_id("demo_6plus_heroes")
            .world
            .units
            .iter()
            .filter(|u| u.kind == "Hero")
            .count();
        if hero_count < 10 {
            failures.push(format!(
                "demo_6plus_heroes: expected >=10 heroes on web, got {hero_count}"
            ));
        }

        // 2. barriers_phys_mag_all: All/Physical/Magical barrier segments present on web HUD bar.
        let barrier_frame = by_id("barriers_phys_mag_all");
        if let Some(rect) = panel_rect(barrier_frame, "BarrierContainer") {
            let px = rect_pixels(barrier_frame, rect);
            let gold = px
                .iter()
                .filter(|&&[r, g, b]| r > 170 && g > 130 && b < 130 && r > g.saturating_add(15))
                .count();
            let red = px
                .iter()
                .filter(|&&[r, g, b]| r > 140 && g < 110 && b < 110 && r > g.saturating_add(60))
                .count();
            let blue = px
                .iter()
                .filter(|&&[r, g, b]| b > 150 && g > 100 && r < 145 && b > r.saturating_add(40))
                .count();
            if gold < 15 || red < 15 || blue < 15 {
                failures.push(format!(
                    "barriers_phys_mag_all: web HUD barriers gold={gold} red={red} blue={blue}"
                ));
            }
        } else {
            failures.push("barriers_phys_mag_all: BarrierContainer missing on web".into());
        }

        // 3. item_rmb_hover: Sell row visible and opaque highlighted on web.
        let rmb_frame = by_id("item_rmb_hover");
        if let Some(rect) = panel_rect(rmb_frame, "Sell") {
            let sample = [
                rect[0] + 76,
                rect[1] + 6,
                rect[2].saturating_sub(84),
                rect[3].saturating_sub(12),
            ];
            let px = rect_pixels(rmb_frame, sample);
            let n = px.len().max(1) as f32;
            let avg = [
                px.iter().map(|p| f32::from(p[0])).sum::<f32>() / n,
                px.iter().map(|p| f32::from(p[1])).sum::<f32>() / n,
                px.iter().map(|p| f32::from(p[2])).sum::<f32>() / n,
            ];
            if !(62.0..=84.0).contains(&avg[0]) || !(80.0..=104.0).contains(&avg[2]) {
                failures.push(format!(
                    "item_rmb_hover: unexpected web Sell hover rgb={avg:?}"
                ));
            }
        } else {
            failures.push("item_rmb_hover: Sell menu panel missing on web".into());
        }

        // 4. neutral_slot_hotkey: hotkey container visible on web.
        if panel_rect(
            by_id("neutral_slot_hotkey"),
            "inventory_neutral_slot_HotkeyContainer",
        )
        .is_none()
        {
            failures.push("neutral_slot_hotkey: hotkey container not visible on web".into());
        }

        // 5. shop_neutrals_demo: NeutralItemsSelectAllButton visible on web.
        if panel_rect(by_id("shop_neutrals_demo"), "NeutralItemsSelectAllButton").is_none() {
            failures.push("shop_neutrals_demo: Neutrals tab header missing on web".into());
        }

        // 6 & 7. autocast_glow_f0 vs f15: golden border pixels animate on web!
        let f0_frame = by_id("autocast_glow_f0");
        let f15_frame = by_id("autocast_glow_f15");
        if let Some(rect) = panel_rect(f0_frame, "AutoCasting") {
            let p0 = rect_pixels(f0_frame, rect);
            let p15 = rect_pixels(f15_frame, rect);
            let golden = |px: &[[u8; 3]]| {
                px.iter()
                    .filter(|&&[r, g, b]| r > 170 && g > 80 && r > b.saturating_add(45))
                    .count()
            };
            let diff = p0
                .iter()
                .zip(&p15)
                .filter(|(a, b)| {
                    a[0].abs_diff(b[0]) > 12 || a[1].abs_diff(b[1]) > 12 || a[2].abs_diff(b[2]) > 12
                })
                .count();
            if golden(&p0) <= 60 || golden(&p15) <= 60 || diff <= 60 {
                failures.push(format!(
                    "autocast_glow: web f0_gold={} f15_gold={} diff={}",
                    golden(&p0),
                    golden(&p15),
                    diff
                ));
            }
        } else {
            failures.push("autocast_glow_f0: AutoCasting panel missing on web".into());
        }

        // 8. shop_dagon_bot2: SearchResults and CombineInto0 visible on web.
        let shop_frame = by_id("shop_dagon_bot2");
        if panel_rect(shop_frame, "SearchResults").is_none()
            || panel_rect(shop_frame, "CombineInto0").is_none()
        {
            failures.push("shop_dagon_bot2: SearchResults or CombineInto0 missing on web".into());
        }

        // 9. buff_ring_cw: Disperser timed buff (last visible DOTABuff, after innate passive) has
        // left half green and right half emptied on web.
        let buff_frame = by_id("buff_ring_cw");
        let buff_rect = buff_frame
            .ui
            .panels
            .iter()
            .rfind(|p| p.kind == "DOTABuff" && p.visible && (p.rect_q6[2] >> 6) > 16)
            .map(|p| q6_rect(p.rect_q6));
        if let Some([x, y, w, h]) = buff_rect {
            let half = w / 2;
            let is_green = |&&[r, g, b]: &&[u8; 3]| g > r.max(b).saturating_add(30);
            let left_g = rect_pixels(buff_frame, [x, y, half, h])
                .iter()
                .filter(is_green)
                .count();
            let right_g = rect_pixels(buff_frame, [x + half, y, w - half, h])
                .iter()
                .filter(is_green)
                .count();
            if left_g <= 100 || left_g <= right_g * 4 {
                failures.push(format!(
                    "buff_ring_cw: web left_green={left_g} right_green={right_g}"
                ));
            }
        } else {
            failures.push("buff_ring_cw: visible DOTABuff missing on web".into());
        }

        expect(
            failures,
            Expected::contract(
                "all 9 HUD/shop UX polish surfaces render cleanly and match between Native Vulkan and Chromium WebGPU",
                Vec::<String>::new(),
            ),
        );
    }

    #[test]
    fn hud_tooltips_cdr_charge_rings_and_neutrals_order_match_native_vulkan_and_chromium_webgpu() {
        use dotaoss_proto::{Cheat, HeroId, ModifierSpec, Target};
        use gemdota_present::capture::{
            CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, DuelPlace, DuelStep,
            FrameCapture, PointerGesture, PointerStep,
        };
        use gemdota_testkit::capture::FrameSpec;

        const VIEWPORT: [u32; 2] = [1920, 1080];
        const SETTLED: u64 = 250_000_000;
        // 150ms hover delay + 175ms opacity fade-in = 325ms; wait 500ms so tooltips settle at 100%.
        const TOOLTIP_SETTLED: u64 = 500_000_000;
        const ASIDE: [u32; 2] = [960, 700];

        let item = |key: &str| dotaoss_core::item_by_key(key).expect(key);
        let pack = demo_pack_dir();
        let make =
            |id: &str, hero: HeroId, script: Vec<DuelStep>, pointer_steps: Vec<PointerStep>| {
                FrameSpec {
                    id: id.to_owned(),
                    scene: CaptureScene::Duel {
                        hero_id: hero.0,
                        script,
                    },
                    replay_path: None,
                    replay_bytes: None,
                    pack_dir: pack.to_path_buf(),
                    tick: 0,
                    play_from_tick: None,
                    fraction_q16: 0,
                    perspective: CapturePerspective::Radiant,
                    viewport: VIEWPORT,
                    camera: CameraTarget::KeepInitial,
                    zoom_steps: 0,
                    key_steps: Vec::new(),
                    pointer_steps,
                    batching: CaptureBatching::Indirect,
                }
            };
        let click_steps = |path: &[&str]| {
            [
                PointerStep::panel_gesture(path, PointerGesture::Down, 0),
                PointerStep::panel_gesture(path, PointerGesture::Up, SETTLED),
            ]
        };

        // 1. Axe Berserker's Call with Octarine Core (20% CDR -> 14.4 / 12.8 / 11.2 / 9.6).
        let axe_oct_script = vec![
            DuelStep::Wait(4),
            DuelStep::key("KeyO"),
            DuelStep::key("KeyQ"),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_octarine_core"),
            }),
            DuelStep::Wait(10),
        ];

        // 2. Axe Berserker's Call with stacked 49% CDR + 30% mana cost reduction.
        let axe_stacked_script = vec![
            DuelStep::Wait(4),
            DuelStep::key("KeyO"),
            DuelStep::key("KeyQ"),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_octarine_core"),
            }),
            DuelStep::Cheat(Cheat::EquipNeutral {
                tier: Some(dotaoss_proto::CheatNeutralTier::of::<4>()),
                artifact: Some(item("item_psychic_headband")),
                enchantment: Some(dotaoss_proto::NeutralEnchantmentView {
                    item: item("item_enhancement_feverish"),
                    level: dotaoss_core::neutral_enchantment_level(
                        4,
                        item("item_enhancement_feverish"),
                    )
                    .expect("feverish level"),
                }),
                curio_boost: false,
            }),
            DuelStep::Cheat(Cheat::ApplyModifier {
                target: Target::None,
                spec: dotaoss_proto::BoundedModifierSpec::new(ModifierSpec {
                    cooldown_rate: 7_500,
                    mana_cost_rate: 7_000,
                    ..ModifierSpec::NOMINAL
                })
                .expect("bounded modifier"),
                ticks: dotaoss_proto::ModifierTicks::of::<3600>(),
            }),
            DuelStep::Wait(10),
        ];

        // 3. Held Force Staff with Octarine Core (15.2s cooldown).
        let force_oct_script = vec![
            DuelStep::Wait(4),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_octarine_core"),
            }),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_force_staff"),
            }),
            DuelStep::Wait(10),
        ];

        // 4. Shop Blink Dagger while Axe holds Octarine Core (stays unscaled at 15).
        let mut shop_blink_script = vec![
            DuelStep::Wait(4),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_octarine_core"),
            }),
            DuelStep::Wait(6),
            DuelStep::click_panel(&["quickbuy", "ShopButton"]),
            DuelStep::Wait(6),
            DuelStep::click_panel(&["shop", "SearchTextEntry"]),
        ];
        for code in ["KeyB", "KeyL", "KeyI", "KeyN", "KeyK"] {
            shop_blink_script.push(DuelStep::key(code));
        }
        shop_blink_script.push(DuelStep::Wait(8));

        // 5. Sniper Shrapnel with Octarine Core (charge restore 35 -> 28).
        let sniper_oct_script = vec![
            DuelStep::Wait(4),
            DuelStep::key("KeyO"),
            DuelStep::key("KeyQ"),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_octarine_core"),
            }),
            DuelStep::Wait(10),
        ];

        // 6. All three charge-restoring items + three non-recharging controls after Refresh.
        let item_rings_script = vec![
            DuelStep::Wait(4),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_holy_locket"),
            }),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_hand_of_midas"),
            }),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_consecrated_wraps"),
            }),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_urn_of_shadows"),
            }),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_magic_wand"),
            }),
            DuelStep::Cheat(Cheat::Item {
                item: item("item_bottle"),
            }),
            DuelStep::Wait(6),
            DuelStep::Cheat(Cheat::Refresh),
            DuelStep::Wait(10),
        ];

        // 7. Sniper Shrapnel mid-recharge clockwise green arc.
        let shrapnel_ring_script = vec![
            DuelStep::Wait(4),
            DuelStep::Cheat(Cheat::Levels { count: 29 }),
            DuelStep::key("KeyO"),
            DuelStep::key("KeyQ"),
            DuelStep::Wait(4),
            DuelStep::key("KeyQ"),
            DuelStep::Point(DuelPlace::Hero),
            DuelStep::Click,
            DuelStep::Wait(360),
        ];

        // 8. Neutrals View All filtered by Axe (global enchantments first, then Strength).
        let neutrals_filtered_script = vec![
            DuelStep::Wait(4),
            DuelStep::Cheat(Cheat::Madstone {
                amount: dotaoss_proto::CheatMadstone::of::<6>(),
            }),
            DuelStep::Wait(10),
            DuelStep::Cheat(Cheat::EquipNeutral {
                tier: Some(dotaoss_proto::CheatNeutralTier::of::<4>()),
                artifact: Some(item("item_chipped_vest")),
                enchantment: Some(dotaoss_proto::NeutralEnchantmentView {
                    item: item("item_enhancement_timeless"),
                    level: dotaoss_core::neutral_enchantment_level(
                        4,
                        item("item_enhancement_timeless"),
                    )
                    .expect("timeless level"),
                }),
                curio_boost: false,
            }),
            DuelStep::Wait(10),
        ];
        let mut neutrals_filtered_pointer = Vec::new();
        neutrals_filtered_pointer.extend(click_steps(&["quickbuy", "ShopButton"]));
        neutrals_filtered_pointer.extend(click_steps(&["shop", "GridNeutralsTab"]));
        neutrals_filtered_pointer.extend(click_steps(&["shop", "ViewAllButton"]));
        neutrals_filtered_pointer.extend(click_steps(&[
            "shop",
            "NeutralItemsPlayerButtonsTeam0",
            "PlayerFilter0",
        ]));
        neutrals_filtered_pointer.push(PointerStep::move_pixel(ASIDE, SETTLED));

        let specs = [
            make(
                "cdr_axe_q_octarine",
                HeroId::AXE,
                axe_oct_script,
                vec![PointerStep::hover_panel(
                    &["abilities", "Ability0", "AbilityButton"],
                    TOOLTIP_SETTLED,
                )],
            ),
            make(
                "cdr_axe_q_stacked",
                HeroId::AXE,
                axe_stacked_script,
                vec![PointerStep::hover_panel(
                    &["abilities", "Ability0", "AbilityButton"],
                    TOOLTIP_SETTLED,
                )],
            ),
            make(
                "cdr_item_force_octarine",
                HeroId::AXE,
                force_oct_script,
                vec![PointerStep::hover_panel(
                    &["inventory_slot_1", "AbilityButton"],
                    TOOLTIP_SETTLED,
                )],
            ),
            make(
                "cdr_shop_blink_unscaled",
                HeroId::AXE,
                shop_blink_script,
                vec![PointerStep::hover_panel(
                    &[
                        "shop",
                        "SearchResults",
                        "SearchResultsContents",
                        "@first:DOTAShopItem",
                    ],
                    TOOLTIP_SETTLED,
                )],
            ),
            make(
                "cdr_sniper_shrapnel_octarine",
                HeroId::SNIPER,
                sniper_oct_script,
                vec![PointerStep::hover_panel(
                    &["abilities", "Ability0", "AbilityButton"],
                    TOOLTIP_SETTLED,
                )],
            ),
            make(
                "item_charge_rings_live",
                HeroId::AXE,
                item_rings_script,
                vec![PointerStep::move_pixel(ASIDE, 0)],
            ),
            make(
                "shrapnel_charge_ring_partial",
                HeroId::SNIPER,
                shrapnel_ring_script,
                vec![PointerStep::move_pixel(ASIDE, 0)],
            ),
            make(
                "shop_neutrals_hero_filtered",
                HeroId::AXE,
                neutrals_filtered_script,
                neutrals_filtered_pointer,
            ),
        ];

        let _gpu = gpu_permit();
        let native = native_harness()
            .capture_batch(&specs)
            .expect("capture HUD tooltips/rings/neutrals surfaces on Native Vulkan");
        let web = WebHarness::discover()
            .expect("Chromium WebGPU harness")
            .capture_batch(&specs)
            .expect("capture HUD tooltips/rings/neutrals surfaces on Chromium WebGPU");

        let mut failures = Vec::new();
        for ((spec, nat), wb) in specs.iter().zip(&native).zip(&web) {
            let compared = compare_captures(nat, wb, &ParityPolicy::native_vs_web());
            if let Some(out) = capture_out_dir() {
                save_comparison_artifacts(&out, &spec.id, nat, wb, &compared)
                    .expect("write Native vs Chromium comparison artifacts");
            }
            failures.extend(
                compared
                    .failures
                    .iter()
                    .map(|why| format!("{}: {why}", spec.id)),
            );
        }

        let by_id = |id: &str| -> &FrameCapture {
            let idx = specs.iter().position(|s| s.id == id).expect(id);
            &web[idx]
        };
        let panel_text = |frame: &FrameCapture, id: &str| -> Option<String> {
            frame
                .ui
                .panels
                .iter()
                .find(|p| p.id == id && p.visible)
                .and_then(|p| p.text.as_deref())
                .map(|s| s.trim().to_owned())
        };
        let has_visible_text = |frame: &FrameCapture, needle: &str| -> bool {
            frame
                .ui
                .panels
                .iter()
                .any(|p| p.visible && p.text.as_deref().is_some_and(|t| t.trim() == needle))
        };

        for tip_id in [
            "cdr_axe_q_octarine",
            "cdr_axe_q_stacked",
            "cdr_item_force_octarine",
            "cdr_shop_blink_unscaled",
            "cdr_sniper_shrapnel_octarine",
        ] {
            let tip_opacity = by_id(tip_id)
                .ui
                .panels
                .iter()
                .find(|p| p.id == "DOTATooltipAbilityWindow" && p.visible)
                .map(|p| p.opacity_q16);
            if tip_opacity != Some(65_536) {
                failures.push(format!(
                    "{tip_id}: expected full opacity (65536), got {tip_opacity:?}"
                ));
            }
        }
        let axe_oct = by_id("cdr_axe_q_octarine");
        if panel_text(axe_oct, "AbilityCooldown").as_deref() != Some("14.4 / 12.8 / 11.2 / 9.6")
            || panel_text(axe_oct, "CurrentAbilityCooldown").as_deref() != Some("14.4")
            || panel_text(axe_oct, "CurrentAbilityManaCost").as_deref() != Some("90")
        {
            failures.push(format!(
                "cdr_axe_q_octarine: unexpected web cd={:?} top_cd={:?} top_mana={:?}",
                panel_text(axe_oct, "AbilityCooldown"),
                panel_text(axe_oct, "CurrentAbilityCooldown"),
                panel_text(axe_oct, "CurrentAbilityManaCost"),
            ));
        }
        let stacked = by_id("cdr_axe_q_stacked");
        if panel_text(stacked, "AbilityCooldown").as_deref() != Some("9.2 / 8.2 / 7.1 / 6.1")
            || panel_text(stacked, "AbilityManaCost").as_deref() != Some("63 / 70 / 77 / 84")
            || panel_text(stacked, "CurrentAbilityCooldown").as_deref() != Some("9.2")
            || panel_text(stacked, "CurrentAbilityManaCost").as_deref() != Some("63")
        {
            failures.push(format!(
                "cdr_axe_q_stacked: unexpected web cd={:?} mana={:?} top_cd={:?} top_mana={:?}",
                panel_text(stacked, "AbilityCooldown"),
                panel_text(stacked, "AbilityManaCost"),
                panel_text(stacked, "CurrentAbilityCooldown"),
                panel_text(stacked, "CurrentAbilityManaCost"),
            ));
        }
        if !has_visible_text(by_id("cdr_item_force_octarine"), "15.2") {
            failures.push("cdr_item_force_octarine: expected 15.2 on web".into());
        }
        let shop_blink = by_id("cdr_shop_blink_unscaled");
        if !has_visible_text(shop_blink, "15") || has_visible_text(shop_blink, "12") {
            failures.push("cdr_shop_blink_unscaled: expected unscaled 15 on web".into());
        }
        let shrapnel_oct = by_id("cdr_sniper_shrapnel_octarine");
        if panel_text(shrapnel_oct, "AbilityCooldown").as_deref() != Some("28")
            || panel_text(shrapnel_oct, "CurrentAbilityManaCost").as_deref() != Some("75")
            || panel_text(shrapnel_oct, "CurrentAbilityCooldown").is_some()
        {
            failures.push(format!(
                "cdr_sniper_shrapnel_octarine: unexpected web cd={:?} top_mana={:?} top_cd={:?}",
                panel_text(shrapnel_oct, "AbilityCooldown"),
                panel_text(shrapnel_oct, "CurrentAbilityManaCost"),
                panel_text(shrapnel_oct, "CurrentAbilityCooldown"),
            ));
        }
        let rings = by_id("item_charge_rings_live");
        let visible_borders = rings
            .ui
            .panels
            .iter()
            .filter(|p| p.id == "ItemChargesBorder" && p.visible)
            .count();
        if visible_borders != 3 {
            failures.push(format!(
                "item_charge_rings_live: expected 3 visible ItemChargesBorder on web, got {visible_borders}"
            ));
        }
        let shrapnel_ring = by_id("shrapnel_charge_ring_partial");
        if !shrapnel_ring
            .ui
            .panels
            .iter()
            .any(|p| p.id == "AbilityChargesBorder" && p.visible)
        {
            failures
                .push("shrapnel_charge_ring_partial: AbilityChargesBorder missing on web".into());
        }
        let filtered = by_id("shop_neutrals_hero_filtered");
        if !filtered
            .ui
            .panels
            .iter()
            .any(|p| p.id == "PlayerFilter0" && p.visible)
        {
            failures.push("shop_neutrals_hero_filtered: PlayerFilter0 missing on web".into());
        }
        let tier_visual_order: Vec<Vec<usize>> = filtered
            .ui
            .panels
            .iter()
            .filter(|p| p.id == "NeutralEnhancementsList" && p.visible)
            .map(|list| {
                let kids: Vec<_> = filtered
                    .ui
                    .panels
                    .iter()
                    .filter(|p| {
                        p.parent_slot == Some(list.slot) && p.kind == "DOTAShopItem" && p.visible
                    })
                    .collect();
                let mut by_slot: Vec<u32> = kids.iter().map(|p| p.slot).collect();
                by_slot.sort_unstable();
                let mut visual: Vec<(i32, i32, u32)> = kids
                    .iter()
                    .map(|p| (p.rect_q6[1], p.rect_q6[0], p.slot))
                    .collect();
                visual.sort_unstable();
                visual
                    .into_iter()
                    .map(|(_, _, slot)| by_slot.iter().position(|&s| s == slot).unwrap())
                    .collect()
            })
            .collect();
        // Visible Axe enchantments are allocated in catalog ALL order (Strength first, Global
        // last), so global-first visual display places the trailing Global slots ahead of Strength.
        let expected_axe_visual = vec![
            vec![2, 3, 0, 1],
            vec![3, 4, 0, 1, 2],
            vec![3, 4, 0, 1, 2],
            vec![1, 2, 3, 4, 0],
        ];
        if tier_visual_order != expected_axe_visual {
            failures.push(format!(
                "shop_neutrals_hero_filtered: visual enchantment order {tier_visual_order:?} != expected {expected_axe_visual:?}"
            ));
        }

        expect(
            failures,
            Expected::contract(
                "CDR tooltips, item/ability charge-restore rings, and hero-filtered Neutrals ordering match between Native Vulkan and Chromium WebGPU",
                Vec::<String>::new(),
            ),
        );
    }
}

/// Where the bright letters of a label lie within a part of the screen: from the first to the last
/// column that has any, and the same of the rows.
fn ink(screen: &Screen, [x, y, width, height]: [usize; 4]) -> [usize; 4] {
    /// Of 765, for what is written and none of the button under it.
    const BRIGHT: f32 = 450.0;
    let part = screen.brightness([x, y, width, height]);
    let lit = (0..part.len()).filter(|&place| part[place] > BRIGHT);
    let lit: Vec<_> = lit.map(|n| [n % width, n / width]).collect();
    let ends = |axis: usize, from: usize| {
        let along = lit.iter().map(|place| from + place[axis]);
        let ends = along.clone().min().zip(along.max());
        ends.expect("something is written there")
    };
    let [(left, right), (top, bottom)] = [ends(0, x), ends(1, y)];
    [left, right, top, bottom]
}

/// A space is as wide as the letters around it make it, also where another font has to draw them.
#[test]
fn the_words_on_the_buttons_are_as_wide_as_in_the_game() {
    /// So far around the letters of a button there is nothing else.
    const AROUND: usize = 12;
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    screen.hand(Gesture::Move, [960, 400]);
    wait(&mut screen, 20);
    screen.save("demo_buttons");
    // The first and the last column and row of each, on a picture of the game at this size.
    let labels = [
        ("SWAP TEAM", [18, 88, 398, 405]),
        ("CHANGE MY HERO", [75, 204, 216, 225]),
        ("INVULN", [26, 79, 359, 368]),
        ("RESET", [121, 160, 395, 404]),
    ];
    let inked = labels.map(|(label, [left, right, top, bottom])| {
        let part = [
            left - AROUND,
            top - AROUND / 2,
            right - left + 2 * AROUND,
            bottom - top + AROUND,
        ];
        (label, ink(&screen, part))
    });
    for ((label, seen), (_, wanted)) in inked.into_iter().zip(labels) {
        let is_there = seen.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 1);
        expect_that((seen, wanted), is_there, label);
    }
}

/// The neutral slot pixels from the middle third of the neutral inventory slot.
fn neutral_slot_pixels(screen: &Screen) -> Vec<[u8; 3]> {
    let [x, y, width, height] = place(screen.ui(), &["inventory_neutral_slot"]);
    screen.colours([
        x + width / 3,
        y + height / 3,
        (width / 3).max(1),
        (height / 3).max(1),
    ])
}

fn neutral_slot_differs(current: &[[u8; 3]], other: &[[u8; 3]]) -> bool {
    let changed = current
        .iter()
        .zip(other)
        .flat_map(|(a, b)| a.iter().zip(b))
        .filter(|(a, b)| a.abs_diff(**b) > 24)
        .count();
    changed > other.len() * 3 / 4
}

/// All 48 stock neutral artifacts across tiers 1 through 4.
const ALL_NEUTRAL_ARTIFACTS: [(&str, Option<u8>); 48] = [
    ("item_chipped_vest", None),
    ("item_ash_legion_shield", None),
    ("item_possessed_mask", None),
    ("item_dormant_curio", None),
    ("item_red_ledger", None),
    ("item_weighted_dice", None),
    ("item_polliwog_charm", None),
    ("item_seeds_of_serenity", None),
    ("item_foragers_kit", None),
    ("item_kobold_cup", None),
    ("item_stonefeather_satchel", None),
    ("item_pogo_stick", None),
    ("item_psychic_headband", None),
    ("item_safety_bubble", None),
    ("item_metamorphic_mandible", None),
    ("item_jidi_pollen_bag", None),
    ("item_brick", None),
    ("item_crippling_crossbow", None),
    ("item_imp_claw", None),
    ("item_gunpowder_gauntlets", None),
    ("item_defiant_shell", None),
    ("item_partisans_brand", None),
    ("item_spellslinger", None),
    ("item_mana_draught", None),
    ("item_prophets_pendulum", Some(3)),
    ("item_dandelion_amulet", Some(3)),
    ("item_idol_of_screeauk", Some(3)),
    ("item_balmhook", Some(3)),
    ("item_rattlecage", Some(3)),
    ("item_stormcrafter", Some(3)),
    ("item_enchanters_bauble", Some(3)),
    ("item_ceremonial_robe", Some(3)),
    ("item_harmonizer", Some(3)),
    ("item_vile_phial", Some(3)),
    ("item_serrated_shiv", Some(3)),
    ("item_revenants_brooch", Some(3)),
    ("item_fallen_sky", Some(4)),
    ("item_flicker", Some(4)),
    ("item_minotaur_horn", Some(4)),
    ("item_mind_breaker", Some(4)),
    ("item_divine_regalia", Some(4)),
    ("item_heavy_blade", Some(4)),
    ("item_helm_of_the_hivemind", Some(4)),
    ("item_dezun_bloodrite", Some(4)),
    ("item_conjurers_catalyst", Some(4)),
    ("item_giants_ring", Some(4)),
    ("item_demonicon", Some(4)),
    ("item_riftshadow_prism", Some(4)),
];

fn verify_neutral_artifacts(artifacts: &[(&str, Option<u8>)]) {
    use super::hud_heroes::{fresh_demo, step_ticks};
    use dotaoss_proto::Vec2;

    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(HeroId::SVEN);
    let start = hero(&screen, HeroId::SVEN).pos;
    screen.forget();
    screen.order(Action::Move(start + Vec2::from_ints(200, 0)));
    step_ticks(&mut screen, 40);
    expect_that(
        screen.peak(),
        screen.peak() > 0.05,
        "hero movement is audible",
    );
    let mut pictures: Vec<(&str, Vec<[u8; 3]>)> =
        vec![("no artifact", neutral_slot_pixels(&screen))];
    let mut wordless = Vec::new();
    for &(key, tier) in artifacts {
        let artifact = ItemId::from_key(key);
        expect_that(key, artifact.is_some(), "stock neutral artifact");
        screen.order(Action::Setup(Cheat::EquipNeutral {
            tier: tier.map(|t| t.try_into().expect("tier")),
            artifact,
            enchantment: None,
            curio_boost: false,
        }));
        step_ticks(&mut screen, 12);
        screen.hand(Gesture::Move, [900, 300]);
        wait(&mut screen, 6);
        let bare = screen.picture();
        let current = neutral_slot_pixels(&screen);
        for (other, picture) in &pictures {
            expect_that(
                (key, *other),
                neutral_slot_differs(&current, picture),
                "each neutral artifact renders a distinct icon in the neutral slot",
            );
        }
        pictures.push((key, current));
        let slot = screen.middle_of(&["inventory_neutral_slot"]);
        screen.hand(Gesture::Move, slot);
        wait(&mut screen, 18);
        let words = texts(screen.ui(), &["Tooltips"]);
        if words.len() < 2 || screen.picture() == bare {
            wordless.push(format!("{key}: {words:?}"));
        }
    }
    expect(
        wordless,
        Expected::contract(
            "every neutral artifact renders a distinct icon and opens its tooltip with words on hover",
            Vec::<String>::new(),
        ),
    );
}

#[test]
fn every_artifact_of_the_first_tiers_has_a_picture_of_its_own() {
    verify_neutral_artifacts(&ALL_NEUTRAL_ARTIFACTS);
}

#[test]
fn late_neutral_items_have_their_picture_and_words() {
    verify_neutral_artifacts(&ALL_NEUTRAL_ARTIFACTS[24..]);
}

#[test]
#[ignore = "red: GD-G12-020: the pit of a demo is empty, as its creeps are taken away at the start"]
fn roshan_is_in_his_pit_when_a_demo_begins() {
    use super::hud_heroes::{fresh_demo, hero as hero_by_slug, step_ticks};
    use dotaoss_proto::{UnitKind, Vec2};
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(hero_by_slug("magnataur"));
    let pit = dotaoss_core::rules::DEMO_ROSHAN_PIT;
    screen.order(Action::Setup(Cheat::Invulnerable { on: true }));
    screen.order(Action::Setup(Cheat::Teleport {
        at: pit + Vec2::from_ints(-250, -150),
    }));
    screen.presenter.focus_point(now(&screen), pit);
    step_ticks(&mut screen, 60);
    expect_that(screen.peak(), screen.peak() > 0.05, "demo audio is heard");
    let has_roshan = screen
        .presenter
        .match_snapshot(now(&screen))
        .frame
        .expect("frame")
        .units()
        .any(|u| u.observation().kind == UnitKind::Roshan);
    expect(
        has_roshan,
        Expected::contract("Roshan stands in his pit at the start of a Hero Demo", true),
    );
}

#[test]
#[ignore = "red: GD-G24-023: the switches of the panel are silent"]
fn a_switch_of_the_demo_panel_clicks() {
    use super::hud_heroes::{fresh_demo, hero as hero_by_slug, step_ticks};
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(hero_by_slug("venomancer"));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    screen.order(Action::Setup(Cheat::MaxAbilities));
    step_ticks(&mut screen, 20);
    let clicks = |screen: &Screen| {
        screen.heard("UI.Button.Pressed") + screen.heard("ui_generic_button_click")
    };
    let mut heard = Vec::new();
    for handler in ["TowersEnabledButtonPressed", "SpawnCreepsButtonPressed"] {
        screen.forget();
        press_control(&mut screen, handler);
        step_ticks(&mut screen, 10);
        heard.push(clicks(&screen));
    }
    expect(
        heard,
        Expected::contract(
            "each demo panel toggle switch plays a click sound",
            vec![1, 1],
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-024: the demo starts with the gold of a match"]
fn a_hero_of_the_demo_has_the_gold_for_everything() {
    use super::hud_heroes::{fresh_demo, hero as hero_by_slug, step_ticks};
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(hero_by_slug("venomancer"));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    screen.order(Action::Setup(Cheat::MaxAbilities));
    step_ticks(&mut screen, 20);
    expect_that(screen.peak(), screen.peak() > 0.05, "demo audio is heard");
    let gold = texts(screen.ui(), &["ShopButton"]);
    let most = gold
        .iter()
        .filter_map(|word| word.replace(',', "").parse::<u32>().ok())
        .max();
    expect_that(
        (&gold, most),
        most.is_some_and(|amount| amount > 90_000),
        "Hero Demo starts with 99,999 gold shown on ShopButton",
    );
}

#[test]
#[ignore = "red: GD-G24-025: the golden assassin is left out"]
fn the_demo_offers_every_creep_of_the_small_camps() {
    use super::hud_heroes::{fresh_demo, hero as hero_by_slug, step_ticks};
    let _gpu = super::gpu_permit();
    let mut screen = fresh_demo(hero_by_slug("venomancer"));
    screen.order(Action::Setup(Cheat::Levels { count: 29 }));
    screen.order(Action::Setup(Cheat::MaxAbilities));
    step_ticks(&mut screen, 20);
    screen.forget();
    press_control(&mut screen, "ToggleAdvancedSettings(0)");
    step_ticks(&mut screen, 10);
    expect_that(
        screen.heard("ui_generic_button_click"),
        screen.heard("ui_generic_button_click") > 0,
        "opening the advanced spawn drawer plays a click sound",
    );
    let ui = screen.ui();
    let small_count = ui
        .descendants(ui.root())
        .expect("HUD panels")
        .iter()
        .filter(|row| {
            row.geometry.visible
                && row
                    .name
                    .as_deref()
                    .is_some_and(|name| name.starts_with("DemoNeutralCamp0_"))
        })
        .count();
    expect(
        small_count,
        Expected::contract("small camp spawn menu offers all 12 small-camp creeps", 12),
    );
}
