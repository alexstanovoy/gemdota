//! End-to-end replay feed verification over real `.drp` recordings from live `dotaoss_server`:
//! play, pause, resume, speed changes, backward/forward seeks, and fog-isolated perspective switches.
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
use dotaoss_proto::{AbilitySlot, Target};
use dotaoss_proto::{HeroId, SlotId, Team, Vec2};
use gemdota2_engine::api::{
    Action, Clock, Control, Input, Instant, Perspective, Phase, SceneReader, Speed, Tick,
};
use gemdota2_feed::Match;
use gemdota2_present::api::Presenter;
use gemdota2_testkit::{Client, Expected, Manual, Server, expect};
use std::sync::atomic::{AtomicU32, Ordering};

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}

fn record_real_solo_replay() -> Vec<u8> {
    // Tests of one process record at the same time.
    static RECORDINGS: AtomicU32 = AtomicU32::new(0);
    let recording = RECORDINGS.fetch_add(1, Ordering::Relaxed);
    let name = format!("gemdota2_e2e_replay_{}_{recording}.drp", std::process::id());
    let path = std::env::temp_dir().join(name);
    super::remove_if_exists(&path);
    {
        let server = Server::solo_recording(path.clone());
        let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        let r_stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            r_stamp,
            Action::Move(Vec2::from_ints(-6400, -6000)),
        ));
        let d_stamp = dire.frame().presented();
        dire.act(Input::Play(
            d_stamp,
            Action::Move(Vec2::from_ints(6400, 6000)),
        ));
        for _ in 0..40 {
            Client::step(&mut radiant, &mut dire);
        }
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }
    let bytes = std::fs::read(&path).expect("server wrote .drp replay");
    super::remove_if_exists(&path);
    bytes
}

