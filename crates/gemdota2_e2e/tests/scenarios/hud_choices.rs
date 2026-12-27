//! What a player opens over the bar of a hero to choose from or to look up: what its Scepter and
//! its Shard do, and which orbs make which spell. The places were measured on build 7029.
use super::{
    hud_demo::{item, open_shop, press_control, wait},
    hud_heroes::{colourfulness, demo_of, demo_pack_dir, expect_that, panel, place, texts},
    screen::Screen,
};
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, HeroUpgrades, SlotId};
use gemdota2_engine::api::{Action, Gesture};
use gemdota2_present::Modifiers;
use gemdota2_testkit::{Expected, expect};

const PICKER: &str = "AghanimUpgradePicker";
const CARD: &str = "InvokerSpellCard";
/// Long enough for what is opened or closed to be done moving.
const MOVE_FRAMES: usize = 20;

fn press_key(screen: &mut Screen, code: &str) {
    for down in [true, false] {
        screen.key(code, Modifiers::default(), down);
        screen.settle();
    }
    wait(screen, MOVE_FRAMES);
}

fn has_class(screen: &Screen, path: &[&str], class: &str) -> bool {
    let row = screen.ui().panel(panel(screen.ui(), path)).unwrap();
    row.classes.iter().any(|held| held == class)
}

fn is_shown(screen: &Screen, path: &[&str]) -> bool {
    let id = panel(screen.ui(), path);
    screen.ui().panel(id).unwrap().geometry.visible
}

fn upgrades(screen: &Screen) -> HeroUpgrades {
    let seen = screen
        .presenter
        .match_snapshot(super::screen::at(screen.now));
    let frame = seen.frame.as_ref().expect("a match is on");
    let mut players = frame.players().iter();
    let own = players.find(|player| player.slot == SlotId::of::<0>());
    own.and_then(|own| own.upgrades())
        .expect("the own upgrades")
}

fn expect_place(seen: [usize; 4], filmed: [usize; 4], what: &'static str) {
    expect_that((seen, filmed), seen == filmed, what);
}

/// Where the letters begin and end in a line of text, and the ground around them. They are at least
/// `apart` brighter or darker.
fn letters(screen: &Screen, path: &[&str], apart: u8) -> ([usize; 2], [u8; 3], [u8; 3]) {
    let [x, y, width, height] = place(screen.ui(), path);
    let pixels = screen.colours([x, y, width, height]);
    let middle = |channel: usize| {
        let mut values: Vec<u8> = pixels.iter().map(|colour| colour[channel]).collect();
        values.sort_unstable();
        values[values.len() / 2]
    };
    let ground = [0, 1, 2].map(middle);
    let far = |colour: &[u8; 3]| colour[1].abs_diff(ground[1]);
    let within = pixels.iter().enumerate();
    let inked = within.filter(|(_, colour)| far(colour) >= apart);
    let columns = inked.map(|(index, _)| x + index % width);
    let ends = columns.fold([usize::MAX, 0], |[first, last], column| {
        [first.min(column), last.max(column)]
    });
    let strongest = pixels.iter().max_by_key(|colour| far(colour));
    (ends, ground, *strongest.expect("a text with pixels"))
}

/// Whether the golden rim of what is selected, which is a pixel and a half wide, is on its side.
fn has_golden_rim(screen: &Screen, option: &str) -> bool {
    let [x, y, _, height] = place(screen.ui(), &[PICKER, option, "@first:Panel"]);
    let rim = screen.colours([x, y + 10, 2, height - 20]);
    let golden = rim
        .iter()
        .filter(|[r, g, b]| *r > 200 && *g > 180 && *b < 200);
    golden.count() * 3 > rim.len()
}

fn hero_with_levels() -> Screen {
    let mut screen = demo_of(HeroId::INVOKER);
    screen.act(Action::Setup(Cheat::Levels { count: 14 }));
    screen
}

