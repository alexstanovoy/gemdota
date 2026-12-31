//! What the rows of the table of effects tell their systems while a match goes on: where they are,
//! which way they face, the numbers they show and how long they last.
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    fx_mechanisms::{
        RecordSetup, Recorded, VICTIM, VIEWPORT, record_custom, spec_before, spec_for,
    },
    gpu_permit,
    pack_cache::ensure_dual_pack,
    viewer::Viewer,
};
use dotaoss_proto::{Cheat, Inflictor, Target};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::Action;
use gemdota_particles::CpIndex;
use gemdota_testkit::{
    Client, Expected,
    capture::{
        CapturePerspective, FrameSpec, NativeHarness, save_png, spells::STAGE, world_actors::on_map,
    },
    expect, resolve_dota_dir,
    stage::{ability_slot_of as slot_of, dist2d, order, setup, unit_by_key, vec2_stage},
};
use std::{path::PathBuf, sync::OnceLock};

const HEROES: &[&str] = &[
    "npc_dota_hero_abaddon",
    "npc_dota_hero_alchemist",
    VICTIM,
    "npc_dota_hero_bristleback",
    "npc_dota_hero_phoenix",
];

fn pack_dir(native: &NativeHarness) -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = HEROES.iter().map(|hero| (*hero).to_owned()).collect();
        let mut options = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(heroes),
        );
        options.include_audio = false;
        options.include_all_units = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

/// An effect as it runs at some moment.
#[derive(Clone, Debug)]
struct Live {
    name: String,
    /// When it began, in milliseconds.
    since: i64,
    points: Vec<[f32; 3]>,
    /// The way its first point faces.
    ahead: [f32; 3],
}

/// Who stands where.
#[derive(Clone, Debug)]
struct Body {
    key: &'static str,
    at: [f32; 2],
}

/// The particles that a system draws.
struct Drawn {
    /// The system that its tree grows from.
    root: String,
    count: u32,
}

struct Shot {
    pixels: Vec<u8>,
    live: Vec<Live>,
    drawn: Vec<Drawn>,
    bodies: Vec<Body>,
    /// Whose the missiles of the match are, and where.
    missiles: Vec<(Option<&'static str>, [f32; 2])>,
}

impl Shot {
    fn of(&self, name: &str) -> Vec<&Live> {
        let named = |live: &&Live| live.name == name;
        self.live.iter().filter(named).collect()
    }

    /// The one of them that began last.
    fn last(&self, name: &str) -> Option<&Live> {
        self.of(name).into_iter().max_by_key(|live| live.since)
    }

    fn drawn(&self, name: &str) -> u32 {
        let named = self.drawn.iter().filter(|drawn| drawn.root == name);
        named.map(|drawn| drawn.count).sum()
    }

    /// Where the missiles of an ability are.
    fn missiles_of(&self, ability: &str) -> Vec<[f32; 2]> {
        let own = |(key, _): &&(Option<&str>, _)| *key == Some(ability);
        self.missiles
            .iter()
            .filter(own)
            .map(|(_, at)| *at)
            .collect()
    }

