//! Concrete testcase staging ground over real build-7029 cooked packs and `.drp` replays.
//!
//! ZERO rendered images or hashes are blessed as goldens here: every testcase checks
//! structural invariants, scene/UI/GPU/camera contracts, FoW/day-night physical properties,
//! same-backend repeat determinism, and Native-vs-Web parity.
use super::{
    CameraTarget, CaptureBatching, CapturePerspective, CaptureScene, FrameCapture, FrameSpec,
    KeyStep, PanelSnapshot, PointerGesture, PointerStep, luma_rgb, mean_rgb_center,
};
use dotaoss_proto::{AbilitySlot, Cheat, HeroId, ItemId, Target, Team, UnitKind, Vec2};
use gemdota_engine::api::{Action, Input, Phase};
use gemdota_scratch::Scratch;
use std::{fs, path::Path, sync::OnceLock};

pub const DEFAULT_VIEWPORT: [u32; 2] = [1280, 720];
pub const MID_CENTER: i32 = 9216;
/// One page of the menu goes before the next one comes. Half a second later it is all there.
const PAGE_SETTLE_NS: u64 = 500_000_000;
pub const TOOLTIP_SETTLE_NS: u64 = 500_000_000;
/// `150ms` Panorama hover-delay + `87.5ms` (midpoint of `tooltip_base.vcss_c` `0.175s` opacity transition).
pub const TOOLTIP_MID_FADE_NS: u64 = 237_500_000;

#[derive(Clone, Copy, Debug)]
pub struct TestCase {
    pub id: &'static str,
    pub description: &'static str,
    build: fn(&Path, &Path) -> FrameSpec,
    verify: fn(&FrameCapture) -> Vec<String>,
}

impl TestCase {
    #[must_use]
    pub fn build_spec(&self, replay_path: &Path, pack_dir: &Path) -> FrameSpec {
        (self.build)(replay_path, pack_dir)
    }

    /// Return an empty list if all structural & contract invariants pass.
    #[must_use]
    pub fn verify(&self, capture: &FrameCapture) -> Vec<String> {
        let mut errs = (self.verify)(capture);
        if capture.ui.clamped_frames != 0 {
            errs.push(format!(
                "expected clamped_frames == 0, got {}",
                capture.ui.clamped_frames
            ));
        }
        if capture.ui.complex_clip_fallbacks != 0 {
            errs.push(format!(
                "expected complex_clip_fallbacks == 0, got {} (complex_clips={})",
                capture.ui.complex_clip_fallbacks, capture.ui.complex_clips
            ));
        }
        verify_aspect_preserving_images(capture, &mut errs);
        errs
    }
}

/// Generic structural invariant across EVERY UI surface (HUD, Dashboard, Settings, Hero Pick):
/// every visible panel using `background-size: cover/contain` or aspect-preserving `<Image>`
/// must have resolved `image_dimensions` and compute non-stretched aspect-preserving UVs / quads
/// whenever source aspect differs from box aspect.
fn verify_aspect_preserving_images(capture: &FrameCapture, errs: &mut Vec<String>) {
    const FULL_UV: [u32; 4] = [0, 0, 65_536, 65_536];
    for p in &capture.ui.panels {
        let Some(fit) = p.image_fit.as_deref() else {
            continue;
        };
        if !p.visible || p.opacity_q16 <= 0 {
            continue;
        }
        let Some([qw, qh]) = p.image_quad_size_q6 else {
            continue;
        };
        if qw <= 0 || qh <= 0 {
            continue;
        }
        let Some([nw, nh]) = p.image_dimensions else {
            errs.push(format!(
                "aspect-preserving panel id={:?} classes={:?} (fit={fit}) missing image_dimensions",
                p.id, p.classes
            ));
            continue;
        };
        let bw = p.rect_q6[2];
        let bh = p.rect_q6[3];
        if bw <= 0 || bh <= 0 {
            continue;
        }
        let lhs = u128::from(nw) * u128::from(bh as u64);
        let rhs = u128::from(nh) * u128::from(bw as u64);
        let aspect_differs = lhs.abs_diff(rhs) * 20 > lhs.max(rhs);
        if !aspect_differs {
            continue;
        }
        if fit == "cover" && p.image_uv_q16 == Some(FULL_UV) {
            errs.push(format!(
                "cover image panel id={:?} classes={:?} (nat={}x{}, box_q6={}x{}) stretched with full UV {:?}",
                p.id, p.classes, nw, nh, bw, bh, FULL_UV
            ));
        } else if fit == "contain" && qw == bw && qh == bh && p.image_uv_q16 == Some(FULL_UV) {
            errs.push(format!(
                "contain image panel id={:?} classes={:?} (nat={}x{}, box_q6={}x{}) stretched to full box",
                p.id, p.classes, nw, nh, bw, bh
            ));
        }
    }
}

/// Complete ordered registry of concrete capture testcases.
#[must_use]
pub fn all_cases() -> &'static [TestCase] {
    &ALL_CASES
}

/// Look up a single testcase by ID.
#[must_use]
pub fn find_case(id: &str) -> Option<&'static TestCase> {
    ALL_CASES.iter().find(|c| c.id == id)
}

static ALL_CASES: [TestCase; 47] = [
    TestCase {
        id: "hero_mid_day_spectator",
        description: "Day mid-lane Axe vs Pudge (tick 1080, Spectator): sun, asset lighting, world/shadow draws, Aghs aspect, HP/MP gradients, portrait, minimap",
        build: build_hero_mid_day_spectator,
        verify: verify_hero_mid_day_spectator,
    },
    TestCase {
        id: "map_mid_day_radiant_fow",
        description: "Day mid-lane zoomed out (tick 1080, Radiant FoW): real FoW perspective isolation, trees/water/terrain draws",
        build: build_map_mid_day_radiant_fow,
        verify: verify_map_mid_day_radiant_fow,
    },
    TestCase {
        id: "map_mid_night_spectator",
        description: "Pregame night mid river (tick 300, Spectator): night environment & lighting distinct from day",
        build: build_map_mid_night_spectator,
        verify: verify_map_mid_night_spectator,
    },
    TestCase {
        id: "hud_hover_ability_tooltip",
        description: "Hover Ability 0 (Berserker's Call): DOTATooltipAbility localized title inside viewport, zero camera drift, zero raw %var% tokens",
        build: build_hud_hover_ability_tooltip,
        verify: verify_hud_hover_ability_tooltip,
    },
    TestCase {
        id: "hud_hover_gold_tooltip",
        description: "Hover Gold/ShopButton: DOTATooltipGold reliable/buyback lines inside viewport, bottom edge-pan suppressed",
        build: build_hud_hover_gold_tooltip,
        verify: verify_hud_hover_gold_tooltip,
    },
    TestCase {
        id: "hud_hover_glyph_tooltip",
        description: "Hover Glyph button: DOTATooltipGlyph inside viewport with rules-driven cooldowns, zero camera drift",
        build: build_hud_hover_glyph_tooltip,
        verify: verify_hud_hover_glyph_tooltip,
    },
    TestCase {
        id: "hud_hover_item_tooltip",
        description: "Hover TP Scroll slot: DOTATooltipAbility (Item) with TOWN PORTAL SCROLL and cooked channel time, zero raw %var% tokens",
        build: build_hud_hover_item_tooltip,
        verify: verify_hud_hover_item_tooltip,
    },
    TestCase {
        id: "hud_hover_portrait_stats_tooltip",
        description: "Hover #stats_tooltip_region beside portrait: opens stock DOTATooltipUnitDamageArmor with Attack/Defense/Attributes and zero unexpanded vars",
        build: build_hud_hover_portrait_stats_tooltip,
        verify: verify_hud_hover_portrait_stats_tooltip,
    },
    TestCase {
        id: "hud_minimap_hero_positions",
        description: "Minimap hero icon projection (tick 60, Spectator): cooked MapFrame bounds, SW Radiant & NE Dire icons with zero half-map shift",
        build: build_hud_minimap_hero_positions,
        verify: verify_hud_minimap_hero_positions,
    },
    TestCase {
        id: "hud_tooltip_mid_fade",
        description: "Hover Ability 0 at mid-fade (150ms delay + 87.5ms fade): partially transparent .TooltipVisible transition (0 < alpha < 1)",
        build: build_hud_tooltip_mid_fade,
        verify: verify_hud_tooltip_mid_fade,
    },
    TestCase {
        id: "hud_offscreen_blur_and_scene_panel",
        description: "Offscreen separable Gaussian layer blur and live 3D <DOTAScenePanel>/<DOTAPortrait> hero portrait with clip/mask & Native-vs-Web parity",
        build: build_hud_offscreen_blur_and_scene_panel,
        verify: verify_hud_offscreen_blur_and_scene_panel,
    },
    TestCase {
        id: "hud_shop_combines_quickbuy_tooltip",
        description: "Open Shop Upgrades tab, Shift-click upgrade into Recipe Component Tree + Quick-Buy, verify Sticky Slot and hover item tooltip with zero %var% tokens",
        build: build_hud_shop_combines_quickbuy_tooltip,
        verify: verify_hud_shop_combines_quickbuy_tooltip,
    },
    TestCase {
        id: "hud_scoreboard_radiant_fow",
        description: "Tab Scoreboard under Radiant FoW: shows Radiant stats/items while strictly withholding Dire enemy private info",
        build: build_hud_scoreboard_radiant_fow,
        verify: verify_hud_scoreboard_radiant_fow,
    },
    TestCase {
        id: "hud_scoreboard_spectator",
        description: "Tab Scoreboard under Spectator: discloses both Radiant and Dire players, levels, gold, and items",
        build: build_hud_scoreboard_spectator,
        verify: verify_hud_scoreboard_spectator,
    },
    TestCase {
        id: "hud_chat_and_kill_feed",
        description: "Live Chat + Kill Feed at tick 1260: SeatIdentity names in #HudChat and #combat_events ToastManager",
        build: build_hud_chat_and_kill_feed,
        verify: verify_hud_chat_and_kill_feed,
    },
    TestCase {
        id: "hud_talent_tree_and_courier",
        description: "Open StatBranchDrawer Talent Tree (level 10 Axe, zero %var% tokens) + mode-blind Courier bar",
        build: build_hud_talent_tree_and_courier,
        verify: verify_hud_talent_tree_and_courier,
    },
    TestCase {
        id: "hud_minimap_frustum_and_ping",
        description: "Full Minimap: cooked MapFrame bounds, buildings + hero icons, camera frustum trapezoid, and Alt-click UiTime ping",
        build: build_hud_minimap_frustum_and_ping,
        verify: verify_hud_minimap_frustum_and_ping,
    },
    TestCase {
        id: "hud_transport_bar_scrub_and_perspective",
        description: "Capability-driven Panorama Transport Bar: scrubber click seeks replay tick and FogRadiant switches perspective",
        build: build_hud_transport_bar_scrub_and_perspective,
        verify: verify_hud_transport_bar_scrub_and_perspective,
    },
    TestCase {
        id: "menu_dashboard_home_play_replays",
        description: "Main Menu Dashboard: Play/Practice/Local Replays/Settings/Quit strictly enforced (zero out-of-scope tabs) with DOTAScenePanel backdrop",
        build: build_menu_dashboard_home_play_replays,
        verify: verify_menu_dashboard_home_play_replays,
    },
    TestCase {
        id: "menu_dashboard_popup_blur",
        description: "Dashboard PopupBackgroundBlur: safe Gaussian blur or sharp fallback with wash-color blend and clamped_frames == 0",
        build: build_menu_dashboard_popup_blur,
        verify: verify_menu_dashboard_popup_blur,
    },
    TestCase {
        id: "menu_settings_video_and_hotkeys",
        description: "Full stock PopupSettingsReborn Video tab with display/resolution/rendering controls and VSyncToggle",
        build: build_menu_settings_video_and_hotkeys,
        verify: verify_menu_settings_video_and_hotkeys,
    },
    TestCase {
        id: "menu_settings_options",
        description: "Full stock PopupSettingsReborn Options tab with Unit Orders, Minimap Preview, Camera, compact DOTASettingsEnum spacing, and synthesized VerticalScrollBar",
        build: build_menu_settings_options,
        verify: verify_menu_settings_options,
    },
    TestCase {
        id: "menu_settings_audio",
        description: "Full stock PopupSettingsReborn Audio tab with Volume sliders, Output devices, Voice, and Options",
        build: build_menu_settings_audio,
        verify: verify_menu_settings_section_common,
    },
    TestCase {
        id: "menu_settings_over_hud",
        description: "Full stock PopupSettingsReborn Hotkeys (with Ability Bar) composited over live playing Match HUD (ActiveSurface::ModalOverHud)",
        build: build_menu_settings_over_hud,
        verify: verify_menu_settings_over_hud,
    },
    TestCase {
        id: "menu_hero_pick_and_draft",
        description: "Hero Pick / Draft Screen: attribute hero grid, team slots, hero inspection, LockInButton, and multi-panel DOTAScenePanel preview",
        build: build_menu_hero_pick_and_draft,
        verify: verify_menu_hero_pick_and_draft,
    },
    TestCase {
        id: "hud_topbar_live_player_ult_diamond",
        description: "Team-perspective TopBar: ally green UltReady diamond visible, NO HP/MP bars under portraits, enemy ult & bars strictly hidden",
        build: build_hud_topbar_live_player_ult_diamond,
        verify: verify_hud_topbar_live_player_ult_diamond,
    },
    TestCase {
        id: "hud_topbar_alt_held_bars",
        description: "Alt-held TopBar: .AltPressed reveals allied HP/MP bars while keeping enemy bars & ult strictly hidden",
        build: build_hud_topbar_alt_held_bars,
        verify: verify_hud_topbar_alt_held_bars,
    },
    TestCase {
        id: "hud_death_allied_buyback",
        description: "Allied/local hero death HUD: .UnitDead portrait/bars, #death_panel_buyback respawn countdown & buyback cost, TopBar dead portrait + gold .BuybackReady",
        build: build_hud_death_allied_buyback,
        verify: verify_hud_death_allied_buyback,
    },
    TestCase {
        id: "hud_death_enemy_fow_safe",
        description: "Enemy hero death HUD under FoW: .UnitDead portrait & respawn timer without leaking enemy buyback, gold, or body stats",
        build: build_hud_death_enemy_fow_safe,
        verify: verify_hud_death_enemy_fow_safe,
    },
    TestCase {
        id: "hud_shop_basics_green_use_tooltip",
        description: "Shop Basics tab left-aligned #GridMainTabs + LMB/hover consumable showing green .IsItem.Consumable Use: header (item_tooltip_use_psd.vtex) and item cost",
        build: build_hud_shop_basics_green_use_tooltip,
        verify: verify_hud_shop_basics_green_use_tooltip,
    },
    TestCase {
        id: "hud_shop_neutrals_tab",
        description: "Shop Neutrals tab: Dota 7.42a neutral tiers (.NeutralTier1..4), neutral item grid, and hovered neutral item tooltip",
        build: build_hud_shop_neutrals_tab,
        verify: verify_hud_shop_neutrals_tab,
    },
    TestCase {
        id: "hud_hover_innate_tooltip",
        description: "Hover #InnateIcon: opens DOTATooltipInnate for hero innate with zero unexpanded %var% tokens",
        build: build_hud_hover_innate_tooltip,
        verify: verify_hud_hover_innate_tooltip,
    },
    TestCase {
        id: "hud_hover_aghs_tooltip",
        description: "Hover #AghsStatusScepter: opens DOTATooltipAghsStatus for Aghanim's Scepter with zero unexpanded %var% tokens",
        build: build_hud_hover_aghs_tooltip,
        verify: verify_hud_hover_aghs_tooltip,
    },
    TestCase {
        id: "hud_hover_buff_tooltip",
        description: "Hover active #buffs DOTABuff: opens DOTATooltipBuff with localized name, description, and countdown",
        build: build_hud_hover_buff_tooltip,
        verify: verify_hud_hover_buff_tooltip,
    },
    TestCase {
        id: "hud_hover_scan_tooltip",
        description: "Hover #RadarButton under Radiant perspective: opens DOTATooltipRadar with charges and recharge cooldown",
        build: build_hud_hover_scan_tooltip,
        verify: verify_hud_hover_scan_tooltip,
    },
    TestCase {
        id: "hud_hover_roshan_tooltip",
        description: "Hover #RoshanTimer: opens DOTATooltipRoshanTimer with Roshan pit location and zero unresolved tokens",
        build: build_hud_hover_roshan_tooltip,
        verify: verify_hud_hover_roshan_tooltip,
    },
    TestCase {
        id: "hud_hover_courier_tooltip",
        description: "Hover #SelectCourierButton: opens localized TextTooltip for courier selection",
        build: build_hud_hover_courier_tooltip,
        verify: verify_hud_hover_courier_tooltip,
    },
    TestCase {
        id: "hud_hover_topbar_ult_tooltip",
        description: "Hover allied TopBar #TopBarUltIndicator diamond: opens DOTATooltipAbility for hero ultimate anchored below TopBar",
        build: build_hud_hover_topbar_ult_tooltip,
        verify: verify_hud_hover_topbar_ult_tooltip,
    },
    TestCase {
        id: "hud_active_press_feedback",
        description: "Pointer Down press-and-hold on #ShopButton: deterministic :active mouse-down visual feedback",
        build: build_hud_active_press_feedback,
        verify: verify_hud_active_press_feedback,
    },
    TestCase {
        id: "hud_dropdown_fog_open",
        description: "Open HUD #FogDropDown menu: #FogDropDownDropDownMenu visible with FogBoth/FogRadiant/FogDire options",
        build: build_hud_dropdown_fog_open,
        verify: verify_hud_dropdown_fog_open,
    },
    TestCase {
        id: "menu_settings_dropdown_open",
        description: "Open Settings #DisplayModeDropDown menu: #DisplayModeDropDownDropDownMenu visible above settings modal",
        build: build_menu_settings_dropdown_open,
        verify: verify_menu_settings_dropdown_open,
    },
    TestCase {
        id: "menu_hero_pick_chat_typing_and_filter",
        description: "Hero Pick interactive chat typing draft ('gl hf' in #ChatInput) + Carry filter toggle + Support hover",
        build: build_menu_hero_pick_chat_typing_and_filter,
        verify: verify_menu_hero_pick_chat_typing_and_filter,
    },
    TestCase {
        id: "menu_dashboard_hover_and_tabs",
        description: "Main Menu interactive tab switch (LOBBIES) + hover feedback (LADDER) + seamless #TopBarRightFill",
        build: build_menu_dashboard_hover_and_tabs,
        verify: verify_menu_dashboard_hover_and_tabs,
    },
    TestCase {
        id: "menu_heroes_grid_and_filters",
        description: "Stock DOTAHeroesPage + DOTAHeroGridNew: 4 attribute categories, 128 hero cards, complexity/role/attack filters",
        build: build_menu_heroes_grid_and_filters,
        verify: verify_menu_heroes_grid_and_filters,
    },
    TestCase {
        id: "hero_gpu_animation_pose_t0",
        description: "Close-up stationary Axe + 3D portrait at T0: GPU Animator + wearable merge compute skinning active",
        build: build_hero_gpu_animation_pose_t0,
        verify: verify_hero_gpu_animation_pose,
    },
    TestCase {
        id: "hero_gpu_animation_pose_t1",
        description: "Close-up stationary Axe + 3D portrait at T0+400ms: GPU Animator + 3D portrait visibly advance pose",
        build: build_hero_gpu_animation_pose_t1,
        verify: verify_hero_gpu_animation_pose,
    },
    TestCase {
        id: "hero_spell_gpu_particles_live",
        description: "Live Axe Berserker's Call GPU particles via Evaluator + draw_evaluated with real cooked CPs",
        build: build_hero_spell_gpu_particles_live,
        verify: verify_hero_spell_gpu_particles_live,
    },
];

fn base_spec(
    id: &str,
    replay_path: &Path,
    pack_dir: &Path,
    tick: u32,
    perspective: CapturePerspective,
    camera: CameraTarget,
) -> FrameSpec {
    FrameSpec {
        id: id.to_owned(),
        scene: CaptureScene::Match,
        replay_path: Some(replay_path.to_path_buf()),
        replay_bytes: None,
        pack_dir: pack_dir.to_path_buf(),
        tick,
        play_from_tick: None,
        fraction_q16: 0,
        perspective,
        viewport: DEFAULT_VIEWPORT,
        camera,
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn build_hero_mid_day_spectator(replay: &Path, pack: &Path) -> FrameSpec {
    base_spec(
        "hero_mid_day_spectator",
        replay,
        pack,
        1080,
        CapturePerspective::Spectator,
        CameraTarget::FocusSeat(0),
    )
}

fn build_map_mid_day_radiant_fow(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "map_mid_day_radiant_fow",
        replay,
        pack,
        1080,
        CapturePerspective::Radiant,
        CameraTarget::FocusPoint([MID_CENTER - 350, MID_CENTER - 350]),
    );
    spec.zoom_steps = -3;
    spec
}

fn build_map_mid_night_spectator(replay: &Path, pack: &Path) -> FrameSpec {
    base_spec(
        "map_mid_night_spectator",
        replay,
        pack,
        300,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER - 350, MID_CENTER - 350]),
    )
}

fn build_hud_hover_ability_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_hover_ability_tooltip".to_owned();
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["abilities", "Ability0", "AbilityButton"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn build_hud_hover_gold_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_hover_gold_tooltip".to_owned();
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["quickbuy", "ShopButton"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn build_hud_hover_glyph_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_hover_glyph_tooltip".to_owned();
    spec.pointer_steps
        .push(PointerStep::hover_panel(&["glyph"], TOOLTIP_SETTLE_NS));
    spec
}

fn build_hud_hover_item_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_hover_item_tooltip".to_owned();
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["inventory_tpscroll_slot", "AbilityButton"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn build_hud_hover_portrait_stats_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_hover_portrait_stats_tooltip".to_owned();
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["stats_tooltip_region"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn build_hud_minimap_hero_positions(replay: &Path, pack: &Path) -> FrameSpec {
    base_spec(
        "hud_minimap_hero_positions",
        replay,
        pack,
        60,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    )
}

fn build_hud_tooltip_mid_fade(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_tooltip_mid_fade".to_owned();
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["abilities", "Ability0", "AbilityButton"],
        TOOLTIP_MID_FADE_NS,
    ));
    spec
}

fn build_hud_offscreen_blur_and_scene_panel(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_offscreen_blur_and_scene_panel".to_owned();
    spec
}

fn push_click(steps: &mut Vec<PointerStep>, path: &[&str], shift: bool, alt: bool, settle_ns: u64) {
    let mut down = PointerStep::panel_gesture(path, PointerGesture::Down, 0);
    down.shift = shift;
    down.alt = alt;
    let mut up = PointerStep::panel_gesture(path, PointerGesture::Up, settle_ns);
    up.shift = shift;
    up.alt = alt;
    steps.push(down);
    steps.push(up);
}

fn build_hud_shop_combines_quickbuy_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_shop_combines_quickbuy_tooltip".to_owned();
    push_click(
        &mut spec.pointer_steps,
        &["quickbuy", "ShopButton"],
        false,
        false,
        250_000_000,
    );
    push_click(
        &mut spec.pointer_steps,
        &["shop", "GridUpgradesTab"],
        false,
        false,
        250_000_000,
    );
    push_click(
        &mut spec.pointer_steps,
        &["shop", "GridUpgradesCategory", "@first:DOTAShopItem"],
        true,
        false,
        50_000_000,
    );
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["shop", "ItemCombines", "CombineSelected"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn build_hud_scoreboard_radiant_fow(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "hud_scoreboard_radiant_fow",
        replay,
        pack,
        1260,
        CapturePerspective::Radiant,
        CameraTarget::FocusSeat(0),
    );
    spec.key_steps.push(KeyStep::down("Tab", 250_000_000));
    spec
}

fn build_hud_scoreboard_spectator(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "hud_scoreboard_spectator",
        replay,
        pack,
        1260,
        CapturePerspective::Spectator,
        CameraTarget::FocusSeat(0),
    );
    spec.key_steps.push(KeyStep::down("Tab", 250_000_000));
    spec
}

fn build_hud_chat_and_kill_feed(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "hud_chat_and_kill_feed",
        replay,
        pack,
        1260,
        CapturePerspective::Spectator,
        CameraTarget::FocusSeat(0),
    );
    // Seek to tick 1205 (before the tick-1210 chat & combat kill) and play forward to 1260 so the
    // kill feed receives the kill through normal playback instead of seek re-feed.
    spec.play_from_tick = Some(1205);
    // Let `.ToastVisible` entrance transition settle past opacity 0 -> 1.
    spec.pointer_steps
        .push(PointerStep::move_pixel([640, 200], 500_000_000));
    spec
}

fn build_hud_talent_tree_and_courier(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "hud_talent_tree_and_courier",
        replay,
        pack,
        1260,
        CapturePerspective::Spectator,
        CameraTarget::FocusSeat(0),
    );
    push_click(
        &mut spec.pointer_steps,
        &["StatBranch"],
        false,
        false,
        250_000_000,
    );
    spec
}

fn build_hud_minimap_frustum_and_ping(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "hud_minimap_frustum_and_ping",
        replay,
        pack,
        1080,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    push_click(
        &mut spec.pointer_steps,
        &["minimap"],
        false,
        true,
        200_000_000,
    );
    spec
}

fn build_hud_transport_bar_scrub_and_perspective(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_transport_bar_scrub_and_perspective".to_owned();
    spec.pointer_steps.push(PointerStep::panel_gesture_at(
        &["spectator_options", "TimeScrubSlider"],
        [35, 50],
        PointerGesture::Down,
        0,
    ));
    spec.pointer_steps.push(PointerStep::panel_gesture_at(
        &["spectator_options", "TimeScrubSlider"],
        [35, 50],
        PointerGesture::Up,
        0,
    ));
    push_click(
        &mut spec.pointer_steps,
        &["spectator_options", "FogDropDown"],
        false,
        false,
        0,
    );
    push_click(
        &mut spec.pointer_steps,
        &["FogDropDownDropDownMenu", "FogRadiant"],
        false,
        false,
        200_000_000,
    );
    spec
}

/// Build a dedicated FoW probe spec focused on a specific world point and perspective.
#[must_use]
pub fn fow_probe_spec(
    id: &str,
    replay: &Path,
    pack: &Path,
    perspective: CapturePerspective,
    focus: [i32; 2],
) -> FrameSpec {
    base_spec(
        id,
        replay,
        pack,
        1080,
        perspective,
        CameraTarget::FocusPoint(focus),
    )
}

fn verify_hero_mid_day_spectator(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if !cap.meta.deterministic_render {
        errs.push("deterministic_render must be true".into());
    }
    if cap.view.light_direction[2] <= 0.8 {
        errs.push(format!(
            "expected positive upward sun light_direction.z > 0.8, got {}",
            cap.view.light_direction[2]
        ));
    }
    if cap.view.environment.is_none() {
        errs.push("expected cooked asset Environment in view".into());
    }
    if !(cap.view.fog_light > 0.0 && cap.view.fog_light < 1.0) {
        errs.push(format!(
            "expected fog_light in (0, 1), got {}",
            cap.view.fog_light
        ));
    }
    if cap.gpu.draw_count == 0
        || cap.gpu.shadow_draw_count == 0
        || cap.gpu.visible_instances == 0
        || cap.gpu.visible_triangles == 0
    {
        errs.push(format!(
            "expected non-empty world/shadow GPU draws, got draws={} shadows={} instances={} tris={}",
            cap.gpu.draw_count,
            cap.gpu.shadow_draw_count,
            cap.gpu.visible_instances,
            cap.gpu.visible_triangles
        ));
    }
    let has_axe = cap
        .world
        .units
        .iter()
        .any(|u| u.template.as_deref() == Some("npc_dota_hero_axe"));
    let has_pudge = cap
        .world
        .units
        .iter()
        .any(|u| u.template.as_deref() == Some("npc_dota_hero_pudge"));
    if !has_axe || !has_pudge {
        errs.push(format!(
            "expected Axe and Pudge in WorldView (axe={has_axe}, pudge={has_pudge})"
        ));
    }
    check_aspect(&cap.ui.panels, "AghsStatusScepter", 57, 58, &mut errs);
    check_aspect(&cap.ui.panels, "AghsStatusShard", 61, 34, &mut errs);
    if !find_panel(&cap.ui.panels, "HealthProgress_Left").is_some_and(|p| p.has_gradient_quad) {
        errs.push("expected HealthProgress_Left CSS gradient quad".into());
    }
    if !find_panel(&cap.ui.panels, "ManaProgress_Left").is_some_and(|p| p.has_gradient_quad) {
        errs.push("expected ManaProgress_Left CSS gradient quad".into());
    }
    if !find_panel(&cap.ui.panels, "portraitHUD").is_some_and(|p| p.visible && p.has_image) {
        errs.push("expected visible portraitHUD with bound image".into());
    }
    if !find_panel(&cap.ui.panels, "minimap").is_some_and(|p| p.minimap_marker_count >= 2) {
        errs.push("expected minimap with >= 2 hero markers".into());
    }
    let luma = luma_rgb(mean_rgb_center(cap));
    if luma <= 25.0 {
        errs.push(format!(
            "day center image unexpectedly dark (luma={luma:.1})"
        ));
    }
    errs
}

fn verify_map_mid_day_radiant_fow(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.meta.perspective != CapturePerspective::Radiant {
        errs.push(format!(
            "expected Radiant perspective, got {:?}",
            cap.meta.perspective
        ));
    }
    if cap.world.viewer.as_deref() != Some("Radiant") {
        errs.push(format!(
            "expected WorldView viewer Radiant, got {:?}",
            cap.world.viewer
        ));
    }
    if cap.camera.distance <= 1200.0 {
        errs.push(format!(
            "expected zoomed-out camera distance > 1200, got {}",
            cap.camera.distance
        ));
    }
    if cap.gpu.visible_instances < 50 || cap.gpu.visible_triangles < 1000 {
        errs.push(format!(
            "expected rich terrain/tree/water draws, got instances={} tris={}",
            cap.gpu.visible_instances, cap.gpu.visible_triangles
        ));
    }
    if cap.view.environment.is_none() {
        errs.push("expected cooked Environment in Radiant FoW capture".into());
    }
    errs
}

fn verify_map_mid_night_spectator(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.meta.game_micros >= 0 {
        errs.push(format!(
            "expected negative pregame night game_micros at tick 300, got {}",
            cap.meta.game_micros
        ));
    }
    if cap.view.environment.is_none() {
        errs.push("expected cooked night Environment".into());
    }
    let luma = luma_rgb(mean_rgb_center(cap));
    if luma <= 5.0 {
        errs.push(format!("night image completely black (luma={luma:.1})"));
    }
    errs
}