#[test]
fn a_scepter_waits_in_the_inventory_until_its_option_is_chosen_with_its_key() {
    let _gpu = super::gpu_permit();
    let mut screen = hero_with_levels();
    press_control(&mut screen, "ScepterSelectedHeroes");
    wait(&mut screen, MOVE_FRAMES);
    screen.save("upgrade_scepter_waits");
    expect(
        (
            upgrades(&screen).scepter_option,
            has_class(&screen, &["inventory_slot_0"], "activate_to_use"),
            is_shown(&screen, &["inventory_slot_0", "HotkeyText"]),
        ),
        Expected::contract(
            "the Scepter waits to be used, and its key is told",
            (0, true, true),
        ),
    );

    press_key(&mut screen, "KeyZ");
    screen.save("upgrade_scepter_open");
    let window = place(screen.ui(), &[PICKER]);
    expect_place(
        window,
        [497, 467, 926, 433],
        "the window is where Dota has it",
    );
    let ends = ["Option0", "Option1", "Option2"].map(|option| {
        let [_, y, _, height] = place(screen.ui(), &[PICKER, option, "@first:Panel"]);
        y + height
    });
    expect_that(
        ends,
        ends.iter().all(|end| end.abs_diff(842) <= 1),
        "the options are as high as the highest of them",
    );
    let tag = [PICKER, "Option0", "Upgrade0", "UpgradeKind"];
    let ([first, last], ..) = letters(&screen, &tag, 60);
    expect_that(
        [first, last],
        first.abs_diff(571) <= 1 && last.abs_diff(620) <= 1,
        "the word is as small as its tag is low",
    );
    let (_, ground, ink) = letters(&screen, &[PICKER, "ConfirmButton"], 20);
    expect_that(
        (ground, ink),
        ground.iter().all(|v| v.abs_diff(69) <= 4) && ink.iter().all(|&v| v <= 28),
        "dark letters on grey while there is nothing to confirm",
    );
    let told = texts(screen.ui(), &[PICKER]);
    let wanted = [
        "Choose Scepter Upgrade",
        "ICE WALL",
        "TORNADO",
        "SUN STRIKE",
        "OPTION 1",
        "OPTION 2",
        "OPTION 3",
        "CONFIRM",
    ];
    let missing: Vec<_> = wanted
        .into_iter()
        .filter(|name| !told.iter().any(|text| text.eq_ignore_ascii_case(name)))
        .collect();
    expect_that(
        (missing.clone(), &told),
        missing.is_empty(),
        "every option is told",
    );
    let is_ready = |screen: &Screen| {
        let button = panel(screen.ui(), &[PICKER, "ConfirmButton"]);
        !screen.ui().panel(button).unwrap().state.disabled
    };
    expect(
        is_ready(&screen),
        Expected::contract("there is nothing to confirm yet", false),
    );

    screen.click(&[PICKER, "Option1"], MOVE_FRAMES);
    screen.save("upgrade_scepter_selected");
    let rims = ["Option0", "Option1", "Option2"].map(|option| has_golden_rim(&screen, option));
    expect(
        (rims, is_ready(&screen)),
        Expected::contract("the second is selected alone", ([false, true, false], true)),
    );
    // The stock badge has a crystal that is grey until the Scepter works, and then as the orb.
    let crystal = |screen: &Screen| {
        let orb = place(
            screen.ui(),
            &["InvokerAghsStatusContainer", "InvokerAghsWex"],
        );
        let [x, y, width, height] = orb;
        let below = [x + width / 4, y + height + 2, width / 2, height / 2];
        colourfulness(screen, below)
    };
    let dark = crystal(&screen);

    screen.click(&[PICKER, "ConfirmButton"], MOVE_FRAMES);
    screen.save("upgrade_scepter_chosen");
    let lit = crystal(&screen);
    expect(
        (
            upgrades(&screen).scepter_option,
            is_shown(&screen, &[PICKER]),
            has_class(&screen, &["inventory_slot_0"], "activate_to_use"),
        ),
        Expected::contract(
            "the choice is made and its window is gone",
            (2, false, false),
        ),
    );
    expect_that(
        (dark, lit),
        lit > dark + 10,
        "the crystal is lit in the colour of the option",
    );
}

#[test]
fn a_shard_is_chosen_by_hand_after_its_window_was_closed_twice() {
    let _gpu = super::gpu_permit();
    let mut screen = hero_with_levels();
    press_control(&mut screen, "ShardSelectedHeroes");
    wait(&mut screen, MOVE_FRAMES);
    let item = ["inventory_slot_0", "AbilityButton"];
    let mut states = Vec::new();
    screen.click(&item, MOVE_FRAMES);
    screen.save("upgrade_shard_open");
    states.push(is_shown(&screen, &[PICKER]));
    expect_place(
        place(screen.ui(), &[PICKER]),
        [497, 628, 926, 272],
        "the window is where Dota has it",
    );
    press_key(&mut screen, "Escape");
    states.push(is_shown(&screen, &[PICKER]));
    screen.click(&item, MOVE_FRAMES);
    states.push(is_shown(&screen, &[PICKER]));
    screen.click(&[PICKER, "CloseButton"], MOVE_FRAMES);
    states.push(is_shown(&screen, &[PICKER]));
    expect(
        (states, upgrades(&screen).shard_option),
        Expected::contract(
            "Escape and the cross close it, and nothing is chosen",
            (vec![true, false, true, false], 0),
        ),
    );
    screen.click(&item, MOVE_FRAMES);
    screen.click(&[PICKER, "Option2"], MOVE_FRAMES);
    screen.click(&[PICKER, "ConfirmButton"], MOVE_FRAMES);
    screen.save("upgrade_shard_chosen");
    let held = upgrades(&screen);
    expect(
        (
            held.shard,
            held.shard_option,
            has_class(&screen, &["inventory_slot_0"], "no_level"),
        ),
        Expected::contract("the Shard is used up for the third option", (true, 3, true)),
    );
}

