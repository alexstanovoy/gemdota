//! What a match tells besides casts and hits, and what shows for it: a death, a kill, a gift, a
//! shrine that is taken, and how one modifier looks different by who wears it and what is learned.
use super::{
    deterministic_capture::native_harness,
    fx_mechanisms::{Recorded, VICTIM, ally_by_key, record_custom, record_match},
    fx_rows::{Shot, cast, film_at, on_stage, setup_of},
    gpu_permit,
    pack_cache::ensure_dual_pack,
};
use dotaoss_proto::{Cheat, CheatGameTime, CheatHp, CheatVitals, ItemId, Target, Vec2};
use gemdota_cooker::{CookOptions, HeroSelection, MapChoice};
use gemdota_engine::api::Action;
use gemdota_testkit::{
    Client, Expected,
    capture::spells::STAGE,
    expect, resolve_dota_dir,
    stage::{
        dist2d, hero_id, item_slot_of, order, settle_brief as settle, setup, unit_by_key,
        vec2_stage,
    },
};
use std::{path::PathBuf, sync::OnceLock};

const JAKIRO: &str = "npc_dota_hero_jakiro";
const LINA: &str = "npc_dota_hero_lina";
const OMNIKNIGHT: &str = "npc_dota_hero_omniknight";
const RIKI: &str = "npc_dota_hero_riki";
const SILENCER: &str = "npc_dota_hero_silencer";

fn pack_dir() -> &'static PathBuf {
    static PACK: OnceLock<PathBuf> = OnceLock::new();
    PACK.get_or_init(|| {
        let heroes = [VICTIM, JAKIRO, LINA, OMNIKNIGHT, RIKI, SILENCER];
        let heroes = heroes.map(str::to_owned).to_vec();
        let mut options = CookOptions::for_map(
            resolve_dota_dir(),
            MapChoice::Dota,
            HeroSelection::List(heroes),
        );
        options.extra_templates.extend(
            ["npc_dota_xp_fountain", "npc_dota_creep_badguys_melee"]
                .into_iter()
                .map(str::to_owned),
        );
        options.extra_items.insert("item_lifesteal".to_owned());
        options.include_audio = false;
        options.include_all_units = false;
        options.tier = native_harness().asset_tier();
        ensure_dual_pack(&options)
    })
}

fn film(id: &str, rec: &Recorded, moments: &[u32]) -> Vec<Shot> {
    film_at(STAGE, pack_dir(), id, rec, moments).1
}

fn friend(c: &mut Client, v: &mut Client, hero: &str, at: [i32; 2]) {
    let (hero, at) = (hero_id(hero), vec2_stage(at));
    let enemy = false;
    setup(c, Cheat::CreateHero { hero, enemy, at });
    settle(c, v);
}

/// Whether the last effect of a name is drawn, and how far its first point is from a place.
fn seen_at(shot: &Shot, name: &str, place: [f32; 2]) -> Option<f32> {
    let effect = shot.last(name)?;
    let off = dist2d(on_stage(effect.points[0]), place);
    (shot.drawn(name) > 0).then_some(off)
}

fn is_near(off: Option<f32>) -> bool {
    off.is_some_and(|off| off < 40.0)
}

/// The match has nothing of who is dead, so it is where they last stood.
#[test]
fn a_hero_dies_in_a_way_of_its_own_where_it_stood() {
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("lina_dies", LINA, [[-100, 0], [900, 300]], 60),
        |_, _| {},
        |c, _| setup(c, Cheat::Suicide),
        |_, _, _| {},
    );
    let shots = film("lina_dies", &rec, &[400, 1200, 1900]);
    let died = seen_at(&shots[0], "lina_death", [-100.0, 0.0]);
    expect(
        (
            is_near(died),
            shots.iter().map(|shot| shot.of("lina_death").len()).max(),
        ),
        Expected::contract("one burst of flames where she stood", (true, Some(1))),
    );
}

