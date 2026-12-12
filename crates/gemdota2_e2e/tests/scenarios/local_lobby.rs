use bota_proto::{
    AbilityId, AbilitySlot, Audience, Body, ClientMsg, EventKind, Heard, HeroId, Line, Order, Role,
    SlotId, Speaker, Target, Team, Vec2,
};
use gemdota2_engine::api::{Action, Input, Phase};
use gemdota2_testkit::{Client, Expected, Server, expect};

const ME: SlotId = SlotId(0);
const FIRST: AbilitySlot = AbilitySlot(0);

fn play(client: &mut Client, seq: u32, action: Action, expected: Order) {
    let frame = client.frame();
    let seen = frame.header().tick;
    let input = Input::Play(frame.presented(), action);
    let at = client.now();
    let sent = client.act(input);
    expect(sent.len(), Expected::owner("one order for one action", 1));
    expect(
        sent[0].at(),
        Expected::contract("immediate enqueue at input stamp", at),
    );
    expect(
        sent[0].message(),
        Expected::contract(
            "order targets the displayed tick",
            &ClientMsg::Order {
                seq,
                unit: None,
                order: expected,
                seen: Some(seen),
                queue: false,
            },
        ),
    );
}

#[test]
fn join_chat_start_select_and_play_a_live_solo_match() {
    let server = Server::solo();
    let mut player = server.connect("june");
    player.until("lobby roster", |app| app.lobby().seats.len() == 2);
    let lobby = player.app().lobby();
    let seat = &lobby.seats[0];
    expect(
        (
            player.app().phase(),
            lobby.slot,
            seat.name.as_str(),
            seat.team,
            seat.role,
            seat.hero,
            seat.ready,
        ),
        Expected::contract(
            "first human takes the open Radiant slot",
            (
                Phase::Lobby,
                Some(ME),
                "june",
                Team::Radiant,
                Some(Role::Player),
                None,
                false,
            ),
        ),
    );
    player.act(Input::Chat {
        audience: Audience::All,
        text: "mid?".into(),
    });
    player.until("server chat echo", |app| !app.chat().is_empty());
    expect(
        player.app().chat().front().map(|line| &line.heard),
        Expected::owner(
            "lobby contains the server's line",
            Some(&Heard {
                tick: None,
                from: Speaker::Seat(ME),
                line: Line {
                    to: Audience::All,
                    body: Body::Text("mid?".into()),
                },
            }),
        ),
    );

    // bota starts the picking clock when the last seat joins.
    let mut opponent = server.connect("march");
    player.until("selection starts", |app| app.phase() == Phase::Selecting);
    opponent.until("selection starts", |app| app.phase() == Phase::Selecting);
    expect(
        player.app().lobby().seats[1].name.as_str(),
        Expected::owner("second player shown", "march"),
    );
    player.act(Input::LockIn(HeroId::AXE));
    player.until("server locks pick", |app| app.lobby().seats[0].ready);
    expect(
        player.app().lobby().seats[0].hero,
        Expected::owner("locked hero", Some(HeroId::AXE)),
    );
    opponent.act(Input::LockIn(HeroId::PUDGE));
    player.until("first complete tick", |app| app.phase() == Phase::Playing);
    opponent.until("first complete tick", |app| app.phase() == Phase::Playing);
    let frame = player.frame();
    let own = frame.hero(ME).unwrap();
    let id = own.observation().id;
    let start = own.transform();
    expect(
        (
            frame.header().tick,
            own.observation().team,
            own.observation().abilities[0].id,
        ),
        Expected::contract(
            "bota opening tick and Axe kit slot zero",
            (1, Team::Radiant, AbilityId::BERSERKERS_CALL),
        ),
    );
    let displayed = frame.presented();
    player.act(Input::Select(displayed, id));
    expect(
        player.app().selected(),
        Expected::owner("left click selects my hero", Some(id)),
    );

    let center = Vec2::from_ints(9216, 9216);
    play(
        &mut player,
        1,
        Action::Move(center),
        Order::Move {
            target: Target::Pos(center),
        },
    );
    for _ in 0..8 {
        Client::step(&mut player, &mut opponent);
    }
    expect(
        player.frame().hero(ME).unwrap().transform().xy != start.xy,
        Expected::contract("unblocked move changes world position", true),
    );
    let aim = Target::Pos(Vec2::from_ints(8192, 8192));
    play(
        &mut player,
        2,
        Action::Attack(aim),
        Order::Attack { target: aim },
    );
    Client::step(&mut player, &mut opponent);
    play(
        &mut player,
        3,
        Action::Learn(FIRST),
        Order::Learn { slot: FIRST },
    );
    for _ in 0..4 {
        Client::step(&mut player, &mut opponent);
    }
    expect(
        player.frame().hero(ME).unwrap().observation().abilities[0].level,
        Expected::contract("one spent point", Some(1)),
    );
    play(
        &mut player,
        4,
        Action::Cast(FIRST, Target::None),
        Order::Cast {
            slot: FIRST,
            target: Target::None,
        },
    );
    for _ in 0..player.app().rate().unwrap().hz() {
        Client::step(&mut player, &mut opponent);
    }
    let casts = player
        .events()
        .iter()
        .filter_map(|event| match event {
            EventKind::AbilityCast {
                caster,
                ability,
                point,
                target,
                level,
                ..
            } => Some((
                *caster,
                *ability,
                *point,
                target.as_deref().copied(),
                *level,
            )),
            _ => None,
        })
        .collect::<Vec<_>>();
    expect(
        casts,
        Expected::contract(
            "one cast committed without a ground or unit aim",
            vec![(id, AbilityId::BERSERKERS_CALL, None, None, Some(1))],
        ),
    );
    expect(
        player.app().rejection(),
        Expected::contract("no server refusal", None),
    );
    player.act(Input::Leave);
    opponent.act(Input::EndTurn);
    player.until("match ends", |app| matches!(app.phase(), Phase::Ended(_)));
}

