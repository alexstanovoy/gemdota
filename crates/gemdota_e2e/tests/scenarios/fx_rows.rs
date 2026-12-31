//! What the rows of the table of effects tell their systems while a match goes on: where they are,
//! which way they face, the numbers they show and how long they last.
use super::{
    deterministic_capture::{capture_out_dir, native_harness},
    fx_mechanisms::{
        RecordSetup, Recorded, VICTIM, VIEWPORT, ally_by_key, record_custom, spec_before, spec_for,
    },
    gpu_permit,
    pack_cache::ensure_dual_pack,
    viewer::Viewer,
};
use dotaoss_proto::{Cheat, CheatDamage, CheatHp, CheatVitals, DamageKind, Inflictor, Target};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::Action;
use gemdota_particles::CpIndex;
use gemdota_testkit::{
    Client, Expected,
    capture::{
        CapturePerspective, FrameSpec, NativeHarness, save_png, spells::STAGE, world_actors::on_map,
    },
    expect, resolve_dota_dir,
    stage::{
        ability_slot_of as slot_of, dist2d, hero_id, order, settle_brief as settle, setup,
        unit_by_key, vec2_stage,
    },
};
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

const HEROES: &[&str] = &[
    "npc_dota_hero_abaddon",
    "npc_dota_hero_alchemist",
    "npc_dota_hero_antimage",
    VICTIM,
    "npc_dota_hero_bex",
    "npc_dota_hero_bloodseeker",
    "npc_dota_hero_bounty_hunter",
    "npc_dota_hero_bristleback",
    "npc_dota_hero_earth_spirit",
    "npc_dota_hero_grimstroke",
    "npc_dota_hero_legion_commander",
    "npc_dota_hero_lina",
    "npc_dota_hero_phoenix",
    "npc_dota_hero_rattletrap",
    "npc_dota_hero_riki",
    "npc_dota_hero_skeleton_king",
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
        let units = [
            "npc_dota_creep_goodguys_melee",
            "npc_dota_earth_spirit_stone",
            "npc_dota_goodguys_tower1_mid",
            "npc_dota_rattletrap_cog",
        ];
        let units = units.into_iter().map(str::to_owned);
        options.extra_templates.extend(units);
        options.include_audio = false;
        options.include_all_units = false;
        options.tier = native.asset_tier();
        ensure_dual_pack(&options)
    })
}

/// An effect as it runs at some moment.
#[derive(Clone, Debug)]
pub(super) struct Live {
    name: String,
    /// When it began, in milliseconds.
    since: i64,
    pub(super) points: Vec<[f32; 3]>,
    /// The way its first point faces.
    ahead: [f32; 3],
}

/// Who stands where.
#[derive(Clone, Debug)]
struct Body {
    key: &'static str,
    at: [f32; 2],
    is_whole: bool,
}

/// The particles that a system draws.
struct Drawn {
    /// The system that its tree grows from.
    root: String,
    system: String,
    count: u32,
    /// Its effect goes on for as long as something in the match does.
    is_held: bool,
}

pub(super) struct Shot {
    pixels: Vec<u8>,
    live: Vec<Live>,
    drawn: Vec<Drawn>,
    bodies: Vec<Body>,
    /// Whose the missiles of the match are, and where.
    missiles: Vec<(Option<&'static str>, [f32; 2])>,
}

impl Shot {
    pub(super) fn of(&self, name: &str) -> Vec<&Live> {
        let named = |live: &&Live| live.name == name;
        self.live.iter().filter(named).collect()
    }

    /// The one of them that began last.
    pub(super) fn last(&self, name: &str) -> Option<&Live> {
        self.of(name).into_iter().max_by_key(|live| live.since)
    }

