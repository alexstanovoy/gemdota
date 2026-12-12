use bota_proto::{HeroId, SlotId};
use gemdota2_assets::{
    Pack, Tier,
    cook::{Catalog, Cosmetics, Install, Plan},
};
use gemdota2_engine::api::{AppError, AssetError, AssetEvent, ClientApp, Clock, Duration};
use gemdota2_feed::Session;
use gemdota2_testkit::{Expected, Manual, Server, expect};
use std::sync::Arc;

#[test]
fn a_disclosed_template_resolves_its_actual_model_and_animation_source() {
    let server = Server::demo();
    let [mut player, _opponent] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let frame = player.frame();
    let body = frame.hero(SlotId(0)).unwrap();
    let actor = body.observation().template.unwrap();
    let other = frame
        .hero(SlotId(1))
        .unwrap()
        .observation()
        .template
        .unwrap();
    let (mut app, key, available, template) = mount(actor);
    let epoch = app.assets().unwrap().epoch();
    let resident = app.appearance(&body).unwrap();
    expect(
        resident.appearance.template,
        Expected::contract(
            "registry name resolves through the installed catalog",
            template,
        ),
    );
    let graph = gemdota2_anim::SequenceGraph::read(
        &heatel::Resource::parse(&resident.source.bytes).unwrap(),
    )
    .unwrap();
    expect(
        graph.sequence_count(),
        Expected::contract("7.42a build 6997 Axe ASEQ", 73),
    );
    expect(
        resident.model.bones.len(),
        Expected::self_check(
            "cooked model and decoded animation rig agree",
            graph.bind_pose().len(),
        ),
    );
    app.assets_event(
        available,
        AssetEvent::Bind {
            epoch,
            template: other,
            key,
        },
    )
    .unwrap();
    expect(
        app.advance_to(available, |_| {}),
        Expected::contract(
            "a different visible template cannot take this appearance",
            Err(AppError::Asset(AssetError::WrongTemplate)),
        ),
    );
}

#[test]
fn picking_the_stock_tower_box_selects_the_displayed_tower_before_the_ground() {
    use bota_proto::{Angle, Fixed, UnitTemplateId};
    use gemdota2_engine::api::{Camera, WorldPoint};
    let server = Server::solo();
    let [mut player, _opponent] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let frame = player.frame();
    let tower = UnitTemplateId::of_key("npc_dota_goodguys_tower1_mid").unwrap();
    let shown = frame
        .units()
        .find(|unit| unit.observation().template == Some(tower))
        .expect("allied mid tower");
    let id = shown.observation().id;
    let (app, _, _, _) = mount(tower);
    let body = app.appearance(&shown).unwrap();
    let graph =
        gemdota2_anim::SequenceGraph::read(&heatel::Resource::parse(&body.source.bytes).unwrap())
            .unwrap();
    let level = body.model.levels().next().unwrap();
    let mut hitboxes = body
        .pick_mesh(&graph, level, body.model.default_mask, "select_low")
        .unwrap();
    // Analytic top-down camera fixture. The authored tower enters the centre ray
    // between the eye and the plane. Moving the clip plane above it must miss.
    let camera = Camera::new(
        WorldPoint::at(shown.observation().pos, Fixed::from_int(512)),
        Angle { brads: 16384 },
        Angle { brads: 49152 },
        [1920, 1080],
        1024,
    )
    .unwrap();
    let mut trace = |pixels, depth| {
        let mut pick = frame
            .picker(&camera, pixels, Fixed::from_int(depth))
            .unwrap();
        pick.consider(id, &mut hitboxes, graph.bind_pose(), Fixed::ZERO, 0)
            .unwrap();
        pick.hit()
    };
    expect(
        trace([960, 540], 64).is_none(),
        Expected::contract("ground blocks a body behind it", true),
    );
    expect(
        trace([0, 0], 512).is_none(),
        Expected::contract("ray outside the model", true),
    );
    let hit = trace([960, 540], 512).expect("ray through the tower's centre");
    expect(
        hit.id(),
        Expected::owner("tower is individually pickable", id),
    );
    let sent = player.act(hit.select());
    expect(
        (player.app().selected(), sent.len()),
        Expected::owner("selecting is local", (Some(id), 0)),
    );
}

