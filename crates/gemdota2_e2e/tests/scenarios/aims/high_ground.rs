//! The ring of a reach where the ground around a hero rises and falls. Build 7029 asks how high the
//! ground is at every point of it: filmed at a step of 256, the middle of its edge was at 156, for
//! it runs from the water at 16 to the hill at 256, 20 above both.
use super::{super::looks::hold, *};
use dotaoss_proto::Fixed;
use gemdota2_assets::dota_7029_constants::CAST_RANGE_PARTICLE;
use gemdota2_engine::api::TerrainGrid;
use gemdota2_particles::{CpuParticleSim, GameTime};
use std::sync::Arc;

/// How far the finger of Lion reaches, whose ring is all there is to see of its aim.
const REACH: f32 = 900.0;
const PIECES: usize = 96;
/// The camera looks at one after another of so many places on the ring.
const VIEWS: usize = 8;

/// How much higher a piece of ground is than that under the hero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Rise {
    TwoStepsDown,
    StepDown,
    Level,
    StepUp,
    TwoStepsUp,
    Ramp,
}

impl Rise {
    fn of(over: f32) -> Self {
        let steps = [
            (-256.0, Self::TwoStepsDown),
            (-128.0, Self::StepDown),
            (0.0, Self::Level),
            (128.0, Self::StepUp),
            (256.0, Self::TwoStepsUp),
        ];
        let mut near = steps.into_iter();
        let step = near.find(|(height, _)| (over - height).abs() < 24.0);
        step.map_or(Self::Ramp, |(_, rise)| rise)
    }
}

struct Around {
    hero: Vec2,
    terrain: TerrainGrid,
    trees: Vec<Vec2>,
}

fn raw(units: f32) -> Fixed {
    Fixed {
        raw: (units * 65536.0) as i32,
    }
}

impl Around {
    fn hero_at(screen: &mut Screen, place: [i32; 2]) -> Self {
        let [x, y] = place;
        let place = Vec2::from_ints(x, y);
        screen.act(Action::Setup(Cheat::Teleport { at: place }));
        for _ in 0..20 {
            screen.settle();
        }
        let shown = screen.presenter.match_snapshot(at(screen.now));
        let seat = shown.authority.seat.expect("a seat");
        let hero = shown.frame.as_ref().and_then(|frame| frame.hero(seat));
        // Bodies and walls may have put it a little aside.
        let hero = hero.expect("the hero").observation().pos;
        let client = screen.presenter.client();
        let map = client
            .active_map_id()
            .and_then(dotaoss_core::map::map_by_id);
        let map = map.expect("the map that is played");
        Self {
            hero,
            terrain: client.terrain().clone(),
            trees: dotaoss_core::map::terrain_of(map).tree_positions(),
        }
    }

    /// One of [`PIECES`] places on the ring.
    fn piece(&self, piece: usize) -> Vec2 {
        let turn = piece as f32 / PIECES as f32 * std::f32::consts::TAU;
        Vec2 {
            x: self.hero.x + raw(REACH * turn.cos()),
            y: self.hero.y + raw(REACH * turn.sin()),
        }
    }

    fn height(&self, place: Vec2) -> f32 {
        self.terrain.surface_at(place).to_f32()
    }

    fn rise(&self, piece: usize) -> Rise {
        Rise::of(self.height(self.piece(piece)) - self.height(self.hero))
    }

    /// Whether neither a tree nor a hill is between a piece of the ring and the camera.
    fn is_in_sight(&self, screen: &Screen, piece: usize) -> bool {
        const STEPS: usize = 60;
        const CROWN: [f32; 2] = [150.0, 420.0];
        let client = screen.presenter.client();
        let camera = client.camera();
        let camera = camera.camera(at(screen.now), SIZE, client.terrain(), None);
        let eye = camera.expect("a camera").eye().raw();
        let eye = eye.map(|side| side as f32 / 65536.0);
        let place = self.piece(piece);
        let from = [
            place.x.to_f32(),
            place.y.to_f32(),
            self.height(place) + LINE_HEIGHT as f32,
        ];
        (2..STEPS).all(|step| {
            let share = step as f32 / STEPS as f32;
            let [x, y, z] = [0, 1, 2].map(|side| from[side] + (eye[side] - from[side]) * share);
            let below = Vec2 {
                x: raw(x),
                y: raw(y),
            };
            let is_free = |tree: &Vec2| {
                let away = (tree.x.to_f32() - x).hypot(tree.y.to_f32() - y);
                away > CROWN[0] || z > self.height(*tree) + CROWN[1]
            };
            z > self.height(below) + 30.0 && self.trees.iter().all(is_free)
        })
    }
}

/// How far over the ground each point of each line of the ring is, a second after it came.
fn heights_over_ground(screen: &Screen, around: &Around) -> Vec<f32> {
    let mut effects = screen.presenter.client().live_effects();
    let ring = effects.find(|effect| effect.template == Some(CAST_RANGE_PARTICLE));
    let ring = ring.expect("a ring");
    let definition = Arc::clone(&ring.tree.definition);
    let mut sim = CpuParticleSim::new(definition, ring.start, &ring.points);
    for frame in 1..=60 {
        let at = GameTime::from_micros(ring.start.at.micros() + frame * 16_667);
        sim.advance(at, &ring.points).expect("a step of the ring");
    }
    let mut over = Vec::new();
    sim.root().render(|batch| {
        over.extend(batch.samples().map(|sample| {
            let [x, y, z] = sample.position.to_array();
            let place = Vec2 {
                x: raw(x),
                y: raw(y),
            };
            z - around.height(place)
        }));
    });
    over
}

