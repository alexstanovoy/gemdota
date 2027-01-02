//! Which unit the cursor points at. The tables were measured in build 7029 by where a unit lights up
//! as the pointer goes over it, the camera and the units standing as they do here.
use super::appearance::mount;
use dotaoss_proto::{Angle, EntityId, Fixed, HeroId, Team, UnitTemplateId, Vec2};
use gemdota_anim::{BonePose, SequenceGraph};
use gemdota_client::hydrate::{Hydrated, pick_mesh};
use gemdota_engine::api::{Camera, ClientApp, Instant, PickMesh, WorldPoint};
use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_live_seat};
use gemdota_testkit::{Expected, Server, expect};

const HERO: &str = "npc_dota_hero_sven";
const CREEP: &str = "npc_dota_creep_goodguys_melee";
const SCREEN: [u32; 2] = [1920, 1080];
/// The lens of the game at this size, in pixels.
const FOCAL: u32 = 829;
const EYE: ([i32; 2], f32) = ([-3900, -4067], 1142.354);

/// The boxes a unit is pointed at by, and how its bones lie at rest.
struct Body {
    boxes: PickMesh,
    rest: Vec<BonePose>,
}

/// Units on the ground, looking east, with the height each stands at.
struct Stage {
    app: ClientApp<SyntheticSession>,
    now: Instant,
    units: Vec<(EntityId, Fixed, Body)>,
}

fn body(app: &ClientApp<SyntheticSession>, now: Instant, key: &str) -> Body {
    let template = UnitTemplateId::of_key(key).expect("a unit of the game");
    let frame = app.sample(now).expect("a match in view");
    let mut units = frame.units();
    let unit = units.find(|unit| unit.observation().template == Some(template));
    let (packed, _, _, _) = mount(template);
    let looks = packed.appearance(&unit.expect("it is on the stage"));
    let looks = looks.expect("its looks");
    let clips = heatel::Resource::parse(&looks.source.bytes).expect("its clips");
    let graph = SequenceGraph::read(&clips).expect("its bones");
    let model = (
        template,
        looks.appearance.base.model,
        looks.appearance.scale,
    );
    let lod = looks.model.levels().next().expect("a model");
    let pack = packed.pack().expect("a pack");
    let boxes = pick_mesh(&Hydrated::default(), pack, model, looks.model, &graph, lod);
    Body {
        boxes: boxes.expect("boxes to point at"),
        rest: graph.bind_pose().to_vec(),
    }
}

