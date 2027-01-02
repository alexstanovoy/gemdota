//! What Nature's Prophet shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    gpu_permit,
    screen::{Screen, at},
};
use dotaoss_proto::{Cheat, ControlKind, HeroId, ModifierTicks, Target, Team, Vec2};
use gemdota_audio::{Decision, SAMPLE_RATE, Source as AudioSource};
use gemdota_client::AudioGains;
use gemdota_engine::api::{Action, Control, Input, Perspective, Phase, Tick};
use gemdota_feed::Match;
use gemdota_present::capture::EffectSnapshot;
use gemdota_scratch::Scratch;
use gemdota_testkit::{Client, Expected, Server, expect, resolve_dota_dir, stage::ability_slot_of};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
}

fn distance(point: [f32; 3], target: Vec2) -> f32 {
    let [x, y] = [target.x, target.y].map(|coord| coord.to_f32());
    (point[0] - x).hypot(point[1] - y)
}

fn clear_unheard(screen: &mut Screen) {
    let _ = screen.presenter.client_mut().take_unheard();
}

#[track_caller]
fn expect_no_dropped_sounds(screen: &mut Screen) {
    let dropped: Vec<String> = screen
        .presenter
        .client_mut()
        .take_unheard()
        .into_iter()
        .filter(|missed| {
            if missed.why == Decision::Repeat {
                return false;
            }
            let why = format!("{:?}", missed.why);
            !["calc_distant_dsp", "Hero_Axe.Footsteps.Automaton"]
                .iter()
                .any(|known| why.contains(known))
        })
        .map(|missed| format!("{} {:?}", missed.event, missed.why))
        .collect();
    expect(
        dropped,
        Expected::contract("no stock sound is dropped", Vec::<String>::new()),
    );
}

fn against_still_axe(away: [i32; 2]) -> Duel {
    let mut duel = Duel::alone(HeroId::FURION);
    let foe = duel.summon(HeroId::AXE, true, away);
    duel.foe = Some(foe);
    duel.cheat(Cheat::LevelBots { count: 29 });
    duel.cheat(Cheat::Control {
        target: Target::Unit(foe),
        control: ControlKind::Disarm,
        ticks: ModifierTicks::new(3_000).expect("valid ticks"),
    });
    duel.screen.order(Action::Hold);
    duel.ticks(30);
    duel.screen.forget();
    clear_unheard(&mut duel.screen);
    duel
}

fn record_teleport_replay() -> (Vec<u8>, u32, Vec2, Vec2) {
    let scratch = Scratch::new("furion_teleport_views");
    let path = scratch.join("match.drp");
    let cast_tick;
    let origin;
    let there;
    {
        let server = Server::demo_recording(path.clone());
        let [mut radiant, mut dire] = server.playing([HeroId::FURION, HeroId::AXE]);
        let setup = |client: &mut Client, cheat: Cheat| {
            let stamp = client.frame().presented();
            client.act(Input::Play(stamp, Action::Setup(cheat)));
        };
        let order = |client: &mut Client, action: Action| {
            let stamp = client.frame().presented();
            client.act(Input::Play(stamp, action));
        };
        let step_n = |rad: &mut Client, dir: &mut Client, n: usize| {
            for _ in 0..n {
                Client::step(rad, dir);
            }
        };
        setup(&mut radiant, Cheat::CreepSpawning { on: false });
        setup(&mut radiant, Cheat::AllVision { on: false });
        setup(&mut radiant, Cheat::Levels { count: 29 });
        setup(&mut dire, Cheat::Levels { count: 29 });
        setup(&mut radiant, Cheat::MaxAbilities);
        setup(&mut dire, Cheat::MaxAbilities);
        setup(&mut radiant, Cheat::Wtf { on: true });
        step_n(&mut radiant, &mut dire, 10);

        origin = radiant
            .frame()
            .snapshot()
            .units
            .iter()
            .find(|u| u.hero == Some(HeroId::FURION))
            .expect("Furion in view")
            .pos;
        there = origin + Vec2::from_ints(300, -300);
        setup(
            &mut dire,
            Cheat::Teleport {
                at: origin + Vec2::from_ints(400, 0),
            },
        );
        order(&mut radiant, Action::Hold);
        order(&mut dire, Action::Hold);
        step_n(&mut radiant, &mut dire, 20);

        let tp_slot = {
            let unit = radiant
                .frame()
                .snapshot()
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::FURION))
                .expect("Furion")
                .clone();
            ability_slot_of(&unit, "furion_teleportation")
        };
        cast_tick = radiant.frame().header().tick;
        order(&mut radiant, Action::Cast(tp_slot, Target::Pos(there)));
        step_n(&mut radiant, &mut dire, 50);

        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }
    let bytes = std::fs::read(&path).expect("server wrote teleport replay");
    (bytes, cast_tick, origin, there)
}

