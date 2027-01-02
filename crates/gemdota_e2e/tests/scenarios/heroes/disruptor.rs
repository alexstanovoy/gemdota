//! What Disruptor shows and sounds like.
use super::super::{
    duel::{Aim, Duel},
    gpu_permit,
    screen::{Screen, at},
};
use dotaoss_proto::{
    Cheat, CheatHp, CheatVitals, EntityId, Fixed, HeroId, ItemId, Target, Team, Vec2,
};
use gemdota_audio::{SAMPLE_RATE, Source as AudioSource};
use gemdota_client::AudioGains;
use gemdota_engine::api::{Action, Control, Input, Perspective, Phase, Tick};
use gemdota_feed::Match;
use gemdota_present::capture::EffectSnapshot;
use gemdota_scratch::Scratch;
use gemdota_testkit::{
    Client, Expected, Server, expect, resolve_dota_dir,
    stage::{ability_slot_of, item_slot_of},
};

fn effect_drawn(effect: &EffectSnapshot) -> u32 {
    effect.draws.iter().map(|draw| draw.count).sum()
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

fn status_words(duel: &Duel) -> Vec<String> {
    let overlay = duel.screen.presenter.client().world_overlay();
    let Some(bars) = overlay.bars() else {
        return Vec::new();
    };
    let ui = bars.ui();
    let Ok(rows) = ui.descendants(ui.root()) else {
        return Vec::new();
    };
    rows.iter()
        .filter(|row| row.name.as_deref() == Some("StatusLabel") && row.geometry.visible)
        .filter_map(|row| row.text.as_deref().map(str::trim))
        .filter(|text| !text.is_empty())
        .map(str::to_lowercase)
        .collect()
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

fn disruptor_duel() -> Duel {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [450, 0]);
    duel.screen.order(Action::Hold);
    rest(&mut duel);
    duel
}

fn push_away() -> (Duel, EntityId, Vec2) {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [300, 200]);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Hold);
    duel.give("item_force_staff");
    let toward = duel.read(duel.own(), |unit| unit.pos) + Vec2::from_ints(300, -900);
    duel.cheat(Cheat::SetFacing {
        target: Target::Unit(foe),
        toward,
    });
    rest(&mut duel);
    duel.ticks(150);
    let stood = duel.read(foe, |unit| unit.pos);
    duel.cast("item_force_staff", Aim::Foe);
    duel.ticks(45);
    duel.screen.forget();
    (duel, foe, stood)
}

fn record_glimpse_replay() -> (Vec<u8>, u32, Vec2) {
    let scratch = Scratch::new("disruptor_glimpse_views");
    let path = scratch.join("match.drp");
    let cast_tick;
    let stood;
    {
        let server = Server::demo_recording(path.clone());
        let [mut radiant, mut dire] = server.playing([HeroId::DISRUPTOR, HeroId::AXE]);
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
        setup(
            &mut radiant,
            Cheat::Item {
                item: ItemId::from_key("item_force_staff").expect("force staff"),
            },
        );
        step_n(&mut radiant, &mut dire, 10);

        let rad_pos = radiant
            .frame()
            .snapshot()
            .units
            .iter()
            .find(|u| u.hero == Some(HeroId::DISRUPTOR))
            .expect("Disruptor in view")
            .pos;
        let axe_start = rad_pos + Vec2::from_ints(300, 200);
        setup(&mut dire, Cheat::Teleport { at: axe_start });
        setup(
            &mut dire,
            Cheat::SetFacing {
                target: Target::None,
                toward: rad_pos + Vec2::from_ints(300, -900),
            },
        );
        order(&mut radiant, Action::Hold);
        order(&mut dire, Action::Hold);
        step_n(&mut radiant, &mut dire, 150);

        let (axe_id, axe_pos) = radiant
            .frame()
            .snapshot()
            .units
            .iter()
            .find(|u| u.hero == Some(HeroId::AXE))
            .map(|u| (u.id, u.pos))
            .expect("Axe in Radiant view");
        stood = axe_pos;

        let staff = {
            let rad_unit = radiant
                .frame()
                .snapshot()
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::DISRUPTOR))
                .expect("Disruptor")
                .clone();
            item_slot_of(&rad_unit, "item_force_staff")
        };
        order(&mut radiant, Action::Use(staff, Target::Unit(axe_id)));
        step_n(&mut radiant, &mut dire, 45);

        let glimpse = {
            let rad_unit = radiant
                .frame()
                .snapshot()
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::DISRUPTOR))
                .expect("Disruptor")
                .clone();
            ability_slot_of(&rad_unit, "disruptor_glimpse")
        };
        cast_tick = radiant.frame().header().tick;
        order(&mut radiant, Action::Cast(glimpse, Target::Unit(axe_id)));
        step_n(&mut radiant, &mut dire, 30);

        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }
    let bytes = std::fs::read(&path).expect("server wrote glimpse replay");
    (bytes, cast_tick, stood)
}