/// The pixels of the ring in `aimed` that are not in `before`, near a place.
fn is_ring_seen(aimed: &[u8], before: &[u8], [x, y]: [u32; 2]) -> bool {
    const NEAR: u32 = 6;
    let rows = y.saturating_sub(NEAR)..(y + NEAR + 1).min(SIZE[1]);
    let columns = x.saturating_sub(NEAR)..(x + NEAR + 1).min(SIZE[0]);
    let places = rows.flat_map(|row| columns.clone().map(move |column| (row, column)));
    let gains = places.map(|(row, column)| {
        let first = ((row * SIZE[0] + column) * 4) as usize;
        [0, 1, 2].map(|part| i32::from(aimed[first + part]) - i32::from(before[first + part]))
    });
    let greenest = gains.max_by_key(|[red, green, blue]| 2 * green - red - blue);
    greenest.is_some_and(|[red, green, blue]| green > 30 && red.max(blue) < green / 2)
}

/// The ground around, from every view: with nothing aimed, or with the ring.
fn views(screen: &mut Screen, around: &Around, name: &str) -> [Vec<u8>; VIEWS] {
    std::array::from_fn(|view| {
        let middle = around.piece(view * PIECES / VIEWS);
        screen.presenter.focus_point(at(screen.now), middle);
        for _ in 0..6 {
            screen.settle();
        }
        screen.save(&format!("{name}_{view}"));
        screen.picture()
    })
}

/// Which pieces of the ring are in sight, and whether each is seen.
fn seen_around(screen: &mut Screen, around: &Around) -> Vec<(usize, bool)> {
    let [x, y] = [around.hero.x, around.hero.y].map(Fixed::to_int);
    let mut pictures = |name: &str| views(screen, around, &format!("ring_{x}_{y}_{name}"));
    let aimed = pictures("aimed");
    press(screen, "Escape");
    for _ in 0..30 {
        screen.settle();
    }
    let mut pictures = |name: &str| views(screen, around, &format!("ring_{x}_{y}_{name}"));
    let before = pictures("before");
    let mut seen = Vec::new();
    for view in 0..VIEWS {
        let middle = view * PIECES / VIEWS;
        screen
            .presenter
            .focus_point(at(screen.now), around.piece(middle));
        screen.settle();
        let half = PIECES / VIEWS / 2;
        for piece in middle + PIECES - half..middle + PIECES + half {
            let piece = piece % PIECES;
            if around.is_in_sight(screen, piece) {
                let place = pixel(screen, around.piece(piece), LINE_HEIGHT);
                seen.push((piece, is_ring_seen(&aimed[view], &before[view], place)));
            }
        }
    }
    seen
}

/// How many pieces of a ring at the least lie on each kind of ground.
type Rises = &'static [(Rise, usize)];

/// Two in the river under high ground, one on high ground, and what the ring of each runs over in
/// plain sight at the least.
const PLACES: [([i32; 2], Rises); 3] = [
    ([9400, 8600], &[(Rise::StepUp, 35), (Rise::Level, 20)]),
    (
        [10_400, 7000],
        &[(Rise::StepUp, 5), (Rise::TwoStepsUp, 15), (Rise::Ramp, 5)],
    ),
    (
        [8000, 11_200],
        &[
            (Rise::StepDown, 10),
            (Rise::TwoStepsDown, 25),
            (Rise::Ramp, 5),
        ],
    ),
];

#[test]
fn a_ring_lies_on_ground_one_and_two_steps_higher_and_lower_and_on_the_ramps_between() {
    let _gpu = gpu_permit();
    let mut screen = demo_of("npc_dota_hero_lion");
    screen.act(Action::Setup(Cheat::AllVision { on: true }));
    screen.hand(Gesture::Move, ASIDE);
    for (place, grounds) in PLACES {
        let around = Around::hero_at(&mut screen, place);
        let [x, y] = [around.hero.x, around.hero.y].map(Fixed::to_int);
        let aside = (x - place[0]).abs().max((y - place[1]).abs());
        hold("the hero is there", aside < 100, (place, x, y));
        press(&mut screen, "KeyR");
        for _ in 0..30 {
            screen.settle();
        }
        let over = heights_over_ground(&screen, &around);
        let sunk = over.iter().filter(|height| **height < 1.0).count();
        hold("three lines", over.len() == 3 * PIECES, over.len());
        hold("no point is under the ground", sunk == 0, (place, sunk));
        let highest = over.iter().copied().fold(0.0, f32::max);
        hold("nor hangs over it", highest < 21.0, (place, highest));

        let seen = seen_around(&mut screen, &around);
        let hidden: Vec<_> = seen.iter().filter(|(_, is_seen)| !is_seen).collect();
        let hidden: Vec<_> = hidden
            .iter()
            .map(|(piece, _)| (piece, around.rise(*piece)))
            .collect();
        hold("its pixels are there", hidden.len() <= 1, (place, &hidden));
        for (rise, least) in grounds {
            let run = seen
                .iter()
                .filter(|(piece, _)| around.rise(*piece) == *rise);
            let run = run.count();
            hold(
                "it runs over this ground",
                run >= *least,
                (place, rise, run),
            );
        }
    }
}
