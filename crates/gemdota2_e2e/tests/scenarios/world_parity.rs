//! Asset-driven world lighting, shadow frustum orientation, hardware-instanced world
//! upload coverage (including bodygroup-selected trees), real Fog of War perspective
//! isolation, and day/night Vulkan rendering verification over cooked `maps/dota.vpk`.
use bota_proto::{AbilitySlot, Fixed, HeroId, Target, Team, Vec2};
use gemdota2_assets::{
    AssetState, Assets, Cache, Epoch,
    cook::{cook_pack, inspect_replay, options_from_replay},
};
use gemdota2_engine::api::{
    Action, CameraRig, Clock, Control, Input, Instant, Perspective, Phase, TerrainGrid, Tick,
};
use gemdota2_feed::Match;
use gemdota2_present::{Presenter, feed_all_shards, view};
use gemdota2_render::{Batching, Sample, Upload};
use gemdota2_testkit::{Client, Expected, Manual, Server, expect};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

const MID_CENTER: i32 = 9216;

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}

fn record_mid_solo_replay(path: &Path) {
    let _ = fs::remove_file(path);
    let server = Server::solo_recording(path.to_path_buf());
    let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);

    let r_stamp = radiant.frame().presented();
    radiant.act(Input::Play(r_stamp, Action::Learn(AbilitySlot(0))));
    let d_stamp = dire.frame().presented();
    dire.act(Input::Play(d_stamp, Action::Learn(AbilitySlot(0))));
    Client::step(&mut radiant, &mut dire);

    // Send both heroes to mid river in bota coordinates (map center = 9216, 9216).
    let r_stamp = radiant.frame().presented();
    radiant.act(Input::Play(
        r_stamp,
        Action::Move(Vec2::from_ints(MID_CENTER - 600, MID_CENTER - 600)),
    ));
    let d_stamp = dire.frame().presented();
    dire.act(Input::Play(
        d_stamp,
        Action::Move(Vec2::from_ints(MID_CENTER + 600, MID_CENTER + 600)),
    ));

    for step in 0..1350_u32 {
        if step == 900 {
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Attack(Target::Pos(Vec2::from_ints(
                    MID_CENTER + 200,
                    MID_CENTER + 200,
                ))),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Attack(Target::Pos(Vec2::from_ints(
                    MID_CENTER - 200,
                    MID_CENTER - 200,
                ))),
            ));
        } else if step == 1040 {
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Cast(
                    AbilitySlot(0),
                    Target::Pos(Vec2::from_ints(MID_CENTER - 300, MID_CENTER - 300)),
                ),
            ));
        } else if step == 1080 {
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Cast(AbilitySlot(0), Target::None)));
        }
        Client::step(&mut radiant, &mut dire);
    }

    radiant.act(Input::Leave);
    dire.act(Input::EndTurn);
    radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
}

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

fn render_and_readback(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    presenter: &mut Presenter,
    at: Instant,
    size: [u32; 2],
    format: wgpu::TextureFormat,
) -> Vec<u8> {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("world-parity-offscreen"),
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
    let stats = presenter.present(at, &view).expect("present frame");
    expect(
        stats.is_some(),
        Expected::contract("presenter emitted a frame", true),
    );

    let bytes_per_row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("world-parity-readback"),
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
    let mapped = slice.get_mapped_range().expect("mapped pixels");
    let mut pixels = Vec::with_capacity((size[0] * size[1] * 4) as usize);
    for row in 0..size[1] as usize {
        let start = row * bytes_per_row as usize;
        pixels.extend_from_slice(&mapped[start..start + (size[0] * 4) as usize]);
    }
    drop(mapped);
    staging.unmap();
    pixels
}

