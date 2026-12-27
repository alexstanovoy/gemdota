use dotaoss_proto::{HeroId, SlotId};
use gemdota2_assets::{Pack, Tier};
use gemdota2_cooker::{Catalog, Cosmetics, Install, Plan};
use gemdota2_engine::api::{AppError, AssetError, AssetEvent, ClientApp, Clock, Duration};
use gemdota2_feed::Session;
use gemdota2_testkit::{Expected, Manual, Server, expect};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};

#[test]
fn a_disclosed_template_resolves_its_actual_model_and_animation_source() {
    let server = Server::demo();
    let [mut player, _opponent] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let frame = player.frame();
    let body = frame.hero(SlotId::of::<0>()).unwrap();
    let actor = body.observation().template.unwrap();
    let other = frame
        .hero(SlotId::of::<1>())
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
        Expected::contract("7.42a build 7029 Axe ASEQ", 75),
    );
    expect(
        resident.model.bones.len(),
        Expected::self_check(
            "cooked model and decoded animation rig agree",
            graph.bind_pose().len(),
        ),
    );
    app.push_asset(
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
    use dotaoss_proto::{Angle, Fixed, UnitTemplateId};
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
        pick.consider(id, &mut hitboxes, graph.bind_pose(), Fixed::ZERO)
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

type Key = gemdota2_assets::AssetKey<gemdota2_assets::Appearance>;

#[derive(Clone)]
pub(super) struct ActorPack {
    index: Arc<Pack>,
    shards: Arc<Vec<Vec<u8>>>,
    keys: Vec<(
        dotaoss_proto::UnitTemplateId,
        Key,
        gemdota2_assets::TemplateId,
    )>,
}

fn shared_cook_inputs() -> &'static (Install, Catalog, Cosmetics) {
    static INPUTS: OnceLock<(Install, Catalog, Cosmetics)> = OnceLock::new();
    INPUTS.get_or_init(|| {
        let install = Install::open(std::env::var_os("DOTA_DIR").unwrap()).unwrap();
        let catalog = Catalog::read(&install).unwrap();
        let cosmetics = Cosmetics::read(&install).unwrap();
        (install, catalog, cosmetics)
    })
}

const MAX_ACTOR_PACK_CACHE: usize = 12;

struct CachedActorPack {
    pack: ActorPack,
    last_used: u64,
}

#[derive(Default)]
struct ActorPackCache {
    entries: BTreeMap<Vec<dotaoss_proto::UnitTemplateId>, CachedActorPack>,
    next_tick: u64,
}

impl ActorPackCache {
    fn get(&mut self, key: &[dotaoss_proto::UnitTemplateId]) -> Option<ActorPack> {
        let tick = self.next_tick;
        let entry = self.entries.get_mut(key)?;
        self.next_tick = tick.wrapping_add(1);
        entry.last_used = tick;
        Some(entry.pack.clone())
    }

