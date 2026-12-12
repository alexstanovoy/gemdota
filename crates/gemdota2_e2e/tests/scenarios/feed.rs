use bota_proto::{
    Audience, Body, ClientMsg, Heard, Line, PlayerId, Role, ServerMsg, SlotId, Speaker, TickMode,
};
use gemdota2_engine::api::{AppError, ClientApp, Clock, Input, InputError, Phase};
use gemdota2_feed::Session;
use gemdota2_testkit::{Expected, Manual, expect};

#[test]
fn chat_is_published_only_on_echo_and_unaddressed_lines_are_discarded() {
    let mut app = ClientApp::new(Session::default());
    let mut clock = Clock::new(Manual::default());
    let at = clock.now().unwrap();
    app.input(at, Input::Connect("june".into())).unwrap();
    app.advance_to(at, |_| {}).unwrap();
    let first = app.pop_outgoing().unwrap();
    expect(first.at(), Expected::contract("enqueue in handler", at));
    expect(
        matches!(first.message(), ClientMsg::Hello{role:Role::Player,name,..} if name=="june"),
        Expected::contract("seat hello", true),
    );
    expect(
        matches!(
            app.pop_outgoing().unwrap().message(),
            ClientMsg::Catalogue(_)
        ),
        Expected::contract("catalogue immediately follows hello", true),
    );
    clock.port_mut().nanos = 1;
    let at = clock.now().unwrap();
    app.server(
        at,
        ServerMsg::Welcome {
            player_id: PlayerId(1),
            slot: Some(SlotId(0)),
            tick_rate: 20,
            mode: TickMode::Lockstep,
        },
    )
    .unwrap();
    app.input(
        at,
        Input::Chat {
            audience: Audience::All,
            text: "ready".into(),
        },
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    expect(
        app.phase(),
        Expected::owner("connected to lobby", Phase::Lobby),
    );
    expect(app.chat().len(), Expected::contract("no local echo", 0));
    let line = Line {
        to: Audience::All,
        body: Body::Text("ready".into()),
    };
    expect(
        app.pop_outgoing().unwrap().message(),
        Expected::contract("exact chat request", &ClientMsg::Say(line.clone())),
    );
    clock.port_mut().nanos = 2;
    let at = clock.now().unwrap();
    app.server(
        at,
        ServerMsg::Heard(Heard {
            tick: None,
            from: Speaker::Spectator("outsider".into()),
            line: Line {
                to: Audience::Spectators,
                ..line
            },
        }),
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    expect(
        app.chat().len(),
        Expected::contract("spectator-only line withheld", 0),
    );
    app.input(
        at,
        Input::Chat {
            audience: Audience::Team,
            text: "split\nline".into(),
        },
    )
    .unwrap();
    expect(
        app.advance_to(at, |_| {}),
        Expected::contract(
            "bota text rules",
            Err(AppError::Input(InputError::InvalidText)),
        ),
    );
    expect(
        app.pop_outgoing().is_none(),
        Expected::contract("no bytes on refusal", true),
    );
}

#[test]
fn invalid_opening_never_publishes_a_match() {
    let mut app = ClientApp::new(Session::default());
    let at = Clock::new(Manual::default()).now().unwrap();
    app.server(
        at,
        ServerMsg::Events {
            tick: 1,
            events: vec![],
        },
    )
    .unwrap();
    expect(
        app.advance_to(at, |_| {}),
        Expected::contract(
            "first message must be welcome",
            Err(AppError::Session(gemdota2_feed::Fault::ExpectedWelcome)),
        ),
    );
    expect(
        app.phase(),
        Expected::contract("isolated broken feed", Phase::Disconnected),
    );
}