#[test]
fn replay_feed_controls_pause_speed_seek_and_perspective_isolation() {
    let bytes = record_real_solo_replay();
    let ns: u64 = 1_000_000_000;

    // 1. Open in Radiant perspective: sees Radiant hero & Radiant gold, conceals Dire hero & Dire gold.
    let mut feed = Match::recording(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let f0 = feed.snapshot(at(0)).frame.unwrap();
    let rate_hz = u32::from(f0.rate().per_second());
    let first_tick = f0.header().tick;
    let rad_gold_visible = f0
        .players()
        .iter()
        .find(|p| p.slot == SlotId(0))
        .is_some_and(|p| p.gold.is_some());
    let dire_gold_hidden = f0
        .players()
        .iter()
        .find(|p| p.slot == SlotId(1))
        .is_some_and(|p| p.gold.is_none());
    expect(
        (
            f0.perspective(),
            f0.hero(SlotId(0)).is_some(),
            f0.hero(SlotId(1)).is_none(),
            rad_gold_visible,
            dire_gold_hidden,
        ),
        Expected::contract(
            "Radiant replay perspective exposes own hero/gold and conceals Dire hero/gold",
            (Perspective::Team(Team::Radiant), true, true, true, true),
        ),
    );

    // 2. Advance 0.5 s at 1x speed and verify smooth tick + Q0.16 interpolation.
    feed.advance(at(ns / 2), |_| {}).unwrap();
    let half_sec = feed.snapshot(at(ns / 2)).frame.unwrap();
    expect(
        half_sec.header().tick >= first_tick + rate_hz / 2 - 1,
        Expected::contract("normal 1x playback advances ~R/2 ticks in 0.5 s", true),
    );

    // 3. Pause freezes exact tick and Q0.16 fraction across 5 s of elapsed host time.
    let pause_at = ns / 2 + 12_345_678;
    feed.advance(at(pause_at), |_| {}).unwrap();
    feed.input_with(at(pause_at), Input::Transport(Control::Pause), |_| {})
        .unwrap();
    let frozen = feed.snapshot(at(pause_at)).frame.unwrap().header();
    let later = feed.snapshot(at(pause_at + 5 * ns)).frame.unwrap().header();
    expect(
        (later.tick, later.fraction),
        Expected::contract(
            "pause holds exact tick and sub-tick fraction across wall time",
            (frozen.tick, frozen.fraction),
        ),
    );

    // 4. Resume at 2x speed advances twice as fast.
    let resume_at = pause_at + 5 * ns;
    feed.input_with(
        at(resume_at),
        Input::Transport(Control::Rate(Speed::Double)),
        |_| {},
    )
    .unwrap();
    feed.input_with(at(resume_at), Input::Transport(Control::Resume), |_| {})
        .unwrap();
    let after_2x_at = resume_at + ns / 4;
    feed.advance(at(after_2x_at), |_| {}).unwrap();
    let after_2x = feed.snapshot(at(after_2x_at)).frame.unwrap().header();
    expect(
        after_2x.tick >= frozen.tick + rate_hz / 2 - 1,
        Expected::contract("2x speed advances ~R/2 ticks in 0.25 s", true),
    );

    // 5. Seek backward to opening tick bumps epoch and resets SceneReader to a clean baseline.
    let mut reader = SceneReader::default();
    let _baseline = feed.app().next_scene(&mut reader);
    let epoch_before_seek = after_2x.epoch;
    let seek_at = after_2x_at + 1000;
    feed.input_with(
        at(seek_at),
        Input::Transport(Control::Seek(Tick::new(first_tick))),
        |_| {},
    )
    .unwrap();
    let rewound = feed.snapshot(at(seek_at)).frame.unwrap().header();
    let batch = feed.app().next_scene(&mut reader).unwrap();
    expect(
        (
            rewound.tick,
            rewound.fraction,
            rewound.epoch > epoch_before_seek,
            batch.baseline(),
        ),
        Expected::contract(
            "seek lands on exact edge, bumps epoch, and emits fresh scene baseline",
            (first_tick, 0, true, true),
        ),
    );

    // 6. Seek forward to tick first_tick + 15.
    let fwd_at = seek_at + 1000;
    let target_tick = first_tick + 15;
    feed.input_with(
        at(fwd_at),
        Input::Transport(Control::Seek(Tick::new(target_tick))),
        |_| {},
    )
    .unwrap();
    expect(
        feed.snapshot(at(fwd_at)).frame.unwrap().header().tick,
        Expected::contract("forward seek reaches requested tick", target_tick),
    );

    // 7. Perspective switch: Radiant -> Dire -> Spectator with strict fog isolation.
    let switch_dire_at = fwd_at + 1000;
    let epoch_before_dire = feed.snapshot(at(fwd_at)).frame.unwrap().header().epoch;
    feed.input_with(
        at(switch_dire_at),
        Input::Perspective(Perspective::Team(Team::Dire)),
        |_| {},
    )
    .unwrap();
    let dire_view = feed.snapshot(at(switch_dire_at)).frame.unwrap();
    let rad_gold_now_hidden = dire_view
        .players()
        .iter()
        .find(|p| p.slot == SlotId(0))
        .is_some_and(|p| p.gold.is_none());
    let dire_gold_now_visible = dire_view
        .players()
        .iter()
        .find(|p| p.slot == SlotId(1))
        .is_some_and(|p| p.gold.is_some());
    expect(
        (
            dire_view.header().epoch > epoch_before_dire,
            dire_view.perspective(),
            dire_view.hero(SlotId(0)).is_none(),
            dire_view.hero(SlotId(1)).is_some(),
            rad_gold_now_hidden,
            dire_gold_now_visible,
        ),
        Expected::contract(
            "switching to Dire bumps epoch, reveals Dire hero/gold, and conceals Radiant",
            (true, Perspective::Team(Team::Dire), true, true, true, true),
        ),
    );

    let switch_spec_at = switch_dire_at + 1000;
    let epoch_before_spec = dire_view.header().epoch;
    feed.input_with(
        at(switch_spec_at),
        Input::Perspective(Perspective::Spectator),
        |_| {},
    )
    .unwrap();
    let spec_view = feed.snapshot(at(switch_spec_at)).frame.unwrap();
    expect(
        (
            spec_view.header().epoch > epoch_before_spec,
            spec_view.perspective(),
            spec_view.hero(SlotId(0)).is_some(),
            spec_view.hero(SlotId(1)).is_some(),
        ),
        Expected::contract(
            "switching to Spectator bumps epoch and exposes both teams",
            (true, Perspective::Spectator, true, true),
        ),
    );
}

#[test]
fn replay_preserves_match_end_chat_seat_identities_and_scan_state() {
    use dotaoss_proto::{Audience, Body, Cheat, Speaker};
    use gemdota2_engine::api::Outcome;

    let path = std::env::temp_dir().join(format!(
        "gemdota2_e2e_replay_full_msgs_{}.drp",
        std::process::id()
    ));
    super::remove_if_exists(&path);
    {
        let server = Server::demo_recording(path.clone());
        let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);
        radiant.act(Input::Chat {
            audience: Audience::All,
            text: "glhf".into(),
        });
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(stamp, Action::Setup(Cheat::Refresh)));
        for _ in 0..8 {
            Client::step(&mut radiant, &mut dire);
        }
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            stamp,
            Action::Scan(Vec2::from_ints(7104, 10560)),
        ));
        for _ in 0..10 {
            Client::step(&mut radiant, &mut dire);
        }
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }
    let bytes = std::fs::read(&path).expect("server wrote .drp replay");
    super::remove_if_exists(&path);

    let mut feed = Match::recording(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let step_ns: u64 = 100_000_000;
    let mut saw_charged_scan = false;
    let mut saw_spent_scan = false;
    let mut ended_at_ns = 0_u64;

    for i in 1..=60_u64 {
        let now = at(i * step_ns);
        feed.advance(now, |_| {}).unwrap();
        let snap = feed.snapshot(now);
        if let Some(scan) = snap.frame.as_ref().and_then(|f| f.scan()) {
            if scan.charges >= 1 && scan.available {
                saw_charged_scan = true;
            } else if saw_charged_scan && scan.charges == 0 && !scan.available {
                saw_spent_scan = true;
            }
        }
        if matches!(snap.phase, Phase::Ended(_)) {
            ended_at_ns = i * step_ns;
            break;
        }
    }

    let final_snap = feed.snapshot(at(ended_at_ns));
    let left_name = final_snap
        .lobby
        .seats
        .iter()
        .find(|s| s.slot == SlotId(0))
        .map(|s| s.name.as_str());
    let right_name = final_snap
        .lobby
        .seats
        .iter()
        .find(|s| s.slot == SlotId(1))
        .map(|s| s.name.as_str());
    let has_chat = final_snap.chat.iter().any(|line| {
        line.heard.from == Speaker::Seat(SlotId(0))
            && matches!(&line.heard.line.body, Body::Text(t) if t == "glhf")
    });
    expect(
        (
            final_snap.phase,
            final_snap.playback.map(|p| p.finished),
            left_name,
            right_name,
            has_chat,
            saw_charged_scan,
            saw_spent_scan,
        ),
        Expected::contract(
            "replay reaches MatchOver Phase::Ended, resolves SeatIdentity roster names, keeps match chat, and tracks ScanState",
            (
                Phase::Ended(Outcome::Finished(Team::Dire)),
                Some(true),
                Some("left"),
                Some("right"),
                true,
                true,
                true,
            ),
        ),
    );

    // Seeking back from Phase::Ended resumes Playing and clears finished.
    let seek_at = at(ended_at_ns + step_ns);
    let first_tick = final_snap.playback.unwrap().first_tick;
    feed.input_with(seek_at, Input::Transport(Control::Seek(first_tick)), |_| {})
        .unwrap();
    let rewound = feed.snapshot(seek_at);
    expect(
        (rewound.phase, rewound.playback.map(|p| p.finished)),
        Expected::contract(
            "seeking back after MatchOver restores Playing",
            (Phase::Playing, Some(false)),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn record_action_solo_replay(path: &std::path::Path) {
    super::remove_if_exists(path);
    let server = Server::solo_recording(path.to_path_buf());
    let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);

    // Learn opening Q abilities (Berserker's Call / Meat Hook) and march to mid lane.
    let r_stamp = radiant.frame().presented();
    radiant.act(Input::Play(r_stamp, Action::Learn(AbilitySlot(0))));
    let d_stamp = dire.frame().presented();
    dire.act(Input::Play(d_stamp, Action::Learn(AbilitySlot(0))));
    Client::step(&mut radiant, &mut dire);

    let r_stamp = radiant.frame().presented();
    radiant.act(Input::Play(
        r_stamp,
        Action::Move(Vec2::from_ints(-500, -500)),
    ));
    let d_stamp = dire.frame().presented();
    dire.act(Input::Play(
        d_stamp,
        Action::Move(Vec2::from_ints(500, 500)),
    ));

    // Run through pregame (30 s) and ~15 s of active mid-lane creep/hero combat.
    for step in 0..1350_u32 {
        if step == 900 {
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Attack(Target::Pos(Vec2::from_ints(200, 200))),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Attack(Target::Pos(Vec2::from_ints(-200, -200))),
            ));
        } else if step == 1080 {
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Cast(AbilitySlot(0), Target::None)));
        } else if step == 1110 {
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Cast(AbilitySlot(0), Target::Pos(Vec2::from_ints(-300, -300))),
            ));
        }
        Client::step(&mut radiant, &mut dire);
    }

    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn replay_pack_renders_on_vulkan_and_streams_to_web_client() {
    use gemdota2_assets::Cache;
    use gemdota2_cooker::{inspect_replay, options_from_replay};
    use gemdota2_present::Presenter;
    use gemdota2_render::Batching;
    use gemdota2_testkit::capture::render_and_readback;
    use gemdota2_web::WebClient;

    let dota_dir =
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let work =
        std::env::temp_dir().join(format!("gemdota2_e2e_pack_replay_{}", std::process::id()));
    super::remove_dir_if_exists(&work);
    std::fs::create_dir_all(&work).expect("temp workdir");
    let drp_path = work.join("match.drp");

    // 1. Record a real SoloMid .drp replay with movement, combat, creeps, and spell casts.
    record_action_solo_replay(&drp_path);
    let replay_bytes = std::fs::read(&drp_path).expect("recorded replay bytes");

    // 2. Reuse or cook a real scoped build-7029 pack directly from the .drp replay.
    let native = super::deterministic_capture::native_harness();
    let asset_tier = native.asset_tier();
    let summary = inspect_replay(&drp_path).expect("inspect replay");
    let mut options = options_from_replay(dota_dir, &summary);
    options.tier = asset_tier;
    options.skip_mips = 1;
    options.include_all_units = false;
    let pack_dir = super::pack_cache::ensure_dual_pack(&options);
    let cache = Cache::new(&pack_dir);

    // 3. Mount onto Presenter + headless Vulkan device and render into an offscreen target.
    let _gpu = super::gpu_permit();
    let (device, queue) = (native.device().clone(), native.queue().clone());
    let size = [320, 180];
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let ns: u64 = 1_000_000_000;
    let feed = Match::recording(replay_bytes.clone(), at(0), Perspective::Spectator)
        .expect("open replay feed");
    let mut presenter = Presenter::new(feed, at(0), size);
    native
        .mount_pack_cached(presenter.client_mut(), at(0), &pack_dir)
        .expect("mount cached pack");
    {
        let app = presenter.session().app();
        let boot = app.boot_descriptor().expect("boot descriptor hydrated");
        let _match_desc = app.match_descriptor().expect("match descriptor hydrated");
        expect(
            (
                summary.heroes.len(),
                boot.appearances.len() >= 2 && !boot.hero_meta.is_empty(),
                !boot.hud_layouts.is_empty(),
                !boot.fonts.is_empty(),
                boot.sound_bank.is_some(),
            ),
            Expected::contract(
                "scoped replay cook produces heroes, HUD layouts, fonts, and sounds",
                (2, true, true, true, true),
            ),
        );
    }
    presenter
        .attach_render_device(native.render_device(), format, size, Batching::Direct)
        .expect("attach GPU");
    presenter.hydrate_pack(at(0));

    // Jump to active mid-lane combat (~36 s in) and center on the hero before rendering.
    let combat_tick = Tick::new(1080);
    presenter
        .input(at(ns), Input::Transport(Control::Seek(combat_tick)))
        .expect("seek to mid combat");
    presenter.center_on_hero(at(ns));
    let pixels =
        render_and_readback(&device, &queue, &mut presenter, at(ns), size, format).expect("render");
    let stats = presenter.mount_stats();
    let mut non_black = 0usize;
    let mut distinct_rgb = std::collections::BTreeSet::new();
    for px in pixels.as_chunks::<4>().0 {
        if px[0] > 4 || px[1] > 4 || px[2] > 4 {
            non_black += 1;
        }
        distinct_rgb.insert((px[0] >> 3, px[1] >> 3, px[2] >> 3));
    }
    expect(
        (
            stats.has_pack,
            stats.has_world,
            stats.has_terrain_grid,
            stats.actor_count > 0,
            stats.has_hud,
            stats.has_audio,
            stats.particle_defs > 0,
            non_black > (size[0] * size[1]) as usize / 8,
            distinct_rgb.len() >= 16,
        ),
        Expected::contract(
            "real cooked pack mounts world, terrain, actors, HUD, audio, particles and draws a non-trivial Vulkan frame",
            (true, true, true, true, true, true, true, true, true),
        ),
    );

    // 5. Exercise pause, 0.5x/2x speed, forward/backward seek, and perspective switch with fog isolation.
    let t_pause = 2 * ns;
    presenter
        .input(at(t_pause), Input::Transport(Control::Pause))
        .expect("pause");
    let paused_a = presenter.transport_status(at(t_pause)).unwrap();
    render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_pause + 2 * ns),
        size,
        format,
    )
    .expect("render paused");
    let paused_b = presenter.transport_status(at(t_pause + 2 * ns)).unwrap();
    expect(
        (paused_a.paused, paused_b.paused, paused_b.tick),
        Expected::contract(
            "paused replay freezes tick across Vulkan redraws",
            (true, true, paused_a.tick),
        ),
    );

    let t_half = t_pause + 2 * ns + 1000;
    presenter
        .input(at(t_half), Input::Transport(Control::Rate(Speed::Half)))
        .expect("0.5x");
    presenter
        .input(at(t_half), Input::Transport(Control::Resume))
        .expect("resume");
    render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_half + ns),
        size,
        format,
    )
    .expect("render half speed");
    let after_half = presenter.transport_status(at(t_half + ns)).unwrap();

    let t_double = t_half + ns + 1000;
    presenter
        .input(at(t_double), Input::Transport(Control::Rate(Speed::Double)))
        .expect("2x");
    render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_double + ns),
        size,
        format,
    )
    .expect("render double speed");
    let after_double = presenter.transport_status(at(t_double + ns)).unwrap();
    expect(
        (
            after_half.speed_quarters,
            after_double.speed_quarters,
            after_double.tick.saturating_sub(after_half.tick)
                > after_half.tick.saturating_sub(paused_b.tick),
        ),
        Expected::contract(
            "2x advances strictly more ticks per second than 0.5x",
            (2, 8, true),
        ),
    );

    // Seek backward to opening tick, switch to Radiant, then Dire, then Spectator.
    let t_rad = t_double + ns + 1000;
    let opening = after_double.first_tick;
    presenter
        .input(
            at(t_rad),
            Input::Transport(Control::Seek(Tick::new(opening))),
        )
        .expect("seek back");
    presenter
        .input(
            at(t_rad),
            Input::Perspective(Perspective::Team(Team::Radiant)),
        )
        .expect("radiant view");
    render_and_readback(&device, &queue, &mut presenter, at(t_rad), size, format)
        .expect("render radiant");
    let rad_status = presenter.transport_status(at(t_rad)).unwrap();

    let t_dire = t_rad + 1000;
    presenter
        .input(
            at(t_dire),
            Input::Perspective(Perspective::Team(Team::Dire)),
        )
        .expect("dire view");
    render_and_readback(&device, &queue, &mut presenter, at(t_dire), size, format)
        .expect("render dire");
    let dire_status = presenter.transport_status(at(t_dire)).unwrap();

    let t_spec = t_dire + 1000;
    presenter
        .input(at(t_spec), Input::Perspective(Perspective::Spectator))
        .expect("spectator view");
    render_and_readback(&device, &queue, &mut presenter, at(t_spec), size, format)
        .expect("render spectator");
    let spec_status = presenter.transport_status(at(t_spec)).unwrap();
    expect(
        (
            rad_status.tick,
            rad_status.perspective,
            dire_status.perspective,
            spec_status.perspective,
        ),
        Expected::contract(
            "seek and Radiant/Dire/Spectator perspective switches redraw cleanly on Vulkan",
            (
                opening,
                Perspective::Team(Team::Radiant),
                Perspective::Team(Team::Dire),
                Perspective::Spectator,
            ),
        ),
    );

    // 6. Verify WebClient Pack v13 CAS streaming + off-thread worker decode against the store.
    let current = cache.read_current().expect("read current.json");
    let root_b3 = *current
        .roots
        .get(&asset_tier)
        .or_else(|| current.roots.values().next())
        .expect("root_b3 in current.json");
    let root_hex: String = root_b3.iter().map(|b| format!("{b:02x}")).collect();
    let manifest_bytes =
        std::fs::read(pack_dir.join(format!("roots/{root_hex}.gd2m"))).expect("read .gd2m");
    let mut web_client =
        WebClient::open_recording(&replay_bytes, 0, "spectator").expect("web recording");
    web_client
        .mount_pack_manifest(&root_hex, &manifest_bytes, 4)
        .expect("mount_pack_manifest");
    let extract_u64 = |obj: &str, key: &str| -> u64 {
        let pat = format!("\"{key}\":");
        let rest = &obj[obj.find(&pat).expect("json u64 key") + pat.len()..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        rest[..end].parse::<u64>().expect("json u64 value")
    };
    let extract_hex = |obj: &str, key: &str| -> String {
        let pat = format!("\"{key}\":\"");
        let rest = &obj[obj.find(&pat).expect("json str key") + pat.len()..];
        rest[..64].to_owned()
    };
    let mut loaded_buckets = 0usize;
    for _ in 0..64 {
        let jobs_json = web_client.desired_pack_jobs().expect("desired_pack_jobs");
        let start = jobs_json.find("\"jobs\":[").expect("jobs key") + "\"jobs\":[".len();
        let rest = &jobs_json[start..];
        let end = rest.find("],\"cancel\"").expect("jobs array end");
        let trimmed = rest[..end].trim();
        if trimmed.is_empty() {
            break;
        }
        for obj in trimmed.split("},{") {
            let job_id = extract_u64(obj, "job_id");
            let epoch = extract_u64(obj, "epoch");
            let bucket = extract_u64(obj, "bucket") as u32;
            let bundle_b3 = extract_hex(obj, "bundle_b3");
            let stored_len = extract_u64(obj, "stored_len") as u32;
            let raw_len = extract_u64(obj, "raw_len") as u32;
            let raw_digest = extract_hex(obj, "raw_digest");
            let wire_bytes = std::fs::read(pack_dir.join(format!("blobs/{bundle_b3}.gd2b")))
                .expect("read .gd2b");
            let flat = gemdota2_web::worker_decode_bundle(
                bucket as u16,
                &bundle_b3,
                stored_len,
                raw_len,
                &raw_digest,
                true,
                &wire_bytes,
            )
            .expect("worker_decode_bundle");
            web_client
                .push_decoded_bundle(job_id, epoch, bucket, &flat)
                .expect("push_decoded_bundle");
            loaded_buckets += 1;
        }
        web_client
            .hydrate_pack(1_000_000)
            .expect("hydrate web pack");
    }
    let web_pack_json = web_client.pack_status();
    let web_phase = web_client.phase();
    expect(
        (
            loaded_buckets > 0,
            web_pack_json.contains("\"mounted\":true"),
            web_pack_json.contains("\"world\":true"),
            web_pack_json.contains("\"terrain\":true"),
            web_pack_json.contains("\"hud\":true"),
            web_pack_json.contains("\"audio\":true"),
            web_phase == "Playing",
        ),
        Expected::contract(
            "WebClient streams Pack v13 CAS bundles via worker_decode_bundle and hydrates world, terrain, HUD, and audio",
            (true, true, true, true, true, true, true),
        ),
    );

    super::remove_dir_if_exists(&work);
}

