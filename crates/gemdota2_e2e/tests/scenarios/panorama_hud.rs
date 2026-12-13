//! End-to-end Panorama HUD parity verification across Live and Replay sessions:
//! CSS aspect fidelity (Aghs Scepter/Shard), analytical CSS gradients (Health/Mana bars),
//! hero portrait, minimap hero markers, pointer hit-testing without 3D click-through,
//! and real stock Panorama tooltips (Ability, Passive, Item, Buff, Gold, Glyph).
use bota_proto::{AbilitySlot, Cheat, Fixed, HeroId, ItemId, SlotId, Target, Vec2};
use gemdota2_assets::{
    Cache,
    cook::{cook_pack, inspect_replay, options_from_replay},
};
use gemdota2_engine::api::{
    Action, Clock, Control, Gesture, Hover, Input, InputRouter, Instant, Keys, Perspective, Phase,
    PointerInput, Tick,
};
use gemdota2_feed::Match;
use gemdota2_present::{Presenter, feed_all_shards};
use gemdota2_render::Batching;
use gemdota2_testkit::{Client, Expected, Install, Manual, Server, expect};
use gemdota2_ui::{PanelId, Pointer, Ui, draw::Source as DrawSource};
use std::{path::Path, sync::Arc};

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}

fn panel_center_px(ui: &Ui, id: PanelId) -> [u32; 2] {
    let bounds = ui.panel(id).expect("panel exists").geometry.bounds();
    let phys = ui.viewport().physical(bounds);
    let cx = (phys[0].raw() + phys[2].raw() / 2) / 64;
    let cy = (phys[1].raw() + phys[3].raw() / 2) / 64;
    [cx.max(0) as u32, cy.max(0) as u32]
}

fn named(ui: &Ui, name: &str) -> Result<PanelId, gemdota2_ui::Error> {
    ui.resolve(ui.root(), name)
}