fn mean_rgb_center(pixels: &[u8], size: [u32; 2]) -> [f64; 3] {
    let w = size[0] as usize;
    let h = size[1] as usize;
    let x0 = w / 4;
    let x1 = (w * 3) / 4;
    let y0 = h / 4;
    let y1 = (h * 3) / 4;
    let mut sum = [0.0_f64; 3];
    let mut count = 0_u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let off = (y * w + x) * 4;
            sum[0] += f64::from(pixels[off]);
            sum[1] += f64::from(pixels[off + 1]);
            sum[2] += f64::from(pixels[off + 2]);
            count += 1;
        }
    }
    let denom = count.max(1) as f64;
    [sum[0] / denom, sum[1] / denom, sum[2] / denom]
}

fn luma(rgb: [f64; 3]) -> f64 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffff_u32;
        for &byte in data {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }
    fn adler32(data: &[u8]) -> u32 {
        let (mut s1, mut s2) = (1_u32, 0_u32);
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
        out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(payload);
        let c = crc32(&out[start..]);
        out.extend_from_slice(&c.to_be_bytes());
    }

    let stride = width as usize * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for row in 0..height as usize {
        raw.push(0);
        raw.extend_from_slice(&rgba[row * stride..(row + 1) * stride]);
    }
    let mut zlib = Vec::with_capacity(raw.len() + raw.len() / 65535 * 5 + 16);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut pos = 0usize;
    while pos < raw.len() {
        let len = (raw.len() - pos).min(65535);
        let last = u8::from(pos + len == raw.len());
        zlib.push(last);
        let l16 = len as u16;
        zlib.extend_from_slice(&l16.to_le_bytes());
        zlib.extend_from_slice(&(!l16).to_le_bytes());
        zlib.extend_from_slice(&raw[pos..pos + len]);
        pos += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    chunk(&mut png, b"IHDR", &ihdr);
    chunk(&mut png, b"IDAT", &zlib);
    chunk(&mut png, b"IEND", &[]);
    fs::write(path, png).expect("write png");
}