/// An option tells the highest level of an orb in white where the orb is learned. Before that it is
/// dim, as Dota tells what an item does for any ability that is not learned.
#[test]
fn a_choice_tells_its_values_in_white_once_the_ability_is_learned() {
    let _gpu = super::gpu_permit();
    let mut screen = hero_with_levels();
    press_control(&mut screen, "ScepterSelectedHeroes");
    wait(&mut screen, MOVE_FRAMES);
    let ink_of_values = |screen: &mut Screen, name: &str| {
        press_key(screen, "KeyZ");
        screen.save(name);
        let ink = ["Option0", "Option1", "Option2"].map(|option| {
            let values = [PICKER, option, "Upgrade0", "UpgradeValues"];
            letters(screen, &values, 60).2
        });
        press_key(screen, "Escape");
        ink
    };
    let unlearned = ink_of_values(&mut screen, "upgrade_scepter_unlearned");
    for slot in [
        AbilitySlot::of::<0>(),
        AbilitySlot::of::<1>(),
        AbilitySlot::of::<2>(),
    ] {
        for _ in 0..4 {
            screen.act(Action::Learn(slot));
        }
    }
    let learned = ink_of_values(&mut screen, "upgrade_scepter_learned");
    let is_dim = |ink: &[u8; 3]| ink.iter().all(|&channel| channel < 170);
    let is_white = |ink: &[u8; 3]| ink.iter().all(|&channel| channel > 220);
    expect_that(
        (unlearned, learned),
        unlearned.iter().all(is_dim) && learned.iter().all(is_white),
        "all three are dim and then white",
    );
}

/// The keys of every spell on the card, column by column, by the colour of the orb behind each.
fn recipes(screen: &Screen) -> Vec<Vec<(String, String)>> {
    let ui = screen.ui();
    let column = |(name, spells)| {
        let spell = |index: usize| {
            let row = format!("Spell{index}");
            let mut keys = String::new();
            for orb in 0..3 {
                let container = format!("KeyContainer{orb}");
                let path = [CARD, name, row.as_str(), container.as_str()];
                keys.push_str(&texts(ui, &path).concat());
                let colours = [("QuasColor", 'q'), ("WexColor", 'w'), ("ExortColor", 'e')];
                let colour = colours
                    .iter()
                    .find(|(class, _)| has_class(screen, &path, class));
                keys.push(colour.expect("a coloured key").1);
            }
            let label = panel(ui, &[CARD, name, &row, "AbilityName"]);
            let spell = ui.panel(label).unwrap().text.clone();
            (keys, spell.unwrap_or_default().to_uppercase())
        };
        (0..spells).map(spell).collect()
    };
    [
        ("SpellColumn0", 3),
        ("SpellColumn3", 4),
        ("SpellColumn6", 3),
    ]
    .map(column)
    .into()
}