    fn insert(&mut self, key: Vec<dotaoss_proto::UnitTemplateId>, pack: ActorPack) {
        let tick = self.next_tick;
        self.next_tick = tick.wrapping_add(1);
        self.entries.insert(
            key.clone(),
            CachedActorPack {
                pack,
                last_used: tick,
            },
        );
        while self.entries.len() > MAX_ACTOR_PACK_CACHE {
            let Some(oldest) = self
                .entries
                .iter()
                .filter(|(k, _)| *k != &key)
                .min_by_key(|(_, v)| v.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

type ActorPackLockTable = BTreeMap<Vec<dotaoss_proto::UnitTemplateId>, Arc<Mutex<()>>>;

fn actor_pack_lock(key: &[dotaoss_proto::UnitTemplateId]) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<ActorPackLockTable>> = OnceLock::new();
    let table = LOCKS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = table.lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(
        guard
            .entry(key.to_vec())
            .or_insert_with(|| Arc::new(Mutex::new(()))),
    )
}

impl ActorPack {
    pub(super) fn cook(actors: impl IntoIterator<Item = dotaoss_proto::UnitTemplateId>) -> Self {
        let mut unique = Vec::new();
        for actor in actors {
            if !unique.contains(&actor) {
                unique.push(actor);
            }
        }
        static CACHE: OnceLock<Mutex<ActorPackCache>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| Mutex::new(ActorPackCache::default()));
        if let Some(hit) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&unique) {
            return hit;
        }
        // Serialize concurrent cooks for the same actor list so parallel tests share one cook.
        let key_lock = actor_pack_lock(&unique);
        let _inflight = key_lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&unique) {
            return hit;
        }
        let (install, catalog, cosmetics) = shared_cook_inputs();
        let mut plan = Plan::new(Tier::Bc, 0);
        let mut links = Vec::new();
        for &actor in &unique {
            let template = catalog.named(actor.key().unwrap()).unwrap();
            let appearance = cosmetics
                .assemble(install, template, &[], &mut plan)
                .unwrap();
            links.push((actor, plan.appearance(appearance).unwrap(), template.id));
        }
        // Memory-only fixture. No synthetic identity reaches the shared cache.
        let cooked = plan.cook(install, [0; 32]).unwrap();
        let index = Arc::new(
            Pack::open_manifest(
                &cooked.store.manifest,
                Some(cooked.store.root_b3),
                Some(cooked.identity),
            )
            .unwrap(),
        );
        let keys = links
            .into_iter()
            .map(|(id, link, template)| (id, index.key(link).unwrap(), template))
            .collect();
        let pack = Self {
            index,
            shards: Arc::new(cooked.store.bundles.into_iter().map(|b| b.bytes).collect()),
            keys,
        };
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(unique, pack.clone());
        pack
    }

    fn publish(&self, epoch: gemdota2_assets::Epoch, mut send: impl FnMut(AssetEvent)) {
        let mut loaded = std::collections::BTreeSet::new();
        for &(template, key, _) in &self.keys {
            for request in self.index.closure(key, epoch).unwrap() {
                let n = request.ordinal();
                if loaded.insert(n) {
                    send(AssetEvent::Ready(
                        self.index.decode(request, &self.shards[n]).unwrap(),
                    ));
                }
            }
            send(AssetEvent::Bind {
                epoch,
                template,
                key,
            });
        }
    }

    pub(super) fn deliver(self, player: &mut gemdota2_testkit::Client) {
        player.asset(AssetEvent::Mount {
            pack: self.index.clone(),
        });
        let epoch = player.app().assets().unwrap().epoch();
        self.publish(epoch, |event| player.asset(event));
    }

    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    pub(super) fn index(&self) -> Arc<Pack> {
        self.index.clone()
    }

    #[cfg(all(feature = "render", not(target_arch = "wasm32")))]
    pub(super) fn shards(&self) -> &[Vec<u8>] {
        &self.shards
    }
}

pub(super) fn mount(
    actor: dotaoss_proto::UnitTemplateId,
) -> (
    ClientApp<Session>,
    gemdota2_assets::AssetKey<gemdota2_assets::Appearance>,
    gemdota2_engine::api::Instant,
    gemdota2_assets::TemplateId,
) {
    let fixture = ActorPack::cook([actor]);
    let (_, key, template) = fixture.keys[0];
    let mut app = ClientApp::new(Session::default());
    let at = Clock::new(Manual::default()).now().unwrap();
    app.push_asset(
        at,
        AssetEvent::Mount {
            pack: fixture.index.clone(),
        },
    )
    .unwrap();
    app.advance_to(at, |_| {}).unwrap();
    let epoch = app.assets().unwrap().epoch();
    let available = at.after(Duration::from_nanos(1)).unwrap();
    fixture.publish(epoch, |event| app.push_asset(available, event).unwrap());
    app.advance_to(available, |_| {}).unwrap();
    (app, key, available, template)
}

