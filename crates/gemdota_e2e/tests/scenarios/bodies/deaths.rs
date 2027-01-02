//! What bodies show when a hero or unit falls.
use super::stage::{Film, Stage};
use dotaoss_proto::{Cheat, EntityId, HeroId, Target, Vec2};
use gemdota_engine::api::{Action, InstanceKey};
use gemdota_testkit::{Expected, expect};

fn hero(key: &str) -> HeroId {
    dotaoss_core::hero_by_key(key).unwrap_or_else(|| panic!("stock hero {key}"))
}

const fn key_of(unit: EntityId) -> InstanceKey {
    InstanceKey {
        slot: unit.index(),
        generation: unit.generation(),
    }
}

/// A hero falls in front of Sven. Returns the stage, recorded film, and mean pixel differences
/// against bare ground at each requested tick after the killing blow.
fn fall(foe_key: &str, ticks: [usize; 3]) -> (Stage, Film, [f32; 3]) {
    let mut stage = Stage::alone(HeroId::SVEN);
    let mid = stage.spot([350, 0]);
    stage.focus(mid);
    stage.ticks(20);
    let bare = stage.screen.picture();
    let foe = stage.summon(hero(foe_key), true, [700, 0]);
    stage.cheat(Cheat::LevelBots { count: 29 });
    stage.ticks(40);
    let spot = stage.unit(foe).pos;
    stage.forget();
    stage.cheat(Cheat::Destroy {
        target: Target::Unit(foe),
    });
    let mut film = Film::default();
    let mut passed = 0;
    let left = ticks.map(|tick| {
        stage.record_ticks(tick - passed, &mut film);
        passed = tick;
        stage.differs(&bare, spot, 90)
    });
    stage.expect_aloud(0.05);
    (stage, film, left)
}

/// Whether the spot where Io stood is one even blue disc unlike the ground beside it.
fn is_disc(stage: &Stage, stood: Vec2) -> bool {
    let [cx, cy] = stage.pixel_of(stood, 130);
    let [width, height] = stage.screen.size;
    let picture = stage.screen.picture();
    let blue = |x: u32, y: u32| {
        let px = ((y.min(height - 1) * width + x.min(width - 1)) * 4) as usize;
        i32::from(picture[px + 2]) - i32::from(picture[px])
    };
    let inside = (0..20)
        .filter(|step| blue(cx.saturating_sub(10) + step, cy) > 40)
        .count();
    let beside = (0..20)
        .filter(|step| blue(cx.saturating_sub(90) + step, cy) > 40)
        .count();
    inside > 15 && beside < 5
}

