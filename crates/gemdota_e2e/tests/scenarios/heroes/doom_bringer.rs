//! What Doom shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    screen::at,
};
use dotaoss_proto::{
    Cheat, CheatHp, CheatVitals, ControlKind, HeroId, ModifierTicks, Target, Vec2,
};
use gemdota_engine::api::Action;
use gemdota_present::capture::EffectSnapshot;
use gemdota_testkit::{Expected, expect};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

fn changed_world_pixels(before: &[u8], after: &[u8], [width, height]: [u32; 2]) -> usize {
    let (x0, x1) = (width / 6, width * 99 / 100);
    let (y0, y1) = (height / 18, height * 3 / 4);
    before
        .as_chunks::<4>()
        .0
        .iter()
        .zip(after.as_chunks::<4>().0)
        .enumerate()
        .filter(|&(index, (a, b))| {
            let (x, y) = (index as u32 % width, index as u32 / width);
            (x0..x1).contains(&x)
                && (y0..y1).contains(&y)
                && (0..3).map(|c| u32::from(a[c].abs_diff(b[c]))).sum::<u32>() > 60
        })
        .count()
}

fn rest(duel: &mut Duel) {
    duel.cheat(Cheat::Refresh);
    if let Some(foe) = duel.foe {
        let max_hp = duel.read(foe, |unit| unit.max_hp);
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(CheatHp::new(max_hp).expect("valid hp")),
        });
    }
    duel.ticks(45);
    duel.screen.forget();
}

fn doom_duel() -> Duel {
    let mut duel = Duel::against(HeroId::DOOM_BRINGER, HeroId::AXE, [300, 0]);
    duel.screen.order(Action::Hold);
    rest(&mut duel);
    duel
}

#[test]
fn doom_casts_are_seen_and_heard() {
    let sample_ticks = [4usize, 14, 24, 45, 90];
    let idle_frames: Vec<Vec<u8>> = {
        let mut idle = doom_duel();
        let mut frames = Vec::with_capacity(sample_ticks.len());
        for tick in 1..=90 {
            idle.ticks(1);
            if sample_ticks.contains(&tick) {
                frames.push(idle.screen.picture());
            }
        }
        frames
    };

    let casts = [
        (
            "doom_bringer_scorched_earth",
            Aim::Nobody,
            "doom_bringer_scorched_earth_buff",
            "Hero_DoomBringer.ScorchedEarthAura",
        ),
        (
            "doom_bringer_infernal_blade",
            Aim::Foe,
            "doom_infernal_blade_impact",
            "Hero_DoomBringer.InfernalBlade.Target",
        ),
        (
            "doom_bringer_doom",
            Aim::Foe,
            "doom_bringer_doom",
            "Hero_DoomBringer.Doom",
        ),
    ];
    for (ability, aim, system, sound) in casts {
        let mut duel = doom_duel();
        duel.cast(ability, aim);
        let mut peak_drawn = 0;
        let mut peak_changed = 0;
        let mut sample_idx = 0;
        for tick in 1..=90 {
            duel.ticks(1);
            peak_drawn = peak_drawn.max(duel.screen.drawn(system));
            if sample_ticks.contains(&tick) {
                let now = duel.screen.picture();
                peak_changed = peak_changed.max(changed_world_pixels(
                    &idle_frames[sample_idx],
                    &now,
                    duel.screen.size,
                ));
                sample_idx += 1;
            }
        }
        expect(
            (ability, peak_drawn > 50, peak_changed > 1_000),
            Expected::contract(
                "the spell draws its system visibly on screen relative to an identical no-cast baseline",
                (ability, true, true),
            ),
        );
        duel.expect_heard(&[(sound, 1)]);
    }
}