/// Whoever is in it is easier to hurt, but only once that is learned.
#[test]
fn a_smoke_shows_on_who_is_in_it_only_with_the_shard_that_makes_it_hurt() {
    const WEAKER: &str = "riki_smoke_screen_shard_debuff";
    let _gpu = gpu_permit();
    let seen = [("smoke", false), ("smoke_with_shard", true)].map(|(id, has_shard)| {
        let rec = record_custom(
            setup_of(id, RIKI, [[-250, 0], [150, 0]], 60),
            |c, v| {
                if has_shard {
                    setup(c, Cheat::ToggleUpgrade { scepter: false });
                    settle(c, v);
                }
            },
            |c, _| {
                let aim = Target::Pos(vec2_stage([150, 0]));
                cast(c, RIKI, "riki_smoke_screen", aim);
            },
            |_, _, _| {},
        );
        let shots = film(id, &rec, &[1500]);
        let weaker = seen_at(&shots[0], WEAKER, shots[0].body(VICTIM));
        (is_near(weaker), shots[0].drawn("riki_smokebomb") > 0)
    });
    expect(
        seen,
        Expected::contract(
            "the same smoke, and what weakens only with the shard",
            [(false, true), (true, true)],
        ),
    );
}

#[test]
fn an_angel_guards_who_called_it_in_another_way_than_their_friends() {
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("angels", OMNIKNIGHT, [[-150, 0], [900, 300]], 60),
        |c, v| friend(c, v, LINA, [150, 0]),
        |c, _| cast(c, OMNIKNIGHT, "omniknight_guardian_angel", Target::None),
        |_, _, _| {},
    );
    let shots = film("angels", &rec, &[1200]);
    let [shot] = &shots[..] else {
        panic!("one picture");
    };
    let on = |name: &str, key: &str| is_near(seen_at(shot, name, shot.body(key)));
    expect(
        [
            on("omniknight_guardian_angel_omni", OMNIKNIGHT),
            on("omniknight_guardian_angel_halo_buff", OMNIKNIGHT),
            on("omniknight_guardian_angel_ally", LINA),
            on("omniknight_guardian_angel_wings_buff", LINA),
            shot.of("omniknight_guardian_angel_omni").len() == 1,
            shot.of("omniknight_guardian_angel_ally").len() == 1,
        ],
        Expected::contract("a halo for one and wings for the other", [true; 6]),
    );
}

#[test]
fn a_gift_goes_from_who_gives_it_to_who_gets_it() {
    const GIFT: &str = "generic_item_spell_caster";
    const MANGO: &str = "item_enchanted_mango";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("mango", OMNIKNIGHT, [[-150, 0], [900, 300]], 60),
        |c, v| {
            friend(c, v, LINA, [150, 0]);
            let item: ItemId = dotaoss_core::item_by_key(MANGO).expect("a mango");
            setup(c, Cheat::Item { item });
            settle(c, v);
        },
        |c, _| {
            let friend = ally_by_key(c, LINA, OMNIKNIGHT).id;
            let slot = item_slot_of(unit_by_key(c, OMNIKNIGHT), MANGO);
            order(c, Action::Use(slot, Target::Unit(friend)));
        },
        |_, _, _| {},
    );
    let shots = film("mango", &rec, &[200, 400]);
    let ends = shots.iter().find_map(|shot| {
        let gift = shot.last(GIFT).filter(|_| shot.drawn(GIFT) > 0)?;
        let ends = [(0, OMNIKNIGHT), (1, LINA)];
        Some(ends.map(|(point, key)| dist2d(on_stage(gift.points[point]), shot.body(key)) < 40.0))
    });
    expect(
        ends,
        Expected::contract("from one to the other", Some([true; 2])),
    );
}

/// The stack grows on who takes it only after the one it is taken from is gone from the match.
#[test]
fn what_a_death_gives_flies_from_where_its_victim_stood() {
    const TAKEN: &str = "silencer_last_word_steal";
    const LOSS: &str = "silencer_last_word_victim_count";
    const GAIN: &str = "silencer_last_word_steal_count";
    let _gpu = gpu_permit();
    let rec = record_custom(
        setup_of("brain_drain", SILENCER, [[-200, 0], [200, 0]], 60),
        |_, _| {},
        |_, v| setup(v, Cheat::Suicide),
        |_, _, _| {},
    );
    let shots = film("brain_drain", &rec, &[300, 500]);
    let from = shots.iter().find_map(|shot| {
        let taken = shot.last(TAKEN).filter(|_| shot.drawn(TAKEN) > 0)?;
        let ends = [(0, shot.body(SILENCER)), (1, [200.0, 0.0])];
        Some(ends.map(|(point, place)| dist2d(on_stage(taken.points[point]), place) < 40.0))
    });
    let told = [(LOSS, [200.0, 0.0]), (GAIN, shots[0].body(SILENCER))];
    let told = told.map(|(name, place)| is_near(seen_at(&shots[0], name, place)));
    // Neither is lost inside the body that it is told of.
    let floor = shots[0]
        .last(TAKEN)
        .map_or(f32::MAX, |taken| taken.points[1][2]);
    let is_over = shots[0]
        .last(LOSS)
        .is_some_and(|loss| loss.points[0][2] > floor + 50.0);
    expect(
        (from, told, is_over),
        Expected::contract(
            "from one to the other, and how much over both",
            (Some([true; 2]), [true; 2], true),
        ),
    );
}