#[test]
#[ignore = "red: GD-G01-012: nothing starts the skull and the blood of a fallen hero"]
fn a_hero_that_falls_leaves_a_skull_and_a_pool_of_blood() {
    let mut stage = Stage::against(hero("npc_dota_hero_antimage"), HeroId::AXE, [140, 0]);
    let foe = stage.foe().id;
    stage.set_hp(foe, 20);
    stage.ticks(2);
    stage.forget();
    stage.order(Action::Attack(Target::Unit(foe)));
    let film = stage.film_ticks(60);
    stage.expect_aloud(0.05);
    let cries = stage.heard_prefix("axe_axe_death");
    let impact = stage.heard_prefix("BodyImpact_Common");
    expect(
        (cries, impact > 0),
        Expected::contract(
            "Axe's death cry plays once and his body hits the ground",
            (1, true),
        ),
    );
    let shown =
        ["default_kill_effect.vpcf", "hero_bloodpool.vpcf"].map(|name| (name, film.saw(name)));
    expect(
        shown,
        Expected::contract(
            "a falling hero leaves both a kill skull and a blood pool",
            [
                ("default_kill_effect.vpcf", true),
                ("hero_bloodpool.vpcf", true),
            ],
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-002: what an effect leaves behind is not started once its bearer is dead"]
fn a_hero_killed_by_ice_blast_shatters() {
    let mut stage = Stage::against(
        hero("npc_dota_hero_ancient_apparition"),
        HeroId::AXE,
        [500, 0],
    );
    let foe = stage.foe().id;
    let fell = stage.foe().pos;
    let aim = stage.spot([250, 0]);
    stage.cast("ancient_apparition_ice_blast", Target::Pos(aim));
    stage.ticks(12);
    stage.cast("ancient_apparition_ice_blast_release", Target::None);
    stage.ticks(40);
    stage.forget();
    stage.set_hp(foe, 150);
    let film = stage.film_ticks(40);
    let is_dead = !stage.units().iter().any(|unit| unit.id == foe);
    let cries = stage.heard_prefix("axe_axe_death");
    stage.expect_aloud(0.05);
    expect(
        (is_dead, cries > 0),
        Expected::contract(
            "Ice Blast shatters Axe below a tenth of health",
            (true, true),
        ),
    );
    let [fx, fy] = [fell.x.to_f32(), fell.y.to_f32()];
    let shards = film.saw("ancient_apparition_ice_blast_death.vpcf");
    let near = film
        .points_of("ancient_apparition_ice_blast_death.vpcf")
        .iter()
        .any(|pts| (pts[0][0] - fx).hypot(pts[0][1] - fy) < 60.0);
    expect(
        (shards, near),
        Expected::contract(
            "Ice Blast shatter shards draw within 60 units of where Axe fell",
            (true, true),
        ),
    );
}

/// Whoever falls lies for two seconds from the blow, and sinks from then on even if still moving.
#[test]
#[ignore = "red: GD-G16-030: a body sinks only two seconds after the end of its fall"]
fn a_body_sinks_from_two_seconds_after_the_blow() {
    let mut stage = Stage::alone(HeroId::SVEN);
    let mid = stage.spot([350, 0]);
    stage.focus(mid);
    stage.ticks(20);
    let foe = stage.summon(hero("npc_dota_hero_pangolier"), true, [700, 0]);
    stage.cheat(Cheat::LevelBots { count: 29 });
    stage.ticks(40);
    let spot = stage.unit(foe).pos;
    let ground = stage
        .screen
        .presenter
        .client()
        .terrain()
        .height_at(spot)
        .to_f32();
    stage.forget();
    stage.cheat(Cheat::Destroy {
        target: Target::Unit(foe),
    });
    stage.ticks(57);
    let at_1_9s = stage.actor_z(foe);
    stage.ticks(39);
    let at_3_2s = stage.actor_z(foe);
    stage.expect_aloud(0.05);
    expect(
        stage.heard_prefix("BodyImpact_Common") > 0,
        Expected::contract("the falling body is heard to hit the ground", true),
    );
    let on_ground_until_2s = at_1_9s.is_some_and(|z| z >= ground - 2.0);
    let sunk_after_3_2s = at_3_2s.is_none_or(|z| z < ground - 30.0);
    expect(
        (
            on_ground_until_2s,
            sunk_after_3_2s,
            ground,
            at_1_9s,
            at_3_2s,
        ),
        Expected::contract(
            "the body stays at ground height through 1.9 s after the blow and sinks below ground by 3.2 s",
            (true, true, ground, at_1_9s, at_3_2s),
        ),
    );
}

/// Phantom Lancer comes apart into light before he has hit the ground.
#[test]
#[ignore = "red: GD-G16-032: the body of Phantom Lancer lies there like any other"]
fn phantom_lancer_comes_apart_as_he_dies() {
    let (stage, film, [falls, _, gone]) = fall("npc_dota_hero_phantom_lancer", [9, 18, 40]);
    expect(
        stage.heard("Hero_PhantomLancer.Death"),
        Expected::contract("Phantom Lancer's death sound plays once", 1),
    );
    let seen =
        ["phantom_lancer_dying.vpcf", "phantom_lancer_death.vpcf"].map(|system| film.saw(system));
    let corpses = stage.screen.presenter.client().cast().active_corpse_count();
    expect(
        (seen, corpses, gone < falls / 3.0, gone, falls),
        Expected::contract(
            "both death light systems draw and no corpse remains of Phantom Lancer",
            ([true; 2], 0, true, gone, falls),
        ),
    );
}

/// Phoenix burns down in fire, with smoke and sparks.
#[test]
#[ignore = "red: GD-G16-033: Phoenix death fire draws zero particles because the dead hero has no model on its control point"]
fn phoenix_burns_down_as_it_dies() {
    let mut stage = Stage::alone(HeroId::SVEN);
    let mid = stage.spot([350, 0]);
    stage.focus(mid);
    let foe = stage.summon(hero("npc_dota_hero_phoenix"), true, [700, 0]);
    stage.ticks(30);
    stage.forget();
    stage.cheat(Cheat::Destroy {
        target: Target::Unit(foe),
    });
    let film = stage.film_ticks(60);
    expect(
        film.saw("phoenix_death.vpcf"),
        Expected::contract("Phoenix's death fire draws particles", true),
    );
}

/// Somebody who dies cries out once, loses their hero bar, and comes back whole four seconds later.
#[test]
fn a_hero_dies_and_comes_back() {
    let mut stage = Stage::against(hero("npc_dota_hero_primal_beast"), HeroId::AXE, [900, 0]);
    stage.cheat(Cheat::Suicide);
    stage.ticks(20);
    expect(
        (
            stage.heard_prefix("primal_beast_primal_death"),
            stage.hero_bars(),
        ),
        Expected::contract("death cry plays once and only Axe keeps a hero bar", (1, 1)),
    );
    stage.ticks(130);
    stage.expect_aloud(0.05);
    expect(
        (stage.own().hp > 0, stage.hero_bars()),
        Expected::contract(
            "the hero respawns alive with both hero bars back",
            (true, 2),
        ),
    );
}

/// Phantom Assassin is gone as soon as her fall ends.
#[test]
#[ignore = "red: GD-G16-044: the body of Phantom Assassin lies there after her fall"]
fn phantom_assassin_is_gone_when_her_fall_ends() {
    let (stage, _, [_, falls, gone]) = fall("npc_dota_hero_phantom_assassin", [20, 46, 66]);
    expect(
        stage.heard_prefix("phantom_assassin_phass_death"),
        Expected::contract("Phantom Assassin's death voice line plays once", 1),
    );
    expect(
        (gone < falls / 3.0, gone, falls),
        Expected::contract(
            "nothing of Phantom Assassin remains on the ground after 2.2 seconds",
            (true, gone, falls),
        ),
    );
}

#[test]
#[ignore = "red: GD-G17-040: Pudge falls with a thud and without the dust of the same moment"]
fn pudge_is_heard_to_fall_and_raises_dust() {
    let mut stage = Stage::alone(hero("npc_dota_hero_pudge"));
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(60);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("BodyImpact_Common.Heavy"),
        Expected::contract("Pudge's heavy fall thud plays once", 1),
    );
    expect(
        film.saw("pudge_death_dust"),
        Expected::contract("dust rises as Pudge hits the ground", true),
    );
}

#[test]
#[ignore = "red: GD-G19-022: the effect of the death of Shadow Fiend is not drawn"]
fn shadow_fiend_dies_in_an_effect_of_his_own() {
    let mut stage = Stage::against(
        hero("npc_dota_hero_nevermore"),
        hero("npc_dota_hero_pudge"),
        [700, 0],
    );
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(45);
    stage.expect_aloud(0.05);
    expect(
        film.saw("nevermore_death"),
        Expected::contract("Shadow Fiend bursts in his own death effect", true),
    );
}

#[test]
#[ignore = "red: GD-G19-034: Timbersaw falls apart without fire, smoke or sparks"]
fn timbersaw_falls_apart_in_fire_and_smoke() {
    let mut stage = Stage::against(
        hero("npc_dota_hero_shredder"),
        hero("npc_dota_hero_pudge"),
        [700, 0],
    );
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(45);
    stage.expect_aloud(0.05);
    expect(
        stage.heard_prefix("Hero_Shredder.Death_") > 0,
        Expected::contract("Timbersaw is heard to fall apart", true),
    );
    expect(
        film.saw("shredder_death"),
        Expected::contract("Timbersaw's death effect draws fire and smoke", true),
    );
}

#[test]
#[ignore = "red: GD-G21-016: every hero that falls leaves a body, also one that has none to leave"]
fn spectre_falls_without_a_body() {
    let mut stage = Stage::alone(HeroId::SPECTRE);
    stage.cheat(Cheat::Suicide);
    stage.ticks(15);
    stage.expect_heard(&[("Hero_Spectre.Death", 1)]);
    let bodies = stage.screen.presenter.client().cast().active_corpse_count();
    expect(
        bodies,
        Expected::contract("Spectre leaves no corpse half a second after falling", 0),
    );
}

#[test]
#[ignore = "red: GD-G22-035: the demon form ends at a death without its burst"]
fn demon_form_ends_in_a_burst_at_a_death() {
    let mut stage = Stage::against(hero("npc_dota_hero_terrorblade"), HeroId::AXE, [900, 0]);
    stage.cast("terrorblade_metamorphosis", Target::None);
    stage.ticks(60);
    stage.forget();
    stage.cheat(Cheat::Suicide);
    let film = stage.film_ticks(50);
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_Terrorblade.Death") > 0,
        Expected::contract("Terrorblade's death sound is heard", true),
    );
    expect(
        film.saw("terrorblade_metamorphosis_transform_end"),
        Expected::contract(
            "Metamorphosis ends in its transform-end burst on death",
            true,
        ),
    );
}

#[test]
fn demon_form_dies_as_terrorblade() {
    let mut stage = Stage::against(hero("npc_dota_hero_terrorblade"), HeroId::AXE, [900, 0]);
    stage.cast("terrorblade_metamorphosis", Target::None);
    stage.ticks(45);
    stage.forget();
    stage.cheat(Cheat::Suicide);
    stage.ticks(64);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard("Hero_Terrorblade.Death"),
            stage.heard("Hero_Terrorblade.morph_Death"),
        ),
        Expected::contract(
            "Terrorblade falls with his own death sound and not morph_Death",
            (1, 0),
        ),
    );
}

