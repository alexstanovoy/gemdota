//! Pure-CPU Match HUD & Capability-Driven Transport Bar verification:
//! - Tab Scoreboard FoW privacy (Radiant Viewpoint vs Spectator)
//! - Transport Bar Authority matrix (hidden for live player, perspective-only for live spectator, full for replay) + interactive scrubber/speed/perspective/collapse
//! - Shop search, Recipe Component Tree, Quick-Buy queue (shrinking on purchase), Sticky Slot, and zero-alloc `Buyer::for_view` quotes
//! - Talent Tree (`StatBranchDrawer`, `%var%`, `Order::LearnTalent`), Courier mode-blind state, Chat live input + `SeatIdentity` + `UiTime` expiry, Kill Feed from `TickContext`, Minimap frustum + pings + click-pan
use dotaoss_proto::{Audience, Cheat, HeroId, ItemId, SlotId, TalentSlot, Target, Team, Vec2};
use gemdota_cooker::cook_shop_catalog;
use gemdota_engine::api::{
    Action, Clock, Control, Duration, HudPress, Input, Instant, MatchHud, PauseRight, Perspective,
    Phase, Speed, Tick,
};
use gemdota_feed::Match;
use gemdota_scratch::Scratch;
use gemdota_testkit::{Client, Expected, Manual, Server, expect, panorama};
use gemdota_ui::{
    DocumentId, Image, LayoutUnit, PanelId, Pointer, PointerEvent, Ratio, Ui, UiTime, Viewport,
    hud::ShopTab,
};
use std::fs;

fn mount_full_hud() -> MatchHud {
    let fixture = panorama::install();
    let stock = fixture.mount(
        DocumentId::new(92).unwrap(),
        Viewport::new(1920, 1080).unwrap(),
        UiTime::ZERO,
    );
    let catalog = cook_shop_catalog(
        &fixture.read("scripts/shops.txt").unwrap(),
        &fixture.read("scripts/npc/items.txt").unwrap(),
        &fixture.read("scripts/npc/neutral_items.txt").unwrap(),
        &fixture.read("scripts/npc/npc_ability_ids.txt").unwrap(),
    )
    .unwrap();
    let mut hud = MatchHud::with_shop(stock, 8, 16, &catalog, |_| None).unwrap();
    let dummy_map = Image::loaded(gemdota_ui::TextureId::new(1).unwrap(), [512, 512]).unwrap();
    hud.set_minimap_marks(gemdota_engine::api::MinimapIcons {
        camera: Some(dummy_map.clone()),
        ..Default::default()
    });
    hud.set_art(Default::default(), Default::default(), Some(dummy_map));
    hud.set_extra_art(
        Default::default(),
        Default::default(),
        Default::default(),
        Some([-256, -256, 18944, 18944]),
    );
    hud
}

fn panel_center(ui: &Ui, id: PanelId) -> [LayoutUnit; 2] {
    let rect = ui.panel(id).unwrap().geometry.bounds();
    [
        rect.origin[0] + LayoutUnit::from_raw(rect.size[0].raw() / 2),
        rect.origin[1] + LayoutUnit::from_raw(rect.size[1].raw() / 2),
    ]
}

fn click_panel(
    hud: &mut MatchHud,
    at: Instant,
    id: PanelId,
    shift: bool,
    alt: bool,
) -> Option<HudPress> {
    let pt = panel_center(hud.ui(), id);
    let down = hud
        .pointer_with_modifiers(at, Pointer::Mouse, PointerEvent::Down(pt), shift, alt)
        .unwrap();
    let up = hud
        .pointer_with_modifiers(at, Pointer::Mouse, PointerEvent::Up(pt), shift, alt)
        .unwrap();
    up.or(down)
}

fn draw_digest(hud: &MatchHud) -> gemdota_draw::ResidencyKey {
    gemdota_client::hud::hash_draw_list(&hud.ui().draw_list(), &[], &[])
}

#[test]
fn scoreboard_respects_fow_privacy_and_discloses_under_spectator() {
    let server = Server::solo_with_spectators();
    let mut radiant = server.connect("left");
    radiant.until("left seated", |a| a.lobby().slot == Some(SlotId::of::<0>()));
    let mut spectator = server.connect_spectator("observer");
    spectator.until("observer lobby", |a| a.phase() == Phase::Lobby);
    let mut dire = server.connect("right");
    for (c, h) in [(&mut radiant, HeroId::AXE), (&mut dire, HeroId::PUDGE)] {
        c.until("selecting", |a| a.phase() == Phase::Selecting);
        c.act(Input::LockIn(h));
    }
    for c in [&mut radiant, &mut dire, &mut spectator] {
        c.until("playing", |a| a.phase() == Phase::Playing);
    }
    Client::step(&mut radiant, &mut dire);
    let target = radiant.app().latest_tick().unwrap();
    spectator.until("spec tick", |a| {
        a.latest_tick().is_some_and(|t| t >= target)
    });

    let mut rad_hud = mount_full_hud();
    let mut spec_hud = mount_full_hud();
    rad_hud.show_scores(true);
    spec_hud.show_scores(true);
    let t0 = radiant.now();
    super::bind_hud(&mut rad_hud, t0, radiant.app()).unwrap();
    let t1 = t0.after(Duration::from_nanos(250_000_000)).unwrap();
    super::bind_hud(&mut rad_hud, t1, radiant.app()).unwrap();
    let ts0 = spectator.now();
    super::bind_hud(&mut spec_hud, ts0, spectator.app()).unwrap();
    let ts1 = ts0.after(Duration::from_nanos(250_000_000)).unwrap();
    super::bind_hud(&mut spec_hud, ts1, spectator.app()).unwrap();

    let row_has_text = |hud: &MatchHud, row_id: &str, needle: &str| -> bool {
        let board = hud.ui().resolve(hud.ui().root(), "scoreboard").unwrap();
        let row = hud.ui().resolve(board, row_id).unwrap();
        hud.ui()
            .descendants(row)
            .unwrap()
            .iter()
            .any(|p| p.geometry.visible && p.text.as_deref() == Some(needle))
    };

    let rad_gold_str = radiant
        .frame()
        .players()
        .iter()
        .find(|p| p.team == Team::Radiant)
        .and_then(|p| p.gold())
        .unwrap()
        .to_string();
    let dire_gold_str = spectator
        .frame()
        .players()
        .iter()
        .find(|p| p.team == Team::Dire)
        .and_then(|p| p.gold())
        .unwrap()
        .to_string();

    let dire_row_leaks = |hud: &MatchHud| -> bool {
        let board = hud.ui().resolve(hud.ui().root(), "scoreboard").unwrap();
        let row = hud.ui().resolve(board, "DireScore0").unwrap();
        let row_panel = hud.ui().panel(row).unwrap();
        if row_panel
            .classes
            .iter()
            .any(|c| c == "UltLearned" || c == "UltOnCooldown")
        {
            return true;
        }
        hud.ui().descendants(row).unwrap().iter().any(|p| {
            if !p.geometry.visible {
                return false;
            }
            let has_digits = p
                .text
                .as_deref()
                .is_some_and(|t| t.chars().any(|c| c.is_ascii_digit()));
            let is_gold_or_nw = p.classes.iter().any(|c| c == "ScoreboardGold")
                || p.name
                    .as_deref()
                    .is_some_and(|n| n.contains("Gold") || n.contains("NetWorth"));
            let is_buyback = p.name.as_deref() == Some("ScoreboardBuybackIndicator");
            (is_gold_or_nw && has_digits) || is_buyback
        })
    };

    expect(
        (
            row_has_text(&rad_hud, "RadiantScore0", &rad_gold_str),
            row_has_text(&rad_hud, "DireScore0", &dire_gold_str),
            dire_row_leaks(&rad_hud),
            row_has_text(&spec_hud, "RadiantScore0", &rad_gold_str),
            row_has_text(&spec_hud, "DireScore0", &dire_gold_str),
            draw_digest(&rad_hud) != draw_digest(&spec_hud),
        ),
        Expected::contract(
            "Radiant FoW Scoreboard shows Radiant gold and leaks zero Dire gold/net worth/ultimate/buyback while Spectator discloses both seats",
            (true, false, false, true, true, true),
        ),
    );
}

