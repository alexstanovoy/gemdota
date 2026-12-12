use bota_proto::{AbilitySlot, ClientMsg, HeroId, Order, SlotId, Target};
use gemdota2_engine::api::{AbilityBar, Action, Input};
use gemdota2_testkit::{Client, Expected, Install, Server, expect};
use gemdota2_ui::{Document, DocumentId, Pointer, PointerEvent, Ui, Viewport, Work};
use heatel::panorama::{Panel, read_layout};

fn bar(count: usize) -> AbilityBar {
    let install = Install::open();
    let layout = |file: &str| read_layout(&install.read(file).unwrap()).unwrap();
    let mut document = Document::from(layout("panorama/layout/hud/dota_hud_ability_list.vxml_c"));
    let button = layout("panorama/layout/hud/dota_hud_ability_panel.vxml_c");
    let kind = button.root.as_ref().unwrap().kind.clone();
    document.register(button).unwrap();
    let mut list = document.layout.root.take().unwrap();
    list.id = Some("abilities".into());
    for index in 0..count {
        list.children.push(Panel {
            kind: kind.clone(),
            id: Some(format!("Ability{index}")),
            ..Panel::default()
        });
    }
    document.layout.root = Some(Panel {
        kind: "Panel".into(),
        classes: vec!["Reborn".into()],
        children: vec![list],
        ..Panel::default()
    });
    let ui = Ui::new(
        DocumentId::new(1).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        document,
        |path| install.read(path).ok(),
    )
    .unwrap();
    let panels = (0..count)
        .map(|index| {
            let root = ui.resolve(ui.root(), &format!("Ability{index}")).unwrap();
            ui.resolve(root, "AbilityButton").unwrap()
        })
        .collect();
    AbilityBar::new(ui, panels).unwrap()
}

#[test]
fn stock_panel_click_submits_the_observed_ability_through_real_admission() {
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
    // Build 6997 ability image centre in the stock 1080p list's local coordinates.
    let slot = bar.ui().resolve(bar.ui().root(), "Ability0").unwrap();
    let image = bar.ui().resolve(slot, "AbilityImage").unwrap();
    expect(
        bar.ui().panel(image).unwrap().geometry.rect,
        Expected::contract(
            "build 6997 ability image in list-local coordinates",
            gemdota2_ui::Rect::px(7, 98, 49, 50),
        ),
    );
    let point = bar.ui().viewport().point(31, 123);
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
