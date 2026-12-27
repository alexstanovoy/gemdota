//! Pure-CPU frame determinism (zero `wgpu`, zero `gemdota2_render`, zero `gemdota2_present`):
//! proves that a live `dotaoss_server` stream and its `.drp` recording fed into two independent
//! pure-CPU `gemdota2_client::Client` instances with a full cooked Descriptor + Pack produce
//! bit-exact `DrawFrame` and `FrameDigest`, and verifies shard-order determinism and parse errors.
use dotaoss_proto::{AbilitySlot, HeroId, Role, SlotId, Target, Team, Vec2};
use gemdota2_assets::{Cache, Pack, Tier};
use gemdota2_client::{Client as PureCpuClient, feed_all_shards};
use gemdota2_cooker::{inspect_replay, options_from_replay};
use gemdota2_engine::api::{
    Action, Clock, Control, Duration, Input, Instant, Perspective, Phase, Tick,
};
use gemdota2_feed::Match;
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{Client, Expected, Manual, Server, expect};
use std::{env, fs, path::PathBuf, sync::Arc};

fn require_dota_dir() -> PathBuf {
    PathBuf::from(env::var_os("DOTA_DIR").expect("DOTA_DIR must be set to game/dota"))
}

fn cook_full_scoped_pack(replay_path: &std::path::Path) -> (Cache, Arc<Pack>) {
    let dota_dir = require_dota_dir();
    let summary = inspect_replay(replay_path).expect("inspect recorded replay");
    let mut options = options_from_replay(dota_dir, &summary);
    options.tier = Tier::Bc;
    options.skip_mips = 1;
    options.include_all_units = false;
    let (_pack_dir, cache, pack) = super::pack_cache::open_cached_pack(&options);
    (cache, pack)
}

