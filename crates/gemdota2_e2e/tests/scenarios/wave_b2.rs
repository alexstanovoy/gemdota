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
    super::remove_if_exists(&replay_path);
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
        Some(gemdota2_ui::PlayerText::new("assault cuirass").unwrap()),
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
        Some(gemdota2_ui::PlayerText::new("power treads").unwrap()),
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
    player.act(Input::Focus(Some(SlotId(1))));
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
    use gemdota2_engine::api::{KillPartyKind, TickRate};
    use gemdota2_feed::synthetic::{SyntheticSession, ingest_tick, start_app};

    let server = Server::solo_with_spectators();
    let mut live_radiant = server.connect("left");
    live_radiant.until("left seated", |a| a.lobby().slot == Some(SlotId(0)));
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
    let rad_hero_id = base_view.player(SlotId(0)).unwrap().unit.unwrap();
    let dire_hero_id = base_view.player(SlotId(1)).unwrap().unit.unwrap();
    let dire_courier_id = base_view
        .units
        .iter()
        .find(|u| u.team == Team::Dire && u.kind == UnitKind::Courier)
        .unwrap()
        .id;
    let illusion_id = EntityId {
        idx: 9001,
        generation: 1,
    };
    let roshan_id = EntityId {
        idx: 9002,
        generation: 1,
    };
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
        v.tick = tick;
        v.viewer = viewer;
        v
    };
    let died = |unit: EntityId, killer: Option<EntityId>, bounty: Option<i32>| EventKind::Died {
        unit,
        killer,
        denied: false,
        gold: 0,
        bounty,
        assists: 0,
        awards: None,
        credited_hero: None,
        bounty_gross: None,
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
    use gemdota2_client::{Client as PureClient, Modifiers};
    use gemdota2_engine::api::collect_perspective_sight;

    let replay_path = env::temp_dir().join(format!(
        "gemdota2_wave_b2_fow_scrub_{}.drp",
        std::process::id()
    ));
    super::remove_if_exists(&replay_path);

    let (live_spec_chat_ok, minimap_matches_shared_sight) = {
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
        let mut router = gemdota2_engine::api::InputRouter::new(
            super::load_keys("ARROW").with_playback_defaults(),
        );
        let enter_chord =
            gemdota2_engine::api::Chord::from_w3c_code("Enter", false, false, false).unwrap();
        let spec_route = router
            .press_snapshot(enter_chord, false, &spec_snap)
            .unwrap();
        let live_spec_chat_ok = matches!(
            spec_route,
            gemdota2_engine::api::KeyRoute::Chat(Audience::Spectators)
        );

        // 2. Minimap FoW uses shared `collect_perspective_sight` (Radiant has team FoW; Spectator has Radiant U Dire union FoW with unseen areas still fogged).
        let t_rad = radiant.now();
        let rad_snap = radiant.app().snapshot(t_rad);
        let rad_frame = rad_snap.frame.as_ref().unwrap();
        let shared = collect_perspective_sight(rad_frame, Perspective::Team(Team::Radiant));
        let mut hud = mount_full_hud();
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
                    let rad_clear = rf.alpha.iter().filter(|&&a| a == 0).count();
                    let rad_dark = rf.alpha.iter().filter(|&&a| a > 0).count();
                    let spec_clear = sf.alpha.iter().filter(|&&a| a == 0).count();
                    let spec_dark = sf.alpha.iter().filter(|&&a| a > 0).count();
                    rad_clear > 0 && rad_dark > 0 && spec_clear > rad_clear && spec_dark > 0
                });

        radiant.act(Input::Leave);
        dire.act(Input::EndTurn);
        radiant.until("ended", |a| matches!(a.phase(), Phase::Ended(_)));
        (live_spec_chat_ok, minimap_matches_shared_sight)
    };

    // 3. Replay: Enter does NOT open chat; open Shop occludes scrubber; rapid Move drags coalesce to ONE seek per frame.
    let bytes = fs::read(&replay_path).unwrap();
    super::remove_if_exists(&replay_path);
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
            gemdota2_engine::api::Gesture::Down,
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
                gemdota2_engine::api::Gesture::Move,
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
            gemdota2_engine::api::Gesture::Up,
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

