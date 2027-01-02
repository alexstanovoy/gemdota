//! What Rubick shows and sounds like.
use super::super::{
    Permit,
    duel::{Aim, Duel},
    gpu_permit,
    screen::{Screen, at},
};
use dotaoss_proto::{Cheat, CheatHp, CheatVitals, HeroId, SlotId, Target, Team};
use gemdota_engine::api::{Action, Input, Perspective, Phase};
use gemdota_feed::Match;
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Server, expect, resolve_dota_dir,
    stage::{order, seat_ability_slot, settle, settle_ticks, setup, vec2_stage},
};
use std::{path::Path, sync::OnceLock};

const LEAD: u32 = 40;

fn roster_pack() -> &'static Path {
    static ROSTER: OnceLock<gemdota_cooker::pack_cache::Roster> = OnceLock::new();
    let roster = ROSTER.get_or_init(|| {
        gemdota_cooker::pack_cache::roster(resolve_dota_dir()).expect("the pack of all heroes")
    });
    &roster.directory
}

fn mend_foe(duel: &mut Duel) {
    let foe = duel.foe.expect("a foe");
    let max_hp = duel.read(foe, |unit| unit.max_hp);
    if let Some(hp) = CheatHp::new(max_hp) {
        duel.cheat(Cheat::SetVitals {
            target: Target::Unit(foe),
            vitals: CheatVitals::Hp(hp),
        });
        duel.ticks(4);
    }
}

fn changed(before: &[u8], after: &[u8]) -> usize {
    let [before, after] = [before, after].map(|picture| picture.as_chunks::<4>().0);
    before
        .iter()
        .zip(after)
        .filter(|(a, b)| (0..3).any(|channel| a[channel].abs_diff(b[channel]) > 48))
        .count()
}

fn must(player: &mut Client, what: &str, action: Action) {
    let presented = player.frame().presented();
    let refused = player
        .try_act(Input::Play(presented, action))
        .err()
        .map(|error| format!("{error:?}"));
    expect(
        (what, refused),
        Expected::contract("the match accepts the order", (what, None)),
    );
}

/// Axe calls, Rubick steals Berserker's Call from him and casts it himself.
fn record_theft() -> (Vec<u8>, u32) {
    let scratch = Scratch::new("rubick_theft");
    let path = scratch.join("match.drp");
    let server = Server::solo_cheats_recording(path.clone());
    let mut players = server.playing([HeroId::RUBICK, HeroId::AXE]);
    let [rubick, axe] = &mut players;
    setup(rubick, Cheat::StartGame);
    setup(rubick, Cheat::CreepSpawning { on: false });
    for (player, x) in [(&mut *rubick, 0), (&mut *axe, 500)] {
        setup(player, Cheat::Levels { count: 29 });
        setup(player, Cheat::MaxAbilities);
        setup(
            player,
            Cheat::Teleport {
                at: vec2_stage([x, 0]),
            },
        );
        order(player, Action::Stop);
    }
    settle(rubick, axe);
    setup(rubick, Cheat::Refresh);
    settle_ticks(rubick, axe, 90);
    let call = seat_ability_slot(axe, SlotId::of::<1>(), "axe_berserkers_call");
    must(axe, "the call of Axe", Action::Cast(call, Target::None));
    settle_ticks(rubick, axe, 45);
    let steal_tick = rubick.frame().header().tick;
    let steal = seat_ability_slot(rubick, SlotId::of::<0>(), "rubick_spell_steal");
    let victim = rubick
        .frame()
        .snapshot()
        .units
        .iter()
        .find(|unit| unit.hero == Some(HeroId::AXE))
        .expect("Rubick sees Axe")
        .id;
    must(
        rubick,
        "the theft",
        Action::Cast(steal, Target::Unit(victim)),
    );
    settle_ticks(rubick, axe, 90);
    let stolen_call = seat_ability_slot(rubick, SlotId::of::<0>(), "axe_berserkers_call");
    must(
        rubick,
        "the stolen call",
        Action::Cast(stolen_call, Target::None),
    );
    settle_ticks(rubick, axe, 90);
    rubick.act(Input::Leave);
    axe.act(Input::EndTurn);
    rubick.until("the match is over", |app| {
        matches!(app.phase(), Phase::Ended(_))
    });
    drop(players);
    drop(server);
    (std::fs::read(&path).expect("the recording"), steal_tick)
}

fn watch_theft() -> (Screen, Permit) {
    let (replay, steal_tick) = record_theft();
    let pack = roster_pack();
    let gpu = gpu_permit();
    let session = Match::recording(replay, at(0), Perspective::Team(Team::Radiant))
        .expect("open the recording");
    let mut screen = Screen::of(session, pack, [1920, 1080]);
    screen.listen();
    for _ in 0..6000 {
        if screen.tick() + LEAD >= steal_tick {
            break;
        }
        screen.settle();
    }
    expect(
        screen.tick() < steal_tick,
        Expected::contract("the theft is still to come", true),
    );
    screen.presenter.client_mut().center_on_hero(at(screen.now));
    for _ in 0..4 {
        screen.settle();
    }
    screen.forget();
    (screen, gpu)
}

fn step_ticks(screen: &mut Screen, ticks: usize) {
    for _ in 0..2 * ticks {
        screen.settle();
    }
}