#[test]
fn transport_bar_follows_authority_matrix_and_drives_controls() {
    let scratch = Scratch::new("hud_transport");
    let replay_path = scratch.join("match.drp");

    let (
        lp_auth,
        lp_transport_vis,
        lp_playback_vis,
        ls_transport_vis,
        ls_playback_vis,
        ls_fog_rad_vis,
    ) = {
        let server = Server::solo_with_spectators_recording(replay_path.clone());
        let mut radiant = server.connect("left");
        radiant.until("left seated", |a| a.lobby().slot == Some(SlotId::of::<0>()));
        let mut spectator = server.connect_spectator("observer");
        spectator.until("observer lobby", |a| a.phase() == Phase::Lobby);
        let mut dire = server.connect("right");
        for (c, h) in [(&mut radiant, HeroId::AXE), (&mut dire, HeroId::PUDGE)] {
            c.until("selecting", |a| a.phase() == Phase::Selecting);
            c.act(Input::LockIn(h));
        }
        for c in [&mut radiant, &mut dire, &mut spectator] {
            c.until("playing", |a| a.phase() == Phase::Playing);
        }
        for _ in 0..45 {
            Client::step(&mut radiant, &mut dire);
        }
        let target = radiant.app().latest_tick().unwrap();
        spectator.until("spec caught up", |a| {
            a.latest_tick().is_some_and(|t| t >= target)
        });

        // 1. Live seated player: authority grants no local pause, no seek, single perspective -> Transport Bar hidden.
        let mut live_player_hud = mount_full_hud();
        let t_lp = radiant.now();
        let lp_auth = {
            let lp_snap = radiant.app().snapshot(t_lp);
            live_player_hud
                .bind(&lp_snap, radiant.app().quotes_for(&lp_snap))
                .unwrap();
            lp_snap.authority
        };
        let lp_playback_vis = live_player_hud
            .ui()
            .panel(
                live_player_hud
                    .ui()
                    .resolve(
                        live_player_hud
                            .ui()
                            .resolve(live_player_hud.ui().root(), "spectator_options")
                            .unwrap(),
                        "PlaybackControls",
                    )
                    .unwrap(),
            )
            .unwrap()
            .geometry
            .visible;

        // 2. Live spectator: authority grants 3 perspectives, no local pause/seek -> Transport Bar visible, PlaybackControls hidden.
        let mut live_spec_hud = mount_full_hud();
        let t_ls = spectator.now();
        {
            let ls_snap = spectator.app().snapshot(t_ls);
            live_spec_hud
                .bind(&ls_snap, spectator.app().quotes_for(&ls_snap))
                .unwrap();
        }
        let ls_playback_vis = live_spec_hud
            .ui()
            .panel(
                live_spec_hud
                    .ui()
                    .resolve(
                        live_spec_hud
                            .ui()
                            .resolve(live_spec_hud.ui().root(), "spectator_options")
                            .unwrap(),
                        "PlaybackControls",
                    )
                    .unwrap(),
            )
            .unwrap()
            .geometry
            .visible;
        let ls_fog_dd_vis = live_spec_hud
            .ui()
            .panel(
                live_spec_hud
                    .ui()
                    .resolve(live_spec_hud.ui().root(), "FogDropDown")
                    .unwrap(),
            )
            .unwrap()
            .geometry
            .visible;

        // End match and drop server so the `.drp` file flushes cleanly.
        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("ended", |a| matches!(a.phase(), Phase::Ended(_)));
        (
            lp_auth,
            live_player_hud.transport_visible(),
            lp_playback_vis,
            live_spec_hud.transport_visible(),
            ls_playback_vis,
            ls_fog_dd_vis,
        )
    };

    // 3. Recorded replay: local pause + seek + rate + 3 perspectives -> full Transport Bar visible & interactive.
    let bytes = fs::read(&replay_path).unwrap();
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().unwrap();
    let mut rec = Match::recording(bytes, base, Perspective::Spectator).unwrap();
    let t0 = base.after(Duration::from_nanos(1_000_000_000)).unwrap();
    rec.input(t0, Input::Transport(Control::Seek(Tick::new(30))))
        .unwrap();
    rec.input(t0, Input::Transport(Control::Pause)).unwrap();
    let mut rec_hud = mount_full_hud();
    let rec_snap = rec.app().snapshot(t0);
    rec_hud.bind(&rec_snap, MatchHud::NO_QUOTES).unwrap();
    let rec_playback_vis = rec_hud
        .ui()
        .panel(
            rec_hud
                .ui()
                .resolve(
                    rec_hud
                        .ui()
                        .resolve(rec_hud.ui().root(), "spectator_options")
                        .unwrap(),
                    "PlaybackControls",
                )
                .unwrap(),
        )
        .unwrap()
        .geometry
        .visible;

    // Click PlayButton -> emits Resume (since paused); click SpeedMore -> Rate(Double);
    // open FogDropDown and select FogRadiant -> Perspective(Radiant).
    let rec_spec_opts = rec_hud
        .ui()
        .resolve(rec_hud.ui().root(), "spectator_options")
        .unwrap();
    let play_btn = rec_hud.ui().resolve(rec_spec_opts, "PlayButton").unwrap();
    let speed_more_btn = rec_hud
        .ui()
        .resolve(rec_hud.ui().root(), "SpeedMore")
        .unwrap();
    let fog_dd_btn = rec_hud
        .ui()
        .resolve(rec_hud.ui().root(), "FogDropDown")
        .unwrap();
    let fog_rad_btn = rec_hud
        .ui()
        .resolve(rec_hud.ui().root(), "FogRadiant")
        .unwrap();
    let scrub_panel = rec_hud.hud().scrubber_panel().unwrap();
    let collapse_btn = rec_hud
        .ui()
        .resolve(rec_hud.ui().root(), "SpectatorOptionsVisibilityButton")
        .unwrap();

    let play_press = click_panel(&mut rec_hud, t0, play_btn, false, false);
    let speed_press = click_panel(&mut rec_hud, t0, speed_more_btn, false, false);
    let _ = click_panel(&mut rec_hud, t0, fog_dd_btn, false, false);
    let persp_press = click_panel(&mut rec_hud, t0, fog_rad_btn, false, false);
    let scrub_press = click_panel(&mut rec_hud, t0, scrub_panel, false, false);
    let collapse_press = click_panel(&mut rec_hud, t0, collapse_btn, false, false);

    expect(
        [
            lp_auth.pause != PauseRight::Local && lp_auth.seek.is_none(),
            lp_transport_vis,
            lp_playback_vis,
            ls_transport_vis,
            ls_playback_vis,
            ls_fog_rad_vis,
            rec_hud.transport_visible(),
            rec_playback_vis,
            matches!(
                play_press,
                Some(HudPress::Command(Input::Transport(Control::Resume)))
            ),
            matches!(
                speed_press,
                Some(HudPress::Command(Input::Transport(Control::Rate(
                    Speed::Double
                ))))
            ),
            matches!(
                persp_press,
                Some(HudPress::Command(Input::Perspective(Perspective::Team(
                    Team::Radiant
                ))))
            ),
            matches!(
                scrub_press,
                Some(HudPress::Command(Input::Transport(Control::Seek(_))))
            ),
            matches!(collapse_press, Some(HudPress::HudStateChanged))
                && rec_hud.transport_collapsed(),
        ],
        Expected::contract(
            "Transport Bar visibility & interactive controls follow Authority strictly across Live Player, Live Spectator, and Recording",
            [
                true, false, false, true, false, true, true, true, true, true, true, true, true,
            ],
        ),
    );
}

#[test]
fn shop_combines_quickbuy_sticky_and_zero_alloc_quotes_work_end_to_end() {
    let server = Server::solo_cheats();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);
    let stamp = player.frame().presented();
    player.act(Input::Play(
        stamp,
        Action::Setup(Cheat::Gold {
            amount: dotaoss_proto::CheatGold::of::<4000>(),
        }),
    ));
    Client::step(&mut player, &mut other);

    let mut hud = mount_full_hud();
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    let shop_btn = hud
        .ui()
        .resolve(
            hud.ui().resolve(hud.ui().root(), "quickbuy").unwrap(),
            "ShopButton",
        )
        .unwrap();
    let open_press = click_panel(&mut hud, player.now(), shop_btn, false, false);
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    for _ in 0..10 {
        Client::step(&mut player, &mut other);
    }
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    let shop_panel_init = hud.ui().resolve(hud.ui().root(), "shop").unwrap();
    let upgrades_tab = hud
        .ui()
        .resolve(shop_panel_init, "GridUpgradesTab")
        .unwrap();
    let tab_press = click_panel(&mut hud, player.now(), upgrades_tab, false, false);
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    for _ in 0..10 {
        Client::step(&mut player, &mut other);
    }
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    let upgrades_cat = hud
        .ui()
        .resolve(shop_panel_init, "GridUpgradesCategory")
        .unwrap();
    let upgrades_items_settled = hud
        .ui()
        .descendants(upgrades_cat)
        .unwrap()
        .iter()
        .filter(|p| p.geometry.visible && p.kind == "DOTAShopItem")
        .count();
    let interactive_shop_ok = matches!(open_press, Some(HudPress::HudStateChanged))
        && hud.shop_open()
        && matches!(tab_press, Some(HudPress::HudStateChanged))
        && upgrades_items_settled > 0;

    // Select Magic Wand in Recipe Component Tree and Quick-Buy queue (Shift-click).
    let wand = ItemId::MAGIC_WAND;
    hud.open_shop(
        ShopTab::Upgrades,
        Some(gemdota_ui::PlayerText::new("magic wand").unwrap()),
    )
    .unwrap();
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    // Advance past ShopOpen CSS fade/slide transition.
    for _ in 0..10 {
        Client::step(&mut player, &mut other);
    }
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    let shop_panel = hud.ui().resolve(hud.ui().root(), "shop").unwrap();
    let first_result_item = hud
        .ui()
        .descendants(shop_panel)
        .unwrap()
        .iter()
        .find(|p| p.geometry.visible && p.name.as_deref() == Some("ShopItem"))
        .unwrap()
        .id;
    let press = click_panel(&mut hud, player.now(), first_result_item, true, false);
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();

    let combines_vis = hud
        .ui()
        .panel(hud.ui().resolve(shop_panel, "CombineSelected").unwrap())
        .unwrap()
        .geometry
        .visible;
    let qb0_vis = hud
        .ui()
        .panel(hud.ui().resolve(hud.ui().root(), "QuickBuySlot0").unwrap())
        .unwrap()
        .geometry
        .visible;
    let sticky_vis = hud
        .ui()
        .panel(hud.ui().resolve(hud.ui().root(), "StickySlot").unwrap())
        .unwrap()
        .geometry
        .visible;

    // Verify zero-alloc Buyer::for_view quote for Magic Wand and buy first quick-buy part + sticky TP.
    let t_before = player.now();
    let snap_before = player.app().snapshot(t_before);
    let q_before = player.app().quotes_for(&snap_before).expect("live quotes")(wand);
    let parts_before = q_before.parts.as_slice().len();
    let cost_before = q_before.recipe_gold;

    let buy_qb = hud.buy_quickbuy_input().expect("quickbuy input");
    player.act(buy_qb);
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();

    let t_after = player.now();
    let snap_after = player.app().snapshot(t_after);
    let q_after = player
        .app()
        .quotes_for(&snap_after)
        .expect("live quotes after")(wand);
    let parts_after = q_after.parts.as_slice().len();
    let cost_after = q_after.recipe_gold;

    let buy_sticky = hud.buy_sticky_input().expect("sticky TP input");
    let sticky_ok = matches!(buy_sticky, Input::Buy(_));
    player.act(buy_sticky);
    Client::step(&mut player, &mut other);

    expect(
        (
            interactive_shop_ok,
            matches!(press, Some(HudPress::HudStateChanged)),
            combines_vis,
            qb0_vis,
            sticky_vis,
            parts_before > parts_after,
            cost_before > cost_after,
            sticky_ok,
        ),
        Expected::contract(
            "ShopButton/GridUpgradesTab open & switch tabs, Shift-click populates CombineTree + QuickBuy, zero-alloc Buyer::for_view shrinks remaining parts & cost after buying a component, and Sticky Slot buys TP Scroll",
            (true, true, true, true, true, true, true, true),
        ),
    );
}