fn verify_hud_hover_ability_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipAbility", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        if tip.opacity_q16 != 65536 {
            errs.push(format!(
                "expected settled ability tooltip opacity 65536, got {}",
                tip.opacity_q16
            ));
        }
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
        let joined = tip.body_texts.join(" ").to_ascii_uppercase();
        if !joined.contains("BERSERKER") {
            errs.push(format!(
                "expected ability tooltip text to mention Berserker's Call, got {:?}",
                tip.body_texts
            ));
        }
    }
    errs
}

fn verify_hud_hover_gold_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipGold", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        if tip.opacity_q16 != 65536 {
            errs.push(format!(
                "expected settled gold tooltip opacity 65536, got {}",
                tip.opacity_q16
            ));
        }
        let joined = tip.body_texts.join(" ").to_ascii_uppercase();
        if !joined.contains("RELIABLE") && !joined.contains("GOLD") && !joined.contains("BUYBACK") {
            errs.push(format!(
                "expected gold tooltip text to contain gold/buyback info, got {:?}",
                tip.body_texts
            ));
        }
    }
    errs
}

fn verify_hud_hover_portrait_stats_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let by_slot = panel_slot_map(&cap.ui.panels);
    verify_tooltip_common(cap, "DOTATooltipUnitDamageArmor", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        if tip.opacity_q16 != 65536 {
            errs.push(format!(
                "expected settled unit damage/armor tooltip opacity 65536, got {}",
                tip.opacity_q16
            ));
        }
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
        for text in &tip.body_texts {
            if text.contains("{s:") || text.contains("{d:") {
                errs.push(format!(
                    "unexpanded dialog variable in DOTATooltipUnitDamageArmor: {text:?}"
                ));
            }
        }
        let joined = tip.body_texts.join(" ").to_ascii_uppercase();
        for required in ["ATTACK", "DEFENSE", "ARMOR", "DAMAGE"] {
            if !joined.contains(required) {
                errs.push(format!(
                    "expected DOTATooltipUnitDamageArmor text to contain {required:?}, got {:?}",
                    tip.body_texts
                ));
            }
        }
    }
    verify_innate_and_hotkeys(cap, &by_slot, &mut errs);
    errs
}

fn verify_hud_hover_glyph_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipGlyph", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        if tip.opacity_q16 != 65536 {
            errs.push(format!(
                "expected settled glyph tooltip opacity 65536, got {}",
                tip.opacity_q16
            ));
        }
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
        let joined = tip.body_texts.join(" ");
        if !joined.contains('7') || !joined.contains('6') {
            errs.push(format!(
                "expected Glyph tooltip to include rules-driven duration/cooldown (7s / 6m), got {:?}",
                tip.body_texts
            ));
        }
    }
    errs
}

fn verify_hud_hover_item_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipAbility", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        if tip.opacity_q16 != 65536 {
            errs.push(format!(
                "expected settled item tooltip opacity 65536, got {}",
                tip.opacity_q16
            ));
        }
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
        let joined = tip.body_texts.join(" ");
        if !joined.to_ascii_uppercase().contains("TOWN PORTAL SCROLL") {
            errs.push(format!(
                "expected TP scroll tooltip text to contain TOWN PORTAL SCROLL, got {:?}",
                tip.body_texts
            ));
        }
        if !joined.contains('3') {
            errs.push(format!(
                "expected TP scroll tooltip to expand %tooltip_channel_time% to 3, got {:?}",
                tip.body_texts
            ));
        }
    }
    errs
}

fn verify_hud_tooltip_mid_fade(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipAbility", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        if !(tip.opacity_q16 > 0 && tip.opacity_q16 < 65536) {
            errs.push(format!(
                "expected mid-fade tooltip opacity strictly in (0, 65536), got {}",
                tip.opacity_q16
            ));
        }
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
    }
    errs
}

/// How far the portrait of Shadow Fiend is from that of build 7029, on average over the colours of 3 by
/// 4 parts of it, clear of the numbers of the HUD.
fn apart_from_filmed_shadow_fiend(cap: &FrameCapture, [left, top, right, bottom]: [u32; 4]) -> f32 {
    const FILMED: [[i32; 3]; 12] = [
        [88, 16, 4],
        [105, 25, 12],
        [82, 15, 6],
        [68, 10, 4],
        [56, 18, 14],
        [46, 14, 11],
        [14, 7, 8],
        [55, 14, 15],
        [45, 13, 14],
        [15, 6, 6],
        [43, 5, 6],
        [39, 6, 7],
    ];
    let [width, height] = [(right - left) * 65 / 100, (bottom - top) * 80 / 100];
    let mean = |part: u32, channel: usize| {
        let [column, row] = [part % 3, part / 3];
        let [x0, x1] = [column, column + 1].map(|at| left + width * at / 3);
        let [y0, y1] = [row, row + 1].map(|at| top + height * at / 4);
        let pixels = (y0..y1).flat_map(|y| (x0..x1).map(move |x| [x, y]));
        let sum: f32 = pixels
            .clone()
            .map(|[x, y]| f32::from(rgb_at(cap, x as i32, y as i32)[channel]))
            .sum();
        sum / pixels.count().max(1) as f32
    };
    let apart = (0..).zip(FILMED).flat_map(|(part, filmed)| {
        let own = [0, 1, 2].map(|channel| mean(part, channel));
        [0, 1, 2].map(|channel| (own[channel] - filmed[channel] as f32).abs())
    });
    apart.sum::<f32>() / 36.0
}

/// Sample average `(r, g, b)` and dark-pixel ratio (`r + g + b < 45`) across the left-center
/// interior (`x in [10%..65%]`, avoiding the right-side stats overlay) of `#portraitHUD`
/// between normalized vertical percentages `y0_pct..y1_pct`.
fn portrait_hud_band_stats(
    cap: &FrameCapture,
    rect: [u32; 4],
    y0_pct: u32,
    y1_pct: u32,
) -> (f32, f32, f32, f32) {
    let vw = cap.image.width as usize;
    let rw = rect[2].saturating_sub(rect[0]);
    let rh = rect[3].saturating_sub(rect[1]);
    let x0 = rect[0] + (rw * 10) / 100;
    let x1 = (rect[0] + (rw * 65) / 100).min(rect[2]).max(x0 + 1);
    let y0 = rect[1] + (rh * y0_pct) / 100;
    let y1 = (rect[1] + (rh * y1_pct) / 100).min(rect[3]).max(y0 + 1);
    let mut sum_r = 0u64;
    let mut sum_g = 0u64;
    let mut sum_b = 0u64;
    let mut dark = 0u64;
    let mut count = 0u64;
    for y in y0..y1 {
        for x in x0..x1 {
            let off = (y as usize * vw + x as usize) * 4;
            let r = u64::from(cap.rgba8[off]);
            let g = u64::from(cap.rgba8[off + 1]);
            let b = u64::from(cap.rgba8[off + 2]);
            sum_r += r;
            sum_g += g;
            sum_b += b;
            if r + g + b < 45 {
                dark += 1;
            }
            count += 1;
        }
    }
    let n = count.max(1) as f32;
    (
        sum_r as f32 / n,
        sum_g as f32 / n,
        sum_b as f32 / n,
        dark as f32 / n,
    )
}

fn verify_hud_offscreen_blur_and_scene_panel(cap: &FrameCapture) -> Vec<String> {
    let mut errs = verify_hero_mid_day_spectator(cap);
    if !cap.ui.offscreen_blur {
        errs.push("expected offscreen separable Gaussian blur pass to be active".into());
    }
    if !cap.ui.offscreen_scene_panel {
        errs.push("expected offscreen 3D <DOTAScenePanel>/<DOTAPortrait> pass to be active".into());
    }
    if let Some(portrait) = find_panel(&cap.ui.panels, "portraitHUD") {
        if let Some(rect) = clipped_panel_px(portrait, cap.meta.viewport) {
            let (mean_luma, std_luma, non_black) = region_pixel_stats(cap, rect);
            if non_black == 0 || mean_luma < 8.0 || std_luma < 8.0 {
                errs.push(format!(
                    "expected non-blank shaded 3D hero portrait inside portraitHUD {rect:?}, got mean_luma={mean_luma:.2} std_luma={std_luma:.2} non_black={non_black}"
                ));
            }
            // Pin unclipped HUD `<DOTAPortrait>` framing (clamped 4:3 Hor+ keeps 1:1 HUD portrait
            // at authored `PortraitFOV`): Axe's head sits below the bright fiery top headroom band
            // (`2%..6%` of clipped portrait interior), whereas a 1.32x over-zoom pushes his crimson
            // forehead into it (~35, ~27 vs ~78, ~61 fixed).
            let (_avg_r, avg_g, avg_b, _) = portrait_hud_band_stats(cap, rect, 2, 6);
            if avg_g < 55.0 || avg_b < 45.0 {
                errs.push(format!(
                    "Axe HUD portraitHUD top headroom clipped (over-zoomed?): band 2%..6% avg_g={avg_g:.1} avg_b={avg_b:.1} (expected >= 55.0 / >= 45.0)"
                ));
            }
        } else {
            errs.push("portraitHUD clipped rect is empty".into());
        }
    } else {
        errs.push("missing visible portraitHUD panel".into());
    }
    if cap.ui.blur_regions.is_empty() {
        errs.push("expected at least one packed per-panel layer blur region".into());
    }
    for (i, region) in cap.ui.blur_regions.iter().enumerate() {
        if region.quad_count == 0
            || region.atlas_rect[2] == 0
            || region.atlas_rect[3] == 0
            || region.sigma_milli == 0
        {
            errs.push(format!("invalid per-panel blur region {i}: {region:?}"));
        }
        // Disjoint atlas rects prevent cross-panel blur bleed.
        let [ax0, ay0, aw, ah] = region.atlas_rect;
        let (ax1, ay1) = (ax0 + aw, ay0 + ah);
        for other in &cap.ui.blur_regions[i + 1..] {
            let [bx0, by0, bw, bh] = other.atlas_rect;
            let (bx1, by1) = (bx0 + bw, by0 + bh);
            if ax0 < bx1 && bx0 < ax1 && ay0 < by1 && by0 < ay1 {
                errs.push(format!(
                    "overlapping blur atlas regions {:?} and {:?}",
                    region.atlas_rect, other.atlas_rect
                ));
            }
        }
    }
    if let Some(xp_blur) = cap
        .ui
        .blur_regions
        .iter()
        .find(|r| r.panel_id == "CircularXPProgressBlur")
    {
        if xp_blur.quad_count == 0 || xp_blur.sigma_milli < 2000 {
            errs.push(format!(
                "expected CircularXPProgressBlur layer to blur its own ring quads with positive sigma, got {xp_blur:?}"
            ));
        }
        if let Some(panel) = find_panel(&cap.ui.panels, "CircularXPProgressBlur")
            && let Some(rect) = clipped_panel_px(panel, cap.meta.viewport)
        {
            let (mean_luma, _std_luma, non_black) = region_pixel_stats(cap, rect);
            if non_black == 0 || mean_luma < 4.0 {
                errs.push(format!(
                    "expected visible blurred ring pixels inside CircularXPProgressBlur {rect:?}, got mean_luma={mean_luma:.2} non_black={non_black}"
                ));
            }
        }
    } else {
        errs.push(format!(
            "expected CircularXPProgressBlur in per-panel blur_regions, got {:?}",
            cap.ui.blur_regions
        ));
    }
    errs
}

fn verify_hud_shop_combines_quickbuy_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    for id in [
        "shop",
        "ItemCombines",
        "CombineSelected",
        "CombinePart0",
        "QuickBuySlot0",
        "StickySlot",
    ] {
        if find_panel(&cap.ui.panels, id).is_none() {
            errs.push(format!("expected visible shop panel {id:?}"));
        }
    }
    let visible_item_images = cap
        .ui
        .panels
        .iter()
        .filter(|p| {
            p.visible && p.id == "ItemImage" && p.has_image && p.image_quad_size_q6.is_some()
        })
        .count();
    if visible_item_images < 20 {
        errs.push(format!(
            "expected visible shop/combines/quickbuy ItemImage quads (>=20), got {visible_item_images}"
        ));
    }

    // Upgrades tab (.ShopLarge): >= 6 visible #ShopItemsHeader labels and category blocks >= 190 design px.
    let by_slot = panel_slot_map(&cap.ui.panels);
    if let Some(upgrades) = find_panel(&cap.ui.panels, "GridUpgradeItems") {
        let headers = cap
            .ui
            .panels
            .iter()
            .filter(|p| {
                p.visible
                    && p.id == "ShopItemsHeader"
                    && p.text.as_deref().is_some_and(|t| !t.trim().is_empty())
                    && is_descendant_of(p, upgrades.slot, &by_slot)
            })
            .count();
        if headers < 6 {
            errs.push(format!(
                "expected >= 6 visible #ShopItemsHeader labels in #GridUpgradeItems, got {headers}"
            ));
        }
        let blocks: Vec<_> = cap
            .ui
            .panels
            .iter()
            .filter(|p| {
                p.visible
                    && p.classes.iter().any(|c| c == "ShopItemRowContainer")
                    && is_descendant_of(p, upgrades.slot, &by_slot)
            })
            .collect();
        if blocks.len() < 6 {
            errs.push(format!(
                "expected >= 6 visible .ShopItemRowContainer blocks in #GridUpgradeItems, got {}",
                blocks.len()
            ));
        }
        let vh = i64::from(cap.meta.viewport[1].max(1));
        for (idx, block) in blocks.iter().enumerate() {
            let design_w = i64::from(block.rect_q6[2]) * 1080 / (64 * vh);
            if design_w < 190 {
                errs.push(format!(
                    "expected Upgrades category block {idx} design width >= 190px, got {design_w}px"
                ));
            }
        }
    } else {
        errs.push("expected visible #GridUpgradeItems in shop capture".into());
    }

    // #ItemCombines: CombineSelected centered within +-4 design px, CombinePart0..3 all have images,
    // and visible .Connector quads inside #ConnectorsContainer.
    if let (Some(ic), Some(sel)) = (
        find_panel(&cap.ui.panels, "ItemCombines"),
        find_panel(&cap.ui.panels, "CombineSelected"),
    ) {
        let ic_cx = i64::from(ic.rect_q6[0]) + i64::from(ic.rect_q6[2]) / 2;
        let sel_cx = i64::from(sel.rect_q6[0]) + i64::from(sel.rect_q6[2]) / 2;
        let vh = i64::from(cap.meta.viewport[1].max(1));
        if (sel_cx - ic_cx).abs() * 1080 > 4 * 64 * vh {
            errs.push(format!(
                "CombineSelected center X ({sel_cx}) drifted > 4 design px from #ItemCombines center X ({ic_cx})"
            ));
        }
    }
    for idx in 0..4 {
        let part_id = format!("CombinePart{idx}");
        if let Some(part) = find_panel(&cap.ui.panels, &part_id) {
            let has_part_img = cap.ui.panels.iter().any(|p| {
                p.visible
                    && p.id == "ItemImage"
                    && p.has_image
                    && is_descendant_of(p, part.slot, &by_slot)
            });
            if !has_part_img {
                errs.push(format!(
                    "expected {part_id} child #ItemImage to have has_image == true (including recipe art)"
                ));
            }
        } else {
            errs.push(format!("expected visible {part_id} in #ItemCombines"));
        }
    }
    if let Some(conn_box) = find_panel(&cap.ui.panels, "ConnectorsContainer") {
        let conn_panels: Vec<_> = cap
            .ui
            .panels
            .iter()
            .filter(|p| {
                p.visible
                    && p.classes.iter().any(|c| c == "Connector")
                    && is_descendant_of(p, conn_box.slot, &by_slot)
            })
            .collect();
        let conn_quads: u32 = conn_panels.iter().map(|p| p.quad_count).sum();
        if conn_panels.len() < 4 || conn_quads == 0 {
            errs.push(format!(
                "expected >= 4 diagonal .Connector beams with quads in #ConnectorsContainer, got panels={} quads={conn_quads}",
                conn_panels.len()
            ));
        }
    } else {
        errs.push("expected visible #ConnectorsContainer in #ItemCombines".into());
    }
    if let (Some(headers), Some(tabs)) = (
        find_panel(&cap.ui.panels, "GridShopHeaders"),
        find_panel(&cap.ui.panels, "GridMainTabs"),
    ) {
        let vh = i64::from(cap.meta.viewport[1].max(1));
        let dx_design =
            (i64::from(tabs.rect_q6[0]) - i64::from(headers.rect_q6[0])) * 1080 / (64 * vh);
        if !(0..=18).contains(&dx_design) {
            errs.push(format!(
                "expected left-aligned #GridMainTabs within 0..=18 design px of #GridShopHeaders, got dx={dx_design}px"
            ));
        }
    }
    if let (Some(title), Some(cost)) = (
        find_panel(&cap.ui.panels, "AbilityName"),
        find_panel(&cap.ui.panels, "BuyCostLabel"),
    ) {
        let vh = i64::from(cap.meta.viewport[1].max(1));
        let gap_1080 = ((i64::from(cost.rect_q6[1]) - i64::from(title.rect_q6[1])) * 1080
            + 32 * vh)
            / (64 * vh);
        if !(21..=24).contains(&gap_1080) {
            errs.push(format!(
                "expected item tooltip #AbilityName -> #BuyCostLabel vertical gap 22px +- 1 at 1080p, got {gap_1080}px"
            ));
        }
    } else {
        errs.push("expected visible #AbilityName and #BuyCostLabel in shop item tooltip".into());
    }
    if let Some(hdr) = find_panel(&cap.ui.panels, "DescHeader0") {
        if !hdr.classes.iter().any(|c| c == "Active") {
            errs.push(format!(
                "expected DescHeader0 to carry .Active for Active: header banner, got {:?}",
                hdr.classes
            ));
        }
    } else {
        errs.push("expected visible DescHeader0 Active: header in DOTAAbilityDetails".into());
    }
    if !find_panel(&cap.ui.panels, "BuyCostLabel")
        .and_then(|p| p.text.as_deref())
        .is_some_and(|t| t.chars().any(|c| c.is_ascii_digit()))
    {
        errs.push("expected #BuyCostLabel gold cost visible in item tooltip".into());
    }
    if !find_panel(&cap.ui.panels, "AbilityAttributes")
        .and_then(|p| p.text.as_deref())
        .is_some_and(|t| t.contains("All Attributes"))
    {
        errs.push(
            "expected #AbilityAttributes (+3 All Attributes) visible in Magic Wand tooltip".into(),
        );
    }

    verify_innate_and_hotkeys(cap, &by_slot, &mut errs);
    verify_circular_inventory_slots(cap, &mut errs);
    verify_tooltip_common(cap, "DOTATooltipAbility", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
    }
    if cap.ui.complex_clips > 200 {
        errs.push(format!(
            "HUD+Shop complex_clips headroom exceeded: {} > 200 (cap=256)",
            cap.ui.complex_clips
        ));
    }
    errs
}

fn verify_scoreboard_common(cap: &FrameCapture, errs: &mut Vec<String>) {
    if find_panel(&cap.ui.panels, "scoreboard").is_none() {
        errs.push("expected visible #scoreboard panel when Tab is held".into());
    }
    let has_radiant = cap
        .ui
        .panels
        .iter()
        .any(|p| p.visible && p.text.as_deref().is_some_and(|t| t.contains("left")));
    if !has_radiant {
        errs.push("expected SeatIdentity name 'left' visible in Tab Scoreboard".into());
    }
    let by_slot = panel_slot_map(&cap.ui.panels);
    let empty_rows: Vec<_> = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.visible && p.classes.iter().any(|c| c == "EmptyPlayerRow"))
        .collect();
    for row in &empty_rows {
        for p in &cap.ui.panels {
            if p.visible
                && matches!(
                    p.id.as_str(),
                    "OverwatchReportButton"
                        | "PlayerMuteButton"
                        | "TalentTree"
                        | "AghsStatusContainer"
                        | "AvatarImage"
                        | "ScoreboardUltIndicator"
                )
                && is_descendant_of(p, row.slot, &by_slot)
            {
                errs.push(format!(
                    "empty scoreboard row {} must not display visible {}",
                    row.id, p.id
                ));
            }
        }
    }
    let visible_reports = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.visible && p.id == "OverwatchReportButton")
        .count();
    if visible_reports > 0 {
        errs.push(format!(
            "expected 0 visible #OverwatchReportButton panels, got {visible_reports}"
        ));
    }
}

fn verify_hud_scoreboard_radiant_fow(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_scoreboard_common(cap, &mut errs);
    if cap.meta.perspective != CapturePerspective::Radiant {
        errs.push(format!(
            "expected Radiant perspective, got {:?}",
            cap.meta.perspective
        ));
    }
    errs
}

fn verify_hud_scoreboard_spectator(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_scoreboard_common(cap, &mut errs);
    let has_dire = cap
        .ui
        .panels
        .iter()
        .any(|p| p.visible && p.text.as_deref().is_some_and(|t| t.contains("right")));
    if !has_dire {
        errs.push("expected SeatIdentity name 'right' visible in Spectator Scoreboard".into());
    }
    if cap.ui.complex_clips > 200 {
        errs.push(format!(
            "Scoreboard complex_clips headroom exceeded: {} > 200 (cap=256)",
            cap.ui.complex_clips
        ));
    }
    errs
}

/// Cross-case invariant: Spectator Tab Scoreboard discloses enemy gold/items withheld in Radiant FoW,
/// and per Dire row in Radiant FoW NO gold, net worth, ultimate status, or buyback indicator is shown.
#[must_use]
pub fn verify_scoreboard_fow_privacy(
    spectator: &FrameCapture,
    radiant: &FrameCapture,
) -> Vec<String> {
    use std::collections::BTreeMap;

    let mut errs = Vec::new();
    let count_gold_labels = |cap: &FrameCapture| {
        cap.ui
            .panels
            .iter()
            .filter(|p| {
                p.visible
                    && p.id == "ScoreboardGold"
                    && p.text
                        .as_deref()
                        .is_some_and(|t| t.chars().any(|c| c.is_ascii_digit()))
            })
            .count()
    };
    let spec_gold = count_gold_labels(spectator);
    let rad_gold = count_gold_labels(radiant);
    if !(rad_gold >= 1 && spec_gold > rad_gold) {
        errs.push(format!(
            "expected Spectator scoreboard to disclose strictly more ScoreboardGold labels than Radiant FoW (spectator={spec_gold}, radiant={rad_gold})"
        ));
    }
    if spectator.ui.draw_list_blake3 == radiant.ui.draw_list_blake3 {
        errs.push(
            "expected Radiant FoW and Spectator scoreboards to differ in UI draw list".into(),
        );
    }

    // Per-Dire-row privacy check under Radiant FoW: no gold, net worth, ultimate, or buyback leaked.
    let by_slot: BTreeMap<u32, &PanelSnapshot> =
        radiant.ui.panels.iter().map(|p| (p.slot, p)).collect();
    let dire_rows: Vec<&PanelSnapshot> = radiant
        .ui
        .panels
        .iter()
        .filter(|p| p.visible && p.id.starts_with("DireScore"))
        .collect();
    if dire_rows.is_empty() {
        errs.push("expected at least one visible DireScore* row under Radiant FoW".into());
    }
    fn ancestor_dire_row<'a>(
        panel: &'a PanelSnapshot,
        by_slot: &BTreeMap<u32, &'a PanelSnapshot>,
    ) -> Option<&'a str> {
        let mut cursor = Some(panel);
        for _ in 0..32 {
            let p = cursor?;
            if p.id.starts_with("DireScore") {
                return Some(p.id.as_str());
            }
            cursor = p.parent_slot.and_then(|s| by_slot.get(&s).copied());
        }
        None
    }
    for row in &dire_rows {
        if row
            .classes
            .iter()
            .any(|c| c == "UltLearned" || c == "UltOnCooldown")
        {
            errs.push(format!(
                "Radiant FoW leaked ultimate status classes on Dire row {}: {:?}",
                row.id, row.classes
            ));
        }
    }
    for panel in &radiant.ui.panels {
        if !panel.visible {
            continue;
        }
        let Some(row_id) = ancestor_dire_row(panel, &by_slot) else {
            continue;
        };
        let has_digits = panel
            .text
            .as_deref()
            .is_some_and(|t| t.chars().any(|c| c.is_ascii_digit()));
        if (panel.id == "ScoreboardGold" || panel.id.contains("NetWorth")) && has_digits {
            errs.push(format!(
                "Radiant FoW leaked {} ({:?}) on Dire row {row_id}",
                panel.id, panel.text
            ));
        }
        if panel.id == "ScoreboardBuybackIndicator" {
            errs.push(format!(
                "Radiant FoW leaked visible ScoreboardBuybackIndicator on Dire row {row_id}"
            ));
        }
        if (panel.id.contains("Ultimate") || panel.id.contains("UltCooldown")) && has_digits {
            errs.push(format!(
                "Radiant FoW leaked ultimate indicator {} ({:?}) on Dire row {row_id}",
                panel.id, panel.text
            ));
        }
    }
    errs
}

fn verify_hud_chat_and_kill_feed(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let has_chat_msg = cap
        .ui
        .panels
        .iter()
        .any(|p| p.visible && p.text.as_deref().is_some_and(|t| t.contains("gg mid")));
    if !has_chat_msg {
        errs.push("expected visible chat message containing 'gg mid' in #HudChat".into());
    }
    if find_panel(&cap.ui.panels, "Kill0").is_none() {
        errs.push("expected visible Kill0 combat event toast in #combat_events".into());
    }
    let has_killer = cap.ui.panels.iter().any(|p| {
        p.visible && p.id == "Killer" && p.text.as_deref().is_some_and(|t| t.contains("left"))
    });
    let has_victim = cap.ui.panels.iter().any(|p| {
        p.visible && p.id == "Victim" && p.text.as_deref().is_some_and(|t| t.contains("right"))
    });
    if !has_killer || !has_victim {
        errs.push(format!(
            "expected visible Kill Feed killer='left' ({has_killer}) and victim='right' ({has_victim})"
        ));
    }
    errs
}

fn verify_hud_talent_tree_and_courier(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let by_slot = panel_slot_map(&cap.ui.panels);
    if let Some(drawer) = find_panel(&cap.ui.panels, "StatBranchDrawer") {
        if !drawer.classes.iter().any(|c| c == "ShowStatBranch") {
            errs.push("expected ShowStatBranch class on open StatBranchDrawer".into());
        }
    } else {
        errs.push("expected visible StatBranchDrawer panel".into());
    }
    let mut talent_texts = Vec::new();
    for idx in 1..=8 {
        let id = format!("UpgradeName{idx}");
        if let Some(lbl) = find_panel(&cap.ui.panels, &id)
            && let Some(text) = &lbl.text
            && !text.trim().is_empty()
        {
            talent_texts.push(text.clone());
        }
    }
    if talent_texts.len() < 8 {
        errs.push(format!(
            "expected all 8 localized talent branch labels in StatBranchDrawer, got {}",
            talent_texts.len()
        ));
    }
    check_no_unexpanded_percent_tokens(&talent_texts, &mut errs);
    if let Some(courier) = find_panel(&cap.ui.panels, "courier") {
        if courier.classes.iter().any(|c| c == "NoCourier") {
            errs.push("expected #courier in Spectator mode NOT to have .NoCourier".into());
        }
        if let Some(deliver) = find_panel(&cap.ui.panels, "DeliverItemsButton") {
            let courier_right = i64::from(courier.rect_q6[0]) + i64::from(courier.rect_q6[2]);
            let deliver_right = i64::from(deliver.rect_q6[0]) + i64::from(deliver.rect_q6[2]);
            let right_gap_px = (courier_right - deliver_right) / 64;
            if !(0..=10).contains(&right_gap_px) {
                errs.push(format!(
                    "expected #DeliverItemsButton right-aligned inside #courier (gap 0..=10px), got {right_gap_px}px"
                ));
            }
        } else {
            errs.push("expected visible #DeliverItemsButton inside #courier".into());
        }
    } else {
        errs.push("expected visible mode-blind #courier bar".into());
    }
    if find_panel(&cap.ui.panels, "CourierBurstButton").is_none() {
        errs.push("expected visible #CourierBurstButton for level 10+ spectator courier".into());
    }
    for empty_slot in [
        "RadiantPlayer1",
        "RadiantPlayer2",
        "RadiantPlayer3",
        "RadiantPlayer4",
        "DirePlayer1",
        "DirePlayer2",
        "DirePlayer3",
        "DirePlayer4",
    ] {
        if let Some(slot) = find_panel(&cap.ui.panels, empty_slot) {
            for bar in ["HealthBar", "ManaBar"] {
                if cap
                    .ui
                    .panels
                    .iter()
                    .any(|p| p.visible && p.id == bar && is_descendant_of(p, slot.slot, &by_slot))
                {
                    errs.push(format!(
                        "empty TopBar {empty_slot} must NOT render visible #{bar} in Spectator mode"
                    ));
                }
            }
        }
    }
    if find_panel(&cap.ui.panels, "OverflowIndicator").is_some() {
        errs.push("expected #OverflowIndicator collapsed when quickbuy has <= 8 items".into());
    }
    verify_innate_and_hotkeys(cap, &by_slot, &mut errs);
    verify_circular_inventory_slots(cap, &mut errs);
    verify_boss_timers(cap, &mut errs);
    errs
}

fn verify_hud_minimap_frustum_and_ping(cap: &FrameCapture) -> Vec<String> {
    let mut errs = verify_minimap_hero_projection(cap);
    if let Some(minimap) = find_panel(&cap.ui.panels, "minimap") {
        if minimap.minimap_marker_count <= 2 {
            errs.push(format!(
                "expected minimap buildings + heroes (>2 markers), got {}",
                minimap.minimap_marker_count
            ));
        }
        if !minimap.minimap_has_frustum {
            errs.push("expected camera frustum trapezoid projected onto minimap".into());
        }
        if minimap.minimap_ping_count == 0 {
            errs.push("expected active Alt-click UiTime ping on minimap".into());
        }
    }
    verify_boss_timers(cap, &mut errs);
    errs
}

