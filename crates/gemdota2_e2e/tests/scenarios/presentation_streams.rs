//! Streams derived from a match feed:
//! - Audio perspective re-projection across Radiant/Dire/Spectator and live Dire seated player.
//! - Multi-block 60 Hz audio pumping draining only consumed commands without `LateOrUnordered`.
//! - Bounded `EffectStream` lifecycle via `retire_before`.
//! - Identical HUD digest on Live vs Recording through ONE mode-blind `MatchHud::bind`.

use super::{audio::local_call, ui};
use dotaoss_proto::{
    AbilityId, AbilitySlot, EntityId, EventKind, HeroId, Role, SlotId, Target, Team, Vec2,
    WorldView,
};
use gemdota2_audio::Perspective as AudioPerspective;
use gemdota2_engine::api::{
    Action, Clock, Control, Duration, EffectStream, HudPress, Input, Instant, MatchHud,
    Perspective, Phase, Tick, TickRate,
};
use gemdota2_feed::Match;
use gemdota2_present::Presenter;
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{Client, Expected, Manual, Server, expect};
use gemdota2_ui::{Pointer, PointerEvent};

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}

fn record_cast_replay(tag: &str) -> (Vec<u8>, u32) {
    let scratch = Scratch::new(tag);
    let path = scratch.join("match.drp");
    let cast_tick;
    {
        let server = Server::demo_recording(path.clone());
        let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())));
        for _ in 0..4 {
            Client::step(&mut radiant, &mut dire);
        }
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            stamp,
            Action::Cast(AbilitySlot::of::<0>(), Target::None),
        ));
        cast_tick = radiant.frame().header().tick;
        for _ in 0..40 {
            Client::step(&mut radiant, &mut dire);
        }
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }
    let bytes = std::fs::read(&path).expect("server wrote .drp replay");
    (bytes, cast_tick)
}

