//! Wave A4 pure-CPU verification (zero `wgpu`, zero `gemdota2_render`, zero `gemdota2_present`):
//! proves that a live `dotaoss_server` stream and its `.drp` recording fed into two independent
//! pure-CPU `gemdota2_client::Client` instances produce bit-exact `DrawFrame` and `FrameDigest`.
use super::ui;
use dotaoss_proto::{AbilitySlot, HeroId, Role, SlotId, Team, UnitTemplateId, Vec2};
use gemdota2_assets::{
    Pack, Tier,
    cook::{Catalog, Cosmetics, Install, Plan},
};
use gemdota2_client::{Client as PureCpuClient, feed_all_shards};
use gemdota2_engine::api::{
    Action, Clock, Control, Duration, Input, Instant, Perspective, Phase, Tick,
};
use gemdota2_feed::Match;
use gemdota2_testkit::{Client, Expected, Manual, Server, expect};
use std::{collections::BTreeMap, env, fs, sync::Arc};

fn cook_hero_pack(templates: [UnitTemplateId; 2]) -> Option<(Arc<Pack>, Vec<Vec<u8>>)> {
    let dota_dir = env::var_os("DOTA_DIR")?;
    let install = Install::open(&dota_dir).ok()?;
    let catalog = Catalog::read(&install).ok()?;
    let cosmetics = Cosmetics::read(&install).ok()?;
    let mut plan = Plan::new(Tier::Bc, 0);
    for template in templates {
        let tpl = catalog.named(template.key()?)?;
        let appearance = cosmetics.assemble(&install, tpl, &[], &mut plan).ok()?;
        plan.appearance(appearance).ok()?;
    }
    let cooked = plan.cook(&install, [0; 32]).ok()?;
    let pack = Arc::new(Pack::open(&cooked.bytes.index, cooked.identity).ok()?);
    Some((pack, cooked.bytes.shards))
}

pub(super) fn find_exact_tick_boundary(
    client: &PureCpuClient,
    start: Instant,
) -> Option<(Instant, u32)> {
    let base_frame = client.match_snapshot(start).frame?;
    let target_tick = base_frame.header().tick + 1;
    let hz = u64::from(base_frame.rate().hz().max(1));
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
    let replay_path = env::temp_dir().join(format!(
        "gemdota2_wave_a4_live_vs_rec_{}.drp",
        std::process::id()
    ));
    super::remove_if_exists(&replay_path);

    let (trace, templates) = {
        let server = Server::solo_with_spectators_recording(replay_path.clone());
        let mut radiant = server.connect("left");
        radiant.until("first player seated", |app| {
            app.lobby().slot == Some(SlotId(0))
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

        let templates = {
            let f = spectator.frame();
            [
                f.hero(SlotId(0)).unwrap().observation().template.unwrap(),
                f.hero(SlotId(1)).unwrap().observation().template.unwrap(),
            ]
        };

        // Real gameplay orders so both heroes are actively moving (bracket[0] != bracket[1])
        // with live ACT_DOTA_RUN poses and abilities leveled.
        let rs = radiant.frame().presented();
        radiant.act(Input::Play(rs, Action::Learn(AbilitySlot(0))));
        let ds = dire.frame().presented();
        dire.act(Input::Play(ds, Action::Learn(AbilitySlot(0))));
        Client::step(&mut radiant, &mut dire);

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
        (trace, templates)
    };

    let replay_bytes = fs::read(&replay_path).expect("read recorded .drp");
    super::remove_if_exists(&replay_path);

    let cooked_pack = cook_hero_pack(templates);
    let viewport = [1280, 720];
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().expect("base clock");

    let mount_common = |client: &mut PureCpuClient| {
        if let Some((pack, shards)) = &cooked_pack {
            feed_all_shards(client, base, Arc::clone(pack), None, |p, req| {
                p.decode(req, &shards[req.ordinal()])
            })
            .expect("mount hero pack on CPU client");
        }
        client
            .mount_hud(ui::bar(4), Vec::new(), BTreeMap::new())
            .expect("mount HUD on CPU client");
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
            Input::Transport(Control::Seek(Tick::from_record(spec_tick))),
        )
        .expect("seek recording to live Spectator tick");
    recorded_client
        .input(spec_eval_at, Input::Transport(Control::Pause))
        .expect("pause recording at exact live Spectator tick");

    let focus = Vec2::from_ints(9216, 9216);
    live_client.focus_point(spec_eval_at, focus);
    recorded_client.focus_point(spec_eval_at, focus);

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
    expect(
        live_spec.draw.overlay.quads.is_empty(),
        Expected::contract("pure-CPU DrawFrame includes real Panorama HUD quads", false),
    );
    if cooked_pack.is_some() {
        expect(
            live_spec.draw.actors.len() >= 2,
            Expected::contract(
                "pure-CPU DrawFrame stages posed hero ActorDraws with bone palettes",
                true,
            ),
        );
    }
    expect(
        live_spec.digest,
        Expected::contract(
            "live dotaoss_server and .drp recording produce bit-exact FrameDigest under Spectator perspective",
            rec_spec.digest,
        ),
    );
    expect(
        live_spec.draw,
        Expected::contract(
            "live dotaoss_server and .drp recording produce identical DrawFrame under Spectator perspective",
            rec_spec.draw,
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
            Input::Transport(Control::Seek(Tick::from_record(rad_tick))),
        )
        .expect("seek recording to live Radiant tick");
    rec_rad_client
        .input(rad_eval_at, Input::Transport(Control::Pause))
        .expect("pause recording at Radiant tick");
    live_rad_client.focus_point(rad_eval_at, focus);
    rec_rad_client.focus_point(rad_eval_at, focus);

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
        live_rad.draw,
        Expected::contract(
            "live dotaoss_server and .drp recording produce identical DrawFrame under Radiant perspective",
            rec_rad.draw,
        ),
    );
    expect(
        live_rad.digest != live_spec.digest,
        Expected::contract(
            "Radiant FoW perspective yields a distinct FrameDigest from Spectator",
            true,
        ),
    );
}
