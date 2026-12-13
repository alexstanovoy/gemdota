//! End-to-end replay feed verification over real `.brp` recordings from live `bota_server`:
//! play, pause, resume, speed changes, backward/forward seeks, and fog-isolated perspective switches.
#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
use bota_proto::{AbilitySlot, Target};
use bota_proto::{HeroId, SlotId, Team, Vec2};
use gemdota2_engine::api::{
    Action, Clock, Control, Input, Instant, Perspective, Phase, SceneReader, Speed, Tick,
};
use gemdota2_feed::Match;
use gemdota2_testkit::{Client, Expected, Manual, Server, expect};

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}

fn record_real_solo_replay() -> Vec<u8> {
    let path = std::env::temp_dir().join(format!("gemdota2_e2e_replay_{}.brp", std::process::id()));
    let _ = std::fs::remove_file(&path);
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
    let bytes = std::fs::read(&path).expect("server wrote .brp replay");
    let _ = std::fs::remove_file(&path);
    bytes
}

#[test]
fn replay_feed_controls_pause_speed_seek_and_perspective_isolation() {
    let bytes = record_real_solo_replay();
    let ns: u64 = 1_000_000_000;

    // 1. Open in Radiant perspective: sees Radiant hero & Radiant gold, conceals Dire hero & Dire gold.
    let mut feed = Match::recording(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let f0 = feed.snapshot(at(0)).frame.unwrap();
    let rate_hz = u32::from(f0.rate().hz());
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
    let _ = feed.app().next_scene(&mut reader);
    let epoch_before_seek = after_2x.epoch;
    let seek_at = after_2x_at + 1000;
    feed.input_with(
        at(seek_at),
        Input::Transport(Control::Seek(Tick::from_record(first_tick))),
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
        Input::Transport(Control::Seek(Tick::from_record(target_tick))),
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
    use bota_proto::{Audience, Body, Cheat, Speaker};
    use gemdota2_engine::api::Outcome;

    let path = std::env::temp_dir().join(format!(
        "gemdota2_e2e_replay_full_msgs_{}.brp",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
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
    let bytes = std::fs::read(&path).expect("server wrote .brp replay");
    let _ = std::fs::remove_file(&path);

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
    let _ = std::fs::remove_file(path);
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
fn headless_gpu() -> (wgpu::Device, wgpu::Queue, gemdota2_assets::Tier) {
    pollster::block_on(async {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await
            .expect("Vulkan GPU adapter");
        let render_tier = gemdota2_render::Tier::choose(adapter.features()).expect("BC/ETC2/ASTC");
        let asset_tier = match render_tier {
            gemdota2_render::Tier::Bc => gemdota2_assets::Tier::Bc,
            gemdota2_render::Tier::Etc2 => gemdota2_assets::Tier::Etc2,
            gemdota2_render::Tier::Astc => gemdota2_assets::Tier::Astc,
        };
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: render_tier.feature(),
                ..Default::default()
            })
            .await
            .expect("GPU device");
        (device, queue, asset_tier)
    })
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn render_and_readback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    presenter: &mut gemdota2_present::Presenter,
    at: Instant,
    size: [u32; 2],
    format: wgpu::TextureFormat,
) -> Vec<u8> {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("replay-offscreen"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let stats = presenter.present(at, &view).expect("present replay frame");
    expect(
        stats.is_some(),
        Expected::contract("presenter produced a rendered frame", true),
    );

    let bytes_per_row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("replay-readback"),
        size: u64::from(bytes_per_row) * u64::from(size[1]),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(size[1]),
            },
        },
        wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);

    let slice = staging.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv().unwrap().unwrap();
    let mapped = slice.get_mapped_range().expect("mapped readback buffer");
    let mut pixels = Vec::with_capacity((size[0] * size[1] * 4) as usize);
    for row in 0..size[1] as usize {
        let start = row * bytes_per_row as usize;
        pixels.extend_from_slice(&mapped[start..start + (size[0] * 4) as usize]);
    }
    drop(mapped);
    staging.unmap();
    pixels
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn replay_pack_renders_on_vulkan_and_streams_to_web_client() {
    use gemdota2_assets::{
        Cache,
        cook::{cook_pack, inspect_replay, options_from_replay},
    };
    use gemdota2_present::{Presenter, feed_all_shards};
    use gemdota2_render::Batching;
    use gemdota2_web::WebClient;
    use std::sync::Arc;

    let dota_dir =
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let work =
        std::env::temp_dir().join(format!("gemdota2_e2e_pack_replay_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).expect("temp workdir");
    let brp_path = work.join("match.brp");
    let cache_dir = work.join("pack-cache");

    // 1. Record a real SoloMid .brp replay with movement, combat, creeps, and spell casts.
    record_action_solo_replay(&brp_path);
    let replay_bytes = std::fs::read(&brp_path).expect("recorded replay bytes");

    // 2. Cook a real scoped build-7029 pack directly from the .brp replay.
    let (device, queue, asset_tier) = headless_gpu();
    let summary = inspect_replay(&brp_path).expect("inspect replay");
    let mut options = options_from_replay(dota_dir, &summary);
    options.tier = asset_tier;
    options.skip_mips = 1;
    options.include_all_units = false;
    let report = cook_pack(&options).expect("cook scoped replay pack");
    expect(
        (
            summary.heroes.len(),
            report.hero_count >= 2,
            report.hud_layout_count > 0,
            report.font_count > 0,
            report.sound_count > 0,
        ),
        Expected::contract(
            "scoped replay cook produces heroes, HUD layouts, fonts, and sounds",
            (2, true, true, true, true),
        ),
    );

    // 3. Store into Cache + Descriptor, then reopen strictly through the runtime Cache path.
    let cache = Cache::new(&cache_dir);
    let _stored = cache
        .store(report.cooked.identity, &report.cooked.bytes)
        .expect("store pack cache");
    cache
        .store_descriptor(&report.descriptor)
        .expect("store descriptor");
    let (desc, pack) = cache
        .open_descriptor()
        .expect("open verified descriptor + pack");

    // 4. Mount onto Presenter + headless Vulkan device and render into an offscreen target.
    let size = [320, 180];
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let ns: u64 = 1_000_000_000;
    let feed = Match::recording(replay_bytes.clone(), at(0), Perspective::Spectator)
        .expect("open replay feed");
    let mut presenter = Presenter::new(feed, at(0), size);
    feed_all_shards(
        &mut presenter,
        at(0),
        Arc::new(pack),
        Some(desc),
        |p, req| cache.load(p, req),
    )
    .expect("feed all shards");
    presenter.attach_gpu(
        device.clone(),
        queue.clone(),
        format,
        size,
        Batching::Direct,
    );
    presenter.hydrate_pack(at(0));

    // Jump to active mid-lane combat (~36 s in) and center on the hero before rendering.
    let combat_tick = Tick::from_record(1080);
    presenter
        .input(at(ns), Input::Transport(Control::Seek(combat_tick)))
        .expect("seek to mid combat");
    presenter.center_on_hero(at(ns));
    let pixels = render_and_readback(&device, &queue, &mut presenter, at(ns), size, format);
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
    let paused_a = presenter.replay_status(at(t_pause)).unwrap();
    let _ = render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_pause + 2 * ns),
        size,
        format,
    );
    let paused_b = presenter.replay_status(at(t_pause + 2 * ns)).unwrap();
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
    let _ = render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_half + ns),
        size,
        format,
    );
    let after_half = presenter.replay_status(at(t_half + ns)).unwrap();

    let t_double = t_half + ns + 1000;
    presenter
        .input(at(t_double), Input::Transport(Control::Rate(Speed::Double)))
        .expect("2x");
    let _ = render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_double + ns),
        size,
        format,
    );
    let after_double = presenter.replay_status(at(t_double + ns)).unwrap();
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
            Input::Transport(Control::Seek(Tick::from_record(opening))),
        )
        .expect("seek back");
    presenter
        .input(
            at(t_rad),
            Input::Perspective(Perspective::Team(Team::Radiant)),
        )
        .expect("radiant view");
    let _ = render_and_readback(&device, &queue, &mut presenter, at(t_rad), size, format);
    let rad_status = presenter.replay_status(at(t_rad)).unwrap();

    let t_dire = t_rad + 1000;
    presenter
        .input(
            at(t_dire),
            Input::Perspective(Perspective::Team(Team::Dire)),
        )
        .expect("dire view");
    let _ = render_and_readback(&device, &queue, &mut presenter, at(t_dire), size, format);
    let dire_status = presenter.replay_status(at(t_dire)).unwrap();

    let t_spec = t_dire + 1000;
    presenter
        .input(at(t_spec), Input::Perspective(Perspective::Spectator))
        .expect("spectator view");
    let _ = render_and_readback(&device, &queue, &mut presenter, at(t_spec), size, format);
    let spec_status = presenter.replay_status(at(t_spec)).unwrap();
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

    // 6. Verify WebClient HTTP 206 streaming against Encoded::write_web.
    let mut web_bin = Vec::new();
    let web_manifest = report
        .cooked
        .bytes
        .write_web(report.cooked.identity, &mut web_bin)
        .expect("encode web pack");
    let mut web_client = WebClient::open_replay(&replay_bytes, 0, "spectator").expect("web replay");
    let idx_range = web_client
        .begin_pack(&report.descriptor.encode(), &web_manifest.encode())
        .expect("begin_pack");
    let (idx_off, idx_len, total) = (idx_range[0] as usize, idx_range[1] as usize, idx_range[2]);
    let idx_hdr = format!("bytes {}-{}/{}", idx_off, idx_off + idx_len - 1, total);
    let shard_ranges = web_client
        .mount_pack_index(206, &idx_hdr, &web_bin[idx_off..idx_off + idx_len])
        .expect("mount_pack_index");
    let mut done = false;
    for chunk in shard_ranges.as_chunks::<3>().0 {
        let ordinal = chunk[0] as u32;
        let off = chunk[1] as usize;
        let len = chunk[2] as usize;
        let hdr = format!("bytes {}-{}/{}", off, off + len - 1, total);
        done = web_client
            .push_pack_shard(ordinal, 206, &hdr, &web_bin[off..off + len])
            .expect("push_pack_shard");
    }
    web_client
        .hydrate_pack(1_000_000)
        .expect("hydrate web pack");
    let web_pack_json = web_client.pack_status();
    let web_replay_json = web_client
        .replay_status(1_000_000)
        .expect("status")
        .unwrap();
    expect(
        (
            done,
            web_pack_json.contains("\"mounted\":true"),
            web_pack_json.contains("\"world\":true"),
            web_pack_json.contains("\"terrain\":true"),
            web_pack_json.contains("\"hud\":true"),
            web_pack_json.contains("\"audio\":true"),
            web_replay_json.contains("\"perspective\":\"spectator\""),
        ),
        Expected::contract(
            "WebClient streams HTTP 206 pack shards and hydrates world, terrain, HUD, and audio",
            (true, true, true, true, true, true, true),
        ),
    );

    let _ = std::fs::remove_dir_all(&work);
}