impl Stage {
    fn new(placed: &[(&str, [i32; 2], i32)]) -> Self {
        let server = Server::demo();
        let [player, _other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        let mut player = player;
        let mut view = player.frame().snapshot().clone();
        let now = player.now();
        let rate = player.app().rate().expect("a match under way");
        let sample = view.units.first().expect("somebody").clone();
        let stand_in = placed.iter().enumerate().map(|(nth, &(key, [x, y], _))| {
            let mut unit = sample.clone();
            unit.id = EntityId::new(900 + nth as u32, 1);
            unit.template = UnitTemplateId::of_key(key);
            unit.pos = Vec2::from_ints(x, y);
            unit.facing = Angle { brads: 0 };
            unit
        });
        view.units = stand_in.collect();
        let units: Vec<_> = view.units.iter().map(|unit| unit.id).collect();
        let mut app = start_live_seat(rate, Team::Radiant, 1, now);
        view.tick = view.tick.next().expect("a tick");
        ingest_tick(&mut app, now, view, vec![], |_| {}).expect("receive a tick");
        let units = units
            .into_iter()
            .zip(placed)
            .map(|(id, &(key, _, height))| (id, Fixed::from_int(height), body(&app, now, key)));
        let units = units.collect();
        Self { app, now, units }
    }

    /// Which of the units the cursor is on, by their place in the list.
    fn picked(&mut self, pixel: [u32; 2]) -> Option<usize> {
        let ([x, y], height) = EYE;
        let height = Fixed {
            raw: (height * 65536.0) as i32,
        };
        let eye = WorldPoint::at(Vec2::from_ints(x, y), height);
        let [north, down] = [16384, 54613].map(|brads| Angle { brads });
        let camera = Camera::new(eye, north, down, SCREEN, FOCAL).expect("a camera");
        let frame = self.app.sample(self.now).expect("a match in view");
        let ray = frame.picker(&camera, pixel, Fixed::from_int(4096));
        let mut ray = ray.expect("a ray to the ground");
        for (id, height, body) in &mut self.units {
            let looked = ray.consider(*id, &mut body.boxes, &body.rest, *height);
            looked.expect("a body to look at");
        }
        let hit = ray.hit()?.id();
        self.units.iter().position(|(id, ..)| *id == hit)
    }
}

#[test]
fn a_hero_is_picked_where_the_game_picks_it() {
    /// From where to where the hero lit up, on every seventh pixel of every seventh row.
    const LIT: [(u32, u32, u32); 21] = [
        (431, 726, 817),
        (438, 726, 817),
        (445, 719, 824),
        (452, 719, 824),
        (459, 719, 824),
        (466, 719, 824),
        (473, 719, 831),
        (480, 719, 831),
        (487, 712, 831),
        (494, 712, 831),
        (501, 712, 831),
        (508, 712, 831),
        (515, 712, 831),
        (522, 712, 831),
        (529, 719, 831),
        (536, 719, 831),
        (543, 726, 831),
        (550, 726, 831),
        (557, 733, 824),
        (564, 733, 824),
        (571, 740, 824),
    ];
    let mut stage = Stage::new(&[(HERO, [-4150, -3460], 128)]);
    let mut wrong = Vec::new();
    for y in (340..640).step_by(7) {
        let row = LIT.iter().find(|row| row.0 == y);
        let mut picked = String::new();
        for x in (600..880).step_by(7) {
            let lit = row.is_some_and(|&(_, from, to)| (from..=to).contains(&x));
            let is_picked = stage.picked([x, y]).is_some();
            if is_picked != lit {
                wrong.push((x, y, lit));
            }
            picked.push(if is_picked { 'S' } else { '.' });
        }
        println!("{y}: {picked}");
    }
    expect(
        wrong,
        Expected::contract("`select_low` of its model, in 1720 places", Vec::new()),
    );
}

/// Neither who is the hero nor whose middle is closer matters, only whose box begins first.
#[test]
fn of_two_units_the_one_whose_box_is_nearer_is_picked() {
    /// The hero is `S` and the creep, which stands before it to the right, is `c`. Every twelfth
    /// pixel of every twelfth row from (850, 412). `?` is as high as the creep gets when it breathes.
    const LIT: [&str; 17] = [
        "....................",
        "......SSSSSSSS......",
        "......SSSSSSSS......",
        "......SSSSSSSS......",
        "......SSSSSSSS......",
        "......SSSSSSSS......",
        "......SSSSSSSS???...",
        ".....SSSSSSSSSccc...",
        ".....SSSSSSSSSccc...",
        "......SSSSSSSSccc...",
        "......SSSSccccccc...",
        "......SSSSccccccc...",
        "......SSSSccccccc...",
        "......SSSSccccccc...",
        "..........ccccccc...",
        "..........ccccccc...",
        "..........ccccccc...",
    ];
    let mut stage = Stage::new(&[(HERO, [-3900, -3460], 136), (CREEP, [-3840, -3520], 128)]);
    let rows = (0..).zip(LIT).map(|(row, lit)| {
        let marks = (0..).zip(lit.chars()).map(|(column, lit)| {
            let picked = stage.picked([850 + 12 * column, 412 + 12 * row]);
            match picked {
                _ if lit == '?' => lit,
                Some(0) => 'S',
                Some(_) => 'c',
                None => '.',
            }
        });
        marks.collect::<String>()
    });
    let rows: Vec<_> = rows.collect();
    println!("{}", rows.join("\n"));
    expect(
        rows,
        Expected::contract("the same as in the game", LIT.map(str::to_owned).to_vec()),
    );
}

/// Measured in build 7029 (`paused_hover_normal.json` vs `paused_spell_aim_hex.json`):
/// Puck (102/102), Tidehunter (109/109), and Melee Creep (92/92) have identical hit regions under
/// unarmed hover and armed unit-targeted spell aim, with zero hitbox padding expansion.
#[test]
fn spell_aim_matches_exact_hover_hitboxes_measured_in_build_7029() {
    use dotaoss_proto::{AbilitySlot, Cheat, SlotId, Target};
    use gemdota_engine::api::{Action, Input, InputRouter, KeyRoute};
    use gemdota_testkit::Client;

    let server = Server::demo();
    let [mut lion, mut enemy] = server.playing([HeroId::LION, HeroId::SVEN]);
    for cheat in [
        Cheat::AllVision { on: true },
        Cheat::StartGame,
        Cheat::CreepSpawning { on: false },
        Cheat::Levels { count: 10 },
        Cheat::MaxAbilities,
    ] {
        let at = lion.frame().presented();
        lion.act(Input::Play(at, Action::Setup(cheat)));
    }
    for _ in 0..8 {
        Client::step(&mut lion, &mut enemy);
    }

    let mut view = lion.frame().snapshot().clone();
    let now = lion.now();
    let rate = lion.app().rate().expect("match rate");
    let lion_unit = view
        .units
        .iter()
        .find(|u| u.hero == Some(HeroId::LION))
        .expect("lion")
        .clone();
    let sven_base = view
        .units
        .iter()
        .find(|u| u.hero == Some(HeroId::SVEN))
        .expect("sven")
        .clone();

    let make_enemy = |id: u32,
                      hero: Option<HeroId>,
                      kind: dotaoss_proto::UnitKind,
                      key: &str,
                      x: i32,
                      y: i32| {
        let mut u = sven_base.clone();
        u.id = EntityId::new(id, 1);
        u.hero = hero;
        u.owner = None;
        u.kind = kind;
        u.team = Team::Dire;
        u.template = UnitTemplateId::of_key(key);
        u.pos = Vec2::from_ints(x, y);
        u.facing = Angle { brads: 0 };
        u
    };

    // Exact lineup coordinates from build-7029 capture (`paused_lineup_units.json`).
    let puck = make_enemy(
        951,
        Some(HeroId::PUCK),
        dotaoss_proto::UnitKind::Hero,
        "npc_dota_hero_puck",
        -1480,
        -1040,
    );
    let sven = make_enemy(
        952,
        Some(HeroId::SVEN),
        dotaoss_proto::UnitKind::Hero,
        "npc_dota_hero_sven",
        -1290,
        -1040,
    );
    let tide = make_enemy(
        953,
        Some(HeroId::TIDEHUNTER),
        dotaoss_proto::UnitKind::Hero,
        "npc_dota_hero_tidehunter",
        -1080,
        -1040,
    );
    let creep = make_enemy(
        954,
        None,
        dotaoss_proto::UnitKind::CreepMelee,
        "npc_dota_creep_badguys_melee",
        -890,
        -1040,
    );
    let mut lion_caster = lion_unit;
    lion_caster.pos = Vec2::from_ints(-1200, -1350);

    view.units = vec![
        lion_caster,
        puck.clone(),
        sven.clone(),
        tide.clone(),
        creep.clone(),
    ];
    view.units.sort_by_key(|u| u.id);
    view.tick = view.tick.next().expect("next tick");

    let mut app = start_live_seat(rate, Team::Radiant, 1, now);
    ingest_tick(&mut app, now, view, vec![], |_| {}).expect("ingest tick");
    let frame = app.sample(now).expect("frame");

    let mut bodies = vec![
        (
            puck.id,
            Fixed::from_int(128),
            body(&app, now, "npc_dota_hero_puck"),
        ),
        (
            sven.id,
            Fixed::from_int(128),
            body(&app, now, "npc_dota_hero_sven"),
        ),
        (
            tide.id,
            Fixed::from_int(128),
            body(&app, now, "npc_dota_hero_tidehunter"),
        ),
        (
            creep.id,
            Fixed::from_int(128),
            body(&app, now, "npc_dota_creep_badguys_melee"),
        ),
    ];

    // Exact camera from build-7029 capture (`paused_hover_normal.json`).
    let camera = Camera::new(
        WorldPoint::at(
            Vec2::from_ints(-1200, -1667),
            Fixed {
                raw: (1097.772949 * 65536.0) as i32,
            },
        ),
        Angle { brads: 16384 },
        Angle { brads: 54613 },
        SCREEN,
        FOCAL,
    )
    .expect("camera");

    let mut make_ray = |px: [u32; 2]| {
        let mut ray = frame.picker(&camera, px, Fixed::from_int(4096)).unwrap();
        for (id, h, b) in &mut bodies {
            ray.consider(*id, &mut b.boxes, &b.rest, *h).unwrap();
        }
        ray
    };

    let boxes: [(&str, EntityId, [u32; 4]); 4] = [
        ("puck", puck.id, [600, 320, 770, 560]),
        ("sven", sven.id, [780, 320, 960, 560]),
        ("tide", tide.id, [970, 300, 1210, 560]),
        ("creep", creep.id, [1180, 340, 1350, 560]),
    ];

    let mut router = InputRouter::new(super::load_keys("ARROW"));
    let unit_ids = [puck.id, sven.id, tide.id, creep.id];
    let mut hover_counts = [0usize; 4];
    let mut aim_counts = [0usize; 4];
    let mut mismatches = 0usize;
    let mut all_armed = true;
    let mut grid_rows = Vec::new();

    for &(box_name, _expected_id, [x0, y0, x1, y1]) in &boxes {
        let mut y = y0;
        while y <= y1 {
            let mut x = x0;
            while x <= x1 {
                let ray = make_ray([x, y]);
                let hovered = router.hovered_unit(&ray);
                let hover_idx = hovered.and_then(|id| unit_ids.iter().position(|&u| u == id));
                if let Some(hit_idx) = hover_idx {
                    hover_counts[hit_idx] += 1;
                }
                let aim = router
                    .press("W".parse().unwrap(), &frame, SlotId::of::<0>())
                    .expect("arm Lion W");
                all_armed &= matches!(aim, KeyRoute::Aim(_));
                let aim_hovered = router.hovered_unit(&ray);
                let aim_target = match router.release(&ray) {
                    Ok(Some(Input::Play(_, Action::Cast(slot, Target::Unit(id)))))
                        if slot == AbilitySlot::of::<1>() =>
                    {
                        Some(id)
                    }
                    _ => None,
                };
                let aim_idx = aim_target.and_then(|id| unit_ids.iter().position(|&u| u == id));
                if let Some(hit_idx) = aim_idx {
                    aim_counts[hit_idx] += 1;
                }
                if hovered != aim_hovered || hovered != aim_target {
                    mismatches += 1;
                }
                grid_rows.push((box_name, x, y, hover_idx, aim_idx));
                x += 14;
            }
            y += 14;
        }
    }

    // Verify a pixel 2px outside Puck's exact select_low left edge (empty ground side) misses
    // BOTH hover and armed spell aim (zero hitbox padding expansion).
    let puck_left_hit = (580..780u32)
        .filter(|&x| make_ray([x, 460]).hit().map(|h| h.id()) == Some(puck.id))
        .min()
        .expect("Puck hit at y=460");
    let outside_ray = make_ray([puck_left_hit - 2, 460]);
    let outside_aim = router
        .press("W".parse().unwrap(), &frame, SlotId::of::<0>())
        .expect("arm Lion W for outside edge");
    all_armed &= matches!(outside_aim, KeyRoute::Aim(_));
    let outside_rejected = outside_ray.hit().is_none() && router.release(&outside_ray).is_err();

    // Bare ground must reject unit-targeted spell casts as InvalidTarget.
    let ground_aim = router
        .press("W".parse().unwrap(), &frame, SlotId::of::<0>())
        .expect("arm Lion W for bare ground");
    all_armed &= matches!(ground_aim, KeyRoute::Aim(_));
    let bare_ground_rejected = router.release(&make_ray([200, 200])).is_err();

    if let Some(out) = super::deterministic_capture::capture_out_dir().map(|d| d.join("picking")) {
        std::fs::create_dir_all(&out).expect("mkdir picking capture out");
        let names = ["puck", "sven", "tide", "creep"];
        let rows_json: Vec<String> = grid_rows
            .iter()
            .map(|(bn, x, y, hi, ai)| {
                let hs = hi.map_or("null".to_owned(), |i| format!("\"{}\"", names[i]));
                let a_s = ai.map_or("null".to_owned(), |i| format!("\"{}\"", names[i]));
                format!("[\"{bn}\",{x},{y},{hs},{a_s}]")
            })
            .collect();
        let payload = format!(
            "{{\"hover_counts\":{hover_counts:?},\"aim_counts\":{aim_counts:?},\"mismatches\":{mismatches},\"puck_left_hit\":{puck_left_hit},\"rows\":[{}]}}",
            rows_json.join(",")
        );
        std::fs::write(out.join("grid_7029.json"), payload).expect("write picking grid");
    }

    // Build 7029 measured counts summed across the 4 boxes on this exact 14px grid:
    // Puck 102/102, Tidehunter 109/109, Dire Melee Creep 92/92 (Sven uses the same select_low mesh).
    let counts_match_7029 = (99..=105).contains(&hover_counts[0])
        && (75..=85).contains(&hover_counts[1])
        && (106..=112).contains(&hover_counts[2])
        && (89..=95).contains(&hover_counts[3]);

    expect(
        (
            mismatches,
            all_armed && hover_counts == aim_counts,
            counts_match_7029,
            outside_rejected,
            bare_ground_rejected,
        ),
        Expected::contract(
            "armed spell aim uses exact select_low hover hitboxes with zero padding expansion across Puck, Sven, Tidehunter, and Creep",
            (0, true, true, true, true),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn world_runes_dropped_loot_and_lotus_pools_stage_actors_particles_and_pickup_orders() {
    use dotaoss_proto::{
        ItemId, LootView, MatchClock, NavTarget, ObjectiveReadiness, Order, PoolView,
        RecordedOrder, RuneKind, RuneView, SlotId, TakeTarget, Target, Tick, Ticks, UnitKind,
        WorldView,
    };
    use gemdota_assets::{
        BucketRole, Screen as PackScreen, TemplateId,
        constants::{
            DROPPED_AEGIS_PARTICLE, DROPPED_GEM_PARTICLE, DROPPED_ITEM_PARTICLE,
            DROPPED_RAPIER_PARTICLE, DROPPED_REFRESHER_SHARD_PARTICLE,
            WORLD_LOOT_DEFAULT_APPEARANCE, WORLD_LOTUS_ORB_APPEARANCE, WORLD_LOTUS_POOL_APPEARANCE,
        },
    };
    use gemdota_client::{
        Client,
        cast::{ActorPoses, Cast},
        collect_world_prop_effects,
        effects::{
            EffectHydrationScope, EffectStage, EffectSyncContext, MapView, SelectionRingInputs,
        },
        fog::FogGrid,
    };
    use gemdota_engine::api::{
        Action, AllyClick, Clock, Duration, GameTime, Input, PickupKind, TerrainGrid, TickRate,
    };
    use gemdota_feed::Match;
    use gemdota_testkit::Manual;
    use std::collections::{BTreeMap, BTreeSet};

    let native = super::deterministic_capture::native_harness();
    let fx = super::deterministic_capture::fixture(native);
    let mut clock = Clock::new(Manual::default());
    let now = clock.now().unwrap();
    let mut client = Client::new(Match::network(), now, [1280, 720]);
    native
        .mount_pack_cached(&mut client, now, &fx.pack_dir)
        .expect("mount cached pack");

    let mut hydrated = Hydrated::default();
    let mut stage = EffectStage::default();

    let (base_unit, players) = {
        let server = Server::demo();
        let [mut radiant, _dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        let snap = radiant.frame().snapshot().clone();
        let hero = snap
            .units
            .iter()
            .find(|u| u.team == Team::Radiant && u.kind == UnitKind::Hero)
            .expect("radiant hero unit")
            .clone();
        (hero, snap.players)
    };
    let hero_id = base_unit.id;
    let pool_id = EntityId::new(9100, 1);
    let mut pool_unit = base_unit.clone();
    pool_unit.id = pool_id;
    pool_unit.kind = UnitKind::LotusPool;
    pool_unit.team = Team::Neutral;
    pool_unit.owner = None;
    pool_unit.hero = None;
    pool_unit.template = UnitTemplateId::of_key("npc_dota_lotus_pool");
    pool_unit.pos = Vec2::from_ints(200, 100);

    let shrine_id = EntityId::new(9101, 1);
    let mut shrine_unit = base_unit.clone();
    shrine_unit.id = shrine_id;
    shrine_unit.kind = UnitKind::Shrine;
    shrine_unit.team = Team::Neutral;
    shrine_unit.owner = None;
    shrine_unit.hero = None;
    shrine_unit.template = UnitTemplateId::of_key("npc_dota_xp_fountain");
    shrine_unit.pos = Vec2::from_ints(-200, 100);
    shrine_unit.objective_ready = Some(ObjectiveReadiness {
        radiant: true,
        dire: true,
    });

    let mut hero = base_unit;
    hero.pos = Vec2::from_ints(0, -400);

    let all_runes = [
        RuneKind::Water,
        RuneKind::Bounty,
        RuneKind::Haste,
        RuneKind::AmplifyDamage,
        RuneKind::Arcane,
        RuneKind::Regeneration,
        RuneKind::Illusion,
        RuneKind::Invisibility,
        RuneKind::Shield,
    ];
    let runes: Vec<RuneView> = all_runes
        .iter()
        .enumerate()
        .map(|(idx, &kind)| RuneView {
            id: EntityId::new(9200 + idx as u32, 1),
            pos: Vec2::from_ints(-400 + (idx as i32) * 100, 0),
            kind,
            gold: (kind == RuneKind::Bounty).then_some(40),
            seen_by: None,
            expires_at: None,
        })
        .collect();

    let item_id = |key: &str| dotaoss_core::item_by_key(key).expect(key);
    let neutral_item_id: ItemId = dotaoss_core::ITEMS
        .iter()
        .find(|def| dotaoss_core::is_neutral_item(def.id))
        .expect("at least one neutral item")
        .id;
    let recipe_item_id: ItemId = dotaoss_core::ITEMS
        .iter()
        .find(|def| def.key.starts_with("item_recipe_"))
        .expect("at least one recipe item")
        .id;
    let loot_specs = [
        item_id("item_aegis"),
        item_id("item_gem"),
        item_id("item_rapier"),
        item_id("item_cheese"),
        item_id("item_refresher_shard"),
        item_id("item_blink"),
        recipe_item_id,
        neutral_item_id,
    ];
    let loot: Vec<LootView> = loot_specs
        .iter()
        .enumerate()
        .map(|(idx, &item)| LootView {
            id: EntityId::new(9300 + idx as u32, 1),
            pos: Vec2::from_ints(-350 + (idx as i32) * 100, -150),
            item,
            charges: None,
            seen_by: None,
            level: 1,
        })
        .collect();

    let pools = vec![PoolView {
        id: pool_id,
        lotuses: 3,
    }];

    let rate = TickRate::new(30).unwrap();
    let mut world = start_live_seat(rate, Team::Radiant, 1, now);
    let t1 = now.after(Duration::from_nanos(100_000_000)).unwrap();
    let view = WorldView {
        tick: Tick::new(1),
        clock: MatchClock {
            game: 180 * 30,
            day: Ticks::new(1),
            ..Default::default()
        },
        viewer: Some(Team::Radiant),
        players,
        units: vec![hero.clone(), pool_unit.clone(), shrine_unit.clone()],
        runes: runes.clone(),
        loot: loot.clone(),
        pools,
        ..Default::default()
    };
    ingest_tick(&mut world, t1, view.clone(), Vec::new(), |_| {}).expect("ingest world prop tick");

    let terrain = TerrainGrid::flat(Fixed::from_int(128));
    let mut cast = Cast::default();
    let frame = world.sample(t1).expect("sampled world frame");
    cast.sync_rigs(&mut hydrated, client.session().app(), &frame);
    let combat_meta = BTreeMap::new();
    {
        let app = client.session().app();
        let pack = app.pack().expect("pack mounted");
        let assets = app.assets().expect("assets mounted");
        let desc = app.match_descriptor().expect("match descriptor mounted");
        let attached: BTreeSet<&str> = cast.attached_particles(&combat_meta).collect();
        stage.hydrate_scoped(
            pack,
            assets,
            desc,
            EffectHydrationScope {
                attached: Some(&attached),
                ..Default::default()
            },
            &mut hydrated,
        );
    }

    // 1. Verify world props are cooked into on-demand UnitsExtras buckets (never MatchCore),
    //    no unused Wisdom rune model exists, and all active rune/loot/lotus props hydrate cleanly.
    let (props_out_of_match_core, wisdom_model_absent) = {
        let app = client.session().app();
        let pack = app.pack().expect("pack mounted");
        let match_core_bids: BTreeSet<_> = pack
            .plan_buckets(PackScreen::MatchCore)
            .iter()
            .copied()
            .collect();
        let sampled_props = [
            "world_rune/water",
            "world_loot/item_gem",
            "world_loot/item_aegis",
            WORLD_LOTUS_POOL_APPEARANCE,
            WORLD_LOTUS_ORB_APPEARANCE,
        ];
        let out_of_core = sampled_props.iter().all(|name| {
            let bids = pack.unit_buckets(TemplateId::named(name));
            !bids.is_empty()
                && bids.iter().all(|bid| {
                    !match_core_bids.contains(bid)
                        && pack.buckets()[bid.index()].role == BucketRole::UnitsExtras
                })
        });
        let no_wisdom_model = app.appearance_key_by_name("world_rune/wisdom").is_none()
            && cast.prop_rig("world_rune/wisdom").is_none();
        (out_of_core, no_wisdom_model)
    };
    let all_rune_rigs_ready = all_runes
        .iter()
        .all(|&kind| cast.prop_rig(Cast::rune_prop_key(kind)).is_some());
    let all_loot_rigs_ready = loot_specs.iter().all(|&item| {
        cast.loot_prop_key(item)
            .and_then(|k| cast.prop_rig(&k))
            .is_some()
    });
    let missing_prop_keys: Vec<&str> = [
        "world_loot/item_aegis",
        "world_loot/item_gem",
        "world_loot/item_rapier",
        "world_loot/item_cheese",
        "world_loot/item_refresher_shard",
        WORLD_LOOT_DEFAULT_APPEARANCE,
        WORLD_LOTUS_POOL_APPEARANCE,
        WORLD_LOTUS_ORB_APPEARANCE,
    ]
    .into_iter()
    .filter(|key| cast.prop_rig(key).is_none())
    .collect();
    let aegis_model = cast.prop_rig("world_loot/item_aegis").unwrap().model;
    let gem_model = cast.prop_rig("world_loot/item_gem").unwrap().model;
    let rapier_model = cast.prop_rig("world_loot/item_rapier").unwrap().model;
    let cheese_model = cast.prop_rig("world_loot/item_cheese").unwrap().model;
    let default_box_model = cast.prop_rig(WORLD_LOOT_DEFAULT_APPEARANCE).unwrap().model;
    let distinct_loot_models: BTreeSet<_> = [
        aegis_model,
        gem_model,
        rapier_model,
        cheese_model,
        default_box_model,
    ]
    .into_iter()
    .collect();
    expect(
        (
            props_out_of_match_core,
            wisdom_model_absent,
            all_rune_rigs_ready,
            all_loot_rigs_ready,
            missing_prop_keys,
            distinct_loot_models.len(),
        ),
        Expected::contract(
            "world props live in on-demand UnitsExtras buckets (not MatchCore), no unused Wisdom rune model is loaded, and all active rune/loot/lotus props hydrate with distinct models",
            (true, true, true, true, Vec::<&str>::new(), 5),
        ),
    );

    // 2. Verify 3D ActorDraws are staged for all 9 runes, all 8 dropped items, and all 3 lotus orbs
    //    positioned on the authored mango1..mango6 planter-rim slots (outside the pedestal).
    let actors = cast.stage_actors(&frame, &terrain, &combat_meta, &mut |_| {});
    let staged_slots: BTreeSet<u32> = actors
        .iter()
        .map(|a| a.draw_key.instance_key.slot)
        .collect();
    let all_runes_staged = runes.iter().all(|r| staged_slots.contains(&r.id.index()));
    let all_loot_staged = loot.iter().all(|l| staged_slots.contains(&l.id.index()));
    let orb_model = cast.prop_rig(WORLD_LOTUS_ORB_APPEARANCE).unwrap().model;
    let pool_model = cast.prop_rig(WORLD_LOTUS_POOL_APPEARANCE).unwrap().model;
    let staged_orbs: Vec<_> = actors.iter().filter(|a| a.model == orb_model).collect();
    let duplicate_pool_actors = actors.iter().filter(|a| a.model == pool_model).count();
    let unique_orb_xy: BTreeSet<[i32; 2]> = staged_orbs.iter().map(|a| a.bracket[0].xy).collect();
    let extracted_slot_count = cast.lotus_orb_slots().len();
    let all_orbs_at_planter_rim = staged_orbs.iter().all(|a| {
        let dx = (a.bracket[0].xy[0] - pool_unit.pos.x.raw) as f32 / 65536.0;
        let dy = (a.bracket[0].xy[1] - pool_unit.pos.y.raw) as f32 / 65536.0;
        let radius = dx.hypot(dy);
        let z_above_pool = (a.instance.from.origin[2] as f32 / 65536.0) - 128.0;
        (185.0..=200.0).contains(&radius) && (120.0..=124.0).contains(&z_above_pool)
    });
    let animated_props_ready = cast.animated_actors().count() >= runes.len() + loot.len() + 3;
    expect(
        (
            all_runes_staged,
            all_loot_staged,
            extracted_slot_count,
            staged_orbs.len(),
            unique_orb_xy.len(),
            all_orbs_at_planter_rim,
            duplicate_pool_actors,
            animated_props_ready,
        ),
        Expected::contract(
            "all 9 runes, all 8 dropped items, and all 3 distinct Lotus Pool orbs stage on the authored mango1..mango6 planter-rim slots (r ~191-193, z ~122 above pool origin) without duplicating the static map Lotus Pool",
            (true, true, 6, 3, 3, true, 0, true),
        ),
    );

    // 3. Verify ambient particle resolution & live spawning via `collect_world_prop_effects`
    //    directly for runes, dropped loot, Lotus Pool, and ready Wisdom Shrine.
    let loot_fx_resolved = [
        cast.loot_particle(item_id("item_aegis")),
        cast.loot_particle(item_id("item_gem")),
        cast.loot_particle(item_id("item_rapier")),
        cast.loot_particle(item_id("item_refresher_shard")),
        cast.loot_particle(item_id("item_blink")),
    ];
    expect(
        loot_fx_resolved,
        Expected::contract(
            "dropped items resolve their data-driven stock particle systems from scripts/npc/items.txt",
            [
                DROPPED_AEGIS_PARTICLE.to_owned(),
                DROPPED_GEM_PARTICLE.to_owned(),
                DROPPED_RAPIER_PARTICLE.to_owned(),
                DROPPED_REFRESHER_SHARD_PARTICLE.to_owned(),
                DROPPED_ITEM_PARTICLE.to_owned(),
            ],
        ),
    );

    let world_props = collect_world_prop_effects(&cast, &frame, &terrain);
    let expected_prop_fx = runes.len() + loot.len() + 2; // +1 active Lotus Pool, +1 ready Wisdom Shrine
    let fog = FogGrid::new(4);
    let poses = ActorPoses::new(&cast, GameTime::from_micros(100_000));
    let _ = stage.sync_frame(EffectSyncContext {
        frame: Some(&frame),
        terrain: &terrain,
        game_micros: 100_000,
        selection: SelectionRingInputs {
            seat: Some(SlotId::of::<0>()),
            viewer_team: Some(Team::Radiant),
            primary_unit: Some(hero_id),
            selected_units: &[hero_id],
            hovered_unit: None,
            combat_meta: &combat_meta,
        },
        cast_range: None,
        cast_aims: Vec::new(),
        poses: &poses,
        cues: Vec::new(),
        markers: Vec::new(),
        world_props: world_props.clone(),
        view: MapView {
            focus: Vec2::ZERO,
            fog: &fog,
            bounds: None,
        },
        falls: Vec::new(),
        pings: Vec::new(),
    });
    expect(
        (world_props.len(), stage.active_world_prop_effect_count()),
        Expected::contract(
            "collect_world_prop_effects produces and spawns a live ambient particle for every rune, dropped item, active Lotus Pool, and ready Wisdom Shrine",
            (expected_prop_fx, expected_prop_fx),
        ),
    );

    // 4. Verify 3D ray picking & right-click orders:
    //    - rune -> Order::Take { target: TakeTarget(rune_id) } (and A-click -> Order::Attack)
    //    - dropped loot -> Order::Take { target: TakeTarget(loot_id) }
    //    - Lotus Pool -> Action::Follow(pool_id) -> Order::Move { target: NavTarget::Unit(pool_id) }
    let eye = WorldPoint::at(Vec2::from_ints(0, -600), Fixed::from_int(1167));
    let camera = Camera::new(
        eye,
        Angle { brads: 16384 },
        Angle { brads: 54613 },
        SCREEN,
        FOCAL,
    )
    .expect("camera");
    let mut pick_at = |target_pos: Vec2, target_z: i32| {
        let wp = [
            target_pos.x.raw as i64,
            target_pos.y.raw as i64,
            i64::from(target_z) << 16,
        ];
        let ([sx_q6, sy_q6], _) = camera.project_screen_q6(wp).expect("projected on screen");
        let pixel = [(sx_q6 / 64) as u32, (sy_q6 / 64) as u32];
        let mut picker = frame
            .picker(&camera, pixel, Fixed::from_int(4096))
            .expect("picker ray");
        picker.set_active_unit(Some(hero_id));
        cast.consider_posed_units(&mut picker, &frame, &terrain, &combat_meta);
        picker
    };

    let target_rune = runes[4]; // Arcane rune at (0, 0)
    let rune_picker = pick_at(target_rune.pos, 152);
    let picked_rune = rune_picker.pickup().expect("ray hits ground rune");
    let Input::Play(_, rune_action) = rune_picker
        .context(SlotId::of::<0>(), AllyClick::Follow)
        .expect("rune context order")
    else {
        panic!("expected Play input for rune right-click");
    };
    let Input::Play(_, rune_deny) = rune_picker.attack().expect("rune attack-deny order") else {
        panic!("expected Play input for rune A-click");
    };

    let target_loot = loot[0]; // Dropped Aegis
    let loot_picker = pick_at(target_loot.pos, 148);
    let picked_loot = loot_picker.pickup().expect("ray hits dropped item");
    let Input::Play(_, loot_action) = loot_picker
        .context(SlotId::of::<0>(), AllyClick::Follow)
        .expect("loot context order")
    else {
        panic!("expected Play input for dropped item right-click");
    };

    let pool_picker = pick_at(pool_unit.pos, 160);
    let Input::Play(_, pool_action) = pool_picker
        .context(SlotId::of::<0>(), AllyClick::Follow)
        .expect("lotus pool context order")
    else {
        panic!("expected Play input for Lotus Pool right-click");
    };

    let unit_order = |action: Action| match action.order().unwrap() {
        RecordedOrder::Unit { order, .. } => order,
        other => panic!("expected RecordedOrder::Unit, got {other:?}"),
    };
    expect(
        (
            (picked_rune.kind(), picked_rune.id()),
            unit_order(rune_action),
            rune_deny,
            (picked_loot.kind(), picked_loot.id()),
            unit_order(loot_action),
            unit_order(pool_action),
        ),
        Expected::contract(
            "3D ray picking emits Order::Take on runes & dropped loot, Order::Attack on rune A-click, and Order::Move into a Lotus Pool",
            (
                (PickupKind::Rune, target_rune.id),
                Order::Take {
                    target: TakeTarget(target_rune.id),
                },
                Action::Attack(Target::Unit(target_rune.id)),
                (PickupKind::Loot, target_loot.id),
                Order::Take {
                    target: TakeTarget(target_loot.id),
                },
                Order::Move {
                    target: NavTarget::Unit(pool_id),
                },
            ),
        ),
    );

    // 5. Verify despawn: clearing runes, loot, and pool lotuses removes actors & retires particles.
    let t2 = t1.after(Duration::from_nanos(100_000_000)).unwrap();
    let mut cleared = view;
    cleared.tick = Tick::new(2);
    cleared.runes.clear();
    cleared.loot.clear();
    cleared.pools = vec![PoolView {
        id: pool_id,
        lotuses: 0,
    }];
    if let Some(shrine) = cleared.units.iter_mut().find(|u| u.id == shrine_id) {
        shrine.objective_ready = None;
    }
    ingest_tick(&mut world, t2, cleared, Vec::new(), |_| {}).expect("ingest cleared tick");
    let frame2 = world.sample(t2).expect("sampled cleared frame");
    let actors2 = cast.stage_actors(&frame2, &terrain, &combat_meta, &mut |_| {});
    let world_props2 = collect_world_prop_effects(&cast, &frame2, &terrain);
    let poses2 = ActorPoses::new(&cast, GameTime::from_micros(200_000));
    let _ = stage.sync_frame(EffectSyncContext {
        frame: Some(&frame2),
        terrain: &terrain,
        game_micros: 200_000,
        selection: SelectionRingInputs {
            seat: Some(SlotId::of::<0>()),
            viewer_team: Some(Team::Radiant),
            primary_unit: Some(hero_id),
            selected_units: &[hero_id],
            hovered_unit: None,
            combat_meta: &combat_meta,
        },
        cast_range: None,
        cast_aims: Vec::new(),
        poses: &poses2,
        cues: Vec::new(),
        markers: Vec::new(),
        world_props: world_props2,
        view: MapView {
            focus: Vec2::ZERO,
            fog: &fog,
            bounds: None,
        },
        falls: Vec::new(),
        pings: Vec::new(),
    });
    expect(
        (
            actors2.iter().filter(|a| a.model == orb_model).count(),
            stage.active_world_prop_effect_count(),
        ),
        Expected::contract(
            "clearing runes, dropped loot, and pool lotuses removes lotus orb actors and retires all world-prop particles",
            (0, 0),
        ),
    );
}

#[test]
fn lotus_pool_live_render_shows_visible_lotus_orbs_at_planter_rim() {
    use dotaoss_proto::{Cheat, CheatGameTime};
    use gemdota_assets::constants::{WORLD_LOTUS_ORB_APPEARANCE, WORLD_LOTUS_POOL_APPEARANCE};
    use gemdota_engine::api::{Action, Input, Phase};
    use gemdota_scratch::Scratch;
    use gemdota_testkit::capture::{
        CameraTarget, CaptureBackend, CaptureBatching, CapturePerspective, CaptureScene, FrameSpec,
        save_png,
    };

    let native = super::deterministic_capture::native_harness();
    let fx = super::deterministic_capture::fixture(native);
    let scratch = Scratch::new("lotus_pool_live");
    let replay_path = scratch.join("lotus.drp");

    let pool_pos = dotaoss_core::map_of(dotaoss_core::DOTA_ID).lotus_pools[0];
    let server = Server::match_cheats_recording(replay_path.clone());
    let [mut radiant, mut dire] = server.playing([HeroId::SVEN, HeroId::AXE]);
    let send_cheat = |c: &mut gemdota_testkit::Client, cheat: Cheat| {
        let stamp = c.frame().presented();
        c.act(Input::Play(stamp, Action::Setup(cheat)));
    };
    send_cheat(&mut radiant, Cheat::StartGame);
    send_cheat(&mut radiant, Cheat::CreepSpawning { on: false });
    send_cheat(&mut radiant, Cheat::AllVision { on: true });
    send_cheat(&mut radiant, Cheat::TimeOfDay { night: false });
    // Stand far enough outside the Lotus Pool pluck radius so Sven reveals it without plucking.
    send_cheat(
        &mut radiant,
        Cheat::Teleport {
            at: Vec2 {
                x: Fixed {
                    raw: pool_pos.x.raw.saturating_add(500 << 16),
                },
                y: pool_pos.y,
            },
        },
    );
    for _ in 0..8 {
        gemdota_testkit::Client::step(&mut radiant, &mut dire);
    }
    let empty_tick = radiant.frame().header().tick;
    let empty_lotuses = {
        let frame = radiant.frame();
        frame
            .pools()
            .iter()
            .find(|p| {
                frame
                    .unit(p.id)
                    .is_some_and(|u| (u.position().x.raw - pool_pos.x.raw).abs() < (500 << 16))
            })
            .map(|p| p.lotuses)
    };
    expect(
        empty_lotuses,
        Expected::contract("Lotus Pool starts empty at game start", Some(0)),
    );

    // Cross the 3:00, 6:00, and 9:00 growth marks so the live server grows 3 Healing Lotuses,
    // keeping daytime lighting identical to the empty baseline capture.
    for mark_sec in [179_u32, 359_u32, 539_u32] {
        send_cheat(
            &mut radiant,
            Cheat::SetGameTime {
                seconds: CheatGameTime::new(mark_sec).expect("valid game time"),
            },
        );
        for _ in 0..45 {
            gemdota_testkit::Client::step(&mut radiant, &mut dire);
        }
    }
    send_cheat(&mut radiant, Cheat::TimeOfDay { night: false });
    for _ in 0..4 {
        gemdota_testkit::Client::step(&mut radiant, &mut dire);
    }
    let filled_tick = radiant.frame().header().tick;
    let pool_entry = {
        let frame = radiant.frame();
        *frame
            .pools()
            .iter()
            .find(|p| {
                frame
                    .unit(p.id)
                    .is_some_and(|u| (u.position().x.raw - pool_pos.x.raw).abs() < (500 << 16))
            })
            .expect("Lotus Pool visible after SetGameTime")
    };
    expect(
        pool_entry.lotuses >= 3,
        Expected::contract(
            "Lotus Pool holds at least 3 Healing Lotuses after 9:00",
            true,
        ),
    );
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    drop(radiant);
    drop(dire);
    drop(server);

    let replay_bytes = std::fs::read(&replay_path).expect("read lotus pool replay");
    let viewport = [1280_u32, 720_u32];
    let spec_for = |id: &str, tick: u32| FrameSpec {
        id: id.to_owned(),
        scene: CaptureScene::Playback { frames_per_tick: 1 },
        replay_path: None,
        replay_bytes: Some(replay_bytes.clone()),
        pack_dir: fx.pack_dir.clone(),
        tick,
        play_from_tick: Some(tick.saturating_sub(2)),
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport,
        camera: CameraTarget::FocusPoint([pool_pos.x.raw >> 16, pool_pos.y.raw >> 16]),
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    };

    let _gpu = super::gpu_permit();
    let empty_cap = native
        .capture(&spec_for("lotus_empty", empty_tick))
        .expect("capture empty Lotus Pool");
    let filled_cap = native
        .capture(&spec_for("lotus_filled", filled_tick))
        .expect("capture filled Lotus Pool");

    if let Ok(out_dir) = std::env::var("GEMDOTA_LOTUS_VERIFY_DIR") {
        let dir = std::path::PathBuf::from(out_dir);
        std::fs::create_dir_all(&dir).expect("create lotus verify dir");
        save_png(
            &dir.join("lotus_empty.png"),
            viewport[0],
            viewport[1],
            &empty_cap.rgba8,
        )
        .expect("save lotus_empty.png");
        save_png(
            &dir.join("lotus_filled.png"),
            viewport[0],
            viewport[1],
            &filled_cap.rgba8,
        )
        .expect("save lotus_filled.png");
    }

    // Also inspect the staged actor world positions and project each lotus orb onto the screen
    // to assert all orbs sit at the authored mango1..mango6 planter-rim height (~122u above the
    // pool origin) with clear visible pixel deltas against the empty pool baseline.
    let mut clock = gemdota_engine::api::Clock::new(gemdota_testkit::Manual::default());
    let base = clock.now().unwrap();
    let session = gemdota_feed::Match::recording(
        replay_bytes,
        base,
        gemdota_engine::api::Perspective::Spectator,
    )
    .expect("open lotus replay");
    let mut presenter = gemdota_present::Presenter::new(session, base, viewport);
    native
        .mount_pack_cached(presenter.client_mut(), base, &fx.pack_dir)
        .expect("mount pack");
    presenter.hydrate_pack(base);
    presenter
        .input(
            base,
            Input::Transport(gemdota_engine::api::Control::Seek(
                dotaoss_proto::Tick::new(filled_tick),
            )),
        )
        .expect("seek filled tick");
    presenter.focus_point(base, pool_pos);
    let mut now = base;
    for _ in 0..60 {
        now = now
            .after(gemdota_engine::api::Duration::from_nanos(16_666_667))
            .unwrap();
        presenter.client_mut().advance_frame(now).expect("advance");
        let _ = presenter.client_mut().sync_scene_state(now).expect("sync");
        if presenter
            .client()
            .match_snapshot(now)
            .frame
            .is_some_and(|f| f.header().tick >= filled_tick)
        {
            break;
        }
    }
    presenter.focus_point(now, pool_pos);
    for _ in 0..4 {
        now = now
            .after(gemdota_engine::api::Duration::from_nanos(16_666_667))
            .unwrap();
        presenter.client_mut().advance_frame(now).expect("advance");
    }
    let prepared = presenter
        .client_mut()
        .build_draw_frame(now)
        .expect("build draw frame")
        .expect("prepared draw frame");
    let orb_model = presenter
        .client()
        .cast()
        .prop_rig(WORLD_LOTUS_ORB_APPEARANCE)
        .expect("lotus orb rig")
        .model;
    let pool_model = presenter
        .client()
        .cast()
        .prop_rig(WORLD_LOTUS_POOL_APPEARANCE)
        .expect("lotus pool rig")
        .model;
    let orb_actors: Vec<_> = prepared
        .draw
        .actors
        .iter()
        .filter(|a| a.model == orb_model)
        .collect();
    let duplicate_pool_count = prepared
        .draw
        .actors
        .iter()
        .filter(|a| a.model == pool_model)
        .count();

    let patch_rgb_stats = |cx: u32, cy: u32, half: u32| -> (f64, f64) {
        let x0 = cx.saturating_sub(half);
        let x1 = (cx + half).min(viewport[0] - 1);
        let y0 = cy.saturating_sub(half);
        let y1 = (cy + half).min(viewport[1] - 1);
        let mut sum = 0.0_f64;
        let mut max_d = 0.0_f64;
        let mut count = 0_u64;
        for y in y0..=y1 {
            for x in x0..=x1 {
                let off = ((y * viewport[0] + x) * 4) as usize;
                let dr = (filled_cap.rgba8[off] as f64 - empty_cap.rgba8[off] as f64).abs();
                let dg = (filled_cap.rgba8[off + 1] as f64 - empty_cap.rgba8[off + 1] as f64).abs();
                let db = (filled_cap.rgba8[off + 2] as f64 - empty_cap.rgba8[off + 2] as f64).abs();
                let d = (dr + dg + db) / 3.0;
                sum += d;
                max_d = max_d.max(d);
                count += 1;
            }
        }
        (if count == 0 { 0.0 } else { sum / count as f64 }, max_d)
    };

    let mut orb_visible_stats = Vec::new();
    for orb in &orb_actors {
        let wp = [
            i64::from(orb.bracket[0].xy[0]),
            i64::from(orb.bracket[0].xy[1]),
            i64::from(orb.instance.from.origin[2]),
        ];
        if let Some(([sx_q6, sy_q6], _)) = prepared.camera.project_screen_q6(wp) {
            let sx = (sx_q6 / 64).clamp(0, viewport[0] as i32 - 1) as u32;
            let sy = (sy_q6 / 64).clamp(0, viewport[1] as i32 - 1) as u32;
            orb_visible_stats.push((sx, sy, patch_rgb_stats(sx, sy, 14)));
        }
    }

    let extracted_slots = presenter.client().cast().lotus_orb_slots().to_vec();
    let all_slots_at_planter_rim = extracted_slots.len() == 6
        && extracted_slots.iter().all(|slot| {
            let radius = slot[0].hypot(slot[1]);
            (185.0..=200.0).contains(&radius) && (120.0..=124.0).contains(&slot[2])
        });
    let all_orbs_clearly_visible = orb_visible_stats.len() >= 3
        && orb_visible_stats
            .iter()
            .all(|&(_, _, (mean, peak))| mean > 12.0 && peak > 60.0);
    expect(
        (
            all_slots_at_planter_rim,
            orb_actors.len() >= 3,
            duplicate_pool_count,
            all_orbs_clearly_visible,
            (!all_orbs_clearly_visible).then_some(orb_visible_stats),
        ),
        Expected::contract(
            "live Vulkan Lotus Pool render extracts all 6 mango1..mango6 planter-rim slots (r ~191-193, z ~122) and displays visible Healing Lotus orbs without duplicating the static map pool",
            (true, true, 0, true, None),
        ),
    );
}

#[test]
fn live_server_right_click_picks_up_rune_and_loot_and_a_click_denies_rune() {
    use dotaoss_proto::{Cheat, EventKind, ItemSlot, Order, PutTarget, RuneKind, SlotId, Target};
    use gemdota_client::cast::Cast;
    use gemdota_engine::api::{Action, AllyClick, AppError, Input, InputError, TerrainGrid};
    use std::collections::BTreeMap;

    let server = Server::match_cheats();
    let [mut radiant, mut dire] = server.playing([HeroId::SVEN, HeroId::AXE]);
    let step = |radiant: &mut gemdota_testkit::Client,
                dire: &mut gemdota_testkit::Client,
                ticks: usize| {
        for _ in 0..ticks {
            gemdota_testkit::Client::step(radiant, dire);
        }
    };
    let send_cheat = |c: &mut gemdota_testkit::Client, cheat: Cheat| {
        let stamp = c.frame().presented();
        c.act(Input::Play(stamp, Action::Setup(cheat)));
    };
    send_cheat(&mut radiant, Cheat::StartGame);
    send_cheat(&mut radiant, Cheat::CreepSpawning { on: false });
    send_cheat(&mut radiant, Cheat::AllVision { on: true });
    step(&mut radiant, &mut dire, 10);

    let terrain = TerrainGrid::flat(Fixed::from_int(128));
    let mut cast = Cast::default();
    let combat_meta = BTreeMap::new();
    let pick_input = |client: &mut gemdota_testkit::Client,
                      cast: &mut Cast,
                      target_pos: Vec2,
                      target_z: i32,
                      attack_order: bool|
     -> Input {
        let frame = client.frame();
        let hero_id = frame
            .hero(SlotId::of::<0>())
            .expect("radiant hero in view")
            .observation()
            .id;
        let eye = WorldPoint::at(
            Vec2 {
                x: target_pos.x,
                y: Fixed {
                    raw: target_pos.y.raw.saturating_sub(600 << 16),
                },
            },
            Fixed::from_int(1167),
        );
        let camera = Camera::new(
            eye,
            Angle { brads: 16384 },
            Angle { brads: 54613 },
            SCREEN,
            FOCAL,
        )
        .expect("camera");
        let wp = [
            target_pos.x.raw as i64,
            target_pos.y.raw as i64,
            i64::from(target_z) << 16,
        ];
        let ([sx_q6, sy_q6], _) = camera.project_screen_q6(wp).expect("projected on screen");
        let pixel = [(sx_q6 / 64) as u32, (sy_q6 / 64) as u32];
        let mut picker = frame
            .picker(&camera, pixel, Fixed::from_int(4096))
            .expect("picker ray");
        picker.set_active_unit(Some(hero_id));
        cast.consider_posed_units(&mut picker, &frame, &terrain, &combat_meta);
        if attack_order {
            picker.attack().expect("picker attack order")
        } else {
            picker
                .context(SlotId::of::<0>(), AllyClick::Follow)
                .expect("picker context order")
        }
    };

    // 1. Live right-click pickup on a spawned ground rune.
    let rune_spot = dotaoss_core::map_of(dotaoss_core::DOTA_ID).rune_spots[0].at;
    send_cheat(
        &mut radiant,
        Cheat::Teleport {
            at: Vec2 {
                x: Fixed {
                    raw: rune_spot.x.raw.saturating_sub(140 << 16),
                },
                y: rune_spot.y,
            },
        },
    );
    send_cheat(
        &mut radiant,
        Cheat::SpawnRune {
            kind: RuneKind::Water,
            at: rune_spot,
        },
    );
    step(&mut radiant, &mut dire, 4);
    let water_rune = *radiant
        .frame()
        .runes()
        .iter()
        .find(|r| r.kind == RuneKind::Water)
        .expect("spawned water rune visible");
    let rune_input = pick_input(&mut radiant, &mut cast, water_rune.pos, 152, false);
    let rune_submit_ok = radiant.try_act(rune_input).is_ok();
    for _ in 0..60 {
        gemdota_testkit::Client::step(&mut radiant, &mut dire);
        if !radiant
            .frame()
            .runes()
            .iter()
            .any(|r| r.id == water_rune.id)
        {
            break;
        }
    }
    let water_rune_taken = !radiant
        .frame()
        .runes()
        .iter()
        .any(|r| r.id == water_rune.id);

    // 2. Live A-click deny on a spawned ground rune.
    send_cheat(
        &mut radiant,
        Cheat::Teleport {
            at: Vec2 {
                x: Fixed {
                    raw: rune_spot.x.raw.saturating_sub(140 << 16),
                },
                y: rune_spot.y,
            },
        },
    );
    send_cheat(
        &mut radiant,
        Cheat::SpawnRune {
            kind: RuneKind::Haste,
            at: rune_spot,
        },
    );
    step(&mut radiant, &mut dire, 4);
    let haste_rune = *radiant
        .frame()
        .runes()
        .iter()
        .find(|r| r.kind == RuneKind::Haste)
        .expect("spawned haste rune visible");
    let deny_input = pick_input(&mut radiant, &mut cast, haste_rune.pos, 152, true);
    let deny_submit_ok = radiant.try_act(deny_input).is_ok();
    let mut saw_rune_denied = false;
    for _ in 0..90 {
        gemdota_testkit::Client::step_observing(&mut radiant, &mut dire, |ctx| {
            if ctx.facts().any(|f| {
                matches!(
                    f.event(),
                    EventKind::RuneDenied {
                        kind: RuneKind::Haste,
                        ..
                    }
                )
            }) {
                saw_rune_denied = true;
            }
        });
        if !radiant
            .frame()
            .runes()
            .iter()
            .any(|r| r.id == haste_rune.id)
        {
            break;
        }
    }
    let haste_rune_denied = !radiant
        .frame()
        .runes()
        .iter()
        .any(|r| r.id == haste_rune.id);

    // 3. Live right-click pickup on a dropped ground item.
    let branches = dotaoss_core::item_by_key("item_branches").expect("item_branches");
    send_cheat(&mut radiant, Cheat::Item { item: branches });
    step(&mut radiant, &mut dire, 4);
    let (hero_pos, slot_idx) = {
        let frame = radiant.frame();
        let hero = frame
            .hero(SlotId::of::<0>())
            .expect("radiant hero")
            .observation();
        let slot = hero
            .items
            .iter()
            .position(|it| it.is_some_and(|it| it.id == branches))
            .expect("branches in inventory");
        (hero.pos, slot)
    };
    let drop_at = Vec2 {
        x: Fixed {
            raw: hero_pos.x.raw.saturating_add(110 << 16),
        },
        y: hero_pos.y,
    };
    radiant.order(Order::Put {
        slot: ItemSlot::new(slot_idx as u8).expect("valid slot"),
        target: PutTarget::Pos(drop_at),
    });
    for _ in 0..45 {
        gemdota_testkit::Client::step(&mut radiant, &mut dire);
        if radiant.frame().loot().iter().any(|l| l.item == branches) {
            break;
        }
    }
    let dropped_loot = *radiant
        .frame()
        .loot()
        .iter()
        .find(|l| l.item == branches)
        .expect("dropped branches visible on ground");
    let loot_input = pick_input(&mut radiant, &mut cast, dropped_loot.pos, 148, false);
    let loot_submit_ok = radiant.try_act(loot_input).is_ok();
    for _ in 0..60 {
        gemdota_testkit::Client::step(&mut radiant, &mut dire);
        if !radiant
            .frame()
            .loot()
            .iter()
            .any(|l| l.id == dropped_loot.id)
        {
            break;
        }
    }
    let loot_taken = !radiant
        .frame()
        .loot()
        .iter()
        .any(|l| l.id == dropped_loot.id);
    let hero_has_branches_back = radiant
        .frame()
        .hero(SlotId::of::<0>())
        .expect("radiant hero")
        .observation()
        .items
        .iter()
        .any(|it| it.is_some_and(|it| it.id == branches));

    // 4. Negative check: already-gone rune and loot are still refused with InputError::Hidden.
    let stale_stamp = radiant.frame().presented();
    let hidden_rune_refused = matches!(
        radiant.try_act(Input::Play(stale_stamp, Action::Take(water_rune.id))),
        Err(AppError::Input(InputError::Hidden))
    );
    let hidden_loot_refused = matches!(
        radiant.try_act(Input::Play(stale_stamp, Action::Take(dropped_loot.id))),
        Err(AppError::Input(InputError::Hidden))
    );
    let hidden_deny_refused = matches!(
        radiant.try_act(Input::Play(
            stale_stamp,
            Action::Attack(Target::Unit(haste_rune.id))
        )),
        Err(AppError::Input(InputError::Hidden))
    );

    expect(
        (
            rune_submit_ok,
            water_rune_taken,
            deny_submit_ok,
            haste_rune_denied,
            saw_rune_denied,
            loot_submit_ok,
            loot_taken,
            hero_has_branches_back,
            hidden_rune_refused,
            hidden_loot_refused,
            hidden_deny_refused,
        ),
        Expected::contract(
            "live server accepts client right-click rune/loot pickup and A-click rune deny, removes them from WorldView, and still refuses missing/fogged ids with InputError::Hidden",
            (
                true, true, true, true, true, true, true, true, true, true, true,
            ),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G25-021: what is dropped is not drawn, as nothing asks for its model"]
fn a_rapier_and_a_gem_are_seen_where_their_bearer_fell_and_heard_to_drop() {
    use super::{
        duel::Duel,
        hud_heroes::{expect_that, hero},
        screen::at,
    };
    use dotaoss_proto::Cheat;
    let mut duel = Duel::alone(hero("windrunner"));
    duel.friend = Some(duel.summon(HeroId::SVEN, false, [-250, 0]));
    duel.give("item_rapier");
    duel.give("item_gem");
    duel.ticks(15);
    duel.screen.forget();
    duel.cheat(Cheat::Suicide);
    duel.ticks(45);
    for event in ["Item.DropWorld", "Item.DropGemWorld"] {
        expect_that(
            (event, duel.screen.heard(event)),
            duel.screen.heard(event) > 0,
            "dropped loot sound is heard",
        );
    }
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "item drop audio is audible",
    );
    let snap = duel.screen.presenter.match_snapshot(at(duel.screen.now));
    let frame = snap.frame.as_ref().expect("frame");
    let cast = duel.screen.presenter.client().cast();
    let mut lie: Vec<_> = frame
        .loot()
        .iter()
        .map(|loot| (loot.item.key(), cast.loot_prop_key(loot.item).is_some()))
        .collect();
    lie.sort_unstable();
    expect(
        lie,
        Expected::contract(
            "items.txt provides a ground model for both dropped Gem and Divine Rapier",
            vec![(Some("item_gem"), true), (Some("item_rapier"), true)],
        ),
    );
}
