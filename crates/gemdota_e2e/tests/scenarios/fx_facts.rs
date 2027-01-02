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

fn hero_by(key: &str) -> dotaoss_proto::HeroId {
    dotaoss_core::hero_by_key(key).unwrap_or_else(|| panic!("stock hero {key}"))
}

fn dist_xy(point: [f32; 3], pos: Vec2) -> f32 {
    (point[0] - pos.x.to_f32()).hypot(point[1] - pos.y.to_f32())
}

#[test]
#[ignore = "red: GD-G01-018: nothing starts the flash when Aphotic Shield absorbs a blow"]
fn an_aphotic_shield_flashes_as_it_takes_a_blow() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{DamageKind, HeroId};

    let mut stage = Stage::against(hero_by("npc_dota_hero_abaddon"), HeroId::AXE, [500, 0]);
    let own = stage.own().id;
    let foe = stage.foe().id;
    stage.order(Action::Hold);
    stage.select(foe);
    stage.order(Action::Hold);
    stage.select(own);
    stage.ticks(4);
    stage.forget();
    stage.cast("abaddon_aphotic_shield", Target::Unit(own));
    let shield_film = stage.film_ticks(15);
    let hp_before = stage.own().hp;
    let abaddon_pos = stage.own().pos;
    stage.hit_by_foe(60, DamageKind::Pure);
    let hit_film = stage.film_ticks(15);
    let change = stage.own().hp - hp_before;
    stage.expect_aloud(0.05);
    expect(
        (
            change >= 0,
            shield_film.saw("abaddon_aphotic_shield.vpcf"),
            stage.heard("Hero_Abaddon.AphoticShield.Cast") > 0,
        ),
        Expected::contract(
            "Aphotic Shield absorbs the blow and its shield effect and sound run",
            (true, true, true),
        ),
    );
    let flash = hit_film.saw("abaddon_aphotic_shield_hit.vpcf");
    let placed = hit_film
        .points_of("abaddon_aphotic_shield_hit.vpcf")
        .iter()
        .any(|pts| dist_xy(pts[0], abaddon_pos) < 80.0 && (pts[1][0] - 64.0).abs() < 1.0);
    expect(
        (flash, placed),
        Expected::contract(
            "abaddon_aphotic_shield_hit draws with CP0 on Abaddon and CP1 radius 64",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-019: Borrowed Time heal leaves CP1 at the origin instead of on the attacker"]
fn a_blow_that_borrowed_time_turns_into_health_is_seen_to() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{DamageKind, HeroId};

    let mut stage = Stage::against(hero_by("npc_dota_hero_abaddon"), HeroId::AXE, [500, 0]);
    let own = stage.own().id;
    stage.set_hp(own, 1_500);
    stage.ticks(4);
    stage.forget();
    stage.cast("abaddon_borrowed_time", Target::None);
    let cast_film = stage.film_ticks(20);
    let hp_before = stage.own().hp;
    let abaddon_pos = stage.own().pos;
    let attacker_pos = stage.foe().pos;
    stage.hit_by_foe(300, DamageKind::Pure);
    let hit_film = stage.film_ticks(20);
    let change = stage.own().hp - hp_before;
    stage.expect_aloud(0.05);
    expect(
        (
            change >= 250,
            cast_film.saw("abaddon_borrowed_time.vpcf"),
            stage.heard("Hero_Abaddon.BorrowedTime") > 0,
        ),
        Expected::contract(
            "Borrowed Time turns the blow into health with its aura and sound",
            (true, true, true),
        ),
    );
    let heal = hit_film.saw("abaddon_borrowed_time_heal.vpcf");
    let aimed = hit_film
        .points_of("abaddon_borrowed_time_heal.vpcf")
        .iter()
        .any(|pts| dist_xy(pts[0], abaddon_pos) < 80.0 && dist_xy(pts[1], attacker_pos) < 80.0);
    expect(
        (heal, aimed),
        Expected::contract(
            "abaddon_borrowed_time_heal draws with CP0 on Abaddon and CP1 on the attacker",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-008: Mana Break sparks without antimage_blade_hit on the blow"]
fn mana_that_a_blow_burns_throws_sparks() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(hero_by("npc_dota_hero_antimage"), HeroId::AXE, [140, 0]);
    let foe = stage.foe().id;
    let mana_before = stage.foe().mana;
    stage.order(Action::Attack(Target::Unit(foe)));
    let film = stage.film_ticks(52);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.foe().mana < mana_before,
            stage.heard("Hero_Antimage.Attack") > 0,
        ),
        Expected::contract("Anti-Mage strikes Axe and burns mana", (true, true)),
    );
    expect(
        (
            film.saw("generic_manaburn.vpcf"),
            film.saw("antimage_blade_hit"),
        ),
        Expected::contract(
            "Mana Break draws both generic_manaburn sparks and antimage_blade_hit",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-005: no row binds the sound of Mana Break"]
fn an_attack_that_breaks_mana_is_heard_to() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(hero_by("npc_dota_hero_antimage"), HeroId::AXE, [140, 0]);
    let foe = stage.foe().id;
    let mana_before = stage.foe().mana;
    stage.order(Action::Attack(Target::Unit(foe)));
    stage.ticks(62);
    let blows = stage.heard("Hero_Antimage.Attack");
    stage.expect_aloud(0.05);
    expect(
        (stage.foe().mana < mana_before, blows > 1),
        Expected::contract(
            "Anti-Mage lands multiple mana-burning attacks",
            (true, true),
        ),
    );
    expect(
        stage.heard("Hero_Antimage.ManaBreak"),
        Expected::contract("Mana Break sound plays on each mana-burning hit", blows),
    );
}

#[test]
fn arc_warden_bursts_as_he_dies() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::ARC_WARDEN);
    let stood = stage.own().pos;
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(60);
    stage.expect_aloud(0.05);
    expect(
        stage.heard_prefix("arc_warden_") > 0,
        Expected::contract("Arc Warden's death line is heard", true),
    );
    let near = film
        .points_of("arc_warden_death")
        .iter()
        .any(|pts| dist_xy(pts[0], stood) < 60.0);
    expect(
        (
            film.saw("arc_warden_death"),
            film.copies("arc_warden_death"),
            near,
        ),
        Expected::contract(
            "Arc Warden bursts once with arc_warden_death where he stood",
            (true, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G02-003: Flux starts the Tempest Double system on top of Arc Warden's own"]
fn his_own_flux_has_not_the_look_of_a_double() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::ARC_WARDEN, HeroId::SVEN, [300, -500]);
    let foe = stage.foe().id;
    let own = stage.own().id;
    stage.select(foe);
    stage.order(Action::Hold);
    stage.select(own);
    stage.ticks(10);
    stage.forget();
    stage.cast("arc_warden_flux", Target::Unit(foe));
    let film = stage.film_ticks(40);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_ArcWarden.Flux.Cast") > 0,
            stage.heard("Hero_ArcWarden.Flux.Target") > 0,
        ),
        Expected::contract("Flux cast and target sounds are heard", (true, true)),
    );
    expect(
        (
            film.copies("arc_warden_flux_tgt.vpcf"),
            film.copies("arc_warden_flux_tempest_tgt.vpcf"),
        ),
        Expected::contract(
            "Arc Warden's own Flux starts only arc_warden_flux_tgt and not the double's",
            (1, 0),
        ),
    );
}

#[test]
#[ignore = "red: GD-G04-002: no burst and no sound when spiderlings hatch"]
fn spiderlings_burst_out_of_a_dead_victim_and_are_heard() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{CheatHitDamage, DamageKind, HeroId};

    let mut stage = Stage::against(hero_by("npc_dota_hero_broodmother"), HeroId::AXE, [450, 0]);
    let foe = stage.foe().id;
    stage.cast("broodmother_spawn_spiderlings", Target::Unit(foe));
    stage.ticks(40);
    stage.forget();
    stage.cheat(Cheat::Hit {
        target: Target::Unit(foe),
        amount: CheatHitDamage::new(99_999).expect("killing blow"),
        kind: DamageKind::Pure,
        attributed: true,
    });
    let film = stage.film_ticks(15);
    stage.expect_aloud(0.05);
    expect(
        stage
            .unit_by_key("npc_dota_broodmother_spiderling")
            .is_some(),
        Expected::contract("spiderlings hatch from the slain victim", true),
    );
    expect(
        (
            film.saw("broodmother_spiderlings_spawn"),
            stage.heard("Hero_Broodmother.SpawnSpiderlings") > 0,
        ),
        Expected::contract(
            "hatching spiderlings draw their spawn burst and play SpawnSpiderlings",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G21-021: no row names the light in which neutral camp creeps spawn"]
fn the_creeps_of_a_camp_come_up_in_a_light() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::{HeroId, UnitKind};

    const MIDDLE: i32 = 9216;
    let camp = Vec2::from_ints(4649 + MIDDLE, -3699 + MIDDLE);
    let nearby = Vec2::from_ints(4650 + MIDDLE, -4500 + MIDDLE);
    let mut stage = Stage::in_practice(HeroId::SVEN);
    stage.cheat(Cheat::StartGame);
    stage.cheat(Cheat::SetGameTime {
        seconds: CheatGameTime::new(150).expect("noon"),
    });
    stage.cheat(Cheat::Teleport { at: nearby });
    stage.focus(camp);
    stage.ticks(20);
    stage.forget();
    stage.cheat(Cheat::SpawnNeutrals);
    let film = stage.film_ticks(64);
    let creeps = stage
        .units()
        .into_iter()
        .filter(|unit| unit.kind == UnitKind::CreepNeutral)
        .count();
    expect(
        creeps > 0,
        Expected::contract("neutral creeps spawn into the watched camp", true),
    );
    expect(
        film.saw("radiant_creep_spawn.vpcf"),
        Expected::contract("spawning camp creeps draw radiant_creep_spawn", true),
    );
}

#[test]
#[ignore = "red: GD-G21-024: heroes with unique death effects do not draw them across the 17 filmed heroes"]
fn spectre_and_spirit_breaker_die_each_in_an_effect_of_their_own() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;
    use gemdota_engine::api::Action;

    // 1. Own hero death (Spectre): must draw its death effect without relying on teammate chime.
    let mut missed: Vec<(&'static str, &'static str)> = Vec::new();
    {
        let mut own_stage = Stage::alone(HeroId::SPECTRE);
        own_stage.cheat(Cheat::Suicide);
        let own_film = own_stage.film_ticks(45);
        own_stage.expect_heard(&[("Hero_Spectre.Death", 1)]);
        if !own_film.saw("spectre_death.vpcf") {
            missed.push(("npc_dota_hero_spectre", "spectre_death.vpcf"));
        }
    }

    // 2. Remaining 16 of the 17 filmed heroes with hero-specific death effects, slain as enemies.
    const ENEMY_DEATHS: [(&str, &str, bool); 16] = [
        ("npc_dota_hero_arc_warden", "arc_warden_death.vpcf", false),
        ("npc_dota_hero_grimstroke", "grimstroke_death.vpcf", false),
        ("npc_dota_hero_gyrocopter", "gyro_death.vpcf", false),
        ("npc_dota_hero_lina", "lina_death.vpcf", false),
        (
            "npc_dota_hero_phantom_lancer",
            "phantom_lancer_death.vpcf",
            false,
        ),
        ("npc_dota_hero_phoenix", "phoenix_death.vpcf", false),
        (
            "npc_dota_hero_spirit_breaker",
            "spirit_breaker_death.vpcf",
            false,
        ),
        ("npc_dota_hero_tiny", "tiny04_death.vpcf", false),
        ("npc_dota_hero_invoker", "invoker_death.vpcf", false),
        ("npc_dota_hero_wisp", "wisp_death.vpcf", false),
        (
            "npc_dota_hero_lycan",
            "lycan_shapeshift_death_fwd.vpcf",
            true,
        ),
        ("npc_dota_hero_nevermore", "nevermore_death.vpcf", false),
        ("npc_dota_hero_terrorblade", "terrorblade_death.vpcf", false),
        ("npc_dota_hero_shredder", "shredder_death.vpcf", false),
        ("npc_dota_hero_winter_wyvern", "wyvern_death.vpcf", false),
        (
            "npc_dota_hero_skeleton_king",
            "wraith_king_death.vpcf",
            false,
        ),
    ];

    for chunk in ENEMY_DEATHS.chunks(4) {
        let mut stage = Stage::alone(HeroId::SVEN);
        let own = stage.own().id;
        let focus_at = stage.spot([300, 0]);
        stage.focus(focus_at);
        stage.ticks(10);
        for &(hero_key, system, needs_wolf_form) in chunk {
            let foe_id = stage.summon(hero_by(hero_key), true, [500, 0]);
            if hero_key == "npc_dota_hero_tiny" || needs_wolf_form {
                stage.cheat(Cheat::LevelBots { count: 29 });
                stage.ticks(4);
                stage.select(foe_id);
                stage.order(Action::UnitCheat {
                    cheat: Cheat::MaxAbilities,
                    skip_own_hero: true,
                });
                stage.select(own);
                stage.ticks(6);
            }
            if needs_wolf_form {
                stage.cast_by(foe_id, "lycan_shapeshift", Target::None);
                stage.ticks(60);
            } else {
                stage.ticks(15);
            }
            stage.forget();
            stage.cheat(Cheat::Destroy {
                target: Target::Unit(foe_id),
            });
            let film = stage.film_ticks(45);
            if !film.saw(system) {
                missed.push((hero_key, system));
            }
            stage.ticks(20);
        }
    }

    expect(
        missed,
        Expected::contract(
            "all 17 filmed heroes draw their own death particle system when slain",
            Vec::<(&str, &str)>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-009: Tiny dies without his size-four rumble"]
fn tiny_falls_apart_into_rubble() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::alone(HeroId::TINY);
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(60);
    let rubble = film.drawn("tiny04_death");
    let rumble = stage.heard("Hero_Tiny.Death_04");
    expect(
        (rubble > 0, rumble > 0, rubble, rumble),
        Expected::contract(
            "max-level Tiny bursts into tiny04_death rubble with Hero_Tiny.Death_04",
            (true, true, rubble, rumble),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-010: Terrorblade dies without his flames"]
fn terrorblade_burns_up_as_he_dies() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(hero_by("npc_dota_hero_terrorblade"));
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(60);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Terrorblade.Death") > 0,
        Expected::contract("Terrorblade's death sound is heard", true),
    );
    expect(
        film.saw("terrorblade_death"),
        Expected::contract("Terrorblade bursts into terrorblade_death flames", true),
    );
}

#[test]
#[ignore = "red: GD-G22-027: turret spawn sparks fly at Tinker instead of where turrets land"]
fn turrets_stand_up_in_sparks_where_they_land() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(hero_by("npc_dota_hero_tinker"), HeroId::AXE, [550, 0]);
    stage.upgrade(true);
    stage.upgrade(false);
    let spot = stage.foe().pos;
    stage.forget();
    stage.cast("tinker_deploy_turrets", Target::Pos(spot));
    let film = stage.film_ticks(105);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Tinker.Turret.Deploy") > 0,
            stage.heard("Hero_TinkerTurret.Target") > 1,
            film.saw("tinker_turret_spawn"),
        ),
        Expected::contract(
            "turrets deploy, shoot Axe, and draw tinker_turret_spawn",
            (true, true, true),
        ),
    );
    let closest = film
        .points_of("tinker_turret_spawn")
        .iter()
        .map(|pts| dist_xy(pts[0], spot))
        .fold(f32::MAX, f32::min);
    expect(
        (closest < 250.0, closest),
        Expected::contract(
            "turret spawn sparks appear where the turrets land rather than on Tinker",
            (true, closest),
        ),
    );
}

#[test]
#[ignore = "red: GD-G22-032: Reflection mirror glares at Terrorblade instead of at the image"]
fn reflection_glares_where_the_image_appears() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(hero_by("npc_dota_hero_terrorblade"), HeroId::AXE, [500, 0]);
    let own_pos = stage.own().pos;
    let foe_pos = stage.foe().pos;
    stage.cast("terrorblade_reflection", Target::Pos(foe_pos));
    let film = stage.film_ticks(34);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Terrorblade.Reflection"),
            stage.units().iter().any(|unit| unit.is_illusion),
            film.saw("terrorblade_mirror_image"),
        ),
        Expected::contract(
            "Reflection sounds once, spawns an illusion, and draws terrorblade_mirror_image",
            (1, true, true),
        ),
    );
    let nearer_foe = film
        .points_of("terrorblade_mirror_image")
        .iter()
        .any(|pts| dist_xy(pts[0], foe_pos) < dist_xy(pts[0], own_pos));
    expect(
        nearer_foe,
        Expected::contract(
            "terrorblade_mirror_image appears at the foe's image rather than at Terrorblade",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G23-015: Serpent Wards appear without their spawn fire"]
fn serpent_wards_rise_out_of_fire() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(
        hero_by("npc_dota_hero_shadow_shaman"),
        HeroId::AXE,
        [450, 0],
    );
    let spot = stage.spot([250, 0]);
    stage.cast("shadow_shaman_mass_serpent_ward", Target::Pos(spot));
    let film = stage.film_ticks(45);
    stage.expect_heard(&[("Hero_ShadowShaman.SerpentWard", 1)]);
    let wards = stage
        .units()
        .into_iter()
        .filter(|unit| {
            unit.template
                .and_then(|template| template.key())
                .is_some_and(|key| key.contains("npc_dota_shadow_shaman_ward"))
        })
        .count();
    expect(wards, Expected::contract("ten Serpent Wards stand", 10));
    expect(
        film.saw("shadowshaman_ward_spawn"),
        Expected::contract("Serpent Wards rise in shadowshaman_ward_spawn fire", true),
    );
}

#[test]
#[ignore = "red: GD-G24-002: nothing bursts where a Plague Ward is planted"]
fn a_plague_ward_bursts_out_of_the_ground_as_it_is_heard_to_be_planted() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(hero_by("npc_dota_hero_venomancer"));
    let spot = stage.spot([300, -40]);
    stage.cast("venomancer_plague_ward", Target::Pos(spot));
    let film = stage.film_ticks(30);
    stage.expect_heard(&[("Hero_Venomancer.Plague_Ward", 1)]);
    expect(
        (
            stage
                .unit_by_key("npc_dota_venomancer_plague_ward")
                .is_some(),
            film.saw("venomancer_ward_cast.vpcf"),
        ),
        Expected::contract("Plague Ward is planted and cast arms draw", (true, true)),
    );
    expect(
        film.drawn_whole("venomancer_ward_spawn.vpcf") > 0,
        Expected::contract(
            "venomancer_ward_spawn draws whole where the ward bursts",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-011: one Familiar burst plays at Visage and none at his familiars"]
fn each_familiar_bursts_out_of_the_ground_where_it_is_heard_to_be_summoned() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(hero_by("npc_dota_hero_visage"));
    let spot = stage.spot([350, -40]);
    stage.cheat(Cheat::Teleport { at: spot });
    stage.ticks(20);
    stage.forget();
    stage.cast("visage_summon_familiars", Target::None);
    let film = stage.film_ticks(20);
    stage.expect_heard(&[("Hero_Visage.SummonFamiliars.Cast", 1)]);
    let familiars: Vec<_> = stage
        .units()
        .into_iter()
        .filter(|unit| {
            unit.template
                .and_then(|template| template.key())
                .is_some_and(|key| key.starts_with("npc_dota_visage_familiar"))
        })
        .collect();
    expect(
        familiars.len() >= 2,
        Expected::contract("Visage summons his familiars", true),
    );
    let bursts: Vec<[i32; 2]> = film
        .points_of("visage_summon_familiars.vpcf")
        .into_iter()
        .map(|pts| [pts[0][0].round() as i32, pts[0][1].round() as i32])
        .collect();
    let far = familiars
        .iter()
        .filter(|fam| {
            let [fx, fy] = [fam.pos.x.to_int(), fam.pos.y.to_int()];
            !bursts
                .iter()
                .any(|at| (at[0] - fx).abs() + (at[1] - fy).abs() < 60)
        })
        .count();
    expect(
        (!bursts.is_empty(), far, &bursts),
        Expected::contract(
            "each familiar has a summon burst within 60 units of where it spawns",
            (true, 0, &bursts),
        ),
    );
}

#[test]
#[ignore = "red: GD-G24-015: a bearer of Noxious Plague dies without its spread burst"]
fn a_bearer_of_the_plague_that_dies_bursts() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(hero_by("npc_dota_hero_venomancer"), HeroId::AXE, [450, 0]);
    let axe = stage.foe().id;
    let sven = stage.summon(HeroId::SVEN, true, [600, 100]);
    stage.cheat(Cheat::LevelBots { count: 29 });
    stage.ticks(20);
    stage.forget();
    stage.cast("venomancer_noxious_plague", Target::Unit(axe));
    stage.ticks(40);
    expect(
        stage.wears(axe, "modifier_venomancer_noxious_plague_primary"),
        Expected::contract("Axe carries Noxious Plague before dying", true),
    );
    stage.cheat(Cheat::Destroy {
        target: Target::Unit(axe),
    });
    let film = stage.film_ticks(26);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Venomancer.NoxiousPlague.Cast"),
            stage.heard("Hero_Venomancer.NoxiousPlague.Target") >= 1,
            stage.wears(sven, "modifier_venomancer_noxious_plague_primary"),
        ),
        Expected::contract(
            "Noxious Plague is heard and spreads onto Sven when Axe dies",
            (1, true, true),
        ),
    );
    expect(
        film.saw("venomancer_noxious_plague_spread.vpcf"),
        Expected::contract(
            "venomancer_noxious_plague_spread draws where Axe dies",
            true,
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-013: Reincarnation draws nothing where Wraith King fell"]
fn wraith_king_is_seen_to_rise_where_he_fell() {
    use super::bodies::stage::Stage;
    use dotaoss_proto::HeroId;

    let mut stage = Stage::against(HeroId::WRAITH_KING, HeroId::AXE, [500, 0]);
    stage.cheat(Cheat::Refresh);
    stage.ticks(4);
    stage.forget();
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(110);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_SkeletonKing.Reincarnate") > 0,
        Expected::contract("Reincarnation starts", true),
    );
    expect(
        (
            film.saw("wraith_king_reincarnate.vpcf"),
            stage.heard("Hero_SkeletonKing.Reincarnate.Stinger") > 0,
        ),
        Expected::contract(
            "wraith_king_reincarnate draws where he fell and the stinger plays",
            (true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-014: no effect goes with the death of Winter Wyvern"]
fn winter_wyvern_dies_with_a_breath_of_ice_and_a_word() {
    use super::bodies::stage::Stage;

    let mut stage = Stage::alone(hero_by("npc_dota_hero_winter_wyvern"));
    let own = stage.own().id;
    stage.cheat(Cheat::Destroy {
        target: Target::Unit(own),
    });
    let film = stage.film_ticks(60);
    stage.expect_aloud(0.05);
    expect(
        stage.heard_prefix("winter_wyvern_winwyv_death") > 0,
        Expected::contract("Winter Wyvern's death line is heard", true),
    );
    expect(
        film.saw("wyvern_death"),
        Expected::contract("wyvern_death draws when Winter Wyvern falls", true),
    );
}