fn observe_teleport_view(
    bytes: Vec<u8>,
    team: Team,
    cast_tick: u32,
    focus: Vec2,
    there: Vec2,
) -> (bool, usize, Vec<[f32; 3]>, usize, bool) {
    let pack = &gemdota_cooker::pack_cache::roster(resolve_dota_dir())
        .expect("roster pack")
        .directory;
    let _gpu = gpu_permit();
    let feed = Match::recording(bytes, at(0), Perspective::Team(team)).expect("open replay");
    let mut screen = Screen::of(feed, pack, [1920, 1080]);
    let client = screen.presenter.client_mut();
    let gains = AudioGains {
        music: 0,
        ..client.audio_gains()
    };
    client.set_audio_gains(gains);
    let mut device = screen
        .presenter
        .supervisor_mut()
        .attach(SAMPLE_RATE, 2)
        .expect("attach stereo device");
    let mut block = vec![0.0_f32; 2 * SAMPLE_RATE as usize / 60];

    let start_tick = cast_tick.saturating_sub(4);
    screen
        .presenter
        .input(
            at(screen.now),
            Input::Transport(Control::Seek(Tick::new(start_tick))),
        )
        .expect("seek before teleport");
    screen.presenter.focus_point(at(screen.now), focus);
    screen.settle();
    let _ = screen.presenter.client_mut().take_sounded();
    clear_unheard(&mut screen);
    device.fill(&mut block);

    let mut caster_cage = false;
    let mut grow_count = 0usize;
    let mut grow_at_dest = 0usize;
    let mut peak = 0.0_f32;
    let mut far_places = Vec::new();
    for _ in 0..98 {
        screen.settle();
        device.fill(&mut block);
        let loudest = block.iter().fold(0.0_f32, |acc, v| acc.max(v.abs()));
        peak = peak.max(loudest);
        for sound in screen.presenter.client_mut().take_sounded() {
            if sound.event == "Hero_Furion.Teleport_Grow" {
                grow_count += 1;
                if let AudioSource::WorldPoint(point) = sound.start.source {
                    let pos = [
                        point.0[0] as f32 / 1000.0,
                        point.0[1] as f32 / 1000.0,
                        point.0[2] as f32 / 1000.0,
                    ];
                    if distance(pos, there) < 128.0 {
                        grow_at_dest += 1;
                    }
                }
            }
        }
        caster_cage |= screen.drawn("furion_teleport.vpcf") > 0;
        let far_pattern = if team == Team::Radiant {
            "furion_teleport_end_team"
        } else {
            "furion_teleport_end"
        };
        for effect in screen.effects(far_pattern) {
            if effect_drawn(&effect) > 0 {
                far_places.push(effect.points[1]);
            }
        }
    }
    expect_no_dropped_sounds(&mut screen);
    (
        caster_cage,
        grow_count,
        far_places,
        grow_at_dest,
        peak > 0.05,
    )
}