    pub(super) fn drawn(&self, name: &str) -> u32 {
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

    pub(super) fn body(&self, key: &str) -> [f32; 2] {
        let body = self.bodies.iter().find(|body| body.key == key);
        body.unwrap_or_else(|| panic!("no {key} is there")).at
    }
}

fn name_of(system: &str) -> String {
    let name = system.rsplit('/').next().unwrap_or(system);
    name.trim_end_matches(".vpcf").to_owned()
}

/// From the middle of the stage.
pub(super) fn on_stage([x, y, _]: [f32; 3]) -> [f32; 2] {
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
        let is_held = effect.lasts;
        let draws = effect.draws.into_iter();
        draws.map(move |draw| Drawn {
            root: root.clone(),
            system: name_of(&draw.system),
            count: draw.count,
            is_held,
        })
    });
    let place = |at: dotaoss_proto::Vec2| on_stage([at.x.to_f32(), at.y.to_f32(), 0.0]);
    let frame = viewer.frame();
    let bodies = frame.units().filter_map(|unit| {
        let unit = unit.observation();
        Some(Body {
            key: unit.template?.key()?,
            at: place(unit.pos),
            is_whole: unit.hp > 0,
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
    let pack = pack_dir(native_harness());
    film_at(STAGE, pack, id, rec, moments)
}

/// The same of some other place, with some other pack.
pub(super) fn film_at(
    looks_at: [i32; 2],
    pack: &Path,
    id: &str,
    rec: &Recorded,
    moments: &[u32],
) -> (Shot, Vec<Shot>) {
    let native = native_harness();
    let before = spec_before(id, rec, pack);
    let mut viewer = Viewer::with_screen(native, &before, looks_at, VIEWPORT);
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
pub(super) fn setup_of<'a>(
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

pub(super) fn cast(caster: &mut Client, hero: &str, ability: &str, target: Target) {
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

/// How near something is to a body of a kind.
fn aside(shot: &Shot, place: [f32; 3], key: &str) -> f32 {
    let bodies = shot.bodies.iter().filter(|body| body.key == key);
    let far = bodies.map(|body| dist2d(body.at, on_stage(place)));
    far.fold(f32::INFINITY, f32::min)
}

/// What is built has the great dome of a Glyph over it and what walks a small one, each as wide as
/// its model: half of the way from one corner of the box around it to the other.
#[test]
fn a_glyph_has_a_dome_for_what_is_built_and_another_for_what_walks() {
    const LINA: &str = "npc_dota_hero_lina";
    const CREEP: &str = "npc_dota_creep_goodguys_melee";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("glyph", LINA, [[-300, 0], [900, 300]], 60),
        |c, v| {
            let at = vec2_stage([100, 0]);
            setup(c, Cheat::CreateCreeps { enemy: false, at });
            settle(c, v);
        },
        |c, _| order(c, Action::Glyph),
        |_, _, _| {},
    );
    let (_, shots) = film("glyph", &rec, &[700]);
    let [shot] = &shots[..] else {
        panic!("one picture");
    };
    let is_built =
        |dome: &&&Live| aside(shot, dome.points[0], "npc_dota_goodguys_tower1_mid") < 9.0;
    let built = shot.of("glyph");
    let towers: Vec<_> = built.iter().filter(is_built).collect();
    let walking = shot.of("glyph_creeps");
    let creeps = walking.iter();
    let creeps: Vec<_> = creeps
        .filter(|dome| aside(shot, dome.points[0], CREEP) < 9.0)
        .map(|dome| dome.points[1])
        .collect();
    let wide = towers.first().map(|dome| dome.points[1]);
    let is_like = |told: [f32; 3], [wide, long]: [f32; 2]| {
        (told[0] - wide).abs() <= 1.0 && (told[1] - long).abs() < 0.01 && told[2] == 0.0
    };
    expect(
        (
            // As wide as public matches have them, and for as long.
            wide.is_some_and(|told| is_like(told, [201.76, 7.0])),
            !creeps.is_empty() && creeps.iter().all(|told| is_like(*told, [91.95, 3.0])),
            walking.iter().filter(is_built).count(),
            built
                .iter()
                .filter(|dome| aside(shot, dome.points[0], CREEP) < 9.0)
                .count(),
            shot.of("elder_titan_neutrals_buff").len(),
        ),
        Expected::contract(
            "one dome each, of its own kind and size",
            (true, true, 0, 0, 0),
        ),
    );
}

/// The shield is round the middle of the body and as wide as it, and goes with its modifier.
#[test]
fn a_shield_against_spells_is_round_the_middle_of_the_body() {
    const ANTIMAGE: &str = "npc_dota_hero_antimage";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("counterspell", ANTIMAGE, [[0, 0], [900, 300]], 60),
        |_, _| {},
        |c, _| cast(c, ANTIMAGE, "antimage_counterspell", Target::None),
        |_, _, _| {},
    );
    let (bare, shots) = film("counterspell", &rec, &[500]);
    let shield = shots[0].last("antimage_counter").expect("the shield");
    let [_, _, height] = shield.points[0];
    let ground = bare
        .last("antimage_counter")
        .map_or(128.0, |own| own.points[0][2]);
    expect(
        (
            (50.0..200.0).contains(&(height - ground)),
            shield.points[1]
                .iter()
                .all(|wide| (wide - 122.2).abs() <= 1.0),
            shots[0].drawn("antimage_counter") > 0,
        ),
        Expected::contract("as wide as in public matches", (true, true, true)),
    );
}

/// The game throws it anew from everyone it strikes to the next one who is tracked.
#[test]
fn a_shuriken_is_seen_on_its_way_from_one_to_another() {
    const HUNTER: &str = "npc_dota_hero_bounty_hunter";
    const SHURIKEN: &str = "bounty_hunter_suriken_toss";
    let _gpu = gpu_permit();
    let track = |c: &mut Client, v: &mut Client, foe| {
        cast(c, HUNTER, "bounty_hunter_track", Target::Unit(foe));
        for _ in 0..20 {
            Client::step(c, v);
        }
        setup(c, Cheat::Refresh);
        settle(c, v);
    };
    let rec = record_custom(
        setup_of("shuriken", HUNTER, [[-350, 0], [100, 0]], 70),
        |c, v| {
            let (hero, at) = (hero_id("npc_dota_hero_lina"), vec2_stage([450, 250]));
            setup(
                c,
                Cheat::CreateHero {
                    hero,
                    enemy: true,
                    at,
                },
            );
            settle(c, v);
            for key in [VICTIM, "npc_dota_hero_lina"] {
                let foe = unit_by_key(c, key).id;
                track(c, v, foe);
            }
        },
        |c, _| {
            let foe = unit_by_key(c, VICTIM).id;
            cast(c, HUNTER, "bounty_hunter_shuriken_toss", Target::Unit(foe));
        },
        |_, _, _| {},
    );
    let moments: Vec<_> = (4..18).map(|tenth| tenth * 100).collect();
    let (_, shots) = film("shuriken", &rec, &moments);
    let seen = shots.iter().filter_map(|shot| {
        let flying = shot.missiles_of("bounty_hunter_shuriken_toss").len();
        (flying > 0).then(|| (flying, shot.of(SHURIKEN).len(), shot.drawn(SHURIKEN) > 0))
    });
    let seen: Vec<_> = seen.collect();
    let mut throws: Vec<_> = shots.iter().flat_map(|shot| shot.of(SHURIKEN)).collect();
    throws.sort_by_key(|throw| throw.since);
    throws.dedup_by_key(|throw| throw.since);
    expect(
        (
            seen.len() > 3,
            seen.iter().all(|(_, own, is_drawn)| *own > 0 && *is_drawn),
            throws.len(),
        ),
        Expected::contract(
            "both throws are seen for as long as they fly",
            (true, true, 2),
        ),
    );
}

/// Who bleeds loses more blood the faster they go, which the system works out by itself.
#[test]
fn who_is_ruptured_bleeds_more_when_they_walk() {
    const SEEKER: &str = "npc_dota_hero_bloodseeker";
    const BLOOD: &str = "bloodseeker_rupture_movement_burst";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("rupture", SEEKER, [[-350, 0], [-150, 0]], 100),
        |c, v| {
            order(v, Action::Hold);
            settle(c, v);
        },
        |c, _| {
            let foe = unit_by_key(c, VICTIM).id;
            cast(c, SEEKER, "bloodseeker_rupture", Target::Unit(foe));
        },
        |tick, _, v| {
            if tick == 55 {
                order(v, Action::Move(vec2_stage([500, 0])));
            }
        },
    );
    let (_, shots) = film("rupture", &rec, &[1800, 2900]);
    let blood = [&shots[0], &shots[1]].map(|shot| {
        let burst = shot.drawn.iter().filter(|drawn| drawn.system == BLOOD);
        burst.map(|drawn| drawn.count).sum::<u32>()
    });
    expect(
        (blood[0], blood[1] > 3),
        Expected::contract("none that spurts from who stands", (0, true)),
    );
}

/// Bex has the ally that was aimed at hold the foes around it, and screams until told to stop.
#[test]
fn a_grasp_goes_from_the_ally_to_the_foe_and_a_scream_ends_when_it_is_stopped() {
    const BEX: &str = "npc_dota_hero_bex";
    const GRASP: &str = "bex_eldritch_grasp";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("bex", BEX, [[-400, 0], [200, 100]], 150),
        |c, v| {
            let (hero, at) = (hero_id("npc_dota_hero_lina"), vec2_stage([0, 0]));
            setup(
                c,
                Cheat::CreateHero {
                    hero,
                    enemy: false,
                    at,
                },
            );
            settle(c, v);
        },
        |c, _| {
            let ally = ally_by_key(c, "npc_dota_hero_lina", BEX).id;
            cast(c, BEX, GRASP, Target::Unit(ally));
        },
        |tick, c, _| match tick {
            60 => cast(c, BEX, "bex_shriek", Target::Pos(vec2_stage([200, 0]))),
            100 => cast(c, BEX, "bex_shriek_stop", Target::None),
            _ => {}
        },
    );
    let (_, shots) = film("bex", &rec, &[1000, 3000, 4900]);
    let grasp = shots[0].last(GRASP).expect("the grasp");
    let ends = [0, 1].map(|point| on_stage(grasp.points[point]));
    let off = [
        dist2d(ends[0], shots[0].body("npc_dota_hero_lina")),
        dist2d(ends[1], shots[0].body(VICTIM)),
    ];
    let screams = [1, 2].map(|shot| {
        let mut drawn = shots[shot].drawn.iter();
        drawn.any(|drawn| drawn.root == "bex_shriek" && drawn.is_held)
    });
    expect(
        (
            off.map(|off| off < 60.0),
            (3.0..3.3).contains(&grasp.points[4][0]),
            screams,
        ),
        Expected::contract(
            "from the ally to the foe for three seconds, and no scream after it is stopped",
            ([true, true], true, [true, false]),
        ),
    );
}

/// The stroke is where it has flown to by then, 2000 units a second from who drew it.
#[test]
fn a_stroke_of_ink_flies_from_who_draws_it() {
    const GRIMSTROKE: &str = "npc_dota_hero_grimstroke";
    const STROKE: &str = "grimstroke_darkartistry_proj_vector";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("stroke", GRIMSTROKE, [[-500, 0], [900, 300]], 70),
        |_, _| {},
        |c, _| {
            let aim = Target::Pos(vec2_stage([400, 0]));
            cast(c, GRIMSTROKE, "grimstroke_dark_artistry", aim);
        },
        |_, _, _| {},
    );
    let moments = [700, 800, 900, 1000, 1100];
    let (_, shots) = film("stroke", &rec, &moments);
    let places: Vec<_> = moments
        .iter()
        .zip(&shots)
        .filter_map(|(moment, shot)| {
            let stroke = shot.last(STROKE)?;
            Some((*moment as f32, on_stage(stroke.points[0])))
        })
        .collect();
    let speeds = places.windows(2).map(|pair| {
        let [(before, from), (after, to)] = pair else {
            return 0.0;
        };
        (to[0] - from[0]) * 1000.0 / (after - before)
    });
    let speeds: Vec<_> = speeds.collect();
    expect(
        speeds.len() >= 2 && speeds.iter().all(|speed| (speed - 2000.0).abs() < 60.0),
        Expected::contract("as fast as the ability has it", true),
    );
}

/// The light of a stone goes along when it is kicked, and each cog of a ring has its own.
#[test]
fn what_stands_there_as_a_unit_has_its_effect_with_it() {
    const SPIRIT: &str = "npc_dota_hero_earth_spirit";
    const CLOCKWERK: &str = "npc_dota_hero_rattletrap";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("stone", SPIRIT, [[-200, 0], [900, 300]], 80),
        |_, _| {},
        |c, _| {
            let aim = Target::Pos(vec2_stage([-100, 0]));
            cast(c, SPIRIT, "earth_spirit_stone_caller", aim);
        },
        |tick, c, _| {
            if tick == 20 {
                let aim = Target::Pos(vec2_stage([500, 0]));
                cast(c, SPIRIT, "earth_spirit_boulder_smash", aim);
            }
        },
    );
    let (_, stones) = film("stone", &rec, &[500, 1300]);
    let stones = [&stones[0], &stones[1]].map(|shot| {
        let light = shot
            .last("espirit_stoneremnant")
            .expect("the light of a stone");
        let place = on_stage(light.points[0]);
        (
            place[0],
            aside(shot, light.points[0], "npc_dota_earth_spirit_stone"),
        )
    });
    let rec = record_custom(
        setup_of("cogs", CLOCKWERK, [[0, 0], [900, 300]], 40),
        |_, _| {},
        |c, _| cast(c, CLOCKWERK, "rattletrap_power_cogs", Target::None),
        |_, _, _| {},
    );
    let (_, cogs) = film("cogs", &rec, &[900]);
    let standing = cogs[0].bodies.iter();
    let standing = standing.filter(|body| body.key == "npc_dota_rattletrap_cog" && body.is_whole);
    let lights = cogs[0].of("rattletrap_cog_ambient");
    let far = lights
        .iter()
        .map(|light| aside(&cogs[0], light.points[0], "npc_dota_rattletrap_cog"));
    let far = far.fold(0.0, f32::max);
    let counts = (standing.count(), lights.len());
    expect(
        (
            stones[1].0 - stones[0].0 > 200.0,
            stones.iter().all(|(_, aside)| *aside < 60.0),
            counts.0 == 8 && counts.0 == counts.1,
            far < 60.0,
        ),
        Expected::contract("each effect is with its unit", (true, true, true, true)),
    );
}

