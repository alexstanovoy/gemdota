use dotaoss_proto::{
    Cheat, ClientMsg, Fixed, HeroId, MapPos, RejectReason, SeatOrder, SlotId, Vec2,
};
use gemdota2_engine::api::{Action, AppError, Input, InputRouter, KeyRoute};
use gemdota2_feed::Fault;
use gemdota2_testkit::{Client, Expected, Server, expect};

#[test]
fn restored_team_controls_keep_displayed_charges_separate_from_live_admission() {
    let mut keys = InputRouter::new(super::load_keys("ARROW"));
    let server = Server::demo();
    let [mut local, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = local.frame().presented();
    let at = Vec2::from_ints(7104, 10560);
    expect(
        local.try_act(Input::Play(stamp, Action::Scan(at))).err(),
        Expected::contract(
            "the untapped scan ledger starts empty",
            Some(AppError::Session(Fault::Illegal(
                RejectReason::NoScanCharge,
            ))),
        ),
    );
    local.act(Input::Play(stamp, Action::Setup(Cheat::Refresh)));
    for _ in 0..4 {
        Client::step(&mut local, &mut other);
    }
    let now = local.now();
    let frame = local.app().sample(now).unwrap();
    expect(
        (
            frame.scan().unwrap().charges,
            frame.glyph().unwrap().ready_after,
        ),
        Expected::contract(
            "refresh restores one scan and enables glyph",
            (1, Some(dotaoss_proto::Ticks::ZERO)),
        ),
    );
    let mut bar = super::ui::bar(
        frame
            .hero(SlotId::of::<0>())
            .unwrap()
            .observation()
            .abilities
            .iter()
            .filter(|a| a.visible)
            .count(),
    );
    super::bind_hud(&mut bar, now, local.app()).unwrap();
    let ui = bar.ui();
    let button = |scope, name| {
        let root = ui.resolve(ui.root(), scope).unwrap();
        ui.panel(ui.resolve(root, name).unwrap())
            .unwrap()
            .action
            .is_some()
    };
    expect(
        (
            button("glyph", "GlyphButton"),
            button("RadarButton", "NormalRoot"),
        ),
        Expected::contract("both stock controls have an admitted action", (true, true)),
    );
    let KeyRoute::Issue(glyph) = keys
        .press("J".parse().unwrap(), &frame, SlotId::of::<0>())
        .unwrap()
    else {
        panic!("missing glyph")
    };
    let scan = keys
        .press("P".parse().unwrap(), &frame, SlotId::of::<0>())
        .unwrap();
    expect(
        matches!(scan, KeyRoute::Aim(_)),
        Expected::contract("scan uses ground aim", true),
    );
    let camera = super::input::overhead(at);
    let ray = frame
        .picker(&camera, [960, 540], Fixed::from_int(512))
        .unwrap();
    let scan = keys.release(&ray).unwrap().unwrap();
    let seen = frame.header().tick;
    for (seq, input, order) in [
        (2, glyph, SeatOrder::Glyph),
        (
            3,
            scan,
            SeatOrder::Scan {
                at: MapPos::clamped(at),
            },
        ),
    ] {
        let sent = local.act(input.with_shift());
        expect(
            sent[0].message(),
            Expected::contract(
                "team orders never queue or target a body",
                &ClientMsg::SeatOrder {
                    seq,
                    seen: Some(dotaoss_proto::Tick::new(seen)),
                    order,
                },
            ),
        );
    }
    Client::step(&mut local, &mut other);
    let delayed = local.frame();
    expect(
        delayed.scan().unwrap().charges,
        Expected::contract("older displayed record still has the charge", 1),
    );
    let stamp = delayed.presented();
    expect(
        local.try_act(Input::Play(stamp, Action::Scan(at))).err(),
        Expected::contract(
            "current server state forbids a second use",
            Some(AppError::Session(Fault::Illegal(
                RejectReason::NoScanCharge,
            ))),
        ),
    );
    for _ in 0..3 {
        Client::step(&mut local, &mut other);
    }
    let current = local.frame();
    expect(
        (
            current.scan().unwrap().charges,
            !current.glyph().unwrap().active_for.is_zero(),
        ),
        Expected::contract(
            "display advances to the disclosed spend and invulnerability",
            (0, true),
        ),
    );
}