/// It glows for as long as nobody has taken what it holds, and goes out with a light of its own.
#[test]
fn a_shrine_glows_until_somebody_takes_what_it_holds() {
    const GLOW: &str = "experience_shrine_ambient";
    const TAKEN: &str = "experience_shrine_ambient_endcap";
    /// From when somebody steps up to it, in ticks of the match.
    const STEPS_UP: u32 = 30;
    let shrine = dotaoss_core::DOTA_SHRINES[0];
    let _gpu = gpu_permit();
    let rec = record_match(
        setup_of("shrine", LINA, [[0, 0], [900, 300]], 260),
        |c, v| {
            // They are ready anew every seven minutes.
            let seconds = CheatGameTime::new(14 * 60 - 1).expect("a time of the match");
            setup(c, Cheat::SetGameTime { seconds });
            for _ in 0..45 {
                Client::step(c, v);
            }
        },
        |_, _| {},
        |tick, c, _| {
            if tick == STEPS_UP {
                let at = shrine + Vec2::from_ints(0, -150);
                setup(c, Cheat::Teleport { at });
            }
        },
    );
    let place = [shrine.x, shrine.y].map(|axis| axis.to_f32() as i32);
    let looks_at =
        place.map(|axis| axis - (gemdota_testkit::capture::world_actors::on_map([0; 2])[0]));
    let moments: Vec<u32> = (0..8).map(|second| 500 + second * 1000).collect();
    let (_, shots) = film_at(looks_at, pack_dir(), "shrine", &rec, &moments);
    let glows: Vec<_> = shots.iter().map(|shot| shot.drawn(GLOW) > 0).collect();
    let out = glows.iter().position(|glows| !glows).unwrap_or(0);
    expect(
        (
            glows[0],
            out > 1 && glows[out..].iter().all(|glows| !glows),
            shots.iter().map(|shot| shot.of(TAKEN).len()).max(),
        ),
        Expected::contract(
            "until it is taken, and only one light",
            (true, true, Some(1)),
        ),
    );
}

/// A killing blow whose victim leaves the match still shows where it stood and by what it was.
#[test]
fn a_killing_blow_shows_where_its_victim_stood_and_by_what_it_was() {
    const CREEP: &str = "npc_dota_creep_badguys_melee";
    const BLAST: &str = "jakiro_liquid_fire_explosion";
    const DRAIN_CREEP: &str = "generic_lifesteal_lanecreeps";
    const DRAIN_HERO: &str = "generic_lifesteal";
    let _gpu = gpu_permit();
    let victim_pos = std::cell::Cell::new([0.0f32; 2]);
    let rec = record_custom(
        setup_of("killing_blow", JAKIRO, [[-180, 0], [900, 300]], 60),
        |c, v| {
            let item = dotaoss_core::item_by_key("item_lifesteal").expect("lifesteal");
            setup(c, Cheat::Item { item });
            let at = vec2_stage([80, 0]);
            setup(c, Cheat::CreateCreeps { enemy: true, at });
            settle(c, v);
            let creep = unit_by_key(c, CREEP).id;
            let hp = CheatHp::new(1).expect("one point of health");
            setup(
                c,
                Cheat::SetVitals {
                    target: Target::Unit(creep),
                    vitals: CheatVitals::Hp(hp),
                },
            );
            settle(c, v);
        },
        |c, _| {
            let (creep, pos) = {
                let unit = unit_by_key(c, CREEP);
                (unit.id, unit.pos)
            };
            victim_pos.set(on_stage([pos.x.to_f32(), pos.y.to_f32(), 0.0]));
            cast(c, JAKIRO, "jakiro_liquid_fire", Target::Unit(creep));
        },
        |_, _, _| {},
    );
    let shots = film("killing_blow", &rec, &[500, 750, 950, 1200]);
    let stood = victim_pos.get();
    let hit = shots.iter().any(|shot| {
        seen_at(shot, BLAST, stood).is_some_and(|off| off < 140.0)
            && shot.drawn(DRAIN_CREEP) > 0
            && shot.of(DRAIN_HERO).is_empty()
    });
    expect(
        hit,
        Expected::contract(
            "explosion where the dead creep stood and lane-creep lifesteal only",
            true,
        ),
    );
}