fn verify_hud_transport_bar_scrub_and_perspective(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    for id in [
        "spectator_options",
        "PlaybackControls",
        "TimeScrubSlider",
        "PlayButton",
        "SpeedLess",
        "SpeedDropdown",
        "SpeedMore",
        "FogDropDown",
    ] {
        if find_panel(&cap.ui.panels, id).is_none() {
            errs.push(format!(
                "expected visible Panorama Transport Bar panel {id:?}"
            ));
        }
    }
    let by_slot = panel_slot_map(&cap.ui.panels);
    if let Some(opts) = find_panel(&cap.ui.panels, "spectator_options") {
        for p in &cap.ui.panels {
            if !p.visible
                || p.kind != "Label"
                || !p.text.as_deref().is_some_and(|t| !t.trim().is_empty())
                || !is_descendant_of(p, opts.slot, &by_slot)
            {
                continue;
            }
            let mut cursor = p.parent_slot.and_then(|s| by_slot.get(&s).copied());
            while let Some(anc) = cursor {
                if anc.slot == opts.slot {
                    break;
                }
                if matches!(
                    anc.kind.as_str(),
                    "Button" | "TextButton" | "DropDown" | "ToggleButton"
                ) {
                    let tol = 128; // 2 physical px rounding tolerance
                    let clipped_l = p.rect_q6[0].max(p.clip_q6[0]);
                    let clipped_r = (p.rect_q6[0] + p.rect_q6[2]).min(p.clip_q6[0] + p.clip_q6[2]);
                    if clipped_l < anc.rect_q6[0] - tol
                        || clipped_r > anc.rect_q6[0] + anc.rect_q6[2] + tol
                    {
                        errs.push(format!(
                            "#spectator_options label {:?} ({:?}) overflows parent {} ({:?})",
                            p.text, p.rect_q6, anc.id, anc.rect_q6
                        ));
                    }
                    break;
                }
                cursor = anc.parent_slot.and_then(|s| by_slot.get(&s).copied());
            }
        }
    }
    if cap.meta.tick >= 900 {
        errs.push(format!(
            "expected #TimeScrubSlider click at 35% to seek replay earlier than tick 900, got tick {}",
            cap.meta.tick
        ));
    }
    if cap.meta.perspective != CapturePerspective::Radiant {
        errs.push(format!(
            "expected #FogRadiant click to switch replay perspective to Radiant, got {:?}",
            cap.meta.perspective
        ));
    }
    // Switching to Fog: Radiant must drop IsLocalPlayerSpectatingAllTeams so TopBar HP/MP bars hide.
    if let Some(rad0) = find_panel(&cap.ui.panels, "RadiantPlayer0") {
        for bar in ["HealthBar", "ManaBar"] {
            if let Some(p) = cap
                .ui
                .panels
                .iter()
                .find(|p| p.visible && p.id == bar && is_descendant_of(p, rad0.slot, &by_slot))
                && p.opacity_q16 != 0
            {
                errs.push(format!(
                    "expected TopBar {bar} hidden (opacity 0) under Fog: Radiant, got opacity {}",
                    p.opacity_q16
                ));
            }
        }
    }
    errs
}

/// Detect any unexpanded `%var_name%` ability/item special placeholder in rendered tooltip text.
#[must_use]
pub fn find_unexpanded_percent_token(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let start = i + 1;
            if start < bytes.len() && (bytes[start].is_ascii_alphabetic() || bytes[start] == b'_') {
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                if end < bytes.len() && bytes[end] == b'%' && end - start >= 2 {
                    return Some(&text[i..=end]);
                }
            }
        }
        i += 1;
    }
    None
}

fn check_no_unexpanded_percent_tokens(texts: &[String], errs: &mut Vec<String>) {
    for line in texts {
        if let Some(tok) = find_unexpanded_percent_token(line) {
            errs.push(format!(
                "unexpanded ability/item special token {tok:?} in tooltip text {line:?}"
            ));
        }
    }
}

fn clipped_panel_px(panel: &PanelSnapshot, viewport: [u32; 2]) -> Option<[u32; 4]> {
    let x0 = (panel.rect_q6[0].max(panel.clip_q6[0]) / 64).clamp(0, viewport[0] as i32) as u32;
    let y0 = (panel.rect_q6[1].max(panel.clip_q6[1]) / 64).clamp(0, viewport[1] as i32) as u32;
    let x1 = ((panel.rect_q6[0] + panel.rect_q6[2]).min(panel.clip_q6[0] + panel.clip_q6[2]) / 64)
        .clamp(0, viewport[0] as i32) as u32;
    let y1 = ((panel.rect_q6[1] + panel.rect_q6[3]).min(panel.clip_q6[1] + panel.clip_q6[3]) / 64)
        .clamp(0, viewport[1] as i32) as u32;
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
}

/// Device pixels whose centres lie inside a Q26.6 `[x, y, width, height]` box, as half-open
/// `[left, top, right, bottom]`.
fn covered_pixels([x, y, width, height]: [i32; 4]) -> [i32; 4] {
    [x, y, x + width, y + height].map(|edge| (edge + 31).div_euclid(64))
}

fn rgb_at(cap: &FrameCapture, x: i32, y: i32) -> [u8; 3] {
    let [width, height] = [cap.image.width as i32, cap.image.height as i32];
    assert!((0..width).contains(&x), "column {x} is outside the frame");
    assert!((0..height).contains(&y), "row {y} is outside the frame");
    let offset = (y * width + x) as usize * 4;
    std::array::from_fn(|channel| cap.rgba8[offset + channel])
}

fn luma_at(cap: &FrameCapture, x: i32, y: i32) -> f64 {
    luma_rgb(rgb_at(cap, x, y).map(f64::from))
}

fn max_channel_diff(a: [u8; 3], b: [u8; 3]) -> u8 {
    (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap_or(0)
}

fn region_pixel_stats(cap: &FrameCapture, rect: [u32; 4]) -> (f64, f64, usize) {
    let w = cap.image.width as usize;
    let mut sum = 0.0_f64;
    let mut sum_sq = 0.0_f64;
    let mut count = 0usize;
    let mut non_black = 0usize;
    for y in rect[1]..rect[3] {
        for x in rect[0]..rect[2] {
            let idx = (y as usize * w + x as usize) * 4;
            if idx + 3 >= cap.rgba8.len() {
                continue;
            }
            let r = cap.rgba8[idx];
            let g = cap.rgba8[idx + 1];
            let b = cap.rgba8[idx + 2];
            if r > 4 || g > 4 || b > 4 {
                non_black += 1;
            }
            let luma = 0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b);
            sum += luma;
            sum_sq += luma * luma;
            count += 1;
        }
    }
    if count == 0 {
        return (0.0, 0.0, 0);
    }
    let mean = sum / count as f64;
    let var = (sum_sq / count as f64 - mean * mean).max(0.0);
    (mean, libm::sqrt(var), non_black)
}

/// Verify that every visible hero in `cap.world.units` maps analytically onto a matching
/// minimap marker under `cap.view.fog_bounds` with zero half-map shift.
#[must_use]
pub fn verify_minimap_hero_projection(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let [min_x, min_y, span_x, span_y] = cap.view.fog_bounds;
    if !(span_x > 1000.0 && span_y > 1000.0) {
        errs.push(format!(
            "expected cooked Dota MapFrame fog_bounds, got {:?}",
            cap.view.fog_bounds
        ));
        return errs;
    }
    let Some(minimap) = find_panel(&cap.ui.panels, "minimap") else {
        errs.push("expected visible minimap panel".into());
        return errs;
    };
    if !minimap.has_image {
        errs.push("expected minimap panel to bind cooked overview texture".into());
    }
    if minimap.minimap_markers_norm_q16.len() != minimap.minimap_marker_count {
        errs.push(format!(
            "minimap marker snapshot mismatch: {} coords vs count {}",
            minimap.minimap_markers_norm_q16.len(),
            minimap.minimap_marker_count
        ));
    }
    let heroes: Vec<_> = cap
        .world
        .units
        .iter()
        .filter(|u| u.kind == "Hero")
        .collect();
    if heroes.len() < 2 {
        errs.push(format!(
            "expected >= 2 heroes in WorldView, got {}",
            heroes.len()
        ));
        return errs;
    }
    for hero in &heroes {
        let wx = hero.pos_q16[0] as f32 / 65536.0;
        let wy = hero.pos_q16[1] as f32 / 65536.0;
        let exp_x = ((wx - min_x) / span_x).clamp(0.0, 1.0);
        let exp_y = ((min_y + span_y - wy) / span_y).clamp(0.0, 1.0);
        let matched = minimap.minimap_markers_norm_q16.iter().any(|&[mx, my]| {
            let nx = mx as f32 / 65536.0;
            let ny = my as f32 / 65536.0;
            (nx - exp_x).abs() <= 0.002 && (ny - exp_y).abs() <= 0.002
        });
        if !matched {
            errs.push(format!(
                "hero {:?} at ({wx:.1}, {wy:.1}) expected minimap norm ({exp_x:.4}, {exp_y:.4}), got {:?}",
                hero.template,
                minimap
                    .minimap_markers_norm_q16
                    .iter()
                    .map(|&[x, y]| [x as f32 / 65536.0, y as f32 / 65536.0])
                    .collect::<Vec<_>>()
            ));
        }
    }
    errs
}

fn verify_hud_minimap_hero_positions(cap: &FrameCapture) -> Vec<String> {
    let mut errs = verify_minimap_hero_projection(cap);
    if cap.view.fog_bounds != [-256.0, -256.0, 18944.0, 18944.0] {
        errs.push(format!(
            "expected cooked Dota MapFrame [-256, -256, 18944, 18944], got {:?}",
            cap.view.fog_bounds
        ));
    }
    if let Some(minimap) = find_panel(&cap.ui.panels, "minimap") {
        let norms: Vec<[f32; 2]> = minimap
            .minimap_markers_norm_q16
            .iter()
            .map(|&[x, y]| [x as f32 / 65536.0, y as f32 / 65536.0])
            .collect();
        let has_sw = norms.iter().any(|&[nx, ny]| nx < 0.35 && ny > 0.65);
        let has_ne = norms.iter().any(|&[nx, ny]| nx > 0.65 && ny < 0.35);
        if !has_sw || !has_ne {
            errs.push(format!(
                "expected Radiant SW (nx<0.35, ny>0.65) and Dire NE (nx>0.65, ny<0.35) minimap icons with zero half-map shift, got {norms:?}"
            ));
        }
    }
    errs
}

fn verify_tooltip_common(cap: &FrameCapture, expected_kind: &str, errs: &mut Vec<String>) {
    let Some(tip) = &cap.ui.active_tooltip else {
        errs.push(format!("expected active tooltip {expected_kind}, got None"));
        return;
    };
    if tip.kind != expected_kind {
        errs.push(format!(
            "expected tooltip kind {expected_kind}, got {}",
            tip.kind
        ));
    }
    if tip.quad_count == 0 {
        errs.push(format!("tooltip {expected_kind} emitted 0 quads"));
    }
    if tip.body_texts.is_empty() {
        errs.push(format!(
            "tooltip {expected_kind} has no visible localized text"
        ));
    }
    let [x, y, w, h] = tip.rect_px;
    let [vw, vh] = cap.meta.viewport;
    if w <= 0 || h <= 0 || x < 0 || y < 0 || x + w > vw as i32 || y + h > vh as i32 {
        errs.push(format!(
            "tooltip rect {x},{y} {w}x{h} outside viewport {vw}x{vh}"
        ));
    }
}

/// Cross-case invariant: Night environment & image luminance/tint must differ from Day.
#[must_use]
pub fn verify_day_vs_night(day: &FrameCapture, night: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if day.view.sun == night.view.sun {
        errs.push("day and night sun lighting must differ".into());
    }
    if day.view.ambient == night.view.ambient {
        errs.push("day and night ambient lighting must differ".into());
    }
    if day.view.environment.as_ref().map(|e| e.sky_tint)
        == night.view.environment.as_ref().map(|e| e.sky_tint)
    {
        errs.push("day and night sky_tint must differ".into());
    }
    let day_rgb = mean_rgb_center(day);
    let night_rgb = mean_rgb_center(night);
    let day_luma = luma_rgb(day_rgb);
    let night_luma = luma_rgb(night_rgb);
    if day_luma <= night_luma + 5.0 {
        errs.push(format!(
            "expected day luma ({day_luma:.1}) > night luma ({night_luma:.1}) + 5.0"
        ));
    }
    errs
}

/// Cross-case invariant: Radiant FoW must withhold hidden enemy units compared to Spectator.
#[must_use]
pub fn verify_radiant_fow_isolation(
    spectator: &FrameCapture,
    radiant: &FrameCapture,
) -> Vec<String> {
    let mut errs = Vec::new();
    if radiant.world.units.len() >= spectator.world.units.len() {
        errs.push(format!(
            "expected Radiant FoW to withhold hidden enemy units ({} vs spectator {})",
            radiant.world.units.len(),
            spectator.world.units.len()
        ));
    }
    errs
}

/// Cross-case invariant: HUD hover must NOT drift the camera (edge-pan suppressed over HUD).
#[must_use]
pub fn verify_camera_no_drift(baseline: &FrameCapture, hovered: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if baseline.camera.eye_q16 != hovered.camera.eye_q16 {
        errs.push(format!(
            "camera drifted during HUD hover {}: {:?} -> {:?}",
            hovered.meta.id, baseline.camera.eye_q16, hovered.camera.eye_q16
        ));
    }
    errs
}

fn find_panel<'a>(panels: &'a [PanelSnapshot], id: &str) -> Option<&'a PanelSnapshot> {
    panels.iter().find(|p| p.id == id && p.visible)
}

fn panel_slot_map(panels: &[PanelSnapshot]) -> std::collections::BTreeMap<u32, &PanelSnapshot> {
    panels.iter().map(|p| (p.slot, p)).collect()
}

fn is_descendant_of(
    panel: &PanelSnapshot,
    ancestor_slot: u32,
    by_slot: &std::collections::BTreeMap<u32, &PanelSnapshot>,
) -> bool {
    let mut cursor = panel.parent_slot;
    for _ in 0..64 {
        let Some(slot) = cursor else {
            return false;
        };
        if slot == ancestor_slot {
            return true;
        }
        cursor = by_slot.get(&slot).and_then(|p| p.parent_slot);
    }
    false
}

fn verify_innate_and_hotkeys(
    cap: &FrameCapture,
    by_slot: &std::collections::BTreeMap<u32, &PanelSnapshot>,
    errs: &mut Vec<String>,
) {
    if let Some(innate) = find_panel(&cap.ui.panels, "InnateIcon") {
        let contents = cap.ui.panels.iter().find(|p| {
            p.visible
                && p.id == "ContentsContainer"
                && (is_descendant_of(p, innate.slot, by_slot)
                    || p.parent_slot == innate.parent_slot)
        });
        let icon = cap.ui.panels.iter().find(|p| {
            p.visible
                && p.slot != innate.slot
                && p.classes.iter().any(|c| c == "InnateIcon")
                && is_descendant_of(p, innate.slot, by_slot)
        });
        match icon {
            Some(ic) => {
                if !ic.image_quad_size_q6.is_some_and(|[w, h]| w > 0 && h > 0) {
                    errs.push(format!(
                        "expected non-zero textured quad on child .InnateIcon, got {:?}",
                        ic.image_quad_size_q6
                    ));
                }
                if let Some(box_p) = contents {
                    let tol = 128;
                    if ic.rect_q6[0] < box_p.rect_q6[0] - tol
                        || ic.rect_q6[0] + ic.rect_q6[2] > box_p.rect_q6[0] + box_p.rect_q6[2] + tol
                        || ic.rect_q6[1] < box_p.rect_q6[1] - tol
                        || ic.rect_q6[1] + ic.rect_q6[3] > box_p.rect_q6[1] + box_p.rect_q6[3] + tol
                    {
                        errs.push(format!(
                            "child .InnateIcon ({:?}) outside #ContentsContainer ({:?})",
                            ic.rect_q6, box_p.rect_q6
                        ));
                    }
                }
            }
            None => errs.push("missing visible child .InnateIcon inside #InnateIcon".into()),
        }
        // Verify #InnateIcon center matches sibling .InnateFrame center within ±1 px (64 q6 units).
        if let Some(frame_p) = cap.ui.panels.iter().find(|p| {
            p.visible
                && p.parent_slot == innate.parent_slot
                && p.classes.iter().any(|c| c == "InnateFrame")
        }) {
            let icon_cx = innate.rect_q6[0] + innate.rect_q6[2] / 2;
            let icon_cy = innate.rect_q6[1] + innate.rect_q6[3] / 2;
            let frame_cx = frame_p.rect_q6[0] + frame_p.rect_q6[2] / 2;
            let frame_cy = frame_p.rect_q6[1] + frame_p.rect_q6[3] / 2;
            if (icon_cx - frame_cx).abs() > 64 || (icon_cy - frame_cy).abs() > 64 {
                errs.push(format!(
                    "#InnateIcon center ({icon_cx},{icon_cy}) drifts >1px from .InnateFrame center ({frame_cx},{frame_cy})"
                ));
            }
        }
    } else {
        errs.push("missing visible #InnateIcon panel".into());
    }

    // Verify #stragiint is visible with non-zero rect when inspecting a hero.
    if let Some(stragiint) = find_panel(&cap.ui.panels, "stragiint") {
        if !stragiint.classes.iter().any(|c| c == "ShowStrAgiInt") {
            errs.push("expected .ShowStrAgiInt class on #stragiint".into());
        }
        if stragiint.rect_q6[2] <= 0 || stragiint.rect_q6[3] <= 0 {
            errs.push(format!(
                "expected non-zero rect on #stragiint, got {:?}",
                stragiint.rect_q6
            ));
        }
    } else {
        errs.push("missing visible #stragiint attributes bar".into());
    }

    if let Some(hk) = find_panel(&cap.ui.panels, "StatBranchHotkey")
        && hk.rect_q6[2] > 0
        && hk.rect_q6[3] > 0
    {
        errs.push(format!(
            "expected #StatBranchHotkey collapsed when unbound/spectating, got rect {:?}",
            hk.rect_q6
        ));
    }
    for hk in &cap.ui.panels {
        if hk.visible && hk.kind == "DOTAHotkey" && hk.rect_q6[2] > 0 && hk.rect_q6[3] > 0 {
            let has_text = cap.ui.panels.iter().any(|p| {
                p.visible
                    && p.kind == "Label"
                    && p.text.as_deref().is_some_and(|t| !t.trim().is_empty())
                    && is_descendant_of(p, hk.slot, by_slot)
            });
            if !has_text {
                errs.push(format!(
                    "visible DOTAHotkey {:?} has no non-empty label text",
                    hk.id
                ));
            }
        }
    }
}

fn verify_circular_inventory_slots(cap: &FrameCapture, errs: &mut Vec<String>) {
    for slot_id in ["inventory_tpscroll_slot", "inventory_neutral_slot"] {
        let Some(slot) = find_panel(&cap.ui.panels, slot_id) else {
            errs.push(format!("expected visible circular slot {slot_id:?}"));
            continue;
        };
        let half_w = slot.rect_q6[2] / 2;
        if half_w <= 0
            || slot
                .clip_radii_q6
                .iter()
                .any(|&r| r <= 0 || (r - half_w).abs() > 64)
        {
            errs.push(format!(
                "expected rounded clip radii == width/2 ({half_w}) on {slot_id}, got {:?}",
                slot.clip_radii_q6
            ));
        }
    }
}

fn verify_boss_timers(cap: &FrameCapture, errs: &mut Vec<String>) {
    let vh = i64::from(cap.meta.viewport[1].max(1));
    let expected_px_q6 = 70 * 64 * vh / 1080;
    let tol = 192; // 3 physical px tolerance
    let roshan = find_panel(&cap.ui.panels, "RoshanTimer");
    let tormentor = find_panel(&cap.ui.panels, "TormentorTimer");
    for (name, panel) in [("RoshanTimer", roshan), ("TormentorTimer", tormentor)] {
        let Some(p) = panel else {
            errs.push(format!("expected visible #{name} on Dota map"));
            continue;
        };
        if (i64::from(p.rect_q6[2]) - expected_px_q6).abs() > tol
            || (i64::from(p.rect_q6[3]) - expected_px_q6).abs() > tol
        {
            errs.push(format!(
                "expected #{name} size ~70x70 design px ({expected_px_q6} q6), got {:?}",
                p.rect_q6
            ));
        }
        if let Some(mm) = find_panel(&cap.ui.panels, "minimap_block")
            && p.rect_q6[0] < mm.rect_q6[0] + mm.rect_q6[2] - 128
        {
            errs.push(format!(
                "expected #{name} ({:?}) right of #minimap_block ({:?})",
                p.rect_q6, mm.rect_q6
            ));
        }
        if let Some(radar) = find_panel(&cap.ui.panels, "RadarButton")
            && p.rect_q6[1] + p.rect_q6[3] > radar.rect_q6[1] + 192
        {
            errs.push(format!(
                "expected #{name} ({:?}) above #GlyphScanContainer/#RadarButton ({:?})",
                p.rect_q6, radar.rect_q6
            ));
        }
    }
    if let (Some(r), Some(t)) = (roshan, tormentor)
        && r.rect_q6[1] + r.rect_q6[3] > t.rect_q6[1] + 128
    {
        errs.push(format!(
            "expected #RoshanTimer ({:?}) above #TormentorTimer ({:?})",
            r.rect_q6, t.rect_q6
        ));
    }
}

fn check_aspect(
    panels: &[PanelSnapshot],
    id: &str,
    nat_w: i64,
    nat_h: i64,
    errs: &mut Vec<String>,
) {
    let ok = panels
        .iter()
        .filter(|p| p.id == id && p.visible)
        .filter_map(|p| p.image_quad_size_q6)
        .any(|[w, h]| {
            let w = i64::from(w);
            let h = i64::from(h);
            w > 0 && h > 0 && (w * nat_h - h * nat_w).abs() * 20 <= h * nat_w
        });
    if !ok {
        errs.push(format!(
            "expected visible {id} image quad preserving {nat_w}:{nat_h} aspect ratio"
        ));
    }
}

fn build_menu_dashboard_home_play_replays(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "menu_dashboard_home_play_replays",
        replay,
        pack,
        0,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::Dashboard {
        open_play: true,
        show_recordings: false,
        popup_blur: false,
    };
    spec
}

fn build_menu_dashboard_popup_blur(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "menu_dashboard_popup_blur",
        replay,
        pack,
        0,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::Dashboard {
        open_play: true,
        show_recordings: false,
        popup_blur: true,
    };
    spec
}

fn build_menu_settings_video_and_hotkeys(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "menu_settings_video_and_hotkeys",
        replay,
        pack,
        0,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::Settings {
        section: "GraphicsSection".into(),
        native_capabilities: true,
        over_hud: false,
    };
    spec
}

fn build_menu_settings_options(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "menu_settings_options",
        replay,
        pack,
        0,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::Settings {
        section: "OptionsSection".into(),
        native_capabilities: true,
        over_hud: false,
    };
    spec
}

fn build_menu_settings_audio(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "menu_settings_audio",
        replay,
        pack,
        0,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::Settings {
        section: "AudioSection".into(),
        native_capabilities: true,
        over_hud: false,
    };
    spec
}

fn build_menu_settings_over_hud(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "menu_settings_over_hud",
        replay,
        pack,
        1080,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::Settings {
        section: "HotkeysSection".into(),
        native_capabilities: true,
        over_hud: true,
    };
    spec
}

fn build_menu_hero_pick_and_draft(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "menu_hero_pick_and_draft",
        replay,
        pack,
        0,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::HeroPick {
        captains_mode: false,
    };
    // Click Axe's hero card (`HeroId(2)` -> `hero_key = 3` -> `Card3` or `Card2`? Resolve `Card` for HeroId::AXE = id 2 -> key 3!)
    let first_hero_card = crate::hero_card(dotaoss_core::HEROES[0].id);
    spec.pointer_steps = vec![
        PointerStep::panel_gesture(&[&first_hero_card], PointerGesture::Down, 0),
        PointerStep::panel_gesture(&[&first_hero_card], PointerGesture::Up, 350_000_000),
    ];
    spec
}

fn verify_menu_dashboard_home_play_replays(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.ui.quad_count == 0 {
        errs.push("Dashboard emitted 0 UI quads".into());
    }
    // Custom original-gemdota Home screen: 4 queue cards directly on Home, stock TopBar chrome
    // (`TopBarHome`, `TopBarHeroes`, `TopBarCollection` -> LOBBIES, `TopBarLearn` -> LADDER),
    // compact bottom-left ProfileDock, and ZERO Valve PlaySlideOut side drawer.
    if !cap
        .ui
        .panels
        .iter()
        .any(|p| p.kind == "DOTADashboard" && p.classes.iter().any(|c| c == "HighResTopBar"))
    {
        errs.push("DOTADashboard root missing stock HighResTopBar class".into());
    }
    if !find_panel(&cap.ui.panels, "TopBarBackground")
        .is_some_and(|p| p.classes.iter().any(|c| c == "TopBarHome"))
    {
        errs.push("TopBarBackground missing active TopBarHome highlight class on Home".into());
    }
    for required in [
        "TopBarHome",
        "TopBarHeroes",
        "TopBarCollection",
        "TopBarLearn",
        "DOTASettingsRebornButton",
        "DOTAQuitButton",
        "TopBarRightFill",
        "TopBarDefaultBackground",
        "FriendlistBottom",
        "Header",
        "AvatarImage",
        "ProfileName",
        "QueuePage",
        "solo_mid_unranked",
        "all_pick_unranked",
        "solo_mid",
        "all_pick",
        "QueueAction0",
        "QueueAction1",
        "QueueAction2",
        "QueueAction3",
        "QueueActionLabel0",
        "QueueActionLabel1",
        "QueueActionLabel2",
        "QueueActionLabel3",
    ] {
        if find_panel(&cap.ui.panels, required).is_none() {
            errs.push(format!("missing visible Dashboard panel {required}"));
        }
    }
    if let Some(dock) = find_panel(&cap.ui.panels, "FriendlistBottom") {
        let by_slot = panel_slot_map(&cap.ui.panels);
        let has_avatar_img = cap.ui.panels.iter().any(|p| {
            p.visible
                && p.kind == "Image"
                && p.id == "AvatarImage"
                && p.has_image
                && is_descendant_of(p, dock.slot, &by_slot)
        });
        if !has_avatar_img {
            errs.push(
                "stock #FriendlistBottom profile dock should display a stock DOTAAvatarImage texture"
                    .into(),
            );
        }
    }
    // Stock TopBar tabs must keep stock 164px widths (scaled by viewport height / 1080) and
    // relabeled text (`HEROES`, `LOBBIES`, `LADDER`) without jamming together.
    let expected_tab_w_q6 = ((164_i64 * i64::from(cap.meta.viewport[1]) * 64) + 540) / 1080;
    for (tab_id, expected_label) in [
        ("TopBarHeroes", "HEROES"),
        ("TopBarCollection", "LOBBIES"),
        ("TopBarLearn", "LADDER"),
    ] {
        if let Some(tab) = find_panel(&cap.ui.panels, tab_id) {
            if (i64::from(tab.rect_q6[2]) - expected_tab_w_q6).abs() > 128 {
                errs.push(format!(
                    "{tab_id} width_q6 {} does not match stock 164px scaled ({expected_tab_w_q6})",
                    tab.rect_q6[2]
                ));
            }
            let has_label = cap.ui.panels.iter().any(|p| {
                p.parent_slot == Some(tab.slot)
                    && p.text
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case(expected_label))
            });
            if !has_label {
                errs.push(format!(
                    "{tab_id} missing relabeled text {expected_label:?}"
                ));
            }
        }
    }
    // Right-side TopBarDefaultBackground must be clipped to the slanted Exit slot (~77px at 1080p)
    // with its stock opacity-mask, never exposing unused Notification/Armory/DotaPlus slots (365px).
    let expected_exit_w_q6 = ((77_i64 * i64::from(cap.meta.viewport[1]) * 64) + 540) / 1080;
    if let Some(bg) = find_panel(&cap.ui.panels, "TopBarDefaultBackground") {
        if (i64::from(bg.rect_q6[2]) - expected_exit_w_q6).abs() > 128 {
            errs.push(format!(
                "TopBarDefaultBackground width_q6 {} expected Exit-slot width ({expected_exit_w_q6})",
                bg.rect_q6[2]
            ));
        }
        if !bg.has_opacity_mask {
            errs.push("TopBarDefaultBackground missing stock Exit-slot opacity-mask".into());
        }
    }
    // All 4 Home queue card hero portraits must have resolved dimensions and cover-cropped UVs.
    let portraits: Vec<&PanelSnapshot> = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.classes.iter().any(|c| c == "QueuePortrait"))
        .collect();
    if portraits.len() != 4 {
        errs.push(format!(
            "expected 4 visible .QueuePortrait panels, found {}",
            portraits.len()
        ));
    }
    for portrait in portraits {
        if portrait.image_dimensions.is_none() {
            errs.push("QueuePortrait missing resolved pack image_dimensions".into());
        }
        if portrait.image_uv_q16 == Some([0, 0, 65_536, 65_536]) || portrait.image_uv_q16.is_none()
        {
            errs.push(format!(
                "QueuePortrait UVs not cover-cropped: {:?}",
                portrait.image_uv_q16
            ));
        }
    }
    for label_id in [
        "QueueActionLabel0",
        "QueueActionLabel1",
        "QueueActionLabel2",
        "QueueActionLabel3",
    ] {
        if let Some(lbl) = find_panel(&cap.ui.panels, label_id) {
            if lbl.rect_q6[2] <= 0 || lbl.rect_q6[3] <= 0 {
                errs.push(format!(
                    "Home queue button label {label_id} collapsed to zero size {:?}",
                    lbl.rect_q6
                ));
            }
            if lbl.text.as_deref().unwrap_or("").trim().is_empty() {
                errs.push(format!("Home queue button label {label_id} has empty text"));
            }
        }
    }
    // Bottom-right ActiveMatchDock must stay collapsed when idle (no active match).
    if find_panel(&cap.ui.panels, "ActiveMatchDock")
        .is_some_and(|p| p.rect_q6[2] > 0 && p.rect_q6[3] > 0)
    {
        errs.push("ActiveMatchDock must remain hidden when idle".into());
    }
    // Strict G34 + no-PlaySlideOut invariant: none of these out-of-scope Valve panels may ever be mounted.
    for forbidden in [
        "Play",
        "PlaySlideOut",
        "PlayButton",
        "TopBarWatch",
        "TopBarMods",
        "TopBarArcade",
        "TopBarArmory",
        "TopBarPlus",
        "TopBarViolators",
        "TopBarDescendingContent",
        "DOTASettingsButton",
        "DOTASettingsViolator",
        "TopBarArmoryBackground",
        "TopBarPlusBackground",
        "TopBarArmoryHover",
        "TopBarNotificationsHover",
        "TopBarPlusHover",
        "ShardsButton",
        "RankedSection",
        "DOTAPlus",
        "FriendList",
    ] {
        if cap.ui.panels.iter().any(|p| p.id == forbidden) {
            errs.push(format!(
                "out-of-scope Dashboard panel {forbidden} must not be mounted"
            ));
        }
    }
    // Ensure all 4 queue cards have non-zero size and fit inside the viewport.
    let vw_q6 = (cap.meta.viewport[0] as i32) * 64;
    let vh_q6 = (cap.meta.viewport[1] as i32) * 64;
    for card_id in [
        "solo_mid_unranked",
        "all_pick_unranked",
        "solo_mid",
        "all_pick",
    ] {
        if let Some(card) = find_panel(&cap.ui.panels, card_id)
            && (card.rect_q6[2] <= 0
                || card.rect_q6[3] <= 0
                || card.rect_q6[0] < -64
                || card.rect_q6[1] < -64
                || card.rect_q6[0] + card.rect_q6[2] > vw_q6 + 64
                || card.rect_q6[1] + card.rect_q6[3] > vh_q6 + 64)
        {
            errs.push(format!(
                "Home queue card {card_id} has invalid/clipped rect {:?} in viewport {:?}",
                card.rect_q6, cap.meta.viewport
            ));
        }
    }
    // No unresolved `#token` strings visible on the Dashboard.
    let raw_token = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.visible)
        .filter_map(|p| p.text.as_deref())
        .find(|t| t.starts_with('#'));
    if let Some(tok) = raw_token {
        errs.push(format!("Dashboard rendered unresolved token {tok:?}"));
    }
    if cap.ui.scene_panel_regions.is_empty() {
        errs.push(
            "Dashboard should pack at least one <DOTAScenePanel> (BackgroundMap) into the dynamic scene atlas"
                .into(),
        );
    }
    errs
}