#[test]
#[ignore = "red: GD-G23-006: a hero is not drawn on the very frame it dies on"]
fn a_hero_that_dies_is_drawn_on_every_frame_of_its_fall() {
    let mut stage = Stage::against(HeroId::VENGEFUL_SPIRIT, HeroId::AXE, [500, 0]);
    let foe = stage.foe().id;
    let key = key_of(foe);
    expect(
        stage.screen.presenter.body_of(key)[0],
        Expected::contract("Axe is drawn while alive", true),
    );
    stage.cheat(Cheat::Destroy {
        target: Target::Unit(foe),
    });
    let mut unseen = Vec::new();
    for _ in 0..30 {
        stage.ticks(1);
        if !stage.screen.presenter.body_of(key)[0] {
            unseen.push(stage.tick());
        }
    }
    stage.expect_aloud(0.05);
    expect(
        stage.heard_prefix("axe_axe_death"),
        Expected::contract("Axe's death cry plays once", 1),
    );
    expect(
        unseen,
        Expected::contract(
            "a dying hero stays drawn on every frame of its fall",
            Vec::<u32>::new(),
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-002: the body of Io lies about as a solid ball"]
fn nothing_solid_is_left_of_io_when_it_dies() {
    let mut stage = Stage::demo(HeroId::WISP);
    let stood = stage.own().pos;
    let before = stage.screen.picture();
    stage.cheat(Cheat::Suicide);
    stage.ticks(60);
    stage.expect_aloud(0.05);
    expect(
        (
            stage.heard_prefix("wisp_death") > 0,
            before != stage.screen.picture(),
        ),
        Expected::contract(
            "Io plays its death sound and the frame updates",
            (true, true),
        ),
    );
    expect(
        is_disc(&stage, stood),
        Expected::contract(
            "Io leaves no solid blue disc on the ground once dead",
            false,
        ),
    );
}

#[test]
#[ignore = "red: GD-G25-020: the body of whoever is to reincarnate is gone at once"]
fn wraith_king_lies_where_he_fell_until_he_rises() {
    let mut stage = Stage::against(HeroId::WRAITH_KING, HeroId::AXE, [500, 0]);
    stage.cheat(Cheat::Refresh);
    stage.ticks(4);
    stage.forget();
    let fell = stage.own().pos;
    stage.cheat(Cheat::Suicide);
    let lies = [20, 20].map(|wait| {
        stage.ticks(wait);
        let mut bodies = stage.screen.presenter.client().cast().corpse_positions();
        bodies.any(|body| {
            let dx = body.x.to_int() - fell.x.to_int();
            let dy = body.y.to_int() - fell.y.to_int();
            dx.abs() < 100 && dy.abs() < 100
        })
    });
    stage.expect_aloud(0.05);
    expect(
        stage.heard("Hero_SkeletonKing.Reincarnate"),
        Expected::contract("Reincarnation sound plays once", 1),
    );
    expect(
        lies,
        Expected::contract(
            "Wraith King's body lies where he fell while Reincarnation regroups",
            [true; 2],
        ),
    );
}