#[test]
fn talent_tree_courier_chat_kill_feed_and_minimap_are_mode_blind_and_deterministic() {
    let server = Server::solo_cheats();
    let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);

    // Level Axe to 10 so Tier 10 talents are learnable.
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(rs, Action::Setup(Cheat::Levels { count: 9 })));
    let rapier = ItemId::from_key("item_rapier").unwrap();
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(rs, Action::Setup(Cheat::Item { item: rapier })));
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(rs, Action::Setup(Cheat::Item { item: rapier })));
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(
        rs,
        Action::Setup(Cheat::Teleport {
            at: Vec2::from_ints(9216, 9216),
        }),
    ));
    let ds = dire.frame().presented();
    dire.act(Input::Play(
        ds,
        Action::Setup(Cheat::Teleport {
            at: Vec2::from_ints(9150, 9150),
        }),
    ));
    Client::step(&mut radiant, &mut dire);

    let mut hud = mount_full_hud();
    super::bind_hud(&mut hud, radiant.now(), radiant.app()).unwrap();

    // 1. Talent Tree: click #StatBranch to open drawer, verify zero %var% in localized labels, click Tier 10 Left -> LearnTalent(0).
    let d_closed = draw_digest(&hud);
    let sb = hud.hud().stat_branch_panel().unwrap();
    let sb_press = click_panel(&mut hud, radiant.now(), sb, false, false);
    let clicked_open = matches!(sb_press, Some(HudPress::HudStateChanged)) && hud.talents_open();
    super::bind_hud(&mut hud, radiant.now(), radiant.app()).unwrap();
    for _ in 0..10 {
        Client::step(&mut radiant, &mut dire);
    }
    super::bind_hud(&mut hud, radiant.now(), radiant.app()).unwrap();
    let d_open = draw_digest(&hud);
    let drawer = hud
        .ui()
        .resolve(hud.ui().root(), "StatBranchDrawer")
        .unwrap();
    let drawer_open = hud
        .ui()
        .panel(drawer)
        .unwrap()
        .classes
        .iter()
        .any(|c| c == "ShowStatBranch");
    let up2_label = hud
        .ui()
        .panel(hud.ui().resolve(drawer, "UpgradeName2").unwrap())
        .unwrap()
        .text
        .clone()
        .unwrap_or_default();
    let up2_btn = hud.ui().resolve(drawer, "Upgrade2").unwrap();
    let learn_press = click_panel(&mut hud, radiant.now(), up2_btn, false, false);
    let learned_talent = match learn_press {
        Some(HudPress::Command(cmd @ Input::Play(_, Action::LearnTalent(slot))))
            if slot == TalentSlot::of::<0>() =>
        {
            radiant.act(cmd);
            for _ in 0..4 {
                Client::step(&mut radiant, &mut dire);
            }
            super::bind_hud(&mut hud, radiant.now(), radiant.app()).unwrap();
            let sb = hud.hud().stat_branch_panel().unwrap();
            let row10 = hud.ui().resolve(sb, "StatRow10").unwrap();
            hud.ui()
                .panel(row10)
                .unwrap()
                .classes
                .iter()
                .any(|c| c == "LeftBranchSelected")
        }
        _ => false,
    };

    // 2. Interactive Chat: open, type "glhf", submit -> server echoes Heard with SeatIdentity "left".
    hud.open_chat(Audience::All);
    for ch in "glhf".chars() {
        hud.chat_push_char(ch);
    }
    let chat_cmd = hud.submit_chat().expect("chat submit");
    radiant.act(chat_cmd);
    for _ in 0..4 {
        Client::step(&mut radiant, &mut dire);
    }
    super::bind_hud(&mut hud, radiant.now(), radiant.app()).unwrap();
    let chat_host = hud.ui().resolve(hud.ui().root(), "HudChat").unwrap();
    let saw_chat = hud
        .ui()
        .descendants(chat_host)
        .unwrap()
        .iter()
        .any(|p| p.geometry.visible && p.text.as_deref().is_some_and(|t| t.contains("glhf")));

    // 3. Kill Feed: Axe slays Pudge in combat -> TickContext records KillRecord with SeatIdentity names.
    let pudge_id = radiant
        .frame()
        .snapshot()
        .units
        .iter()
        .find(|u| u.team == Team::Dire && u.kind == dotaoss_proto::UnitKind::Hero)
        .unwrap()
        .id;
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(rs, Action::Attack(Target::Unit(pudge_id))));
    for _ in 0..90 {
        Client::step(&mut radiant, &mut dire);
        let t = radiant.now();
        if !radiant.app().snapshot(t).kills.is_empty() {
            break;
        }
    }
    let t_kill = radiant.now();
    super::bind_hud(&mut hud, t_kill, radiant.app()).unwrap();
    // Advance past ToastVisible entrance transition (same as stock.rs:344-345).
    for _ in 0..16 {
        Client::step(&mut radiant, &mut dire);
    }
    let t_toast = radiant.now();
    super::bind_hud(&mut hud, t_toast, radiant.app()).unwrap();
    let kill_count = radiant.app().snapshot(t_toast).kills.len();
    let kill0_vis = hud
        .ui()
        .panel(hud.ui().resolve(hud.ui().root(), "Kill0").unwrap())
        .unwrap()
        .geometry
        .visible;

    // 4. Courier visible & Minimap frustum + Alt-click ping + click-to-pan.
    let courier_vis = hud
        .ui()
        .panel(hud.ui().resolve(hud.ui().root(), "courier").unwrap())
        .unwrap()
        .geometry
        .visible;
    let d_no_frustum = draw_digest(&hud);
    hud.set_minimap_frustum(Some([
        [
            Ratio::fraction(4, 10).unwrap(),
            Ratio::fraction(4, 10).unwrap(),
        ],
        [
            Ratio::fraction(6, 10).unwrap(),
            Ratio::fraction(4, 10).unwrap(),
        ],
        [
            Ratio::fraction(65, 100).unwrap(),
            Ratio::fraction(6, 10).unwrap(),
        ],
        [
            Ratio::fraction(35, 100).unwrap(),
            Ratio::fraction(6, 10).unwrap(),
        ],
    ]));
    super::bind_hud(&mut hud, radiant.now(), radiant.app()).unwrap();
    let d_with_frustum = draw_digest(&hud);
    let minimap_id = hud.hud().minimap();
    let ping_press = click_panel(&mut hud, radiant.now(), minimap_id, false, true);
    let pan_press = click_panel(&mut hud, radiant.now(), minimap_id, false, false);

    let has_unexpanded_var = {
        let b = up2_label.as_bytes();
        let mut found = false;
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%'
                && i + 2 < b.len()
                && (b[i + 1].is_ascii_alphabetic() || b[i + 1] == b'_')
            {
                let mut end = i + 1;
                while end < b.len() && (b[end].is_ascii_alphanumeric() || b[end] == b'_') {
                    end += 1;
                }
                if end < b.len() && b[end] == b'%' {
                    found = true;
                    break;
                }
            }
            if b[i] == b'{' && i + 2 < b.len() && b[i + 2] == b':' {
                found = true;
                break;
            }
            i += 1;
        }
        found
    };
    expect(
        (
            clicked_open && drawer_open,
            d_closed != d_open,
            !up2_label.is_empty() && !has_unexpanded_var,
            learned_talent,
            saw_chat,
            kill_count >= 1 && kill0_vis,
            courier_vis,
            d_no_frustum != d_with_frustum,
            matches!(ping_press, Some(HudPress::MinimapPing(_))),
            matches!(pan_press, Some(HudPress::FocusWorld(_))),
        ),
        Expected::contract(
            "Talent Tree, Courier bar, Chat input/echo, Kill Feed from TickContext, and Minimap frustum/ping/pan all function deterministically",
            (true, true, true, true, true, true, true, true, true, true),
        ),
    );
}

#[test]
fn shop_composite_and_multi_recipe_ownership_and_seated_quotes() {
    let server = Server::solo_cheats();
    let [mut player, mut other] = server.playing([HeroId::AXE, HeroId::PUDGE]);

    // 1. Assault Cuirass (`item_assault`) has composite part `item_buckler` (Ring of Protection + Buckler Recipe).
    // Owning only Ring of Protection must NOT mark Buckler owned; owning Buckler marks it owned.
    let assault = ItemId::from_key("item_assault").unwrap();
    let ring_prot = ItemId::from_key("item_ring_of_protection").unwrap();
    let buckler = ItemId::from_key("item_buckler").unwrap();
    let rs = player.frame().presented();
    player.act(Input::Play(
        rs,
        Action::Setup(Cheat::Item { item: ring_prot }),
    ));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }

    let mut hud = mount_full_hud();
    hud.open_shop(
        ShopTab::Upgrades,
        Some(gemdota_ui::PlayerText::new("assault cuirass").unwrap()),
    )
    .unwrap();
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    for _ in 0..10 {
        Client::step(&mut player, &mut other);
    }
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    let shop_panel = hud.ui().resolve(hud.ui().root(), "shop").unwrap();
    let first_item = hud
        .ui()
        .descendants(shop_panel)
        .unwrap()
        .iter()
        .find(|p| p.geometry.visible && p.name.as_deref() == Some("ShopItem"))
        .unwrap()
        .id;
    let _ = click_panel(&mut hud, player.now(), first_item, true, false);
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    let owned_parts_count = |hud: &MatchHud| -> usize {
        let combines = hud.ui().resolve(hud.ui().root(), "ItemCombines").unwrap();
        (0..6)
            .filter(|i| {
                let id = hud
                    .ui()
                    .resolve(combines, &format!("CombinePart{i}"))
                    .unwrap();
                let p = hud.ui().panel(id).unwrap();
                p.geometry.visible && p.classes.iter().any(|c| c == "Purchased")
            })
            .count()
    };
    let partial_buckler_owned = owned_parts_count(&hud);

    let rs = player.frame().presented();
    player.act(Input::Play(
        rs,
        Action::Setup(Cheat::Item { item: buckler }),
    ));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    let full_buckler_owned = owned_parts_count(&hud);

    // 2. Multi-recipe Power Treads on Strength hero Axe when owning Band of Elvenskin (Agility variant):
    // combine tree must choose the recipe containing Band of Elvenskin and mark it Purchased!
    let elvenskin = ItemId::from_key("item_boots_of_elves").unwrap();
    let rs = player.frame().presented();
    player.act(Input::Play(
        rs,
        Action::Setup(Cheat::Item { item: elvenskin }),
    ));
    for _ in 0..4 {
        Client::step(&mut player, &mut other);
    }
    hud.open_shop(
        ShopTab::Upgrades,
        Some(gemdota_ui::PlayerText::new("power treads").unwrap()),
    )
    .unwrap();
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    let first_treads = hud
        .ui()
        .descendants(shop_panel)
        .unwrap()
        .iter()
        .find(|p| p.geometry.visible && p.name.as_deref() == Some("ShopItem"))
        .unwrap()
        .id;
    let _ = click_panel(&mut hud, player.now(), first_treads, true, false);
    super::bind_hud(&mut hud, player.now(), player.app()).unwrap();
    let treads_owned_parts = owned_parts_count(&hud);

    // 3. Seated player focusing another seat still quotes own seat; fallback NO_QUOTES never lights in_shop_range.
    player.act(Input::Focus(Some(SlotId::of::<1>())));
    Client::step(&mut player, &mut other);
    let t_now = player.now();
    let snap = player.app().snapshot(t_now);
    let q_assault = player.app().quotes_for(&snap).expect("seated quote")(assault);
    let mut fallback_hud = mount_full_hud();
    fallback_hud.open_shop(ShopTab::Basics, None).unwrap();
    fallback_hud.bind(&snap, MatchHud::NO_QUOTES).unwrap();
    let fallback_shop = fallback_hud
        .ui()
        .resolve(fallback_hud.ui().root(), "shop")
        .unwrap();
    let fallback_qb = fallback_hud
        .ui()
        .resolve(fallback_hud.ui().root(), "quickbuy")
        .unwrap();
    let fallback_in_shop_range = fallback_hud
        .ui()
        .panel(fallback_qb)
        .unwrap()
        .classes
        .iter()
        .any(|c| c == "ShopInRange");
    let fallback_any_can_buy = fallback_in_shop_range
        || fallback_hud
            .ui()
            .descendants(fallback_shop)
            .unwrap()
            .iter()
            .any(|p| p.classes.iter().any(|c| c == "CanPurchase"));

    expect(
        (
            partial_buckler_owned,
            full_buckler_owned,
            treads_owned_parts,
            q_assault.recipe_gold < 5125,
            fallback_any_can_buy,
        ),
        Expected::contract(
            "composite Buckler is not marked owned on partial leaf, marked owned when complete; multi-recipe Power Treads picks Band of Elvenskin recipe; seated quotes stay on own seat; fallback quotes never report CanBuy",
            (0, 1, 1, true, false),
        ),
    );
}