fn verify_menu_dashboard_popup_blur(cap: &FrameCapture) -> Vec<String> {
    let mut errs = verify_menu_dashboard_home_play_replays(cap);
    if !cap
        .ui
        .panels
        .iter()
        .any(|p| p.classes.iter().any(|c| c == "PopupBackgroundBlur"))
    {
        errs.push("Dashboard root missing PopupBackgroundBlur class".into());
    }
    // Blur either captures #DashboardForeground into a blur region cleanly OR falls back to sharp
    // cleanly; total rendered quads across main + blur regions must never vanish.
    let blur_quads: usize = cap
        .ui
        .blur_regions
        .iter()
        .map(|r| r.quad_count as usize)
        .sum();
    let total_quads = cap.ui.quad_count + blur_quads;
    if total_quads < 50 {
        errs.push(format!(
            "PopupBackgroundBlur must never vanish dashboard quads (main={}, blur_regions={} quads={})",
            cap.ui.quad_count,
            cap.ui.blur_regions.len(),
            blur_quads
        ));
    }
    errs
}

fn verify_menu_settings_video_and_hotkeys(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.ui.quad_count == 0 {
        errs.push("Settings modal emitted 0 UI quads".into());
    }
    for required in [
        "SettingsContainer",
        "VSyncToggle",
        "HotkeysSection",
        "OptionsSection",
        "AudioSection",
        "GraphicsSection",
        "AbilityBarSettings",
        "DisplayModeDropDown",
        "MinimapPreview",
    ] {
        if !cap.ui.panels.iter().any(|p| p.id == required) {
            errs.push(format!("missing full stock Settings panel {required}"));
        }
    }
    // They are mounted and would do nothing, so nobody gets to see them.
    for idle in [
        "UseNativeResolution",
        "UseCustomResolution",
        "UseBasicVideoButton",
        "UseAdvancedVideoButton",
        "VideoPresetsSlider",
        "NormalMapToggle",
        "GrassToggle",
        "FSRToggle",
    ] {
        if cap.ui.panels.iter().any(|p| p.id == idle && p.visible) {
            errs.push(format!("Settings panel {idle} is offered and does nothing"));
        }
    }
    for forbidden in [
        "NewSection",
        "LabsSection",
        "AccountSection",
        "ReloadPageButton",
    ] {
        if cap.ui.panels.iter().any(|p| p.id == forbidden) {
            errs.push(format!(
                "Valve online/debug chrome {forbidden} must not be mounted in Settings"
            ));
        }
    }
    let by_slot = panel_slot_map(&cap.ui.panels);
    if let Some(vsync) = find_panel(&cap.ui.panels, "VSyncToggle") {
        let has_tickbox = cap.ui.panels.iter().any(|p| {
            p.visible
                && p.classes.iter().any(|c| c == "TickBox")
                && is_descendant_of(p, vsync.slot, &by_slot)
        });
        if !has_tickbox {
            errs.push("VSyncToggle should display a visible .TickBox child".into());
        }
    } else {
        errs.push(
            "VSyncToggle should be visible in Video section when native capabilities enabled"
                .into(),
        );
    }
    if let (Some(container), Some(body)) = (
        find_panel(&cap.ui.panels, "SettingsContainer"),
        find_panel(&cap.ui.panels, "SettingsBody"),
    ) {
        let container_right = container.rect_q6[0] + container.rect_q6[2];
        for p in &cap.ui.panels {
            if p.visible
                && p.rect_q6[2] > 0
                && is_descendant_of(p, body.slot, &by_slot)
                && (p.rect_q6[0] + p.rect_q6[2]).min(p.clip_q6[0] + p.clip_q6[2])
                    > container_right + 128
            {
                errs.push(format!(
                    "Settings panel {:?} ({}) overflows #SettingsContainer right edge ({} > {})",
                    p.id,
                    p.kind,
                    (p.rect_q6[0] + p.rect_q6[2]).min(p.clip_q6[0] + p.clip_q6[2]),
                    container_right
                ));
                break;
            }
        }
    }
    // Modal compositing invariant: outer backdrop margins around #SettingsContainer must be
    // opaque (alpha == 255) and darkened/blurred Dashboard backdrop (never transparent or solid white).
    let w = cap.image.width as usize;
    let h = cap.image.height as usize;
    if w >= 32 && h >= 32 && cap.rgba8.len() == w * h * 4 {
        for (cx, cy) in [(8, 8), (w - 9, 8), (8, h - 9), (w - 9, h - 9)] {
            let off = (cy * w + cx) * 4;
            let px = &cap.rgba8[off..off + 4];
            if px[3] != 255 {
                errs.push(format!(
                    "Settings modal outer margin pixel ({cx},{cy}) must be opaque (alpha==255), got {px:?}"
                ));
            }
            if px[0] >= 220 && px[1] >= 220 && px[2] >= 220 {
                errs.push(format!(
                    "Settings modal outer margin pixel ({cx},{cy}) is white ({px:?}) instead of dimmed blurred backdrop"
                ));
            }
        }
    }
    let has_raw_token = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.visible)
        .filter_map(|p| p.text.as_deref())
        .any(|t| t.starts_with('#'));
    if has_raw_token {
        errs.push("Settings modal rendered an unresolved #token string".into());
    }
    errs
}

fn verify_menu_settings_section_common(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.ui.quad_count == 0 {
        errs.push("Settings modal emitted 0 UI quads".into());
    }
    for required in [
        "SettingsContainer",
        "SettingsBody",
        "HotkeysSection",
        "OptionsSection",
        "AudioSection",
        "GraphicsSection",
    ] {
        if !cap.ui.panels.iter().any(|p| p.id == required) {
            errs.push(format!("missing full stock Settings panel {required}"));
        }
    }
    let has_raw_token = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.visible)
        .filter_map(|p| p.text.as_deref())
        .any(|t| t.starts_with('#'));
    if has_raw_token {
        errs.push("Settings modal rendered an unresolved #token string".into());
    }
    errs
}

fn verify_menu_settings_over_hud(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.ui.quad_count == 0 {
        errs.push("Settings-over-HUD emitted 0 UI quads".into());
    }
    if cap.world.units.is_empty() {
        errs.push("Settings-over-HUD must be staged over a live Match world".into());
    }
    if cap.gpu.draw_count == 0 {
        errs.push("Settings-over-HUD must still render the 3D match world behind the modal".into());
    }
    if cap.ui.complex_clips > 224 {
        errs.push(format!(
            "ModalOverHud complex_clips headroom exceeded: {} > 224 (cap=256)",
            cap.ui.complex_clips
        ));
    }
    for required in ["SettingsContainer", "SettingsBody", "HotkeysSection"] {
        if find_panel(&cap.ui.panels, required).is_none() {
            errs.push(format!(
                "missing visible Settings panel {required} in ModalOverHud"
            ));
        }
    }
    let has_raw_token = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.visible)
        .filter_map(|p| p.text.as_deref())
        .any(|t| t.starts_with('#'));
    if has_raw_token {
        errs.push("Settings-over-HUD modal rendered an unresolved #token string".into());
    }
    errs
}

fn verify_menu_hero_pick_and_draft(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.ui.quad_count == 0 {
        errs.push("Hero Pick screen emitted 0 UI quads".into());
    }
    for required in [
        "HeroGrid",
        "Footer",
        "Filters",
        "CarryButton",
        "SupportButton",
        "MeleeButton",
        "RangedButton",
        "Complexity1Button",
        "HeroSelectionText",
        "GameModeLabel",
        "PickModePickPhase",
        "HeroPickMinimap",
        "Chat",
        "ChatInput",
        "RandomButton",
        "HeroInspect",
        "LockInButton",
        "ClockLabel",
        "TeamPickSlot0",
        "TeamPickSlot1",
        "TeamPickSlot5",
        "CategoryStrength",
        "CategoryAgility",
        "CategoryIntelligence",
        "CategoryAll",
    ] {
        if find_panel(&cap.ui.panels, required).is_none() {
            errs.push(format!("missing visible Hero Pick panel {required}"));
        }
    }
    let hero_portraits_rendered = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.visible && p.id == "HeroImage" && p.has_image)
        .count();
    if hero_portraits_rendered < 100 {
        errs.push(format!(
            "expected >= 100 visible hero portraits across full Hero Pick grid, got {hero_portraits_rendered}"
        ));
    }
    if let Some(banner) = find_panel(&cap.ui.panels, "HeroSelectionText") {
        let text = banner.text.as_deref().unwrap_or("");
        if text.is_empty() || text.starts_with('#') || text.contains('{') || banner.opacity_q16 <= 0
        {
            errs.push(format!(
                "expected visible localized #HeroSelectionText banner, got text={text:?} opacity={}",
                banner.opacity_q16
            ));
        }
    }
    let has_pregame_chat = cap.ui.panels.iter().any(|p| {
        p.visible
            && p.id == "ChatLine0"
            && p.text
                .as_deref()
                .is_some_and(|t| t.contains("Player2") && t.contains("offlane"))
    });
    if !has_pregame_chat {
        errs.push("expected visible pre-game team chat line in DOTAChat#Chat".into());
    }
    let has_unresolved = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.visible)
        .filter_map(|p| p.text.as_deref())
        .any(|t| t.starts_with('#') || t.contains("{s:") || t.contains("{d:"));
    if has_unresolved {
        errs.push("Hero Pick rendered an unresolved #token or {s:/{d: placeholder".into());
    }
    let inspect_name = find_panel(&cap.ui.panels, "HeroInspectHeroName")
        .and_then(|p| p.text.as_deref())
        .unwrap_or("");
    if inspect_name.is_empty() || inspect_name.contains('{') || inspect_name.starts_with('#') {
        errs.push(format!(
            "expected localized HeroInspectHeroName after clicking hero card, got {inspect_name:?}"
        ));
    }
    if cap.ui.scene_panel_regions.is_empty() {
        errs.push(
            "Hero Pick screen should pack <DOTAScenePanel> (PregameBG) into the dynamic scene atlas"
                .into(),
        );
    }
    let by_slot = panel_slot_map(&cap.ui.panels);
    if let (Some(inspect), Some(stats)) = (
        find_panel(&cap.ui.panels, "HeroInspect"),
        find_panel(&cap.ui.panels, "HeroStats"),
    ) {
        if stats.rect_q6[0] + stats.rect_q6[2] > inspect.rect_q6[0] + inspect.rect_q6[2] + 64 {
            errs.push(format!(
                "#HeroStats ({:?}) overflows #HeroInspect ({:?})",
                stats.rect_q6, inspect.rect_q6
            ));
        }
    } else {
        errs.push("expected visible #HeroInspect and #HeroStats after hero selection".into());
    }
    if let Some(pick_desc) = find_panel(&cap.ui.panels, "PickDescription")
        && pick_desc.opacity_q16 != 0
    {
        errs.push(format!(
            "expected #PickDescription settled to opacity 0 after 350ms, got {}",
            pick_desc.opacity_q16
        ));
    }
    if let Some(health_row) = find_panel(&cap.ui.panels, "HealthRow") {
        let has_hp_digits = cap.ui.panels.iter().any(|p| {
            p.visible
                && p.kind == "Label"
                && p.text
                    .as_deref()
                    .is_some_and(|t| t.chars().any(|c| c.is_ascii_digit()))
                && is_descendant_of(p, health_row.slot, &by_slot)
        });
        if !has_hp_digits {
            errs.push("expected non-empty HP numbers inside #HealthRow".into());
        }
        // #HeroAbilities must sit cleanly above #HealthRow without vertical overlap.
        if let Some(abilities) = find_panel(&cap.ui.panels, "HeroAbilities") {
            let ab_bottom = abilities.rect_q6[1] + abilities.rect_q6[3];
            if ab_bottom > health_row.rect_q6[1] + 64 {
                errs.push(format!(
                    "#HeroAbilities bottom ({ab_bottom}) overlaps #HealthRow top ({})",
                    health_row.rect_q6[1]
                ));
            }
        }
    } else {
        errs.push("expected visible #HealthRow inside #HeroInspect".into());
    }
    // #HeroPickMinimap must preserve 1:1 square aspect (un-squished).
    if let Some(mm) = find_panel(&cap.ui.panels, "HeroPickMinimap") {
        let [w, h] = [mm.rect_q6[2], mm.rect_q6[3]];
        if w <= 0 || h <= 0 || (w - h).abs() > 128 {
            errs.push(format!(
                "expected square #HeroPickMinimap (width == height), got rect {:?}",
                mm.rect_q6
            ));
        }
    }
    // Local player's clicked-but-unpicked hero card must mark TeamPickSlot0 with .HeroPickTentative.
    if let Some(slot0) = find_panel(&cap.ui.panels, "TeamPickSlot0")
        && !slot0.classes.iter().any(|c| c == "HeroPickTentative")
    {
        errs.push(format!(
            "expected local player TeamPickSlot0 to have .HeroPickTentative after card click, got {:?}",
            slot0.classes
        ));
    }
    errs
}

static RICH_HUD_REPLAY: OnceLock<(Vec<u8>, u32)> = OnceLock::new();

fn rich_hud_replay() -> &'static (Vec<u8>, u32) {
    RICH_HUD_REPLAY.get_or_init(|| {
        let scratch = Scratch::new("rich_hud_capture");
        let path = scratch.join("match.drp");
        let capture_tick;
        {
            let server = crate::Server::solo_cheats_recording(path.clone());
            let [mut radiant, mut dire] = server.playing([HeroId::AXE, HeroId::PUDGE]);

            // Give Radiant Axe Lv20 (unlocks both Courier Burst @ Lv10 and Courier Shield @ Lv20),
            // learn Berserker's Call + Culling Blade (ally Ult Ready!),
            // grant gold + Tango/Magic Wand + 4 Rapiers for fast deterministic combat kill,
            // and give Dire Pudge buyback gold.
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::Levels { count: 19 })));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::Gold {
                    amount: dotaoss_proto::CheatGold::of::<2500>(),
                }),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Setup(Cheat::Gold {
                    amount: dotaoss_proto::CheatGold::of::<1500>(),
                }),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(ds, Action::Learn(AbilitySlot::of::<0>())));
            for key in [
                "item_tango",
                "item_magic_wand",
                "item_rapier",
                "item_rapier",
                "item_rapier",
                "item_rapier",
            ] {
                if let Some(item) = ItemId::from_key(key) {
                    let rs = radiant.frame().presented();
                    radiant.act(Input::Play(rs, Action::Setup(Cheat::Item { item })));
                }
            }
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::Teleport {
                    at: Vec2::from_ints(MID_CENTER, MID_CENTER),
                }),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Setup(Cheat::Teleport {
                    at: Vec2::from_ints(MID_CENTER - 60, MID_CENTER - 60),
                }),
            ));
            for _ in 0..3 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Learn(AbilitySlot::of::<0>())));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Learn(AbilitySlot::of::<3>())));
            for _ in 0..2 {
                crate::Client::step(&mut radiant, &mut dire);
            }

            // Kill Dire Pudge deterministically in combat, then cast Berserker's Call so at
            // `capture_tick` Dire Pudge is dead with respawn + buyback ready while Radiant Axe
            // is alive with Culling Blade ready and active armor buff.
            if let Some(pudge_id) = radiant
                .frame()
                .snapshot()
                .units
                .iter()
                .find(|u| u.team == Team::Dire && u.kind == UnitKind::Hero)
                .map(|u| u.id)
            {
                let rs = radiant.frame().presented();
                radiant.act(Input::Play(rs, Action::Attack(Target::Unit(pudge_id))));
            }
            let mut pudge_died = false;
            for _ in 0..90 {
                crate::Client::step(&mut radiant, &mut dire);
                if radiant
                    .frame()
                    .players()
                    .iter()
                    .any(|p| p.team == Team::Dire && !p.respawn_left.is_zero())
                {
                    pudge_died = true;
                    break;
                }
            }
            assert!(
                pudge_died,
                "rich_hud_replay expected Radiant Axe to kill Dire Pudge"
            );
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Cast(AbilitySlot::of::<0>(), Target::None),
            ));
            for _ in 0..10 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            capture_tick = radiant.frame().header().tick;
            assert!(
                radiant
                    .frame()
                    .players()
                    .iter()
                    .any(|p| p.team == Team::Dire && !p.respawn_left.is_zero()),
                "Dire Pudge must still be dead at rich_hud_replay capture_tick={capture_tick}"
            );
            for _ in 0..15 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            radiant.act(Input::Leave);
            dire.act(Input::EndTurn);
            radiant.until("rich capture replay ended", |app| {
                matches!(app.phase(), Phase::Ended(_))
            });
        }
        let bytes = fs::read(&path).expect("read rich HUD replay");
        (bytes, capture_tick)
    })
}

fn rich_spec(
    id: &str,
    pack: &Path,
    perspective: CapturePerspective,
    camera: CameraTarget,
) -> FrameSpec {
    let (bytes, tick) = rich_hud_replay();
    FrameSpec {
        id: id.to_owned(),
        scene: CaptureScene::Match,
        replay_path: None,
        replay_bytes: Some(bytes.clone()),
        pack_dir: pack.to_path_buf(),
        tick: *tick,
        play_from_tick: None,
        fraction_q16: 0,
        perspective,
        viewport: DEFAULT_VIEWPORT,
        camera,
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn verify_menu_settings_options(cap: &FrameCapture) -> Vec<String> {
    let mut errs = verify_menu_settings_section_common(cap);
    let has_thumb = cap
        .ui
        .panels
        .iter()
        .any(|p| p.visible && p.id == "ScrollThumb" && p.rect_q6[3] > 0 && p.quad_count > 0);
    if !has_thumb {
        errs.push(
            "expected visible synthesized #ScrollThumb on scrollable Settings Options column"
                .into(),
        );
    }
    errs
}

fn build_hud_topbar_live_player_ult_diamond(_replay: &Path, pack: &Path) -> FrameSpec {
    rich_spec(
        "hud_topbar_live_player_ult_diamond",
        pack,
        CapturePerspective::Radiant,
        CameraTarget::FocusSeat(0),
    )
}

fn verify_hud_topbar_live_player_ult_diamond(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let by_slot = panel_slot_map(&cap.ui.panels);
    if cap.ui.panels.iter().any(|p| {
        p.kind == "DOTAHud"
            && p.classes
                .iter()
                .any(|c| c == "IsLocalPlayerSpectatingAllTeams")
    }) {
        errs.push("expected IsLocalPlayerSpectatingAllTeams absent in Radiant team view".into());
    }
    if let Some(rad0) = find_panel(&cap.ui.panels, "RadiantPlayer0") {
        for bar in ["HealthBar", "ManaBar"] {
            if let Some(p) = cap
                .ui
                .panels
                .iter()
                .find(|p| p.visible && p.id == bar && is_descendant_of(p, rad0.slot, &by_slot))
                && p.opacity_q16 != 0
            {
                errs.push(format!(
                    "expected allied TopBar {bar} hidden without Alt (opacity 0), got {}",
                    p.opacity_q16
                ));
            }
        }
        let ult_ready = cap.ui.panels.iter().any(|p| {
            p.visible
                && p.id == "TopBarUltIndicator"
                && is_descendant_of(p, rad0.slot, &by_slot)
                && p.classes.iter().any(|c| c == "UltLearned")
                && p.classes.iter().any(|c| c == "UltReady")
                && p.opacity_q16 == 65536
        });
        if !ult_ready {
            errs.push("expected visible allied #TopBarUltIndicator with .UltLearned.UltReady and opacity 65536".into());
        }
    } else {
        errs.push("missing visible RadiantPlayer0 in TopBar".into());
    }
    if let Some(dire0) = find_panel(&cap.ui.panels, "DirePlayer0") {
        if !dire0.classes.iter().any(|c| c == "EnemyTeam") {
            errs.push("expected .EnemyTeam on DirePlayer0 in Radiant perspective".into());
        }
        for id in ["HealthBar", "ManaBar", "TopBarUltIndicator"] {
            if let Some(p) = cap
                .ui
                .panels
                .iter()
                .find(|p| p.visible && p.id == id && is_descendant_of(p, dire0.slot, &by_slot))
                && p.opacity_q16 != 0
            {
                errs.push(format!(
                    "expected enemy TopBar {id} hidden (opacity 0), got {}",
                    p.opacity_q16
                ));
            }
        }
    }
    // Verify all 10 TopBar player-color strips (#PlayerColor) exist. The first place of a side has a
    // hero and its PlayerColor0..9 class, and those that nobody has are without one.
    for idx in 0..10 {
        let slot_id = if idx < 5 {
            format!("RadiantPlayer{idx}")
        } else {
            format!("DirePlayer{}", idx - 5)
        };
        let color_cls = format!("PlayerColor{idx}");
        if let Some(slot) = find_panel(&cap.ui.panels, &slot_id) {
            let colors = slot.classes.iter().filter(|c| c.starts_with("PlayerColor"));
            let colors: Vec<_> = colors.map(String::as_str).collect();
            let expected: &[&str] = if idx % 5 == 0 { &[&color_cls] } else { &[] };
            if colors != expected {
                errs.push(format!(
                    "expected {expected:?} on TopBar #{slot_id}, got {colors:?}"
                ));
            }
            let has_strip = cap.ui.panels.iter().any(|p| {
                p.visible
                    && p.id == "PlayerColor"
                    && is_descendant_of(p, slot.slot, &by_slot)
                    && p.rect_q6[2] > 20 * 64
                    && p.rect_q6[3] >= 2 * 64
            });
            if !has_strip {
                errs.push(format!(
                    "expected visible #PlayerColor strip inside #{slot_id}"
                ));
            }
        } else {
            errs.push(format!("missing TopBar slot #{slot_id}"));
        }
    }
    // Verify all 4 Lv20+ courier buttons (Select, Burst, Shield, Deliver) are visible & right-aligned.
    if let Some(courier) = find_panel(&cap.ui.panels, "courier") {
        for btn_id in [
            "SelectCourierButton",
            "CourierBurstButton",
            "CourierShieldButton",
            "DeliverItemsButton",
        ] {
            if find_panel(&cap.ui.panels, btn_id).is_none() {
                errs.push(format!("expected visible #{btn_id} in Lv20+ courier bar"));
            }
        }
        if let Some(deliver) = find_panel(&cap.ui.panels, "DeliverItemsButton") {
            let courier_right = i64::from(courier.rect_q6[0]) + i64::from(courier.rect_q6[2]);
            let deliver_right = i64::from(deliver.rect_q6[0]) + i64::from(deliver.rect_q6[2]);
            let right_gap_px = (courier_right - deliver_right) / 64;
            if !(0..=10).contains(&right_gap_px) {
                errs.push(format!(
                    "expected #DeliverItemsButton right-aligned inside #courier (gap 0..=10px), got {right_gap_px}px"
                ));
            }
        }
    } else {
        errs.push("missing visible #courier in live player TopBar capture".into());
    }
    errs
}

fn build_hud_topbar_alt_held_bars(_replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = rich_spec(
        "hud_topbar_alt_held_bars",
        pack,
        CapturePerspective::Radiant,
        CameraTarget::FocusSeat(0),
    );
    let mut alt = KeyStep::down("AltLeft", 250_000_000);
    alt.alt = true;
    spec.key_steps.push(alt);
    spec
}

fn verify_hud_topbar_alt_held_bars(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let by_slot = panel_slot_map(&cap.ui.panels);
    if let Some(rad0) = find_panel(&cap.ui.panels, "RadiantPlayer0") {
        for bar in ["HealthBar", "ManaBar"] {
            let shown = cap.ui.panels.iter().any(|p| {
                p.visible
                    && p.id == bar
                    && is_descendant_of(p, rad0.slot, &by_slot)
                    && p.opacity_q16 == 65536
            });
            if !shown {
                errs.push(format!(
                    "expected allied TopBar {bar} visible (opacity 65536) while Alt is held"
                ));
            }
        }
    } else {
        errs.push("missing visible RadiantPlayer0 in Alt-held TopBar".into());
    }
    if let Some(dire0) = find_panel(&cap.ui.panels, "DirePlayer0") {
        for id in ["HealthBar", "ManaBar", "TopBarUltIndicator"] {
            if let Some(p) = cap
                .ui
                .panels
                .iter()
                .find(|p| p.visible && p.id == id && is_descendant_of(p, dire0.slot, &by_slot))
                && p.opacity_q16 != 0
            {
                errs.push(format!(
                    "expected enemy TopBar {id} STILL hidden (opacity 0) while Alt is held, got {}",
                    p.opacity_q16
                ));
            }
        }
    }
    for empty_slot in [
        "RadiantPlayer1",
        "RadiantPlayer2",
        "RadiantPlayer3",
        "RadiantPlayer4",
        "DirePlayer1",
        "DirePlayer2",
        "DirePlayer3",
        "DirePlayer4",
    ] {
        if let Some(slot) = find_panel(&cap.ui.panels, empty_slot) {
            for bar in ["HealthBar", "ManaBar"] {
                if cap
                    .ui
                    .panels
                    .iter()
                    .any(|p| p.visible && p.id == bar && is_descendant_of(p, slot.slot, &by_slot))
                {
                    errs.push(format!(
                        "empty TopBar {empty_slot} must NOT render visible #{bar} while Alt is held"
                    ));
                }
            }
        }
    }
    if let Some(surplus) = find_panel(&cap.ui.panels, "BuybackGoldSurplus") {
        let text = surplus.text.as_deref().unwrap_or("");
        if !text.ends_with(')') || !text.chars().any(|c| c.is_ascii_digit()) {
            errs.push(format!(
                "expected Alt-held #BuybackGoldSurplus to show full digits + ')', got {text:?}"
            ));
        }
    } else {
        errs.push("expected visible Alt-held #BuybackGoldSurplus label".into());
    }
    errs
}

fn build_hud_death_allied_buyback(_replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = rich_spec(
        "hud_death_allied_buyback",
        pack,
        CapturePerspective::Dire,
        CameraTarget::FocusSeat(1),
    );
    // Settle 250ms so TopBar's 0.2s `#RespawnTimer` transition finishes cleanly.
    spec.pointer_steps
        .push(PointerStep::move_pixel([640, 200], 250_000_000));
    spec
}

fn verify_hud_death_allied_buyback(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let by_slot = panel_slot_map(&cap.ui.panels);
    if !find_panel(&cap.ui.panels, "center_block")
        .is_some_and(|p| p.classes.iter().any(|c| c == "UnitDead"))
    {
        errs.push("expected .UnitDead on #center_block for dead allied hero".into());
    }
    if let Some(dp) = find_panel(&cap.ui.panels, "death_panel_buyback") {
        for cls in ["Dead", "ValidUnit", "ShowRespawnLabel", "BuybackVisible"] {
            if !dp.classes.iter().any(|c| c == cls) {
                errs.push(format!(
                    "expected .{cls} on #death_panel_buyback for allied dead hero, got {:?}",
                    dp.classes
                ));
            }
        }
    } else {
        errs.push("expected visible #death_panel_buyback for allied dead hero".into());
    }
    if !find_panel(&cap.ui.panels, "RespawnLabel")
        .and_then(|p| p.text.as_deref())
        .is_some_and(|t| t.chars().any(|c| c.is_ascii_digit()))
    {
        errs.push("expected countdown digits in #RespawnLabel".into());
    }
    if find_panel(&cap.ui.panels, "BuybackButton").is_none() {
        errs.push("expected visible #BuybackButton for allied dead hero".into());
    }
    if !find_panel(&cap.ui.panels, "BuybackCostLabel")
        .and_then(|p| p.text.as_deref())
        .is_some_and(|t| t.chars().any(|c| c.is_ascii_digit()))
    {
        errs.push("expected gold digits in #BuybackCostLabel".into());
    }
    if let Some(dire0) = find_panel(&cap.ui.panels, "DirePlayer0") {
        if !dire0.classes.iter().any(|c| c == "Dead") {
            errs.push("expected .Dead on DirePlayer0 in TopBar".into());
        }
        let bb_ready = cap.ui.panels.iter().any(|p| {
            p.visible
                && p.id == "RespawnContainer"
                && is_descendant_of(p, dire0.slot, &by_slot)
                && p.classes.iter().any(|c| c == "BuybackReady")
        });
        if !bb_ready {
            errs.push("expected .BuybackReady on DirePlayer0 #RespawnContainer for allied dead hero with gold".into());
        }
    }
    errs
}

fn build_hud_death_enemy_fow_safe(_replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = rich_spec(
        "hud_death_enemy_fow_safe",
        pack,
        CapturePerspective::Radiant,
        CameraTarget::FocusSeat(1),
    );
    // Settle 250ms so TopBar's 0.2s `#RespawnTimer` transition finishes cleanly.
    spec.pointer_steps
        .push(PointerStep::move_pixel([640, 200], 250_000_000));
    spec
}

fn verify_hud_death_enemy_fow_safe(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let by_slot = panel_slot_map(&cap.ui.panels);
    if !find_panel(&cap.ui.panels, "center_block")
        .is_some_and(|p| p.classes.iter().any(|c| c == "UnitDead"))
    {
        errs.push("expected .UnitDead on #center_block when inspecting dead enemy hero".into());
    }
    if let Some(dp) = find_panel(&cap.ui.panels, "death_panel_buyback") {
        if !dp.classes.iter().any(|c| c == "Dead") {
            errs.push("expected .Dead on #death_panel_buyback for dead enemy".into());
        }
        if dp.classes.iter().any(|c| c == "BuybackVisible") {
            errs.push(
                "FoW violation: #death_panel_buyback leaked .BuybackVisible for dead enemy".into(),
            );
        }
    } else {
        errs.push("expected visible #death_panel_buyback respawn countdown for dead enemy".into());
    }
    if find_panel(&cap.ui.panels, "BuybackButton").is_some() {
        errs.push("FoW violation: #BuybackButton must NOT be visible for dead enemy".into());
    }
    if find_panel(&cap.ui.panels, "health_mana")
        .is_some_and(|p| p.classes.iter().any(|c| c == "ValidUnit"))
    {
        errs.push(
            "FoW violation: #health_mana must NOT show ValidUnit stats for FoW-hidden dead enemy"
                .into(),
        );
    }
    if let Some(dire0) = find_panel(&cap.ui.panels, "DirePlayer0") {
        if !dire0.classes.iter().any(|c| c == "Dead")
            || !dire0.classes.iter().any(|c| c == "EnemyTeam")
        {
            errs.push(format!(
                "expected .Dead and .EnemyTeam on dead enemy DirePlayer0, got {:?}",
                dire0.classes
            ));
        }
        let leaked_bb = cap.ui.panels.iter().any(|p| {
            p.visible
                && p.id == "RespawnContainer"
                && is_descendant_of(p, dire0.slot, &by_slot)
                && p.classes.iter().any(|c| c == "BuybackReady")
        });
        if leaked_bb {
            errs.push("FoW violation: leaked .BuybackReady on dead enemy DirePlayer0".into());
        }
    }
    errs
}

fn build_hud_shop_basics_green_use_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_shop_basics_green_use_tooltip".to_owned();
    push_click(
        &mut spec.pointer_steps,
        &["quickbuy", "ShopButton"],
        false,
        false,
        250_000_000,
    );
    push_click(
        &mut spec.pointer_steps,
        &["shop", "GridBasicItemsCategory", "@first:DOTAShopItem"],
        false,
        false,
        50_000_000,
    );
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["shop", "GridBasicItemsCategory", "@first:DOTAShopItem"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn verify_hud_shop_basics_green_use_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if find_panel(&cap.ui.panels, "GridBasicItemsCategory").is_none() {
        errs.push("expected visible #GridBasicItemsCategory on Basics tab".into());
    }
    verify_tooltip_common(cap, "DOTATooltipAbility", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
    }
    let has_consumable = cap.ui.panels.iter().any(|p| {
        p.visible
            && p.id == "DOTATooltipAbilityWindow"
            && p.classes.iter().any(|c| c == "IsItem")
            && p.classes.iter().any(|c| c == "Consumable")
    });
    if !has_consumable {
        errs.push(
            "expected .IsItem.Consumable (green Use: styling) on Basics consumable tooltip".into(),
        );
    }
    if !find_panel(&cap.ui.panels, "DescHeader0")
        .is_some_and(|p| p.classes.iter().any(|c| c == "Active"))
    {
        errs.push("expected styled .Active DescHeader0 on Basics consumable tooltip".into());
    }
    errs
}

fn build_hud_shop_neutrals_tab(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_shop_neutrals_tab".to_owned();
    push_click(
        &mut spec.pointer_steps,
        &["quickbuy", "ShopButton"],
        false,
        false,
        250_000_000,
    );
    push_click(
        &mut spec.pointer_steps,
        &["shop", "GridNeutralsTab"],
        false,
        false,
        250_000_000,
    );
    push_click(
        &mut spec.pointer_steps,
        &["shop", "ViewAllButton"],
        false,
        false,
        250_000_000,
    );
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["shop", "GridNeutralsCategory", "@first:DOTAShopItem"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn verify_hud_shop_neutrals_tab(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let by_slot: std::collections::BTreeMap<u32, &PanelSnapshot> =
        cap.ui.panels.iter().map(|p| (p.slot, p)).collect();
    if let Some(cat) = find_panel(&cap.ui.panels, "GridNeutralsCategory") {
        if !cat.classes.iter().any(|c| c == "ShowAllNeutralItems") {
            errs.push(
                "expected .ShowAllNeutralItems on #GridNeutralsCategory after clicking #ViewAllButton"
                    .into(),
            );
        }
        let shop_items: Vec<&PanelSnapshot> = cap
            .ui
            .panels
            .iter()
            .filter(|p| {
                p.visible && p.kind == "DOTAShopItem" && is_descendant_of(p, cat.slot, &by_slot)
            })
            .collect();
        if shop_items.len() < 12 {
            errs.push(format!(
                "expected at least 12 visible neutral DOTAShopItem panels under #GridNeutralsCategory, got {}",
                shop_items.len()
            ));
        }
        let mut bound_icons = 0usize;
        let mut unbound_icons = 0usize;
        let mut non_blank_icons = 0usize;
        for item in &shop_items {
            let img = cap.ui.panels.iter().find(|p| {
                p.visible
                    && (p.kind == "DOTAItemImage" || p.id == "ItemImage")
                    && is_descendant_of(p, item.slot, &by_slot)
            });
            match img {
                Some(icon) if icon.has_image && icon.image_dimensions.is_some() => {
                    bound_icons += 1;
                    let x0 = (icon.rect_q6[0].max(0) / 64) as u32;
                    let y0 = (icon.rect_q6[1].max(0) / 64) as u32;
                    let w = (icon.rect_q6[2].max(0) / 64) as u32;
                    let h = (icon.rect_q6[3].max(0) / 64) as u32;
                    if w >= 4 && h >= 4 && x0 + w <= cap.image.width && y0 + h <= cap.image.height {
                        let mut min_luma = 255.0_f64;
                        let mut max_luma = 0.0_f64;
                        for py in (y0 + 1)..(y0 + h - 1) {
                            for px in (x0 + 1)..(x0 + w - 1) {
                                let idx = ((py * cap.image.width + px) * 4) as usize;
                                let l = luma_rgb([
                                    f64::from(cap.rgba8[idx]),
                                    f64::from(cap.rgba8[idx + 1]),
                                    f64::from(cap.rgba8[idx + 2]),
                                ]);
                                min_luma = min_luma.min(l);
                                max_luma = max_luma.max(l);
                            }
                        }
                        if max_luma - min_luma > 10.0 {
                            non_blank_icons += 1;
                        }
                    }
                }
                _ => {
                    unbound_icons += 1;
                }
            }
        }
        if bound_icons < 12 || unbound_icons != 0 {
            errs.push(format!(
                "expected all visible neutral shop items to bind real cooked icons (bound={bound_icons}, unbound={unbound_icons}, total={})",
                shop_items.len()
            ));
        }
        if non_blank_icons < 12 {
            errs.push(format!(
                "expected at least 12 non-blank rendered neutral artifact icons in Shop Neutrals tab, got {non_blank_icons}"
            ));
        }
    } else {
        errs.push("expected visible #GridNeutralsCategory after clicking #GridNeutralsTab".into());
    }
    for tier in 1..=dotaoss_core::NEUTRAL_CRAFTING.tiers.len() {
        let want = format!("Tier {tier}");
        let found = cap.ui.panels.iter().any(|p| {
            p.visible
                && p.text
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case(&want))
        });
        if !found {
            errs.push(format!("expected visible neutral tier label {want:?}"));
        }
    }
    verify_tooltip_common(cap, "DOTATooltipNeutralItem", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
    }
    errs
}

fn build_hud_hover_innate_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_hover_innate_tooltip".to_owned();
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["center_block", "InnateIcon"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn verify_hud_hover_innate_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipInnate", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
        if tip.opacity_q16 != 65536 {
            errs.push(format!(
                "expected settled innate tooltip opacity 65536, got {}",
                tip.opacity_q16
            ));
        }
    }
    errs
}

fn build_hud_hover_aghs_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_hover_aghs_tooltip".to_owned();
    spec.pointer_steps.push(PointerStep::hover_panel(
        &[
            "center_block",
            "@first:DOTAAghsStatusDisplay",
            "AghsStatusScepter",
        ],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn verify_hud_hover_aghs_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipAghsStatus", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
        let joined = tip.body_texts.join(" ").to_ascii_uppercase();
        if !joined.contains("AGHANIM") {
            errs.push(format!(
                "expected Aghs Scepter tooltip to mention AGHANIM, got {:?}",
                tip.body_texts
            ));
        }
    }
    errs
}

fn build_hud_hover_buff_tooltip(_replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = rich_spec(
        "hud_hover_buff_tooltip",
        pack,
        CapturePerspective::Radiant,
        CameraTarget::FocusSeat(0),
    );
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["buffs", "@first:DOTABuff"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn verify_hud_hover_buff_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipBuff", &mut errs);
    verify_all_visible_buffs_have_images(cap, &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        for line in &tip.body_texts {
            if let Some(tok) = find_unexpanded_percent_token(line) {
                errs.push(format!(
                    "unexpanded buff special/modifier token {tok:?} in tooltip text {line:?}"
                ));
            }
            if line.contains("{s:") || line.contains("{d:") {
                errs.push(format!(
                    "unresolved dialog variable in buff tooltip: {:?}",
                    tip.body_texts
                ));
            }
        }
        if tip.opacity_q16 != 65536 {
            errs.push(format!(
                "expected settled buff tooltip opacity 65536, got {}",
                tip.opacity_q16
            ));
        }
    }
    errs
}

fn verify_all_visible_buffs_have_images(cap: &FrameCapture, errs: &mut Vec<String>) {
    let by_slot = panel_slot_map(&cap.ui.panels);
    for panel in &cap.ui.panels {
        if !panel.visible || panel.kind != "DOTABuff" {
            continue;
        }
        let has_img = cap.ui.panels.iter().any(|p| {
            p.visible
                && p.id == "BuffImage"
                && p.has_image
                && is_descendant_of(p, panel.slot, &by_slot)
        });
        if !has_img {
            errs.push(format!(
                "visible DOTABuff panel {:?} has no bound BuffImage texture (blank buff circle)",
                panel.id
            ));
        }
    }
}

fn build_hud_hover_scan_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "hud_hover_scan_tooltip",
        replay,
        pack,
        1080,
        CapturePerspective::Radiant,
        CameraTarget::FocusSeat(0),
    );
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["RadarButton"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn verify_hud_hover_scan_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipRadar", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
        if tip.opacity_q16 != 65536 {
            errs.push(format!(
                "expected settled scan tooltip opacity 65536, got {}",
                tip.opacity_q16
            ));
        }
    }
    errs
}

fn build_hud_hover_roshan_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_hover_roshan_tooltip".to_owned();
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["RoshanTimer"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn verify_hud_hover_roshan_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipRoshanTimer", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        let joined = tip.body_texts.join(" ");
        let lower = joined.to_ascii_lowercase();
        if !lower.contains("roshan") {
            errs.push(format!(
                "expected Roshan tooltip text, got {:?}",
                tip.body_texts
            ));
        }
        if !lower.contains("top") {
            errs.push(format!(
                "expected daytime pre-15:00 Roshan tooltip to name the Top pit, got {:?}",
                tip.body_texts
            ));
        }
        if joined.contains("{s:") || joined.contains("{d:") {
            errs.push(format!(
                "unresolved dialog variable in Roshan tooltip: {:?}",
                tip.body_texts
            ));
        }
    }
    errs
}

