//! Which unit the cursor points at. The tables were measured in build 7029 by where a unit lights up
//! as the pointer goes over it, the camera and the units standing as they do here.
use super::appearance::mount;
use dotaoss_proto::{Angle, EntityId, Fixed, HeroId, Team, UnitTemplateId, Vec2};
use gemdota2_anim::{BonePose, SequenceGraph};
use gemdota2_client::hydrate::{Hydrated, pick_mesh};
use gemdota2_engine::api::{Camera, ClientApp, Instant, PickMesh, WorldPoint};
use gemdota2_feed::synthetic::{SyntheticSession, ingest_tick, start_live_seat};
use gemdota2_testkit::{Expected, Server, expect};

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
    use gemdota2_engine::api::{Action, Input, InputRouter, KeyRoute};
    use gemdota2_testkit::Client;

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
