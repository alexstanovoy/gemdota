//! Embedded in-process Hero Demo & solo practice E2E tests (`Link::Local(dotaoss_world::LocalMatch)`):
//! - Shadow Fiend spawns alive on tick 1, camera focuses on hero, hero is auto-selected
//! - All 6 Shadow Fiend abilities (and 7+ ability heroes via 8-slot MatchHud capacity) hydrate cleanly
//! - Right-click ground move order executes through the exact same `Client -> Match -> Session -> ClientApp` pipeline
//! - `WebClient::open_menu` + `launch_demo` works identically on the same single path
use dotaoss_proto::{HeroId, MapId, SlotId};
use gemdota2_client::{Client, HostEvent, resolve_hero_name};
use gemdota2_engine::api::{AllyClick, Clock, Gesture, Input, MatchHud, Phase};
use gemdota2_feed::Match;
use gemdota2_testkit::{Expected, Manual, expect, panorama};
use gemdota2_ui::{DocumentId, Pointer, UiTime, Viewport, hud::Hud};
use gemdota2_web::WebClient;

const DEMO_MAP_ID: MapId = MapId(1);

#[test]
fn embedded_hero_demo_shadow_fiend_spawns_focuses_hydrates_abilities_and_moves() {
    let sf = resolve_hero_name("nevermore");
    let sf_full = resolve_hero_name("npc_dota_hero_nevermore");
    let sf_num = resolve_hero_name(&HeroId::SHADOW_FIEND.0.to_string());
    expect(
        (sf, sf_full, sf_num),
        Expected::contract(
            "resolve_hero_name resolves short slug, full key, and numeric ID identically",
            (
                Some(HeroId::SHADOW_FIEND),
                Some(HeroId::SHADOW_FIEND),
                Some(HeroId::SHADOW_FIEND),
            ),
        ),
    );

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);

    client
        .launch_demo(t0, HeroId::SHADOW_FIEND)
        .expect("launch embedded Hero Demo");
    client.advance_frame(t0).expect("advance initial frame");

    // 1. Hero spawns alive on tick 1, Playing phase, Demo map active, auto-selected, camera focused.
    let (sf_id, start_pos, ab_count, active_map, phase, selected, camera_dist_sq) = {
        let snap = client.session().snapshot(t0);
        let frame = snap.frame.as_ref().expect("initial frame");
        let hero = frame.hero(SlotId(0)).expect("Radiant seat 0 hero");
        let obs = hero.observation();
        let focus = client
            .camera()
            .focus_point(t0, client.terrain(), Some(obs.pos))
            .raw();
        let dx = (focus[0] - i64::from(obs.pos.x.raw)) >> 16;
        let dy = (focus[1] - i64::from(obs.pos.y.raw)) >> 16;
        (
            obs.id,
            obs.pos,
            obs.abilities.len(),
            client.active_map_id(),
            client.phase(),
            snap.selected_unit,
            dx * dx + dy * dy,
        )
    };
    expect(
        (phase, active_map, selected, ab_count, camera_dist_sq <= 4),
        Expected::contract(
            "Shadow Fiend Hero Demo spawns Playing on DEMO map, auto-selected, 6 abilities, camera centered",
            (Phase::Playing, Some(DEMO_MAP_ID), Some(sf_id), 6, true),
        ),
    );

    // 2. Stock Panorama MatchHud mounts with 8-ability capacity and binds Shadow Fiend cleanly.
    let stock = panorama::install().mount(
        DocumentId::new(401).expect("doc id"),
        Viewport::new(1280, 720).expect("viewport"),
        UiTime::ZERO,
    );
    let mut hud = MatchHud::new(Hud::with_history(stock, 8, &[], 8).expect("mount 8-ability HUD"));
    let snap = client.session().snapshot(t0);
    hud.bind(&snap, client.session().app().quotes_for(&snap))
        .expect("bind SF HUD");

    // 3. Issue a right-click ground move order through the normal pointer pipeline and advance 1.5s.
    clock.port_mut().nanos += 16_000_000;
    let t_click = clock.now().expect("t_click");
    client
        .on_event(
            t_click,
            HostEvent::Pointer {
                source: Pointer::Mouse,
                gesture: Gesture::Context(AllyClick::Follow),
                pixel: [960, 320],
                shift: false,
            },
        )
        .expect("right-click ground move");
    for _ in 0..45 {
        clock.port_mut().nanos += 33_333_334;
        let t = clock.now().expect("tick");
        client.advance_frame(t).expect("advance local sim");
    }
    let t_after = clock.now().expect("t_after");
    let moved_dist_sq = {
        let snap = client.session().snapshot(t_after);
        let hero = snap
            .frame
            .as_ref()
            .expect("frame after move")
            .hero(SlotId(0))
            .expect("SF after move");
        let end_pos = hero.observation().pos;
        let dx = i64::from((end_pos.x.raw - start_pos.x.raw) >> 16);
        let dy = i64::from((end_pos.y.raw - start_pos.y.raw) >> 16);
        dx * dx + dy * dy
    };
    expect(
        moved_dist_sq > 100 * 100,
        Expected::contract(
            "right-click ground move advances Shadow Fiend >100 units inside embedded LocalMatch",
            true,
        ),
    );

    // 4. Leaving embedded Demo returns cleanly to Phase::Offline.
    clock.port_mut().nanos += 16_000_000;
    let t_leave = clock.now().expect("t_leave");
    client.input(t_leave, Input::Leave).expect("leave demo");
    expect(
        client.phase(),
        Expected::contract(
            "leaving embedded Hero Demo returns to Offline",
            Phase::Offline,
        ),
    );
}

#[test]
fn embedded_hero_demo_handles_high_ability_count_heroes_and_web_entrypoint() {
    // 1. Verify a hero with >=6 abilities binds cleanly with 8-slot MatchHud.
    let invoker = resolve_hero_name("invoker").expect("resolve invoker");
    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().expect("t0");
    let mut client = Client::new(Match::network(), t0, [1280, 720]);
    client
        .launch_demo(t0, invoker)
        .expect("launch invoker demo");
    let stock = panorama::install().mount(
        DocumentId::new(402).expect("doc id"),
        Viewport::new(1280, 720).expect("viewport"),
        UiTime::ZERO,
    );
    let mut hud = MatchHud::new(Hud::with_history(stock, 8, &[], 8).expect("mount 8-ability HUD"));
    let snap = client.session().snapshot(t0);
    let invoker_abs = snap
        .frame
        .as_ref()
        .and_then(|f| f.hero(SlotId(0)))
        .map_or(0, |h| h.observation().abilities.len());
    hud.bind(&snap, client.session().app().quotes_for(&snap))
        .expect("bind high-ability hero HUD without limit error");
    expect(
        invoker_abs >= 6,
        Expected::contract(
            "high-ability hero exposes >=6 abilities and binds cleanly",
            true,
        ),
    );

    // 2. Verify WebClient::open_menu -> launch_demo enters Playing identically.
    let mut web = WebClient::open_menu(1_000).expect("open menu");
    let initial_phase = web.phase();
    web.launch_demo("nevermore", 2_000)
        .expect("web launch_demo");
    let demo_phase = web.phase();
    expect(
        (initial_phase.as_str(), demo_phase.as_str()),
        Expected::contract(
            "WebClient transitions from Offline menu into embedded Playing Hero Demo",
            ("Offline", "Playing"),
        ),
    );
}
