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

/// Live Dota 7029 proof: when an enemy hero stands directly behind an allied tower/hero along
/// the camera ray, normal hover selects the foreground ally while aiming an enemy-targeted spell
/// pierces through the invalid foreground unit to highlight and cast on the valid enemy behind it.
#[test]
fn unit_targeted_spell_aim_pierces_foreground_invalid_units_and_keeps_near_edge_reliability() {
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
    let mut sven_unit = view
        .units
        .iter()
        .find(|u| u.hero == Some(HeroId::SVEN))
        .expect("sven")
        .clone();
    // Place an allied melee creep directly in front of enemy Sven along the south-looking ray,
    // plus small hero Puck to the left for near-edge spell-aim reliability testing.
    let mut ally_blocker = lion_unit.clone();
    ally_blocker.id = EntityId::new(950, 1);
    ally_blocker.hero = None;
    ally_blocker.owner = None;
    ally_blocker.kind = dotaoss_proto::UnitKind::CreepMelee;
    ally_blocker.team = Team::Radiant;
    ally_blocker.template = UnitTemplateId::of_key("npc_dota_creep_goodguys_melee");
    ally_blocker.pos = Vec2::from_ints(-3840, -3520);
    ally_blocker.facing = Angle { brads: 0 };

    sven_unit.pos = Vec2::from_ints(-3900, -3460);
    sven_unit.facing = Angle { brads: 0 };

    let mut puck_unit = sven_unit.clone();
    puck_unit.id = EntityId::new(951, 1);
    puck_unit.hero = Some(HeroId::PUCK);
    puck_unit.template = UnitTemplateId::of_key("npc_dota_hero_puck");
    puck_unit.pos = Vec2::from_ints(-4180, -3460);
    puck_unit.facing = Angle { brads: 0 };

    let mut lion_caster = lion_unit;
    lion_caster.pos = Vec2::from_ints(-4050, -3650);
    view.units = vec![
        lion_caster.clone(),
        ally_blocker.clone(),
        sven_unit.clone(),
        puck_unit.clone(),
    ];
    view.units.sort_by_key(|u| u.id);
    view.tick = view.tick.next().expect("next tick");

    let mut app = start_live_seat(rate, Team::Radiant, 1, now);
    ingest_tick(&mut app, now, view, vec![], |_| {}).expect("ingest tick");
    let frame = app.sample(now).expect("frame");

    let mut bodies = vec![
        (
            ally_blocker.id,
            Fixed::from_int(128),
            body(&app, now, "npc_dota_creep_goodguys_melee"),
        ),
        (
            sven_unit.id,
            Fixed::from_int(136),
            body(&app, now, "npc_dota_hero_sven"),
        ),
        (
            puck_unit.id,
            Fixed::from_int(128),
            body(&app, now, "npc_dota_hero_puck"),
        ),
    ];

    let ([ex, ey], eh) = EYE;
    let camera = Camera::new(
        WorldPoint::at(
            Vec2::from_ints(ex, ey),
            Fixed {
                raw: (eh * 65536.0) as i32,
            },
        ),
        Angle { brads: 16384 },
        Angle { brads: 54613 },
        SCREEN,
        FOCAL,
    )
    .expect("camera");

    let mut overlap_pixel = None;
    let (mut n_ally, mut n_sven, mut n_both, mut n_sven_first) = (0usize, 0usize, 0usize, 0usize);
    for y in (412..620).step_by(4) {
        for x in (850..1100).step_by(4) {
            let mut ray = frame
                .picker(&camera, [x, y], Fixed::from_int(4096))
                .unwrap();
            for (id, h, b) in &mut bodies {
                ray.consider(*id, &mut b.boxes, &b.rest, *h).unwrap();
            }
            let ha = ray.hit_matching(|id| id == ally_blocker.id).is_some();
            let hs = ray.hit_matching(|id| id == sven_unit.id).is_some();
            if ha {
                n_ally += 1;
            }
            if hs {
                n_sven += 1;
            }
            if ha && hs {
                n_both += 1;
                if ray.hit().map(|h| h.id()) == Some(ally_blocker.id) {
                    overlap_pixel.get_or_insert([x, y]);
                } else {
                    n_sven_first += 1;
                }
            }
        }
    }
    let overlap_pixel = overlap_pixel.unwrap_or_else(|| {
        panic!("no overlap: n_ally={n_ally} n_sven={n_sven} n_both={n_both} n_sven_first={n_sven_first} ally_pos={:?} sven_pos={:?}", ally_blocker.pos, sven_unit.pos)
    });

    let mut router = InputRouter::new(super::load_keys("ARROW"));
    let mut make_ray = |px: [u32; 2]| {
        let mut ray = frame.picker(&camera, px, Fixed::from_int(4096)).unwrap();
        for (id, h, b) in &mut bodies {
            ray.consider(*id, &mut b.boxes, &b.rest, *h).unwrap();
        }
        ray
    };

    // 1. Without spell aim, hovered_unit picks the foreground ally blocker.
    let ray_normal = make_ray(overlap_pixel);
    expect(
        router.hovered_unit(&ray_normal),
        Expected::contract(
            "unarmed hover picks the foreground ally blocker",
            Some(ally_blocker.id),
        ),
    );

    // 2. Arm Lion W (Hex — enemy unit target): hovered_unit AND release pierce through the allied
    //    blocker to target enemy Sven directly behind it!
    let aim = router
        .press("W".parse().unwrap(), &frame, SlotId(0))
        .expect("arm Lion W");
    expect(
        matches!(aim, KeyRoute::Aim(_)),
        Expected::contract("pressing W arms spell aim", true),
    );
    let ray_aim = make_ray(overlap_pixel);
    expect(
        router.hovered_unit(&ray_aim),
        Expected::contract(
            "enemy-targeted spell aim highlights valid enemy behind foreground ally",
            Some(sven_unit.id),
        ),
    );
    let issued = router
        .release(&ray_aim)
        .expect("release spell on overlap pixel")
        .expect("spell command");
    expect(
        matches!(
            issued,
            Input::Play(_, Action::Cast(AbilitySlot(1), Target::Unit(id))) if id == sven_unit.id
        ),
        Expected::contract("spell release casts on Sven behind foreground ally", true),
    );

    // 3. Find a near-edge pixel just 4px outside small hero Puck's exact select_low silhouette:
    //    normal hover stays None, while armed unit-targeted spell still lands on Puck,
    //    and clearly empty ground 150px away still returns InvalidTarget.
    let puck_center = camera
        .project_screen_q6([
            i64::from(puck_unit.pos.x.raw),
            i64::from(puck_unit.pos.y.raw),
            i64::from(Fixed::from_int(128 + 50).raw),
        ])
        .unwrap()
        .0
        .map(|v| (v >> 6) as u32);
    let mut edge_px = None;
    for dx in 1..120u32 {
        let px = [puck_center[0] + dx, puck_center[1]];
        let ray = make_ray(px);
        if ray.hit().is_none() && ray.hit_aim_matching(|id| id == puck_unit.id).is_some() {
            edge_px = Some(px);
            break;
        }
    }
    let edge_px = edge_px.expect("near-edge spell-aim pixel just outside Puck's exact box");
    let rearmed = router
        .press("W".parse().unwrap(), &frame, SlotId(0))
        .expect("re-arm Lion W");
    expect(
        matches!(rearmed, KeyRoute::Aim(_)),
        Expected::contract("re-arming Lion W enters Aim state", true),
    );
    let ray_edge = make_ray(edge_px);
    expect(
        ray_edge.hit(),
        Expected::contract("near-edge pixel is outside exact hover hitbox", None),
    );
    let issued_edge = router
        .release(&ray_edge)
        .expect("near-edge spell cast must land")
        .expect("cast on Puck");
    expect(
        matches!(
            issued_edge,
            Input::Play(_, Action::Cast(AbilitySlot(1), Target::Unit(id))) if id == puck_unit.id
        ),
        Expected::contract("near-edge spell release lands on Puck", true),
    );

    // Clearly empty ground must still be rejected as InvalidTarget.
    let rearmed_empty = router
        .press("W".parse().unwrap(), &frame, SlotId(0))
        .expect("re-arm Lion W for bare ground");
    expect(
        matches!(rearmed_empty, KeyRoute::Aim(_)),
        Expected::contract("re-arming Lion W for bare ground enters Aim state", true),
    );
    let ray_empty = make_ray([200, 200]);
    expect(
        router.release(&ray_empty).is_err(),
        Expected::contract("clearly empty ground rejects unit-targeted spell", true),
    );
}