pub(super) fn mount(
    actor: bota_proto::UnitTemplateId,
) -> (
    ClientApp<Session>,
    gemdota2_assets::AssetKey<gemdota2_assets::Appearance>,
    gemdota2_engine::api::Instant,
    gemdota2_assets::TemplateId,
) {
    let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
    let catalog = Catalog::read(&install).unwrap();
    let template = catalog.named(actor.key().unwrap()).unwrap();
    let mut plan = Plan::new(Tier::Bc, 0);
    let appearance = Cosmetics::read(&install)
        .unwrap()
        .assemble(&install, template, &[], &mut plan)
        .unwrap();
    let link = plan.appearance(appearance).unwrap();
    // Memory-only fixture. No synthetic identity reaches the shared cache.
    let cooked = plan.cook(&install, [0; 32]).unwrap();
    let pack = Arc::new(Pack::open(&cooked.bytes.index, cooked.identity).unwrap());
    let key = pack.key(link).unwrap();
    let mut app = ClientApp::new(Session::default());
    let at = Clock::new(Manual::default()).now().unwrap();
    app.assets_event(at, AssetEvent::Mount(pack.clone()))
        .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    let epoch = app.assets().unwrap().epoch();
    let available = at.after(Duration::from_nanos(1)).unwrap();
    for request in pack.closure(key, epoch).unwrap() {
        let completion = pack
            .decode(request, &cooked.bytes.shards[request.ordinal()])
            .unwrap();
        app.assets_event(available, AssetEvent::Ready(completion))
            .unwrap();
    }
    app.assets_event(
        available,
        AssetEvent::Bind {
            epoch,
            template: actor,
            key,
        },
    )
    .unwrap();
    app.advance_to(available, |_| {}).unwrap();
    (app, key, available, template.id)
}

#[test]
fn a_targeted_cast_uses_the_unit_under_the_ray_at_release() {
    use bota_proto::{AbilityId, AbilitySlot, Angle, EventKind, Fixed, Target};
    use gemdota2_engine::api::{Action, Camera, Input, WorldPoint};
    use gemdota2_testkit::Client;
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = player.frame().presented();
    let slot = AbilitySlot(1);
    player.act(Input::Play(stamp, Action::Learn(slot)));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    let frame = player.frame();
    let seen = frame.header().tick;
    let enemy = frame.hero(SlotId(1)).unwrap();
    let id = enemy.observation().id;
    let (app, _, _, _) = mount(enemy.observation().template.unwrap());
    let body = app.appearance(&enemy).unwrap();
    let graph =
        gemdota2_anim::SequenceGraph::read(&heatel::Resource::parse(&body.source.bytes).unwrap())
            .unwrap();
    let lod = body.model.levels().next().unwrap();
    let mut shape = body
        .pick_mesh(&graph, lod, body.model.default_mask, "default")
        .unwrap();
    let camera = Camera::new(
        WorldPoint::at(enemy.observation().pos, Fixed::from_int(512)),
        Angle { brads: 16384 },
        Angle { brads: 49152 },
        [1920, 1080],
        1024,
    )
    .unwrap();
    let mut pick = frame
        .picker(&camera, [960, 540], Fixed::from_int(512))
        .unwrap();
    pick.consider(id, &mut shape, graph.bind_pose(), Fixed::ZERO, 0)
        .unwrap();
    let hit = pick.hit().expect("hero under cursor");
    let sent = player.act(hit.cast(slot));
    expect(
        sent[0].message(),
        Expected::contract(
            "the targeted order carries the displayed unit handle",
            &bota_proto::ClientMsg::Order {
                seq: 2,
                unit: None,
                order: bota_proto::Order::Cast {
                    slot,
                    target: Target::Unit(id),
                },
                seen: Some(seen),
                queue: false,
            },
        ),
    );
    for _ in 0..player.app().rate().unwrap().hz() {
        Client::step(&mut player, &mut other);
    }
    let committed = player
        .events()
        .iter()
        .filter_map(|event| match event {
            EventKind::AbilityCast {
                ability: AbilityId::BATTLE_HUNGER,
                target,
                ..
            } => target.as_deref().copied(),
            _ => None,
        })
        .collect::<Vec<_>>();
    expect(
        committed,
        Expected::contract("one server-confirmed target", vec![id]),
    );
}

#[test]
fn invalid_viewport_cannot_create_an_overflowing_ray() {
    use bota_proto::{Angle, Fixed, Vec2};
    use gemdota2_engine::api::{Camera, PickError, WorldPoint};
    let invalid = Camera::new(
        WorldPoint::at(Vec2::ZERO, Fixed::ZERO),
        Angle::default(),
        Angle::default(),
        [u32::MAX, 1],
        1,
    );
    expect(
        invalid.err(),
        Expected::contract("must fit the physical viewport", Some(PickError::Camera)),
    );
}