#[test]
fn a_targeted_cast_uses_the_unit_under_the_ray_at_release() {
    use dotaoss_proto::{AbilityId, AbilitySlot, Angle, EventKind, Fixed, Target};
    use gemdota2_engine::api::{Action, Camera, Input, WorldPoint};
    use gemdota2_testkit::Client;
    let server = Server::demo();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = player.frame().presented();
    let slot = AbilitySlot::of::<1>();
    player.act(Input::Play(stamp, Action::Learn(slot)));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    let frame = player.frame();
    let seen = frame.header().tick;
    let enemy = frame.hero(SlotId::of::<1>()).unwrap();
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
    pick.consider(id, &mut shape, graph.bind_pose(), Fixed::ZERO)
        .unwrap();
    let hit = pick.hit().expect("hero under cursor");
    let sent = player.act(hit.cast(slot));
    expect(
        sent[0].message(),
        Expected::contract(
            "the targeted order carries the displayed unit handle",
            &dotaoss_proto::ClientMsg::Order {
                seq: 2,
                unit: None,
                order: dotaoss_proto::Order::Cast {
                    slot,
                    target: Target::Unit(id),
                },
                seen: Some(dotaoss_proto::Tick::new(seen)),
                layout: Some(0),
                queue: dotaoss_proto::QueueMode::Now,
            },
        ),
    );
    for _ in 0..player.app().rate().unwrap().per_second() {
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
    use dotaoss_proto::{Angle, Fixed, Vec2};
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

#[test]
fn a_live_pack_serves_both_displayed_heroes_and_context_orders_in_one_session() {
    use dotaoss_proto::{ClientMsg, Fixed, Order, Vec2};
    use gemdota2_engine::api::AllyClick;
    let server = Server::demo();
    let [mut player, _opponent] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let opening = player.frame();
    let roster = [SlotId::of::<0>(), SlotId::of::<1>()]
        .map(|seat| opening.hero(seat).unwrap().observation().template.unwrap());
    let pack = ActorPack::cook(roster);
    pack.deliver(&mut player);
    let now = player.now();
    let app = player.app();
    let frame = app.sample(now).unwrap();
    let unit = |seat| {
        frame
            .hero(SlotId::new(seat).expect("valid slot"))
            .unwrap()
            .observation()
            .id
    };
    let mut clicks = Vec::new();
    for (seat, at) in [
        (0, Vec2::from_ints(7104, 10560)),
        (1, Vec2::from_ints(7168, 10624)),
    ] {
        let camera = super::input::overhead(at);
        let mut pick = frame
            .picker(&camera, [960, 540], Fixed::from_int(512))
            .unwrap();
        for sample in [
            frame.hero(SlotId::of::<0>()).unwrap(),
            frame.hero(SlotId::of::<1>()).unwrap(),
        ] {
            let body = app.appearance(&sample).unwrap();
            let graph = gemdota2_anim::SequenceGraph::read(
                &heatel::Resource::parse(&body.source.bytes).unwrap(),
            )
            .unwrap();
            let mut mesh = body
                .pick_mesh(
                    &graph,
                    body.model.levels().next().unwrap(),
                    body.model.default_mask,
                    "default",
                )
                .unwrap();
            pick.consider(
                sample.observation().id,
                &mut mesh,
                graph.bind_pose(),
                Fixed::ZERO,
            )
            .unwrap();
        }
        expect(
            pick.hit().map(|p| p.id()),
            Expected::contract("body under the centre ray on demo starts", Some(unit(seat))),
        );
        clicks.push(pick.context(SlotId::of::<0>(), AllyClick::Follow).unwrap());
    }
    let enemy = unit(1);
    let expected = [
        Order::Move {
            target: dotaoss_proto::NavTarget::Pos(Vec2::from_ints(7104, 10560)),
        },
        Order::Attack {
            target: dotaoss_proto::AttackTarget::Unit(enemy),
        },
    ];
    for (i, (input, order)) in clicks.into_iter().zip(expected).enumerate() {
        let sent = player.act(input);
        expect(
            sent[0].message(),
            Expected::owner(
                "move beneath your own hero and attack the opponent",
                &ClientMsg::Order {
                    unit: None,
                    seq: i as u32 + 1,
                    seen: Some(dotaoss_proto::Tick::new(1)),
                    layout: None,
                    queue: dotaoss_proto::QueueMode::Now,
                    order,
                },
            ),
        );
    }
}