pub(super) fn find_exact_tick_boundary(
    client: &PureCpuClient,
    start: Instant,
) -> Option<(Instant, u32)> {
    let base_frame = client.match_snapshot(start).frame?;
    let target_tick = base_frame.header().tick + 1;
    let hz = u64::from(base_frame.rate().per_second().max(1));
    let mut lo = start.nanos();
    let mut hi = lo + (2_u64 * 1_000_000_000).div_ceil(hz);
    let end_tick = client
        .match_snapshot(start.after(Duration::from_nanos(hi - lo)).ok()?)
        .frame?
        .header()
        .tick;
    if end_tick < target_tick {
        return None;
    }
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let at = start
            .after(Duration::from_nanos(mid - start.nanos()))
            .ok()?;
        let tick = client.match_snapshot(at).frame?.header().tick;
        if tick < target_tick {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let exact = start.after(Duration::from_nanos(lo - start.nanos())).ok()?;
    let hdr = client.match_snapshot(exact).frame?.header();
    (hdr.tick == target_tick && hdr.fraction == 0).then_some((exact, target_tick))
}

#[test]
fn live_and_recorded_links_produce_identical_draw_frames() {
    let scratch = Scratch::new("live_vs_rec");
    let replay_path = scratch.join("match.drp");

    let trace = {
        let server = Server::solo_with_spectators_recording(replay_path.clone());
        let mut radiant = server.connect("left");
        radiant.until("first player seated", |app| {
            app.lobby().slot == Some(SlotId::of::<0>())
        });
        let mut spectator = server.connect_spectator("observer");
        spectator.record_network();
        spectator.until("spectator enters lobby", |app| app.phase() == Phase::Lobby);
        let mut dire = server.connect("right");
        for (client, pick) in [(&mut radiant, HeroId::AXE), (&mut dire, HeroId::PUDGE)] {
            client.until("selection", |app| app.phase() == Phase::Selecting);
            client.act(Input::LockIn(pick));
        }
        for client in [&mut radiant, &mut dire, &mut spectator] {
            client.until("opening record", |app| app.phase() == Phase::Playing);
        }

        // Real gameplay orders: learn abilities, cast Berserker's Call, and move both heroes.
        let rs = radiant.frame().presented();
        radiant.act(Input::Play(rs, Action::Learn(AbilitySlot::of::<0>())));
        let ds = dire.frame().presented();
        dire.act(Input::Play(ds, Action::Learn(AbilitySlot::of::<0>())));
        Client::step(&mut radiant, &mut dire);

        let rs = radiant.frame().presented();
        radiant.act(Input::Play(
            rs,
            Action::Cast(AbilitySlot::of::<0>(), Target::None),
        ));
        for _ in 0..8 {
            Client::step(&mut radiant, &mut dire);
            let target = radiant.app().latest_tick().expect("radiant tick");
            spectator.until("spectator caught up on cast", |app| {
                app.latest_tick().is_some_and(|t| t >= target)
            });
        }

        let rs = radiant.frame().presented();
        radiant.act(Input::Play(rs, Action::Move(Vec2::from_ints(8600, 8600))));
        let ds = dire.frame().presented();
        dire.act(Input::Play(ds, Action::Move(Vec2::from_ints(9800, 9800))));
        for _ in 0..16 {
            Client::step(&mut radiant, &mut dire);
            let target = radiant.app().latest_tick().expect("radiant tick");
            spectator.until("spectator caught up", |app| {
                app.latest_tick().is_some_and(|t| t >= target)
            });
        }

        // Switch the live spectator to Radiant perspective mid-match and continue stepping.
        spectator.act(Input::Perspective(Perspective::Team(Team::Radiant)));
        for _ in 0..18 {
            Client::step(&mut radiant, &mut dire);
            let target = radiant.app().latest_tick().expect("radiant tick");
            spectator.until("spectator radiant caught up", |app| {
                app.latest_tick().is_some_and(|t| t >= target)
            });
        }
        let trace = spectator.take_network();

        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        trace
    };

    let (cache, pack) = cook_full_scoped_pack(&replay_path);
    let replay_bytes = fs::read(&replay_path).expect("read recorded .drp");

    let viewport = [1280, 720];
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");

    let mount_common = |client: &mut PureCpuClient| {
        feed_all_shards(client, base, Arc::clone(&pack), |p, req| cache.load(p, req))
            .expect("mount full cooked pack on CPU client");
    };

    // Two independent pure-CPU clients: one live network, one .drp recording.
    let mut live_client = PureCpuClient::new(Match::network(), base, viewport);
    live_client
        .input(
            base,
            Input::Connect {
                name: "observer".into(),
                role: Role::Spectator,
            },
        )
        .expect("connect live spectator");
    let mut recorded_client = PureCpuClient::new(
        Match::recording(replay_bytes.clone(), base, Perspective::Spectator)
            .expect("open spectator recording"),
        base,
        viewport,
    );
    mount_common(&mut live_client);
    mount_common(&mut recorded_client);

    let packets: Vec<(Instant, Vec<u8>)> = trace
        .deliveries(|_| Duration::from_nanos(0))
        .map(|(at, bytes)| (at, bytes.to_vec()))
        .collect();

    // 1. Feed live frames through Spectator phase (up to tick 15), then compare bit-exact DrawFrame + FrameDigest.
    let mut spec_last_at = base;
    for (at, bytes) in &packets {
        live_client
            .on_server_frame(*at, bytes)
            .expect("feed live spectator wire frame");
        spec_last_at = *at;
        if live_client
            .match_snapshot(*at)
            .frame
            .is_some_and(|f| f.header().tick >= 15)
        {
            break;
        }
    }

    let (spec_eval_at, spec_tick) = find_exact_tick_boundary(&live_client, spec_last_at)
        .expect("live client reaches an exact Spectator tick boundary");

    recorded_client
        .input(
            spec_eval_at,
            Input::Transport(Control::Seek(Tick::new(spec_tick))),
        )
        .expect("seek recording to live Spectator tick");
    recorded_client
        .input(spec_eval_at, Input::Transport(Control::Pause))
        .expect("pause recording at exact live Spectator tick");

    let focus = Vec2::from_ints(9216, 9216);
    live_client.focus_point(spec_eval_at, focus);
    recorded_client.focus_point(spec_eval_at, focus);

    // 1a. With the capability-driven Transport Bar open (default), Live Spectator
    // (seek=None, pause=Denied) and Recorded Replay (seek=Some, pause=Local) share
    // identical 3D world/actors/lighting/fog/particles while differing strictly in
    // capability-gated playback controls.
    let live_open = live_client
        .prepare_frame(spec_eval_at)
        .expect("live spectator open prepare_frame")
        .expect("live spectator open frame");
    let rec_open = recorded_client
        .prepare_frame(spec_eval_at)
        .expect("recorded spectator open prepare_frame")
        .expect("recorded spectator open frame");
    expect(
        (
            live_open.draw.view == rec_open.draw.view,
            live_open.draw.actors == rec_open.draw.actors,
            live_open.draw.fog_visibility == rec_open.draw.fog_visibility,
            live_open.draw.particles == rec_open.draw.particles,
            live_open.digest != rec_open.digest,
        ),
        Expected::contract(
            "open Transport Bar shares identical 3D DrawFrame while capability-gating playback controls between Live Spectator and Replay",
            (true, true, true, true, true),
        ),
    );

    // 1b. Collapsing the spectator drawer via #SpectatorOptionsVisibilityButton leaves
    // identical MatchHud + 3D DrawFrame + bit-exact FrameDigest across Live and Recording.
    live_client
        .match_hud_mut()
        .expect("live hud")
        .set_transport_collapsed(true);
    recorded_client
        .match_hud_mut()
        .expect("recorded hud")
        .set_transport_collapsed(true);

    let live_spec = live_client
        .prepare_frame(spec_eval_at)
        .expect("live spectator prepare_frame")
        .expect("live spectator frame");
    let rec_spec = recorded_client
        .prepare_frame(spec_eval_at)
        .expect("recorded spectator prepare_frame")
        .expect("recorded spectator frame");

    expect(
        (
            live_spec.cut.tick,
            live_spec.cut.fraction,
            rec_spec.cut.tick,
            rec_spec.cut.fraction,
        ),
        Expected::contract(
            "live and recorded pure-CPU clients evaluate the exact same Spectator tick and fraction",
            (spec_tick, 0, spec_tick, 0),
        ),
    );
    let live_stats = live_client.mount_stats();
    expect(
        (
            live_stats.has_world,
            live_stats.has_terrain_grid,
            live_stats.has_hud,
            live_stats.has_audio,
            live_stats.particle_defs >= 1,
            live_stats.errors,
            live_spec.draw.overlay.quads.is_empty(),
            live_spec.draw.overlay.page_keys.len()
                > gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize,
            live_spec.draw.actors.len() >= 2,
        ),
        Expected::contract(
            "pure-CPU DrawFrame mounts full stock Descriptor (world, terrain, HUD, audio, particles, posed heroes, overlay page keys) with zero hydration errors",
            (
                true,
                true,
                true,
                true,
                true,
                Default::default(),
                false,
                true,
                true,
            ),
        ),
    );
    expect(
        live_spec.digest,
        Expected::contract(
            "live dotaoss_server and .drp recording produce bit-exact FrameDigest under Spectator perspective",
            rec_spec.digest,
        ),
    );
    expect(
        &live_spec.draw,
        Expected::contract(
            "live dotaoss_server and .drp recording produce identical DrawFrame under Spectator perspective",
            &rec_spec.draw,
        ),
    );

    // 2. Fresh pure-CPU client fed the full live stream through the mid-match switch to Radiant FoW perspective.
    let mut live_rad_client = PureCpuClient::new(Match::network(), base, viewport);
    live_rad_client
        .input(
            base,
            Input::Connect {
                name: "observer".into(),
                role: Role::Spectator,
            },
        )
        .expect("connect live radiant observer");
    mount_common(&mut live_rad_client);

    let mut rad_last_at = base;
    for (at, bytes) in &packets {
        live_rad_client
            .on_server_frame(*at, bytes)
            .expect("feed live radiant wire frame");
        rad_last_at = *at;
    }

    let (rad_eval_at, rad_tick) = find_exact_tick_boundary(&live_rad_client, rad_last_at)
        .expect("live client reaches an exact Radiant tick boundary");
    expect(
        live_rad_client
            .match_snapshot(rad_eval_at)
            .viewpoint
            .perspective,
        Expected::contract(
            "live spectator transitioned to Radiant perspective",
            Perspective::Team(Team::Radiant),
        ),
    );

    let mut rec_rad_client = PureCpuClient::new(
        Match::recording(replay_bytes, base, Perspective::Team(Team::Radiant))
            .expect("open radiant recording"),
        base,
        viewport,
    );
    mount_common(&mut rec_rad_client);
    rec_rad_client
        .input(
            rad_eval_at,
            Input::Transport(Control::Seek(Tick::new(rad_tick))),
        )
        .expect("seek recording to live Radiant tick");
    rec_rad_client
        .input(rad_eval_at, Input::Transport(Control::Pause))
        .expect("pause recording at Radiant tick");
    live_rad_client.hydrate_pack(rad_eval_at);
    rec_rad_client.hydrate_pack(rad_eval_at);
    live_rad_client.focus_point(rad_eval_at, focus);
    rec_rad_client.focus_point(rad_eval_at, focus);
    live_rad_client
        .match_hud_mut()
        .expect("live radiant hud")
        .set_transport_collapsed(true);
    rec_rad_client
        .match_hud_mut()
        .expect("recorded radiant hud")
        .set_transport_collapsed(true);

    let live_rad = live_rad_client
        .prepare_frame(rad_eval_at)
        .expect("live radiant prepare_frame")
        .expect("live radiant frame");
    let rec_rad = rec_rad_client
        .prepare_frame(rad_eval_at)
        .expect("recorded radiant prepare_frame")
        .expect("recorded radiant frame");

    expect(
        live_rad.digest,
        Expected::contract(
            "live dotaoss_server and .drp recording produce bit-exact FrameDigest under Radiant perspective",
            rec_rad.digest,
        ),
    );
    expect(
        &live_rad.draw,
        Expected::contract(
            "live dotaoss_server and .drp recording produce identical DrawFrame under Radiant perspective",
            &rec_rad.draw,
        ),
    );
    expect(
        (
            live_rad.digest != live_spec.digest,
            live_rad.draw.fog_visibility != live_spec.draw.fog_visibility,
            live_rad.draw.fog_visibility.contains(&0),
            live_rad.draw.fog_visibility.iter().any(|&v| v > 0),
        ),
        Expected::contract(
            "Radiant FoW perspective with full MapFrame exercises real fog occlusion and differs from Spectator",
            (true, true, true, true),
        ),
    );
}

#[test]
fn shard_arrival_order_and_remount_are_deterministic() {
    let scratch = Scratch::new("shard_order");
    let replay_path = scratch.join("match.drp");

    let cast_tick;
    {
        let server = Server::demo_recording(replay_path.clone());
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
        for _ in 0..8 {
            Client::step(&mut radiant, &mut dire);
        }
        cast_tick = radiant.frame().header().tick;
        for _ in 0..10 {
            Client::step(&mut radiant, &mut dire);
        }
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }

    let (cache, pack) = cook_full_scoped_pack(&replay_path);

    let replay_bytes = fs::read(&replay_path).expect("read recorded .drp");

    let viewport = [1280, 720];
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");
    let eval_at = base
        .after(Duration::from_nanos(1_000_000_000))
        .expect("eval instant");

    let prepare_recording = |bytes: Vec<u8>| {
        let mut client = PureCpuClient::new(
            Match::recording(bytes, base, Perspective::Spectator).expect("open recording"),
            base,
            viewport,
        );
        client
            .input(
                eval_at,
                Input::Transport(Control::Seek(Tick::new(cast_tick))),
            )
            .expect("seek to cast tick");
        client
            .input(eval_at, Input::Transport(Control::Pause))
            .expect("pause at cast tick");
        client.center_on_hero(eval_at);
        client
    };

    // 1. All shards fed at once before the first prepare_frame (native path).
    let mut bulk = prepare_recording(replay_bytes.clone());
    feed_all_shards(&mut bulk, eval_at, Arc::clone(&pack), |p, req| {
        cache.load(p, req)
    })
    .expect("feed all shards at once");
    let bulk_frame = bulk
        .prepare_frame(eval_at)
        .expect("bulk prepare_frame")
        .expect("bulk frame");
    let bulk_stats = bulk.mount_stats();

    // 2. Shards fed in reverse order with prepare_frame called after every single shard (web race).
    let mut streamed = prepare_recording(replay_bytes);
    let epoch = streamed
        .mount_pack(eval_at, Arc::clone(&pack))
        .expect("mount pack on streamed client");
    let mut requests: Vec<_> = pack.requests(epoch).collect();
    requests.reverse();
    expect(
        requests.len() > 2,
        Expected::contract("cooked pack spans multiple shards", true),
    );
    let mut last_streamed = None;
    for req in requests {
        let completion = cache.load(&pack, req).expect("decode reverse shard");
        streamed
            .on_pack_ready(eval_at, completion)
            .expect("publish reverse shard");
        last_streamed = streamed
            .prepare_frame(eval_at)
            .expect("streamed prepare_frame between shards");
    }
    let streamed_frame = last_streamed.expect("final streamed frame");
    let streamed_stats = streamed.mount_stats();

    expect(
        (
            bulk_stats.has_world,
            bulk_stats.has_terrain_grid,
            bulk_stats.has_hud,
            bulk_stats.has_audio,
            bulk_stats.actor_count >= 2,
            bulk_stats.particle_defs >= 1,
            bulk_stats.census.pending,
        ),
        Expected::contract(
            "full cooked pack hydrates world, terrain, HUD, audio, hero rigs, and ability particles",
            (true, true, true, true, true, true, 0),
        ),
    );
    expect(
        streamed_stats,
        Expected::contract(
            "reverse-order streaming with interleaved prepare_frame yields identical MountStats",
            bulk_stats,
        ),
    );
    expect(
        streamed_frame.digest,
        Expected::contract(
            "reverse-order streaming with interleaved prepare_frame yields bit-exact FrameDigest",
            bulk_frame.digest,
        ),
    );
    expect(
        streamed_frame.draw,
        Expected::contract(
            "reverse-order streaming with interleaved prepare_frame yields identical DrawFrame",
            bulk_frame.draw,
        ),
    );

    // 3. Remounting a pack cleanly resets and re-hydrates HUD, audio, rigs, and overlay pages.
    feed_all_shards(&mut bulk, eval_at, Arc::clone(&pack), |p, req| {
        cache.load(p, req)
    })
    .expect("remount pack");
    let remounted_frame = bulk
        .prepare_frame(eval_at)
        .expect("remounted prepare_frame")
        .expect("remounted frame");
    expect(
        (bulk.mount_stats(), remounted_frame.digest),
        Expected::contract(
            "remounting a pack cleanly re-hydrates all subsystems to identical MountStats and FrameDigest",
            (bulk_stats, bulk_frame.digest),
        ),
    );

    // 4. Keymap parse errors surface in MountStats.errors.keymap instead of marking keys hydrated.
    let mut err_client = PureCpuClient::new(Match::network(), base, viewport);
    err_client
        .select_keymap("MISSING_TEMPLATE")
        .expect("select template before mount");
    feed_all_shards(&mut err_client, base, Arc::clone(&pack), |p, req| {
        cache.load(p, req)
    })
    .expect("mount pack with unknown keymap template");
    err_client.hydrate_pack(base);
    let err_stats = err_client.mount_stats();
    expect(
        (err_stats.has_keys, err_stats.errors.keymap >= 1),
        Expected::contract(
            "invalid keymap template surfaces in MountStats.errors.keymap without silently marking keys hydrated",
            (false, true),
        ),
    );
}

#[test]
fn instant_and_fast_cast_animations_are_seek_deterministic() {
    use dotaoss_proto::{AbilityId, Cheat, EventKind};

    let scratch = Scratch::new("fast_cast_seek_det");
    let replay_path = scratch.join("invoker_es.drp");
    let stage = Vec2::from_ints(-3900, -3500);

    let (ss_cast_tick, es_cast_tick) = {
        let server = Server::match_cheats_recording(replay_path.clone());
        let [mut invoker, mut es] = server.playing([HeroId::INVOKER, HeroId::EARTHSHAKER]);
        let setup = |c: &mut Client, ch: Cheat| {
            let at = c.frame().presented();
            c.act(Input::Play(at, Action::Setup(ch)));
        };
        setup(&mut invoker, Cheat::AllVision { on: true });
        setup(&mut invoker, Cheat::StartGame);
        setup(&mut invoker, Cheat::CreepSpawning { on: false });
        setup(&mut invoker, Cheat::TimeOfDay { night: false });
        setup(&mut invoker, Cheat::Wtf { on: true });
        for p in [&mut invoker, &mut es] {
            setup(p, Cheat::Levels { count: 24 });
            setup(p, Cheat::MaxAbilities);
        }
        setup(
            &mut invoker,
            Cheat::Teleport {
                at: Vec2::from_ints(stage.x.to_int() - 500, stage.y.to_int()),
            },
        );
        setup(
            &mut es,
            Cheat::Teleport {
                at: Vec2::from_ints(stage.x.to_int() + 500, stage.y.to_int()),
            },
        );
        for _ in 0..8 {
            Client::step(&mut invoker, &mut es);
        }
        let at = invoker.frame().presented();
        invoker.act(Input::Play(at, Action::Hold));
        let at = es.frame().presented();
        es.act(Input::Play(at, Action::Hold));
        for _ in 0..6 {
            Client::step(&mut invoker, &mut es);
        }

        let slot_of = |c: &mut Client, seat: SlotId, ab: AbilityId| {
            let f = c.frame();
            let h = f.hero(seat).expect("hero");
            let idx = h
                .observation()
                .abilities
                .iter()
                .position(|s| s.id == ab)
                .expect("ability on hero");
            AbilitySlot::new(idx as u8).expect("valid slot")
        };

        // Invoke Sun Strike (Exort x3 -> Invoke), then wait cleanly before casting.
        let exort = slot_of(&mut invoker, SlotId::of::<0>(), AbilityId::EXORT);
        let invoke = slot_of(&mut invoker, SlotId::of::<0>(), AbilityId::INVOKE);
        for _ in 0..3 {
            let at = invoker.frame().presented();
            invoker.act(Input::Play(at, Action::Cast(exort, Target::None)));
            Client::step(&mut invoker, &mut es);
            Client::step(&mut invoker, &mut es);
        }
        let at = invoker.frame().presented();
        invoker.act(Input::Play(at, Action::Cast(invoke, Target::None)));
        for _ in 0..16 {
            Client::step(&mut invoker, &mut es);
        }

        // Cast Invoker Sun Strike (0.05s cast point, IGNORE_BACKSWING).
        let ss = slot_of(&mut invoker, SlotId::of::<0>(), AbilityId::SUN_STRIKE);
        let at = invoker.frame().presented();
        invoker.act(Input::Play(
            at,
            Action::Cast(
                ss,
                Target::Pos(Vec2::from_ints(stage.x.to_int() - 300, stage.y.to_int())),
            ),
        ));
        let mut ss_tick = None;
        for _ in 0..36 {
            let mut saw = false;
            Client::step_observing(&mut invoker, &mut es, |t| {
                saw |= t.facts().any(|f| {
                    matches!(
                        f.event(),
                        EventKind::AbilityCast { ability, .. } if *ability == AbilityId::SUN_STRIKE
                    )
                });
            });
            if ss_tick.is_none() && saw {
                ss_tick = Some(invoker.frame().header().tick);
            }
        }
        let ss_tick = ss_tick.expect("Sun Strike cast tick");
        for _ in 0..30 {
            Client::step(&mut invoker, &mut es);
        }

        // Cast Earthshaker Echo Slam (0s cast point).
        let echo = slot_of(&mut es, SlotId::of::<1>(), AbilityId::ECHO_SLAM);
        let at = es.frame().presented();
        es.act(Input::Play(at, Action::Cast(echo, Target::None)));
        let mut es_tick = None;
        for _ in 0..36 {
            let mut saw = false;
            Client::step_observing(&mut es, &mut invoker, |t| {
                saw |= t.facts().any(|f| {
                    matches!(
                        f.event(),
                        EventKind::AbilityCast { ability, .. } if *ability == AbilityId::ECHO_SLAM
                    )
                });
            });
            if es_tick.is_none() && saw {
                es_tick = Some(es.frame().header().tick);
            }
        }
        let es_tick = es_tick.expect("Echo Slam cast tick");
        for _ in 0..30 {
            Client::step(&mut invoker, &mut es);
        }

        invoker.act(Input::Leave);
        es.act(Input::EndTurn);
        invoker.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        (ss_tick, es_tick)
    };

    let (cache, pack) = cook_full_scoped_pack(&replay_path);
    let replay_bytes = fs::read(&replay_path).expect("read replay");
    let viewport = [1280, 720];
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");
    let eval_at = base
        .after(Duration::from_nanos(1_000_000_000))
        .expect("eval instant");

    let open_at = |tick: u32| {
        let mut c = PureCpuClient::new(
            Match::recording(replay_bytes.clone(), base, Perspective::Spectator)
                .expect("open recording"),
            base,
            viewport,
        );
        feed_all_shards(&mut c, eval_at, Arc::clone(&pack), |p, req| {
            cache.load(p, req)
        })
        .expect("mount pack");
        c.input(eval_at, Input::Transport(Control::Seek(Tick::new(tick))))
            .expect("seek");
        c.input(eval_at, Input::Transport(Control::Pause))
            .expect("pause");
        c.focus_point(eval_at, stage);
        c
    };

    let mut mismatches = Vec::new();
    let mut saw_ss_cast = false;
    let mut saw_es_cast = false;

    for (label, cast_tick, hero_id, expected_seq_hint) in [
        ("sun_strike", ss_cast_tick, HeroId::INVOKER, "sun_strike"),
        ("echo_slam", es_cast_tick, HeroId::EARTHSHAKER, "echo_slam"),
    ] {
        // Watch continuously from cast_tick - 6 through cast_tick + 22, calling prepare_frame on
        // every single tick, and compare against a fresh client that seeks directly to each offset.
        let mut watched = open_at(cast_tick.saturating_sub(6));
        let mut step_at = eval_at;
        let mut watched_frames = std::collections::BTreeMap::new();
        for t in cast_tick.saturating_sub(6)..=cast_tick + 22 {
            watched
                .input(step_at, Input::Transport(Control::Seek(Tick::new(t))))
                .expect("step watched");
            watched
                .input(step_at, Input::Transport(Control::Pause))
                .expect("pause watched");
            let frame = watched
                .prepare_frame(step_at)
                .expect("watched prepare_frame")
                .expect("watched frame");
            let hero_entity = watched
                .match_snapshot(step_at)
                .frame
                .and_then(|f| {
                    f.units()
                        .find(|u| u.observation().hero == Some(hero_id))
                        .map(|u| u.observation().id)
                })
                .expect("hero entity");
            let seq = watched
                .cast()
                .sequence(hero_entity)
                .unwrap_or("")
                .to_owned();
            if t == cast_tick + 3 {
                if label == "sun_strike" {
                    saw_ss_cast = seq.contains(expected_seq_hint);
                } else {
                    saw_es_cast = seq.contains(expected_seq_hint) || seq.contains("cast4");
                }
            }
            let caster_actors: Vec<_> = frame
                .draw
                .actors
                .into_iter()
                .filter(|a| {
                    dotaoss_proto::EntityId::new(
                        a.draw_key.instance_key.slot,
                        a.draw_key.instance_key.generation,
                    ) == hero_entity
                })
                .collect();
            watched_frames.insert(t, (caster_actors, seq));
            step_at = step_at
                .after(Duration::from_nanos(33_333_333))
                .expect("advance instant");
        }

        for offset in [3_u32, 5, 8, 14, 22] {
            let target_tick = cast_tick + offset;
            let mut sought = open_at(target_tick);
            let sought_frame = sought
                .prepare_frame(eval_at)
                .expect("sought prepare_frame")
                .expect("sought frame");
            let hero_entity = sought
                .match_snapshot(eval_at)
                .frame
                .and_then(|f| {
                    f.units()
                        .find(|u| u.observation().hero == Some(hero_id))
                        .map(|u| u.observation().id)
                })
                .expect("hero entity");
            let sought_seq = sought.cast().sequence(hero_entity).unwrap_or("").to_owned();
            let sought_caster: Vec<_> = sought_frame
                .draw
                .actors
                .into_iter()
                .filter(|a| {
                    dotaoss_proto::EntityId::new(
                        a.draw_key.instance_key.slot,
                        a.draw_key.instance_key.generation,
                    ) == hero_entity
                })
                .collect();
            let (watched_caster, watched_seq) = &watched_frames[&target_tick];
            // Base sequence must match across every offset (+3, +5, +8, +14, +22).
            // During active cast after any entry cross-fade completes (echo_slam: all offsets,
            // since its clip spans >22 ticks; sun_strike: +8 and +14, after its 0.05s cast-point
            // windup + entry cross-fade at +3/+5 and before its finite clip finishes and returns
            // to `idle_anim` by +22, where continuous playback and a fresh seek anchor the idle
            // loop phase and exit cross-fade at different timestamps), full `ActorDraw` and
            // skeletal `anim_digest` must match bit-identically between continuous playback and
            // direct replay seek.
            let require_bit_exact =
                label == "echo_slam" || (label == "sun_strike" && matches!(offset, 8 | 14));
            if sought_seq != *watched_seq || (require_bit_exact && sought_caster != *watched_caster)
            {
                let first_diff = sought_caster
                    .iter()
                    .zip(watched_caster.iter())
                    .enumerate()
                    .find(|(_, (s, w))| s != w)
                    .map(|(i, (s, w))| {
                        format!(
                            "part[{i}] digest_eq={} draw_key_eq={} bracket_eq={} face_eq={}",
                            s.anim_digest == w.anim_digest,
                            s.draw_key == w.draw_key,
                            s.bracket == w.bracket,
                            s.face == w.face,
                        )
                    })
                    .unwrap_or_else(|| {
                        format!(
                            "len sought={} watched={}",
                            sought_caster.len(),
                            watched_caster.len()
                        )
                    });
                mismatches.push(format!(
                    "{label}+{}t: watched_seq={watched_seq:?} sought_seq={sought_seq:?} {first_diff}",
                    offset,
                ));
            }
        }
    }

    expect(
        (saw_ss_cast, saw_es_cast, mismatches),
        Expected::contract(
            "Sun Strike and Echo Slam play their cast sequences across +3/+5/+8/+14/+22 and match DrawFrame.actors bit-identically during active cast between continuous playback and direct seeks",
            (true, true, Vec::<String>::new()),
        ),
    );
}