#[test]
fn watching_a_player_seeks_and_keeps_the_camera_on_that_hero_as_it_walks() {
    let ns: u64 = 1_000_000_000;
    let recording = Match::recording(record_real_solo_replay(), at(0), Perspective::Spectator);
    let mut presenter = Presenter::new(recording.unwrap(), at(0), [1280, 720]);
    presenter.watch_player(at(0), SlotId(1), 1).unwrap();
    // Where the camera is from the hero it should follow, and where that hero is.
    let mut look = |nanos| {
        let prepared = presenter
            .client_mut()
            .prepare_frame(at(nanos))
            .unwrap()
            .unwrap();
        let snap = presenter.match_snapshot(at(nanos));
        let frame = snap.frame.unwrap();
        let hero = frame.hero(SlotId(1)).unwrap().observation().pos;
        let eye = prepared.draw.view.eye;
        (
            frame.header().tick,
            [eye[0] - hero.x.raw, eye[1] - hero.y.raw],
            hero,
        )
    };
    let (tick, offset, hero) = look(0);
    let (_, later_offset, later_hero) = look(ns / 5);
    expect(
        (tick, later_offset == offset, later_hero == hero),
        Expected::contract(
            "watching slot 1 from second 1 opens at tick 30 and moves the camera with its hero",
            (30, true, false),
        ),
    );
}

#[test]
fn watching_a_player_without_a_match_says_that_there_is_none() {
    let mut presenter = Presenter::new(Match::network(), at(0), [1280, 720]);
    let refusal = presenter.watch_player(at(0), SlotId(1), 1).unwrap_err();
    expect(
        refusal.to_string().as_str(),
        Expected::contract(
            "a player can be watched only in a match",
            "watch_player: no active match",
        ),
    );
}