    fn body(&self, key: &str) -> [f32; 2] {
        let body = self.bodies.iter().find(|body| body.key == key);
        body.unwrap_or_else(|| panic!("no {key} is there")).at
    }
}

fn name_of(system: &str) -> String {
    let name = system.rsplit('/').next().unwrap_or(system);
    name.trim_end_matches(".vpcf").to_owned()
}

/// From the middle of the stage.
fn on_stage([x, y, _]: [f32; 3]) -> [f32; 2] {
    let middle = on_map(STAGE).map(|axis| axis as f32);
    [x - middle[0], y - middle[1]]
}

fn shot_of(viewer: &Viewer, pixels: Vec<u8>) -> Shot {
    let live = viewer.presenter.client().live_effects();
    let live = live.map(|effect| Live {
        name: name_of(&effect.tree.definition.path),
        since: effect.start.at.micros() / 1000,
        points: (0..16)
            .map(|index| {
                let index = CpIndex::new(index).expect("a control point");
                effect.points[index].pos.to_array()
            })
            .collect(),
        ahead: effect.points[CpIndex::ORIGIN].forward.to_array(),
    });
    let drawn = viewer.presenter.effect_snapshots().into_iter();
    let drawn = drawn.flat_map(|effect| {
        let root = name_of(&effect.root);
        let draws = effect.draws.into_iter();
        draws.map(move |draw| Drawn {
            root: root.clone(),
            count: draw.count,
        })
    });
    let place = |at: dotaoss_proto::Vec2| on_stage([at.x.to_f32(), at.y.to_f32(), 0.0]);
    let frame = viewer.frame();
    let bodies = frame.units().filter_map(|unit| {
        let unit = unit.observation();
        Some(Body {
            key: unit.template?.key()?,
            at: place(unit.pos),
        })
    });
    let missiles = frame.projectiles().iter().map(|missile| {
        let key = match missile.inflictor {
            Some(Inflictor::Ability(ability)) => ability.key(),
            _ => None,
        };
        (key, place(missile.pos))
    });
    Shot {
        pixels,
        live: live.collect(),
        drawn: drawn.collect(),
        bodies: bodies.collect(),
        missiles: missiles.collect(),
    }
}

/// The match before the order, and so many milliseconds after it.
fn film(id: &str, rec: &Recorded, moments: &[u32]) -> (Shot, Vec<Shot>) {
    let native = native_harness();
    let pack = pack_dir(native);
    let before = spec_before(id, rec, pack);
    let mut viewer = Viewer::with_screen(native, &before, STAGE, VIEWPORT);
    viewer.seek(before.play_from_tick.expect("a tick before the order"));
    let mut take = |spec: &FrameSpec, name: String| {
        viewer.film_to(spec, |_| {});
        let pixels = viewer.pixels(native);
        if let Some(out) = capture_out_dir() {
            let path = out.join("fx_rows").join(id).join(name);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("make a folder");
            save_png(&path, VIEWPORT[0], VIEWPORT[1], &pixels).expect("write a picture");
        }
        shot_of(&viewer, pixels)
    };
    let bare = take(&before, "before.png".to_owned());
    let shots = moments.iter().map(|&after| {
        let spec = spec_for(id, rec, pack, after, CapturePerspective::Spectator);
        take(&spec, format!("{after:05}.png"))
    });
    let shots = shots.collect();
    (bare, shots)
}

/// Who acts, where they and the other one stand, and for how many ticks.
fn setup_of<'a>(
    id: &'a str,
    caster_key: &'a str,
    [caster_pos, victim_pos]: [[i32; 2]; 2],
    recorded_ticks: u32,
) -> RecordSetup<'a> {
    RecordSetup {
        id,
        caster_key,
        caster_pos,
        victim_pos: Some(victim_pos),
        all_vision: true,
        recorded_ticks,
    }
}

fn cast(caster: &mut Client, hero: &str, ability: &str, target: Target) {
    let slot = slot_of(unit_by_key(caster, hero), ability);
    order(caster, Action::Cast(slot, target));
}

/// The pixels about a place on the screen that are nearly white and were not before, and how far
/// right of it they are in the middle.
fn glare_at(bare: &Shot, shot: &Shot, [x, y]: [i32; 2], [aside, above]: [i32; 2]) -> (i32, i32) {
    let (mut count, mut sum) = (0, 0);
    for row in y - above..y + above {
        for column in x - aside..x + aside {
            let first = (row * VIEWPORT[0] as i32 + column) as usize * 4;
            let [now, before] = [shot, bare].map(|shot| &shot.pixels[first..first + 3]);
            let off = now
                .iter()
                .zip(before)
                .map(|(now, before)| now.abs_diff(*before));
            if now.iter().all(|channel| *channel >= 200) && off.map(u32::from).sum::<u32>() > 90 {
                count += 1;
                sum += column - x;
            }
        }
    }
    (count, sum / count.max(1))
}

/// Nothing but its greatest speed keeps it from being where it strikes at once. Its head glares, and
/// has to be where the match has the missile.
#[test]
fn a_coil_is_seen_on_its_way_where_the_match_has_it() {
    const ABADDON: &str = "npc_dota_hero_abaddon";
    /// On the screen, as high as it flies.
    const ROW: i32 = 472;
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("mist_coil", ABADDON, [[-250, 0], [250, 0]], 45),
        |_, _| {},
        |c, _| {
            let foe = unit_by_key(c, VICTIM).id;
            cast(c, ABADDON, "abaddon_death_coil", Target::Unit(foe));
        },
        |_, _, _| {},
    );
    let (bare, shots) = film("mist_coil", &rec, &[450, 500, 550]);
    let heads = shots.iter().filter_map(|shot| {
        let missile = shot.missiles_of("abaddon_death_coil").first().copied()?;
        // One unit is as wide as a pixel in the middle of the stage.
        let place = [960 + missile[0] as i32, ROW];
        Some(glare_at(&bare, shot, place, [70, 27]))
    });
    let heads: Vec<_> = heads.collect();
    let is_there = |&(count, aside): &(i32, i32)| count > 150 && aside.abs() < 50;
    expect(
        (heads.len(), heads.iter().all(is_there)),
        Expected::contract(
            "the head of the coil flies along with its missile",
            (3, true),
        ),
    );
}