/// Who duels is painted, and so is who fights on as a ghost.
#[test]
fn who_duels_and_who_fights_on_as_a_ghost_are_painted() {
    const LEGION: &str = "npc_dota_hero_legion_commander";
    const KING: &str = "npc_dota_hero_skeleton_king";
    let _gpu = gpu_permit();
    let duel = record_custom(
        setup_of("duel", LEGION, [[-70, 0], [70, 0]], 60),
        |_, _| {},
        |c, _| {
            let foe = unit_by_key(c, VICTIM).id;
            cast(c, LEGION, "legion_commander_duel", Target::Unit(foe));
        },
        |_, _, _| {},
    );
    let (_, duel) = film("duel", &duel, &[900]);
    // Reincarnation brings him back from the first blow, and cools down when the next one falls.
    let blow = |c: &mut Client| {
        let target = Target::Unit(unit_by_key(c, KING).id);
        let hp = CheatHp::new(1).expect("one point of health");
        let vitals = CheatVitals::Hp(hp);
        setup(c, Cheat::SetVitals { target, vitals });
        let (amount, kind) = (CheatDamage::new(1000).expect("a blow"), DamageKind::Pure);
        setup(
            c,
            Cheat::Damage {
                target,
                amount,
                kind,
            },
        );
    };
    let ghost = record_custom(
        setup_of("ghost", KING, [[0, 0], [900, 300]], 160),
        |_, _| {},
        |c, _| blow(c),
        |tick, c, _| {
            if tick == 115 {
                blow(c);
            }
        },
    );
    let (_, ghost) = film("ghost", &ghost, &[4600]);
    let painted = [
        duel[0].of("status_effect_legion_commander_duel").len(),
        ghost[0].of("status_effect_wraithking_ghosts").len(),
    ];
    expect(
        painted,
        Expected::contract("both who duel, and the one ghost", [2, 1]),
    );
}

