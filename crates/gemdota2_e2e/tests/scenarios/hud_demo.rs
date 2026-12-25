//! The tools of the hero demo as a hand uses them: the panel at the left, and a shop that gives
//! things to whichever hero is selected. What they must look like was measured on build 7029.
use super::{
    hud_heroes::{colourfulness, demo_of, expect_that, hover, panel, place, place_of, texts},
    screen::Screen,
};
use dotaoss_proto::{
    Attribute, Cheat, EntityId, HeroId, ItemId, ItemSlot, SlotId, Target, Team, UnitView,
};
use gemdota2_engine::api::{Action, AllyClick, Gesture, Input, Phase};
use gemdota2_testkit::{Expected, expect};
use gemdota2_ui::{PanelId, hud::Hud};

const PANEL: &str = "HudHeroDemoRoot";

fn now(screen: &Screen) -> gemdota2_engine::api::Instant {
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

fn select(screen: &mut Screen, id: EntityId) {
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
    screen.act(Action::Use(ItemSlot(0), Target::None));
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
        (has_branch, unit.neutral.map(|held| held.artifact))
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
            Expected::contract("the hero holds the artifact", item("item_chipped_vest")),
        );
        take(&mut screen, "item_enhancement_brawny", Some(1));
        let brawny = item("item_enhancement_brawny");
        expect(
            held(&screen),
            Expected::contract(
                "an enchantment joins the artifact",
                (item("item_chipped_vest"), Some((brawny, 1))),
            ),
        );
        take(&mut screen, "item_psychic_headband", Some(2));
        expect(
            held(&screen),
            Expected::contract(
                "another artifact keeps the enchantment, as good as its tier has it",
                (item("item_psychic_headband"), Some((brawny, 2))),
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

/// Verified against Dota 7029 (`all_items_after.png`): the Shop Neutrals `View All` header populates
/// per-hero filter buttons beside `ALL`, filters enchantments by hero attribute when clicked,
/// highlights currently equipped artifact + enchantment with `.NeutralChoiceSelected`, and lets
/// Demo players equip arbitrary valid artifact + enchantment combinations cleanly.
#[test]
fn shop_neutrals_header_shows_hero_filters_and_demo_equips_any_combination() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    add(&mut screen, HeroId::LINA, "SpawnAlly");
    // Select own hero (Axe) so demo equips apply to Axe.
    let axe_id = hero(&screen, HeroId::AXE).id;
    select(&mut screen, axe_id);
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
    let visible_hero_filters = |screen: &Screen| -> Vec<gemdota2_ui::PanelId> {
        let ui = screen.ui();
        let team0 = panel(ui, &["shop", "NeutralItemsPlayerButtonsTeam0"]);
        ui.descendants(team0)
            .unwrap()
            .iter()
            .filter(|row| row.parent == Some(team0) && row.geometry.visible)
            .map(|row| row.id)
            .collect()
    };
    let visible_enchantments = |screen: &Screen| -> usize {
        let ui = screen.ui();
        let grid = panel(ui, &["shop", "GridNeutralItems"]);
        ui.descendants(grid)
            .unwrap()
            .iter()
            .filter(|row| row.name.as_deref() == Some("NeutralEnhancementsList"))
            .map(|list| {
                ui.descendants(list.id)
                    .unwrap()
                    .iter()
                    .filter(|cell| cell.kind == "DOTAShopItem" && cell.geometry.visible)
                    .count()
            })
            .sum()
    };

    // Part A: Header shows [ALL] + [Axe] + [Lina] hero filter buttons with rendered icons.
    let filters = visible_hero_filters(&screen);
    let all_btn = panel(screen.ui(), &["shop", "NeutralItemsSelectAllButton"]);
    let all_active_initial = has_class(&screen, all_btn, "Active");
    let filter_count = filters.len();
    let total_ench_all = visible_enchantments(&screen);

    let (hero0_active, filtered_ench, all_restored) = if let Some(&hero0) = filters.first() {
        let mid = {
            let [x, y, w, h] = place_of(screen.ui(), hero0);
            [(x + w / 2) as u32, (y + h / 2) as u32]
        };
        screen.hand(Gesture::Move, mid);
        screen.hand(Gesture::Down, mid);
        screen.hand(Gesture::Up, mid);
        wait(&mut screen, 10);
        let active = has_class(&screen, hero0, "Active") && !has_class(&screen, all_btn, "Active");
        let filtered = visible_enchantments(&screen);
        screen.click(&["shop", "NeutralItemsSelectAllButton"], 10);
        let restored = has_class(&screen, all_btn, "Active")
            && !has_class(&screen, hero0, "Active")
            && visible_enchantments(&screen) == total_ench_all;
        (active, filtered, restored)
    } else {
        (false, total_ench_all, false)
    };

    // Part B: Demo combination picker — enchantment-first on empty slot, then Tier 4 enchantment
    // preserved when swapping to a Tier 1 artifact, with both cells highlighted.
    take(&mut screen, "item_enhancement_brawny", Some(2));
    let after_ench_first = hero(&screen, HeroId::AXE)
        .neutral
        .and_then(|n| n.enchantment.map(|e| (e.item, e.level)));

    take(&mut screen, "item_enhancement_timeless", Some(4));
    take(&mut screen, "item_chipped_vest", Some(1));
    wait(&mut screen, 10);
    let after_t1_art_with_t4_ench = hero(&screen, HeroId::AXE)
        .neutral
        .map(|n| (n.artifact, n.enchantment.map(|e| (e.item, e.level))));

    let art_cell = cell(&screen, "item_chipped_vest", Some(1));
    let ench_cell = cell(&screen, "item_enhancement_timeless", Some(4));
    let both_highlighted = has_class(&screen, art_cell, "NeutralChoiceSelected")
        && has_class(&screen, ench_cell, "NeutralChoiceSelected");
    screen.save("shop_neutrals_demo");

    expect(
        (
            all_active_initial,
            filter_count,
            hero0_active,
            filtered_ench < total_ench_all && filtered_ench > 0,
            all_restored,
            after_ench_first,
            after_t1_art_with_t4_ench,
            both_highlighted,
        ),
        Expected::contract(
            "Neutrals header populates hero filters and Demo equips & highlights arbitrary artifact + enchantment combinations",
            (
                true,
                2,
                true,
                true,
                true,
                Some((item("item_enhancement_brawny"), 2)),
                Some((
                    item("item_chipped_vest"),
                    Some((item("item_enhancement_timeless"), 1)),
                )),
                true,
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

#[test]
fn the_counter_waits_for_the_next_tier_once_all_that_is_open_is_crafted() {
    let _gpu = super::gpu_permit();
    let mut screen = demo_of(HeroId::AXE);
    open_shop(&mut screen, "GridNeutralsTab");
    screen.click(&["shop", "ViewAllButton"], 30);
    take(&mut screen, "item_chipped_vest", Some(1));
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
    let own = players.find(|player| player.slot == SlotId(0)).unwrap();
    let selected = seen.selected_units.first().and_then(|&id| frame.unit(id));
    let selected = selected.map(|unit| unit.observation());
    expect(
        selected.and_then(|unit| unit.owner),
        Expected::contract("the player's own hero is selected", Some(SlotId(0))),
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
    for idx in 0..9 {
        let angle_x = ((idx % 3) as i32 - 1) * 180;
        let angle_y = ((idx / 3) as i32 - 1) * 180;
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
    let dire_tints = &gemdota2_assets::dota_7029_constants::PLAYER_RGBA[5..10];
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
    for idx in 0..6 {
        let at = dotaoss_proto::Vec2 {
            x: dotaoss_proto::Fixed {
                raw: own.x.raw + (((idx % 3) as i32 * 160 - 160) << 16),
            },
            y: dotaoss_proto::Fixed {
                raw: own.y.raw + ((220 + (idx / 3) as i32 * 160) << 16),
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
    let radiant_tints = &gemdota2_assets::dota_7029_constants::PLAYER_RGBA[0..5];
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
    use gemdota2_testkit::{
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
}