fn tooltip_quad_count(ui: &Ui, window_name: &str) -> usize {
    let Ok(window) = named(ui, window_name) else {
        return 0;
    };
    let Ok(panel) = ui.panel(window) else {
        return 0;
    };
    if !panel.geometry.visible {
        return 0;
    }
    let descendants: std::collections::BTreeSet<PanelId> = ui
        .descendants(window)
        .map(|rows| rows.iter().map(|p| p.id).collect())
        .unwrap_or_default();
    let list = ui.draw_list();
    list.quads()
        .iter()
        .filter(|q| descendants.contains(&q.panel))
        .count()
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
        label: Some("panorama-hud-offscreen"),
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
    let stats = presenter.present(at, &view).expect("present HUD frame");
    expect(
        stats.is_some(),
        Expected::contract("presenter produced a rendered frame", true),
    );

    let bytes_per_row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("panorama-hud-readback"),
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

fn maybe_dump_ppm(name: &str, size: [u32; 2], rgba: &[u8]) {
    let Some(dir) = std::env::var_os("GEMDOTA2_CAPTURE_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(format!("{name}.ppm"));
    let mut out = format!("P6\n{} {}\n255\n", size[0], size[1]).into_bytes();
    out.reserve((size[0] * size[1] * 3) as usize);
    for px in rgba.as_chunks::<4>().0 {
        out.extend_from_slice(&px[..3]);
    }
    std::fs::write(path, out).expect("write capture ppm");
}

fn record_hud_replay(path: &Path) {
    let _ = std::fs::remove_file(path);
    let server = Server::solo_recording(path.to_path_buf());
    let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);

    // Learn Berserker's Call (Q) and Meat Hook (Q) and move to mid lane.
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

    for step in 0..1200_u32 {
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

#[test]
fn replay_and_live_hud_hover_tooltips_aspect_and_gradients() {
    let dota_dir =
        std::path::PathBuf::from(std::env::var_os("DOTA_DIR").expect("set DOTA_DIR to game/dota"));
    let work =
        std::env::temp_dir().join(format!("gemdota2_e2e_panorama_hud_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&work).expect("temp workdir");
    let brp_path = work.join("hud.brp");
    let cache_dir = work.join("pack-cache");

    record_hud_replay(&brp_path);
    let replay_bytes = std::fs::read(&brp_path).expect("recorded replay bytes");

    let (device, queue, asset_tier) = headless_gpu();
    let summary = inspect_replay(&brp_path).expect("inspect replay");
    let mut options = options_from_replay(dota_dir, &summary);
    options.tier = asset_tier;
    options.skip_mips = if std::env::var_os("GEMDOTA2_CAPTURE_DIR").is_some() {
        0
    } else {
        1
    };
    options.include_all_units = false;
    let report = cook_pack(&options).expect("cook scoped HUD pack");

    let cache = Cache::new(&cache_dir);
    let _ = cache
        .store(report.cooked.identity, &report.cooked.bytes)
        .expect("store pack");
    cache
        .store_descriptor(&report.descriptor)
        .expect("store descriptor");
    let (desc, pack) = cache.open_descriptor().expect("open descriptor");

    let size = [1280, 720];
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let ns: u64 = 1_000_000_000;
    let feed = Match::recording(replay_bytes, at(0), Perspective::Spectator).expect("open replay");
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

    // Seek right after Axe casts Berserker's Call (active buff + cooldown + mid-lane fight),
    // then pause so hover fade-in transitions run cleanly against a fixed match tick.
    presenter
        .input(
            at(ns),
            Input::Transport(Control::Seek(Tick::from_record(1095))),
        )
        .expect("seek to active combat");
    presenter
        .input(at(ns + 1000), Input::Transport(Control::Pause))
        .expect("pause replay");
    presenter.center_on_hero(at(ns + 2000));
    let normal_rgba =
        render_and_readback(&device, &queue, &mut presenter, at(ns + 3000), size, format);
    maybe_dump_ppm("hud-normal", size, &normal_rgba);

    // 1. Inspect rendered HUD draw list: aspect-preserved Aghs, real HP/MP gradients, portrait, minimap markers.
    let (
        scepter_aspect_ok,
        shard_aspect_ok,
        has_hp_gradient,
        has_mp_gradient,
        has_portrait,
        has_minimap_markers,
        ability0_px,
        ability2_px,
        gold_px,
        glyph_px,
        tp_px,
        buff0_px,
    ) = {
        let ui = presenter.hud_ui().expect("HUD mounted");
        let list = ui.draw_list();
        let center_block = named(ui, "center_block").expect("center_block");
        let invoker_aghs = ui.resolve(center_block, "InvokerAghsStatusContainer").ok();
        let aghs = ui
            .descendants(center_block)
            .expect("descendants")
            .iter()
            .find_map(|p| {
                (p.name.as_deref() == Some("AghsStatusContainer") && p.parent != invoker_aghs)
                    .then_some(p.id)
            })
            .expect("AghsStatusContainer");
        let scepter_id = ui.resolve(aghs, "AghsStatusScepter").expect("scepter");
        let shard_id = ui.resolve(aghs, "AghsStatusShard").expect("shard");
        let quad_aspect_ok = |panel: PanelId, nat_w: i64, nat_h: i64| {
            list.quads()
                .iter()
                .find(|q| q.panel == panel && matches!(q.source, DrawSource::Image(_)))
                .is_some_and(|q| {
                    let w = i64::from((q.corners[1][0] - q.corners[0][0]).abs());
                    let h = i64::from((q.corners[2][1] - q.corners[1][1]).abs());
                    w > 0 && h > 0 && (w * nat_h - h * nat_w).abs() * 20 <= h * nat_w
                })
        };
        let hp_left = named(ui, "HealthProgress_Left").expect("HealthProgress_Left");
        let mp_left = named(ui, "ManaProgress_Left").expect("ManaProgress_Left");
        let has_grad = |panel: PanelId| {
            list.quads().iter().any(|q| {
                q.panel == panel
                    && matches!(q.source, DrawSource::Gradient(_))
                    && q.gradient.is_some()
            })
        };
        let portrait = ui
            .resolve(center_block, "portraitHUD")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .is_some_and(|p| p.image.is_some() && p.geometry.visible);
        let markers = named(ui, "minimap")
            .ok()
            .and_then(|id| ui.panel(id).ok())
            .and_then(|p| p.map.as_ref())
            .is_some_and(|m| !m.markers.is_empty());

        let abilities = named(ui, "abilities").expect("abilities");
        let ab0_btn = ui
            .resolve(ui.resolve(abilities, "Ability0").unwrap(), "AbilityButton")
            .unwrap();
        let ab2_btn = ui
            .resolve(ui.resolve(abilities, "Ability2").unwrap(), "AbilityButton")
            .unwrap();
        let quick = named(ui, "quickbuy").expect("quickbuy");
        let shop_btn = ui.resolve(quick, "ShopButton").expect("ShopButton");
        let glyph = named(ui, "glyph").expect("glyph");
        let tp_btn = ui
            .resolve(
                named(ui, "inventory_tpscroll_slot").unwrap(),
                "AbilityButton",
            )
            .unwrap();
        let buff0_px = named(ui, "buffs")
            .ok()
            .and_then(|list_id| ui.resolve(list_id, "Buff0").ok())
            .filter(|&id| ui.panel(id).is_ok_and(|p| p.geometry.visible))
            .map(|id| panel_center_px(ui, id));

        (
            quad_aspect_ok(scepter_id, 57, 58),
            quad_aspect_ok(shard_id, 61, 34),
            has_grad(hp_left),
            has_grad(mp_left),
            portrait,
            markers,
            panel_center_px(ui, ab0_btn),
            panel_center_px(ui, ab2_btn),
            panel_center_px(ui, shop_btn),
            panel_center_px(ui, glyph),
            panel_center_px(ui, tp_btn),
            buff0_px,
        )
    };
    expect(
        (
            scepter_aspect_ok,
            shard_aspect_ok,
            has_hp_gradient,
            has_mp_gradient,
            has_portrait,
            has_minimap_markers,
        ),
        Expected::contract(
            "Aghs icons keep natural aspect, HP/MP bars emit parsed CSS gradients, portrait and minimap markers are bound",
            (true, true, true, true, true, true),
        ),
    );

    // 2. Replay hover over Ability0 -> DOTATooltipAbilityWindow renders + click is consumed by HUD.
    let fade = 500_000_000_u64;
    let t_ab = ns + 100_000;
    let ab_hover = presenter
        .on_pointer(at(t_ab), Pointer::Mouse, Gesture::Move, ability0_px, false)
        .expect("hover ability0");
    let ab_down = presenter
        .on_pointer(
            at(t_ab + 1000),
            Pointer::Mouse,
            Gesture::Down,
            ability0_px,
            false,
        )
        .expect("down ability0");
    let ab_up = presenter
        .on_pointer(
            at(t_ab + 2000),
            Pointer::Mouse,
            Gesture::Up,
            ability0_px,
            false,
        )
        .expect("up ability0");
    let ab_rgba = render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_ab + fade),
        size,
        format,
    );
    maybe_dump_ppm("hud-tooltip-ability", size, &ab_rgba);
    let ab_quads = tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipAbilityWindow");
    let no_click_through = presenter
        .replay_status(at(t_ab + fade))
        .unwrap()
        .selected_unit
        .is_none();
    expect(
        (
            matches!(ab_hover, Some(Hover::Panel(_))),
            matches!(ab_down, Some(Hover::Panel(_))),
            matches!(ab_up, Some(Hover::Panel(_))),
            ab_quads > 0,
            no_click_through,
            ab_rgba != normal_rgba,
        ),
        Expected::contract(
            "Replay hover over ability opens DOTATooltipAbility with rendered quads and blocks 3D click-through",
            (true, true, true, true, true, true),
        ),
    );

    // 3. Replay hover over passive ability (Ability2, Counter Helix) still opens DOTATooltipAbility.
    let t_pass = t_ab + fade + 100_000;
    let pass_hover = presenter
        .on_pointer(
            at(t_pass),
            Pointer::Mouse,
            Gesture::Move,
            ability2_px,
            false,
        )
        .expect("hover passive ability");
    let _ = render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_pass + fade),
        size,
        format,
    );
    let pass_quads = tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipAbilityWindow");
    expect(
        (matches!(pass_hover, Some(Hover::Panel(_))), pass_quads > 0),
        Expected::contract(
            "Replay hover over passive/disabled ability still opens DOTATooltipAbility",
            (true, true),
        ),
    );

    // 4. Replay hover over Gold/ShopButton -> DOTATooltipGoldWindow renders.
    let t_gold = t_pass + fade + 100_000;
    let gold_hover = presenter
        .on_pointer(at(t_gold), Pointer::Mouse, Gesture::Move, gold_px, false)
        .expect("hover gold");
    let gold_rgba = render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_gold + fade),
        size,
        format,
    );
    maybe_dump_ppm("hud-tooltip-other", size, &gold_rgba);
    let gold_quads = tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipGoldWindow");
    expect(
        (
            matches!(gold_hover, Some(Hover::Panel(_))),
            gold_quads > 0,
            gold_rgba != normal_rgba,
        ),
        Expected::contract(
            "Replay hover over gold opens DOTATooltipGold with non-empty rendered quads",
            (true, true, true),
        ),
    );

    // 5. Replay hover over Glyph -> DOTATooltipGlyphWindow renders.
    let t_glyph = t_gold + fade + 100_000;
    let glyph_hover = presenter
        .on_pointer(at(t_glyph), Pointer::Mouse, Gesture::Move, glyph_px, false)
        .expect("hover glyph");
    let glyph_rgba = render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_glyph + fade),
        size,
        format,
    );
    maybe_dump_ppm("hud-tooltip-glyph", size, &glyph_rgba);
    let glyph_quads = tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipGlyphWindow");
    expect(
        (
            matches!(glyph_hover, Some(Hover::Panel(_))),
            glyph_quads > 0,
        ),
        Expected::contract(
            "Replay hover over glyph opens DOTATooltipGlyph with rendered quads",
            (true, true),
        ),
    );

    // 6. Replay hover over Town Portal Scroll -> DOTATooltipAbilityWindow (Item mode) renders.
    let t_tp = t_glyph + fade + 100_000;
    let tp_hover = presenter
        .on_pointer(at(t_tp), Pointer::Mouse, Gesture::Move, tp_px, false)
        .expect("hover tp");
    let tp_rgba = render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_tp + fade),
        size,
        format,
    );
    maybe_dump_ppm("hud-tooltip-item", size, &tp_rgba);
    let tp_quads = tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipAbilityWindow");
    expect(
        (matches!(tp_hover, Some(Hover::Panel(_))), tp_quads > 0),
        Expected::contract(
            "Replay hover over TP scroll opens item tooltip with rendered quads",
            (true, true),
        ),
    );

    // 7. Optional Buff hover if Berserker's Call armor buff is active at this tick.
    let mut t_cur = t_tp + fade + 100_000;
    if let Some(bpx) = buff0_px {
        let buff_hover = presenter
            .on_pointer(at(t_cur), Pointer::Mouse, Gesture::Move, bpx, false)
            .expect("hover buff0");
        let buff_rgba = render_and_readback(
            &device,
            &queue,
            &mut presenter,
            at(t_cur + fade),
            size,
            format,
        );
        maybe_dump_ppm("hud-tooltip-buff", size, &buff_rgba);
        let buff_quads = tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipBuffWindow");
        expect(
            (matches!(buff_hover, Some(Hover::Panel(_))), buff_quads > 0),
            Expected::contract(
                "Replay hover over active buff opens DOTATooltipBuff with rendered quads",
                (true, true),
            ),
        );
        t_cur += fade + 100_000;
    }

    // 8. Moving pointer over open 3D world passes through transparent HUD containers and closes tooltip.
    let world_hover = presenter
        .on_pointer(at(t_cur), Pointer::Mouse, Gesture::Move, [640, 260], false)
        .expect("hover 3d world");
    let _ = render_and_readback(
        &device,
        &queue,
        &mut presenter,
        at(t_cur + fade),
        size,
        format,
    );
    let closed_quads = tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipAbilityWindow")
        + tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipGoldWindow")
        + tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipGlyphWindow")
        + tooltip_quad_count(presenter.hud_ui().unwrap(), "DOTATooltipBuffWindow");
    expect(
        (
            matches!(world_hover, Some(Hover::Ground | Hover::Unit(_))),
            closed_quads,
        ),
        Expected::contract(
            "Transparent HUD containers pass pointer through to 3D world and close open tooltips",
            (true, 0),
        ),
    );

    // 9. Verify Live session hover tooltips (Ability, Item, Gold, Glyph) via InputRouter + MatchHud.
    let server = Server::demo();
    let [mut local, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = local.frame().presented();
    local.act(Input::Play(stamp, Action::Learn(AbilitySlot(0))));
    local.act(Input::Play(stamp, Action::Setup(Cheat::Refresh)));
    local.act(Input::Play(
        stamp,
        Action::Setup(Cheat::Item {
            item: ItemId::MAGIC_WAND,
        }),
    ));
    for _ in 0..4 {
        Client::step(&mut local, &mut other);
    }
    let now = local.now();
    let frame = local.app().sample(now).unwrap();
    let mut hud = super::ui::bar(
        frame
            .hero(SlotId(0))
            .unwrap()
            .observation()
            .abilities
            .iter()
            .filter(|a| a.visible)
            .count(),
    );
    hud.bind(now, local.app()).unwrap();
    let mut router = InputRouter::new(
        Keys::import(&Install::open().read("cfg/dotakeys.lst").unwrap(), "ARROW").unwrap(),
    );
    let hero_pos = frame.hero(SlotId(0)).unwrap().observation().pos;
    let cam = super::input::overhead(hero_pos);
    let hover_live = |hud: &mut gemdota2_engine::api::MatchHud,
                      router: &mut InputRouter,
                      local: &mut Client,
                      other: &mut Client,
                      panel: PanelId| {
        let px = panel_center_px(hud.ui(), panel);
        let now = local.now();
        let frame = local.app().sample(now).unwrap();
        let ray = frame.picker(&cam, px, Fixed::from_int(512)).unwrap();
        let (hover, _) = router
            .pointer(
                hud,
                PointerInput {
                    at: now,
                    source: Pointer::Mouse,
                    gesture: Gesture::Move,
                    shift: false,
                },
                &ray,
            )
            .unwrap();
        hud.bind(now, local.app()).unwrap();
        for _ in 0..16 {
            Client::step(local, other);
        }
        hud.bind(local.now(), local.app()).unwrap();
        hover
    };

    let live_ab0 = hud
        .ui()
        .resolve(
            hud.ui()
                .resolve(named(hud.ui(), "abilities").unwrap(), "Ability0")
                .unwrap(),
            "AbilityButton",
        )
        .unwrap();
    let live_item0 = hud
        .ui()
        .resolve(
            named(hud.ui(), "inventory_slot_0").unwrap(),
            "AbilityButton",
        )
        .unwrap();
    let live_gold = hud
        .ui()
        .resolve(named(hud.ui(), "quickbuy").unwrap(), "ShopButton")
        .unwrap();
    let live_glyph = named(hud.ui(), "glyph").unwrap();

    let h_ab = hover_live(&mut hud, &mut router, &mut local, &mut other, live_ab0);
    let q_ab = tooltip_quad_count(hud.ui(), "DOTATooltipAbilityWindow");
    let h_item = hover_live(&mut hud, &mut router, &mut local, &mut other, live_item0);
    let q_item = tooltip_quad_count(hud.ui(), "DOTATooltipAbilityWindow");
    let h_gold = hover_live(&mut hud, &mut router, &mut local, &mut other, live_gold);
    let q_gold = tooltip_quad_count(hud.ui(), "DOTATooltipGoldWindow");
    let h_glyph = hover_live(&mut hud, &mut router, &mut local, &mut other, live_glyph);
    let q_glyph = tooltip_quad_count(hud.ui(), "DOTATooltipGlyphWindow");
    expect(
        (
            matches!(h_ab, Some(Hover::Panel(_))) && q_ab > 0,
            matches!(h_item, Some(Hover::Panel(_))) && q_item > 0,
            matches!(h_gold, Some(Hover::Panel(_))) && q_gold > 0,
            matches!(h_glyph, Some(Hover::Panel(_))) && q_glyph > 0,
        ),
        Expected::contract(
            "Live HUD hover opens Ability, Item, Gold, and Glyph tooltips with non-empty quads",
            (true, true, true, true),
        ),
    );

    let _ = std::fs::remove_dir_all(&work);
}
