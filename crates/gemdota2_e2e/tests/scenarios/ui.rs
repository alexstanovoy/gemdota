use bota_proto::{AbilitySlot, ClientMsg, HeroId, Order, SlotId, Target};
use gemdota2_engine::api::{Action, Input, MatchHud};
use gemdota2_testkit::{Client, Expected, Server, expect};
use gemdota2_ui::{DocumentId, Pointer, PointerEvent, UiTime, Viewport, Work, hud::Hud};

#[path = "../../../gemdota2_ui/tests/real/mod.rs"]
mod real;

fn bar(count: usize) -> MatchHud {
    let stock = real::install().mount(
        DocumentId::new(1).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    );
    MatchHud::new(Hud::mount(stock, count).unwrap())
}

#[test]
fn live_stock_hud_shows_the_delayed_record_and_clicks_the_displayed_ability() {
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = player.frame().presented();
    player.act(Input::Play(stamp, Action::Learn(AbilitySlot(0))));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    let now = player.now();
    let frame = player.frame();
    let seen = frame.header().tick;
    let mut bar = bar(frame
        .hero(SlotId(0))
        .unwrap()
        .observation()
        .abilities
        .iter()
        .filter(|ability| ability.visible)
        .count());
    bar.bind(now, &frame, SlotId(0)).unwrap();
    expect(
        bar.bind(now, &frame, SlotId(0)).unwrap(),
        Expected::owner("no dirty work with identical bindings", Work::default()),
    );
    let label = |name: &str| {
        let id = bar.ui().resolve(bar.ui().root(), name).unwrap();
        bar.ui().panel(id).unwrap().text.as_deref().unwrap()
    };
    let hero = frame.hero(SlotId(0)).unwrap().observation();
    expect(
        label("HealthLabel"),
        Expected::self_check(
            "public current and maximum health using the installed pattern",
            format!("{} / {}", hero.hp, hero.max_hp).as_str(),
        ),
    );
    expect(
        label("GameTime"),
        Expected::contract("first second since demo horn", "0:00"),
    );
    expect(
        label("LevelLabel"),
        Expected::contract("starting hero level", "1"),
    );
    // Build 6997 HUD dump at 1080p. The list starts at (820, 850).
    let slot = bar.ui().resolve(bar.ui().root(), "Ability0").unwrap();
    let image = bar.ui().resolve(slot, "AbilityImage").unwrap();
    let list = bar.ui().resolve(bar.ui().root(), "abilities").unwrap();
    let origin = bar.ui().panel(list).unwrap().geometry.rect.origin;
    let rect = bar.ui().panel(image).unwrap().geometry.rect;
    expect(
        rect.origin.map(|v| v.raw() / 64),
        Expected::contract("build 6997 HUD dump, integer device pixels", [827, 948]),
    );
    let local = gemdota2_ui::Rect {
        origin: std::array::from_fn(|i| rect.origin[i] - origin[i]),
        ..rect
    };
    expect(
        local,
        Expected::contract(
            "exact stock list-local box",
            gemdota2_ui::Rect::px(7, 98, 49, 50),
        ),
    );
    let point = bar.ui().viewport().point(851, 973);
    let down = bar
        .pointer(now, Pointer::Mouse, PointerEvent::Down(point))
        .unwrap();
    expect(
        down.is_none(),
        Expected::contract("capture before activation", true),
    );
    let press = bar
        .pointer(now, Pointer::Mouse, PointerEvent::Up(point))
        .unwrap()
        .unwrap();
    let sent = player.act(press.cast(Target::None));
    expect(
        sent[0].message(),
        Expected::contract(
            "installed button 0 and the picked hero's slot 0",
            &ClientMsg::Order {
                seq: 2,
                unit: None,
                order: Order::Cast {
                    slot: AbilitySlot(0),
                    target: Target::None,
                },
                seen: Some(seen),
                queue: false,
            },
        ),
    );
}
