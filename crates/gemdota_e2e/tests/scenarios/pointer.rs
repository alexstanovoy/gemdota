use super::{input::overhead, ui::bar};
use dotaoss_proto::{AbilitySlot, ClientMsg, Fixed, HeroId, Order, SlotId, Target, Vec2};
use gemdota_engine::api::{
    Action, AllyClick, Gesture, Hover, Input, InputRouter, KeyRoute, PointerInput,
};
use gemdota_testkit::{Client, Expected, Server, expect};
use gemdota_ui::Pointer;

#[test]
fn one_pointer_cannot_click_through_the_stock_hud_or_cross_a_second_finger() {
    let mut router = InputRouter::new(super::load_keys("ARROW"));
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = player.frame().presented();
    player.act(Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    let at = player.now();
    let frame = player.app().sample(at).unwrap();
    let mut hud = bar(frame
        .hero(SlotId::of::<0>())
        .unwrap()
        .observation()
        .abilities
        .len());
    super::bind_hud(&mut hud, at, player.app()).unwrap();
    let camera = overhead(Vec2::from_ints(7104, 10560));
    let mut event = |source, gesture, pixel| {
        let pick = frame.picker(&camera, pixel, Fixed::from_int(512)).unwrap();
        router
            .pointer(
                &mut hud,
                PointerInput {
                    at,
                    source,
                    gesture,
                    shift: false,
                },
                &pick,
            )
            .unwrap()
    };
    let a = Pointer::Touch(1);
    let b = Pointer::Touch(2);
    let spell = [851, 973];
    let ground = [960, 540];
    let context = Gesture::Context(AllyClick::Follow);
    let (hover, down) = event(a, Gesture::Down, spell);
    expect(
        (
            matches!(hover, Some(Hover::Panel(_))),
            matches!(down, KeyRoute::Ignored),
        ),
        Expected::contract("only the button owns the initial contact", (true, true)),
    );
    let (_, blocked) = event(b, context, ground);
    expect(
        matches!(blocked, KeyRoute::Ignored),
        Expected::contract("the second finger cannot move the hero", true),
    );
    let (_, drag) = event(a, Gesture::Up, ground);
    expect(
        matches!(drag, KeyRoute::Ignored),
        Expected::contract("releasing off the button consumes its capture", true),
    );
    let (hover, over) = event(Pointer::Mouse, context, spell);
    expect(
        (
            matches!(hover, Some(Hover::Panel(_))),
            matches!(over, KeyRoute::Ignored),
        ),
        Expected::contract(
            "context click on the HUD never issues movement",
            (true, true),
        ),
    );
    let (_, down) = event(Pointer::Mouse, Gesture::Down, spell);
    expect(
        matches!(down, KeyRoute::Ignored),
        Expected::contract("arm on down", true),
    );
    let (_, cast) = event(Pointer::Mouse, Gesture::Up, spell);
    let KeyRoute::Issue(cast) = cast else {
        panic!("missing HUD activation")
    };
    let (hover, world) = event(Pointer::Mouse, context, ground);
    expect(
        hover,
        Expected::contract("terrain owns a clear cursor", Some(Hover::Ground)),
    );
    let KeyRoute::Issue(walk) = world else {
        panic!("missing ground click")
    };
    let seen = frame.header().tick;
    for (seq, input, order) in [
        (
            2,
            cast,
            Order::Cast {
                slot: AbilitySlot::of::<0>(),
                target: Target::None,
            },
        ),
        (
            3,
            walk,
            Order::Move {
                target: dotaoss_proto::NavTarget::Pos(Vec2::from_ints(7104, 10560)),
            },
        ),
    ] {
        let layout = matches!(order, Order::Cast { .. }).then_some(0);
        let outgoing = player.act(input);
        expect(
            outgoing[0].message(),
            Expected::contract(
                "one action per physical activation",
                &ClientMsg::Order {
                    seq,
                    unit: None,
                    queue: dotaoss_proto::QueueMode::Now,
                    seen: Some(dotaoss_proto::Tick::new(seen)),
                    layout,
                    order,
                },
            ),
        );
    }
}

#[test]
fn inactive_chat_keeps_its_text_without_intercepting_the_map() {
    use gemdota_testkit::panorama;
    use gemdota_ui::{
        DocumentId, PlayerText, UiTime, Viewport,
        hud::{Channel, ChatView, Hud, HudFacts, Message},
    };
    let viewport = Viewport::new(1920, 1080).unwrap();
    let stock = panorama::install().mount(DocumentId::new(24).unwrap(), viewport, UiTime::ZERO);
    let mut hud = Hud::with_history(stock, 4, &[], 2).unwrap();
    let lines = [Message {
        channel: Channel::Allies,
        sender: PlayerText::new("june").unwrap(),
        body: PlayerText::new("mid").unwrap(),
        expired: false,
        deed: None,
    }];
    let mut input = HudFacts {
        chat: ChatView {
            messages: &lines,
            ..Default::default()
        },
        ..Default::default()
    };
    for (i, active) in [false, true, false].into_iter().enumerate() {
        input.chat.active = active;
        hud.bind(UiTime::from_micros(i as u64 * 1_000_000), &input)
            .unwrap();
        let hit = hud.ui.hit_test(viewport.point(960, 540));
        let chat = hud.ui.resolve(hud.ui.root(), "HudChat").unwrap();
        let line = hud.ui.resolve(chat, "ChatLine0").unwrap();
        expect(
            hud.ui.panel(line).unwrap().text.as_deref(),
            Expected::contract(
                "text is retained across focus changes",
                Some("[Allies] june: mid"),
            ),
        );
        let children = hud.ui.descendants(chat).unwrap();
        expect(
            hit.is_some_and(|id| children.iter().any(|p| p.id == id)),
            Expected::contract("only an active chat captures input", active),
        );
    }
}
