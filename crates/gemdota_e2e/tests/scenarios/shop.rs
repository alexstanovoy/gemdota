use dotaoss_proto::{ClientMsg, HeroId, ItemId, Order, SlotId};
use gemdota_engine::api::{HudPress, Input, MatchHud};
use gemdota_testkit::{Client, Expected, Server, expect, panorama};
use gemdota_ui::{
    DocumentId, LayoutUnit, PlayerText, Pointer, PointerEvent, UiTime, Viewport, hud::ShopTab,
};

const SCYTHE: ItemId = ItemId(260);

fn mount() -> MatchHud {
    let fixture = panorama::install();
    let stock = fixture.mount(
        DocumentId::new(22).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    );
    let catalog = gemdota_cooker::cook_shop_catalog(
        &fixture.read("scripts/shops.txt").unwrap(),
        &fixture.read("scripts/npc/items.txt").unwrap(),
        &fixture.read("scripts/npc/neutral_items.txt").unwrap(),
        &fixture.read("scripts/npc/npc_ability_ids.txt").unwrap(),
    )
    .unwrap();
    MatchHud::with_shop(stock, 8, 4, &catalog, |_| None).unwrap()
}

fn quote(hud: &mut MatchHud, player: &mut Client, cost: &str) -> Input {
    let at = player.now();
    super::bind_hud(hud, at, player.app()).unwrap();
    let ui = hud.ui();
    let shop = ui.resolve(ui.root(), "shop").unwrap();
    let result = ui
        .descendants(shop)
        .unwrap()
        .iter()
        .find(|panel| {
            panel.name.as_deref() == Some("ItemName")
                && panel.geometry.visible
                && panel.text.as_deref() == Some("SCYTHE OF VYSE")
        })
        .expect("HEX alias points at the localized stock row");
    let mut id = result.id;
    let row = loop {
        let p = ui.panel(id).unwrap();
        if p.name
            .as_deref()
            .is_some_and(|name| name.starts_with("Result"))
        {
            break p;
        }
        id = p.parent.expect("search result owner");
    };
    let cell = |name| ui.panel(ui.resolve(row.id, name).unwrap()).unwrap();
    expect(
        cell("ItemCost").text.as_deref(),
        Expected::contract("7.42a cost after owned components", Some(cost)),
    );
    let rect = cell("ShopItem").geometry.bounds();
    let point =
        std::array::from_fn(|i| rect.origin[i] + LayoutUnit::from_raw(rect.size[i].raw() / 2));
    hud.pointer(at, Pointer::Mouse, PointerEvent::Move(point))
        .unwrap();
    let Some(HudPress::Command(input)) = hud.context_click(point, false, at) else {
        panic!("active purchase cell should dispatch the exact product")
    };
    input
}

#[test]
fn a_stock_alias_search_row_buys_the_exact_product_on_the_real_server() {
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let mut hud = mount();
    hud.open_shop(ShopTab::Upgrades, Some(PlayerText::new("HEX").unwrap()))
        .unwrap();
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    for _ in 0..10 {
        Client::step(&mut player, &mut other);
    }
    let seen = player.frame().header().tick;
    let input = quote(&mut hud, &mut player, "5200");
    let sent = player.act(input);
    expect(
        sent[0].message(),
        Expected::contract(
            "dotaoss registry item_sheepstick regardless of category order",
            &ClientMsg::Order {
                seq: 1,
                unit: None,
                order: Order::Buy { item: SCYTHE },
                seen: Some(dotaoss_proto::Tick::new(seen)),
                layout: None,
                queue: dotaoss_proto::QueueMode::Now,
            },
        ),
    );
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    let frame = player.frame();
    let bag = &frame.hero(SlotId::of::<0>()).unwrap().observation().items;
    expect(
        bag.iter()
            .flatten()
            .filter(|item| item.id == SCYTHE)
            .count(),
        Expected::contract(
            "Hero Demo universal shop combines the delivered components",
            1,
        ),
    );
}

#[test]
fn an_owned_component_changes_the_live_offer_and_revokes_the_previous_price() {
    use dotaoss_proto::Cheat;
    use gemdota_engine::api::{Action, AppError, InputError};
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let mut hud = mount();
    hud.open_shop(ShopTab::Upgrades, Some(PlayerText::new("HEX").unwrap()))
        .unwrap();
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    for _ in 0..10 {
        Client::step(&mut player, &mut other);
    }
    let old = quote(&mut hud, &mut player, "5200");
    let stamp = player.frame().presented();
    player.act(Input::Play(
        stamp,
        Action::Setup(Cheat::Item { item: ItemId(78) }),
    ));
    Client::step(&mut player, &mut other);
    expect(
        player.try_act(old).err(),
        Expected::contract(
            "price already changed at the receipt frontier",
            Some(AppError::Input(InputError::ChangedBinding)),
        ),
    );
    for _ in 0..3 {
        Client::step(&mut player, &mut other);
    }
    // Build 6997 item_mystic_staff contributes 2800 to the 5200 recipe.
    let new = quote(&mut hud, &mut player, "2400");
    let seen = player.frame().header().tick;
    let sent = player.act(new);
    expect(
        sent[0].message(),
        Expected::contract(
            "the refused stale click took no sequence number",
            &ClientMsg::Order {
                seq: 2,
                unit: None,
                order: Order::Buy { item: SCYTHE },
                seen: Some(dotaoss_proto::Tick::new(seen)),
                layout: None,
                queue: dotaoss_proto::QueueMode::Now,
            },
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G09-045: an item that is completed by buying it as a whole is left out of what combines"]
fn a_wand_that_is_completed_in_the_shop_is_heard_to_combine() {
    use super::{
        duel::Duel,
        hud_demo::{open_shop, take},
        hud_heroes::expect_that,
    };
    use dotaoss_proto::{Cheat, CheatGold};
    let mut duel = Duel::alone(HeroId::JUGGERNAUT);
    duel.cheat(Cheat::Gold {
        amount: CheatGold::new(5000).expect("gold"),
    });
    open_shop(&mut duel.screen, "GridBasicsTab");
    for part in ["item_branches", "item_branches", "item_magic_stick"] {
        take(&mut duel.screen, part, None);
    }
    duel.screen.click(&["shop", "GridUpgradesTab"], 20);
    duel.screen.forget();
    take(&mut duel.screen, "item_magic_wand", None);
    duel.ticks(20);
    let held = duel.read(duel.own(), |u| u.items.iter().flatten().count());
    expect(
        held,
        Expected::contract("components combined into a single Magic Wand", 1),
    );
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "completing Magic Wand is audible",
    );
    expect(
        duel.screen.heard("General.Combine"),
        Expected::contract(
            "buying the completed Magic Wand plays General.Combine once",
            1,
        ),
    );
}
