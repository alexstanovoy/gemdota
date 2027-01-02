//! What Ancient Apparition shows and sounds like.
use super::super::duel::{Aim, Duel};
use dotaoss_proto::{AbilityId, Cheat, CheatHp, CheatVitals, HeroId, Inflictor, Target, Vec2};
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

#[test]
#[ignore = "red: GD-G01-001: Ice Blast tracer, ball, marker, and explosion are not told to the client and it lands silently"]
fn ice_blast_shows_its_tracer_its_ball_and_its_burst_and_is_heard_to_land() {
    let mut duel = Duel::against(HeroId::ANCIENT_APPARITION, HeroId::AXE, [600, 0]);
    let foe = duel.foe.expect("a foe");
    let aimed = duel.read(foe, |unit| unit.pos);

    duel.cast("ancient_apparition_ice_blast", Aim::UnderFoe);
    let mut initial = false;
    let mut final_ball = false;
    let mut marker_pos = None;
    let mut explode_pos = None;

    let mut sample = |duel: &mut Duel, ticks: usize| {
        for _ in 0..ticks {
            duel.ticks(1);
            if duel
                .screen
                .drawn("ancient_apparition_ice_blast_initial.vpcf")
                > 0
            {
                initial = true;
            }
            if duel.screen.drawn("ancient_apparition_ice_blast_final.vpcf") > 0 {
                final_ball = true;
            }
            if marker_pos.is_none() {
                marker_pos = duel
                    .screen
                    .effects("ancient_apparition_ice_blast_marker.vpcf")
                    .into_iter()
                    .find(|effect| effect_drawn(effect) > 0)
                    .map(|effect| effect.points[0]);
            }
            if explode_pos.is_none() {
                explode_pos = duel
                    .screen
                    .effects("ancient_apparition_ice_blast_explode.vpcf")
                    .into_iter()
                    .find(|effect| effect_drawn(effect) > 0)
                    .map(|effect| effect.points[0]);
            }
        }
    };

    sample(&mut duel, 12);
    duel.cast("ancient_apparition_ice_blast_release", Aim::Nobody);
    sample(&mut duel, 42);

    let blast = AbilityId::from_key("ancient_apparition_ice_blast").map(Inflictor::Ability);
    let debuffed = duel.read(foe, |unit| {
        unit.effects.iter().any(|effect| effect.inflictor == blast)
    });
    expect(
        debuffed,
        Expected::contract("the blast lands and leaves its frostbite debuff", true),
    );
    expect(
        (
            duel.screen.peak() > 0.05,
            duel.screen
                .heard("Hero_Ancient_Apparition.IceBlast.Tracker")
                > 0,
        ),
        Expected::contract("the tracker cast is heard aloud", (true, true)),
    );

    let marker_at_aim = marker_pos.is_some_and(|spot| distance(spot, aimed) < 100.0);
    let burst_at_marker = match (marker_pos, explode_pos) {
        (Some(marker), Some(explode)) => {
            (explode[0] - marker[0]).hypot(explode[1] - marker[1]) < 100.0
        }
        _ => false,
    };
    let landed = duel.screen.heard("Hero_Ancient_Apparition.IceBlast.Target") > 0;
    expect(
        (initial, final_ball, marker_at_aim, burst_at_marker, landed),
        Expected::contract(
            "tracer, ball, marker at aim, explosion at marker, and landing sound all occur",
            (true, true, true, true, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-004: no row binds the sound of Cold Feet freezing its victim"]
fn cold_feet_that_freeze_are_heard() {
    let mut duel = Duel::against(HeroId::ANCIENT_APPARITION, HeroId::AXE, [500, 0]);
    duel.cast("ancient_apparition_cold_feet", Aim::Foe);

    let mut marked = 0;
    let mut frozen = 0;
    for _ in 0..150 {
        duel.ticks(1);
        marked = marked.max(duel.screen.drawn("ancient_apparition_cold_feet.vpcf"));
        frozen = frozen.max(
            duel.screen
                .drawn("ancient_apparition_cold_feet_frozen.vpcf"),
        );
    }

    expect(
        (marked > 0, frozen > 0, duel.screen.peak() > 0.05),
        Expected::contract(
            "Cold Feet mark and freeze effects are drawn and audio is audible",
            (true, true, true),
        ),
    );
    let cast_ticks = duel.screen.heard_at("Hero_Ancient_Apparition.ColdFeetCast");
    let cast_tick = *cast_ticks.first().expect("Cold Feet cast sound was heard");
    let freeze_ticks = duel
        .screen
        .heard_at("Hero_Ancient_Apparition.ColdFeetFreeze");
    let on_time =
        freeze_ticks.len() == 1 && freeze_ticks[0].saturating_sub(cast_tick).abs_diff(120) <= 3;
    expect(
        (freeze_ticks.len(), on_time),
        Expected::contract(
            "ColdFeetFreeze sounds once, 120 ticks (+/- 3) after the cast",
            (1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G01-003b: Ice Blast shatter plays even when the victim outlives the debuff"]
fn a_hero_that_outlives_ice_blast_does_not_shatter() {
    let mut duel = Duel::against(HeroId::ANCIENT_APPARITION, HeroId::AXE, [500, 0]);
    let foe = duel.foe.expect("a foe");
    duel.cast("ancient_apparition_ice_blast", Aim::UnderFoe);
    duel.ticks(12);
    duel.cast("ancient_apparition_ice_blast_release", Aim::Nobody);
    duel.ticks(40);

    let blast = AbilityId::from_key("ancient_apparition_ice_blast").map(Inflictor::Ability);
    let is_marked = |duel: &Duel| {
        duel.read(foe, |unit| {
            unit.effects.iter().any(|effect| effect.inflictor == blast)
        })
    };
    expect(
        is_marked(&duel),
        Expected::contract("Ice Blast leaves its debuff on Axe", true),
    );

    let mut shards = 0;
    for tick in 0..600 {
        if tick % 30 == 0 {
            duel.cheat(Cheat::SetVitals {
                target: Target::Unit(foe),
                vitals: CheatVitals::Hp(CheatHp::new(2_000).expect("valid hp")),
            });
        }
        duel.ticks(1);
        shards = shards.max(duel.screen.drawn("ancient_apparition_ice_blast_death.vpcf"));
        if !is_marked(&duel) {
            break;
        }
    }
    expect(
        is_marked(&duel),
        Expected::contract("the Ice Blast debuff expires", false),
    );

    for _ in 0..24 {
        duel.ticks(1);
        shards = shards.max(duel.screen.drawn("ancient_apparition_ice_blast_death.vpcf"));
    }

    let foe_alive = !duel
        .units(|unit| (unit.id == foe && unit.hp > 0).then_some(unit.id))
        .is_empty();
    expect(
        (foe_alive, duel.screen.peak() > 0.05),
        Expected::contract("Axe survives and audio played", (true, true)),
    );
    expect(
        shards,
        Expected::contract("Axe outlives Ice Blast and does not shatter", 0),
    );
}
