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
