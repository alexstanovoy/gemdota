//! GPU scene lifetime (headless Vulkan):
//! - Non-destructive `Presenter::resize` preserves HUD open state and GPU scene without rebuild.
//! - `EntityId`-keyed `ActorPose` over shared per-`UnitTemplateId` `ActorRig` prevents same-template clobbering.

use super::{appearance::ActorPack, ui};
use dotaoss_proto::{AbilitySlot, HeroId, SlotId, Target, Team, Vec2};
use gemdota2_engine::api::{Action, Clock, Control, Input, Instant, Perspective, Phase, Tick};
use gemdota2_feed::Match;
use gemdota2_present::{HostEvent, Modifiers, Presenter, feed_all_shards, gpu};
use gemdota2_render::Batching;
use gemdota2_scratch::Scratch;
use gemdota2_testkit::{Client, Expected, Manual, Server, capture::render_and_readback, expect};
use std::collections::BTreeMap;

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}

fn record_two_same_heroes(tag: &str) -> (Vec<u8>, u32) {
    let scratch = Scratch::new(tag);
    let path = scratch.join("match.drp");
    let action_tick;
    {
        let server = Server::demo_recording(path.clone());
        // Both seats pick HeroId::AXE (same_heroes = true): two live entities share one UnitTemplateId.
        let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::AXE]);
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(stamp, Action::Learn(AbilitySlot::of::<0>())));
        for _ in 0..4 {
            Client::step(&mut radiant, &mut dire);
        }
        // Order Radiant Axe to move + cast while Dire Axe remains completely idle.
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            stamp,
            Action::Move(Vec2::from_ints(7200, 10800)),
        ));
        for _ in 0..8 {
            Client::step(&mut radiant, &mut dire);
        }
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(
            stamp,
            Action::Cast(AbilitySlot::of::<0>(), Target::None),
        ));
        for _ in 0..6 {
            Client::step(&mut radiant, &mut dire);
        }
        action_tick = radiant.frame().header().tick;
        for _ in 0..10 {
            Client::step(&mut radiant, &mut dire);
        }
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
    }
    let bytes = std::fs::read(&path).expect("server wrote .drp replay");
    (bytes, action_tick)
}

/// Draws a moment until the match shows, which it does once all of it is on the GPU. Returns the first
/// picture of it.
fn show_match(
    ctx: &gpu::GpuContext,
    presenter: &mut Presenter,
    now: Instant,
    format: wgpu::TextureFormat,
) -> Vec<u8> {
    const MOST_FRAMES: u32 = 64;
    for _ in 0..MOST_FRAMES {
        let (device, queue) = (&ctx.device, &ctx.queue);
        let picture = render_and_readback(device, queue, presenter, now, [640, 360], format);
        let picture = picture.expect("draw a frame");
        if !presenter.client().holding_live_match_surface() {
            return picture;
        }
    }
    panic!("the match never shows");
}