#[test]
#[ignore = "red: GD-G08-002a: Teleportation draws no destination cage at the target location during wind-up"]
fn furion_teleportation_grows_where_he_is_to_arrive() {
    let (bytes, cast_tick, origin, there) = record_teleport_replay();
    let (rad_cage, rad_grow, rad_places, _, rad_loud) =
        observe_teleport_view(bytes.clone(), Team::Radiant, cast_tick, origin, there);
    let (_, _, dire_places, dire_grow_at_dest, _) =
        observe_teleport_view(bytes, Team::Dire, cast_tick, there, there);

    expect(
        (rad_grow >= 1, rad_cage, rad_loud),
        Expected::contract(
            "Teleportation draws the caster cage and plays Teleport_Grow aloud",
            (true, true, true),
        ),
    );
    let arrived_there = rad_places.iter().any(|at| distance(*at, there) < 32.0);
    expect(
        (
            rad_places.len(),
            arrived_there,
            dire_places.len(),
            dire_grow_at_dest,
        ),
        Expected::contract(
            "a destination cage draws within 32 units of the Teleportation aim for allies, while the enemy is told nothing of the destination",
            (rad_places.len().max(1), true, 0, 0),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-002b: a second Teleportation draws its far cage at the first cast's destination instead of the second"]
fn furion_second_teleportation_does_not_grow_where_the_first_did() {
    let mut duel = Duel::alone(HeroId::FURION);
    duel.ticks(30);
    duel.screen.forget();
    clear_unheard(&mut duel.screen);
    let own = duel.own();
    let origin = duel.read(own, |unit| unit.pos);
    let second = origin + Vec2::from_ints(-200, 100);

    duel.cast("furion_teleportation", Aim::Ground([300, -300]));
    duel.ticks(150);
    duel.screen.forget();
    clear_unheard(&mut duel.screen);

    let current = duel.read(own, |unit| unit.pos);
    let delta = [
        (second.x - current.x).to_int(),
        (second.y - current.y).to_int(),
    ];
    duel.cast("furion_teleportation", Aim::Ground(delta));
    duel.ticks(45);

    expect(
        (
            duel.screen.heard("Hero_Furion.Teleport_Grow") >= 1,
            duel.screen.peak() > 0.05,
        ),
        Expected::contract("the second Teleportation plays Teleport_Grow", (true, true)),
    );
    expect_no_dropped_sounds(&mut duel.screen);
    let places: Vec<[f32; 3]> = duel
        .screen
        .effects("furion_teleport_end_team")
        .into_iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .map(|effect| effect.points[1])
        .collect();
    let all_at_second = !places.is_empty() && places.iter().all(|at| distance(*at, second) < 32.0);
    expect(
        (&places, all_at_second),
        Expected::contract(
            "the second Teleportation draws its far cage only at the second aim",
            (&places, true),
        ),
    );
}

#[test]
fn furion_grows_and_strikes_seen_and_heard() {
    let mut duel = against_still_axe([400, 0]);
    duel.cast("furion_sprout", Aim::Foe);
    let mut sprout = 0;
    for _ in 0..25 {
        duel.ticks(1);
        sprout = sprout.max(duel.screen.drawn("furion_sprout"));
    }

    duel.cast("furion_force_of_nature", Aim::UnderFoe);
    let mut treant = false;
    for _ in 0..40 {
        duel.ticks(1);
        let found = !duel
            .units(|unit| {
                unit.template
                    .and_then(|template| template.key())
                    .filter(|key| key.contains("furion_treant"))
            })
            .is_empty();
        treant |= found;
    }

    duel.cast("furion_wrath_of_nature", Aim::Foe);
    let mut wrath = 0;
    for _ in 0..45 {
        duel.ticks(1);
        wrath = wrath.max(duel.screen.drawn("furion_wrath_of_nature.vpcf"));
    }

    expect(
        (sprout > 0, treant, wrath > 0),
        Expected::contract(
            "Sprout draws, Force of Nature spawns a treant, and Wrath of Nature draws",
            (true, true, true),
        ),
    );
    duel.expect_heard(&[
        ("Hero_Furion.Sprout", 1),
        ("Hero_Furion.ForceOfNature", 1),
        ("Hero_Furion.WrathOfNature_Cast", 1),
    ]);
    expect_no_dropped_sounds(&mut duel.screen);
}

#[test]
#[ignore = "red: GD-G08-035: unit-targeted Sprout draws its blossoms at the caster instead of at the target"]
fn furion_sprout_blossoms_where_its_trees_grow() {
    let mut duel = against_still_axe([400, 0]);
    let foe_pos = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);

    duel.cast("furion_sprout", Aim::Foe);
    let mut first_gap = None;
    for _ in 0..25 {
        duel.ticks(1);
        if first_gap.is_none() {
            first_gap = duel
                .screen
                .effects("furion_sprout.vpcf")
                .into_iter()
                .find(|effect| effect_drawn(effect) > 0)
                .map(|effect| distance(effect.points[0], foe_pos));
        }
    }

    duel.expect_heard(&[("Hero_Furion.Sprout", 1)]);
    expect_no_dropped_sounds(&mut duel.screen);
    let gap = first_gap.expect("furion_sprout.vpcf drew");
    expect(
        (gap, gap < 100.0),
        Expected::contract(
            "Sprout blossoms open within 100 units of the target",
            (gap, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G08-036: Wrath of Nature starts its first bolt at the caster instead of at the first foe"]
fn furion_wrath_begins_at_its_first_foe() {
    let mut duel = against_still_axe([400, 0]);
    let foe_pos = duel.read(duel.foe.expect("a foe"), |unit| unit.pos);

    duel.cast("furion_wrath_of_nature", Aim::Foe);
    let mut first_gap = None;
    for _ in 0..40 {
        duel.ticks(1);
        if first_gap.is_none() {
            first_gap = duel
                .screen
                .effects("furion_wrath_of_nature.vpcf")
                .into_iter()
                .find(|effect| effect_drawn(effect) > 0)
                .map(|effect| distance(effect.points[0], foe_pos));
        }
    }

    duel.expect_heard(&[("Hero_Furion.WrathOfNature_Cast", 1)]);
    expect_no_dropped_sounds(&mut duel.screen);
    let gap = first_gap.expect("furion_wrath_of_nature.vpcf drew");
    expect(
        (gap, gap < 150.0),
        Expected::contract(
            "Wrath of Nature starts its first bolt within 150 units of the first foe",
            (gap, true),
        ),
    );
}
