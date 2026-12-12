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
    let resident = app.appearance(&body).unwrap();
    expect(
        resident.appearance.template,
        Expected::contract(
            "registry name resolves through the installed catalog",
            template.id,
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