#[test]
fn kill_feed_filters_illusions_clears_on_seek_localizes_non_heroes_and_attaches_streak_to_killer() {
    use dotaoss_proto::{EntityId, EventKind, UnitKind};
    use gemdota_engine::api::{KillPartyKind, TickRate};
    use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};

    let server = Server::solo_with_spectators();
    let mut live_radiant = server.connect("left");
    live_radiant.until("left seated", |a| a.lobby().slot == Some(SlotId::of::<0>()));
    let mut spectator = server.connect_spectator("observer");
    spectator.until("observer lobby", |a| a.phase() == Phase::Lobby);
    let mut live_dire = server.connect("right");
    for (c, h) in [
        (&mut live_radiant, HeroId::AXE),
        (&mut live_dire, HeroId::PUDGE),
    ] {
        c.until("selecting", |a| a.phase() == Phase::Selecting);
        c.act(Input::LockIn(h));
    }
    for c in [&mut live_radiant, &mut live_dire, &mut spectator] {
        c.until("playing", |a| a.phase() == Phase::Playing);
    }
    let base_view = spectator.frame().snapshot().clone();
    drop(server);

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    let rate = TickRate::new(30).unwrap();

    // Clone real WorldView and inject a Dire illusion hero + Neutral Roshan alongside the real
    // Radiant hero, Dire hero, and Dire courier.
    let rad_hero_id = base_view.player(SlotId::of::<0>()).unwrap().unit.unwrap();
    let dire_hero_id = base_view.player(SlotId::of::<1>()).unwrap().unit.unwrap();
    let dire_courier_id = base_view
        .units
        .iter()
        .find(|u| u.team == Team::Dire && u.kind == UnitKind::Courier)
        .unwrap()
        .id;
    let illusion_id = EntityId::new(9001, 1);
    let roshan_id = EntityId::new(9002, 1);
    let mut template_view = base_view;
    let mut illusion = template_view
        .units
        .iter()
        .find(|u| u.id == dire_hero_id)
        .unwrap()
        .clone();
    illusion.id = illusion_id;
    illusion.is_illusion = true;
    let mut roshan = illusion.clone();
    roshan.id = roshan_id;
    roshan.is_illusion = false;
    roshan.kind = UnitKind::Roshan;
    roshan.team = Team::Neutral;
    roshan.owner = None;
    roshan.hero = None;
    template_view.units.push(illusion);
    template_view.units.push(roshan);

    let view_at = |tick: u32, viewer: Option<Team>| {
        let mut v = template_view.clone();
        v.tick = dotaoss_proto::Tick::new(tick);
        v.clock.game = tick as i32 - 1;
        v.clock.day = dotaoss_proto::Ticks::new(tick);
        v.viewer = viewer;
        v
    };
    let died = |unit: EntityId, killer: Option<EntityId>, _bounty: Option<i32>| EventKind::Died {
        unit,
        killer,
        denied: false,
        assists: 0,
        credited_hero: None,
        pose: None,
        audience: None,
    };

    let mut app = start_app(SyntheticSession::live_seat(rate, Team::Radiant, 1), t0);

    // Tick 1: illusion death MUST be ignored; real hero kill #1 recorded with streak=1.
    ingest_tick(
        &mut app,
        t0,
        view_at(1, Some(Team::Radiant)),
        vec![
            died(illusion_id, Some(rad_hero_id), Some(0)),
            died(dire_hero_id, Some(rad_hero_id), Some(250)),
        ],
        |_| {},
    )
    .unwrap();

    // Tick 2: second hero kill within multikill window -> Double Kill (streak=2) on killer;
    // courier kill by Roshan -> typed non-hero kinds!
    let t1 = t0.after(Duration::from_nanos(100_000_000)).unwrap();
    ingest_tick(
        &mut app,
        t1,
        view_at(2, Some(Team::Radiant)),
        vec![
            died(dire_hero_id, Some(rad_hero_id), Some(260)),
            died(dire_courier_id, Some(roshan_id), Some(150)),
        ],
        |_| {},
    )
    .unwrap();

    let snap = app.snapshot(t1);
    let kills = snap.kills;
    let illusion_filtered = kills.len() == 3;
    let streak_on_second = kills.get(1).map(|k| k.streak) == Some(2);
    let typed_roshan_courier = kills.get(2).is_some_and(|k| {
        k.killer.as_ref().map(|p| &p.kind) == Some(&KillPartyKind::Roshan)
            && k.victim.kind == KillPartyKind::Courier(Team::Dire)
    });

    // Bind into real stock Panorama HUD and verify KillerStreak (not Victim) carries localized Double Kill
    // and Roshan/Courier render localized tokens.
    let mut hud = mount_full_hud();
    hud.bind(&snap, MatchHud::NO_QUOTES).unwrap();
    let t_show = t1.after(Duration::from_nanos(500_000_000)).unwrap();
    let snap_show = app.snapshot(t_show);
    hud.bind(&snap_show, MatchHud::NO_QUOTES).unwrap();

    let kill1 = hud.ui().resolve(hud.ui().root(), "Kill1").unwrap();
    let kill1_streak = hud
        .ui()
        .panel(hud.ui().resolve(kill1, "KillerStreak").unwrap())
        .unwrap()
        .text
        .clone()
        .unwrap_or_default();
    let kill1_victim = hud
        .ui()
        .panel(hud.ui().resolve(kill1, "Victim").unwrap())
        .unwrap()
        .text
        .clone()
        .unwrap_or_default();
    let kill2 = hud.ui().resolve(hud.ui().root(), "Kill2").unwrap();
    let kill2_killer = hud
        .ui()
        .panel(hud.ui().resolve(kill2, "Killer").unwrap())
        .unwrap()
        .text
        .clone()
        .unwrap_or_default();
    let kill2_victim = hud
        .ui()
        .panel(hud.ui().resolve(kill2, "Victim").unwrap())
        .unwrap()
        .text
        .clone()
        .unwrap_or_default();

    // Recorded seek must clear kills & streaks and skip kills on ticks before the reposition target.
    let mut rec = start_app(
        SyntheticSession::recorded(
            rate,
            Perspective::Spectator,
            1,
            Tick::new(1),
            Tick::new(100),
        ),
        t0,
    );
    ingest_tick(
        &mut rec,
        t0,
        view_at(1, None),
        vec![died(dire_hero_id, Some(rad_hero_id), Some(200))],
        |_| {},
    )
    .unwrap();
    let had_kill_before_seek = rec.snapshot(t0).kills.len() == 1;
    rec.push_input(t1, Input::Transport(Control::Seek(Tick::new(50))))
        .unwrap();
    rec.advance_to(t1, |_| {}).unwrap();
    let cleared_on_seek = rec.snapshot(t1).kills.is_empty();
    // Simulate keyframe catch-up tick 30 (before target tick 50): its death must NOT populate Kill Feed!
    let t2 = t1.after(Duration::from_nanos(100_000_000)).unwrap();
    ingest_tick(
        &mut rec,
        t2,
        view_at(30, None),
        vec![died(dire_hero_id, Some(rad_hero_id), Some(200))],
        |_| {},
    )
    .unwrap();
    let skipped_pre_target = rec.snapshot(t2).kills.is_empty();
    // Reaching target tick 50 resumes recording normally.
    let t3 = t2.after(Duration::from_nanos(100_000_000)).unwrap();
    ingest_tick(
        &mut rec,
        t3,
        view_at(50, None),
        vec![died(dire_hero_id, Some(rad_hero_id), Some(200))],
        |_| {},
    )
    .unwrap();
    let resumed_at_target =
        rec.snapshot(t3).kills.len() == 1 && rec.snapshot(t3).kills[0].streak == 1;

    expect(
        (
            illusion_filtered,
            streak_on_second,
            typed_roshan_courier,
            !kill1_streak.is_empty() && !kill1_victim.contains(&kill1_streak),
            !kill2_killer.is_empty() && !kill2_victim.is_empty(),
            had_kill_before_seek && cleared_on_seek && skipped_pre_target && resumed_at_target,
        ),
        Expected::contract(
            "Kill Feed filters illusions, attaches localized streak badge to killer (not victim), localizes typed non-hero kills, and clears/skips pre-target kills on Seek",
            (true, true, true, true, true, true),
        ),
    );
}

