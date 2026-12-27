use dotaoss_proto::{
    Cheat, CheatDamage, CheatGold, ClientMsg, DamageKind, HeroId, SeatOrder, SlotId, Target, Team,
};
use gemdota2_engine::api::{Action, AppError, Input, InputError};
use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};
use gemdota2_testkit::{Client, Expected, Server, expect};

fn fallen(server: &Server) -> [Client; 2] {
    let [mut local, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    for cheat in [
        Cheat::Gold {
            amount: CheatGold::of::<2000>(),
        },
        Cheat::Damage {
            target: Target::None,
            amount: CheatDamage::of::<1000>(),
            kind: DamageKind::Pure,
        },
    ] {
        let stamp = local.frame().presented();
        local.act(Input::Play(stamp, Action::Setup(cheat)));
        Client::step(&mut local, &mut other);
    }
    for _ in 0..3 {
        Client::step(&mut local, &mut other);
    }
    [local, other]
}

#[test]
fn a_dead_hero_can_buy_back_from_the_stock_panel_without_a_visible_body() {
    use gemdota2_engine::api::{HudPress, Phase};
    use gemdota2_ui::{Pointer, PointerEvent};
    let server = Server::demo();
    let [mut local, mut other] = fallen(&server);
    let mut hud = super::ui::bar(8);
    let now = local.now();
    let frame = local.app().sample(now).unwrap();
    let me = frame.snapshot().player(SlotId::of::<0>()).unwrap();
    let seen = frame.header().tick;
    let expected_cost = dotaoss_core::buyback_cost(me.current_net_worth().unwrap()).to_string();
    let body = me.unit;
    expect(
        (
            body.is_some(),
            frame.hero(SlotId::of::<0>()).is_none(),
            me.kit().is_some(),
        ),
        Expected::contract(
            "the same seat keeps its dead hero and private kit",
            (true, true, true),
        ),
    );
    super::bind_hud(&mut hud, now, local.app()).unwrap();
    let ui = hud.ui();
    let panel = ui.resolve(ui.root(), "death_panel_buyback").unwrap();
    let cell = |name| ui.panel(ui.resolve(panel, name).unwrap()).unwrap();
    expect(
        cell("RespawnLabel").text.as_deref(),
        Expected::contract("four second Hero Demo wait rounded up", Some("4")),
    );
    expect(
        cell("BuybackCostLabel").text.as_deref(),
        Expected::contract(
            "the projected cost at the displayed tick",
            Some(expected_cost.as_str()),
        ),
    );
    let rect = cell("BuybackButton").geometry.bounds();
    let point = std::array::from_fn(|i| {
        rect.origin[i] + gemdota2_ui::LayoutUnit::from_raw(rect.size[i].raw() / 2)
    });
    hud.pointer(now, Pointer::Mouse, PointerEvent::Down(point))
        .unwrap();
    let Some(HudPress::Command(order)) = hud
        .pointer(now, Pointer::Mouse, PointerEvent::Up(point))
        .unwrap()
    else {
        let ui = hud.ui();
        let button = ui
            .panel(ui.resolve(panel, "BuybackButton").unwrap())
            .unwrap();
        let top = ui.hit_test(point).and_then(|id| ui.panel(id).ok());
        panic!(
            "buyback did not activate at the displayed price. Button {:?}, geometry {:?}, top hit {:?}, forwarded {:?}",
            button.action,
            button.geometry,
            top.map(|p| (&p.name, &p.kind)),
            top.and_then(|p| ui.target(p.id))
        )
    };
    let sent = local.act(order);
    expect(
        sent[0].message(),
        Expected::contract(
            "seat-scoped buyback bypasses body targeting",
            &ClientMsg::SeatOrder {
                seq: 3,
                order: SeatOrder::Buyback,
                seen: Some(dotaoss_proto::Tick::new(seen)),
            },
        ),
    );
    let mut releases = Vec::new();
    for _ in 0..4 {
        Client::step_observing(&mut local, &mut other, |tick| {
            for fact in tick.facts() {
                if let dotaoss_proto::EventKind::BoughtBack { slot } = fact.event() {
                    releases.push((fact.tick().index(), *slot));
                }
            }
        });
    }
    expect(
        releases,
        Expected::contract(
            "tick_world publishes the buyback once with record seven",
            vec![(7, SlotId::of::<0>())],
        ),
    );
    let after = local.frame();
    expect(
        after.hero(SlotId::of::<0>()).map(|u| u.observation().id),
        Expected::contract("buyback restores the original unit", body),
    );
    expect(
        after
            .snapshot()
            .player(SlotId::of::<0>())
            .unwrap()
            .bought_back_at,
        Expected::contract(
            "bought_back_at matches the tick of EventKind::BoughtBack",
            Some(dotaoss_proto::Tick::new(7)),
        ),
    );
    let later = local.now();
    super::bind_hud(&mut hud, later, local.app()).unwrap();
    let ui = hud.ui();
    let button = ui
        .panel(ui.resolve(panel, "BuybackButton").unwrap())
        .unwrap();
    expect(
        (local.app().phase(), button.action.is_none()),
        Expected::contract(
            "playing and button disarmed after return",
            (Phase::Playing, true),
        ),
    );
}

#[test]
fn the_same_hero_cannot_reuse_an_old_price_for_a_later_buyback() {
    let server = Server::demo();
    let [mut local, _other] = fallen(&server);
    let at = local.now();
    let base = local.frame().snapshot().clone();
    for death_changed in [false, true] {
        let mut view = base.clone();
        let mut app = start_live_seat(local.app().rate().unwrap(), Team::Radiant, 1, at);
        ingest_tick(&mut app, at, base.clone(), vec![], |_| {}).unwrap();
        let stamp = app.sample(at).unwrap().presented();
        view.tick = view.tick.next().unwrap();
        let me = view
            .players
            .iter_mut()
            .find(|p| p.slot == SlotId::of::<0>())
            .unwrap();
        if death_changed {
            let recap = me.kit_mut().unwrap().recap.as_mut().unwrap();
            recap.fell_at = recap.fell_at.next().unwrap();
        } else {
            let nw = me.current_net_worth().unwrap();
            me.set_current_net_worth(Some(nw + dotaoss_core::rules::BUYBACK_NET_WORTH_SHARE));
        }
        ingest_tick(&mut app, at, view, vec![], |_| {}).unwrap();
        app.push_input(at, Input::Play(stamp, Action::Buyback))
            .unwrap();
        expect(
            app.advance_to(at, |_| {}).err(),
            Expected::contract(
                "cost and fall tick are both part of the observed quote",
                Some(AppError::Input(InputError::ChangedBinding)),
            ),
        );
    }
}