fn observe_glimpse_view(
    bytes: Vec<u8>,
    team: Team,
    cast_tick: u32,
    stood: Vec2,
) -> (bool, usize, bool, bool) {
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
        .expect("seek before glimpse");
    screen.presenter.focus_point(at(screen.now), stood);
    screen.settle();
    let _ = screen.presenter.client_mut().take_sounded();
    device.fill(&mut block);

    let mut marked = Vec::new();
    let mut dest_sounds = Vec::new();
    let mut peak = 0.0_f32;
    for _ in 0..50 {
        screen.settle();
        device.fill(&mut block);
        let loudest = block.iter().fold(0.0_f32, |acc, v| acc.max(v.abs()));
        peak = peak.max(loudest);
        for sound in screen.presenter.client_mut().take_sounded() {
            if sound.event == "Hero_Disruptor.Glimpse.Destination" {
                dest_sounds.push(sound.start.source);
            }
        }
        for effect in screen.effects("disruptor_glimpse_targetend") {
            if effect_drawn(&effect) > 0 {
                marked.push(effect.points[0]);
            }
        }
    }

    let mark_at_dest = !marked.is_empty()
        && marked
            .iter()
            .all(|&[x, y, _]| (x - stood.x.to_f32()).hypot(y - stood.y.to_f32()) < 64.0);
    let sound_at_dest = dest_sounds.iter().any(|source| match source {
        AudioSource::WorldPoint(point) => {
            let [x, y] = [point.0[0] as f32 / 1000.0, point.0[1] as f32 / 1000.0];
            (x - stood.x.to_f32()).hypot(y - stood.y.to_f32()) < 64.0
        }
        _ => false,
    });
    (mark_at_dest, dest_sounds.len(), sound_at_dest, peak > 0.05)
}

#[test]
fn disruptor_casts_are_seen_and_heard() {
    let sample_ticks = [4usize, 8, 16, 45, 90];
    let idle_frames: Vec<Vec<u8>> = {
        let mut idle = disruptor_duel();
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
            "disruptor_thunder_strike",
            Aim::Foe,
            "disruptor_thunder_strike_bolt",
            "Hero_Disruptor.ThunderStrike.Target",
        ),
        (
            "disruptor_kinetic_field",
            Aim::UnderFoe,
            "disruptor_kineticfield",
            "Hero_Disruptor.KineticField",
        ),
        (
            "disruptor_static_storm",
            Aim::UnderFoe,
            "disruptor_static_storm",
            "Hero_Disruptor.StaticStorm",
        ),
    ];
    for (ability, aim, system, sound) in casts {
        let mut duel = disruptor_duel();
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
            (ability, peak_drawn > 50, peak_changed > 2_000),
            Expected::contract(
                "the spell draws its system visibly on screen relative to an identical no-cast baseline",
                (ability, true, true),
            ),
        );
        duel.expect_heard(&[(sound, 1)]);
    }
}