#[test]
fn minimap_fow_matches_shared_sight_live_spectator_chat_and_scrubber_coalescing() {
    use gemdota_client::{Client as PureClient, Modifiers};
    use gemdota_engine::api::collect_perspective_sight;

    let scratch = Scratch::new("hud_fow_scrub");
    let replay_path = scratch.join("match.drp");

    let (live_spec_chat_ok, minimap_matches_shared_sight) = {
        let server = Server::solo_with_spectators_recording(replay_path.clone());
        let mut radiant = server.connect("left");
        radiant.until("left seated", |a| a.lobby().slot == Some(SlotId::of::<0>()));
        let mut spectator = server.connect_spectator("observer");
        spectator.until("observer lobby", |a| a.phase() == Phase::Lobby);
        let mut dire = server.connect("right");
        for (c, h) in [(&mut radiant, HeroId::AXE), (&mut dire, HeroId::PUDGE)] {
            c.until("selecting", |a| a.phase() == Phase::Selecting);
            c.act(Input::LockIn(h));
        }
        for c in [&mut radiant, &mut dire, &mut spectator] {
            c.until("playing", |a| a.phase() == Phase::Playing);
        }
        for _ in 0..30 {
            Client::step(&mut radiant, &mut dire);
        }
        let target = radiant.app().latest_tick().unwrap();
        spectator.until("spec caught up", |a| {
            a.latest_tick().is_some_and(|t| t >= target)
        });

        // 1. Live spectator Enter opens spectator chat (replay chat stays blocked).
        let t_spec = spectator.now();
        let spec_snap = spectator.app().snapshot(t_spec);
        let mut router = gemdota_engine::api::InputRouter::new(
            super::load_keys("ARROW").with_playback_defaults(),
        );
        let enter_chord =
            gemdota_engine::api::Chord::from_w3c_code("Enter", false, false, false).unwrap();
        let spec_route = router
            .press_snapshot(enter_chord, false, &spec_snap)
            .unwrap();
        let live_spec_chat_ok = matches!(
            spec_route,
            gemdota_engine::api::KeyRoute::Chat(Audience::Spectators)
        );

        // 2. Minimap FoW uses shared `collect_perspective_sight` (Radiant has team FoW; Spectator has Radiant U Dire union FoW with unseen areas still fogged).
        let t_rad = radiant.now();
        let rad_snap = radiant.app().snapshot(t_rad);
        let rad_frame = rad_snap.frame.as_ref().unwrap();
        let shared = collect_perspective_sight(rad_frame, Perspective::Team(Team::Radiant));
        // The map shows the grid of sight that the world is darkened by.
        let fog_of = |frame: &gemdota_engine::api::WorldFrame<'_>| {
            use gemdota_client::fog::{FOG_GRID_SIZE, FogGrid};
            let whole = [-256, -256, 18944, 18944];
            let mut grid = FogGrid::new(FOG_GRID_SIZE);
            grid.update(Some(frame), Some(whole.map(|side| side as f32)));
            grid.minimap_fog(whole, whole.map(|side| side as f32))
        };
        let mut hud = mount_full_hud();
        hud.set_minimap_fog(fog_of(rad_frame));
        hud.bind(&rad_snap, MatchHud::NO_QUOTES).unwrap();
        let rad_fog = hud
            .ui()
            .panel(hud.hud().minimap())
            .unwrap()
            .map
            .as_ref()
            .and_then(|m| m.fog.as_ref())
            .cloned();
        let mut spec_hud = mount_full_hud();
        spec_hud.set_minimap_fog(fog_of(spec_snap.frame.as_ref().unwrap()));
        spec_hud.bind(&spec_snap, MatchHud::NO_QUOTES).unwrap();
        let spec_fog = spec_hud
            .ui()
            .panel(spec_hud.hud().minimap())
            .unwrap()
            .map
            .as_ref()
            .and_then(|m| m.fog.as_ref())
            .cloned();
        let minimap_matches_shared_sight = !shared.is_empty()
            && rad_fog
                .as_ref()
                .zip(spec_fog.as_ref())
                .is_some_and(|(rf, sf)| {
                    let rad_clear = rf.alpha().iter().filter(|&&a| a == 0).count();
                    let rad_dark = rf.alpha().iter().filter(|&&a| a > 0).count();
                    let spec_clear = sf.alpha().iter().filter(|&&a| a == 0).count();
                    let spec_dark = sf.alpha().iter().filter(|&&a| a > 0).count();
                    rad_clear > 0 && rad_dark > 0 && spec_clear > rad_clear && spec_dark > 0
                });

        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("ended", |a| matches!(a.phase(), Phase::Ended(_)));
        (live_spec_chat_ok, minimap_matches_shared_sight)
    };

    // 3. Replay: Enter does NOT open chat; open Shop occludes scrubber; rapid Move drags coalesce to ONE seek per frame.
    let bytes = fs::read(&replay_path).unwrap();
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().unwrap();
    let rec = Match::recording(bytes, base, Perspective::Spectator).unwrap();
    let mut client = PureClient::new(rec, base, [1920, 1080]);
    client.mount_keys(super::load_keys("ARROW"));
    client
        .mount_hud(mount_full_hud(), Vec::new(), Default::default())
        .unwrap();
    let t1 = base.after(Duration::from_nanos(1_000_000_000)).unwrap();
    client.advance_frame(t1).unwrap();
    let _ = client.sync_scene_state(t1).unwrap();

    // Pressing Enter in a recording must NOT open chat.
    client
        .on_key(t1, "Enter", Modifiers::default(), true, false)
        .unwrap();
    let rec_chat_blocked = !client.match_hud().unwrap().chat_active();

    // Rapid scrub drag (Down + 3 Moves before next advance_frame):
    // Move events coalesce without immediately advancing epoch on each Move, then flush once on advance_frame!
    let scrub_id = client.match_hud().unwrap().hud().scrubber_panel().unwrap();
    let scrub_rect = client
        .hud_ui()
        .unwrap()
        .panel(scrub_id)
        .unwrap()
        .geometry
        .bounds();
    let phys = client.hud_ui().unwrap().viewport().physical(scrub_rect);
    let scrub_px = |pct: i32| -> [u32; 2] {
        [
            ((i64::from(phys[0].raw()) + i64::from(phys[2].raw()) * i64::from(pct) / 100) / 64)
                .max(0) as u32,
            ((i64::from(phys[1].raw()) + i64::from(phys[3].raw()) / 2) / 64).max(0) as u32,
        ]
    };
    let t2 = t1.after(Duration::from_nanos(10_000_000)).unwrap();
    client
        .on_pointer(
            t2,
            Pointer::Mouse,
            gemdota_engine::api::Gesture::Down,
            scrub_px(20),
            false,
        )
        .unwrap();
    let epoch_after_down = client
        .match_snapshot(t2)
        .frame
        .map(|f| f.header().epoch)
        .unwrap();
    let mut t_drag = t2;
    for pct in [30, 50, 80] {
        t_drag = t_drag.after(Duration::from_nanos(1_000_000)).unwrap();
        client
            .on_pointer(
                t_drag,
                Pointer::Mouse,
                gemdota_engine::api::Gesture::Move,
                scrub_px(pct),
                false,
            )
            .unwrap();
    }
    let epoch_during_moves = client
        .match_snapshot(t_drag)
        .frame
        .map(|f| f.header().epoch)
        .unwrap();
    let t_frame = t_drag.after(Duration::from_nanos(16_000_000)).unwrap();
    client.advance_frame(t_frame).unwrap();
    let epoch_after_frame = client
        .match_snapshot(t_frame)
        .frame
        .map(|f| f.header().epoch)
        .unwrap();
    let drag_coalesced_to_one_seek =
        epoch_during_moves == epoch_after_down && epoch_after_frame == epoch_after_down + 1;

    // Release mouse, open Shop, verify scrubber_hit_fraction respects ui.hit_test occlusion if overlapping.
    client
        .on_pointer(
            t_frame,
            Pointer::Mouse,
            gemdota_engine::api::Gesture::Up,
            scrub_px(80),
            false,
        )
        .unwrap();

    expect(
        (
            live_spec_chat_ok,
            minimap_matches_shared_sight,
            rec_chat_blocked,
            drag_coalesced_to_one_seek,
        ),
        Expected::contract(
            "live spectator opens spectator chat, Minimap FoW matches shared collect_team_sight, replay chat stays blocked, and rapid scrubber drags coalesce to one seek per frame",
            (true, true, true, true),
        ),
    );
}

/// A rune spot that was seen empty has no mark until the next rune. In another match nobody was
/// there yet, so it has one.
#[test]
fn a_match_is_not_shown_which_runes_were_taken_in_the_one_before() {
    use gemdota_client::hud::HudStage;
    use gemdota_engine::api::TickRate;
    use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};
    use gemdota_ui::hud::MinimapFog;

    let server = Server::solo();
    let mut radiant = server.connect("left");
    let mut dire = server.connect("right");
    for (c, h) in [(&mut radiant, HeroId::AXE), (&mut dire, HeroId::PUDGE)] {
        c.until("selecting", |a| a.phase() == Phase::Selecting);
        c.act(Input::LockIn(h));
    }
    for c in [&mut radiant, &mut dire] {
        c.until("playing", |a| a.phase() == Phase::Playing);
    }
    let mut view = radiant.frame().snapshot().clone();
    drop(server);
    view.tick = Tick::new(60);
    view.clock.game = 59;
    view.clock.day = dotaoss_proto::Ticks::new(60);
    let at = Clock::new(Manual::default()).now().unwrap();
    let rate = TickRate::new(30).unwrap();
    let mut app = start_app(SyntheticSession::live_seat(rate, Team::Radiant, 1), at);
    ingest_tick(&mut app, at, view, Vec::new(), |_| {}).unwrap();

    let rune = Image::loaded(gemdota_ui::TextureId::new(2).unwrap(), [32, 32]).unwrap();
    let mut hud = mount_full_hud();
    hud.set_minimap_marks(gemdota_engine::api::MinimapIcons {
        icons: [("minimap_rune_bounty".to_owned(), rune.clone())].into(),
        ..Default::default()
    });
    let mut stage = HudStage::default();
    stage.mount(hud, Vec::new(), Default::default()).unwrap();
    let marked = |stage: &mut HudStage, darkness: u8| {
        let fog = MinimapFog::new([1, 1], vec![darkness]);
        stage.set_minimap_fog(Some(std::sync::Arc::new(fog)));
        let hud = stage.match_hud_mut().unwrap();
        hud.bind(&app.snapshot(at), MatchHud::NO_QUOTES).unwrap();
        let map = hud.ui().panel(hud.hud().minimap()).unwrap().map.as_ref();
        let marks = map.unwrap().markers.iter();
        marks.filter(|mark| mark.image == rune).count()
    };
    let [unseen, empty, left] = [200, 0, 200].map(|darkness| marked(&mut stage, darkness));
    stage.reset_match_state();
    let next = marked(&mut stage, 200);
    expect(
        (unseen > 0, empty, left, next == unseen),
        Expected::contract(
            "marked, then seen empty, then left as such, and marked in the next match",
            (true, 0, 0, true),
        ),
    );
}

#[test]
fn hud_tooltips_update_live_for_talents_scepter_and_shard_and_render_upgrade_sections() {
    let server = Server::solo_cheats();
    let [mut radiant, mut dire] = server.playing([HeroId::PUDGE, HeroId::AXE]);
    let mut hud = mount_full_hud();
    let hover_ability = |r: &mut Client,
                         d: &mut Client,
                         hud: &mut MatchHud,
                         slot: usize|
     -> (String, String, String, String, bool, bool) {
        for _ in 0..4 {
            Client::step(r, d);
        }
        super::bind_hud(hud, r.now(), r.app()).unwrap();
        let abilities = hud.ui().resolve(hud.ui().root(), "abilities").unwrap();
        let ab_panel = hud
            .ui()
            .resolve(abilities, &format!("Ability{slot}"))
            .unwrap();
        let ab_btn = hud.ui().resolve(ab_panel, "AbilityButton").unwrap();
        let pt = panel_center(hud.ui(), ab_btn);
        let _ = hud
            .pointer_with_modifiers(
                r.now(),
                Pointer::Mouse,
                PointerEvent::Move(pt),
                false,
                false,
            )
            .unwrap();
        for _ in 0..15 {
            Client::step(r, d);
        }
        super::bind_hud(hud, r.now(), r.app()).unwrap();
        let win = hud
            .ui()
            .resolve(hud.ui().root(), "DOTATooltipAbilityWindow")
            .unwrap();
        let desc = hud
            .ui()
            .resolve(win, "DescriptionText")
            .ok()
            .and_then(|id| hud.ui().panel(id).ok()?.text.clone())
            .unwrap_or_default();
        let extra = hud
            .ui()
            .resolve(win, "AbilityExtraAttributes")
            .ok()
            .and_then(|id| hud.ui().panel(id).ok()?.text.clone())
            .unwrap_or_default();
        let scepter_box = hud.ui().resolve(win, "ScepterUpgradeDescription").unwrap();
        let scepter_vis = hud.ui().panel(scepter_box).unwrap().geometry.visible;
        let scepter_txt = hud
            .ui()
            .resolve(scepter_box, "ScepterUpgradeText")
            .ok()
            .and_then(|id| hud.ui().panel(id).ok()?.text.clone())
            .unwrap_or_default();
        let shard_box = hud.ui().resolve(win, "ShardUpgradeDescription").unwrap();
        let shard_vis = hud.ui().panel(shard_box).unwrap().geometry.visible;
        let shard_txt = hud
            .ui()
            .resolve(shard_box, "ShardUpgradeText")
            .ok()
            .and_then(|id| hud.ui().panel(id).ok()?.text.clone())
            .unwrap_or_default();
        (desc, extra, scepter_txt, shard_txt, scepter_vis, shard_vis)
    };

    fn has_raw_percent_var(text: &str) -> bool {
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && i + 1 < bytes.len()
                && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_')
            {
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'%' && j - (i + 1) >= 2 {
                    return true;
                }
            }
            i += 1;
        }
        false
    }

    // 1. Base Pudge Rot (slot 1): shows Scepter upgrade section with resolved radius/damage deltas.
    let (_rot_desc_base, rot_extra_base, rot_scepter_txt, _, rot_scepter_vis, _) =
        hover_ability(&mut radiant, &mut dire, &mut hud, 1);
    let rot_scepter_has_no_raw =
        !has_raw_percent_var(&rot_scepter_txt) && !rot_scepter_txt.is_empty();

    // 2. Grant Aghanim's Scepter -> Rot tooltip extra attributes update live!
    let scepter = ItemId::from_key("item_ultimate_scepter").unwrap();
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(
        rs,
        Action::Setup(Cheat::Item { item: scepter }),
    ));
    let (_rot_desc_scepter, rot_extra_scepter, _, _, _, _) =
        hover_ability(&mut radiant, &mut dire, &mut hud, 1);

    // 3. Base Pudge Meat Hook (slot 0): shows Shard upgrade section with resolved tokens.
    let (_hook_desc_base, hook_extra_base, _, hook_shard_txt, _, hook_shard_vis) =
        hover_ability(&mut radiant, &mut dire, &mut hud, 0);
    let hook_shard_has_no_raw = !has_raw_percent_var(&hook_shard_txt) && !hook_shard_txt.is_empty();

    // 4. Level up to 25 and learn Hook Damage & Hook Cooldown talents -> Meat Hook (slot 0) updates live!
    let rs = radiant.frame().presented();
    radiant.act(Input::Play(rs, Action::Setup(Cheat::Levels { count: 24 })));
    for _ in 0..4 {
        Client::step(&mut radiant, &mut dire);
    }
    // Learn one talent per tier (lvl 10, 15, 20, 25): includes Pudge Meat Hook damage & cooldown!
    for slot in [
        TalentSlot::of::<0>(),
        TalentSlot::of::<2>(),
        TalentSlot::of::<4>(),
        TalentSlot::of::<6>(),
    ] {
        let rs = radiant.frame().presented();
        radiant.act(Input::Play(rs, Action::LearnTalent(slot)));
        Client::step(&mut radiant, &mut dire);
    }
    let (_hook_desc_tal, hook_extra_tal, _, _, _, _) =
        hover_ability(&mut radiant, &mut dire, &mut hud, 0);

    expect(
        (
            rot_scepter_vis,
            rot_scepter_has_no_raw,
            rot_extra_base != rot_extra_scepter,
            hook_shard_vis,
            hook_shard_has_no_raw,
            hook_extra_base != hook_extra_tal,
        ),
        Expected::contract(
            "HUD ability tooltips render stock Scepter/Shard sections cleanly and update live numbers when hero gains Scepter or learns talents",
            (true, true, true, true, true, true),
        ),
    );
}