#[test]
fn resize_preserves_hud_and_scene() {
    let _gpu = super::gpu_permit();
    let (bytes, target_tick) = record_two_same_heroes("resize");
    let feed = Match::recording(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let ability_count = feed
        .snapshot(at(0))
        .frame
        .unwrap()
        .hero(SlotId::of::<0>())
        .unwrap()
        .observation()
        .abilities
        .iter()
        .filter(|a| a.visible)
        .count();

    let ctx = pollster::block_on(gpu::request_headless(Some("gpu-scene-resize"), true)).unwrap();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let initial = [640, 360];
    let resized = [960, 540];

    let mut presenter = Presenter::new(feed, at(0), initial);
    let mut hud = ui::bar(ability_count);
    hud.resize(gemdota2_ui::Viewport::new(initial[0] as i32, initial[1] as i32).unwrap());
    presenter
        .mount_hud(hud, Vec::new(), BTreeMap::new())
        .unwrap();
    presenter
        .attach_gpu(
            ctx.device.clone(),
            ctx.queue.clone(),
            format,
            initial,
            Batching::Direct,
        )
        .unwrap();
    presenter
        .input(
            at(1_000_000),
            Input::Transport(Control::Seek(Tick::new(target_tick))),
        )
        .unwrap();

    let first_pixels = render_and_readback(
        &ctx.device,
        &ctx.queue,
        &mut presenter,
        at(2_000_000),
        initial,
        format,
    )
    .unwrap();
    let builds_before = presenter.scene_rebuild_count();

    // Open the scoreboard via W3C HostEvent::Key("Tab") and verify it stays open across resize.
    presenter
        .on_event(
            at(3_000_000),
            HostEvent::Key {
                code: "Tab",
                modifiers: Modifiers::default(),
                down: true,
                repeat: false,
            },
        )
        .unwrap();
    let scores_before = presenter.scores_open();

    // Resize viewport non-destructively via HostEvent::Resize.
    presenter
        .on_event(at(4_000_000), HostEvent::Resize { size: resized })
        .unwrap();
    let second_pixels = render_and_readback(
        &ctx.device,
        &ctx.queue,
        &mut presenter,
        at(5_000_000),
        resized,
        format,
    )
    .unwrap();

    // Verify incremental add_overlay_page appends a new page without rebuilding the GPU scene.
    let added_page = presenter.register_overlay_page(gemdota2_present::OwnedPage {
        size: [2, 2],
        display: [2, 2],
        layers: 1,
        mips: 1,
        format: gemdota2_present::PageFormat::Rgba8UnormSrgb,
        data: vec![255; 16],
    });
    let _third_pixels = render_and_readback(
        &ctx.device,
        &ctx.queue,
        &mut presenter,
        at(6_000_000),
        resized,
        format,
    )
    .unwrap();

    let (_, vp_size) = presenter.hud_ui().unwrap().viewport().physical_bounds();
    let expected_base_pages = gemdota2_draw::OVERLAY_STATIC_PAGE_BASE as usize;
    expect(
        (
            builds_before,
            presenter.scene_rebuild_count(),
            scores_before,
            presenter.scores_open(),
            presenter.viewport(),
            vp_size,
            presenter.world_page_count(),
            presenter.particle_pipeline_compiles(),
            first_pixels.len(),
            second_pixels.len(),
            second_pixels.iter().any(|&b| b > 0),
        ),
        Expected::contract(
            "resize updates targets and HUD viewport in place without rebuilding GPU scene or wiping HUD state",
            (
                1,
                1,
                true,
                true,
                resized,
                [resized[0] as i32, resized[1] as i32],
                0,
                4,
                (initial[0] * initial[1] * 4) as usize,
                (resized[0] * resized[1] * 4) as usize,
                true,
            ),
        ),
    );
    expect(
        (added_page.get() as usize, presenter.overlay_page_count()),
        Expected::contract(
            "incremental add_overlay_page appends at OVERLAY_STATIC_PAGE_BASE without rebuilding GPU scene",
            (expected_base_pages, expected_base_pages + 1),
        ),
    );
}

#[test]
fn entity_id_keyed_actors_do_not_clobber() {
    let _gpu = super::gpu_permit();
    let (bytes, action_tick) = record_two_same_heroes("actors");
    let feed = Match::recording(bytes, at(0), Perspective::Spectator).unwrap();

    let mut presenter = Presenter::new(feed, at(0), [640, 360]);
    presenter
        .input(
            at(1_000_000),
            Input::Transport(Control::Seek(Tick::new(action_tick))),
        )
        .unwrap();
    let snap = presenter.session().snapshot(at(1_000_000));
    let frame = snap.frame.as_ref().unwrap();
    let hero_a = frame.hero(SlotId::of::<0>()).unwrap().observation();
    let hero_b = frame.hero(SlotId::of::<1>()).unwrap().observation();
    let shared_template = hero_a.template.unwrap();
    let (id_a, id_b, tpl_b) = (hero_a.id, hero_b.id, hero_b.template.unwrap());
    expect(
        (id_a != id_b, shared_template == tpl_b),
        Expected::contract(
            "two distinct live entities share one UnitTemplateId",
            (true, true),
        ),
    );

    // Cook ONE shared template pack and deliver all shards through Resources.
    let actor_pack = ActorPack::cook([shared_template]);
    let pack = actor_pack.index();
    let shards = actor_pack.shards();
    feed_all_shards(presenter.client_mut(), at(2_000_000), pack, |p, req| {
        p.decode(req, &shards[req.ordinal()])
    })
    .unwrap();

    let ctx = pollster::block_on(gpu::request_headless(Some("gpu-scene-actors"), true)).unwrap();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    presenter
        .attach_gpu(
            ctx.device.clone(),
            ctx.queue.clone(),
            format,
            [640, 360],
            Batching::Direct,
        )
        .unwrap();
    show_match(&ctx, &mut presenter, at(3_000_000), format);

    let palette_a = presenter
        .actor_pose_palette(id_a)
        .expect("pose for entity A");
    let palette_b = presenter
        .actor_pose_palette(id_b)
        .expect("pose for entity B");
    expect(
        (
            presenter.actor_rig_count(),
            presenter.actor_pose_count() >= 2,
            !palette_a.is_empty(),
            palette_a.len() == palette_b.len(),
            palette_a != palette_b,
        ),
        Expected::contract(
            "two entities sharing one ActorRig keep independent non-clobbered per-EntityId bone palettes",
            (1, true, true, true, true),
        ),
    );
}

#[test]
fn rebase_clears_instances_and_fog_without_rebuilding_gpu_scene() {
    let _gpu = super::gpu_permit();
    let (bytes, target_tick) = record_two_same_heroes("rebase");
    let feed = Match::recording(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let ability_count = feed
        .snapshot(at(0))
        .frame
        .unwrap()
        .hero(SlotId::of::<0>())
        .unwrap()
        .observation()
        .abilities
        .iter()
        .filter(|a| a.visible)
        .count();

    let ctx = pollster::block_on(gpu::request_headless(Some("gpu-scene-rebase"), true)).unwrap();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let size = [640, 360];

    let mut presenter = Presenter::new(feed, at(0), size);
    let mut hud = ui::bar(ability_count);
    hud.resize(gemdota2_ui::Viewport::new(size[0] as i32, size[1] as i32).unwrap());
    presenter
        .mount_hud(hud, Vec::new(), BTreeMap::new())
        .unwrap();
    presenter
        .attach_gpu(
            ctx.device.clone(),
            ctx.queue.clone(),
            format,
            size,
            Batching::Direct,
        )
        .unwrap();
    presenter
        .input(
            at(1_000_000),
            Input::Transport(Control::Seek(Tick::new(target_tick))),
        )
        .unwrap();
    let p1 = render_and_readback(
        &ctx.device,
        &ctx.queue,
        &mut presenter,
        at(2_000_000),
        size,
        format,
    )
    .unwrap();

    // Switch Radiant -> Dire -> Spectator and seek back to tick 1: every epoch change must rebase
    // in place without triggering a full GPU scene rebuild.
    presenter
        .input(
            at(3_000_000),
            Input::Perspective(Perspective::Team(Team::Dire)),
        )
        .unwrap();
    let p2 = render_and_readback(
        &ctx.device,
        &ctx.queue,
        &mut presenter,
        at(4_000_000),
        size,
        format,
    )
    .unwrap();

    presenter
        .input(at(5_000_000), Input::Perspective(Perspective::Spectator))
        .unwrap();
    let p3 = render_and_readback(
        &ctx.device,
        &ctx.queue,
        &mut presenter,
        at(6_000_000),
        size,
        format,
    )
    .unwrap();

    presenter
        .input(at(7_000_000), Input::Transport(Control::Seek(Tick::new(1))))
        .unwrap();
    let p4 = render_and_readback(
        &ctx.device,
        &ctx.queue,
        &mut presenter,
        at(8_000_000),
        size,
        format,
    )
    .unwrap();

    expect(
        (
            presenter.scene_rebuild_count(),
            presenter.scene_rebase_count() >= 3,
            presenter.particle_pipeline_compiles(),
            p1.iter().any(|&b| b > 0),
            p2.iter().any(|&b| b > 0),
            p3.iter().any(|&b| b > 0),
            p4.iter().any(|&b| b > 0),
        ),
        Expected::contract(
            "seek and perspective switches rebase GPU instances/particles/fog without rebuilding the GPU scene",
            (1, true, 4, true, true, true, true),
        ),
    );
}

#[test]
fn more_than_eight_same_model_clones_cap_deterministically_without_error() {
    let _gpu = super::gpu_permit();
    use dotaoss_proto::{EntityId, Role, ServerMsg};
    use gemdota2_engine::api::Duration;

    let (trace, axe_template) = {
        let server = Server::demo();
        let mut radiant = server.connect("left");
        radiant.record_network();
        radiant.until("first player seated", |app| {
            app.lobby().slot == Some(SlotId::of::<0>())
        });
        let mut dire = server.connect("right");
        for client in [&mut radiant, &mut dire] {
            client.until("selection", |app| app.phase() == Phase::Selecting);
            client.act(Input::LockIn(HeroId::AXE));
        }
        for client in [&mut radiant, &mut dire] {
            client.until("playing", |app| app.phase() == Phase::Playing);
        }
        for _ in 0..4 {
            Client::step(&mut radiant, &mut dire);
        }
        let tpl = radiant
            .frame()
            .hero(SlotId::of::<0>())
            .unwrap()
            .observation()
            .template
            .unwrap();
        let trace = radiant.take_network();
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        (trace, tpl)
    };

    let actor_pack = ActorPack::cook([axe_template]);
    let pack = actor_pack.index();
    let shards = actor_pack.shards();

    let mut presenter = Presenter::new(Match::network(), at(0), [640, 360]);
    presenter
        .input(
            at(0),
            Input::Connect {
                name: "left".into(),
                role: Role::Player,
            },
        )
        .unwrap();
    feed_all_shards(presenter.client_mut(), at(0), pack, |p, req| {
        p.decode(req, &shards[req.ordinal()])
    })
    .unwrap();

    // Feed real wire messages while cloning the Axe hero into 12 simultaneous same-model units
    // inside every ServerMsg::Snapshot (> HERO_MODEL_POOL_CAPACITY == 8).
    let mut last_at = at(0);
    let mut preamble_checked = false;
    for (stamp, frame) in trace.deliveries(|_| Duration::from_nanos(0)) {
        if !preamble_checked {
            let raw: &[u8; dotaoss_proto::PREAMBLE_LEN] = frame
                .try_into()
                .expect("first server delivery must be the 40-byte build preamble");
            dotaoss_proto::check_preamble(
                raw,
                dotaoss_proto::WIRE_PREAMBLE_MAGIC,
                gemdota2_feed::WIRE_BUILD_ID,
            )
            .expect("server preamble BUILD_ID must match client");
            preamble_checked = true;
            continue;
        }
        let mut msg: ServerMsg = dotaoss_proto::decode_payload(&frame[4..]).unwrap();
        let view_opt = match &mut msg {
            ServerMsg::Tick(rec) => Some(&mut rec.view),
            ServerMsg::Spectate(rec) => Some(&mut rec.view),
            _ => None,
        };
        if let Some(view) = view_opt
            && let Some(base_hero) = view
                .units
                .iter()
                .find(|u| u.template == Some(axe_template))
                .cloned()
        {
            for extra in 0..10_u32 {
                let mut clone = base_hero.clone();
                clone.id = EntityId::new(1000 + extra, 1);
                clone.is_illusion = true;
                clone.effects.push(dotaoss_proto::EffectView {
                    id: dotaoss_proto::EffectId::ILLUSION,
                    ticks_left: Some(dotaoss_proto::Ticks::new(600)),
                    stacks: None,
                    caster: Some(base_hero.id),
                    inflictor: None,
                    ticks_total: Some(dotaoss_proto::Ticks::new(600)),
                    effective_controls: 0,
                });
                clone.pos = Vec2::from_ints(7000 + (extra as i32) * 120, 7000);
                view.units.push(clone);
            }
        }
        presenter.on_server_msg(stamp, msg).unwrap();
        last_at = stamp;
    }

    let ctx = pollster::block_on(gpu::request_headless(Some("gpu-scene-clones"), true)).unwrap();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    presenter
        .attach_gpu(
            ctx.device.clone(),
            ctx.queue.clone(),
            format,
            [640, 360],
            Batching::Direct,
        )
        .unwrap();
    let present_at = last_at.after(Duration::from_nanos(16_666_667)).unwrap();
    let pixels = show_match(&ctx, &mut presenter, present_at, format);

    let base_actor_draws = presenter
        .client_mut()
        .prepare_frame(present_at)
        .unwrap()
        .unwrap()
        .draw
        .actors
        .iter()
        .filter(|a| a.draw_key.part == 0)
        .count();
    expect(
        (
            base_actor_draws,
            presenter.client().cast().actors_capped() >= 4,
            pixels.len(),
        ),
        Expected::contract(
            "12 same-model hero clones deterministically cap to HERO_MODEL_POOL_CAPACITY (8) with zero model-pool error",
            (
                gemdota2_client::cast::HERO_MODEL_POOL_CAPACITY,
                true,
                640 * 360 * 4,
            ),
        ),
    );
}