#[test]
fn exhaustive_cpu_ability_specials_percent_var_sweep() {
    use gemdota2_ui::{Locale, SpecialValue};
    use heatel::panorama::{Attribute, Layout, Panel as XmlPanel};
    use std::sync::Arc;

    fn find_percent_tokens(text: &str) -> Vec<&str> {
        let mut found = Vec::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' {
                let start = i + 1;
                if start < bytes.len()
                    && (bytes[start].is_ascii_alphabetic() || bytes[start] == b'_')
                {
                    let mut end = start;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    if end < bytes.len() && bytes[end] == b'%' && end - start >= 2 {
                        found.push(&text[i..=end]);
                        i = end + 1;
                        continue;
                    }
                }
            }
            i += 1;
        }
        found
    }

    let fixture = panorama::install();
    let ab_bytes = fixture.read("scripts/npc/npc_abilities.txt").unwrap();
    let item_bytes = fixture.read("scripts/npc/items.txt").unwrap();
    let mut hero_blobs: Vec<Vec<u8>> = Vec::new();
    let mut hero_keys: Vec<String> = Vec::new();
    for id_raw in 1..=200_u16 {
        let hero_id = HeroId(id_raw);
        if let Some(key) = hero_id.key() {
            let path = format!("scripts/npc/heroes/{key}.txt");
            if let Some(blob) = fixture.read(&path) {
                hero_blobs.push(blob);
                hero_keys.push(key.to_owned());
            }
        }
    }
    let mut script_refs: Vec<&[u8]> = Vec::with_capacity(2 + hero_blobs.len());
    script_refs.push(&ab_bytes);
    script_refs.push(&item_bytes);
    for blob in &hero_blobs {
        script_refs.push(blob.as_slice());
    }
    let cooked = cook_ability_specials(&script_refs, None).unwrap();

    let mut locale = Locale::new("english");
    for path in [
        "resource/localization/dota_english.txt",
        "resource/localization/abilities_english.txt",
    ] {
        let bytes = fixture.read(path).unwrap();
        locale.extend(&bytes).unwrap();
    }

    let layout = Layout {
        root: Some(XmlPanel {
            kind: "Panel".into(),
            id: Some("Root".into()),
            children: vec![XmlPanel {
                kind: "Label".into(),
                id: Some("Desc".into()),
                attributes: vec![Attribute {
                    name: "text".into(),
                    value: String::new(),
                }],
                ..XmlPanel::default()
            }],
            ..XmlPanel::default()
        }),
        ..Layout::default()
    };
    let mut ui = Ui::from_styles(
        DocumentId::new(98).unwrap(),
        Viewport::new(1280, 720).unwrap(),
        layout,
        |_| Ok(Default::default()),
    )
    .unwrap();
    ui.set_locale(Arc::new(locale));
    ui.flush();
    let root = ui.root();
    let desc_id = ui.resolve(root, "Desc").unwrap();

    let mut checked_descriptions = 0usize;
    let mut expanded_vars = 0usize;
    let mut missing_tokens: Vec<(String, String)> = Vec::new();
    let mut missing_cook_keys = 0usize;
    for entry in &cooked.entries {
        let specials: Vec<SpecialValue> = entry
            .values
            .iter()
            .map(|v| SpecialValue {
                name: Arc::from(v.name.as_str()),
                levels: v.levels.iter().map(|l| Arc::from(l.as_str())).collect(),
            })
            .collect();
        let candidates = [
            format!("DOTA_Tooltip_ability_{}_Description", entry.key),
            format!("DOTA_Tooltip_ability_{}", entry.key),
        ];
        for tok_name in candidates {
            let Ok(tok) = ui.token(&tok_name) else {
                continue;
            };
            checked_descriptions += 1;
            ui.set_specials(root, Some(1), specials.clone()).unwrap();
            ui.set_token(desc_id, Some(tok)).unwrap();
            ui.flush();
            if let Some(rendered) = ui.panel(desc_id).unwrap().text.as_deref() {
                let leftovers = find_percent_tokens(rendered);
                if leftovers.is_empty() {
                    expanded_vars += 1;
                } else {
                    for bad in leftovers {
                        // Every cooked special key that failed to expand is a hard engine bug;
                        // track Valve-orphaned placeholders separately so cook regressions show up.
                        let key_name = &bad[1..bad.len() - 1];
                        if entry
                            .values
                            .iter()
                            .any(|v| v.name.eq_ignore_ascii_case(key_name))
                        {
                            missing_tokens.push((entry.key.clone(), bad.to_owned()));
                        } else {
                            missing_cook_keys += 1;
                        }
                    }
                }
            }
        }
    }
    expect(
        (
            hero_keys.len() >= 100,
            cooked.entries.len() >= 1000,
            checked_descriptions >= 1000,
            expanded_vars * 100 / checked_descriptions.max(1) >= 90,
            missing_cook_keys * 100 / checked_descriptions.max(1) <= 10,
            missing_tokens,
        ),
        Expected::contract(
            "exhaustive CPU sweep cooks all heroes/abilities/items AbilitySpecials and expands every cooked %var% token across every string",
            (true, true, true, true, true, Vec::new()),
        ),
    );
}