/// Public matches have it cross its 1075 units at 1612 a second: its written 1200 is how fast the
/// edge goes that starts 275 units ahead.
#[test]
fn the_wave_of_a_mage_flies_as_fast_and_as_far_as_in_public_matches() {
    const LINA: &str = "npc_dota_hero_lina";
    const WAVE: &str = "lina_spell_dragon_slave";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("dragon_slave", LINA, [[-500, 0], [900, 300]], 60),
        |_, _| {},
        |c, _| {
            let aim = Target::Pos(vec2_stage([500, 0]));
            cast(c, LINA, "lina_dragon_slave", aim);
        },
        |_, _, _| {},
    );
    let (_, shots) = film("dragon_slave", &rec, &[600, 900, 1150]);
    let told = [0, 1].map(|shot| shots[shot].last(WAVE).map(|wave| wave.points[1]));
    let places = shots
        .iter()
        .map(|shot| shot.missiles_of("lina_dragon_slave").first().copied());
    let places: Vec<_> = places.collect();
    let is_as_fast = |told: Option<[f32; 3]>| {
        told.is_some_and(|told| (told[0] - 1612.0).abs() < 15.0 && told[1].abs() < 15.0)
    };
    expect(
        (
            told.map(is_as_fast),
            places[0].is_some(),
            places[2].is_none(),
        ),
        Expected::contract(
            "1612 a second, and over within 0.67 of one",
            ([true, true], true, true),
        ),
    );
}