#[test]
fn perspective_switch_reprojects_audio() {
    let (bytes, _) = record_cast_replay("audio_reproject");
    let feed = Match::recording(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let rate = feed.app().rate().unwrap();
    let hero_id = feed
        .snapshot(at(0))
        .frame
        .unwrap()
        .hero(SlotId::of::<0>())
        .unwrap()
        .observation()
        .id;
    let (track, catalog, media, _, _) = local_call(hero_id, rate);

    let mut presenter = Presenter::new(feed, at(0), [640, 360]);
    let reader = presenter.supervisor_mut().attach(48_000, 2).unwrap();
    let initial_gen = presenter.supervisor_mut().metrics().generation;
    presenter.mount_audio(catalog.routing().clone(), media, track);

    // 1. Opening Radiant recording perspective projects to team 0 (unseated team observer)
    //    without detaching or changing the audio output device generation.
    presenter.step_headless(at(16_666_667)).unwrap();
    let rad_persp = presenter.audio_perspective();
    let rad_epoch = presenter.audio_epoch().unwrap();
    let rad_metrics = presenter.supervisor_mut().metrics();
    expect(
        (
            rad_persp,
            rad_metrics.active,
            rad_metrics.generation,
            reader.revoked(),
        ),
        Expected::contract(
            "Radiant recording listener projects to team 0 and keeps the output device attached",
            (
                Some(AudioPerspective::Player {
                    seat: u16::MAX,
                    team: 0,
                }),
                true,
                initial_gen,
                false,
            ),
        ),
    );

    // 2. Switching to Dire re-projects to team 1 and advances the audio epoch without detaching.
    presenter
        .input(
            at(33_333_334),
            Input::Perspective(Perspective::Team(Team::Dire)),
        )
        .unwrap();
    presenter.step_headless(at(50_000_000)).unwrap();
    let dire_persp = presenter.audio_perspective();
    let dire_epoch = presenter.audio_epoch().unwrap();
    let dire_metrics = presenter.supervisor_mut().metrics();
    expect(
        (
            dire_persp,
            dire_epoch != rad_epoch,
            dire_metrics.active,
            dire_metrics.generation,
            reader.revoked(),
        ),
        Expected::contract(
            "Dire perspective switch re-projects audio listener, bumps epoch, and preserves active device generation",
            (
                Some(AudioPerspective::Player {
                    seat: u16::MAX,
                    team: 1,
                }),
                true,
                true,
                initial_gen,
                false,
            ),
        ),
    );

    // 3. Switching to Spectator re-projects to Spectator and advances the audio epoch without detaching.
    presenter
        .input(at(66_666_667), Input::Perspective(Perspective::Spectator))
        .unwrap();
    presenter.step_headless(at(83_333_334)).unwrap();
    let spec_persp = presenter.audio_perspective();
    let spec_epoch = presenter.audio_epoch().unwrap();
    let spec_metrics = presenter.supervisor_mut().metrics();
    expect(
        (
            spec_persp,
            spec_epoch != dire_epoch,
            spec_metrics.active,
            spec_metrics.generation,
            reader.revoked(),
        ),
        Expected::contract(
            "Spectator perspective switch re-projects audio listener, bumps epoch, and preserves active device generation",
            (
                Some(AudioPerspective::Spectator),
                true,
                true,
                initial_gen,
                false,
            ),
        ),
    );
    drop(reader);

    // 4. Live Dire seated player receives real Dire seat + team 1 (never hardcoded Radiant/Player(0)).
    let server = Server::solo();
    let mut radiant = server.connect("radiant");
    radiant.until("radiant seated", |app| {
        app.lobby().slot == Some(SlotId::of::<0>())
    });
    let mut dire = server.connect("dire");
    dire.record_network();
    for (client, hero) in [(&mut radiant, HeroId::AXE), (&mut dire, HeroId::PUDGE)] {
        client.until("selection", |app| app.phase() == Phase::Selecting);
        client.act(Input::LockIn(hero));
    }
    for client in [&mut radiant, &mut dire] {
        client.until("playing", |app| app.phase() == Phase::Playing);
    }
    Client::step(&mut radiant, &mut dire);
    let dire_seat = dire.app().authority().seat.unwrap();
    let dire_rate = dire.app().rate().unwrap();
    let dire_hero_id = dire.frame().hero(dire_seat).unwrap().observation().id;
    let trace = dire.take_network();
    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));

    let mut live_feed = Match::network();
    live_feed
        .input(
            at(0),
            Input::Connect {
                name: "dire".into(),
                role: Role::Player,
            },
        )
        .unwrap();
    let mut live_presenter = Presenter::new(live_feed, at(0), [640, 360]);
    let (live_track, live_catalog, live_media, _, _) = local_call(dire_hero_id, dire_rate);
    live_presenter.mount_audio(live_catalog.routing().clone(), live_media, live_track);
    let mut last_at = at(0);
    for (stamp, frame) in trace.deliveries(|_| Duration::from_nanos(0)) {
        live_presenter.on_server_frame(stamp, frame).unwrap();
        last_at = stamp;
    }
    live_presenter
        .step_headless(last_at.after(Duration::from_nanos(16_666_667)).unwrap())
        .unwrap();
    expect(
        live_presenter.audio_perspective(),
        Expected::contract(
            "live Dire seated client projects audio for its real seat and team 1",
            Some(AudioPerspective::Player {
                seat: u16::from(dire_seat.index()),
                team: 1,
            }),
        ),
    );
}