#[test]
#[ignore = "red: GD-G06-013: Scorched Earth fire keeps burning after Doom dies and even after he respawns"]
fn doom_dies_heard_and_his_fire_goes_out() {
    let mut duel = Duel::alone(HeroId::DOOM_BRINGER);
    duel.ticks(30);
    let own = duel.own();
    duel.cast("doom_bringer_scorched_earth", Aim::Nobody);
    duel.ticks(40);
    duel.screen.forget();

    duel.cheat(Cheat::Suicide);
    duel.ticks(110);
    let fire_while_dead = duel.screen.drawn("doom_bringer_scorched_earth_buff");

    duel.screen.order(Action::Cheat(Cheat::Respawn));
    duel.ticks(20);
    duel.screen.presenter.center_on_hero(at(duel.screen.now));
    duel.ticks(4);
    let fire_when_risen = duel.screen.drawn("doom_bringer_scorched_earth_buff");

    let has_scorched = duel.read(own, |unit| {
        unit.effects.iter().any(|effect| {
            dotaoss_core::effect_def(effect.id)
                .is_some_and(|def| def.key == "modifier_doom_bringer_scorched_earth_effect")
        })
    });
    expect(
        (
            has_scorched,
            fire_while_dead,
            fire_when_risen,
            duel.screen.heard("BodyImpact_Common.Giant"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "no Scorched Earth modifier or fire remains dead or risen, and his body fall sounds",
            (false, 0, 0, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-020: Scorched Earth ground fire embers are missing"]
fn scorched_earth_burns_the_ground() {
    let mut duel = Duel::alone(HeroId::DOOM_BRINGER);
    duel.ticks(30);
    duel.screen.order(Action::Hold);
    duel.screen.forget();

    duel.cast("doom_bringer_scorched_earth", Aim::Nobody);
    let mut on_him = 0;
    let mut on_ground = 0;
    for _ in 0..60 {
        duel.ticks(1);
        on_him = on_him.max(duel.screen.drawn("doom_bringer_scorched_earth_buff"));
        on_ground = on_ground.max(duel.screen.drawn("doom_scorched_earth"));
    }

    expect(
        (on_him > 0, on_ground > 0),
        Expected::contract(
            "both the Scorched Earth buff on Doom and the embers on the ground draw",
            (true, true),
        ),
    );
    duel.expect_heard(&[("Hero_DoomBringer.ScorchedEarthAura", 1)]);
}

#[test]
#[ignore = "red: GD-G06-019: Infernal Blade ministun lays a stun instead of a bash"]
fn an_infernal_blade_bashes() {
    let mut duel = Duel::alone(HeroId::DOOM_BRINGER);
    let foe = duel.summon(HeroId::AXE, true, [150, 0]);
    duel.foe = Some(foe);
    duel.cheat(Cheat::LevelBots { count: 29 });
    let ticks = ModifierTicks::new(3_000).expect("valid ticks");
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Disarm,
        ticks,
    });
    duel.screen.order(Action::Hold);
    duel.ticks(30);
    duel.screen.forget();

    duel.cast("doom_bringer_infernal_blade", Aim::Foe);
    let mut bashed = 0;
    let mut stunned = 0;
    for _ in 0..30 {
        duel.ticks(1);
        bashed = bashed.max(duel.screen.drawn("generic_bashed"));
        stunned = stunned.max(duel.screen.drawn("generic_stunned"));
    }

    expect(
        (
            bashed > 0,
            stunned,
            duel.screen.heard("Hero_DoomBringer.InfernalBlade.Target"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "Infernal Blade shows the bash mark, no plain stun mark, and sounds once",
            (true, 0, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-027: Aghanim's Scepter Doom draws no doom_bringer_doom_aura ring around the doomed target"]
fn a_scepter_doom_lies_about_the_doomed() {
    let mut duel = Duel::against(HeroId::DOOM_BRINGER, HeroId::AXE, [300, 0]);
    let foe = duel.foe.expect("a foe");
    let foe_ally = duel.summon(HeroId::CRYSTAL_MAIDEN, true, [300, 200]);
    let ticks = ModifierTicks::new(3_000).expect("valid ticks");
    for target in [Target::Unit(foe), Target::Unit(foe_ally)] {
        duel.cheat(Cheat::Control {
            target,
            control: ControlKind::Disarm,
            ticks,
        });
    }
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.screen.order(Action::Hold);
    duel.ticks(10);
    duel.screen.forget();

    duel.cast("doom_bringer_doom", Aim::Foe);
    let mut ring_drawn = false;
    let mut ring_about_foe = false;
    let mut ally_doomed = false;
    for _ in 0..60 {
        duel.ticks(1);
        let doomed_pos = duel.read(foe, |unit| unit.pos);
        for effect in duel.screen.effects("doom_bringer_doom_aura") {
            if effect_drawn(&effect) > 0 {
                ring_drawn = true;
                if distance(effect.points[0], doomed_pos) < 64.0 {
                    ring_about_foe = true;
                }
            }
        }
        ally_doomed |= duel.read(foe_ally, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_doom_bringer_doom")
            })
        });
    }

    let foe_doomed = duel.read(foe, |unit| {
        unit.effects.iter().any(|effect| {
            dotaoss_core::effect_def(effect.id)
                .is_some_and(|def| def.key == "modifier_doom_bringer_doom")
        })
    });
    expect(
        (foe_doomed, ally_doomed, ring_drawn, ring_about_foe),
        Expected::contract(
            "Axe and his nearby ally are doomed and doom_bringer_doom_aura draws around Axe",
            (true, true, true, true),
        ),
    );
    duel.expect_heard(&[("Hero_DoomBringer.Doom", 1)]);
}