#[test]
fn rubick_spells_draw_their_effects_and_start_their_cast_sounds() {
    let mut duel = Duel::against(HeroId::RUBICK, HeroId::AXE, [300, 0]);
    let spells = [
        (
            "rubick_telekinesis",
            Aim::Foe,
            "rubick_telekinesis.vpcf",
            "Hero_Rubick.Telekinesis.Cast",
        ),
        (
            "rubick_fade_bolt",
            Aim::Foe,
            "rubick_fade_bolt_head",
            "Hero_Rubick.FadeBolt.Cast",
        ),
    ];
    for (spell, aim, effect, sound) in spells {
        mend_foe(&mut duel);
        duel.screen.forget();
        let before = duel.screen.picture();
        duel.cast(spell, aim);
        let mut drawn = false;
        for _ in 0..60 {
            duel.ticks(1);
            if duel.screen.drawn(effect) > 0 {
                drawn = true;
                break;
            }
        }
        duel.ticks(8);
        let diff = changed(&before, &duel.screen.picture());
        let heard = duel.screen.heard(sound);
        let aloud = duel.screen.peak() > 0.05;
        expect(
            (spell, drawn, diff > 200, heard > 0, aloud),
            Expected::contract(
                "each spell draws its effect, changes the frame, and sounds aloud",
                (spell, true, true, true, true),
            ),
        );
        duel.ticks(120);
        duel.screen.forget();
    }
}

#[test]
#[ignore = "red: GD-G18-012: Telekinesis landing stuns nearby enemies without a sound"]
fn rubick_telekinesis_is_heard_to_stun_who_stands_by() {
    let mut duel = Duel::against(HeroId::RUBICK, HeroId::AXE, [300, 0]);
    let near = duel.summon(HeroId::LION, true, [300, 180]);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.ticks(60);
    duel.screen.forget();
    let before = duel.screen.picture();
    duel.cast("rubick_telekinesis", Aim::Foe);
    let mut stunned = false;
    for _ in 0..150 {
        duel.ticks(1);
        if duel.read(near, |unit| {
            unit.effects
                .iter()
                .any(|worn| worn.id.key() == Some("modifier_rubick_telekinesis_stun"))
        }) {
            stunned = true;
            break;
        }
    }
    expect(
        stunned,
        Expected::contract("who stands by is stunned", true),
    );
    duel.ticks(8);
    let diff = changed(&before, &duel.screen.picture());
    expect(
        (
            diff > 200,
            duel.screen.heard("Hero_Rubick.Telekinesis.Target.Land") > 0,
            duel.screen.peak() > 0.05,
            duel.screen.drawn("generic_stunned") > 0,
        ),
        Expected::contract(
            "the landing is seen and heard and the stun swirl is drawn",
            (true, true, true, true),
        ),
    );
    expect(
        duel.screen.heard("Hero_Rubick.Telekinesis.Stun") > 0,
        Expected::contract("the area stun sound is heard", true),
    );
}

#[test]
fn rubick_takes_a_spell_and_casts_it() {
    let (mut screen, _gpu) = watch_theft();
    let before = screen.picture();
    let mut taken = false;
    for _ in 0..90 {
        step_ticks(&mut screen, 1);
        if screen.drawn("rubick_spell_steal.vpcf") > 0 {
            taken = true;
            break;
        }
    }
    step_ticks(&mut screen, 2);
    let diff = changed(&before, &screen.picture());
    expect(
        (
            taken,
            diff > 200,
            screen.heard("Hero_Rubick.SpellSteal.Cast") > 0,
            screen.heard("Hero_Rubick.SpellSteal.Target") > 0,
            screen.peak() > 0.05,
        ),
        Expected::contract(
            "Spell Steal flies to Rubick and is seen and heard",
            (true, true, true, true, true),
        ),
    );
    let mut called = false;
    for _ in 0..150 {
        step_ticks(&mut screen, 1);
        if screen.drawn("axe_beserkers_call") > 0 {
            called = true;
            break;
        }
    }
    step_ticks(&mut screen, 2);
    expect(
        (called, screen.heard("Hero_Axe.Berserkers_Call") > 0),
        Expected::contract("Rubick casts the stolen call, seen and heard", (true, true)),
    );
}

#[test]
#[ignore = "red: GD-G18-020: a stolen spell reaches Rubick without a sound"]
fn rubick_is_heard_to_receive_the_spell_he_took() {
    let (mut screen, _gpu) = watch_theft();
    let before = screen.picture();
    let mut taken = false;
    for _ in 0..90 {
        step_ticks(&mut screen, 1);
        if screen.drawn("rubick_spell_steal.vpcf") > 0 {
            taken = true;
            break;
        }
    }
    expect(
        taken,
        Expected::contract("the spell is seen to fly to Rubick", true),
    );
    step_ticks(&mut screen, 30);
    let diff = changed(&before, &screen.picture());
    expect(
        (
            diff > 200,
            screen.heard("Hero_Rubick.SpellSteal.Cast") > 0,
            screen.peak() > 0.05,
        ),
        Expected::contract("Spell Steal cast is seen and heard", (true, true, true)),
    );
    expect(
        screen.heard("Hero_Rubick.SpellSteal.Complete") > 0,
        Expected::contract("receiving the stolen spell is heard", true),
    );
}