#[test]
#[ignore = "red: GD-G06-007: Glimpse effects linger past 0.5 s after the foe returns and Glimpse.End is silent"]
fn a_glimpse_is_over_when_the_foe_is_back() {
    let (mut duel, foe, stood) = push_away();
    duel.cast("disruptor_glimpse", Aim::Foe);

    let mut travel = 0;
    let mut landed_tick = None;
    for _ in 0..180 {
        duel.ticks(1);
        travel = travel.max(duel.screen.drawn("disruptor_glimpse_travel"));
        if landed_tick.is_none()
            && duel
                .read(foe, |unit| unit.pos)
                .within(stood, Fixed::from_int(64))
        {
            landed_tick = Some(duel.screen.tick());
            break;
        }
    }
    let is_back = landed_tick.is_some();
    // All Glimpse systems must finish within 0.5 s (15 ticks) of the foe landing back.
    duel.ticks(15);
    let left: Vec<_> = duel
        .screen
        .effects("glimpse")
        .into_iter()
        .filter(|effect| effect_drawn(effect) > 0)
        .map(|effect| effect.root)
        .collect();
    expect(
        (
            is_back,
            travel > 0,
            left,
            duel.screen.heard("Hero_Disruptor.Glimpse.Target"),
            duel.screen.heard("Hero_Disruptor.Glimpse.End"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "the foe returns, travel drew, all Glimpse systems end within 0.5 s of landing, and Target and End both sound once",
            (true, true, Vec::<String>::new(), 1, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-026: Glimpse destination is not told, so the end marker and Destination sound stay on the foe instead of where it goes"]
fn a_glimpse_shows_the_way_back() {
    let (bytes, cast_tick, stood) = record_glimpse_replay();
    let radiant = observe_glimpse_view(bytes.clone(), Team::Radiant, cast_tick, stood);
    let dire = observe_glimpse_view(bytes, Team::Dire, cast_tick, stood);
    expect(
        (radiant, dire),
        Expected::contract(
            "both Disruptor and his glimpsed enemy see the destination mark where Axe stood and hear Glimpse.Destination once from there",
            ((true, 1, true, true), (true, 1, true, true)),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-023: Thunder Strike slow shows neither generic_slowed_cold nor status_effect_frost"]
fn a_thunder_strike_slows_in_sight() {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Hold);
    duel.cast("disruptor_thunder_strike", Aim::Foe);

    let mut slow_drawn = 0;
    let mut frost_live = false;
    let mut stock_slow_mod = false;
    for _ in 0..24 {
        duel.ticks(1);
        slow_drawn = slow_drawn.max(duel.screen.drawn("generic_slowed_cold"));
        frost_live |= !duel.screen.effects("status_effect_frost").is_empty();
        stock_slow_mod |= duel.read(foe, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_disruptor_thunderstrike_slow")
            })
        });
    }

    let struck = duel.read(foe, |unit| {
        unit.effects.iter().any(|effect| {
            dotaoss_core::effect_def(effect.id)
                .is_some_and(|def| def.key == "modifier_disruptor_thunder_strike")
        })
    });
    expect(
        (
            struck,
            stock_slow_mod,
            slow_drawn > 0,
            frost_live,
            duel.screen.heard("Hero_Disruptor.ThunderStrike.Target"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "struck, stock slow modifier applied, generic_slowed_cold drawn, frost status active, and heard once",
            (true, true, true, true, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-021: Kinetic Field lays no modifier_disruptor_kinetic_field and does not tint trapped foes"]
fn a_kinetic_field_marks_whom_it_holds() {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("a foe");
    duel.screen.order(Action::Hold);
    duel.cast("disruptor_kinetic_field", Aim::UnderFoe);

    let mut field_drawn = 0;
    let mut held_mod = false;
    let mut tint_live = false;
    for _ in 0..75 {
        duel.ticks(1);
        field_drawn = field_drawn.max(duel.screen.drawn("disruptor_kineticfield"));
        held_mod |= duel.read(foe, |unit| {
            unit.effects.iter().any(|effect| {
                dotaoss_core::effect_def(effect.id)
                    .is_some_and(|def| def.key == "modifier_disruptor_kinetic_field")
            })
        });
        tint_live |= !duel
            .screen
            .effects("status_effect_disruptor_kinetic_fieldslow")
            .is_empty();
    }

    expect(
        (
            field_drawn > 0,
            held_mod,
            tint_live,
            duel.screen.heard("Hero_Disruptor.KineticField"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "the field draws, Axe wears modifier_disruptor_kinetic_field and its tint, and KineticField sounds once",
            (true, true, true, 1, true),
        ),
    );
}

#[test]
#[ignore = "red: GD-G06-022: Aghanim's Scepter Static Storm shows neither generic_muted nor overhead MUTED"]
fn a_scepter_storm_mutes_in_sight() {
    let mut duel = Duel::against(HeroId::DISRUPTOR, HeroId::AXE, [350, 0]);
    let foe = duel.foe.expect("a foe");
    duel.cheat(Cheat::ToggleUpgrade { scepter: true });
    duel.screen.order(Action::Hold);
    duel.ticks(10);
    duel.screen.forget();

    duel.cast("disruptor_static_storm", Aim::UnderFoe);
    let mut silenced = 0;
    let mut muted = 0;
    let mut saw_muted_word = false;
    for _ in 0..60 {
        duel.ticks(1);
        silenced = silenced.max(duel.screen.drawn("generic_silenced"));
        muted = muted.max(duel.screen.drawn("generic_muted"));
        if status_words(&duel).iter().any(|word| word == "muted") {
            saw_muted_word = true;
        }
    }

    let in_storm = duel.read(foe, |unit| {
        unit.effects.iter().any(|effect| {
            dotaoss_core::effect_def(effect.id)
                .is_some_and(|def| def.key == "modifier_disruptor_static_storm")
        })
    });
    expect(
        (
            in_storm,
            silenced > 0,
            muted > 0,
            saw_muted_word,
            duel.screen.heard("Hero_Disruptor.StaticStorm"),
            duel.screen.peak() > 0.05,
        ),
        Expected::contract(
            "held by Static Storm, silenced and muted in sight with overhead MUTED, and heard once",
            (true, true, true, true, 1, true),
        ),
    );
}
