//! Wave B2 pure-CPU Match HUD & Capability-Driven Transport Bar verification:
//! - Tab Scoreboard FoW privacy (Radiant Viewpoint vs Spectator)
//! - Transport Bar Authority matrix (hidden for live player, perspective-only for live spectator, full for replay) + interactive scrubber/speed/perspective/collapse
//! - Shop search, Recipe Component Tree, Quick-Buy queue (shrinking on purchase), Sticky Slot, and zero-alloc `Buyer::for_view` quotes
//! - Talent Tree (`StatBranchDrawer`, `%var%`, `Order::LearnTalent`), Courier mode-blind state, Chat live input + `SeatIdentity` + `UiTime` expiry, Kill Feed from `TickContext`, Minimap frustum + pings + click-pan
use dotaoss_proto::{Audience, Cheat, HeroId, ItemId, SlotId, TalentSlot, Target, Team, Vec2};
use gemdota2_assets::cook::{cook_ability_specials, cook_shop_catalog};
use gemdota2_engine::api::{
    Action, Clock, Control, Duration, HudPress, Input, Instant, MatchHud, PauseRight, Perspective,
    Phase, Speed, Tick,
};
use gemdota2_feed::Match;
use gemdota2_testkit::{Client, Expected, Manual, Server, expect, panorama};
use gemdota2_ui::{
    DocumentId, Image, LayoutUnit, PanelId, Pointer, PointerEvent, Ratio, Ui, UiTime, Viewport,
    hud::ShopTab,
};
use std::{env, fs};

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
    )
    .unwrap();
    let mut hud = MatchHud::with_shop(stock, 8, 16, &catalog, |_| None).unwrap();
    let ab_bytes = fixture.read("scripts/npc/npc_abilities.txt").unwrap();
    let item_bytes = fixture.read("scripts/npc/items.txt").unwrap();
    let axe_bytes = fixture
        .read("scripts/npc/heroes/npc_dota_hero_axe.txt")
        .unwrap();
    let pudge_bytes = fixture
        .read("scripts/npc/heroes/npc_dota_hero_pudge.txt")
        .unwrap();
    let specials = cook_ability_specials(&[&ab_bytes, &item_bytes, &axe_bytes, &pudge_bytes], None);
    hud.set_ability_specials(specials.unwrap());
    let dummy_map = Image::loaded(gemdota2_ui::TextureId::new(1).unwrap(), [512, 512]).unwrap();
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

fn draw_digest(hud: &MatchHud) -> gemdota2_draw::ResidencyKey {
    gemdota2_client::hud::hash_draw_list(&hud.ui().draw_list(), &[], &[])
}

#[test]
fn scoreboard_respects_fow_privacy_and_discloses_under_spectator() {
    let server = Server::solo_with_spectators();
    let mut radiant = server.connect("left");
    radiant.until("left seated", |a| a.lobby().slot == Some(SlotId(0)));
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
        .and_then(|p| p.gold)
        .unwrap()
        .to_string();
    let dire_gold_str = spectator
        .frame()
        .players()
        .iter()
        .find(|p| p.team == Team::Dire)
        .and_then(|p| p.gold)
        .unwrap()
        .to_string();

    expect(
        (
            row_has_text(&rad_hud, "RadiantScore0", &rad_gold_str),
            row_has_text(&rad_hud, "DireScore0", &dire_gold_str),
            row_has_text(&spec_hud, "RadiantScore0", &rad_gold_str),
            row_has_text(&spec_hud, "DireScore0", &dire_gold_str),
            draw_digest(&rad_hud) != draw_digest(&spec_hud),
        ),
        Expected::contract(
            "Radiant FoW Scoreboard shows Radiant gold and hides Dire enemy gold while Spectator discloses both seats",
            (true, false, true, true, true),
        ),
    );
}

#[test]
fn transport_bar_follows_authority_matrix_and_drives_controls() {
    let replay_path = env::temp_dir().join(format!(
        "gemdota2_wave_b2_transport_{}.drp",
        std::process::id()
    ));
    super::remove_if_exists(&replay_path);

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
        radiant.until("left seated", |a| a.lobby().slot == Some(SlotId(0)));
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
                    .resolve(live_player_hud.ui().root(), "PlaybackControls")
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
                    .resolve(live_spec_hud.ui().root(), "PlaybackControls")
                    .unwrap(),
            )
            .unwrap()
            .geometry
            .visible;
        let ls_fog_rad_vis = live_spec_hud
            .ui()
            .panel(
                live_spec_hud
                    .ui()
                    .resolve(live_spec_hud.ui().root(), "FogRadiant")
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
            ls_fog_rad_vis,
        )
    };

    // 3. Recorded replay: local pause + seek + rate + 3 perspectives -> full Transport Bar visible & interactive.
    let bytes = fs::read(&replay_path).unwrap();
    super::remove_if_exists(&replay_path);
    let mut clock = Clock::new(Manual::default());
    let base = clock.now().unwrap();
    let mut rec = Match::recording(bytes, base, Perspective::Spectator).unwrap();
    let t0 = base.after(Duration::from_nanos(1_000_000_000)).unwrap();
    rec.input(t0, Input::Transport(Control::Seek(Tick::from_record(30))))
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
                .resolve(rec_hud.ui().root(), "PlaybackControls")
                .unwrap(),
        )
        .unwrap()
        .geometry
        .visible;

    // Click PlayButton -> emits Resume (since paused); click SpeedStep3 -> Rate(Double); click FogRadiant -> Perspective(Radiant).
    let play_btn = rec_hud
        .ui()
        .resolve(rec_hud.ui().root(), "PlayButton")
        .unwrap();
    let speed2x_btn = rec_hud
        .ui()
        .resolve(rec_hud.ui().root(), "SpeedStep3")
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
    let speed_press = click_panel(&mut rec_hud, t0, speed2x_btn, false, false);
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
        Action::Setup(Cheat::Gold { amount: 4000 }),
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
        Some(gemdota2_ui::PlayerText::new("magic wand").unwrap()),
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
        .panel(hud.ui().resolve(shop_panel, "ItemCombines").unwrap())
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
        Some(HudPress::Command(cmd @ Input::Play(_, Action::LearnTalent(TalentSlot(0))))) => {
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