fn build_hud_hover_courier_tooltip(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "hud_hover_courier_tooltip",
        replay,
        pack,
        1260,
        CapturePerspective::Spectator,
        CameraTarget::FocusSeat(0),
    );
    spec.pointer_steps.push(PointerStep::hover_panel(
        &["quickbuy", "courier", "SelectCourierButton"],
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn verify_hud_hover_courier_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "TextTooltip", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        let joined = tip.body_texts.join(" ").to_ascii_lowercase();
        if !joined.contains("courier") {
            errs.push(format!(
                "expected Courier tooltip text to mention courier, got {:?}",
                tip.body_texts
            ));
        }
    }
    errs
}

fn build_hud_hover_topbar_ult_tooltip(_replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = rich_spec(
        "hud_hover_topbar_ult_tooltip",
        pack,
        CapturePerspective::Radiant,
        CameraTarget::FocusSeat(0),
    );
    spec.pointer_steps.push(PointerStep::panel_gesture_at(
        &["topbar", "RadiantPlayer0", "TopBarUltIndicator"],
        [50, 75],
        PointerGesture::Move,
        TOOLTIP_SETTLE_NS,
    ));
    spec
}

fn verify_hud_hover_topbar_ult_tooltip(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    verify_tooltip_common(cap, "DOTATooltipAbility", &mut errs);
    if let Some(tip) = &cap.ui.active_tooltip {
        check_no_unexpanded_percent_tokens(&tip.body_texts, &mut errs);
        let joined = tip.body_texts.join(" ").to_ascii_uppercase();
        if !joined.contains("CULLING BLADE") {
            errs.push(format!(
                "expected TopBar ult hover tooltip to show CULLING BLADE, got {:?}",
                tip.body_texts
            ));
        }
    }
    errs
}

fn build_hud_active_press_feedback(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_active_press_feedback".to_owned();
    spec.pointer_steps.push(PointerStep::panel_gesture(
        &["quickbuy", "ShopButton"],
        PointerGesture::Down,
        150_000_000,
    ));
    spec
}

fn verify_hud_active_press_feedback(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    match find_panel(&cap.ui.panels, "ShopButton") {
        Some(btn) if btn.active => {}
        Some(btn) => errs.push(format!(
            "expected #ShopButton to hold :active state under mouse-down press (hovered={}, active={}, classes={:?})",
            btn.hovered, btn.active, btn.classes
        )),
        None => errs.push("expected visible #ShopButton under :active mouse-down press".into()),
    }
    errs
}

fn build_hud_dropdown_fog_open(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_hero_mid_day_spectator(replay, pack);
    spec.id = "hud_dropdown_fog_open".to_owned();
    push_click(
        &mut spec.pointer_steps,
        &["spectator_options", "FogDropDown"],
        false,
        false,
        200_000_000,
    );
    spec
}

fn verify_hud_dropdown_fog_open(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    for id in [
        "FogDropDownDropDownMenu",
        "FogBoth",
        "FogRadiant",
        "FogDire",
    ] {
        if find_panel(&cap.ui.panels, id).is_none() {
            errs.push(format!("expected open HUD Fog dropdown panel {id:?}"));
        }
    }
    errs
}

fn build_menu_settings_dropdown_open(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_menu_settings_video_and_hotkeys(replay, pack);
    spec.id = "menu_settings_dropdown_open".to_owned();
    push_click(
        &mut spec.pointer_steps,
        &["DisplayModeDropDown"],
        false,
        false,
        200_000_000,
    );
    spec
}

fn verify_menu_settings_dropdown_open(cap: &FrameCapture) -> Vec<String> {
    let mut errs = verify_menu_settings_video_and_hotkeys(cap);
    if find_panel(&cap.ui.panels, "DisplayModeDropDownDropDownMenu").is_none() {
        errs.push("expected open Settings #DisplayModeDropDownDropDownMenu".into());
    }
    errs
}

fn build_menu_hero_pick_chat_typing_and_filter(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "menu_hero_pick_chat_typing_and_filter",
        replay,
        pack,
        0,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::HeroPick {
        captains_mode: false,
    };
    for code in ["Enter", "KeyG", "KeyL", "Space", "KeyH", "KeyF"] {
        spec.key_steps.push(KeyStep::down(code, 0));
    }
    push_click(
        &mut spec.pointer_steps,
        &["CarryButton"],
        false,
        false,
        100_000_000,
    );
    spec.pointer_steps
        .push(PointerStep::hover_panel(&["SupportButton"], 150_000_000));
    spec
}

fn verify_menu_hero_pick_chat_typing_and_filter(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let has_draft = cap
        .ui
        .panels
        .iter()
        .any(|p| p.visible && p.text.as_deref().is_some_and(|t| t.contains("gl hf")));
    if !has_draft {
        errs.push("expected active Hero Pick chat typing draft 'gl hf' inside #ChatInput".into());
    }
    match find_panel(&cap.ui.panels, "CarryButton") {
        Some(btn) if btn.selected => {}
        Some(btn) => errs.push(format!(
            "expected #CarryButton selected after clicking Carry filter (selected={}, classes={:?})",
            btn.selected, btn.classes
        )),
        None => errs.push("expected visible #CarryButton filter in Hero Pick".into()),
    }
    let hero_cards: Vec<_> = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.visible && p.classes.iter().any(|c| c == "HeroCard"))
        .collect();
    let filtered = hero_cards
        .iter()
        .filter(|p| p.classes.iter().any(|c| c == "Filtered"))
        .count();
    if filtered == 0 || filtered >= hero_cards.len() {
        errs.push(format!(
            "expected Carry filter to split HeroCards into matching and .Filtered sets (filtered={filtered}, total={})",
            hero_cards.len()
        ));
    }
    errs
}

fn build_menu_dashboard_hover_and_tabs(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = build_menu_dashboard_home_play_replays(replay, pack);
    spec.id = "menu_dashboard_hover_and_tabs".to_owned();
    push_click(
        &mut spec.pointer_steps,
        &["TopBarCollection"],
        false,
        false,
        250_000_000,
    );
    spec.pointer_steps
        .push(PointerStep::hover_panel(&["TopBarLearn"], 200_000_000));
    spec
}

fn verify_menu_dashboard_hover_and_tabs(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if find_panel(&cap.ui.panels, "TopBarRightFill").is_none() {
        errs.push("expected seamless declarative #TopBarRightFill on Dashboard TopBar".into());
    }
    if !find_panel(&cap.ui.panels, "TopBarBackground")
        .is_some_and(|p| p.classes.iter().any(|c| c == "TopBarCollection"))
    {
        errs.push("expected TopBarBackground active .TopBarCollection highlight after clicking LOBBIES tab".into());
    }
    match find_panel(&cap.ui.panels, "TopBarLearn") {
        Some(btn) if btn.hovered => {}
        Some(btn) => errs.push(format!(
            "expected #TopBarLearn hovered after hovering LADDER tab (hovered={}, classes={:?})",
            btn.hovered, btn.classes
        )),
        None => errs.push("expected visible #TopBarLearn tab in Dashboard".into()),
    }
    errs
}

fn build_hero_gpu_animation_pose_t0(_replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = rich_spec(
        "hero_gpu_animation_pose_t0",
        pack,
        CapturePerspective::Spectator,
        CameraTarget::FocusSeat(0),
    );
    spec.zoom_steps = 4;
    spec
}

fn build_hero_gpu_animation_pose_t1(_replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = rich_spec(
        "hero_gpu_animation_pose_t1",
        pack,
        CapturePerspective::Spectator,
        CameraTarget::FocusSeat(0),
    );
    spec.tick = spec.tick.saturating_add(12);
    spec.zoom_steps = 4;
    spec
}

fn verify_hero_gpu_animation_pose(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.gpu.visible_instances == 0 {
        errs.push("expected visible hero GPU instances during animation pose capture".into());
    }
    if cap.gpu.frame_stats.compute_dispatches == 0 {
        errs.push(
            "expected GPU animation compute dispatches > 0 for live hero + portrait skinning"
                .into(),
        );
    }
    if cap.gpu.non_identity_bones == 0 {
        errs.push(
            "expected GPU-evaluated non-identity bone matrices > 0 (not frozen bind pose)".into(),
        );
    }
    if cap.gpu.palettes_blake3.is_empty() {
        errs.push("expected non-empty GPU bone palette readback digest".into());
    }
    if !cap.ui.offscreen_scene_panel {
        errs.push("expected active offscreen 3D portrait scene panel".into());
    }
    let center = mean_rgb_center(cap);
    if luma_rgb(center) < 12.0 {
        errs.push(format!(
            "expected lit animated hero in viewport center, got center rgb {center:?}"
        ));
    }
    errs
}

fn build_hero_spell_gpu_particles_live(_replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = rich_spec(
        "hero_spell_gpu_particles_live",
        pack,
        CapturePerspective::Spectator,
        CameraTarget::FocusSeat(0),
    );
    // `rich_hud_replay` queues Axe Berserker's Call at `capture_tick - 10` (0.4s / 12-tick cast
    // point completes at `capture_tick + 2`); step live into `capture_tick + 7` (~167ms post-cast)
    // so both the GPU-evaluated shockwave rings (`_h`, start=0.10s, life=0.125-0.150s) and the
    // continuous shout path emitters (`_d`, `_f`) are blazing live in view.
    let base_tick = spec.tick;
    spec.play_from_tick = Some(base_tick.saturating_sub(14));
    spec.tick = base_tick.saturating_add(7);
    spec.zoom_steps = 2;
    spec
}

fn verify_hero_spell_gpu_particles_live(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.gpu.visible_instances == 0 {
        errs.push("expected visible hero GPU instances during live spell particle capture".into());
    }
    if cap.gpu.particle_count < 4 {
        errs.push(format!(
            "expected live GPU particle_count >= 4 via Evaluator + Renderer::draw_evaluated, got {}",
            cap.gpu.particle_count
        ));
    }
    if cap.gpu.particles_blake3.is_empty() {
        errs.push("expected non-empty GPU particle readback digest".into());
    }
    if cap.gpu.frame_stats.compute_dispatches < 2 {
        errs.push(format!(
            "expected GPU compute_dispatches >= 2 for live particle + animation passes, got {}",
            cap.gpu.frame_stats.compute_dispatches
        ));
    }
    let center = mean_rgb_center(cap);
    if luma_rgb(center) < 12.0 {
        errs.push(format!(
            "expected non-blank live spell particle frame in viewport center, got {center:?}"
        ));
    }
    // Verify `WorldZ` ground-plane orientation: Berserker's Call's crimson ring must render
    // cleanly across BOTH the upper half and the lower river half below Axe (under screen-facing
    // billboards, the lower half clips sharply behind the closer river depth plane).
    let w = cap.image.width;
    let h = cap.image.height;
    let count_crimson = |x0: u32, x1: u32, y0: u32, y1: u32| -> usize {
        let mut count = 0usize;
        for py in y0..y1.min(h) {
            for px in x0..x1.min(w) {
                let off = ((py * w + px) * 4) as usize;
                let [r, g, b, _] = [
                    cap.rgba8[off],
                    cap.rgba8[off + 1],
                    cap.rgba8[off + 2],
                    cap.rgba8[off + 3],
                ];
                if r >= 120 && r > g.saturating_add(40) && r > b.saturating_add(40) {
                    count += 1;
                }
            }
        }
        count
    };
    // Verify `WorldZ` ground-plane orientation strictly in rows 55–78% below Axe (where the
    // river-clipped screen billboard had 0 crimson pixels and flat `WorldZ` has ~9,589).
    let lower_river_crimson = count_crimson(w * 35 / 100, w * 65 / 100, h * 55 / 100, h * 78 / 100);
    if lower_river_crimson < 4_000 {
        errs.push(format!(
            "expected WorldZ crimson Berserker's Call ring in rows 55–78% below Axe without river depth clipping (got {lower_river_crimson}, expected >= 4000)"
        ));
    }
    errs
}

/// Ten diverse heavy heroes spanning the highest skeleton bone count (`BEX`: 270 bones),
/// heaviest wearable (`VOID_SPIRIT`: 164 bones), invoked sub-abilities (`INVOKER`),
/// WorldZ/ParticleNormal spell rings (`AXE`), illusions (`NAGA_SIREN`), projectiles (`PUDGE`,
/// `DROW_RANGER`), non-verbatim particle directories (`CRYSTAL_MAIDEN`, `DROW_RANGER`,
/// `NAGA_SIREN`, `ABYSSAL_UNDERLORD`), and multi-unit ultimate (`BREWMASTER`).
/// Seats alternate Radiant (even: 0,2,4,6,8) and Dire (odd: 1,3,5,7,9) per `Roster::new`.
pub const FIVE_V_FIVE_SHOWCASE_HEROES: [HeroId; 10] = [
    HeroId::BEX,               // Seat 0 (Radiant)
    HeroId::PUDGE,             // Seat 1 (Dire)
    HeroId::VOID_SPIRIT,       // Seat 2 (Radiant)
    HeroId::DROW_RANGER,       // Seat 3 (Dire)
    HeroId::INVOKER,           // Seat 4 (Radiant)
    HeroId::NAGA_SIREN,        // Seat 5 (Dire)
    HeroId::AXE,               // Seat 6 (Radiant)
    HeroId::ABYSSAL_UNDERLORD, // Seat 7 (Dire)
    HeroId::CRYSTAL_MAIDEN,    // Seat 8 (Radiant)
    HeroId::BREWMASTER,        // Seat 9 (Dire)
];

static FIVE_V_FIVE_REPLAY: OnceLock<(Vec<u8>, u32, u32)> = OnceLock::new();

/// Deterministic 10-hero 5v5 mid-river teamfight `.drp` replay with creeps, towers, Roshan,
/// an Observer Ward, illusions, projectiles, and simultaneous casts.
/// Returns `(replay_bytes, teamfight_start_tick, showcase_tick)`.
pub fn five_v_five_replay() -> &'static (Vec<u8>, u32, u32) {
    FIVE_V_FIVE_REPLAY.get_or_init(|| {
        let scratch = Scratch::new("5v5_showcase_capture");
        let path = scratch.join("match.drp");
        let teamfight_start_tick;
        let showcase_tick;
        {
            let server = crate::Server::five_v_five_cheats_recording(path.clone());
            let mut clients = server.playing(FIVE_V_FIVE_SHOWCASE_HEROES);

            // Jump straight to the horn (daytime, Roshan live), spawn lane waves + neutrals,
            // and spawn opposing lane creeps directly in mid river so creeps & heroes clash.
            let s0 = clients[0].frame().presented();
            clients[0].act(Input::Play(s0, Action::Setup(Cheat::StartGame)));
            let s0 = clients[0].frame().presented();
            clients[0].act(Input::Play(s0, Action::Setup(Cheat::SpawnCreeps)));
            let s0 = clients[0].frame().presented();
            clients[0].act(Input::Play(s0, Action::Setup(Cheat::SpawnNeutrals)));
            let s0 = clients[0].frame().presented();
            clients[0].act(Input::Play(
                s0,
                Action::Setup(Cheat::CreateCreeps {
                    enemy: false,
                    at: Vec2::from_ints(MID_CENTER - 260, MID_CENTER - 260),
                }),
            ));
            let s0 = clients[0].frame().presented();
            clients[0].act(Input::Play(
                s0,
                Action::Setup(Cheat::CreateCreeps {
                    enemy: true,
                    at: Vec2::from_ints(MID_CENTER + 260, MID_CENTER + 260),
                }),
            ));
            if let Some(ward) = ItemId::from_key("item_ward_observer") {
                let s0 = clients[0].frame().presented();
                clients[0].act(Input::Play(s0, Action::Setup(Cheat::Item { item: ward })));
            }

            // Position all 10 heroes in two crisp 5v5 arcs across mid river (even seats = Radiant
            // SW arc, odd seats = Dire NE arc), level to 12, and learn their signature abilities.
            let positions = [
                (MID_CENTER - 90, MID_CENTER - 90), // Seat 0 Radiant: Bex (270 bones, front-center)
                (MID_CENTER + 110, MID_CENTER + 110), // Seat 1 Dire: Pudge
                (MID_CENTER - 220, MID_CENTER + 10), // Seat 2 Radiant: Void Spirit (164-bone wearable)
                (MID_CENTER + 230, MID_CENTER + 10), // Seat 3 Dire: Drow Ranger
                (MID_CENTER - 20, MID_CENTER - 230), // Seat 4 Radiant: Invoker
                (MID_CENTER + 10, MID_CENTER + 230), // Seat 5 Dire: Naga Siren
                (MID_CENTER - 130, MID_CENTER - 160), // Seat 6 Radiant: Axe
                (MID_CENTER + 150, MID_CENTER + 190), // Seat 7 Dire: Abyssal Underlord
                (MID_CENTER - 260, MID_CENTER - 140), // Seat 8 Radiant: Crystal Maiden
                (MID_CENTER + 240, MID_CENTER + 150), // Seat 9 Dire: Brewmaster
            ];
            for (client, (x, y)) in clients.iter_mut().zip(positions) {
                let s = client.frame().presented();
                client.act(Input::Play(s, Action::Setup(Cheat::Levels { count: 11 })));
                let s = client.frame().presented();
                client.act(Input::Play(
                    s,
                    Action::Setup(Cheat::Teleport {
                        at: Vec2::from_ints(x, y),
                    }),
                ));
            }
            for _ in 0..3 {
                crate::Client::step_many(&mut clients);
            }
            for client in &mut clients {
                for slot in 0u8..6 {
                    let s = client.frame().presented();
                    drop(client.try_act(Input::Play(
                        s,
                        Action::Learn(AbilitySlot::new(slot).expect("slot")),
                    )));
                }
            }
            // Spawn a river power rune right beside the mid teamfight.
            let s0 = clients[0].frame().presented();
            clients[0].act(Input::Play(
                s0,
                Action::Setup(Cheat::SpawnRune {
                    kind: dotaoss_proto::RuneKind::AmplifyDamage,
                    at: Vec2::from_ints(MID_CENTER, MID_CENTER),
                }),
            ));
            for _ in 0..3 {
                crate::Client::step_many(&mut clients);
            }
            // Seat 5 (Dire): start Naga Siren Mirror Image before the teamfight spells so her
            // 0.4s cast + 0.5s invulnerable split (27 ticks) finishes and her real illusions join
            // all 10 heroes on screen at the teamfight peak snapshot!
            let s5 = clients[5].frame().presented();
            clients[5].act(Input::Play(
                s5,
                Action::Cast(AbilitySlot::of::<0>(), Target::None),
            ));
            for _ in 0..16 {
                crate::Client::step_many(&mut clients);
            }
            teamfight_start_tick = clients[0].frame().header().tick;

            // Simultaneous 10-hero teamfight casts, projectiles, illusions, and attacks!
            // Seat 6 (Radiant): Axe Berserker's Call (WorldZ crimson ring + ParticleNormal shout).
            let s6 = clients[6].frame().presented();
            clients[6].act(Input::Play(
                s6,
                Action::Cast(AbilitySlot::of::<0>(), Target::None),
            ));
            // Seat 8 (Radiant): Crystal Maiden Crystal Nova (AoE ground spell).
            let s8 = clients[8].frame().presented();
            clients[8].act(Input::Play(
                s8,
                Action::Cast(
                    AbilitySlot::of::<0>(),
                    Target::Pos(Vec2::from_ints(MID_CENTER + 110, MID_CENTER + 110)),
                ),
            ));
            // Seat 1 (Dire): Pudge Meat Hook (linear projectile across river).
            let s1 = clients[1].frame().presented();
            clients[1].act(Input::Play(
                s1,
                Action::Cast(
                    AbilitySlot::of::<0>(),
                    Target::Pos(Vec2::from_ints(MID_CENTER - 130, MID_CENTER - 160)),
                ),
            ));
            // Seat 7 (Dire): Abyssal Underlord Firestorm (continuous AoE waves).
            let s7 = clients[7].frame().presented();
            clients[7].act(Input::Play(
                s7,
                Action::Cast(
                    AbilitySlot::of::<0>(),
                    Target::Pos(Vec2::from_ints(MID_CENTER - 100, MID_CENTER - 100)),
                ),
            ));
            // Seat 9 (Dire): Brewmaster Thunder Clap.
            let s9 = clients[9].frame().presented();
            clients[9].act(Input::Play(
                s9,
                Action::Cast(AbilitySlot::of::<0>(), Target::None),
            ));
            // Seat 0 (Bex, 270 bones), Seat 2 (Void Spirit, 164-bone wearable),
            // Seat 4 (Invoker), Seat 3 (Drow Ranger): attack-move into center.
            for (idx, target_xy) in [
                (0usize, (MID_CENTER + 110, MID_CENTER + 110)),
                (2, (MID_CENTER + 110, MID_CENTER + 110)),
                (4, (MID_CENTER + 110, MID_CENTER + 110)),
                (3, (MID_CENTER - 90, MID_CENTER - 90)),
            ] {
                let s = clients[idx].frame().presented();
                clients[idx].act(Input::Play(
                    s,
                    Action::Attack(Target::Pos(Vec2::from_ints(target_xy.0, target_xy.1))),
                ));
            }

            // Step 16 ticks (~533ms) into the active teamfight for the showcase snapshot,
            // then continue 32 more ticks for full stress replay coverage.
            for _ in 0..16 {
                crate::Client::step_many(&mut clients);
            }
            showcase_tick = clients[0].frame().header().tick;
            for _ in 0..32 {
                crate::Client::step_many(&mut clients);
            }

            // All Radiant seats (even indices) forfeit while Dire seats (odd indices) end turn.
            for (idx, client) in clients.iter_mut().enumerate() {
                if idx % 2 == 0 {
                    client.act(Input::Leave);
                } else {
                    client.act(Input::EndTurn);
                }
            }
            clients[1].until("5v5 replay ended", |app| {
                matches!(app.phase(), Phase::Ended(_))
            });
        }
        let bytes = fs::read(&path).expect("read 5v5 showcase replay");
        (bytes, teamfight_start_tick, showcase_tick)
    })
}