#[test]
fn the_card_of_spells_opens_and_closes_and_tells_all_ten_recipes() {
    let _gpu = super::gpu_permit();
    let mut screen = hero_with_levels();
    let button = ["abilities", "Ability5", "InvokerSpellCardButton"];
    screen.save("spell_card_closed");
    // Dota tells of Invoke over its own button alone.
    for (path, wanted) in [
        (&button[..], false),
        (&["abilities", "Ability5", "ButtonSize"], true),
    ] {
        let pixel = screen.middle_of(path);
        screen.hand(Gesture::Move, pixel);
        wait(&mut screen, 40);
        let told = texts(screen.ui(), &["Tooltips"]);
        expect_that(
            (path, &told),
            told.is_empty() != wanted,
            "a tooltip where Dota has one",
        );
    }
    let is_open = |screen: &Screen| !has_class(screen, &[CARD], "Hidden");
    expect(
        is_open(&screen),
        Expected::contract("the card is closed at first", false),
    );
    screen.click(&button, MOVE_FRAMES);
    screen.save("spell_card_open");
    expect_place(
        place(screen.ui(), &[CARD]),
        [738, 700, 444, 148],
        "the card is where Dota has it",
    );
    let wanted = [
        &[
            ("QqQqQq", "COLD SNAP"),
            ("QqQqWw", "GHOST WALK"),
            ("QqQqEe", "ICE WALL"),
        ][..],
        &[
            ("WwWwWw", "E.M.P."),
            ("WwWwQq", "TORNADO"),
            ("WwWwEe", "ALACRITY"),
            ("QqWwEe", "DEAFENING BLAST"),
        ],
        &[
            ("EeEeEe", "SUN STRIKE"),
            ("EeEeQq", "FORGE SPIRIT"),
            ("EeEeWw", "CHAOS METEOR"),
        ],
    ];
    let own = |&(keys, name): &(&str, &str)| (keys.to_owned(), name.to_owned());
    let wanted: Vec<Vec<_>> = wanted.map(|column| column.iter().map(own).collect()).into();
    expect(
        recipes(&screen),
        Expected::contract("the spells of Dota's card in its order", wanted),
    );

    let ground = |screen: &Screen, column: &str| {
        let [x, y, _, _] = place(screen.ui(), &[CARD, column, "Spell0", "KeyContainer0"]);
        screen.colours([x + 6, y + 12, 3, 3])[4]
    };
    let [quas, wex, exort] =
        ["SpellColumn0", "SpellColumn3", "SpellColumn6"].map(|column| ground(&screen, column));
    expect_that(
        [quas, wex, exort],
        quas[2] > quas[0] + 40 && wex[0] > wex[1] + 20 && exort[0] > exort[2] + 60,
        "a blue key, a violet one and an orange one",
    );

    let narrow = place(screen.ui(), &[CARD])[2];
    screen.click(&[CARD, "HideNames"], MOVE_FRAMES);
    screen.save("spell_card_names");
    let wide = place(screen.ui(), &[CARD])[2];
    expect(
        (narrow, wide),
        Expected::contract("the names widen each column by 110", (444, 774)),
    );
    screen.click(&[CARD, "CloseSpellCard"], MOVE_FRAMES);
    expect(
        is_open(&screen),
        Expected::contract("the card closes by its own button", false),
    );
    let mut states = Vec::new();
    for _ in 0..2 {
        screen.click(&button, MOVE_FRAMES);
        states.push(is_open(&screen));
    }
    expect(
        states,
        Expected::contract("the button opens it again and closes it", vec![true, false]),
    );
}

#[test]
fn no_other_hero_has_a_card_of_spells() {
    let _gpu = super::gpu_permit();
    let screen = demo_of(HeroId::AXE);
    let buttons = (0..4).filter(|slot| {
        let slot = format!("Ability{slot}");
        is_shown(&screen, &["abilities", &slot, "InvokerSpellCardButton"])
    });
    expect(
        (buttons.count(), is_shown(&screen, &[CARD])),
        Expected::contract("Axe has neither the button nor the card", (0, false)),
    );
}

/// Letters that find no room in their atlas have all of them drawn anew into one twice as large, and
/// the player waits for that. The menu and the match start with room for what they show.
#[test]
fn the_letters_of_the_menu_and_of_a_match_have_room_from_the_start() {
    let _gpu = super::gpu_permit();
    for size in [[1920, 1080], [3840, 2160]] {
        let mut screen = Screen::with_menu(demo_pack_dir(), size);
        let mut seen = Vec::new();
        let mut look = |screen: &Screen, what: &'static str| {
            let client = screen.presenter.client();
            let (atlas, overflows) = client.active_glyph_atlas_stats().expect("letters");
            seen.push((what, atlas.used_rows, atlas.side, overflows));
        };
        look(&screen, "home");
        for page in ["TopBarHeroes", "TopBarCollection", "TopBarLearn"] {
            screen.click(&[page], 30);
            look(&screen, page);
        }
        screen.play_demo(HeroId::INVOKER);
        screen.act(Action::Setup(Cheat::Levels { count: 14 }));
        look(&screen, "match");
        screen.click(&["abilities", "Ability5", "InvokerSpellCardButton"], 20);
        look(&screen, "spells");
        let slots = ["Ability0", "Ability1", "Ability2", "Ability5"];
        for slot in slots {
            let pixel = screen.middle_of(&["abilities", slot, "ButtonSize"]);
            screen.hand(Gesture::Move, pixel);
            wait(&mut screen, 40);
        }
        look(&screen, "tooltips");
        screen.act(Action::Setup(Cheat::Item {
            item: item("item_ultimate_scepter"),
        }));
        wait(&mut screen, MOVE_FRAMES);
        press_key(&mut screen, "KeyZ");
        look(&screen, "choice");
        press_key(&mut screen, "Escape");
        open_shop(&mut screen, "GridUpgradesTab");
        look(&screen, "shop");
        let is_roomy = seen.iter().all(|&(.., overflows)| overflows == 0);
        expect_that((size, seen), is_roomy, "no letter was without room");
    }
}