/// What an ability leaves on the ground lies there as it fell, however its caster turns after.
#[test]
fn what_lies_on_the_ground_does_not_turn_with_who_put_it_there() {
    const ALCHEMIST: &str = "npc_dota_hero_alchemist";
    const POOL: &str = "alchemist_acid_spray";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("acid_turns", ALCHEMIST, [[-300, 0], [900, 300]], 60),
        |_, _| {},
        |c, _| {
            let aim = Target::Pos(vec2_stage([200, 0]));
            cast(c, ALCHEMIST, "alchemist_acid_spray", aim);
        },
        |tick, c, _| {
            if tick == 24 {
                order(c, Action::Move(vec2_stage([-300, 500])));
            }
        },
    );
    let (_, shots) = film("acid_turns", &rec, &[700, 1700]);
    let way_of = |shot: &Shot| {
        let pool = shot.last(POOL).expect("the pool");
        (pool.ahead, on_stage(pool.points[0]))
    };
    let walked = dist2d(shots[0].body(ALCHEMIST), shots[1].body(ALCHEMIST));
    let [(first, there), (late, still_there)] = [&shots[0], &shots[1]].map(way_of);
    let along = |ahead: [f32; 3]| ahead[0] > 0.99 && ahead[1].abs() < 0.1;
    expect(
        (
            walked > 100.0,
            along(first),
            along(late),
            dist2d(there, still_there) < 1.0,
        ),
        Expected::contract(
            "the pool faces the way it was thrown, also when its thrower has gone another way",
            (true, true, true, true),
        ),
    );
}

/// The game shows a number for every half of a second that is left, with an eighth picture for the
/// half and the first for none: 5, 4 and a half, 4, and so on.
#[test]
fn a_brew_counts_down_the_halves_of_a_second_until_it_goes_off() {
    const ALCHEMIST: &str = "npc_dota_hero_alchemist";
    const TIMER: &str = "alchemist_unstable_concoction_timer";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("countdown", ALCHEMIST, [[0, 0], [900, 300]], 90),
        |_, _| {},
        |c, _| {
            cast(c, ALCHEMIST, "alchemist_unstable_concoction", Target::None);
        },
        |_, _, _| {},
    );
    let (_, shots) = film("countdown", &rec, &[300, 800, 1300, 1800, 2300]);
    let told = shots.iter().map(|shot| {
        let timer = shot.last(TIMER)?;
        let [_, seconds, half] = timer.points[1];
        let half = if half == 8.0 { 0.5 } else { 0.0 };
        let left = seconds + half;
        (shot.drawn(TIMER) > 0).then_some((left, timer.points[2][0]))
    });
    let told: Vec<_> = told.collect();
    let mut wanted = vec![None];
    wanted.extend([5.0, 4.5, 4.0, 3.5].map(|left| Some((left, 2.0))));
    expect(
        told,
        Expected::contract(
            "the first after half of a second, as in public matches",
            wanted,
        ),
    );
}

/// A number over whoever has several of a modifier is as many as there are at that moment.
#[test]
fn a_number_over_a_head_grows_with_what_it_counts() {
    const BRISTLEBACK: &str = "npc_dota_hero_bristleback";
    const NUMBER: &str = "bristleback_viscous_nasal_stack";
    let _gpu = gpu_permit();
    let goo = |c: &mut Client| {
        let foe = unit_by_key(c, VICTIM).id;
        let target = Target::Unit(foe);
        cast(c, BRISTLEBACK, "bristleback_viscous_nasal_goo", target);
    };
    let rec = record_custom(
        setup_of("goo", BRISTLEBACK, [[-150, 0], [150, 0]], 100),
        |_, _| {},
        |c, _| goo(c),
        |tick, c, _| match tick {
            25 | 55 => setup(c, Cheat::Refresh),
            30 | 60 => goo(c),
            _ => {}
        },
    );
    let (_, shots) = film("goo", &rec, &[950, 1950, 2950]);
    let told = shots.iter().map(|shot| {
        let number = shot.last(NUMBER)?;
        Some((number.points[1], shot.drawn(NUMBER) > 0))
    });
    let told: Vec<_> = told.collect();
    let wanted = [1.0, 2.0, 3.0].map(|count| Some(([0.0, count, 0.0], true)));
    expect(
        told,
        Expected::contract("one, two and three", wanted.to_vec()),
    );
}

/// A phoenix has a flame about it for each spirit it has not let go yet.
#[test]
fn as_many_flames_go_round_a_phoenix_as_it_has_spirits_left() {
    const PHOENIX: &str = "npc_dota_hero_phoenix";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("spirits", PHOENIX, [[-250, 0], [250, 0]], 100),
        |_, _| {},
        |c, _| {
            cast(c, PHOENIX, "phoenix_fire_spirits", Target::None);
        },
        |tick, c, _| {
            if [35, 65].contains(&tick) {
                let aim = Target::Pos(vec2_stage([250, 0]));
                cast(c, PHOENIX, "phoenix_launch_fire_spirit", aim);
            }
        },
    );
    let (_, shots) = film("spirits", &rec, &[1000, 1900, 2900]);
    let told = shots.iter().map(|shot| {
        let spirits = shot.last("phoenix_fire_spirits")?;
        Some((9..14).map(|point| spirits.points[point][0]).sum::<f32>())
    });
    let told: Vec<_> = told.collect();
    expect(
        told,
        Expected::contract(
            "four flames, then three, then two",
            vec![Some(4.0), Some(3.0), Some(2.0)],
        ),
    );
}