#[test]
fn displayed_enemy_receives_a_targeted_melee_strike() {
    let server = Server::demo();
    let [mut player, mut opponent] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let frame = player.frame();
    let hero = frame.hero(ME).unwrap();
    let enemy = frame.hero(SlotId(1)).unwrap();
    let attacker = hero.observation().id;
    let victim = enemy.observation().id;
    expect(
        (hero.observation().pos, enemy.observation().pos),
        Expected::contract(
            "7.42a demo hero starts, map data entities 2659 and 2660",
            (Vec2::from_ints(7104, 10560), Vec2::from_ints(7168, 10624)),
        ),
    );
    let aim = Target::Unit(victim);
    play(
        &mut player,
        1,
        Action::Attack(aim),
        Order::Attack { target: aim },
    );
    for _ in 0..player.app().rate().unwrap().hz() {
        Client::step(&mut player, &mut opponent);
        if player.events().iter().any(|e| matches!(e,EventKind::Damaged {source:Some(id),target,..} if *id==attacker && *target==victim)) { break; }
    }
    let attacks = player
        .events()
        .iter()
        .filter_map(|e| match e {
            EventKind::AttackLaunched {
                attacker: id,
                target,
            } if *id == attacker => Some(*target),
            _ => None,
        })
        .collect::<Vec<_>>();
    expect(
        attacks,
        Expected::contract("one release against the observed unit", vec![Some(victim)]),
    );
    let hits=player.events().iter().filter(|e|matches!(e,EventKind::Damaged{source:Some(id),target,inflictor:None,amount,..} if *id==attacker && *target==victim && *amount>0)).count();
    expect(
        hits,
        Expected::contract("one disclosed ordinary melee damage event", 1),
    );
}

#[test]
fn an_input_between_snapshot_and_events_uses_the_last_complete_record() {
    let server = Server::demo();
    let [mut player, mut opponent] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let previous = player.frame().header();
    player.act(Input::EndTurn);
    opponent.act(Input::EndTurn);
    player.until_snapshot();
    expect(
        player.frame().header(),
        Expected::contract("pending snapshot cannot advance the rendered cut", previous),
    );
    let target = Vec2::from_ints(7370, 10600);
    play(
        &mut player,
        1,
        Action::Move(target),
        Order::Move {
            target: Target::Pos(target),
        },
    );
    player.until("pending tick completion", |app| {
        app.latest_tick().unwrap().index() == 2
    });
    opponent.until("other seat completion", |app| {
        app.latest_tick().unwrap().index() == 2
    });
    Client::step(&mut player, &mut opponent);
    expect(
        player.app().rejection(),
        Expected::contract(
            "previously seen tick is legal during the next delivery",
            None,
        ),
    );
}

#[test]
fn refusal_receipt_and_settlement_are_three_distinct_boundaries() {
    use bota_proto::RejectReason;
    use gemdota2_engine::api::{AppError, Tick};
    use gemdota2_feed::Fault;
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = player.frame().presented();
    let refused = player.try_act(Input::Play(stamp, Action::Cast(FIRST, Target::None)));
    expect(
        refused.err(),
        Expected::contract(
            "unlearned active slot",
            Some(AppError::Session(Fault::Illegal(RejectReason::NotLearned))),
        ),
    );
    expect(
        player.app().receipt(),
        Expected::contract("no server receipt for a local refusal", None),
    );
    play(
        &mut player,
        1,
        Action::Learn(FIRST),
        Order::Learn { slot: FIRST },
    );
    player.until("server receipt", |app| app.receipt().is_some());
    expect(
        player.app().receipt(),
        Expected::contract(
            "receipt before lockstep advances",
            Some((1, Tick::from_record(2))),
        ),
    );
    expect(
        player.app().settlement(),
        Expected::contract("receipt alone cannot prove a settlement", None),
    );
    Client::step(&mut player, &mut other);
    let settlement = player.app().settlement().unwrap();
    expect(
        (settlement.sequence, settlement.seen, settlement.tick),
        Expected::contract("tick of first effects or refusal", (1, Some(1), 2)),
    );
    expect(
        player.app().rejection(),
        Expected::contract("no server rejection of the admitted learn command", None),
    );
}

#[test]
fn a_finished_match_reports_the_winning_side_and_disables_input() {
    use gemdota2_engine::api::{AppError, InputError, Outcome};
    let server = Server::solo();
    let [mut left, mut right] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stale = left.frame().presented();
    right.act(Input::Leave);
    left.act(Input::EndTurn);
    left.until("authoritative end", |app| {
        matches!(app.phase(), Phase::Ended(_))
    });
    expect(
        left.app().phase(),
        Expected::contract(
            "permanent leave awards the game to the other side",
            Phase::Ended(Outcome::Finished(Team::Radiant)),
        ),
    );
    expect(
        left.try_act(Input::Play(stale, Action::Move(Vec2::ZERO)))
            .err(),
        Expected::contract(
            "no postgame orders",
            Some(AppError::Input(InputError::WrongPhase)),
        ),
    );
}