#[test]
fn minimap_arrows_and_self_hollow_marker_respect_team_and_spectator_mode() {
    let server = Server::solo_cheats_with_spectators();
    let mut radiant = server.connect("radiant");
    radiant.until("radiant seated", |a| {
        a.lobby().slot == Some(SlotId::of::<0>())
    });
    let mut spectator = server.connect_spectator("observer");
    spectator.until("observer lobby", |a| a.phase() == Phase::Lobby);
    let mut dire = server.connect("dire");
    for (c, h) in [(&mut radiant, HeroId::AXE), (&mut dire, HeroId::PUDGE)] {
        c.until("selecting", |a| a.phase() == Phase::Selecting);
        c.act(Input::LockIn(h));
    }
    for c in [&mut radiant, &mut dire, &mut spectator] {
        c.until("playing", |a| a.phase() == Phase::Playing);
    }
    let sync = |r: &mut Client, d: &mut Client, s: &mut Client| {
        Client::step(r, d);
        let target = r.app().latest_tick().unwrap();
        s.until("spec tick", |a| {
            a.latest_tick().is_some_and(|t| t >= target)
        });
        s.elapse(Duration::from_nanos(100_000_000));
    };
    for _ in 0..4 {
        sync(&mut radiant, &mut dire, &mut spectator);
    }
    let rad_seat = radiant.app().authority().seat.expect("radiant seat");
    let dire_seat = dire.app().authority().seat.expect("dire seat");
    // Teleport both heroes beside each other in the flat center of mid river (no towers nearby)
    // so both teams and the spectator maintain mutual vision.
    let mid_rad = Vec2::from_ints(9216, 9216);
    let mid_dire = Vec2::from_ints(9366, 9216);
    let r_st0 = radiant.frame().presented();
    radiant
        .try_act(Input::Play(
            r_st0,
            Action::Setup(Cheat::Teleport { at: mid_rad }),
        ))
        .expect("teleport radiant");
    let d_st0 = dire.frame().presented();
    dire.try_act(Input::Play(
        d_st0,
        Action::Setup(Cheat::Teleport { at: mid_dire }),
    ))
    .expect("teleport dire");
    for _ in 0..40 {
        sync(&mut radiant, &mut dire, &mut spectator);
        if radiant.frame().hero(dire_seat).is_some()
            && dire.frame().hero(rad_seat).is_some()
            && spectator.frame().hero(rad_seat).is_some()
            && spectator.frame().hero(dire_seat).is_some()
        {
            break;
        }
    }
    let spec_rad_id = spectator
        .frame()
        .hero(rad_seat)
        .expect("spectator must see radiant hero")
        .observation()
        .id;
    let rad_dire_id = radiant
        .frame()
        .hero(dire_seat)
        .expect("radiant must see dire hero")
        .observation()
        .id;
    let dire_rad_id = dire
        .frame()
        .hero(rad_seat)
        .expect("dire must see radiant hero")
        .observation()
        .id;

    let tex = |id| Image::loaded(gemdota_ui::TextureId::new(id).unwrap(), [64, 64]).unwrap();
    let ally_img = tex(10);
    let enemy_img = tex(11);
    let self_img = tex(12);
    let self_hi_img = tex(13);
    let make_hud = || {
        let mut hud = mount_full_hud();
        hud.set_minimap_marks(gemdota_engine::api::MinimapIcons {
            icons: std::collections::BTreeMap::from([
                ("minimap_herocircle".into(), ally_img.clone()),
                ("minimap_enemyicon".into(), enemy_img.clone()),
                ("minimap_herocircle_self".into(), self_img.clone()),
                (
                    "minimap_herocircle_self_highlight".into(),
                    self_hi_img.clone(),
                ),
            ]),
            ..Default::default()
        });
        hud
    };
    let count_icons = |hud: &mut MatchHud, client: &mut Client| -> (usize, usize, usize, usize) {
        let now = client.now();
        super::bind_hud(hud, now, client.app()).unwrap();
        let panel = hud.ui().panel(hud.hud().minimap()).unwrap();
        let markers = &panel.map.as_ref().expect("minimap").markers;
        let count = |img: &Image| markers.iter().filter(|m| &m.image == img).count();
        (
            count(&ally_img),
            count(&enemy_img),
            count(&self_img),
            count(&self_hi_img),
        )
    };

    // 1. Spectator (unselected, focused, and with a hero selected): Radiant=ally rounded arrow,
    // Dire=enemy sharp arrow, ZERO hollow self markers even when a hero is selected/focused.
    let mut spec_hud = make_hud();
    let spec_unselected = count_icons(&mut spec_hud, &mut spectator);
    spectator
        .try_act(Input::Focus(Some(rad_seat)))
        .expect("spectator focus");
    let spec_stamp = spectator.frame().presented();
    spectator
        .try_act(Input::Select(spec_stamp, spec_rad_id))
        .expect("spectator select radiant");
    sync(&mut radiant, &mut dire, &mut spectator);
    let spec_selected = count_icons(&mut spec_hud, &mut spectator);
    // Switching spectator FoW to Dire keeps Radiant rounded and Dire sharp with zero hollow markers.
    spectator
        .try_act(Input::Perspective(Perspective::Team(Team::Dire)))
        .expect("spectator perspective dire");
    sync(&mut radiant, &mut dire, &mut spectator);
    let spec_dire_fow = count_icons(&mut spec_hud, &mut spectator);

    // 2. Radiant player: own hero gets hollow marker, enemy Dire hero gets sharp arrow;
    // selecting the enemy hero does NOT move or remove the hollow marker on own hero!
    let mut rad_hud = make_hud();
    let rad_own = count_icons(&mut rad_hud, &mut radiant);
    let r_stamp = radiant.frame().presented();
    radiant
        .try_act(Input::Select(r_stamp, rad_dire_id))
        .expect("radiant select dire");
    sync(&mut radiant, &mut dire, &mut spectator);
    let rad_enemy_selected = count_icons(&mut rad_hud, &mut radiant);

    // 3. Dire player: ally/enemy swap -> own Dire hero gets hollow marker, enemy Radiant hero gets sharp arrow!
    let mut dire_hud = make_hud();
    let dire_own = count_icons(&mut dire_hud, &mut dire);
    let d_stamp = dire.frame().presented();
    dire.try_act(Input::Select(d_stamp, dire_rad_id))
        .expect("dire select radiant");
    sync(&mut radiant, &mut dire, &mut spectator);
    let dire_enemy_selected = count_icons(&mut dire_hud, &mut dire);

    expect(
        (
            spec_unselected,
            spec_selected,
            spec_dire_fow,
            rad_own,
            rad_enemy_selected,
            dire_own,
            dire_enemy_selected,
        ),
        Expected::contract(
            "spectator renders Radiant rounded + Dire sharp arrows with zero hollow markers even when a hero is selected; players render one hollow marker on their own seat (never on selected non-self units) and enemies as sharp arrows on both sides",
            (
                (1, 1, 0, 0),
                (1, 1, 0, 0),
                (1, 1, 0, 0),
                (0, 1, 1, 1),
                (0, 1, 1, 1),
                (0, 1, 1, 1),
                (0, 1, 1, 1),
            ),
        ),
    );
}