/// Registered 10-hero 5v5 showcase testcase (requires a 10-hero cooked pack containing
/// `FIVE_V_FIVE_SHOWCASE_HEROES`).
#[must_use]
pub fn five_v_five_showcase_case() -> TestCase {
    TestCase {
        id: "heroes_5v5_showcase",
        description: "10-hero 5v5 mid-river teamfight (Bex 270-bone + Void Spirit + Invoker + Axe + CM vs Pudge + Drow + Naga + Underlord + Brewmaster) with animations, 3D portrait, and live GPU spell particles",
        build: build_heroes_5v5_showcase,
        verify: verify_heroes_5v5_showcase,
    }
}

fn build_heroes_5v5_showcase(_replay: &Path, pack: &Path) -> FrameSpec {
    let (bytes, start_tick, showcase_tick) = five_v_five_replay();
    FrameSpec {
        id: "heroes_5v5_showcase".to_owned(),
        scene: CaptureScene::Match,
        replay_path: None,
        replay_bytes: Some(bytes.clone()),
        pack_dir: pack.to_path_buf(),
        tick: *showcase_tick,
        play_from_tick: Some(start_tick.saturating_sub(2)),
        fraction_q16: 0,
        perspective: CapturePerspective::Spectator,
        viewport: DEFAULT_VIEWPORT,
        camera: CameraTarget::FocusSeat(0),
        zoom_steps: -1,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn verify_heroes_5v5_showcase(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let drawn_hero_templates: std::collections::BTreeSet<&str> = cap
        .world
        .units
        .iter()
        .filter(|u| u.kind == "Hero" && u.drawn)
        .filter_map(|u| u.template.as_deref())
        .collect();
    let expected_heroes: Vec<&str> = FIVE_V_FIVE_SHOWCASE_HEROES
        .iter()
        .filter_map(|&id| dotaoss_core::hero_def(id).map(|h| h.key))
        .collect();
    let missing_drawn: Vec<&str> = expected_heroes
        .iter()
        .copied()
        .filter(|k| !drawn_hero_templates.contains(k))
        .collect();
    if !missing_drawn.is_empty() {
        errs.push(format!(
            "expected all 10 showcase heroes actually drawn in GPU pass, missing drawn instances for: {missing_drawn:?} (drawn={drawn_hero_templates:?})"
        ));
    }
    if cap.gpu.non_identity_bones == 0 {
        errs.push(
            "expected non-identity GPU animated bones > 0 across 10-hero 5v5 showcase".into(),
        );
    }
    // Ground-placed stock spell particles + steady 144-vertex selected_ring.vpcf yield ~891 live
    // particles here (versus ~460 when particle ControlPoints lack terrain ground traces).
    if cap.gpu.particle_count < 850 {
        errs.push(format!(
            "expected ground-placed + spell live GPU particles >= 850 during 5v5 teamfight, got {}",
            cap.gpu.particle_count
        ));
    }
    if !cap.ui.offscreen_scene_panel {
        errs.push("expected active 3D portrait scene panel for focused 270-bone hero Bex".into());
    }
    let center = mean_rgb_center(cap);
    if luma_rgb(center) < 12.0 {
        errs.push(format!(
            "expected lit 5v5 teamfight frame in viewport center, got {center:?}"
        ));
    }
    errs
}

/// Deterministic recorded combat replay + frame markers for Commit 5 visual captures.
pub struct PlayableCombatReplay {
    pub bytes: Vec<u8>,
    pub focus_xy: [i32; 2],
    pub selection_tick: u32,
    pub attack_start_tick: u32,
    pub projectiles_tick: u32,
}

pub fn playable_combat_replay() -> &'static PlayableCombatReplay {
    static PLAYABLE_REPLAY: OnceLock<PlayableCombatReplay> = OnceLock::new();
    PLAYABLE_REPLAY.get_or_init(|| {
        let scratch = Scratch::new("playable_combat_capture");
        let path = scratch.join("match.drp");
        let focus_xy;
        let selection_tick;
        let attack_start_tick;
        let mut projectiles_tick;
        {
            let server = crate::Server::solo_cheats_recording(path.clone());
            let [mut radiant, mut dire] = server.playing([HeroId::SHADOW_FIEND, HeroId::LINA]);

            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::StartGame)));
            crate::Client::step(&mut radiant, &mut dire);

            // Locate Radiant Mid T1 Tower directly from authoritative WorldView.
            let (tower_id, t1_x, t1_y) = radiant
                .frame()
                .snapshot()
                .units
                .iter()
                .filter(|u| u.team == Team::Radiant && u.kind == UnitKind::Tower)
                .min_by_key(|u| {
                    let dx = (u.pos.x.raw >> 16) - MID_CENTER;
                    let dy = (u.pos.y.raw >> 16) - MID_CENTER;
                    i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy)
                })
                .map(|u| (u.id, u.pos.x.raw >> 16, u.pos.y.raw >> 16))
                .expect("Radiant Mid T1 tower");

            let sf_pos = Vec2::from_ints(t1_x + 40, t1_y - 180);
            let lina_pos = Vec2::from_ints(t1_x + 280, t1_y + 210);
            focus_xy = [t1_x + 130, t1_y + 30];

            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::Levels { count: 7 })));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::Teleport { at: sf_pos }),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(ds, Action::Setup(Cheat::Levels { count: 14 })));
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Setup(Cheat::Teleport { at: lina_pos }),
            ));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::CreateCreeps {
                    enemy: false,
                    at: Vec2::from_ints(t1_x - 60, t1_y + 100),
                }),
            ));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::CreateCreeps {
                    enemy: true,
                    at: Vec2::from_ints(t1_x + 330, t1_y + 270),
                }),
            ));
            for _ in 0..3 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            for slot in 0u8..6 {
                let rs = radiant.frame().presented();
                drop(radiant.try_act(Input::Play(
                    rs,
                    Action::Learn(AbilitySlot::new(slot).expect("slot")),
                )));
            }

            let (sf_id, lina_id) = {
                let snap = radiant.frame().snapshot();
                let sf = snap
                    .units
                    .iter()
                    .find(|u| u.hero == Some(HeroId::SHADOW_FIEND))
                    .expect("SF unit")
                    .id;
                let lina = snap
                    .units
                    .iter()
                    .find(|u| u.hero == Some(HeroId::LINA))
                    .expect("Lina unit")
                    .id;
                (sf, lina)
            };
            // Partial HP/MP on heroes and T1 tower so overhead HP/MP bars and 250-HP ticks read clearly.
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::SetVitals {
                    target: Target::Unit(sf_id),
                    vitals: dotaoss_proto::CheatVitals::Both {
                        hp: dotaoss_proto::CheatHp::of::<720>(),
                        mana: dotaoss_proto::CheatMana::of::<260>(),
                    },
                }),
            ));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::SetVitals {
                    target: Target::Unit(lina_id),
                    vitals: dotaoss_proto::CheatVitals::Both {
                        hp: dotaoss_proto::CheatHp::of::<1350>(),
                        mana: dotaoss_proto::CheatMana::of::<420>(),
                    },
                }),
            ));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::SetVitals {
                    target: Target::Unit(tower_id),
                    vitals: dotaoss_proto::CheatVitals::Hp(dotaoss_proto::CheatHp::of::<1400>()),
                }),
            ));
            for _ in 0..6 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            selection_tick = radiant.frame().header().tick;
            attack_start_tick = selection_tick;

            // Issue mutual ranged hero auto-attacks while ranged creeps and T1 tower also fire!
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Attack(Target::Unit(lina_id))));
            let ds = dire.frame().presented();
            dire.act(Input::Play(ds, Action::Attack(Target::Unit(sf_id))));

            projectiles_tick = selection_tick + 15;
            let mut best_score = 0usize;
            for _ in 0..90 {
                crate::Client::step(&mut radiant, &mut dire);
                let snap = radiant.frame().snapshot();
                let auto_projs: Vec<_> = snap
                    .projectiles
                    .iter()
                    .filter(|p| p.homing && gemdota_engine::api::is_attack_projectile(p.inflictor))
                    .collect();
                let mut distinct_models = std::collections::BTreeSet::new();
                for p in &auto_projs {
                    let tag = match p.model {
                        Some(dotaoss_proto::ProjectileModel::Hero(_)) => 1u8,
                        Some(dotaoss_proto::ProjectileModel::RangedCreep) => 2,
                        Some(dotaoss_proto::ProjectileModel::Tower) => 3,
                        Some(dotaoss_proto::ProjectileModel::SiegeCreep) => 4,
                        Some(dotaoss_proto::ProjectileModel::Neutral(_)) => 5,
                        Some(dotaoss_proto::ProjectileModel::Fountain) => 6,
                        None => 0,
                    };
                    distinct_models.insert(tag);
                }
                let has_all_three = distinct_models.contains(&1)
                    && distinct_models.contains(&2)
                    && distinct_models.contains(&3);
                let score = usize::from(has_all_three) * 256
                    + distinct_models.len() * 16
                    + auto_projs.len();
                if score > best_score {
                    best_score = score;
                    projectiles_tick = radiant.frame().header().tick;
                }
            }

            radiant.act(Input::Leave);
            dire.act(Input::EndTurn);
            radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        }
        let bytes = fs::read(&path).expect("read playable combat replay");
        PlayableCombatReplay {
            bytes,
            focus_xy,
            selection_tick,
            attack_start_tick,
            projectiles_tick,
        }
    })
}

/// Embedded Hero Demo (`Link::Local(dotaoss_world::LocalMatch)`) showcase: Shadow Fiend on `demo`
/// map with automatic camera framing, 6 HUD abilities, cooked `demo` minimap, ground ring, and HP/MP bar.
#[must_use]
pub fn demo_hero_sf_spawn_case() -> TestCase {
    TestCase {
        id: "demo_hero_sf_spawn",
        description: "Embedded in-client Hero Demo (Link::Local) on demo map: Shadow Fiend drawn, 6 abilities on HUD, cooked demo minimap, auto-centered camera, selection ring, and overhead HP/MP bar",
        build: build_demo_hero_sf_spawn,
        verify: verify_demo_hero_sf_spawn,
    }
}

