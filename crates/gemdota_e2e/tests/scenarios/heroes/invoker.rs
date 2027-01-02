//! What Invoker shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    gpu_permit,
    hud_heroes::panel,
    screen::{Screen, at},
};
use dotaoss_proto::{Cheat, EffectId, HeroId, Target, Team};
use gemdota_engine::api::{Action, Perspective, Phase};
use gemdota_feed::Match;
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Server, expect, resolve_dota_dir,
    stage::{ability_slot_of, order, settle_brief, setup, unit_by_key, vec2_stage},
};

const ORBS: [&str; 3] = ["invoker_quas", "invoker_wex", "invoker_exort"];

fn with_orbs(mut duel: Duel) -> Duel {
    duel.screen.forget();
    for orb in ORBS {
        duel.cast(orb, Aim::Nobody);
        duel.ticks(3);
    }
    duel
}

fn ability_buttons(duel: &Duel) -> usize {
    let ui = duel.screen.ui();
    let bar = panel(ui, &["abilities"]);
    ui.descendants(bar)
        .expect("ability bar descendants")
        .iter()
        .filter(|row| row.name.as_deref() == Some("AbilityButton") && row.geometry.visible)
        .count()
}

fn status_labels(duel: &Duel) -> Vec<String> {
    let bars = duel.screen.presenter.client().world_overlay().bars();
    let ui = bars.expect("overhead unit bars").ui();
    ui.descendants(ui.root())
        .expect("world bar descendants")
        .iter()
        .filter(|row| row.name.as_deref() == Some("StatusLabel") && row.geometry.visible)
        .filter_map(|row| row.text.as_deref())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn invoker_bar_has_six_places_and_an_effect_for_each_orb() {
    let mut duel = with_orbs(Duel::alone(HeroId::INVOKER));
    duel.ticks(20);
    expect(
        ability_buttons(&duel),
        Expected::contract("orbs, two invoked slots, and Invoke", 6),
    );
    for orb in ORBS {
        duel.expect_drawn(&format!("/{orb}_orb.vpcf"), 1);
    }
    duel.screen.forget();
    duel.cast("invoker_invoke", Aim::Nobody);
    let mut symbol = 0;
    for _ in 0..12 {
        duel.ticks(1);
        symbol = symbol.max(duel.screen.drawn("/invoker_invoke.vpcf"));
    }
    duel.ticks(2);
    expect(
        symbol > 0,
        Expected::contract("the Invoke symbol is drawn", true),
    );
    duel.expect_heard(&[("Hero_Invoker.Invoke", 1)]);
    expect(
        ability_buttons(&duel),
        Expected::contract("the invoked spell fills one of the six slots", 6),
    );
}

#[test]
fn invoker_deafening_blast_rolls_over_the_enemy_and_is_heard() {
    let mut duel = with_orbs(Duel::against(HeroId::INVOKER, HeroId::AXE, [600, 0]));
    duel.cast("invoker_invoke", Aim::Nobody);
    duel.ticks(10);
    duel.screen.forget();
    duel.cast("invoker_deafening_blast", Aim::UnderFoe);
    let mut wave = 0;
    for _ in 0..25 {
        duel.ticks(1);
        wave = wave.max(duel.screen.drawn("/invoker_deafening_blast.vpcf"));
    }
    duel.ticks(2);
    expect(
        (wave, wave > 50),
        Expected::contract("the Deafening Blast wave is drawn", (wave, true)),
    );
    duel.expect_heard(&[("Hero_Invoker.DeafeningBlast", 1)]);
    expect(
        status_labels(&duel).len(),
        Expected::contract("the enemy alone carries the disarm label", 1),
    );
}

#[test]
#[ignore = "red: GD-G09-046: Deafening Blast cast from the fog is neither seen nor heard by the enemy"]
fn invoker_deafening_blast_from_the_fog_is_seen_and_heard_by_the_enemy() {
    // Foe's view with Invoker in the fog: at night Axe's 800 vision leaves Invoker 900 units away
    // hidden in fog while Deafening Blast (range 1000) still rolls out of the fog and disarms Axe.
    let scratch = Scratch::new("invoker_fog_deafening_blast");
    let path = scratch.join("match.drp");
    let server = Server::solo_cheats_recording(path.clone());
    let mut players = server.playing([HeroId::INVOKER, HeroId::AXE]);
    let [caster, victim] = &mut players;
    setup(caster, Cheat::StartGame);
    setup(caster, Cheat::AllVision { on: false });
    setup(caster, Cheat::CreepSpawning { on: false });
    setup(caster, Cheat::TimeOfDay { night: true });
    setup(caster, Cheat::Levels { count: 24 });
    setup(victim, Cheat::Levels { count: 24 });
    setup(caster, Cheat::MaxAbilities);
    setup(victim, Cheat::MaxAbilities);
    setup(caster, Cheat::Wtf { on: true });
    settle_brief(caster, victim);
    let caster_pos = vec2_stage([-900, 0]);
    let victim_pos = vec2_stage([0, 0]);
    setup(caster, Cheat::Teleport { at: caster_pos });
    setup(victim, Cheat::Teleport { at: victim_pos });
    settle_brief(caster, victim);
    for orb in ORBS {
        let slot = ability_slot_of(unit_by_key(caster, "npc_dota_hero_invoker"), orb);
        order(caster, Action::Cast(slot, Target::None));
        Client::step(caster, victim);
    }
    let invoke = ability_slot_of(
        unit_by_key(caster, "npc_dota_hero_invoker"),
        "invoker_invoke",
    );
    order(caster, Action::Cast(invoke, Target::None));
    settle_brief(caster, victim);
    let cast_tick = caster.frame().header().tick;
    let blast = ability_slot_of(
        unit_by_key(caster, "npc_dota_hero_invoker"),
        "invoker_deafening_blast",
    );
    order(caster, Action::Cast(blast, Target::Pos(victim_pos)));
    for _ in 0..60 {
        Client::step(caster, victim);
    }
    let end_tick = caster.frame().header().tick;
    drop(players);
    drop(server);

    let replay = std::fs::read(&path).expect("read recorded match");
    let roster = gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("roster pack");
    let _gpu = gpu_permit();
    let session =
        Match::recording(replay, at(0), Perspective::Team(Team::Dire)).expect("open Dire replay");
    let mut screen = Screen::of(session, &roster.directory, [1920, 1080]);
    for _ in 0..600 {
        screen.settle();
        if screen.presenter.phase() == Phase::Playing {
            break;
        }
    }
    screen.listen();
    screen.presenter.focus_point(at(screen.now), victim_pos);
    let disarm =
        EffectId::from_key("modifier_invoker_deafening_blast_disarm").expect("a stock modifier");
    let mut invoker_seen = false;
    let mut axe_disarmed = false;
    let mut fog_wave = 0;
    let mut forgot = false;
    for _ in 0..(end_tick as usize * 3 + 120) {
        screen.settle();
        let tick = screen.tick();
        if tick >= cast_tick.saturating_sub(2) && !forgot {
            screen.forget();
            forgot = true;
        }
        if tick >= cast_tick {
            let snap = screen.presenter.match_snapshot(at(screen.now));
            if let Some(frame) = snap.frame {
                for unit in frame.units() {
                    let obs = unit.observation();
                    if obs.hero == Some(HeroId::INVOKER) {
                        invoker_seen = true;
                    }
                    if obs.hero == Some(HeroId::AXE) && obs.effects.iter().any(|fx| fx.id == disarm)
                    {
                        axe_disarmed = true;
                    }
                }
            }
            fog_wave = fog_wave.max(screen.drawn("/invoker_deafening_blast.vpcf"));
        }
        if tick + 1 >= end_tick || matches!(screen.presenter.phase(), Phase::Ended(_)) {
            break;
        }
    }
    expect(
        (!invoker_seen, axe_disarmed),
        Expected::contract(
            "Invoker stays hidden in fog while Deafening Blast hits and disarms Axe",
            (true, true),
        ),
    );
    expect(
        (
            fog_wave > 50,
            screen.peak() > 0.05,
            screen.heard("Hero_Invoker.DeafeningBlast") > 0,
        ),
        Expected::contract(
            "a foe sees and hears Deafening Blast rolling out of the fog",
            (true, true, true),
        ),
    );
}