#[test]
fn audio_drains_consumed_without_late_error() {
    let (bytes, _) = record_cast_replay("audio_drain");
    let feed = Match::recording(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let rate = feed.app().rate().unwrap();
    let hero_id = feed
        .snapshot(at(0))
        .frame
        .unwrap()
        .hero(SlotId::of::<0>())
        .unwrap()
        .observation()
        .id;
    let (track, catalog, media, _, _) = local_call(hero_id, rate);

    let mut presenter = Presenter::new(feed, at(0), [640, 360]);
    // Attach the stereo DeviceReader ONCE before mount_audio and never re-attach across reanchors.
    let mut reader = presenter.supervisor_mut().attach(48_000, 2).unwrap();
    let initial_gen = presenter.supervisor_mut().metrics().generation;
    presenter.mount_audio(catalog.routing().clone(), media, track);

    // Step 60 frames at 60 Hz (16.666 ms/frame = 800 samples/frame > 512 single-block limit).
    // Verify continuous non-silent PCM through the single attached reader with zero detachment.
    let step_ns: u64 = 16_666_667;
    let mut non_silent_samples = 0usize;
    let mut pcm = vec![0.0_f32; 800 * 2];

    for frame_idx in 1..=60_u64 {
        let now = at(frame_idx * step_ns);
        presenter.step_headless(now).unwrap();
        pcm.fill(0.0);
        reader.fill(&mut pcm);
        non_silent_samples += pcm.iter().filter(|&&s| s.abs() > 1e-6).count();
    }

    let metrics = presenter.supervisor_mut().metrics();
    expect(
        (
            presenter.audio_frames_produced() >= 47_500,
            presenter.audio_commands_drained() > 0,
            presenter.audio_pending_commands(),
            non_silent_samples > 0,
            metrics.active,
            metrics.generation,
            reader.revoked(),
        ),
        Expected::contract(
            "60 Hz multi-block pumping keeps up at 48 kHz, drains all consumed commands, and outputs cast PCM without detaching across reanchors",
            (true, true, 0, true, true, initial_gen, false),
        ),
    );
}

#[test]
fn bounded_effect_stream() {
    use gemdota2_feed::synthetic::{ingest_tick, start_live_seat};

    let rate = TickRate::new(30).unwrap();
    let mut world = start_live_seat(rate, Team::Radiant, 0, at(0));
    let actor = EntityId::new(7, 1);
    let mut effects = EffectStream::default();
    let mut started = 0usize;
    let mut peak_active = 0usize;

    // 120 seconds of simulated 30 Hz gameplay: spawn one 4 s finite effect every second (120 total).
    // Calling retire_before each tick must keep the active set bounded to <= 5 instead of 120.
    for tick in 1..=3600_u32 {
        let now = at(u64::from(tick) * 33_333_333);
        let events = if tick % 30 == 1 {
            vec![EventKind::AbilityCast {
                caster: actor,
                ability: AbilityId::BERSERKERS_CALL,
                point: None,
                aim_end: None,
                target: None,
                facing: None,
                level: Some(1),
                audience: None,
            }]
        } else {
            Vec::new()
        };
        let view = WorldView {
            tick: dotaoss_proto::Tick::new(tick),
            clock: dotaoss_proto::MatchClock {
                game: tick as i32,
                day: dotaoss_proto::Ticks::new(tick),
                ..Default::default()
            },
            viewer: Some(Team::Radiant),
            ..Default::default()
        };
        ingest_tick(&mut world, now, view, events, |ctx| {
            if let Some(game_time) = ctx.game_time() {
                let _retired = effects.retire_before(game_time);
            }
            for cast in ctx.casts() {
                if let Ok(Some(_)) =
                    effects.begin(cast.fact(), cast.caster(), 1, Some(4_000_000), true)
                {
                    started += 1;
                }
            }
            peak_active = peak_active.max(effects.active().len());
        })
        .unwrap();
    }

    // Advance well past the final 4-second effect end time; every finite effect must retire.
    let mut final_retired = 0usize;
    let end_tick = 3800_u32;
    let end_now = at(u64::from(end_tick) * 33_333_333);
    let end_view = WorldView {
        tick: dotaoss_proto::Tick::new(end_tick),
        clock: dotaoss_proto::MatchClock {
            game: end_tick as i32,
            day: dotaoss_proto::Ticks::new(end_tick),
            ..Default::default()
        },
        viewer: Some(Team::Radiant),
        ..Default::default()
    };
    ingest_tick(&mut world, end_now, end_view, Vec::new(), |ctx| {
        if let Some(game_time) = ctx.game_time() {
            final_retired = effects.retire_before(game_time).len();
        }
    })
    .unwrap();
    expect(
        (
            started,
            peak_active <= 5,
            final_retired > 0,
            effects.active().is_empty(),
        ),
        Expected::contract(
            "retire_before caps EffectStream active set over 120 s and drains all expired finite effects",
            (120, true, true, true),
        ),
    );
}

#[test]
fn identical_hud_digest_live_vs_recording() {
    #[derive(Debug, PartialEq, Eq)]
    struct HudDigest {
        health: String,
        mana: String,
        level: String,
        game_time: String,
        gold: String,
        ability0_origin: [i32; 2],
        scores_before_tab: bool,
        scores_after_tab: bool,
    }

    fn read_label(hud: &MatchHud, scope: &str, name: &str) -> String {
        let ui = hud.ui();
        let owner = ui.resolve(ui.root(), scope).unwrap();
        let id = ui.resolve(owner, name).unwrap();
        ui.panel(id).unwrap().text.clone().unwrap_or_default()
    }

    fn read_named(hud: &MatchHud, name: &str) -> String {
        let ui = hud.ui();
        let id = ui.resolve(ui.root(), name).unwrap();
        ui.panel(id).unwrap().text.clone().unwrap_or_default()
    }

    fn panel_center(hud: &MatchHud, id: gemdota2_ui::PanelId) -> [gemdota2_ui::LayoutUnit; 2] {
        let rect = hud.ui().panel(id).unwrap().geometry.rect;
        hud.ui().viewport().point(
            (rect.origin[0].raw() + rect.size[0].raw() / 2) / 64,
            (rect.origin[1].raw() + rect.size[1].raw() / 2) / 64,
        )
    }

    fn click_panel(hud: &mut MatchHud, now: Instant, id: gemdota2_ui::PanelId) -> Option<HudPress> {
        let pt = panel_center(hud, id);
        let _down = hud
            .pointer(now, Pointer::Mouse, PointerEvent::Down(pt))
            .unwrap();
        hud.pointer(now, Pointer::Mouse, PointerEvent::Up(pt))
            .unwrap()
    }

    let scratch = Scratch::new("hud_parity");
    let path = scratch.join("match.drp");

    let target_tick;
    let ability_count;
    let live_digest;
    let live_ability_press;
    let live_topbar_press;
    {
        let server = Server::solo_recording(path.clone());
        let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())));
        for _ in 0..10 {
            Client::step(&mut radiant, &mut dire);
        }
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            stamp,
            Action::Move(Vec2::from_ints(-6200, -5800)),
        ));
        for _ in 0..15 {
            Client::step(&mut radiant, &mut dire);
        }

        let live_now = radiant.now();
        let live_snap = radiant.app().snapshot(live_now);
        let frame = live_snap.frame.as_ref().unwrap();
        target_tick = frame.header().tick;
        ability_count = frame
            .hero(SlotId::of::<0>())
            .unwrap()
            .observation()
            .abilities
            .len();

        let mut live_hud = ui::bar(ability_count);
        live_hud
            .bind(&live_snap, radiant.app().quotes_for(&live_snap))
            .unwrap();
        let scores_before = live_hud.scores_open();
        let list = live_hud
            .ui()
            .resolve(live_hud.ui().root(), "abilities")
            .unwrap();
        let slot0 = live_hud.ui().resolve(list, "Ability0").unwrap();
        let img0 = live_hud.ui().resolve(slot0, "AbilityImage").unwrap();
        let ability0_origin = live_hud
            .ui()
            .panel(img0)
            .unwrap()
            .geometry
            .rect
            .origin
            .map(|v| v.raw() / 64);

        let topbar = live_hud
            .ui()
            .resolve(live_hud.ui().root(), "topbar")
            .unwrap();
        let rad0 = live_hud.ui().resolve(topbar, "RadiantPlayer0").unwrap();
        let rad0_img = live_hud.ui().resolve(rad0, "HeroImage").unwrap();

        live_ability_press = click_panel(&mut live_hud, live_now, img0);
        live_topbar_press = click_panel(&mut live_hud, live_now, rad0_img);

        live_hud.show_scores(true);
        live_hud
            .bind(&live_snap, radiant.app().quotes_for(&live_snap))
            .unwrap();
        let scores_after = live_hud.scores_open();

        live_digest = HudDigest {
            health: read_label(&live_hud, "health_mana", "HealthLabel"),
            mana: read_label(&live_hud, "health_mana", "ManaLabel"),
            level: read_label(&live_hud, "xp", "LevelLabel"),
            game_time: read_label(&live_hud, "topbar", "GameTime"),
            gold: read_named(&live_hud, "GoldLabel"),
            ability0_origin,
            scores_before_tab: scores_before,
            scores_after_tab: scores_after,
        };

        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }

    let bytes = std::fs::read(&path).expect("recorded .drp bytes");

    let mut rec_feed = Match::recording(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let rec_at = at(1_000_000);
    rec_feed
        .input_with(
            rec_at,
            Input::Transport(Control::Seek(Tick::new(target_tick))),
            |_| {},
        )
        .unwrap();
    rec_feed
        .input_with(rec_at, Input::Focus(Some(SlotId::of::<0>())), |_| {})
        .unwrap();
    let rec_snap = rec_feed.snapshot(rec_at);

    let mut rec_hud = ui::bar(ability_count);
    rec_hud
        .bind(&rec_snap, rec_feed.app().quotes_for(&rec_snap))
        .unwrap();
    let rec_scores_before = rec_hud.scores_open();
    let list = rec_hud
        .ui()
        .resolve(rec_hud.ui().root(), "abilities")
        .unwrap();
    let slot0 = rec_hud.ui().resolve(list, "Ability0").unwrap();
    let img0 = rec_hud.ui().resolve(slot0, "AbilityImage").unwrap();
    let rec_ability0_origin = rec_hud
        .ui()
        .panel(img0)
        .unwrap()
        .geometry
        .rect
        .origin
        .map(|v| v.raw() / 64);

    let topbar = rec_hud.ui().resolve(rec_hud.ui().root(), "topbar").unwrap();
    let rad0 = rec_hud.ui().resolve(topbar, "RadiantPlayer0").unwrap();
    let rad0_img = rec_hud.ui().resolve(rad0, "HeroImage").unwrap();

    let rec_ability_press = click_panel(&mut rec_hud, rec_at, img0);
    let rec_topbar_press = click_panel(&mut rec_hud, rec_at, rad0_img);

    rec_hud.show_scores(true);
    rec_hud
        .bind(&rec_snap, rec_feed.app().quotes_for(&rec_snap))
        .unwrap();
    let rec_scores_after = rec_hud.scores_open();

    let rec_digest = HudDigest {
        health: read_label(&rec_hud, "health_mana", "HealthLabel"),
        mana: read_label(&rec_hud, "health_mana", "ManaLabel"),
        level: read_label(&rec_hud, "xp", "LevelLabel"),
        game_time: read_label(&rec_hud, "topbar", "GameTime"),
        gold: read_named(&rec_hud, "GoldLabel"),
        ability0_origin: rec_ability0_origin,
        scores_before_tab: rec_scores_before,
        scores_after_tab: rec_scores_after,
    };

    expect(
        rec_digest,
        Expected::contract(
            "Live and Recording produce identical HUD state at the same tick via one mode-blind MatchHud::bind",
            live_digest,
        ),
    );
    expect(
        (
            matches!(live_ability_press, Some(HudPress::Ability(_))),
            rec_ability_press.is_none(),
            matches!(
                live_topbar_press,
                Some(HudPress::Command(Input::Focus(Some(slot)))) if slot == SlotId::of::<0>()
            ),
            matches!(
                rec_topbar_press,
                Some(HudPress::Command(Input::Focus(Some(slot)))) if slot == SlotId::of::<0>()
            ),
        ),
        Expected::contract(
            "command buttons armed only when seated == inspected; topbar focus works everywhere",
            (true, true, true, true),
        ),
    );
}