fn build_demo_hero_sf_spawn(_replay: &Path, pack: &Path) -> FrameSpec {
    FrameSpec {
        id: "demo_hero_sf_spawn".to_owned(),
        scene: CaptureScene::HeroDemo {
            hero_id: HeroId::SHADOW_FIEND.0,
            steps: 6,
        },
        replay_path: None,
        replay_bytes: None,
        pack_dir: pack.to_path_buf(),
        tick: 0,
        play_from_tick: None,
        fraction_q16: 0,
        perspective: CapturePerspective::Radiant,
        viewport: DEFAULT_VIEWPORT,
        camera: CameraTarget::KeepInitial,
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn verify_playable_frame_basics(cap: &FrameCapture, label: &str, errs: &mut Vec<String>) {
    if cap.ui.clamped_frames != 0 {
        errs.push(format!(
            "expected zero clamped UI frames in {label}, got {}",
            cap.ui.clamped_frames
        ));
    }
    let alpha0 = cap
        .rgba8
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| px[3] < 255)
        .count();
    if alpha0 > 0 {
        errs.push(format!(
            "expected opaque {label} frame (zero alpha<255 pixels), found {alpha0}"
        ));
    }
    let center = mean_rgb_center(cap);
    if luma_rgb(center) < 12.0 {
        errs.push(format!("expected lit {label} frame, got {center:?}"));
    }
    verify_all_visible_buffs_have_images(cap, errs);
    if !find_panel(&cap.ui.panels, "UnitNameLabel").is_some_and(|p| {
        p.visible && p.rect_q6[3] > 0 && p.text.as_deref().is_some_and(|t| !t.trim().is_empty())
    }) {
        errs.push(format!("expected non-empty #UnitNameLabel in {label}"));
    }
}

/// Stock separates the sections of the Hero Demo panel with three one-pixel rules.
fn verify_hero_demo_dividers(cap: &FrameCapture, errs: &mut Vec<String>) {
    let by_slot = panel_slot_map(&cap.ui.panels);
    let Some(root) = find_panel(&cap.ui.panels, "HudHeroDemoRoot") else {
        errs.push("missing #HudHeroDemoRoot around the Hero Demo dividers".into());
        return;
    };
    let rules: Vec<&PanelSnapshot> = cap
        .ui
        .panels
        .iter()
        .filter(|p| {
            p.visible
                && p.classes.iter().any(|c| c == "HorizontalRule")
                && is_descendant_of(p, root.slot, &by_slot)
        })
        .collect();
    if rules.len() != 3 {
        errs.push(format!(
            "expected 3 Hero Demo dividers, got {}",
            rules.len()
        ));
    }
    for rule in rules {
        let [left, top, right, _] = covered_pixels(rule.rect_q6);
        let is_line = |y: i32| {
            (left..right).all(|x| {
                let around = luma_at(cap, x, y - 2).max(luma_at(cap, x, y + 2));
                luma_at(cap, x, y) > around + 10.0
            })
        };
        if left >= right || !(top - 1..=top + 1).any(is_line) {
            errs.push(format!(
                "Hero Demo divider at rows {}..={} does not show across columns {left}..{right}",
                top - 1,
                top + 1
            ));
        }
    }
}

/// Stock never disables REMOVE: pressing it skips the player's own hero.
fn verify_remove_button_enabled(cap: &FrameCapture, errs: &mut Vec<String>) {
    let Some(label) = cap.ui.panels.iter().find(|p| {
        p.visible
            && p.text
                .as_deref()
                .is_some_and(|t| t.trim().eq_ignore_ascii_case("REMOVE"))
    }) else {
        errs.push("missing visible REMOVE button label".into());
        return;
    };
    let opacity = cap
        .ui
        .panels
        .iter()
        .find(|p| Some(p.slot) == label.parent_slot)
        .map_or(label.opacity_q16, |button| button.opacity_q16);
    if opacity < 65_000 {
        errs.push(format!(
            "expected REMOVE at full opacity with only the player's own hero selected, got opacity_q16={opacity}"
        ));
    }
}

/// Check the one bar of style `class`: its name label, and that channel `dominant` leads its fill.
/// Returns the pixels it covers.
fn verify_hero_plate(
    cap: &FrameCapture,
    class: &str,
    name: Option<&str>,
    dominant: usize,
    errs: &mut Vec<String>,
) -> Option<[i32; 4]> {
    let plates: Vec<_> = cap
        .ui
        .world_plates
        .iter()
        .filter(|plate| plate.class == class)
        .collect();
    let [plate] = plates[..] else {
        errs.push(format!("expected one {class} bar, got {}", plates.len()));
        return None;
    };
    if plate.name.as_deref() != name {
        errs.push(format!(
            "expected {class} bar named {name:?}, got {:?}",
            plate.name
        ));
    }
    let bar = covered_pixels(plate.hp_bar_q6);
    let [left, top, right, bottom] = bar;
    // Health ticks are black, so the median pixel is the fill.
    let fill: [u8; 3] = std::array::from_fn(|channel| {
        let mut values: Vec<u8> = (top..bottom)
            .flat_map(|y| (left..right).map(move |x| (x, y)))
            .map(|(x, y)| rgb_at(cap, x, y)[channel])
            .collect();
        values.sort_unstable();
        values.get(values.len() / 2).copied().unwrap_or(0)
    });
    let runner_up = (0..3)
        .filter(|&channel| channel != dominant)
        .map(|channel| fill[channel])
        .max()
        .unwrap_or(0);
    if fill[dominant] < runner_up.saturating_add(40) {
        errs.push(format!(
            "expected channel {dominant} to lead the {class} fill, got rgb={fill:?} at {bar:?}"
        ));
    }
    Some(bar)
}

fn verify_demo_hero_sf_spawn(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let sf_key = dotaoss_core::hero_def(HeroId::SHADOW_FIEND)
        .map(|h| h.key)
        .unwrap_or_default();
    let sf_drawn = cap
        .world
        .units
        .iter()
        .any(|u| u.kind == "Hero" && u.template.as_deref() == Some(sf_key) && u.drawn);
    if !sf_drawn {
        errs.push(format!(
            "expected Shadow Fiend ({sf_key}) alive and drawn in embedded Hero Demo (units={})",
            cap.world.units.len()
        ));
    }
    if cap.world.units.len() >= 30 {
        errs.push(format!(
            "expected authentic MapId::Demo world (< 30 units), got {} units (fell back to full dota map?)",
            cap.world.units.len()
        ));
    }
    if cap.gpu.active_selection_effects == 0 || cap.gpu.particle_count < 144 {
        errs.push(format!(
            "expected steady selected_ring.vpcf (144 rope vertices) active on Shadow Fiend (selection_effects={}, particles={})",
            cap.gpu.active_selection_effects, cap.gpu.particle_count
        ));
    }
    if cap.ui.world_overlay_quad_count == 0 {
        errs.push(
            "expected real Panorama overhead healthbar quads in dedicated world overlay".into(),
        );
    }
    let mut slot_widths = Vec::new();
    let mut slot_heights = Vec::new();
    for idx in 0..6 {
        let id = format!("Ability{idx}");
        match find_panel(&cap.ui.panels, &id) {
            Some(p) if p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0 => {
                slot_widths.push(p.rect_q6[2]);
                slot_heights.push(p.rect_q6[3]);
            }
            _ => errs.push(format!(
                "expected Shadow Fiend HUD slot #{id} visible with non-zero rect"
            )),
        }
    }
    if slot_widths.len() == 6 {
        let w_spread = slot_widths.iter().max().unwrap() - slot_widths.iter().min().unwrap();
        let h_spread = slot_heights.iter().max().unwrap() - slot_heights.iter().min().unwrap();
        let vh = i64::from(cap.meta.viewport[1].max(1));
        let w_1080 = (i64::from(slot_widths[0]) * 1080 + 32 * vh) / (64 * vh);
        if w_spread > 64 || h_spread > 64 || !(57..=59).contains(&w_1080) {
            errs.push(format!(
                "expected uniform 58px +- 1 Shadow Fiend ability slots at 1080p, got w_1080={w_1080} widths={slot_widths:?} heights={slot_heights:?}"
            ));
        }
    }
    // Level 1 unlearned Shadow Fiend hides hotkeys on unlearned skills and shows `+` #LevelUpTab.
    let visible_level_up_tabs = cap
        .ui
        .panels
        .iter()
        .filter(|p| p.id == "LevelUpTab" && p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0)
        .count();
    if visible_level_up_tabs < 3 {
        errs.push(format!(
            "expected >= 3 visible + #LevelUpTab panels on Level 1 Shadow Fiend, got {visible_level_up_tabs}"
        ));
    }
    if find_panel(&cap.ui.panels, "StatBranchHotkey").is_some_and(|p| p.visible) {
        errs.push("expected #StatBranchHotkey hidden (no stray [U] above Talent Tree)".into());
    }
    if !find_panel(&cap.ui.panels, "quickstats")
        .is_some_and(|p| p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0)
    {
        errs.push(
            "expected visible #quickstats (K/D/A + LH/DN) with non-zero height in demo HUD".into(),
        );
    }
    for id in [
        "MenuButtons",
        "DashboardButton",
        "SettingsButton",
        "ToggleScoreboardButton",
        "RoshanTimer",
        "TormentorTimer",
    ] {
        let ok = find_panel(&cap.ui.panels, id)
            .is_some_and(|p| p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0);
        if !ok {
            errs.push(format!(
                "expected #{id} visible with non-zero rect in demo HUD"
            ));
        }
    }
    if !find_panel(&cap.ui.panels, "minimap").is_some_and(|p| p.visible && p.has_image) {
        errs.push("expected #minimap visible with cooked demo minimap texture".into());
    }
    // Pin how large Shadow Fiend is in his HUD `<DOTAPortrait>`, which the game films 1.2 times as
    // wide as `PortraitFOV` says. The band above his skull (`14%..19%` of the clipped portrait) shows
    // the lit backdrop between his horns: `avg_r` 91 and `dark` 0.01 in build 7029, 86 and 0.05 here,
    // and at 1.1 times 69 and 0.16. All of him is as on film, 3.6 apart, and at 1.3 times 6.8.
    if let Some(portrait) = find_panel(&cap.ui.panels, "portraitHUD")
        && let Some(rect) = clipped_panel_px(portrait, cap.meta.viewport)
    {
        let (headroom_r, _, _, headroom_dark) = portrait_hud_band_stats(cap, rect, 14, 19);
        let apart = apart_from_filmed_shadow_fiend(cap, rect);
        if headroom_r < 75.0 || headroom_dark > 0.12 || apart > 4.5 {
            errs.push(format!(
                "Shadow Fiend HUD portraitHUD framing regression (zoomed or empty?): headroom(14..19%) avg_r={headroom_r:.1} dark={headroom_dark:.2} (expected >= 75.0, <= 0.12), {apart:.1} apart from the film (expected <= 4.5)"
            ));
        }
    } else {
        errs.push("missing visible portraitHUD panel in demo_hero_sf_spawn".into());
    }
    if !find_panel(&cap.ui.panels, "SpawnDummyButton")
        .is_some_and(|p| p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0)
    {
        errs.push(
            "expected #SpawnDummyButton visible in demo_hero_sf_spawn with non-zero rect".into(),
        );
    }
    verify_remove_button_enabled(cap, &mut errs);
    verify_hero_demo_dividers(cap, &mut errs);
    verify_hero_plate(cap, "PlateOwnHero", None, 1, &mut errs);
    verify_playable_frame_basics(cap, "demo_hero_sf_spawn", &mut errs);
    errs
}

/// Stock Dota 7029 Hero Demo cheat panel (`hud_hero_demo.vxml_c` / `hud_hero_demo.vcss_c`):
/// expanded panel driving real Hero Demo cheats (`Level Up`, `Free Spells`, `+Enemy`).
#[must_use]
pub fn demo_hero_cheat_panel_case() -> TestCase {
    TestCase {
        id: "demo_hero_cheat_panel",
        description: "Stock Dota 7029 Hero Demo cheat panel expanded on left edge driving live Level Up, Free Spells, and +Enemy hero cheats",
        build: build_demo_hero_cheat_panel,
        verify: verify_demo_hero_cheat_panel,
    }
}

fn build_demo_hero_cheat_panel(_replay: &Path, pack: &Path) -> FrameSpec {
    let click_panel = |steps: &mut Vec<PointerStep>, id: &str| {
        steps.push(PointerStep::panel_gesture(
            &["HudHeroDemoRoot", id],
            PointerGesture::Move,
            16_000_000,
        ));
        steps.push(PointerStep::panel_gesture(
            &["HudHeroDemoRoot", id],
            PointerGesture::Down,
            16_000_000,
        ));
        steps.push(PointerStep::panel_gesture(
            &["HudHeroDemoRoot", id],
            PointerGesture::Up,
            120_000_000,
        ));
    };
    let mut pointer_steps = Vec::new();
    click_panel(&mut pointer_steps, "LevelUpSelectedHeroesButton");
    click_panel(&mut pointer_steps, "FreeSpellsButton");
    click_panel(&mut pointer_steps, "SpawnEnemyButton");
    // The new hero appears inside the player's, and collision only parts them by their radii. Walk
    // away like a player would, so both heroes and both bars stand in the open. A frame runs at
    // most 4 live ticks, so the walk takes several.
    pointer_steps.push(PointerStep::pixel_gesture(
        [470, 330],
        PointerGesture::Context,
        100_000_000,
    ));
    pointer_steps.extend(std::iter::repeat_n(
        PointerStep::move_pixel([560, 480], 100_000_000),
        14,
    ));
    FrameSpec {
        id: "demo_hero_cheat_panel".to_owned(),
        scene: CaptureScene::HeroDemo {
            hero_id: HeroId::SHADOW_FIEND.0,
            steps: 6,
        },
        replay_path: None,
        replay_bytes: None,
        pack_dir: pack.to_path_buf(),
        tick: 0,
        play_from_tick: None,
        fraction_q16: 0,
        perspective: CapturePerspective::Radiant,
        viewport: DEFAULT_VIEWPORT,
        camera: CameraTarget::KeepInitial,
        zoom_steps: 0,
        key_steps: Vec::new(),
        pointer_steps,
        batching: CaptureBatching::Indirect,
    }
}

fn verify_demo_hero_cheat_panel(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let Some(root) = find_panel(&cap.ui.panels, "HudHeroDemoRoot") else {
        errs.push("missing #HudHeroDemoRoot panel in demo_hero_cheat_panel".into());
        return errs;
    };
    if !root.visible {
        errs.push("expected #HudHeroDemoRoot visible in demo_hero_cheat_panel".into());
    }
    if root.classes.iter().any(|c| c == "Minimized") {
        errs.push("expected #HudHeroDemoRoot expanded (not .Minimized)".into());
    }
    for id in [
        "SpawnUnitsCategory",
        "EditUnitsCategory",
        "GlobalCategory",
        "SpawnHeroButton",
        "SpawnHeroName",
        "SpawnSelfButton",
        "SpawnAllyButton",
        "SpawnEnemyButton",
        "LevelUpSelectedHeroesButton",
        "LevelMaxSelectedHeroesButton",
        "FreeSpellsButton",
        "SpawnCreepsButton",
        "TowersEnabledButton",
        "NightEnabledButton",
        "ControlPanelSlideThumb",
    ] {
        let ok = find_panel(&cap.ui.panels, id)
            .is_some_and(|p| p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0);
        if !ok {
            errs.push(format!(
                "expected stock Hero Demo panel #{id} visible with non-zero rect"
            ));
        }
    }
    if !find_panel(&cap.ui.panels, "SpawnDummyButton")
        .is_some_and(|p| p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0)
    {
        errs.push("expected #SpawnDummyButton visible with non-zero rect".into());
    }
    if find_panel(&cap.ui.panels, "MultiplayerCategory").is_some_and(|p| p.visible) {
        errs.push("expected #MultiplayerCategory hidden in solo Hero Demo".into());
    }
    if let Some(lbl) = find_panel(&cap.ui.panels, "SpawnHeroName") {
        let text = lbl.text.as_deref().unwrap_or("").trim();
        if text.is_empty() || text.starts_with('#') || text.contains('{') {
            errs.push(format!(
                "expected localized #SpawnHeroName text, got {text:?}"
            ));
        }
    }
    // Verify Level Up button raised Shadow Fiend to >= level 2 (both authoritative unit snapshot
    // and HUD #LevelLabel) and +Enemy spawned a real drawn 3D Dire hero with non-null template.
    let sf_key = dotaoss_core::hero_def(HeroId::SHADOW_FIEND)
        .map(|h| h.key)
        .unwrap_or_default();
    let sf_unit =
        cap.world.units.iter().find(|u| {
            u.kind == "Hero" && u.team == "Radiant" && u.template.as_deref() == Some(sf_key)
        });
    match sf_unit {
        Some(sf) if sf.drawn && sf.level >= 2 => {}
        Some(sf) => errs.push(format!(
            "expected Shadow Fiend drawn at level >= 2 after Level Up, got drawn={} level={}",
            sf.drawn, sf.level
        )),
        None => errs.push("expected Shadow Fiend alive in demo_hero_cheat_panel".into()),
    }
    let hud_level = find_panel(&cap.ui.panels, "LevelLabel")
        .and_then(|p| p.text.as_deref())
        .and_then(|t| t.trim().parse::<u8>().ok())
        .unwrap_or(0);
    if hud_level < 2 {
        errs.push(format!(
            "expected HUD #LevelLabel >= 2 after clicking Level Up, got {hud_level}"
        ));
    }
    let spawned_enemy = cap
        .world
        .units
        .iter()
        .find(|u| u.kind == "Hero" && u.team == "Dire");
    match spawned_enemy {
        Some(enemy) if enemy.template.is_some() && enemy.drawn => {}
        Some(enemy) => errs.push(format!(
            "expected spawned Dire enemy hero visible and drawn with non-null template, got template={:?} drawn={}",
            enemy.template, enemy.drawn
        )),
        None => errs.push(format!(
            "expected spawned Dire enemy hero after clicking #SpawnEnemyButton (units={})",
            cap.world.units.len()
        )),
    }
    // Both heroes are Shadow Fiend and both obey the player, so only the bars tell them apart.
    let own_bar = verify_hero_plate(cap, "PlateOwnHero", None, 1, &mut errs);
    let enemy_bar = verify_hero_plate(cap, "PlateEnemyHero", Some("Shadow Fiend"), 0, &mut errs);
    if let (Some(own), Some(enemy)) = (own_bar, enemy_bar)
        && own[2] > enemy[0]
    {
        errs.push(format!(
            "expected the player's bar clear to the left of the enemy's, got {own:?} and {enemy:?}"
        ));
    }
    verify_remove_button_enabled(cap, &mut errs);
    verify_hero_demo_dividers(cap, &mut errs);
    verify_playable_frame_basics(cap, "demo_hero_cheat_panel", &mut errs);
    errs
}

/// RTS unit selection & hover ground rings + Dota 7029 `HealthBarOffset` overhead HP/MP bars
/// across heroes, lane creeps, and tower.
#[must_use]
pub fn selection_rings_and_bars_case() -> TestCase {
    TestCase {
        id: "selection_rings_and_bars",
        description: "Depth-tested ground-conforming selection/hover rings and Dota 7029 KV HealthBarOffset overhead HP/MP bars for heroes, lane creeps, and tower",
        build: build_selection_rings_and_bars,
        verify: verify_selection_rings_and_bars,
    }
}

fn build_selection_rings_and_bars(_replay: &Path, pack: &Path) -> FrameSpec {
    let rec = playable_combat_replay();
    // Focus directly on Shadow Fiend (center pixel [640, 360]) so clicking [640, 360] reliably
    // selects SF for a crisp selection ring while Radiant T1 tower, creeps, and Lina share the frame.
    FrameSpec {
        id: "selection_rings_and_bars".to_owned(),
        scene: CaptureScene::Match,
        replay_path: None,
        replay_bytes: Some(rec.bytes.clone()),
        pack_dir: pack.to_path_buf(),
        tick: rec.selection_tick,
        play_from_tick: None,
        fraction_q16: 0,
        perspective: CapturePerspective::Radiant,
        viewport: DEFAULT_VIEWPORT,
        camera: CameraTarget::FocusSeat(0),
        zoom_steps: -1,
        key_steps: Vec::new(),
        pointer_steps: vec![
            PointerStep::pixel_gesture([640, 360], PointerGesture::Down, 0),
            PointerStep::pixel_gesture([640, 360], PointerGesture::Up, 0),
        ],
        batching: CaptureBatching::Indirect,
    }
}

fn verify_selection_rings_and_bars(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    let drawn_heroes = cap
        .world
        .units
        .iter()
        .filter(|u| u.kind == "Hero" && u.drawn)
        .count();
    let drawn_towers = cap
        .world
        .units
        .iter()
        .filter(|u| u.kind == "Tower" && u.drawn)
        .count();
    let drawn_creeps = cap
        .world
        .units
        .iter()
        .filter(|u| u.kind.contains("Creep") && u.drawn)
        .count();
    if drawn_heroes < 2 {
        errs.push(format!("expected >= 2 drawn heroes, got {drawn_heroes}"));
    }
    if drawn_towers < 1 {
        errs.push(format!("expected >= 1 drawn tower, got {drawn_towers}"));
    }
    if drawn_creeps < 2 {
        errs.push(format!("expected >= 2 drawn creeps, got {drawn_creeps}"));
    }
    if cap.gpu.active_selection_effects == 0 || cap.gpu.particle_count < 144 {
        errs.push(format!(
            "expected live steady selected_ring.vpcf (>= 144 rope vertices) particles (selection_effects={}, particles={})",
            cap.gpu.active_selection_effects, cap.gpu.particle_count
        ));
    }
    if cap.ui.world_overlay_quad_count < 16 {
        errs.push(format!(
            "expected dedicated Panorama overhead HP/MP bar quads >= 16 across heroes/tower/creeps, got {}",
            cap.ui.world_overlay_quad_count
        ));
    }
    verify_playable_frame_basics(cap, "selection_rings_and_bars", &mut errs);
    errs
}

/// Live Dota 7029 `.vpcf` auto-attack projectiles (`proj.inflictor == None`) from ranged hero
/// (Shadow Fiend), ranged creep, and Radiant Mid T1 tower simultaneously mid-flight on GPU.
#[must_use]
pub fn auto_attack_projectiles_live_case() -> TestCase {
    TestCase {
        id: "auto_attack_projectiles_live",
        description: "Live Dota 7029 .vpcf auto-attack projectiles for ranged hero, ranged creep, and tower simultaneously rendered on GPU",
        build: build_auto_attack_projectiles_live,
        verify: verify_auto_attack_projectiles_live,
    }
}

fn build_auto_attack_projectiles_live(_replay: &Path, pack: &Path) -> FrameSpec {
    let rec = playable_combat_replay();
    FrameSpec {
        id: "auto_attack_projectiles_live".to_owned(),
        scene: CaptureScene::Match,
        replay_path: None,
        replay_bytes: Some(rec.bytes.clone()),
        pack_dir: pack.to_path_buf(),
        tick: rec.projectiles_tick,
        play_from_tick: Some(rec.attack_start_tick.saturating_sub(1)),
        fraction_q16: 0,
        perspective: CapturePerspective::Radiant,
        viewport: DEFAULT_VIEWPORT,
        camera: CameraTarget::FocusPoint(rec.focus_xy),
        zoom_steps: -1,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

fn verify_auto_attack_projectiles_live(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.gpu.active_projectile_effects < 3 || cap.gpu.particle_count < 10 {
        errs.push(format!(
            "expected live GPU auto-attack .vpcf effects for hero, creep, and tower (projectile_effects={}, particles={})",
            cap.gpu.active_projectile_effects, cap.gpu.particle_count
        ));
    }
    let sources = &cap.world.auto_attack_projectile_sources;
    let has_hero = sources.iter().any(|s| s == "Hero");
    let has_creep = sources.iter().any(|s| s.contains("Creep"));
    let has_tower = sources.iter().any(|s| s == "Tower");
    if !(has_hero && has_creep && has_tower) {
        errs.push(format!(
            "expected simultaneous Hero, Creep, and Tower auto-attack projectiles in flight, got sources={sources:?}"
        ));
    }
    if cap.ui.world_overlay_quad_count < 16 {
        errs.push(format!(
            "expected dedicated Panorama overhead bar quads >= 16, got {}",
            cap.ui.world_overlay_quad_count
        ));
    }
    let drawn_heroes = cap
        .world
        .units
        .iter()
        .filter(|u| u.kind == "Hero" && u.drawn)
        .count();
    let drawn_towers = cap
        .world
        .units
        .iter()
        .filter(|u| u.kind == "Tower" && u.drawn)
        .count();
    if drawn_heroes < 2 || drawn_towers < 1 {
        errs.push(format!(
            "expected heroes >= 2 and tower >= 1 drawn in auto-attack frame (heroes={drawn_heroes}, towers={drawn_towers})"
        ));
    }
    verify_playable_frame_basics(cap, "auto_attack_projectiles_live", &mut errs);
    errs
}

fn build_menu_heroes_grid_and_filters(replay: &Path, pack: &Path) -> FrameSpec {
    let mut spec = base_spec(
        "menu_heroes_grid_and_filters",
        replay,
        pack,
        0,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::Dashboard {
        open_play: false,
        show_recordings: false,
        popup_blur: false,
    };
    spec.pointer_steps = vec![
        PointerStep::panel_gesture(&["TopBarHeroes"], PointerGesture::Down, 0),
        PointerStep::panel_gesture(&["TopBarHeroes"], PointerGesture::Up, PAGE_SETTLE_NS),
    ];
    spec
}

fn verify_menu_heroes_grid_and_filters(cap: &FrameCapture) -> Vec<String> {
    let mut errs = Vec::new();
    for id in [
        "HeroesPage",
        "HeroGrid",
        "CategoryStrength",
        "CategoryAgility",
        "CategoryIntelligence",
        "CategoryAll",
        "CarryButton",
        "SupportButton",
        "Complexity1Button",
        "Complexity2Button",
        "Complexity3Button",
        "MeleeButton",
        "RangedButton",
    ] {
        let ok = cap.ui.panels.iter().any(|p| {
            p.id == id && p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0 && p.opacity_q16 > 0
        });
        if !ok {
            errs.push(format!(
                "expected visible stock DOTAHeroesPage/DOTAHeroGridNew panel {id}"
            ));
        }
    }
    let visible_cards = cap
        .ui
        .panels
        .iter()
        .filter(|p| {
            p.id.starts_with("Card")
                && p.visible
                && p.rect_q6[2] > 0
                && p.rect_q6[3] > 0
                && p.opacity_q16 > 0
        })
        .count();
    if visible_cards < 120 {
        errs.push(format!(
            "expected >= 120 visible hero cards in DOTAHeroGridNew, got {visible_cards}"
        ));
    }
    let [vw, vh] = cap.meta.viewport;
    if let Some(grid) = cap.ui.panels.iter().find(|p| p.id == "HeroGrid") {
        let right_px = (grid.rect_q6[0] + grid.rect_q6[2]) / 64;
        let bottom_px = (grid.rect_q6[1] + grid.rect_q6[3]) / 64;
        if grid.rect_q6[0] < 0 || right_px > vw as i32 + 2 || bottom_px > vh as i32 + 2 {
            errs.push(format!(
                "HeroGrid clipped outside {vw}x{vh} viewport: rect_q6={:?}",
                grid.rect_q6
            ));
        }
    }
    errs
}

fn build_hero_showcase_spec(
    id: &str,
    hero: HeroId,
    hover_ability0: bool,
    replay: &Path,
    pack: &Path,
) -> FrameSpec {
    let mut spec = base_spec(
        id,
        replay,
        pack,
        0,
        CapturePerspective::Spectator,
        CameraTarget::FocusPoint([MID_CENTER, MID_CENTER]),
    );
    spec.scene = CaptureScene::Dashboard {
        open_play: false,
        show_recordings: false,
        popup_blur: false,
    };
    let card_id = crate::hero_card(hero);
    let mut steps = vec![
        PointerStep::panel_gesture(&["TopBarHeroes"], PointerGesture::Down, 0),
        PointerStep::panel_gesture(&["TopBarHeroes"], PointerGesture::Up, PAGE_SETTLE_NS),
        PointerStep::panel_gesture(&["HeroGrid", &card_id], PointerGesture::Down, 0),
        PointerStep::panel_gesture(&["HeroGrid", &card_id], PointerGesture::Up, PAGE_SETTLE_NS),
        // The tabs of the hero come once the grid has gone.
        PointerStep::hover_panel(&["HeroShowcasePage", "HeroName"], PAGE_SETTLE_NS),
    ];
    if hover_ability0 {
        steps.push(PointerStep::hover_panel(
            &["HeroShowcasePage", "ShowcaseAbility0"],
            TOOLTIP_SETTLE_NS,
        ));
    }
    spec.pointer_steps = steps;
    spec
}

fn verify_hero_showcase_common(
    cap: &FrameCapture,
    expected_name: &str,
    expect_tooltip: bool,
) -> Vec<String> {
    let mut errs = Vec::new();
    for id in [
        "HeroShowcasePage",
        "FocusedHeroSetPreview",
        "HeroName",
        "PrimaryAttribute",
        "HeroComplexity",
        "HeroAttackTypeIcon",
        "HeroAbilities",
        "ShowcaseAbility0",
        "HeroStatsSummaryContainer",
        "DemoHeroStartButton",
        "HeroesSecondaryNav",
        "PreviousHero",
        "NextHero",
        "HeroesLoadout",
        "HeroesAbout",
    ] {
        let ok = cap.ui.panels.iter().any(|p| {
            p.id == id && p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0 && p.opacity_q16 > 0
        });
        if !ok {
            errs.push(format!(
                "expected visible stock DOTAHeroPageNewV2 panel {id}"
            ));
        }
    }
    let has_hero_name = cap.ui.panels.iter().any(|p| {
        p.visible
            && p.text
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(expected_name))
    });
    if !has_hero_name {
        errs.push(format!(
            "expected visible localized hero name {expected_name:?} in DOTAHeroPageNewV2"
        ));
    }
    let has_demo_text = cap.ui.panels.iter().any(|p| {
        p.visible
            && p.text
                .as_deref()
                .is_some_and(|t| t.to_ascii_lowercase().contains("demo hero"))
    });
    if !has_demo_text {
        errs.push("expected localized 'Demo Hero' label on DemoHeroButton".into());
    }
    for p in &cap.ui.panels {
        if !p.visible || p.opacity_q16 <= 0 {
            continue;
        }
        if let Some(txt) = p.text.as_deref()
            && (txt.contains("{s:")
                || txt.contains("{S:")
                || txt.contains("{d:")
                || txt.contains("{g:"))
        {
            errs.push(format!(
                "unexpanded dialog token in visible panel id={:?}: {txt:?}",
                p.id
            ));
        }
    }
    if !cap.ui.offscreen_scene_panel
        || !cap.ui.scene_panel_regions.iter().any(|r| {
            r.panel_id == "FocusedHeroSetPreview" && r.atlas_rect[2] > 0 && r.atlas_rect[3] > 0
        })
    {
        errs.push(format!(
            "expected live 3D FocusedHeroSetPreview offscreen render (offscreen_scene_panel={}, regions={:?})",
            cap.ui.offscreen_scene_panel, cap.ui.scene_panel_regions
        ));
    }
    if cap.gpu.palette_count == 0 || cap.gpu.non_identity_bones == 0 {
        errs.push(format!(
            "expected animated 3D hero rig + pedestal in FocusedHeroSetPreview (palettes={}, non_identity_bones={}, buckets={})",
            cap.gpu.palette_count, cap.gpu.non_identity_bones, cap.gpu.bucket_count
        ));
    }
    if expect_tooltip {
        let Some(tip) = cap.ui.active_tooltip.as_ref() else {
            errs.push(
                "expected live dotaoss_core ability tooltip when hovering ShowcaseAbility0".into(),
            );
            return errs;
        };
        if tip.kind != "DOTATooltipAbility" || tip.opacity_q16 <= 0 || tip.quad_count == 0 {
            errs.push(format!(
                "expected visible DOTATooltipAbility on ShowcaseAbility0 hover, got {tip:?}"
            ));
        }
        let has_title = tip.title.as_deref().is_some_and(|t| !t.trim().is_empty());
        if !has_title {
            errs.push(format!(
                "expected non-empty ability tooltip title, got {tip:?}"
            ));
        }
        for txt in tip.title.iter().chain(&tip.body_texts) {
            if txt.contains('%') && txt.matches('%').count() >= 2 && !txt.contains("% ") {
                let mut parts = txt.split('%');
                let _ = parts.next();
                while let Some(tok) = parts.next() {
                    if !tok.is_empty()
                        && tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && parts.next().is_some()
                    {
                        errs.push(format!(
                            "unexpanded %var% token in showcase tooltip: {txt:?}"
                        ));
                        break;
                    }
                }
            }
        }
        let [vw, vh] = cap.meta.viewport;
        if tip.rect_px[0] < 0
            || tip.rect_px[1] < 0
            || tip.rect_px[0] + tip.rect_px[2] > vw as i32 + 1
            || tip.rect_px[1] + tip.rect_px[3] > vh as i32 + 1
        {
            errs.push(format!(
                "showcase ability tooltip clipped outside {vw}x{vh}: {:?}",
                tip.rect_px
            ));
        }
    }
    errs
}

/// Stock `DOTAHeroPageNewV2` showcasing Shadow Fiend + 3D pedestal + hovered `dotaoss_core` ability tooltip.
#[must_use]
pub fn hero_showcase_sf_case() -> TestCase {
    TestCase {
        id: "menu_hero_showcase_sf",
        description: "Stock DOTAHeroPageNewV2 Hero Showcase (Shadow Fiend): 3D turntable/pedestal, stats, abilities, live dotaoss_core Shadowraze tooltip, Demo Hero button",
        build: |replay, pack| {
            build_hero_showcase_spec(
                "menu_hero_showcase_sf",
                HeroId::SHADOW_FIEND,
                true,
                replay,
                pack,
            )
        },
        verify: |cap| verify_hero_showcase_common(cap, "SHADOW FIEND", true),
    }
}

/// Stock `DOTAHeroPageNewV2` showcasing Crystal Maiden + 3D pedestal + wearables.
#[must_use]
pub fn hero_showcase_cm_case() -> TestCase {
    TestCase {
        id: "menu_hero_showcase_cm",
        description: "Stock DOTAHeroPageNewV2 Hero Showcase (Crystal Maiden): 3D turntable/pedestal, ranged Int stats, abilities, Demo Hero button",
        build: |replay, pack| {
            build_hero_showcase_spec(
                "menu_hero_showcase_cm",
                HeroId::CRYSTAL_MAIDEN,
                false,
                replay,
                pack,
            )
        },
        verify: |cap| verify_hero_showcase_common(cap, "CRYSTAL MAIDEN", false),
    }
}

/// Stock `DOTAHeroPageNewV2` showcasing Pudge + 3D pedestal + wearables.
#[must_use]
pub fn hero_showcase_pudge_case() -> TestCase {
    TestCase {
        id: "menu_hero_showcase_pudge",
        description: "Stock DOTAHeroPageNewV2 Hero Showcase (Pudge): 3D turntable/pedestal, melee Str stats, abilities, Demo Hero button",
        build: |replay, pack| {
            build_hero_showcase_spec(
                "menu_hero_showcase_pudge",
                HeroId::PUDGE,
                false,
                replay,
                pack,
            )
        },
        verify: |cap| verify_hero_showcase_common(cap, "PUDGE", false),
    }
}

fn verify_hidpi_text_and_glyph_atlas(
    cap: &FrameCapture,
    expected_viewport: [u32; 2],
    expected_atlas_side: u32,
    require_logo_particles: bool,
) -> Vec<String> {
    let mut errs = Vec::new();
    if cap.meta.viewport != expected_viewport {
        errs.push(format!(
            "expected viewport {:?}, got {:?}",
            expected_viewport, cap.meta.viewport
        ));
    }
    if cap.ui.glyph_atlas_side != expected_atlas_side {
        errs.push(format!(
            "expected glyph_atlas_side={expected_atlas_side} at {:?}, got {}",
            expected_viewport, cap.ui.glyph_atlas_side
        ));
    }
    if cap.ui.glyph_atlas_overflows != 0 {
        errs.push(format!(
            "glyph atlas overflowed {} times at {:?}",
            cap.ui.glyph_atlas_overflows, expected_viewport
        ));
    }
    if cap.ui.glyph_atlas_glyph_count == 0 {
        errs.push("expected non-empty rasterized glyphs in glyph atlas".into());
    }
    if cap.ui.glyph_atlas_used_rows >= cap.ui.glyph_atlas_side {
        errs.push(format!(
            "glyph atlas used_rows={} reached side={}",
            cap.ui.glyph_atlas_used_rows, cap.ui.glyph_atlas_side
        ));
    }
    if cap.ui.clamped_frames != 0 {
        errs.push(format!(
            "expected clamped_frames=0, got {}",
            cap.ui.clamped_frames
        ));
    }
    if require_logo_particles && cap.ui.offscreen_particle_scene_rows == 0 {
        errs.push(
            "expected active #HomeButtonMap Dota logo smoke/embers particles (>0 rows)".into(),
        );
    }
    let vw_q6 = (expected_viewport[0] as i32) * 64;
    let vh_q6 = (expected_viewport[1] as i32) * 64;
    let mut visible_text_panels = 0usize;
    for p in &cap.ui.panels {
        if !p.visible || p.opacity_q16 == 0 {
            continue;
        }
        let Some(txt) = p.text.as_deref() else {
            continue;
        };
        if txt.trim().is_empty() {
            continue;
        }
        let [x, y, w, h] = p.rect_q6;
        if w <= 0 || h <= 0 {
            continue;
        }
        let [cx0, cy0, cx1, cy1] = p.clip_q6;
        if cx1 <= cx0 || cy1 <= cy0 {
            continue;
        }
        if x + w <= 0 || y + h <= 0 || x >= vw_q6 || y >= vh_q6 {
            continue;
        }
        visible_text_panels += 1;
        if x < -64 || y < -64 || x + w > vw_q6 + 128 || y + h > vh_q6 + 128 {
            errs.push(format!(
                "visible text panel {:?} ({txt:?}) overflows viewport {:?}: rect_q6={:?}",
                p.id, expected_viewport, p.rect_q6
            ));
        }
    }
    if visible_text_panels < 10 {
        errs.push(format!(
            "expected >=10 visible text panels at {:?}, got {visible_text_panels}",
            expected_viewport
        ));
    }
    errs
}

/// Main Menu at `1920×1080` with Dota logo smoke/embers and stock queue cards.
#[must_use]
pub fn menu_dashboard_1080p_case() -> TestCase {
    TestCase {
        id: "menu_dashboard_1080p",
        description: "Main Menu at 1920x1080: Dota logo smoke/embers, 1024px glyph atlas, balanced queue card lighting",
        build: |replay, pack| {
            let mut spec = build_menu_dashboard_home_play_replays(replay, pack);
            spec.id = "menu_dashboard_1080p".to_owned();
            spec.viewport = [1920, 1080];
            spec
        },
        verify: |cap| verify_hidpi_text_and_glyph_atlas(cap, [1920, 1080], 1024, true),
    }
}

/// Main Menu at `3840×2160` (4K HiDPI): adaptive 2048px glyph atlas, zero eviction/overflow, Dota logo smoke/embers.
#[must_use]
pub fn menu_dashboard_4k_case() -> TestCase {
    TestCase {
        id: "menu_dashboard_4k",
        description: "Main Menu at 3840x2160 (4K HiDPI): 2048px glyph atlas, zero overflow/clipping, crisp 2x glyphs, Dota logo smoke/embers",
        build: |replay, pack| {
            let mut spec = build_menu_dashboard_home_play_replays(replay, pack);
            spec.id = "menu_dashboard_4k".to_owned();
            spec.viewport = [3840, 2160];
            spec
        },
        verify: |cap| verify_hidpi_text_and_glyph_atlas(cap, [3840, 2160], 2048, true),
    }
}

/// Dense In-Match HUD + Shop + Item Tooltip at `1920×1080`.
#[must_use]
pub fn hud_match_1080p_case() -> TestCase {
    TestCase {
        id: "hud_match_1080p",
        description: "In-Match HUD + Shop Basics + Item Tooltip at 1920x1080",
        build: |replay, pack| {
            let mut spec = build_hud_shop_basics_green_use_tooltip(replay, pack);
            spec.id = "hud_match_1080p".to_owned();
            spec.viewport = [1920, 1080];
            spec
        },
        verify: |cap| verify_hidpi_text_and_glyph_atlas(cap, [1920, 1080], 1024, false),
    }
}

/// Dense In-Match HUD + Shop + Item Tooltip at `3840×2160` (4K HiDPI).
#[must_use]
pub fn hud_match_4k_case() -> TestCase {
    TestCase {
        id: "hud_match_4k",
        description: "In-Match HUD + Shop Basics + Item Tooltip at 3840x2160 (4K HiDPI): 2048px glyph atlas, zero eviction/overflow, crisp 2x glyphs",
        build: |replay, pack| {
            let mut spec = build_hud_shop_basics_green_use_tooltip(replay, pack);
            spec.id = "hud_match_4k".to_owned();
            spec.viewport = [3840, 2160];
            spec
        },
        verify: |cap| verify_hidpi_text_and_glyph_atlas(cap, [3840, 2160], 2048, false),
    }
}

/// Recorded live `dotaoss` Sniper Take Aim (`SightCone` 140°) replay capturing three states at
/// the exact same Sniper position and camera:
/// 1. `off_tick`: Take Aim OFF (full 360° vision — NW pocket behind Sniper brightly lit),
/// 2. `alone_tick`: Take Aim ON alone (140° forward cone lit, NW pocket behind darkened in FoW),
/// 3. `with_ally_tick`: Take Aim ON with an allied unit behind Sniper (shared team vision lifts FoW).
pub struct SniperSightConeReplay {
    pub bytes: Vec<u8>,
    pub focus_xy: [i32; 2],
    pub off_tick: u32,
    pub alone_tick: u32,
    pub with_ally_tick: u32,
}

pub fn sniper_sight_cone_replay() -> &'static SniperSightConeReplay {
    static SNIPER_REPLAY: OnceLock<SniperSightConeReplay> = OnceLock::new();
    SNIPER_REPLAY.get_or_init(|| {
        let scratch = Scratch::new("sniper_sight_cone_capture");
        let path = scratch.join("match.drp");
        let focus_xy;
        let off_tick;
        let alone_tick;
        let with_ally_tick;
        {
            let server = crate::Server::solo_cheats_recording(path.clone());
            let [mut radiant, mut dire] = server.playing([HeroId::SNIPER, HeroId::LINA]);

            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::StartGame)));
            crate::Client::step(&mut radiant, &mut dire);

            // Flat mid-river corridor (NW <-> SE, tier 0, >2500u from Radiant T1 Mid so no
            // allied building reveals behind Sniper).
            let sniper_start = Vec2::from_ints(9160, 9270);
            let sniper_face_target = Vec2::from_ints(9440, 8990);
            let front_dire_creep = Vec2::from_ints(9760, 8670);
            // Place Dire Lina 180° behind Sniper (>720u > Lina's 670 attack range, teleported
            // AFTER Take Aim engages so she never attacks from vision or triggers attack-reveal).
            let behind_lina = Vec2::from_ints(8680, 9750);
            let behind_ally_creep = Vec2::from_ints(8600, 9830);

            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::Levels { count: 7 })));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::Teleport { at: sniper_start }),
            ));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::CreateCreeps {
                    enemy: true,
                    at: front_dire_creep,
                }),
            ));
            crate::Client::step(&mut radiant, &mut dire);

            // Learn Take Aim (AbilitySlot(2)) and turn Sniper cleanly SE along the river.
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Learn(AbilitySlot::of::<2>())));
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Move(sniper_face_target)));
            for _ in 0..10 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Stop));
            crate::Client::step(&mut radiant, &mut dire);

            // Control tick BEFORE Take Aim: Sniper stands at the exact same position and facing
            // with full 360° vision (SightCone == None), illuminating the NW pocket behind him.
            let snap_off = radiant.frame().snapshot();
            let sniper_off = snap_off
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::SNIPER))
                .expect("Radiant Sniper in Take-Aim-off control snapshot");
            assert!(
                dotaoss_core::SightCone::from_unit(sniper_off).is_none(),
                "Sniper must have no SightCone before casting Take Aim"
            );
            off_tick = radiant.frame().header().tick;

            // Activate Take Aim so Sniper's personal SightCone (140 deg) engages, then place Lina behind.
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Cast(AbilitySlot::of::<2>(), Target::None),
            ));
            crate::Client::step(&mut radiant, &mut dire);
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Setup(Cheat::Teleport { at: behind_lina }),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(ds, Action::Stop));
            for _ in 0..2 {
                crate::Client::step(&mut radiant, &mut dire);
            }

            let snap_alone = radiant.frame().snapshot();
            let sniper = snap_alone
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::SNIPER))
                .expect("Radiant Sniper in alone snapshot");
            assert!(
                dotaoss_core::SightCone::from_unit(sniper).is_some(),
                "Sniper must have active Take Aim SightCone at alone_tick"
            );
            let front_visible_alone = snap_alone.units.iter().any(|u| {
                u.team == Team::Dire
                    && matches!(
                        u.kind,
                        UnitKind::CreepMelee
                            | UnitKind::CreepRanged
                            | UnitKind::CreepFlagbearer
                            | UnitKind::CreepSiege
                    )
                    && u.pos
                        .within(front_dire_creep, dotaoss_proto::Fixed::from_int(500))
            });
            assert!(
                front_visible_alone,
                "Dire creep inside Sniper's 140-degree forward cone must be visible in Radiant view"
            );
            assert!(
                !snap_alone
                    .units
                    .iter()
                    .any(|u| u.hero == Some(HeroId::LINA)),
                "Dire Lina behind Sniper must be hidden by Sniper's 140-degree SightCone when alone"
            );
            focus_xy = [sniper.pos.x.raw >> 16, sniper.pos.y.raw >> 16];
            alone_tick = radiant.frame().header().tick;

            // Spawn an allied Radiant unit behind Sniper while Take Aim is STILL active:
            // shared team vision must reveal behind Sniper (zero teammate blackout).
            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::CreateCreeps {
                    enemy: false,
                    at: behind_ally_creep,
                }),
            ));
            for _ in 0..3 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            let snap_ally = radiant.frame().snapshot();
            let sniper_after = snap_ally
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::SNIPER))
                .expect("Radiant Sniper in with_ally snapshot");
            assert!(
                dotaoss_core::SightCone::from_unit(sniper_after).is_some(),
                "Sniper must still have active Take Aim SightCone at with_ally_tick"
            );
            assert!(
                snap_ally.units.iter().any(|u| u.hero == Some(HeroId::LINA)),
                "Allied unit behind Sniper must reveal Dire Lina under shared team vision"
            );
            with_ally_tick = radiant.frame().header().tick;

            for _ in 0..4 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            radiant.act(Input::Leave);
            dire.act(Input::EndTurn);
            radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        }
        let bytes = fs::read(&path).expect("read recorded sniper sight cone replay");
        SniperSightConeReplay {
            bytes,
            focus_xy,
            off_tick,
            alone_tick,
            with_ally_tick,
        }
    })
}

/// Shared screen-space rect over the flat NW Radiant riverbank directly behind Sniper:
/// lit at ~99 luma when Take Aim is OFF (`360°` vision) or when an ally stands behind him,
/// and darkened to ~71 luma in FoW when Sniper is alone with Take Aim (`140°` `SightCone`) active.
pub const SNIPER_BEHIND_NW_RECT: [f32; 4] = [0.14, 0.20, 0.28, 0.32];
pub const SNIPER_FRONT_BANK_RECT: [f32; 4] = [0.14, 0.56, 0.34, 0.72];
const SNIPER_FRONT_RIVER_RECT: [f32; 4] = [0.54, 0.62, 0.72, 0.82];

/// Control capture at identical Sniper position/camera BEFORE casting Take Aim (`SightCone` OFF):
/// Sniper's unrestricted 360° 1800u vision illuminates the NW pocket behind him.
#[must_use]
pub fn fog_sniper_sight_cone_off_case() -> TestCase {
    TestCase {
        id: "fog_sniper_sight_cone_off",
        description: "Sniper Take Aim OFF control: unrestricted 360-degree vision illuminates both SE river and NW behind-Sniper pocket",
        build: |_replay, pack| {
            let rec = sniper_sight_cone_replay();
            FrameSpec {
                id: "fog_sniper_sight_cone_off".to_owned(),
                scene: CaptureScene::Match,
                replay_path: None,
                replay_bytes: Some(rec.bytes.clone()),
                pack_dir: pack.to_path_buf(),
                tick: rec.off_tick,
                play_from_tick: None,
                fraction_q16: 0,
                perspective: CapturePerspective::Radiant,
                viewport: DEFAULT_VIEWPORT,
                camera: CameraTarget::FocusPoint(rec.focus_xy),
                zoom_steps: -3,
                key_steps: Vec::new(),
                pointer_steps: Vec::new(),
                batching: CaptureBatching::Indirect,
            }
        },
        verify: |cap| {
            let mut errs = Vec::new();
            if cap.meta.perspective != CapturePerspective::Radiant {
                errs.push(format!(
                    "expected Radiant perspective, got {:?}",
                    cap.meta.perspective
                ));
            }
            if cap.gpu.visible_instances < 50 || cap.gpu.visible_triangles < 1000 {
                errs.push(format!(
                    "expected rich world draws, got instances={} tris={}",
                    cap.gpu.visible_instances, cap.gpu.visible_triangles
                ));
            }
            let [x0, y0, x1, y1] = SNIPER_BEHIND_NW_RECT;
            let behind_nw = mean_luma_rect(cap, x0, y0, x1, y1);
            if !behind_nw.is_finite() || behind_nw < 85.0 {
                errs.push(format!(
                    "expected lit NW riverbank behind Sniper with Take Aim OFF, got luma={behind_nw:.1}"
                ));
            }
            if !(cap.view.fog_light > 0.0 && cap.view.fog_light < 1.0) {
                errs.push(format!(
                    "expected active FoW fog_light in (0,1), got {}",
                    cap.view.fog_light
                ));
            }
            errs
        },
    }
}