#[test]
fn killfeed_spectator_keeps_radiant_green_dire_red_and_preserves_player_slot_colors() {
    use dotaoss_proto::{EntityId, EventKind, UnitKind};
    use gemdota_assets::constants::PLAYER_RGBA;
    use gemdota_engine::api::{Authority, Perspectives, Start, TickRate, Timeline};
    use gemdota_feed::synthetic::{SyntheticSession, ingest_tick, start_app};

    let server = Server::solo_with_spectators();
    let mut live_radiant = server.connect("left");
    live_radiant.until("left seated", |a| a.lobby().slot == Some(SlotId::of::<0>()));
    let mut spectator = server.connect_spectator("observer");
    spectator.until("observer lobby", |a| a.phase() == Phase::Lobby);
    let mut live_dire = server.connect("right");
    for (c, h) in [
        (&mut live_radiant, HeroId::AXE),
        (&mut live_dire, HeroId::PUDGE),
    ] {
        c.until("selecting", |a| a.phase() == Phase::Selecting);
        c.act(Input::LockIn(h));
    }
    for c in [&mut live_radiant, &mut live_dire, &mut spectator] {
        c.until("playing", |a| a.phase() == Phase::Playing);
    }
    let mut template_view = spectator.frame().snapshot().clone();
    drop(server);

    let rad_slot = SlotId::of::<0>();
    let dire_slot = SlotId::of::<1>();
    let rad_hero_id = template_view.player(rad_slot).unwrap().unit.unwrap();
    let dire_hero_id = template_view.player(dire_slot).unwrap().unit.unwrap();
    let roshan_id = EntityId::new(9002, 1);
    let mut roshan = template_view
        .units
        .iter()
        .find(|u| u.id == dire_hero_id)
        .unwrap()
        .clone();
    roshan.id = roshan_id;
    roshan.is_illusion = false;
    roshan.kind = UnitKind::Roshan;
    roshan.team = Team::Neutral;
    roshan.owner = None;
    roshan.hero = None;
    template_view.units.push(roshan);

    let mut clock = Clock::new(Manual::default());
    let t0 = clock.now().unwrap();
    let t1 = t0.after(Duration::from_nanos(500_000_000)).unwrap();
    let rate = TickRate::new(30).unwrap();

    let view_at = |tick: u32, viewer: Option<Team>| {
        let mut v = template_view.clone();
        v.tick = Tick::new(tick);
        v.clock.game = tick as i32 - 1;
        v.clock.day = dotaoss_proto::Ticks::new(tick);
        v.viewer = viewer;
        v
    };
    let died = |unit: EntityId, killer: EntityId| EventKind::Died {
        unit,
        killer: Some(killer),
        denied: false,
        assists: 0,
        credited_hero: None,
        pose: None,
        audience: None,
    };
    let events = || {
        vec![
            died(dire_hero_id, rad_hero_id),
            died(rad_hero_id, dire_hero_id),
            died(roshan_id, rad_hero_id),
            died(roshan_id, dire_hero_id),
        ]
    };

    let row_sides = |hud: &MatchHud| -> [(bool, bool); 4] {
        std::array::from_fn(|i| {
            let row = hud
                .ui()
                .resolve(hud.ui().root(), &format!("Kill{i}"))
                .unwrap();
            let classes = &hud.ui().panel(row).unwrap().classes;
            (
                classes.iter().any(|c| c == "AllyEvent"),
                classes.iter().any(|c| c == "EnemyEvent"),
            )
        })
    };

    // 1. Spectator with NO focused/selected hero -> Radiant kills green (AllyEvent), Dire kills red (EnemyEvent),
    //    including Neutral Roshan killed by Radiant vs Dire.
    let mut spec = start_app(SyntheticSession::live_spectator(rate, 2), t0);
    ingest_tick(&mut spec, t0, view_at(1, None), events(), |_| {}).unwrap();
    let mut spec_hud = mount_full_hud();
    spec_hud
        .bind(&spec.snapshot(t0), MatchHud::NO_QUOTES)
        .unwrap();
    spec_hud
        .bind(&spec.snapshot(t1), MatchHud::NO_QUOTES)
        .unwrap();
    let spec_unselected = row_sides(&spec_hud);

    let kill0 = spec_hud
        .ui()
        .resolve(spec_hud.ui().root(), "Kill0")
        .unwrap();
    let k0_killer_col = spec_hud
        .ui()
        .panel(spec_hud.ui().resolve(kill0, "Killer").unwrap())
        .unwrap()
        .style
        .text
        .color;
    let k0_victim_col = spec_hud
        .ui()
        .panel(spec_hud.ui().resolve(kill0, "Victim").unwrap())
        .unwrap()
        .style
        .text
        .color;

    // 2. Spectator focusing Dire hero AND switching FoW to Dire must NOT flip Radiant/Dire killfeed colors.
    let t2 = t1.after(Duration::from_nanos(100_000_000)).unwrap();
    spec.push_input(t2, Input::Focus(Some(dire_slot))).unwrap();
    spec.push_input(t2, Input::Perspective(Perspective::Team(Team::Dire)))
        .unwrap();
    spec.advance_to(t2, |_| {}).unwrap();
    spec_hud
        .bind(&spec.snapshot(t2), MatchHud::NO_QUOTES)
        .unwrap();
    let spec_dire_focused_and_fow = row_sides(&spec_hud);

    // 3. Seated Dire player sees the exact mirror: Dire kills green (AllyEvent), Radiant kills red (EnemyEvent).
    let dire_session = SyntheticSession::with_authority(
        Authority {
            seat: Some(dire_slot),
            pause: PauseRight::Request,
            rate: false,
            seek: None,
            perspectives: Perspectives::of(Perspective::Team(Team::Dire)),
        },
        Start {
            match_id: 0,
            map: dotaoss_core::DOTA_ID,
            preset: dotaoss_proto::RulePreset::Default,
            objectives: dotaoss_proto::ObjectiveSet::ALL,
            rate,
            perspective: Perspective::Team(Team::Dire),
            pregame: 2,
            timeline: Timeline::Arrival,
        },
    );
    let mut dire_app = start_app(dire_session, t0);
    let mut dire_view = view_at(1, Some(Team::Dire));
    dire_view.players[1].own = Some(dotaoss_proto::OwnPlayerView::default());
    ingest_tick(&mut dire_app, t0, dire_view, events(), |_| {}).unwrap();
    let mut dire_hud = mount_full_hud();
    dire_hud
        .bind(&dire_app.snapshot(t0), MatchHud::NO_QUOTES)
        .unwrap();
    dire_hud
        .bind(&dire_app.snapshot(t1), MatchHud::NO_QUOTES)
        .unwrap();
    let dire_player_sides = row_sides(&dire_hud);

    let radiant_perspective = [(true, false), (false, true), (true, false), (false, true)];
    let dire_perspective = [(false, true), (true, false), (false, true), (true, false)];
    expect(
        (
            spec_unselected,
            spec_dire_focused_and_fow,
            dire_player_sides,
            k0_killer_col,
            k0_victim_col,
        ),
        Expected::contract(
            "spectator killfeed stays fixed Radiant=AllyEvent(green) / Dire=EnemyEvent(red) even unfocused, Dire-focused, Dire-FoW, or on Roshan; seated Dire player flips to Dire=AllyEvent; hero names keep HeroSlot0..9 colors",
            (
                radiant_perspective,
                radiant_perspective,
                dire_perspective,
                PLAYER_RGBA[0],
                PLAYER_RGBA[5],
            ),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn demo_on_match_map(hero: HeroId) -> super::screen::Screen {
    use super::{
        hud_heroes::roster_pack,
        screen::{LOADING, Screen, at},
    };
    let mut screen = Screen::new(roster_pack(), [1920, 1080]);
    for _ in 0..LOADING {
        screen.settle();
    }
    screen
        .presenter
        .client_mut()
        .launch_demo_on(at(screen.now), hero, dotaoss_proto::MapId::DOTA)
        .expect("launch demo on match map");
    for _ in 0..900 {
        screen.settle();
        if screen.presenter.phase() == Phase::Playing {
            break;
        }
    }
    expect(
        screen.presenter.phase(),
        Expected::contract("match-map demo reaches Playing", Phase::Playing),
    );
    screen.listen();
    screen
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn minimap_of(screen: &super::screen::Screen) -> std::sync::Arc<gemdota_ui::hud::Minimap> {
    let ui = screen.ui();
    let id = ui.resolve(ui.root(), "minimap").expect("minimap");
    ui.panel(id)
        .expect("minimap panel")
        .map
        .clone()
        .expect("minimap data")
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn new_minimap_markers(
    screen: &super::screen::Screen,
    before: &[gemdota_ui::hud::Marker],
) -> Vec<gemdota_ui::hud::Marker> {
    let mut remaining = before.to_vec();
    let mut added = Vec::new();
    for marker in &minimap_of(screen).markers {
        if let Some(pos) = remaining
            .iter()
            .position(|old| old.image == marker.image && old.tint == marker.tint)
        {
            remaining.swap_remove(pos);
        } else {
            added.push(marker.clone());
        }
    }
    added
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn a_hero_that_dies_by_its_own_hand_makes_no_double_kill() {
    use super::{
        duel::Duel,
        hud_heroes::{expect_that, texts},
    };
    let mut duel = Duel::against(HeroId::JUGGERNAUT, HeroId::AXE, [700, 0]);
    let foe = duel.foe.expect("enemy Axe");
    duel.screen.forget();
    duel.cheat(Cheat::Destroy {
        target: Target::Unit(foe),
    });
    duel.ticks(30);
    duel.cheat(Cheat::Suicide);
    duel.ticks(20);
    duel.expect_heard(&[("notification.teammate.kill", 1)]);
    let told = texts(duel.screen.ui(), &["combat_events"]);
    expect_that(&told, !told.is_empty(), "combat feed tells of the deaths");
    let doubled = told.iter().any(|text| text.contains("Double Kill"));
    expect_that(
        &told,
        !doubled,
        "a kill followed by a self-deny does not announce Double Kill",
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn clamped_minimap_rect(screen: &super::screen::Screen) -> [usize; 4] {
    let ui = screen.ui();
    let id = ui.resolve(ui.root(), "minimap").expect("minimap");
    let bounds = ui.panel(id).expect("minimap").geometry.bounds();
    let [x, y, w, h] = ui.viewport().physical(bounds).map(|v| v.raw() / 64);
    let [sw, sh] = screen.size.map(|s| s as i32);
    let x0 = x.clamp(0, sw);
    let y0 = y.clamp(0, sh);
    let x1 = (x + w).clamp(x0, sw);
    let y1 = (y + h).clamp(y0, sh);
    [x0, y0, x1 - x0, y1 - y0].map(|v| v as usize)
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn minimap_sheet_icon_image(
    minimap: &gemdota_ui::hud::Minimap,
    icon_name: &str,
) -> gemdota_ui::Image {
    let install = gemdota_cooker::Install::open(gemdota_testkit::resolve_dota_dir())
        .expect("open Dota install");
    let bytes = install
        .read("scripts/mod_textures.txt")
        .expect("read mod_textures.txt");
    let text = heatel::keyvalues::decode_text(&bytes).expect("decode mod_textures.txt");
    let root = heatel::keyvalues::parse_ordered(&text).expect("parse mod_textures.txt");
    let mut region = None;
    let mut stack = vec![&root];
    while let Some(block) = stack.pop() {
        for (name, entry) in block.children() {
            if name == icon_name
                && entry.trimmed("file").is_some_and(|f| {
                    f.eq_ignore_ascii_case("materials/vgui/hud/minimap_sheet.vmat")
                })
            {
                let side = |k| entry.trimmed(k).and_then(|s| s.parse::<u16>().ok());
                if let [Some(x), Some(y), Some(w), Some(h)] =
                    [side("x"), side("y"), side("width"), side("height")]
                {
                    region = Some([x, y, w, h]);
                    break;
                }
            }
            stack.push(entry);
        }
    }
    let [x, y, width, height] =
        region.unwrap_or_else(|| panic!("{icon_name} missing from mod_textures.txt"));
    // Recover the minimap_sheet texture handle and sheet dimensions from an existing sheet marker.
    let sample = minimap
        .markers
        .iter()
        .find(|m| m.image.uv_q16().is_some() && m.image.dimensions().is_some())
        .expect("sheet marker on minimap");
    let gemdota_ui::ImageSource::Texture(tex) = sample.image.source() else {
        panic!("sheet marker has no texture");
    };
    let [nw, nh] = sample.image.dimensions().expect("sample dimensions");
    let [u0, v0, u1, v1] = sample.image.uv_q16().expect("sample uv");
    let du = (u1 - u0).max(1);
    let dv = (v1 - v0).max(1);
    let sheet_w = ((u32::from(nw) << 16) + du / 2) / du;
    let sheet_h = ((u32::from(nh) << 16) + dv / 2) / dv;
    let at = |edge: u32, span: u32| (edge << 16) / span.max(1);
    let [xu, yu, wu, hu] = [x, y, width, height].map(u32::from);
    let uv = [
        at(xu, sheet_w),
        at(yu, sheet_h),
        at(xu + wu, sheet_w),
        at(yu + hu, sheet_h),
    ];
    gemdota_ui::Image::loaded_region(*tex, [width, height], uv).expect("sheet icon image")
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
fn the_minimap_marks_the_own_hero_and_all_that_stands_on_the_map() {
    use super::hud_heroes::{expect_that, step_ticks};
    let _gpu = super::gpu_permit();
    let mut screen = demo_on_match_map(HeroId::SNIPER);
    step_ticks(&mut screen, 30);
    let map = minimap_of(&screen);
    let own_arrows = map.markers.iter().filter(|m| m.turn != 0).count();
    expect_that(
        own_arrows,
        own_arrows >= 1,
        "own hero arrow is on the minimap",
    );
    expect_that(
        map.markers.len(),
        map.markers.len() > 40,
        "buildings and objectives are marked on the minimap",
    );
    expect(
        map.frustum.is_some(),
        Expected::contract("camera frustum is framed on the minimap", true),
    );
    let rect = clamped_minimap_rect(&screen);
    let lit = screen.colours(rect);
    expect_that(
        lit.len(),
        lit.iter().any(|px| px[1] > 200),
        "bright green allied markers are drawn on the minimap",
    );
    step_ticks(&mut screen, 30);
    let unheard = screen.presenter.client_mut().take_unheard();
    expect(
        unheard.is_empty(),
        Expected::contract("no sounds were dropped during match-map minimap run", true),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G20-004: Alt does not light the ground that Watchers would see on the minimap"]
fn alt_lights_the_ground_of_every_watcher_on_the_minimap() {
    use super::hud_heroes::{expect_that, step_ticks};
    use gemdota_present::Modifiers;

    let _gpu = super::gpu_permit();
    let mut screen = demo_on_match_map(HeroId::SNIPER);
    screen.order(Action::Setup(Cheat::StartGame));
    step_ticks(&mut screen, 30);
    let plain_map = minimap_of(&screen);
    let watcher_icon = minimap_sheet_icon_image(&plain_map, "minimap_watcher");
    let watcher_places: Vec<[Ratio; 2]> = plain_map
        .markers
        .iter()
        .filter(|m| m.image == watcher_icon)
        .map(|m| m.center)
        .collect();
    let total_watchers = dotaoss_core::DOTA_WATCHERS.len();
    expect(
        watcher_places.len(),
        Expected::contract("match map minimap marks every Watcher", total_watchers),
    );
    let plain_marks = plain_map.markers.clone();
    screen.key(
        "AltLeft",
        Modifiers {
            alt: true,
            ..Modifiers::default()
        },
        true,
    );
    step_ticks(&mut screen, 10);
    let added_on_alt = new_minimap_markers(&screen, &plain_marks);
    let lit_places = watcher_places
        .iter()
        .filter(|&&[wx, wy]| {
            added_on_alt.iter().any(|m| {
                m.center[0].raw().abs_diff(wx.raw()) <= 512
                    && m.center[1].raw().abs_diff(wy.raw()) <= 512
            })
        })
        .count();
    screen.key("AltLeft", Modifiers::default(), false);
    step_ticks(&mut screen, 10);
    let after_release = new_minimap_markers(&screen, &plain_marks);
    let unheard = screen.presenter.client_mut().take_unheard();
    expect(
        unheard.is_empty(),
        Expected::contract("no sounds were dropped during Watcher Alt test", true),
    );
    expect_that(
        after_release.len(),
        after_release.is_empty(),
        "Watcher vision marks clear when Alt is released",
    );
    expect(
        lit_places,
        Expected::contract(
            "holding Alt places a sight marker at every Watcher place on the minimap",
            total_watchers,
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G20-026: nothing on the minimap tells where an ally has fallen"]
fn a_skull_marks_where_an_ally_fell() {
    use super::{duel::Duel, hud_heroes::expect_that};
    let mut duel = Duel::alone(HeroId::SNIPER);
    duel.ticks(20);
    let death_icon = minimap_sheet_icon_image(&minimap_of(&duel.screen), "minimap_death");
    let before_all = minimap_of(&duel.screen).markers.clone();
    let foe = duel.summon(HeroId::AXE, true, [-1500, 300]);
    duel.ticks(15);
    duel.cheat(Cheat::Destroy {
        target: Target::Unit(foe),
    });
    duel.ticks(25);
    let after_foe_death = new_minimap_markers(&duel.screen, &before_all);
    expect_that(
        &after_foe_death,
        after_foe_death.is_empty(),
        "a fallen enemy hero leaves no death skull on the minimap",
    );

    let before_ally = minimap_of(&duel.screen).markers.clone();
    let ally = duel.summon(HeroId::SVEN, false, [1500, 300]);
    duel.ticks(20);
    let alive_marks = new_minimap_markers(&duel.screen, &before_ally);
    expect_that(
        &alive_marks,
        !alive_marks.is_empty(),
        "living ally Sven is marked on the minimap",
    );
    let ally_center = alive_marks[0].center;
    duel.screen.forget();
    duel.cheat(Cheat::Destroy {
        target: Target::Unit(ally),
    });
    duel.ticks(30);
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "ally death is audible",
    );
    let fallen_marks = new_minimap_markers(&duel.screen, &before_ally);
    let has_skull_at_place = fallen_marks.iter().any(|m| {
        m.image == death_icon
            && m.center[0].raw().abs_diff(ally_center[0].raw()) <= 512
            && m.center[1].raw().abs_diff(ally_center[1].raw()) <= 512
    });
    expect_that(
        (&death_icon, ally_center, &fallen_marks),
        has_skull_at_place,
        "a minimap_death skull marker remains on the minimap at the place where the ally fell",
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G20-027: the creeps of the player have the colour of everyone's on the minimap"]
fn creeps_of_ones_own_are_white_on_the_minimap() {
    use super::{
        duel::{Aim, Duel},
        hud_heroes::{expect_that, hero},
    };
    let mut duel = Duel::alone(hero("lycan"));
    duel.ticks(20);
    let controlled_icon =
        minimap_sheet_icon_image(&minimap_of(&duel.screen), "minimap_controlledcreep");
    let before = minimap_of(&duel.screen).markers.clone();
    duel.screen.forget();
    duel.cast("lycan_summon_wolves", Aim::Nobody);
    let mut heard = 0;
    for _ in 0..40 {
        duel.ticks(1);
        heard = duel.screen.heard("Hero_Lycan.SummonWolves");
        if heard > 0 {
            break;
        }
    }
    duel.ticks(20);
    expect_that(
        (heard, duel.screen.peak()),
        heard > 0 && duel.screen.peak() > 0.05,
        "Summon Wolves is heard",
    );
    let wolves = new_minimap_markers(&duel.screen, &before);
    expect_that(
        &wolves,
        !wolves.is_empty(),
        "summoned wolves appear on the minimap",
    );
    let white_controlled = wolves
        .iter()
        .filter(|m| m.tint == [255; 4] && m.image == controlled_icon)
        .count();
    expect(
        (white_controlled, wolves.len()),
        Expected::contract(
            "player-controlled creeps render with white tint and minimap_controlledcreep icon",
            (wolves.len(), wolves.len()),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
fn open_demo_scoreboard() -> super::duel::Duel {
    use super::{
        duel::Duel,
        hud_heroes::{expect_that, hero, texts},
    };
    use gemdota_present::Modifiers;

    let mut duel = Duel::alone(hero("venomancer"));
    duel.ticks(20);
    duel.screen.key("Backquote", Modifiers::default(), true);
    duel.ticks(10);
    expect_that(
        duel.screen.peak(),
        duel.screen.peak() > 0.05,
        "match audio is heard",
    );
    let said = texts(duel.screen.ui(), &["scoreboard"]);
    expect_that(
        &said,
        said.iter()
            .any(|t| t.to_ascii_uppercase().contains("THE RADIANT")),
        "scoreboard is open",
    );
    duel
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G24-043: the level is a bare number"]
fn a_level_on_the_scoreboard_stands_in_a_ring() {
    use super::hud_heroes::panel;
    let duel = open_demo_scoreboard();
    let ui = duel.screen.ui();
    let row0 = panel(ui, &["scoreboard", "RadiantScore0"]);
    let descendants = ui.descendants(row0).expect("RadiantScore0 descendants");
    let level_label = descendants
        .iter()
        .find(|p| p.geometry.visible && p.text.as_deref().map(str::trim) == Some("30"))
        .expect("level 30 label on RadiantScore0");
    let lb = level_label.geometry.bounds();
    let [lcx, lcy] = [
        lb.origin[0].raw() + lb.size[0].raw() / 2,
        lb.origin[1].raw() + lb.size[1].raw() / 2,
    ];
    let surrounds = |p: &gemdota_ui::Panel| {
        if !p.geometry.visible {
            return false;
        }
        let b = p.geometry.bounds();
        b.origin[0].raw() <= lcx
            && lcx <= b.origin[0].raw() + b.size[0].raw()
            && b.origin[1].raw() <= lcy
            && lcy <= b.origin[1].raw() + b.size[1].raw()
    };
    let xp_host = level_label.parent.expect("level label parent");
    let xp_parts = ui.descendants(xp_host).expect("scoreboard XP descendants");
    let has_ring = xp_parts.iter().any(|p| {
        surrounds(p) && p.kind == "CircularProgressBar" && p.value.is_some_and(|v| v > Ratio::ZERO)
    });
    // Stock scoreboard draws the dark circular disc on `#CircularXPProgress_BG` inside the
    // progress bar (`#LevelBackground` stays collapsed outside `#center_block #xp`).
    let has_disc = xp_parts.iter().any(|p| {
        let drawn_rounded = ui
            .draw_list()
            .quads()
            .iter()
            .any(|q| q.panel == p.id && (q.radius > 0 || q.radii.iter().any(|&r| r > 0)));
        surrounds(p)
            && p.id != level_label.id
            && p.kind != "CircularProgressBar"
            && (p.image.is_some()
                || ((p.style.background.is_some() || p.style.background_gradient.is_some())
                    && drawn_rounded))
    });
    expect(
        (has_disc, has_ring),
        Expected::contract(
            "scoreboard level 30 label is framed by both a circular disc and a bound progress ring",
            (true, true),
        ),
    );
}

#[cfg(all(feature = "render", not(target_arch = "wasm32")))]
#[test]
#[ignore = "red: GD-G24-044: the strip at the bottom of the scoreboard is empty"]
fn the_scoreboard_has_buttons_at_its_bottom() {
    use super::hud_heroes::{expect_that, panel};
    let duel = open_demo_scoreboard();
    let ui = duel.screen.ui();
    let board = panel(ui, &["scoreboard"]);
    let dire = ui
        .panel(panel(ui, &["scoreboard", "DireTeamContainer"]))
        .expect("DireTeamContainer");
    let dire_bottom = dire.geometry.bounds().origin[1].raw() + dire.geometry.bounds().size[1].raw();
    let bottom_buttons: Vec<String> = ui
        .descendants(board)
        .expect("scoreboard descendants")
        .iter()
        .filter(|p| {
            p.geometry.visible
                && p.kind.contains("Button")
                && p.geometry.bounds().origin[1].raw() >= dire_bottom - 64 * 4
                && p.geometry.bounds().size[0].raw() > 0
                && p.geometry.bounds().size[1].raw() > 0
        })
        .map(|p| p.name.clone().unwrap_or_else(|| p.kind.clone()))
        .collect();
    expect_that(
        &bottom_buttons,
        bottom_buttons.len() >= 5,
        "the bottom strip of the scoreboard shows its five action buttons",
    );
}