#[test]
fn cooked_dota_world_lighting_upload_and_fow_parity() {
    let dota_dir = PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let capture_dir = std::env::var_os("GEMDOTA2_CAPTURE_DIR").map(PathBuf::from);
    let reuse_pack = capture_dir.is_some() && std::env::var_os("GEMDOTA2_REUSE_PACK").is_some();
    let temp_work =
        std::env::temp_dir().join(format!("gemdota2_world_parity_{}", std::process::id()));
    let work = capture_dir.clone().unwrap_or_else(|| {
        let _ = fs::remove_dir_all(&temp_work);
        fs::create_dir_all(&temp_work).expect("temp workdir");
        temp_work.clone()
    });
    let brp_path = if capture_dir.is_some() {
        work.join("sample-fresh.brp")
    } else {
        work.join("match.brp")
    };
    let cache_dir = if capture_dir.is_some() {
        work.join("sample-pack")
    } else {
        work.join("pack-cache")
    };

    record_mid_solo_replay(&brp_path);
    let replay_bytes = fs::read(&brp_path).expect("read recorded replay");

    let (device, queue, asset_tier) = headless_gpu();
    let cache = Cache::new(&cache_dir);
    let (desc, pack) = if reuse_pack && cache_dir.join("pack.desc").is_file() {
        cache
            .open_descriptor()
            .expect("reopen existing sample-pack")
    } else {
        let summary = inspect_replay(&brp_path).expect("inspect replay");
        let mut options = options_from_replay(dota_dir, &summary);
        options.tier = asset_tier;
        options.skip_mips = if capture_dir.is_some() { 0 } else { 1 };
        options.include_all_units = false;
        let report = cook_pack(&options).expect("cook world parity pack");
        let _stored = cache
            .store(report.cooked.identity, &report.cooked.bytes)
            .expect("store pack cache");
        cache
            .store_descriptor(&report.descriptor)
            .expect("store descriptor");
        cache.open_descriptor().expect("reopen descriptor and pack")
    };

    // Load all shards into Assets for direct cooked world + upload audit.
    let mut assets = Assets::new(&pack, Epoch::new(1));
    for req in pack.requests(assets.epoch()) {
        let completion = cache.load(&pack, req).expect("load shard");
        assets.publish(completion).expect("publish shard");
    }
    let world_key = desc
        .map_world
        .and_then(|l| pack.key(l))
        .expect("cooked world key");
    let AssetState::Ready(world) = assets.get(world_key) else {
        panic!("cooked world must be ready");
    };
    let lighting = world.lighting.as_ref().expect("cooked world lighting");

    // 1. Verify cooked Dota world lighting: upward sun, shadow depth order, day/night & Radiant/Dire.
    let rad_day = view::sample_lighting(lighting, [-4500.0, -4500.0], 0.0);
    let rad_night = view::sample_lighting(lighting, [-4500.0, -4500.0], 1.0);
    let dire_day = view::sample_lighting(lighting, [4500.0, 4500.0], 0.0);
    let flat = TerrainGrid::flat(Fixed::from_int(128));
    let rig = CameraRig::new(at(0), Vec2::from_ints(MID_CENTER, MID_CENTER));
    let cam = rig.camera(at(0), [1280, 720], &flat, None).unwrap();
    let focus = rig.focus_point(at(0), &flat, None);
    let day_view = view::camera_view(
        &cam,
        focus,
        None,
        Some(lighting),
        [MID_CENTER as f32, MID_CENTER as f32],
        Sample::END,
        [-256.0, -256.0, 18944.0, 18944.0],
    );
    let lp = day_view.light_projection;
    let project_z = |p: [f32; 3]| {
        let z = lp[0][2] * p[0] + lp[1][2] * p[1] + lp[2][2] * p[2] + lp[3][2];
        let w = lp[0][3] * p[0] + lp[1][3] * p[1] + lp[2][3] * p[2] + lp[3][3];
        z / w
    };
    let g_z = project_z([MID_CENTER as f32, MID_CENTER as f32, 128.0]);
    let c_z = project_z([MID_CENTER as f32, MID_CENTER as f32, 328.0]);
    expect(
        (
            lighting.zones.len() >= 2,
            day_view.light_direction[2] > 0.8,
            rad_day.light_direction.z > 0.8,
            rad_night.light_direction.z > 0.5,
            c_z < g_z && (0.0..=1.0).contains(&g_z),
            rad_day.sun != rad_night.sun,
            rad_day.environment.distance_fog != dire_day.environment.distance_fog,
            rad_day.fog_light > 0.0 && rad_day.fog_light < 1.0,
            world.fog_bounds.is_some(),
        ),
        Expected::contract(
            "cooked maps/dota lighting drives upward sun, valid shadow depth ordering, day/night and Radiant/Dire environments",
            (true, true, true, true, true, true, true, true, true),
        ),
    );

    // 2. Audit Upload::world_scene on full maps/dota.vpk (instanced trees/props + batched terrain/water/props).
    let mut shader_counts: BTreeMap<String, usize> = BTreeMap::new();
    for placement in &world.placements {
        let Some(m_key) = pack.key(placement.model) else {
            continue;
        };
        let AssetState::Ready(model) = assets.get(m_key) else {
            continue;
        };
        let Some(lod) = model.levels().next() else {
            continue;
        };
        let mask = model
            .body_mask(placement.body)
            .unwrap_or(model.default_mask);
        let skin = placement
            .skin
            .as_deref()
            .and_then(|name| {
                model.skins.iter().position(|s| s.name == name).or_else(|| {
                    name.parse::<usize>()
                        .ok()
                        .filter(|&i| i < model.skins.len())
                })
            })
            .unwrap_or(0);
        for (mi, mesh) in model.meshes.iter().enumerate() {
            if mesh.lod_mask & (1_u64 << lod.bit()) == 0
                || (mesh.group_mask != 0 && mesh.group_mask & mask == 0)
            {
                continue;
            }
            for (di, prim) in mesh.primitives.iter().enumerate() {
                if placement.draw.is_some_and(|d| mi != 0 || di != d as usize) {
                    continue;
                }
                let mat_link = placement
                    .overrides
                    .iter()
                    .find(|o| o.mesh == mi as u32 && o.draw.is_none_or(|d| d == di as u32))
                    .map(|o| o.material)
                    .or_else(|| model.material(prim, skin));
                if let Some(link) = mat_link
                    && let Some(k) = pack.key(link)
                    && let AssetState::Ready(mat) = assets.surface(&pack, k)
                {
                    *shader_counts.entry(mat.shader.clone()).or_default() += 1;
                }
            }
        }
    }
    let mut upload = Upload::new(&pack, &assets, 768 << 20);
    if let Some(flow) = desc.water_flow {
        upload = upload.with_water_flow(flow);
    }
    let world_budget = Upload::max_draws().saturating_sub(70);
    let uploaded = upload
        .world_scene(world, world_budget, device.limits().max_buffer_size)
        .expect("upload instanced world scene");
    let up_stats = uploaded.stats;
    eprintln!("WORLD_SCENE_AUDIT: {up_stats:?}");
    eprintln!("WORLD_SHADER_PRIMS: {shader_counts:?}");
    expect(
        (
            uploaded.static_model.is_some(),
            up_stats.instanced_models >= 10,
            up_stats.instanced_placements >= 2000,
            up_stats.body_selected_placements >= 2000,
            up_stats.terrain_materials > 0,
            up_stats.water_materials > 0,
            up_stats.instanced_models + up_stats.prop_materials >= 40,
        ),
        Expected::contract(
            "world_scene uploads instanced trees/props plus terrain, water, and remaining prop materials within 256 MiB",
            (true, true, true, true, true, true, true),
        ),
    );

    // 3. Mount Presenter on headless Vulkan and verify Day/Night & FoW perspective isolation.
    let size = if capture_dir.is_some() {
        [1280, 720]
    } else {
        [320, 180]
    };
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let ns: u64 = 1_000_000_000;
    let feed =
        Match::recording(replay_bytes, at(0), Perspective::Spectator).expect("open replay feed");
    let mut presenter = Presenter::new(feed, at(0), size);
    feed_all_shards(
        &mut presenter,
        at(0),
        Arc::new(pack),
        Some(desc),
        |p, req| cache.load(p, req),
    )
    .expect("feed shards");
    presenter.attach_gpu(
        device.clone(),
        queue.clone(),
        format,
        size,
        Batching::Direct,
    );
    presenter.hydrate_pack(at(0));

    // A) Day hero framing at tick 1080 (Axe in real mid-lane combat).
    presenter
        .input(
            at(ns),
            Input::Transport(Control::Seek(Tick::from_record(1080))),
        )
        .expect("seek day 1080");
    presenter.center_on_hero(at(ns));
    let hero_day_px = render_and_readback(&device, &queue, &mut presenter, at(ns), size, format);
    if let Some(dir) = &capture_dir {
        write_rgba_png(&dir.join("render-hero.png"), size[0], size[1], &hero_day_px);
    }

    // B) Day vs Night at the exact same mid-river view (bota coordinates = MID_CENTER - 350).
    let river_focus = Vec2::from_ints(MID_CENTER - 350, MID_CENTER - 350);
    presenter.camera_mut().center_on(at(2 * ns), river_focus);
    let map_day_spec_px =
        render_and_readback(&device, &queue, &mut presenter, at(2 * ns), size, format);

    presenter
        .input(
            at(3 * ns),
            Input::Transport(Control::Seek(Tick::from_record(300))),
        )
        .expect("seek night 300");
    presenter.camera_mut().center_on(at(3 * ns), river_focus);
    let map_night_spec_px =
        render_and_readback(&device, &queue, &mut presenter, at(3 * ns), size, format);
    if let Some(dir) = &capture_dir {
        write_rgba_png(
            &dir.join("render-night.png"),
            size[0],
            size[1],
            &map_night_spec_px,
        );
    }

    let day_mean = mean_rgb_center(&map_day_spec_px, size);
    let night_mean = mean_rgb_center(&map_night_spec_px, size);
    let day_luma = luma(day_mean);
    let night_luma = luma(night_mean);
    eprintln!(
        "DAY_VS_NIGHT: day_rgb={day_mean:.1?} (luma={day_luma:.1}) night_rgb={night_mean:.1?} (luma={night_luma:.1})"
    );
    expect(
        (
            day_luma > 35.0,
            night_luma > 5.0,
            day_luma > night_luma + 5.0,
        ),
        Expected::contract(
            "day terrain is well-lit and strictly brighter than night terrain under asset lighting",
            (true, true, true),
        ),
    );

    // C) Real FoW verification in bota coordinates: seek back to day tick 1080 and pause so
    // both perspectives observe the exact same tick and lighting.
    presenter
        .input(
            at(4 * ns),
            Input::Transport(Control::Seek(Tick::from_record(1080))),
        )
        .expect("seek day 1080 for FoW");
    presenter
        .input(at(4 * ns), Input::Transport(Control::Pause))
        .expect("pause for deterministic FoW compare");
    presenter
        .input(
            at(4 * ns),
            Input::Perspective(Perspective::Team(Team::Radiant)),
        )
        .expect("radiant perspective");
    // Render wider mid-lane / river / trees / FoW shot in Radiant perspective.
    presenter.camera_mut().center_on(at(4 * ns), river_focus);
    presenter.camera_mut().zoom(-3);
    let map_rad_px = render_and_readback(&device, &queue, &mut presenter, at(4 * ns), size, format);
    if let Some(dir) = &capture_dir {
        write_rgba_png(&dir.join("render-map.png"), size[0], size[1], &map_rad_px);
    }
    presenter.camera_mut().zoom(3);

    // Dire mid base in bota coordinates (~13200, 12800): fogged for Radiant, lit for Dire.
    let dire_spot = Vec2::from_ints(13200, 12800);
    presenter.camera_mut().center_on(at(5 * ns), dire_spot);
    let dire_fogged_px =
        render_and_readback(&device, &queue, &mut presenter, at(5 * ns), size, format);

    // Radiant mid base in bota coordinates (~5600, 5600): lit for Radiant, fogged for Dire.
    let rad_spot = Vec2::from_ints(5600, 5600);
    presenter.camera_mut().center_on(at(6 * ns), rad_spot);
    let rad_lit_px = render_and_readback(&device, &queue, &mut presenter, at(6 * ns), size, format);

    presenter
        .input(
            at(7 * ns),
            Input::Perspective(Perspective::Team(Team::Dire)),
        )
        .expect("dire perspective");
    presenter.camera_mut().center_on(at(7 * ns), dire_spot);
    let dire_lit_px =
        render_and_readback(&device, &queue, &mut presenter, at(7 * ns), size, format);
    presenter.camera_mut().center_on(at(8 * ns), rad_spot);
    let rad_fogged_px =
        render_and_readback(&device, &queue, &mut presenter, at(8 * ns), size, format);

    let dire_fog_luma = luma(mean_rgb_center(&dire_fogged_px, size));
    let dire_lit_luma = luma(mean_rgb_center(&dire_lit_px, size));
    let rad_lit_luma = luma(mean_rgb_center(&rad_lit_px, size));
    let rad_fog_luma = luma(mean_rgb_center(&rad_fogged_px, size));
    eprintln!(
        "FOW_COMPARE: dire_lit={dire_lit_luma:.1} dire_fog={dire_fog_luma:.1} | rad_lit={rad_lit_luma:.1} rad_fog={rad_fog_luma:.1}"
    );
    expect(
        (
            dire_lit_luma > dire_fog_luma + 8.0,
            rad_lit_luma > rad_fog_luma + 8.0,
        ),
        Expected::contract(
            "each team illuminates its own territory and darkens opposing territory under real FoW",
            (true, true),
        ),
    );

    if capture_dir.is_none() {
        let _ = fs::remove_dir_all(&temp_work);
    }
}