pub fn mean_luma_rect(cap: &FrameCapture, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let w = cap.meta.viewport[0] as usize;
    let h = cap.meta.viewport[1] as usize;
    let px0 = ((w as f32 * x0).round() as usize).min(w.saturating_sub(1));
    let px1 = ((w as f32 * x1).round() as usize).clamp(px0 + 1, w);
    let py0 = ((h as f32 * y0).round() as usize).min(h.saturating_sub(1));
    let py1 = ((h as f32 * y1).round() as usize).clamp(py0 + 1, h);
    let mut sum = 0.0f64;
    let mut count = 0u64;
    for y in py0..py1 {
        for x in px0..px1 {
            let idx = (y * w + x) * 4;
            let r = f64::from(cap.rgba8[idx]);
            let g = f64::from(cap.rgba8[idx + 1]);
            let b = f64::from(cap.rgba8[idx + 2]);
            sum += 0.2126 * r + 0.7152 * g + 0.0722 * b;
            count += 1;
        }
    }
    if count == 0 {
        0.0
    } else {
        (sum / count as f64) as f32
    }
}

/// Sniper Take Aim 140° personal `SightCone` FoW (alone): forward SE wedge lit, behind NW darkened.
#[must_use]
pub fn fog_sniper_sight_cone_alone_case() -> TestCase {
    TestCase {
        id: "fog_sniper_sight_cone_alone",
        description: "Sniper Take Aim 140-degree SightCone alone: SE forward cone illuminated with Lina visible, NW behind darkened in FoW",
        build: |_replay, pack| {
            let rec = sniper_sight_cone_replay();
            FrameSpec {
                id: "fog_sniper_sight_cone_alone".to_owned(),
                scene: CaptureScene::Match,
                replay_path: None,
                replay_bytes: Some(rec.bytes.clone()),
                pack_dir: pack.to_path_buf(),
                tick: rec.alone_tick,
                play_from_tick: None,
                fraction_q16: 0,
                perspective: CapturePerspective::Radiant,
                viewport: DEFAULT_VIEWPORT,
                camera: CameraTarget::FocusPoint(rec.focus_xy),
                zoom_steps: -3,
                key_steps: Vec::new(),
                pointer_steps: Vec::new(),
                batching: CaptureBatching::Indirect,
            }
        },
        verify: |cap| {
            let mut errs = Vec::new();
            if cap.meta.perspective != CapturePerspective::Radiant {
                errs.push(format!(
                    "expected Radiant perspective, got {:?}",
                    cap.meta.perspective
                ));
            }
            if cap.world.viewer.as_deref() != Some("Radiant") {
                errs.push(format!(
                    "expected WorldView viewer Radiant, got {:?}",
                    cap.world.viewer
                ));
            }
            if cap.gpu.visible_instances < 50 || cap.gpu.visible_triangles < 1000 {
                errs.push(format!(
                    "expected rich world draws, got instances={} tris={}",
                    cap.gpu.visible_instances, cap.gpu.visible_triangles
                ));
            }
            // Same Radiant riverbank terrain: inside Sniper's forward cone vs darkened behind him.
            let [fx0, fy0, fx1, fy1] = SNIPER_FRONT_BANK_RECT;
            let [bx0, by0, bx1, by1] = SNIPER_BEHIND_NW_RECT;
            let [rx0, ry0, rx1, ry1] = SNIPER_FRONT_RIVER_RECT;
            let front_bank = mean_luma_rect(cap, fx0, fy0, fx1, fy1);
            let behind_nw = mean_luma_rect(cap, bx0, by0, bx1, by1);
            let front_river = mean_luma_rect(cap, rx0, ry0, rx1, ry1);
            let drawn_heroes = cap
                .world
                .units
                .iter()
                .filter(|u| u.kind == "Hero" && u.drawn)
                .count();
            if drawn_heroes != 1 {
                errs.push(format!(
                    "expected only 1 drawn hero (Sniper; Lina behind cone hidden), got {drawn_heroes}"
                ));
            }
            if !front_bank.is_finite() || !behind_nw.is_finite() || front_bank <= behind_nw + 30.0 {
                errs.push(format!(
                    "expected lit forward riverbank ({front_bank:.1}) brighter than fogged NW behind ({behind_nw:.1})"
                ));
            }
            if !front_river.is_finite() || front_river < 45.0 {
                errs.push(format!(
                    "expected lit SE forward river water ({front_river:.1}) >= 45.0"
                ));
            }
            if !(cap.view.fog_light > 0.0 && cap.view.fog_light < 1.0) {
                errs.push(format!(
                    "expected active FoW fog_light in (0,1), got {}",
                    cap.view.fog_light
                ));
            }
            errs
        },
    }
}

/// Sniper Take Aim 140° personal `SightCone` with an allied unit standing behind him:
/// shared team vision reveals behind Sniper without blacking out teammates.
#[must_use]
pub fn fog_sniper_sight_cone_with_ally_behind_case() -> TestCase {
    TestCase {
        id: "fog_sniper_sight_cone_with_ally_behind",
        description: "Sniper Take Aim 140-degree SightCone with ally behind: shared team vision illuminates NW behind Sniper and reveals enemy creep",
        build: |_replay, pack| {
            let rec = sniper_sight_cone_replay();
            FrameSpec {
                id: "fog_sniper_sight_cone_with_ally_behind".to_owned(),
                scene: CaptureScene::Match,
                replay_path: None,
                replay_bytes: Some(rec.bytes.clone()),
                pack_dir: pack.to_path_buf(),
                tick: rec.with_ally_tick,
                play_from_tick: None,
                fraction_q16: 0,
                perspective: CapturePerspective::Radiant,
                viewport: DEFAULT_VIEWPORT,
                camera: CameraTarget::FocusPoint(rec.focus_xy),
                zoom_steps: -3,
                key_steps: Vec::new(),
                pointer_steps: Vec::new(),
                batching: CaptureBatching::Indirect,
            }
        },
        verify: |cap| {
            let mut errs = Vec::new();
            if cap.meta.perspective != CapturePerspective::Radiant {
                errs.push(format!(
                    "expected Radiant perspective, got {:?}",
                    cap.meta.perspective
                ));
            }
            if cap.world.viewer.as_deref() != Some("Radiant") {
                errs.push(format!(
                    "expected WorldView viewer Radiant, got {:?}",
                    cap.world.viewer
                ));
            }
            if cap.gpu.visible_instances < 50 || cap.gpu.visible_triangles < 1000 {
                errs.push(format!(
                    "expected rich world draws, got instances={} tris={}",
                    cap.gpu.visible_instances, cap.gpu.visible_triangles
                ));
            }
            let [rx0, ry0, rx1, ry1] = SNIPER_FRONT_RIVER_RECT;
            let [bx0, by0, bx1, by1] = SNIPER_BEHIND_NW_RECT;
            let front_se = mean_luma_rect(cap, rx0, ry0, rx1, ry1);
            let behind_nw = mean_luma_rect(cap, bx0, by0, bx1, by1);
            let drawn_heroes = cap
                .world
                .units
                .iter()
                .filter(|u| u.kind == "Hero" && u.drawn)
                .count();
            if drawn_heroes < 2 {
                errs.push(format!(
                    "expected >= 2 drawn heroes (Sniper + ally-revealed Lina behind him), got {drawn_heroes}"
                ));
            }
            if !behind_nw.is_finite()
                || !front_se.is_finite()
                || behind_nw < 85.0
                || front_se < 45.0
            {
                errs.push(format!(
                    "expected both SE forward ({front_se:.1}) and NW ally-revealed ({behind_nw:.1}) ground illuminated"
                ));
            }
            errs
        },
    }
}

/// Recorded deterministic `dotaoss` death replay using Shadow Fiend and Lina (both resident in
/// `playable_showcase_pack_dir`) for unified Live/Replay `ACT_DOTA_DIE` corpse verification.
pub struct DeathCorpseReplay {
    pub bytes: Vec<u8>,
    pub focus_xy: [i32; 2],
    pub alive_tick: u32,
    pub death_tick: u32,
    pub corpse_tick: u32,
    pub lina_id: dotaoss_proto::EntityId,
    pub sf_id: dotaoss_proto::EntityId,
    pub unseen_death_tick: u32,
}

pub fn death_corpse_replay() -> &'static DeathCorpseReplay {
    static DEATH_REPLAY: OnceLock<DeathCorpseReplay> = OnceLock::new();
    DEATH_REPLAY.get_or_init(|| {
        let scratch = Scratch::new("death_corpse_capture");
        let path = scratch.join("match.drp");
        let focus_xy;
        let alive_tick;
        let death_tick;
        let corpse_tick;
        let lina_id;
        let sf_id;
        let unseen_death_tick;
        {
            let server = crate::Server::solo_cheats_recording(path.clone());
            let [mut radiant, mut dire] = server.playing([HeroId::SHADOW_FIEND, HeroId::LINA]);

            let rs = radiant.frame().presented();
            radiant.act(Input::Play(rs, Action::Setup(Cheat::StartGame)));
            crate::Client::step(&mut radiant, &mut dire);

            let (t1_x, t1_y) = radiant
                .frame()
                .snapshot()
                .units
                .iter()
                .filter(|u| u.team == Team::Radiant && u.kind == UnitKind::Tower)
                .min_by_key(|u| {
                    let dx = (u.pos.x.raw >> 16) - MID_CENTER;
                    let dy = (u.pos.y.raw >> 16) - MID_CENTER;
                    i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy)
                })
                .map(|u| (u.pos.x.raw >> 16, u.pos.y.raw >> 16))
                .expect("Radiant Mid T1 tower");

            let sf_pos = Vec2::from_ints(t1_x + 40, t1_y - 120);
            let lina_pos = Vec2::from_ints(t1_x + 210, t1_y + 20);
            focus_xy = [t1_x + 125, t1_y - 50];

            // First: while Dire Lina is still inside Dire fountain (Radiant Fog of War),
            // spawn a Dire creep there and destroy it so `unseen_death_tick` tests FoW suppression.
            let dire_fountain_pos = dire
                .frame()
                .snapshot()
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::LINA))
                .expect("Dire Lina at fountain")
                .pos;
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Setup(Cheat::CreateCreeps {
                    enemy: false,
                    at: dire_fountain_pos,
                }),
            ));
            for _ in 0..4 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            let fog_creep_id = dire
                .frame()
                .snapshot()
                .units
                .iter()
                .find(|u| {
                    u.team == Team::Dire
                        && matches!(u.kind, UnitKind::CreepMelee | UnitKind::CreepRanged)
                })
                .expect("Dire fountain creep")
                .id;
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Setup(Cheat::Destroy {
                    target: Target::Unit(fog_creep_id),
                }),
            ));
            for _ in 0..6 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            unseen_death_tick = radiant.frame().header().tick;

            let rs = radiant.frame().presented();
            radiant.act(Input::Play(
                rs,
                Action::Setup(Cheat::Teleport { at: sf_pos }),
            ));
            let ds = dire.frame().presented();
            dire.act(Input::Play(
                ds,
                Action::Setup(Cheat::Teleport { at: lina_pos }),
            ));
            for _ in 0..8 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            let snap_alive = radiant.frame().snapshot();
            sf_id = snap_alive
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::SHADOW_FIEND))
                .expect("Radiant SF alive")
                .id;
            lina_id = snap_alive
                .units
                .iter()
                .find(|u| u.hero == Some(HeroId::LINA))
                .expect("Dire Lina visible to Radiant before death")
                .id;
            alive_tick = radiant.frame().header().tick;

            // Kill visible Dire Lina cleanly via Cheat::Suicide -> emits EventKind::Died and
            // drops Lina from frame.units() on death_tick.
            let ds = dire.frame().presented();
            dire.act(Input::Play(ds, Action::Setup(Cheat::Suicide)));
            let mut found_death_tick = None;
            for _ in 0..10 {
                crate::Client::step(&mut radiant, &mut dire);
                if radiant.frame().snapshot().unit(lina_id).is_none() {
                    found_death_tick = Some(radiant.frame().header().tick);
                    break;
                }
            }
            death_tick = found_death_tick.expect("Lina dropped from alive units on death tick");

            // Advance 18 ticks (~0.6 s) into ACT_DOTA_DIE for the mid-fall visual capture.
            for _ in 0..18 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            corpse_tick = radiant.frame().header().tick;

            for _ in 0..4 {
                crate::Client::step(&mut radiant, &mut dire);
            }
            radiant.act(Input::Leave);
            dire.act(Input::EndTurn);
            radiant.until("match ended", |app| matches!(app.phase(), Phase::Ended(_)));
        }
        let bytes = fs::read(&path).expect("read recorded death corpse replay");
        DeathCorpseReplay {
            bytes,
            focus_xy,
            alive_tick,
            death_tick,
            corpse_tick,
            lina_id,
            sf_id,
            unseen_death_tick,
        }
    })
}

fn live_corpse_spec(pack: &Path, post_death_steps: u32, corpse_free: bool) -> FrameSpec {
    FrameSpec {
        id: "death_animation_corpse_live".to_owned(),
        scene: CaptureScene::LiveDeathCorpse {
            hero_id: HeroId::SHADOW_FIEND.0,
            victim_hero_id: HeroId::LINA.0,
            post_death_steps,
            corpse_free,
        },
        replay_path: None,
        replay_bytes: None,
        pack_dir: pack.to_path_buf(),
        tick: 0,
        play_from_tick: None,
        fraction_q16: 0,
        perspective: CapturePerspective::Radiant,
        viewport: DEFAULT_VIEWPORT,
        camera: CameraTarget::KeepInitial,
        zoom_steps: -4,
        key_steps: Vec::new(),
        pointer_steps: Vec::new(),
        batching: CaptureBatching::Indirect,
    }
}

/// Lina `post_death_steps` ticks after her death, and the same instant without her body.
#[must_use]
pub fn corpse_and_reference_specs(pack: &Path, post_death_steps: u32) -> [FrameSpec; 2] {
    [false, true].map(|corpse_free| live_corpse_spec(pack, post_death_steps, corpse_free))
}

/// Pixels around a hero-sized box that stands on a Q16.16 world point.
fn hero_box_pixels(cap: &FrameCapture, ground_q16: [i32; 3]) -> [i32; 4] {
    const HALF_WIDTH: f32 = 64.0;
    const HEIGHT: f32 = 128.0;
    let [x, y, z] = ground_q16.map(|v| v as f32 / 65536.0);
    let viewport = [cap.image.width as f32, cap.image.height as f32];
    let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
    for corner in 0..8 {
        let side = |bit: u32| {
            if corner & bit == 0 {
                -HALF_WIDTH
            } else {
                HALF_WIDTH
            }
        };
        let point = [
            x + side(1),
            y + side(2),
            if corner & 4 == 0 { z } else { z + HEIGHT },
            1.0,
        ];
        let clip = |row: usize| -> f32 {
            (0..4)
                .map(|column| cap.camera.view_projection[column][row] * point[column])
                .sum()
        };
        let pixel = [
            (0.5 + 0.5 * clip(0) / clip(3)) * viewport[0],
            (0.5 - 0.5 * clip(1) / clip(3)) * viewport[1],
        ]
        .map(|v| v as i32);
        for axis in 0..2 {
            bounds[axis] = bounds[axis].min(pixel[axis]);
            bounds[axis + 2] = bounds[axis + 2].max(pixel[axis]);
        }
    }
    bounds
}

/// Share of the pixels in `rect` that differ clearly between two captures.
fn changed_share(a: &FrameCapture, b: &FrameCapture, rect: [i32; 4]) -> f64 {
    let [left, top, right, bottom] = rect;
    let changed = (top..bottom)
        .flat_map(|y| (left..right).map(move |x| (x, y)))
        .filter(|&(x, y)| max_channel_diff(rgb_at(a, x, y), rgb_at(b, x, y)) >= 24)
        .count();
    changed as f64 / f64::from((right - left) * (bottom - top))
}

/// Compare a corpse with the same instant without it: the body must cover the ground where it
/// fell, while open ground nearby stays the same.
#[must_use]
pub fn verify_corpse_on_screen(corpse: &FrameCapture, reference: &FrameCapture) -> Vec<String> {
    let [ground] = corpse.world.corpse_ground_q16[..] else {
        return vec![format!(
            "expected one corpse, got {:?}",
            corpse.world.corpse_ground_q16
        )];
    };
    let mut errs = Vec::new();
    if !reference.world.corpse_ground_q16.is_empty() {
        errs.push("the reference capture still has a corpse".into());
    }
    if corpse.meta.tick != reference.meta.tick || corpse.camera != reference.camera {
        errs.push(format!(
            "the reference shows another instant or view: tick {} vs {}",
            corpse.meta.tick, reference.meta.tick
        ));
    }
    let body = hero_box_pixels(corpse, ground);
    let [x, y, z] = ground;
    let open_ground = hero_box_pixels(corpse, [x - (500 << 16), y, z]);
    let [body_share, open_share] =
        [body, open_ground].map(|rect| changed_share(corpse, reference, rect));
    eprintln!(
        "CORPSE_PIXELS tick={} body={body:?} changed={body_share:.3} open_ground={open_ground:?} changed={open_share:.3}",
        corpse.meta.tick
    );
    // A falling and a resting body change about a fifth of this box, and a missing one nothing.
    if body_share < 0.1 {
        errs.push(format!(
            "the corpse does not show at {body:?}: only {:.1}% of the pixels change with it",
            body_share * 100.0
        ));
    }
    if open_share > 0.002 {
        errs.push(format!(
            "open ground at {open_ground:?} changes with the corpse: {:.1}% of the pixels",
            open_share * 100.0
        ));
    }
    errs
}

/// Visual capture of a TRUE LIVE (`Link::Local`) match death: killed enemy hero (`Lina`) playing
/// `ACT_DOTA_DIE` ~0.67 s after `EventKind::UnitDeathPose` beside living Shadow Fiend, with ZERO
/// Replay transport bar, ZERO overhead HP bar over the corpse, and desaturated TopBar `.Dead`
/// portrait with visible respawn countdown timer (Native == Web parity).
#[must_use]
pub fn death_animation_corpse_live_case() -> TestCase {
    TestCase {
        id: "death_animation_corpse_live",
        description: "True live Link::Local hero death playing ACT_DOTA_DIE with zero Replay transport bar, zero corpse HP bar, and TopBar dead portrait greyscale + respawn timer",
        build: |_replay, pack| live_corpse_spec(pack, 20, false),
        verify: |cap| {
            let mut errs = Vec::new();
            // Must be TRUE live match (no Replay transport bar or "FREE CAMERA" replay label).
            if find_panel(&cap.ui.panels, "PlaybackControls").is_some_and(|p| p.visible)
                || cap.ui.panels.iter().any(|p| {
                    p.visible && p.text.as_deref().is_some_and(|t| t.contains("FREE CAMERA"))
                })
            {
                errs.push(
                    "death_animation_corpse_live must be a true live match with ZERO Replay transport bar"
                        .into(),
                );
            }
            let alive_heroes: Vec<_> = cap
                .world
                .units
                .iter()
                .filter(|u| u.kind == "Hero")
                .collect();
            if alive_heroes.len() != 1 {
                errs.push(format!(
                    "expected exactly 1 alive hero (SF; Lina dropped from WorldView on death), got {}",
                    alive_heroes.len()
                ));
            }
            if cap.world.active_corpses != 1 {
                errs.push(format!(
                    "expected exactly 1 active ACT_DOTA_DIE corpse (Lina), got {}",
                    cap.world.active_corpses
                ));
            }
            // Verify TopBar #DirePlayer0 reflects Lina's death: .Dead class, visible respawn timer
            // countdown text, and greyscale portrait (low RGB chroma after 0.2s CSS transition).
            let is_descendant = |mut slot: u32, anc: u32| -> bool {
                for _ in 0..32 {
                    if slot == anc {
                        return true;
                    }
                    let Some(p) = cap.ui.panels.iter().find(|p| p.slot == slot) else {
                        return false;
                    };
                    let Some(par) = p.parent_slot else {
                        return false;
                    };
                    slot = par;
                }
                false
            };
            if let Some(dire0) = find_panel(&cap.ui.panels, "DirePlayer0") {
                if !dire0.classes.iter().any(|c| c == "Dead") {
                    errs.push("expected TopBar #DirePlayer0 to carry .Dead class".into());
                }
                let respawn_lbl = cap
                    .ui
                    .panels
                    .iter()
                    .find(|p| p.id == "RespawnTimerLabel" && is_descendant(p.slot, dire0.slot));
                match respawn_lbl {
                    Some(lbl)
                        if lbl.visible
                            && lbl.opacity_q16 >= 50_000
                            && lbl
                                .text
                                .as_deref()
                                .and_then(|t| t.trim().parse::<u32>().ok())
                                .is_some_and(|secs| secs >= 1) => {}
                    Some(lbl) => errs.push(format!(
                        "expected visible TopBar #DirePlayer0 #RespawnTimerLabel with countdown >= 1, got vis={} op={} text={:?}",
                        lbl.visible, lbl.opacity_q16, lbl.text
                    )),
                    None => errs.push(
                        "missing TopBar #DirePlayer0 #RespawnTimerLabel in death_animation_corpse_live"
                            .into(),
                    ),
                }
                if let Some(hero_img) = cap
                    .ui
                    .panels
                    .iter()
                    .find(|p| p.id == "HeroImage" && is_descendant(p.slot, dire0.slot))
                    && let Some([x0, y0, x1, y1]) = clipped_panel_px(hero_img, cap.meta.viewport)
                {
                    let mut chroma_sum = 0u64;
                    let mut count = 0u64;
                    let w = cap.meta.viewport[0];
                    for y in (y0 + 2)..y1.saturating_sub(2) {
                        for x in (x0 + 2)..x1.saturating_sub(2) {
                            let off = ((y * w + x) * 4) as usize;
                            let r = cap.rgba8[off];
                            let g = cap.rgba8[off + 1];
                            let b = cap.rgba8[off + 2];
                            let hi = r.max(g).max(b);
                            let lo = r.min(g).min(b);
                            chroma_sum += u64::from(hi - lo);
                            count += 1;
                        }
                    }
                    let mean_chroma = if count > 0 {
                        chroma_sum as f64 / count as f64
                    } else {
                        255.0
                    };
                    if mean_chroma > 8.0 {
                        errs.push(format!(
                            "expected desaturated greyscale TopBar #DirePlayer0 #HeroImage (mean chroma <= 8.0), got {mean_chroma:.2}"
                        ));
                    }
                } else {
                    errs.push("missing clipped TopBar #DirePlayer0 #HeroImage".into());
                }
            } else {
                errs.push("missing TopBar #DirePlayer0 in death_animation_corpse_live".into());
            }
            // At least 2 animated hero/unit palettes (living SF + dying Lina corpse + wearables).
            if cap.gpu.palette_count < 2 || cap.gpu.non_identity_bones == 0 {
                errs.push(format!(
                    "expected GPU-skinned living hero + dying corpse palettes, got palettes={} non_identity_bones={}",
                    cap.gpu.palette_count, cap.gpu.non_identity_bones
                ));
            }
            if cap.gpu.visible_instances < 40 || cap.gpu.visible_triangles < 1000 {
                errs.push(format!(
                    "expected rich 3D scene with dying corpse, got instances={} tris={}",
                    cap.gpu.visible_instances, cap.gpu.visible_triangles
                ));
            }
            errs
        },
    }
}

/// Check that a panel's border is an unbroken line of `rgb`, one pixel wide, on all four sides.
fn verify_border_lines(cap: &FrameCapture, id: &str, rgb: [u8; 3], errs: &mut Vec<String>) {
    // The ends of each side belong to the rounded corners.
    const CORNER: i32 = 4;
    let Some(panel) = find_panel(&cap.ui.panels, id) else {
        errs.push(format!("missing #{id} around its border"));
        return;
    };
    let [left, top, right, bottom] = covered_pixels(panel.rect_q6);
    let row = |y: i32| -> Vec<_> { (left + CORNER..right - CORNER).map(|x| (x, y)).collect() };
    let column = |x: i32| -> Vec<_> { (top + CORNER..bottom - CORNER).map(|y| (x, y)).collect() };
    let is_border = |x: i32, y: i32| max_channel_diff(rgb_at(cap, x, y), rgb) <= 3;
    for (side, line, [dx, dy]) in [
        ("top", row(top), [0, 1]),
        ("right", column(right - 1), [-1, 0]),
        ("bottom", row(bottom - 1), [0, -1]),
        ("left", column(left), [1, 0]),
    ] {
        let wrong = line
            .iter()
            .filter(|&&(x, y)| !is_border(x, y) || is_border(x + dx, y + dy))
            .count();
        if line.is_empty() || wrong > 0 {
            errs.push(format!(
                "#{id} {side} border is not one clean line of {rgb:?} at {wrong} of {} pixels, first is {:?}",
                line.len(),
                line.first().map(|&(x, y)| rgb_at(cap, x, y))
            ));
        }
    }
}

/// An outer shadow is darkest where it touches the panel, so any brighter row there is a gap.
fn verify_shadow_touches_boot_card(cap: &FrameCapture, errs: &mut Vec<String>) {
    let Some(card) = find_panel(&cap.ui.panels, "BootLoadingCard") else {
        errs.push("missing #BootLoadingCard above its shadow".into());
        return;
    };
    let [left, _, right, bottom] = covered_pixels(card.rect_q6);
    let row_luma = |y: i32| -> f64 {
        let columns = left + 20..right - 20;
        let count = f64::from(columns.end - columns.start);
        columns.map(|x| luma_at(cap, x, y)).sum::<f64>() / count
    };
    let touching = row_luma(bottom);
    let darkest = (bottom..bottom + 12).map(row_luma).fold(touching, f64::min);
    let background = row_luma(bottom + 24);
    if touching > darkest + 1.0 || touching + 8.0 > background {
        errs.push(format!(
            "#BootLoadingCard shadow leaves a gap at row {bottom}: luma {touching:.1}, darkest shadow row {darkest:.1}, background {background:.1}"
        ));
    }
}

/// Visual capture of the unified boot-time shader precompilation loading screen (`#BootLoadingOverlay`)
/// showing the progress bar and `"Compiling shaders (compiled / total)"` label (Native == Web parity).
#[must_use]
pub fn loading_shader_progress_bar_case() -> TestCase {
    TestCase {
        id: "loading_shader_progress_bar",
        description: "Boot-time shader precompilation loading overlay with progress bar and exact (compiled / total) counter covering Dashboard before Main Menu unlocks",
        build: |_replay, pack| {
            let total = gemdota_present::api::RenderDevice::precompile_total();
            let compiled = total / 2;
            FrameSpec {
                id: "loading_shader_progress_bar".to_owned(),
                scene: CaptureScene::BootShaderLoading { compiled, total },
                replay_path: None,
                replay_bytes: None,
                pack_dir: pack.to_path_buf(),
                tick: 0,
                play_from_tick: None,
                fraction_q16: 0,
                perspective: CapturePerspective::Spectator,
                viewport: DEFAULT_VIEWPORT,
                camera: CameraTarget::KeepInitial,
                zoom_steps: 0,
                key_steps: Vec::new(),
                pointer_steps: Vec::new(),
                batching: CaptureBatching::Indirect,
            }
        },
        verify: |cap| {
            let mut errs = Vec::new();
            let total = gemdota_present::api::RenderDevice::precompile_total();
            let compiled = total / 2;
            let expected_label = format!("Compiling shaders ({compiled} / {total})");

            let alpha0 = cap
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] < 255)
                .count();
            if alpha0 > 0 {
                errs.push(format!(
                    "expected opaque loading_shader_progress_bar frame, found {alpha0} transparent pixels"
                ));
            }

            for panel_id in [
                "BootLoadingOverlay",
                "BootLoadingCard",
                "BootLoadingTitle",
                "BootShaderProgressBar",
                "BootShaderProgressLabel",
            ] {
                match find_panel(&cap.ui.panels, panel_id) {
                    Some(p) if p.visible && p.rect_q6[2] > 0 && p.rect_q6[3] > 0 => {}
                    Some(p) => errs.push(format!(
                        "panel #{panel_id} must be visible with non-zero rect, got visible={} rect={:?}",
                        p.visible, p.rect_q6
                    )),
                    None => errs.push(format!("missing #{panel_id} panel")),
                }
            }

            if let Some(overlay) = find_panel(&cap.ui.panels, "BootLoadingOverlay") {
                let w = overlay.rect_q6[2] / 64;
                let h = overlay.rect_q6[3] / 64;
                if w < cap.meta.viewport[0] as i32 - 2 || h < cap.meta.viewport[1] as i32 - 2 {
                    errs.push(format!(
                        "#BootLoadingOverlay must cover full viewport {:?}, got {w}x{h}",
                        cap.meta.viewport
                    ));
                }
            }

            if let Some(title) = find_panel(&cap.ui.panels, "BootLoadingTitle") {
                let text = title.text.as_deref().unwrap_or("").trim();
                if text.is_empty() || text.contains('#') {
                    errs.push(format!(
                        "#BootLoadingTitle must resolve localized title text, got {text:?}"
                    ));
                }
            }

            if let Some(label) = find_panel(&cap.ui.panels, "BootShaderProgressLabel") {
                let text = label.text.as_deref().unwrap_or("").trim();
                if text != expected_label {
                    errs.push(format!(
                        "#BootShaderProgressLabel expected {expected_label:?}, got {text:?}"
                    ));
                }
            }

            for id in ["BootLoadingCard", "BootShaderProgressBar"] {
                verify_border_lines(cap, id, [0x5b, 0x6a, 0x73], &mut errs);
            }
            verify_shadow_touches_boot_card(cap, &mut errs);

            // Verify visible colored progress fill pixels inside #BootShaderProgressBar (left half bright stock fill vs right half dark track).
            if let Some(bar) = find_panel(&cap.ui.panels, "BootShaderProgressBar") {
                let bx0 = (bar.rect_q6[0] / 64).max(0) as u32;
                let by0 = (bar.rect_q6[1] / 64).max(0) as u32;
                let bw = (bar.rect_q6[2] / 64).max(1) as u32;
                let bh = (bar.rect_q6[3] / 64).max(1) as u32;
                let w = cap.meta.viewport[0];
                let sample_y = (by0 + bh / 2).min(cap.meta.viewport[1] - 1);
                let left_x = (bx0 + bw / 4).min(w - 1);
                let right_x = (bx0 + (bw * 3) / 4).min(w - 1);
                let l_off = ((sample_y * w + left_x) * 4) as usize;
                let r_off = ((sample_y * w + right_x) * 4) as usize;
                let left_r = cap.rgba8[l_off];
                let right_r = cap.rgba8[r_off];
                if left_r <= right_r.saturating_add(40) {
                    errs.push(format!(
                        "#BootShaderProgressBar fill not visible at 50%: left_rgb={:?} right_rgb={:?} bar_px=[{bx0},{by0},{bw},{bh}]",
                        &cap.rgba8[l_off..l_off + 3],
                        &cap.rgba8[r_off..r_off + 3],
                    ));
                }
            }
            errs
        },
    }
}
