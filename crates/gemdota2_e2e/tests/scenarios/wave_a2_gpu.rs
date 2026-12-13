//! Wave A2 GPU regression tests (headless Vulkan):
//! - Non-destructive `Presenter::resize` preserves HUD open state and GPU scene without rebuild.
//! - `EntityId`-keyed `ActorPose` over shared per-`UnitTemplateId` `ActorRig` prevents same-template clobbering.

use super::{appearance::ActorPack, ui};
use dotaoss_proto::{AbilitySlot, HeroId, SlotId, Target, Team, Vec2};
use gemdota2_engine::api::{Action, Clock, Control, Input, Instant, Perspective, Phase, Tick};
use gemdota2_feed::Match;
use gemdota2_present::{HostEvent, Modifiers, Presenter, feed_all_shards, gpu};
use gemdota2_render::Batching;
use gemdota2_testkit::{Client, Expected, Manual, Server, capture::render_and_readback, expect};
use std::collections::BTreeMap;

fn at(nanos: u64) -> Instant {
    Clock::new(Manual { nanos }).now().unwrap()
}

fn record_two_same_heroes(tag: &str) -> (Vec<u8>, u32) {
    let path = std::env::temp_dir().join(format!(
        "gemdota2_wave_a2_gpu_{tag}_{}.drp",
        std::process::id()
    ));
    super::remove_if_exists(&path);
    let action_tick;
    {
        let server = Server::demo_recording(path.clone());
        // Both seats pick HeroId::AXE (same_heroes = true): two live entities share one UnitTemplateId.
        let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::AXE]);
        let stamp = radiant.frame().presented();
        radiant.act(Input::Play(stamp, Action::Learn(AbilitySlot(0))));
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
            Action::Cast(AbilitySlot(0), Target::None),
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
    super::remove_if_exists(&path);
    (bytes, action_tick)
}

#[test]
fn resize_preserves_hud_and_scene() {
    let (bytes, target_tick) = record_two_same_heroes("resize");
    let feed = Match::recording(bytes, at(0), Perspective::Team(Team::Radiant)).unwrap();
    let ability_count = feed
        .snapshot(at(0))
        .frame
        .unwrap()
        .hero(SlotId(0))
        .unwrap()
        .observation()
        .abilities
        .iter()
        .filter(|a| a.visible)
        .count();

    let ctx = pollster::block_on(gpu::request_headless(Some("wave-a2-resize"), true)).unwrap();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let initial = [640, 360];
    let resized = [960, 540];

    let mut presenter = Presenter::new(feed, at(0), initial);
    let mut hud = ui::bar(ability_count);
    hud.resize(gemdota2_ui::Viewport::new(initial[0] as i32, initial[1] as i32).unwrap());
    presenter
        .mount_hud(hud, Vec::new(), BTreeMap::new())
        .unwrap();
    presenter.attach_gpu(
        ctx.device.clone(),
        ctx.queue.clone(),
        format,
        initial,
        Batching::Direct,
    );
    presenter
        .input(
            at(1_000_000),
            Input::Transport(Control::Seek(Tick::from_record(target_tick))),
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

    let (_, vp_size) = presenter.hud_ui().unwrap().viewport().physical_bounds();
    expect(
        (
            builds_before,
            presenter.scene_rebuild_count(),
            scores_before,
            presenter.scores_open(),
            presenter.viewport(),
            vp_size,
            presenter.overlay_page_count(),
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
                1,
                0,
                3,
                (initial[0] * initial[1] * 4) as usize,
                (resized[0] * resized[1] * 4) as usize,
                true,
            ),
        ),
    );
}

#[test]
fn entity_id_keyed_actors_do_not_clobber() {
    let (bytes, action_tick) = record_two_same_heroes("actors");
    let feed = Match::recording(bytes, at(0), Perspective::Spectator).unwrap();

    let mut presenter = Presenter::new(feed, at(0), [640, 360]);
    presenter
        .input(
            at(1_000_000),
            Input::Transport(Control::Seek(Tick::from_record(action_tick))),
        )
        .unwrap();
    let snap = presenter.session().snapshot(at(1_000_000));
    let frame = snap.frame.as_ref().unwrap();
    let hero_a = frame.hero(SlotId(0)).unwrap().observation();
    let hero_b = frame.hero(SlotId(1)).unwrap().observation();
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
    feed_all_shards(&mut presenter, at(2_000_000), pack, None, |p, req| {
        p.decode(req, &shards[req.ordinal()])
    })
    .unwrap();

    let ctx = pollster::block_on(gpu::request_headless(Some("wave-a2-actors"), true)).unwrap();
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    presenter.attach_gpu(
        ctx.device.clone(),
        ctx.queue.clone(),
        format,
        [640, 360],
        Batching::Direct,
    );
    let _rgba = render_and_readback(
        &ctx.device,
        &ctx.queue,
        &mut presenter,
        at(3_000_000),
        [640, 360],
        format,
    )
    .unwrap();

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
