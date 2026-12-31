//! Canonical binary-verified Dota 2 `7.42a` (`build 7029`) ConVar, VPK asset, and runtime constants.
//!
//! Every constant in this module carries a machine-readable `[source: ...]` tag checked by
//! `tools/gates.py` (and verified directly against the installed `libclient.so` and VPK archives
//! when `--provenance --dota-dir <path>` is run):
//! - `convar:<name>=<default>` — ConVar name and default verified in `libclient.so`
//! - `vpk:<relative_path>` — asset path verified in `{dota,core}/pak01_dir.vpk`
//! - `vpk_payload:<relative_path>=<symbol>` — symbol verified inside a VPK asset payload
//! - `binary:<string_or_symbol>` — literal string/symbol verified in `libclient.so`
//! - `derived:<basis>` — mathematically derived from verified ConVars or Q16.16 fixed-point scale
//! - `UNVERIFIED:<reason>` — explicitly tracked unverified values under a strict cap in `tools/gates.py`

/// Fixed-point Q16.16 scale (`1 << 16`). [source: derived:Q16.16 fixed-point representation]
pub const Q16: i64 = 1 << 16;

// --- Fog of war ConVars (`libclient.so`, Dota 2 7.42a build 7029) ---

/// How many times a second a cell of the fog could go from dark to lit. The rate of the other half of
/// the way, `fow_degree_fade_in_rate2`, is the same. [source: convar:fow_degree_fade_in_rate1=4.0]
pub const FOW_FADE_IN_RATE: i64 = 4;

/// How many times a second it could go from lit to dark, `fow_degree_fade_out_rate2` being the same.
/// [source: convar:fow_degree_fade_out_rate1=4.0]
pub const FOW_FADE_OUT_RATE: i64 = 4;

// --- Unit selection (Dota 2 7.42a build 7029) ---

/// The hitboxes a unit is pointed at by, and those of a model without them, such as a building.
/// They are on its root, so what moves on the body does not move them.
/// [source: binary:select_low]
pub const SELECTION_HITBOX_SETS: [&str; 2] = ["select_low", "default"];

// --- Camera ConVars (`libclient.so`, Dota 2 7.42a build 7029) ---

/// Camera pan speed (`3000.0` world units/sec). [source: convar:dota_camera_speed=3000.0]
pub const CAMERA_SPEED_Q16: i64 = 3000 * Q16;

/// Default camera distance (`1200.0`). [source: convar:dota_camera_distance=1200.0]
pub const CAMERA_DISTANCE_Q16: i64 = 1200 * Q16;

/// Minimum zoomed-in camera distance (`1134.0`). [source: convar:dota_camera_distance_min=1134.0]
pub const CAMERA_DISTANCE_MIN_Q16: i64 = 1134 * Q16;

/// Team-spectator camera distance (`2600.0`). [source: convar:dota_camera_distance_teamspec=2600.0]
pub const CAMERA_DISTANCE_TEAMSPEC_Q16: i64 = 2600 * Q16;

/// Camera yaw (`90.0` deg, +Y north = `16384` brads). [source: convar:dota_camera_yaw=90.0]
pub const CAMERA_YAW_BRADS: u16 = 16384;

/// Default maximum camera pitch (`60.0` deg downward = `54613` brads). [source: convar:dota_camera_pitch_max=60.0]
pub const CAMERA_PITCH_MAX_BRADS: u16 = 54613;

/// Zoomed-in minimum camera pitch (`38.0` deg downward = `58618` brads). [source: convar:dota_camera_pitch_min=38.0]
pub const CAMERA_PITCH_MIN_BRADS: u16 = 58618;

/// Denominator for Hor+ focal-length-to-viewport-height ratios below. [source: derived:1e6 fixed denominator]
pub const CAMERA_FOCAL_SCALE: u64 = 1_000_000;

/// Calibrated default focal ratio (`829 / 1080 = 0.767593`, 66.1 deg vertical FOV at `dota_camera_fov_max = 70.0`). [source: convar:dota_camera_fov_max=70.0]
pub const CAMERA_FOCAL_RATIO_DEFAULT: i64 = 767_593;

/// Calibrated zoom-in focal ratio derived with the same factor from `dota_camera_fov_min = 45.0`. [source: convar:dota_camera_fov_min=45.0]
pub const CAMERA_FOCAL_RATIO_ZOOM_IN: i64 = 1_297_578;

/// Calibrated team-spectator focal ratio derived with the same factor from `dota_camera_fov_min_teamspec = 55.0`. [source: convar:dota_camera_fov_min_teamspec=55.0]
pub const CAMERA_FOCAL_RATIO_TEAMSPEC: i64 = 1_032_479;

/// Camera ground-height smoothing grid half-extent (`8` -> 17x17 offsets `-8..=+8`). [source: convar:dota_camera_smooth_count=8]
pub const CAMERA_SMOOTH_HALF_EXTENT: i32 = 8;

/// Camera ground-height smoothing grid step (`1.5 * 96.0 = 144` world units). [source: convar:dota_camera_smooth_distance=96.0]
pub const CAMERA_SMOOTH_STEP_Q16: i32 = 144 << 16;

/// Valid ground height threshold in camera ground smoothing (`z > -1000.0`). [source: binary:dota_camera_smooth_distance]
pub const CAMERA_VALID_GROUND_MIN_Q16: i32 = -1000 << 16;

/// Camera terrain sample period (`0.1` s = `100_000_000` ns). [source: convar:dota_camera_terrain_sample_timer_duration=0.1]
pub const CAMERA_TERRAIN_SAMPLE_PERIOD_NS: u64 = 100_000_000;

/// Edge-pan margin numerator (`0.008` fraction of viewport extent). [source: convar:dota_camera_edgemove_tolerance=0.008]
pub const CAMERA_EDGEMOVE_TOLERANCE_NUM: u32 = 8;

/// Edge-pan margin denominator (`1000` for `0.008`). [source: derived:denominator for dota_camera_edgemove_tolerance]
pub const CAMERA_EDGEMOVE_TOLERANCE_DEN: u32 = 1000;

/// Compute the integer pixel edge-pan border width from `dota_camera_edgemove_tolerance = 0.008`
/// (`libclient.so`) for `viewport`.
#[must_use]
pub const fn edge_pan_margin_px(viewport: [u32; 2]) -> u32 {
    let min_dim = if viewport[0] < viewport[1] {
        viewport[0]
    } else {
        viewport[1]
    };
    let px = (min_dim.saturating_mul(CAMERA_EDGEMOVE_TOLERANCE_NUM)
        + CAMERA_EDGEMOVE_TOLERANCE_DEN / 2)
        / CAMERA_EDGEMOVE_TOLERANCE_DEN;
    if px == 0 { 1 } else { px }
}

// --- Overhead Healthbar & Selection Assets (`libclient.so` & `pak01_dir.vpk`, build 7029) ---

/// Minor vertical HP marker interval (`250.0` HP). [source: convar:dota_health_per_vertical_marker=250.0]
pub const HEALTH_PER_VERTICAL_MARKER: u32 = 250;

/// Major vertical HP marker interval (`1000` HP, 4x minor tick, visually observed in golden captures). [source: UNVERIFIED:visual capture measurement, no dedicated ConVar found]
pub const HEALTH_MAJOR_VERTICAL_MARKER: u32 = 1000;

/// Stock overhead healthbar sprite sheet (`CDotaHealthBarsLayerRenderer`). [source: vpk:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c]
pub const WORLD_HEALTHBAR_SHEET_PATH: &str =
    "materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c";

/// Stock notched creep healthbar background SVG. [source: vpk:panorama/images/hud/health_bars/creep_health_bar_background.vsvg_c]
pub const CREEP_HEALTHBAR_BG_PATH: &str =
    "panorama/images/hud/health_bars/creep_health_bar_background.vsvg_c";

/// Stock notched creep healthbar foreground SVG. [source: vpk:panorama/images/hud/health_bars/creep_health_bar_foreground.vsvg_c]
pub const CREEP_HEALTHBAR_FG_PATH: &str =
    "panorama/images/hud/health_bars/creep_health_bar_foreground.vsvg_c";

/// Named sequence inside `healthbar_sheet.vtex_c` used for opaque vertical HP ticks. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=hbuv_black]
pub const WORLD_HEALTHBAR_TICK_SEQUENCE: &str = "hbuv_black";

/// Named sequence inside `healthbar_sheet.vtex_c` for the notched tower/fort outer frame. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=hbuv_healthbar_fort_bg]
pub const WORLD_HEALTHBAR_FORT_BG_SEQUENCE: &str = "hbuv_healthbar_fort_bg";

/// Named sequence inside `healthbar_sheet.vtex_c` for the notched tower/fort empty track. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=tintable_large_empty]
pub const WORLD_HEALTHBAR_LARGE_EMPTY_SEQUENCE: &str = "tintable_large_empty";

/// Named sequence inside `healthbar_sheet.vtex_c` for the notched tower/fort HP fill. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=tintable_large_full]
pub const WORLD_HEALTHBAR_LARGE_FULL_SEQUENCE: &str = "tintable_large_full";

/// Named sequence inside `healthbar_sheet.vtex_c` behind the bar of Roshan and a Tormentor. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=hbuv_healthbar_large_bg]
pub const WORLD_HEALTHBAR_LARGE_BG_SEQUENCE: &str = "hbuv_healthbar_large_bg";

/// Named sequence inside `healthbar_sheet.vtex_c` behind the bar of a tower and barracks. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=hbuv_tower_bg]
pub const WORLD_HEALTHBAR_TOWER_BG_SEQUENCE: &str = "hbuv_tower_bg";

/// Named sequence inside `healthbar_sheet.vtex_c` for the empty track of a tower. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=tintable_tower_empty]
pub const WORLD_HEALTHBAR_TOWER_EMPTY_SEQUENCE: &str = "tintable_tower_empty";

/// Named sequence inside `healthbar_sheet.vtex_c` for the HP fill of a tower. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=tintable_tower_full]
pub const WORLD_HEALTHBAR_TOWER_FULL_SEQUENCE: &str = "tintable_tower_full";

/// Named sequence inside `healthbar_sheet.vtex_c` for a hit that is left. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=tintable_pip]
pub const WORLD_HEALTHBAR_PIP_SEQUENCE: &str = "tintable_pip";

/// Named sequence inside `healthbar_sheet.vtex_c` for a hit that was taken. [source: vpk_payload:materials/vgui/hud/health_sheet/healthbar_sheet.vtex_c=tintable_pip_bg]
pub const WORLD_HEALTHBAR_PIP_EMPTY_SEQUENCE: &str = "tintable_pip_bg";

// --- Stock HUD Buff & Innate Icons (`pak01_dir.vpk`, Dota 2 7.42a build 7029) ---

/// Fountain rejuvenation aura buff icon. [source: vpk:panorama/images/spellicons/fountain_heal_png.vtex_c]
pub const MAP_RULE_FOUNTAIN_ICON_PATH: &str = "panorama/images/spellicons/fountain_heal_png.vtex_c";

/// Tower protection aura buff icon. [source: vpk:panorama/images/spellicons/tower_armor_aura_png.vtex_c]
pub const MAP_RULE_TOWER_GUARD_ICON_PATH: &str =
    "panorama/images/spellicons/tower_armor_aura_png.vtex_c";

/// Building backdoor protection buff icon. [source: vpk:panorama/images/spellicons/backdoor_protection_png.vtex_c]
pub const MAP_RULE_BACKDOOR_ICON_PATH: &str =
    "panorama/images/spellicons/backdoor_protection_png.vtex_c";

/// Glyph of Fortification buff icon. [source: vpk:panorama/images/spellicons/fountain_glyph_png.vtex_c]
pub const MAP_RULE_FORTIFIED_ICON_PATH: &str =
    "panorama/images/spellicons/fountain_glyph_png.vtex_c";

/// Outpost capture guard buff icon. [source: vpk:panorama/images/spellicons/icon_outpost_png.vtex_c]
pub const MAP_RULE_OUTPOST_ICON_PATH: &str = "panorama/images/spellicons/icon_outpost_png.vtex_c";

/// Fallback innate ability badge icon. [source: vpk:panorama/images/hud/facets/innate_icon_png.vtex_c]
pub const INNATE_ABILITY_ICON_PATH: &str = "panorama/images/hud/facets/innate_icon_png.vtex_c";

/// Stock persistent unit selection & hover ground ring particle. [source: vpk:particles/ui_mouseactions/selected_ring.vpcf_c]
pub const SELECTION_SELECTED_RING_PARTICLE: &str = "particles/ui_mouseactions/selected_ring.vpcf";

/// Stock one-shot selection click flash particle. [source: vpk:particles/ui_mouseactions/select_unit.vpcf_c]
pub const SELECTION_UNIT_PARTICLE: &str = "particles/ui_mouseactions/select_unit.vpcf";

/// Stock unit-targeted order pulse ring particle (child `_b`). [source: vpk:particles/ui_mouseactions/clicked_unit_select.vpcf_c]
pub const SELECTION_CLICKED_UNIT_PARTICLE: &str =
    "particles/ui_mouseactions/clicked_unit_select.vpcf";

/// Stock unit-targeted order hit flash ring particle (children `_b`, `_c`). [source: vpk:particles/ui_mouseactions/selected_ring_hit.vpcf_c]
pub const SELECTION_RING_HIT_PARTICLE: &str = "particles/ui_mouseactions/selected_ring_hit.vpcf";

/// Stock arrow of an order to go somewhere on the ground: CP0 is where, and CP1 its colour. What the world hides of it is drawn in another. [source: vpk:particles/ui_mouseactions/clicked_occlusion_basemove.vpcf_c]
pub const CLICK_MOVE_PARTICLE: &str = "particles/ui_mouseactions/clicked_occlusion_basemove.vpcf";

/// The same of an order to attack on the way. [source: vpk:particles/ui_mouseactions/clicked_occlusion_basemove_attack.vpcf_c]
pub const CLICK_ATTACK_PARTICLE: &str =
    "particles/ui_mouseactions/clicked_occlusion_basemove_attack.vpcf";

/// The same of an order to go straight there, around nothing. [source: vpk:particles/ui_mouseactions/clicked_moveto.vpcf_c]
pub const CLICK_DIRECTION_PARTICLE: &str = "particles/ui_mouseactions/clicked_moveto.vpcf";

/// Stock flag where an order that waits for others leads: CP0 is where, and CP1 its colour. [source: vpk:particles/ui_mouseactions/waypoint_flag.vpcf_c]
pub const CLICK_WAYPOINT_PARTICLE: &str = "particles/ui_mouseactions/waypoint_flag.vpcf";

/// CP1 of the marks that orders leave on the ground, but for those to attack. [source: binary:particles/ui_mouseactions/clicked_occlusion_basemove.vpcf]
pub const CLICK_MOVE_CP1: [f32; 3] = [0.0, 255.0, 0.0];

/// CP1 of the arrow of an order to attack. [source: binary:particles/ui_mouseactions/clicked_occlusion_basemove_attack.vpcf]
pub const CLICK_ATTACK_CP1: [f32; 3] = [255.0, 0.0, 0.0];

/// How far on the arrow of an order is when it is first seen. [source: binary:particles/ui_mouseactions/clicked_occlusion_basemove.vpcf]
pub const CLICK_HEAD_START: core::time::Duration =
    core::time::Duration::from_nanos(1_000_000_000 / 60);

/// Stock ring of a range: CP0 is its middle and CP1.x its radius. [source: vpk:particles/ui_mouseactions/range_display.vpcf_c]
pub const CAST_RANGE_PARTICLE: &str = "particles/ui_mouseactions/range_display.vpcf";

/// Stock preview of a cast along a drag: CP1 and CP2 are its ends, CP3.xy its radii there, CP4 its colour, which CP6.x turns on. [source: vpk:particles/ui_mouseactions/range_finder_cone.vpcf_c]
pub const AIM_CONE_PARTICLE: &str = "particles/ui_mouseactions/range_finder_cone.vpcf";

/// The same with a longer picture, for a cast at least [`AIM_CONE_LONG_FROM`] long. [source: vpk:particles/ui_mouseactions/range_finder_cone_long.vpcf_c]
pub const AIM_CONE_LONG_PARTICLE: &str = "particles/ui_mouseactions/range_finder_cone_long.vpcf";

/// The length at which one picture of the shorter cone ends, `m_flTextureVWorldSize` of its rope. [source: vpk:particles/ui_mouseactions/range_finder_cone_body.vpcf_c]
pub const AIM_CONE_LONG_FROM: i32 = 1500;

/// Stock preview of a cast across a drag: two cones from CP1 to CP7 and CP8. [source: vpk:particles/ui_mouseactions/range_finder_cone_dual.vpcf_c]
pub const AIM_WALL_PARTICLE: &str = "particles/ui_mouseactions/range_finder_cone_dual.vpcf";

/// Stock preview of where a leap lands: CP0 is the caster, CP1 where it goes from, CP2 the middle of the landing and CP3.x its radius. [source: vpk:particles/ui_mouseactions/range_finder_generic_aoe_nocenter.vpcf_c]
pub const AIM_LANDING_PARTICLE: &str =
    "particles/ui_mouseactions/range_finder_generic_aoe_nocenter.vpcf";

/// Stock preview of a cast ahead of its caster, two lines on the ground: CP0 and CP1 are its ends, CP2.yz how far the lines are from its middle there, CP15 their colour. [source: vpk:particles/ui_mouseactions/range_finder_linear.vpcf_c]
pub const AIM_LINE_PARTICLE: &str = "particles/ui_mouseactions/range_finder_linear.vpcf";

/// Stock preview of a cast on an area: CP2 is its middle and CP3.x its radius. [source: vpk:particles/ui_mouseactions/range_finder_aoe.vpcf_c]
pub const AIM_AREA_PARTICLE: &str = "particles/ui_mouseactions/range_finder_aoe.vpcf";

/// The same for a cast at a unit. [source: vpk:particles/ui_mouseactions/range_finder_targeted_aoe_b.vpcf_c]
pub const AIM_TARGET_PARTICLE: &str = "particles/ui_mouseactions/range_finder_targeted_aoe_b.vpcf";

/// CP4 of the previews, their colour by 255: the one that they are authored with. [source: vpk:particles/ui_mouseactions/range_finder_cone.vpcf_c]
pub const AIM_CONE_CP4: [f32; 3] = [0.0, 255.0, 0.0];

/// CP15 of the previews that are two lines: the colour they are authored with. [source: vpk:particles/ui_mouseactions/range_finder_linear_pointer_source.vpcf_c]
pub const AIM_LINE_CP15: [f32; 3] = [0.0, 1.0, 0.0];

/// Stock unit selection, hover, order click, cast range & aim `.vpcf` particle systems cooked into packs. [source: derived:SELECTION_SELECTED_RING_PARTICLE, SELECTION_UNIT_PARTICLE, SELECTION_CLICKED_UNIT_PARTICLE, SELECTION_RING_HIT_PARTICLE, CLICK_MOVE_PARTICLE, CLICK_ATTACK_PARTICLE, CLICK_DIRECTION_PARTICLE, CLICK_WAYPOINT_PARTICLE, CAST_RANGE_PARTICLE, AIM_CONE_PARTICLE, AIM_CONE_LONG_PARTICLE, AIM_WALL_PARTICLE, AIM_LANDING_PARTICLE, AIM_LINE_PARTICLE, AIM_AREA_PARTICLE and AIM_TARGET_PARTICLE]
pub const SELECTION_PARTICLE_PATHS: [&str; 16] = [
    SELECTION_SELECTED_RING_PARTICLE,
    SELECTION_UNIT_PARTICLE,
    SELECTION_CLICKED_UNIT_PARTICLE,
    SELECTION_RING_HIT_PARTICLE,
    CLICK_MOVE_PARTICLE,
    CLICK_ATTACK_PARTICLE,
    CLICK_DIRECTION_PARTICLE,
    CLICK_WAYPOINT_PARTICLE,
    CAST_RANGE_PARTICLE,
    AIM_CONE_PARTICLE,
    AIM_CONE_LONG_PARTICLE,
    AIM_WALL_PARTICLE,
    AIM_LANDING_PARTICLE,
    AIM_LINE_PARTICLE,
    AIM_AREA_PARTICLE,
    AIM_TARGET_PARTICLE,
];

/// Steady `selected_ring.vpcf` CP1 RGB (0..255) for active selected unit. [source: binary:particles/ui_mouseactions/selected_ring.vpcf]
pub const SELECTION_RING_ACTIVE_CP1: [f32; 3] = [255.0, 255.0, 255.0];

/// Steady `selected_ring.vpcf` CP1 RGB (0..255) for secondary selected group member (85% white). [source: binary:particles/ui_mouseactions/selected_ring.vpcf]
pub const SELECTION_RING_SECONDARY_CP1: [f32; 3] = [217.0, 217.0, 217.0];

/// Steady `selected_ring.vpcf` CP1 RGB (0..255) for hovered ally unit. [source: binary:particles/ui_mouseactions/selected_ring.vpcf]
pub const SELECTION_RING_HOVER_ALLY_CP1: [f32; 3] = [0.0, 255.0, 0.0];

/// Steady `selected_ring.vpcf` CP1 RGB (0..255) for hovered enemy unit. [source: binary:particles/ui_mouseactions/selected_ring.vpcf]
pub const SELECTION_RING_HOVER_ENEMY_CP1: [f32; 3] = [255.0, 0.0, 0.0];

/// Steady `selected_ring.vpcf` CP1 RGB (0..255) when unit is both selected and hovered. [source: binary:particles/ui_mouseactions/selected_ring.vpcf]
pub const SELECTION_RING_HOVER_SELECTED_CP1: [f32; 3] = [138.0, 255.0, 138.0];

/// Steady `selected_ring.vpcf` CP2.y opacity scalar (`255.0`). [source: binary:particles/ui_mouseactions/selected_ring.vpcf]
pub const SELECTION_RING_CP2_ALPHA: f32 = 255.0;

/// Steady `selected_ring.vpcf` CP2.z flag for heroes (`0.0`: fades far arc). [source: binary:particles/ui_mouseactions/selected_ring.vpcf]
pub const SELECTION_RING_CP2_HERO_FLAG: f32 = 0.0;

/// Steady `selected_ring.vpcf` CP2.z flag for non-hero units (`1.0`: full 360 deg ring). [source: binary:particles/ui_mouseactions/selected_ring.vpcf]
pub const SELECTION_RING_CP2_NON_HERO_FLAG: f32 = 1.0;

// --- Attack Windup & Missile Attachments (`libclient.so` & `pak01_dir.vpk`, build 7029) ---

/// Animation activity of an attack. [source: binary:ACT_DOTA_ATTACK]
pub const ATTACK_ACTIVITY: &str = "ACT_DOTA_ATTACK";

/// Animation activity of a model's second attack. Where a model has one, stock picks between the
/// two evenly for every swing. [source: binary:ACT_DOTA_ATTACK2]
pub const SECOND_ATTACK_ACTIVITY: &str = "ACT_DOTA_ATTACK2";

/// Model attachment an attack's missile leaves from. [source: binary:attach_attack1]
pub const ATTACK_ATTACHMENT: &str = "attach_attack1";

/// Model attachment a second attack's missile leaves from. [source: binary:attach_attack2]
pub const SECOND_ATTACK_ATTACHMENT: &str = "attach_attack2";

/// Model attachment a missile lands on. [source: binary:attach_hitloc]
pub const HIT_ATTACHMENT: &str = "attach_hitloc";

/// Particle a Radiant tower starts on its attack attachment with every windup, whatever its
/// animation says. [source: binary:particles/base_attacks/ranged_tower_anticipation_good.vpcf]
pub const TOWER_ANTICIPATION_PARTICLE: &str =
    "particles/base_attacks/ranged_tower_anticipation_good.vpcf";

/// What a Dire tower starts instead. [source: binary:particles/base_attacks/ranged_tower_anticipation_bad.vpcf]
pub const TOWER_ANTICIPATION_DIRE_PARTICLE: &str =
    "particles/base_attacks/ranged_tower_anticipation_bad.vpcf";

/// What units start with every windup because of their class: the class, less the prefix all of
/// them share, and the particles of its Radiant and its Dire units. [source: binary:npc_dota_tower]
pub const CLASS_WINDUP_PARTICLES: &[(&str, [&str; 2])] = &[(
    "tower",
    [
        TOWER_ANTICIPATION_PARTICLE,
        TOWER_ANTICIPATION_DIRE_PARTICLE,
    ],
)];

/// Activity of an objective of the map at rest. A Watcher lies folded in it, a Shrine is a ruin.
/// [source: binary:ACT_DOTA_IDLE]
pub const OBJECTIVE_ACTIVITY: &str = "ACT_DOTA_IDLE";

/// Activity of a hero who has just been put on its page, before that of the page itself.
/// [source: binary:ACT_DOTA_SPAWN]
pub const ENTRANCE_ACTIVITY: &str = "ACT_DOTA_SPAWN";

/// Activity of a Watcher that waits to be lit, standing with its eyes shut
/// (`lantern_idle_ready_to_be_captured`). [source: binary:ACT_DOTA_RUN]
pub const READY_WATCHER_ACTIVITY: &str = "ACT_DOTA_RUN";

/// Activity of a lit Watcher by day (`lantern_idle_open`). [source: binary:ACT_DOTA_CHANNEL_ABILITY_2]
pub const LIT_WATCHER_ACTIVITY: &str = "ACT_DOTA_CHANNEL_ABILITY_2";

/// Activity of a lit Watcher by night (`lantern_idle_open_night`). [source: binary:ACT_DOTA_CHANNEL_ABILITY_3]
pub const LIT_WATCHER_NIGHT_ACTIVITY: &str = "ACT_DOTA_CHANNEL_ABILITY_3";

/// Modifier that picks the rest of an Outpost a side holds (`outpost_captured_idle`).
/// [source: binary:captured]
pub const HELD_OUTPOST_MODIFIER: &str = "captured";

/// Modifier that picks the rest of a Shrine with something to give (`xp_shrine_idle_active_loop`).
/// [source: binary:active]
pub const READY_SHRINE_MODIFIER: &str = "active";

/// An activity of a model and the modifier that picks among the sequences of that. Without an
/// activity the model stands as it was made.
pub type ClassPose = (Option<&'static str>, Option<&'static str>);

/// How an objective of the map rests because of its class, in each state of
/// [`ObjectiveState::ALL`](crate::ObjectiveState::ALL). The class goes less the prefix all of them
/// share. These are what the client of the game plays; on its server every Watcher lies folded.
/// [source: binary:npc_dota_lantern]
pub const CLASS_OBJECTIVE_POSES: &[(&str, [ClassPose; 5])] = &[
    (
        "lantern",
        [
            (Some(READY_WATCHER_ACTIVITY), None),
            (Some(OBJECTIVE_ACTIVITY), None),
            (Some(READY_WATCHER_ACTIVITY), None),
            (Some(LIT_WATCHER_ACTIVITY), None),
            (Some(LIT_WATCHER_NIGHT_ACTIVITY), None),
        ],
    ),
    (
        "watch_tower",
        [
            (Some(OBJECTIVE_ACTIVITY), None),
            (Some(OBJECTIVE_ACTIVITY), None),
            (Some(OBJECTIVE_ACTIVITY), None),
            (Some(OBJECTIVE_ACTIVITY), Some(HELD_OUTPOST_MODIFIER)),
            (Some(OBJECTIVE_ACTIVITY), Some(HELD_OUTPOST_MODIFIER)),
        ],
    ),
    (
        "xp_fountain",
        [
            (Some(OBJECTIVE_ACTIVITY), None),
            (Some(OBJECTIVE_ACTIVITY), None),
            (Some(OBJECTIVE_ACTIVITY), Some(READY_SHRINE_MODIFIER)),
            (Some(OBJECTIVE_ACTIVITY), None),
            (Some(OBJECTIVE_ACTIVITY), None),
        ],
    ),
    ("unit_twin_gate", [(None, None); 5]),
];

// --- Rendering & Lighting ConVars (`libclient.so`, build 7029) ---

/// Runtime shadow ambient light scale (`1.5`). [source: convar:r_dota_shadow_ambient_light=1.5]
pub const SHADOW_AMBIENT_LIGHT_SCALE: f32 = 1.5;

// --- Corpse Retention ConVars (`libclient.so`, Dota 2 7.42a build 7029) ---

/// Post-death fallen pose hold before terrain sink begins (`2.0` s). [source: convar:dota_unit_sink_delay=2.0]
pub const UNIT_SINK_DELAY_SECS: f32 = 2.0;

/// Corpse vertical sink speed (`50.0` world units/sec). [source: convar:dota_unit_sink_speed=50.0]
pub const UNIT_SINK_SPEED: f32 = 50.0;

// --- Idle ConVars (`libclient.so`, Dota 2 7.42a build 7029) ---

/// The least time a unit stands around before it does something else once (`15` s). The server has
/// its default, and the console of a match tells it. [source: binary:dota_idle_rare_interval_min]
pub const IDLE_RARE_LEAST_SECS: u32 = 15;

/// The most time that takes (`25` s), told likewise. [source: binary:dota_idle_rare_interval_max]
pub const IDLE_RARE_MOST_SECS: u32 = 25;

/// How many times as long it takes buildings (`2`). [source: convar:dota_idle_rare_tower_scale=2.0]
pub const IDLE_RARE_TOWER_SCALE: u32 = 2;

// --- Minimap Marker Tints (`libclient.so` defaults + explicit UNVERIFIED set) ---

/// Default minimap Radiant/friendly marker RGBA (`0, 255, 0, 255`). [source: convar:dota_friendly_color=0,255,0,255]
pub const MINIMAP_RADIANT_RGBA: [u8; 4] = [0, 255, 0, 255];

/// The same for who asked for Colorblind Mode. [source: convar:dota_friendly_color_cb=33,161,255,255]
pub const MINIMAP_FRIEND_COLORBLIND_RGBA: [u8; 4] = [33, 161, 255, 255];

/// Default minimap Dire/enemy marker RGBA (`255, 0, 0, 255`). [source: convar:dota_enemy_color=255,0,0,255]
pub const MINIMAP_DIRE_RGBA: [u8; 4] = [255, 0, 0, 255];

/// Default minimap neutral marker RGBA (`255, 255, 255, 255`). [source: convar:dota_neutral_color=255,255,255,255]
pub const MINIMAP_NEUTRAL_RGBA: [u8; 4] = [255, 255, 255, 255];

/// Measured build 7029 minimap Fog of War mask parameters shared across all minimap modes.
#[derive(Clone, Copy, Debug)]
pub struct MinimapFogLook {
    /// Linear colour multiplier kept on the map under full fog (`~0.255`).
    pub light: f32,
    /// Alpha cover kept on the map under full fog (`214/255`), letting `~16%` of `#minimap_block`'s panel show through.
    pub cover: u8,
    /// Flat lit ground RGBA in No-Background (`bg0`) mode (`32, 32, 36, 255`).
    pub bare_lit: [u8; 4],
}

/// Measured build 7029 minimap Fog of War mask parameters shared across all minimap modes. [source: UNVERIFIED:measured on build 7029 minimap captures]
pub const MINIMAP_FOG: MinimapFogLook = MinimapFogLook {
    light: 0.2549,
    cover: 214,
    bare_lit: [32, 32, 36, 255],
};

/// How much larger a power rune is, as a fraction (`1.5`). [source: convar:dota_minimap_power_rune_scale=1.5]
pub const MINIMAP_POWER_RUNE_SCALE: (i32, i32) = (3, 2);

/// The size of an icon that is as wide as the whole map, which is 260 pixels at 1080p and reaches
/// under the frame of the minimap: 0.0354 pixels for each one of size. [source: UNVERIFIED:fitted to fourteen icons of sizes 320 and 500 on a picture of the game]
pub const MINIMAP_ICON_SPAN: i32 = 7_345;

/// Sizes of icons on the minimap that no script gives, as `MinimapIconSize` counts them.
#[derive(Clone, Copy, Debug)]
pub struct MinimapSizes {
    /// A unit without a size of its own, such as a creep.
    pub unit: i32,
    pub barracks: i32,
    pub roshan: i32,
    pub tormentor: i32,
    pub watcher: i32,
    pub courier: i32,
    pub flying_courier: i32,
    pub secret_shop: i32,
    pub home_shop: i32,
    /// A bounty rune. `dota_minimap_rune_size` is 325, and it is drawn smaller than that.
    pub rune: i32,
    /// The ring of a hero for each one of `dota_minimap_hero_size`, as a fraction.
    pub hero_ring: (i32, i32),
    /// How far from the middle of the map a mark may stand, in world units. What is farther out is
    /// marked there.
    pub half_map: i64,
}

/// [source: UNVERIFIED:each fitted to pictures of the game by `MINIMAP_ICON_SPAN`]
pub const MINIMAP_SIZES: MinimapSizes = MinimapSizes {
    unit: 150,
    barracks: 250,
    roshan: 500,
    tormentor: 430,
    watcher: 190,
    courier: 355,
    flying_courier: 710,
    secret_shop: 480,
    home_shop: 700,
    rune: 300,
    hero_ring: (14, 11),
    half_map: 8_090,
};

/// On the minimap, by day and by night: Roshan and the Tormentor while they live, seen or not, and the Tormentor before it has come. [source: UNVERIFIED:measured on 194 pictures of the game]
pub const MINIMAP_BOSS_RGBA: [[u8; 4]; 2] = [[185, 20, 10, 255], [100, 100, 100, 255]];

/// Where the shopkeepers of Radiant and of Dire stand at home on the map of a match: the two `ent_dota_shop` in `maps/dota.vpk`, by which the minimap marks their shops. [source: binary:ent_dota_shop]
pub const HOME_SHOPKEEPERS: [[i32; 2]; 2] = [[1_674, 3_045], [15_657, 16_025]];

/// How far from its spot a rune still counts as the one of that spot. [source: derived:far less than the way from one rune spot to another]
pub const MINIMAP_RUNE_REACH: i32 = 200;

/// The colours of the ten players, Radiant first: `HeroSlot0Color` to `HeroSlot9Color`. [source: vpk:panorama/styles/dotastyles.vcss_c]
pub const PLAYER_RGBA: [[u8; 4]; 10] = [
    [0x33, 0x75, 0xFF, 255],
    [0x66, 0xFF, 0xBF, 255],
    [0xBF, 0x00, 0xBF, 255],
    [0xF3, 0xF0, 0x0B, 255],
    [0xFF, 0x6B, 0x00, 255],
    [0xFE, 0x86, 0xC2, 255],
    [0xA1, 0xB4, 0x47, 255],
    [0x65, 0xD9, 0xF7, 255],
    [0x00, 0x83, 0x21, 255],
    [0xA4, 0x69, 0x00, 255],
];

/// Scan radar enemy-detected minimap pulse tint RGBA. [source: UNVERIFIED:no ConVar or KV color table extracted yet]
pub const MINIMAP_RADAR_FOUND_RGBA: [u8; 4] = [255, 64, 64, 255];

/// Scan radar clear minimap pulse tint RGBA. [source: UNVERIFIED:no ConVar or KV color table extracted yet]
pub const MINIMAP_RADAR_CLEAR_RGBA: [u8; 4] = [96, 235, 128, 255];

/// Active teleport minimap ring tint RGBA. [source: UNVERIFIED:no ConVar or KV color table extracted yet]
pub const MINIMAP_TELEPORT_RGBA: [u8; 4] = [160, 210, 255, 255];

/// Default map ping pulse tint RGBA. [source: UNVERIFIED:no ConVar or KV color table extracted yet]
pub const MINIMAP_PING_RGBA: [u8; 4] = [255, 224, 64, 255];

// --- Trees and what Alt shows ---

/// What every tree put up during a match looks like. [source: vpk:models/props_tree/tree_oak_00.vmdl_c]
pub const PLANTED_TREE_MODEL: &str = "models/props_tree/tree_oak_00.vmdl";

/// Plays where any tree falls, by itself or within the effect of its species. [source: vpk:particles/world_destruction_fx/tree_destroy.vpcf_c]
pub const TREE_FALL_PARTICLE: &str = "particles/world_destruction_fx/tree_destroy.vpcf";

/// How far a tower reaches, shown while Alt is held. [source: vpk:particles/ui_mouseactions/tower_range_indicator_alt.vpcf_c]
pub const TOWER_RANGE_PARTICLE: &str = "particles/ui_mouseactions/tower_range_indicator_alt.vpcf";

/// Where a camp of neutrals spawns, shown while Alt is held. [source: vpk:particles/ui_mouseactions/bounding_area_view.vpcf_c]
pub const CAMP_BOX_PARTICLE: &str = "particles/ui_mouseactions/bounding_area_view.vpcf";

/// The colour of that box, control point 15, whether or not anybody is in the way of the camp. [source: vpk:particles/ui_mouseactions/bounding_area_view.vpcf_c]
pub const CAMP_BOX_COLOR: [f32; 3] = [1.0, 1.0, 0.0];

/// How many texels of its picture the portrait of the HUD leaves out on the left, right, top and bottom. [source: binary:dota_hud_portrait_inset_left]
pub const HUD_PORTRAIT_INSETS: [u8; 4] = [2, 2, 3, 0];

/// The number a critical strike throws up. [source: vpk:particles/msg_fx/msg_crit.vpcf_c]
pub const CRITICAL_STRIKE_PARTICLE: &str = "particles/msg_fx/msg_crit.vpcf";

/// The word an attack that misses throws up. [source: vpk:particles/msg_fx/msg_miss.vpcf_c]
pub const MISS_PARTICLE: &str = "particles/msg_fx/msg_miss.vpcf";

/// The coins that fly up from a creep for its last hit, from CP1. [source: vpk:particles/generic_gameplay/lasthit_coins.vpcf_c]
pub const LAST_HIT_COINS_PARTICLE: &str = "particles/generic_gameplay/lasthit_coins.vpcf";

// --- Runes, Dropped Items, and Lotus Pools (`pak01_dir.vpk` & `scripts/npc/items.txt`) ---

/// Water rune world model. [source: vpk:models/props_gameplay/rune_water.vmdl_c]
pub const RUNE_WATER_MODEL: &str = "models/props_gameplay/rune_water.vmdl";
/// Bounty rune world model. [source: vpk:models/props_gameplay/rune_goldxp.vmdl_c]
pub const RUNE_BOUNTY_MODEL: &str = "models/props_gameplay/rune_goldxp.vmdl";
/// Haste rune world model. [source: vpk:models/props_gameplay/rune_haste01.vmdl_c]
pub const RUNE_HASTE_MODEL: &str = "models/props_gameplay/rune_haste01.vmdl";
/// Amplify Damage (Double Damage) rune world model. [source: vpk:models/props_gameplay/rune_doubledamage01.vmdl_c]
pub const RUNE_DOUBLE_DAMAGE_MODEL: &str = "models/props_gameplay/rune_doubledamage01.vmdl";
/// Arcane rune world model. [source: vpk:models/props_gameplay/rune_arcane.vmdl_c]
pub const RUNE_ARCANE_MODEL: &str = "models/props_gameplay/rune_arcane.vmdl";
/// Regeneration rune world model. [source: vpk:models/props_gameplay/rune_regeneration01.vmdl_c]
pub const RUNE_REGENERATION_MODEL: &str = "models/props_gameplay/rune_regeneration01.vmdl";
/// Illusion rune world model. [source: vpk:models/props_gameplay/rune_illusion01.vmdl_c]
pub const RUNE_ILLUSION_MODEL: &str = "models/props_gameplay/rune_illusion01.vmdl";
/// Invisibility rune world model. [source: vpk:models/props_gameplay/rune_invisibility01.vmdl_c]
pub const RUNE_INVISIBILITY_MODEL: &str = "models/props_gameplay/rune_invisibility01.vmdl";
/// Shield rune world model. [source: vpk:models/props_gameplay/rune_shield01.vmdl_c]
pub const RUNE_SHIELD_MODEL: &str = "models/props_gameplay/rune_shield01.vmdl";

/// Water rune ambient particle. [source: vpk:particles/generic_gameplay/rune_water.vpcf_c]
pub const RUNE_WATER_PARTICLE: &str = "particles/generic_gameplay/rune_water.vpcf";
/// Bounty rune ambient particle. [source: vpk:particles/generic_gameplay/rune_bounty.vpcf_c]
pub const RUNE_BOUNTY_PARTICLE: &str = "particles/generic_gameplay/rune_bounty.vpcf";
/// Haste rune ambient particle. [source: vpk:particles/generic_gameplay/rune_haste.vpcf_c]
pub const RUNE_HASTE_PARTICLE: &str = "particles/generic_gameplay/rune_haste.vpcf";
/// Amplify Damage rune ambient particle. [source: vpk:particles/generic_gameplay/rune_doubledamage.vpcf_c]
pub const RUNE_DOUBLE_DAMAGE_PARTICLE: &str = "particles/generic_gameplay/rune_doubledamage.vpcf";
/// Arcane rune ambient particle. [source: vpk:particles/generic_gameplay/rune_arcane.vpcf_c]
pub const RUNE_ARCANE_PARTICLE: &str = "particles/generic_gameplay/rune_arcane.vpcf";
/// Regeneration rune ambient particle. [source: vpk:particles/generic_gameplay/rune_regeneration.vpcf_c]
pub const RUNE_REGENERATION_PARTICLE: &str = "particles/generic_gameplay/rune_regeneration.vpcf";
/// Illusion rune ambient particle. [source: vpk:particles/generic_gameplay/rune_illusion.vpcf_c]
pub const RUNE_ILLUSION_PARTICLE: &str = "particles/generic_gameplay/rune_illusion.vpcf";
/// Invisibility rune ambient particle. [source: vpk:particles/generic_gameplay/rune_invisibility.vpcf_c]
pub const RUNE_INVISIBILITY_PARTICLE: &str = "particles/generic_gameplay/rune_invisibility.vpcf";
/// Shield rune ambient particle. [source: vpk:particles/generic_gameplay/rune_shield.vpcf_c]
pub const RUNE_SHIELD_PARTICLE: &str = "particles/generic_gameplay/rune_shield.vpcf";
/// Wisdom rune ambient particle. [source: vpk:particles/generic_gameplay/rune_wisdom.vpcf_c]
pub const RUNE_WISDOM_PARTICLE: &str = "particles/generic_gameplay/rune_wisdom.vpcf";

/// Default dropped ground item crate model. [source: vpk:models/props_gameplay/red_box.vmdl_c]
pub const DROPPED_ITEM_BOX_MODEL: &str = "models/props_gameplay/red_box.vmdl";
/// Dropped neutral item crate model. [source: vpk:models/props_gameplay/neutral_box.vmdl_c]
pub const DROPPED_NEUTRAL_BOX_MODEL: &str = "models/props_gameplay/neutral_box.vmdl";
/// Dropped recipe scroll model. [source: vpk:models/props_gameplay/recipe.vmdl_c]
pub const DROPPED_RECIPE_MODEL: &str = "models/props_gameplay/recipe.vmdl";

/// Default dropped ground item ambient particle. [source: vpk:particles/generic_gameplay/dropped_item.vpcf_c]
pub const DROPPED_ITEM_PARTICLE: &str = "particles/generic_gameplay/dropped_item.vpcf";
/// Dropped Aegis of the Immortal ambient particle. [source: vpk:particles/generic_gameplay/dropped_aegis.vpcf_c]
pub const DROPPED_AEGIS_PARTICLE: &str = "particles/generic_gameplay/dropped_aegis.vpcf";
/// Dropped Gem of True Sight ambient particle. [source: vpk:particles/generic_gameplay/dropped_gem.vpcf_c]
pub const DROPPED_GEM_PARTICLE: &str = "particles/generic_gameplay/dropped_gem.vpcf";
/// Dropped Divine Rapier ambient particle. [source: vpk:particles/generic_gameplay/dropped_item_rapier.vpcf_c]
pub const DROPPED_RAPIER_PARTICLE: &str = "particles/generic_gameplay/dropped_item_rapier.vpcf";
/// Dropped Refresher Shard ambient particle. [source: vpk:particles/generic_gameplay/dropped_refresher_shard.vpcf_c]
pub const DROPPED_REFRESHER_SHARD_PARTICLE: &str =
    "particles/generic_gameplay/dropped_refresher_shard.vpcf";
/// Dropped Dust of Appearance ambient particle. [source: vpk:particles/generic_gameplay/dropped_dust.vpcf_c]
pub const DROPPED_DUST_PARTICLE: &str = "particles/generic_gameplay/dropped_dust.vpcf";
/// Dropped Smoke of Deceit ambient particle. [source: vpk:particles/generic_gameplay/dropped_smoke.vpcf_c]
pub const DROPPED_SMOKE_PARTICLE: &str = "particles/generic_gameplay/dropped_smoke.vpcf";
/// Dropped Tango ambient particle. [source: vpk:particles/generic_gameplay/dropped_tango.vpcf_c]
pub const DROPPED_TANGO_PARTICLE: &str = "particles/generic_gameplay/dropped_tango.vpcf";

/// Lotus Pool (Fountain of Life) structure model used by the map entities. [source: vpk:models/props_gameplay/fountain_of_life/fountain_of_life_update.vmdl_c]
pub const LOTUS_POOL_MODEL: &str =
    "models/props_gameplay/fountain_of_life/fountain_of_life_update.vmdl";
/// Authored mesh names on `fountain_of_life_update.vmdl` marking the six Healing Lotus flower placements. [source: vpk:models/props_gameplay/fountain_of_life/fountain_of_life_update.vmdl_c]
pub const LOTUS_POOL_ORB_MESH_NAMES: [&str; 6] =
    ["mango1", "mango2", "mango3", "mango4", "mango5", "mango6"];
/// Healing Lotus orb world prop model. [source: vpk:models/props_gameplay/fountain_of_life/fountain_of_life_consumable.vmdl_c]
pub const LOTUS_ORB_MODEL: &str =
    "models/props_gameplay/fountain_of_life/fountain_of_life_consumable.vmdl";
/// Lotus Pool active lotus-ready glow particle. [source: vpk:particles/world_fountain_of_life/fol_active.vpcf_c]
pub const LOTUS_POOL_ACTIVE_PARTICLE: &str = "particles/world_fountain_of_life/fol_active.vpcf";

/// Canonical `BootDescriptor::appearances` key prefix for world rune props. [source: derived:internal pack appearance namespace]
pub const WORLD_RUNE_APPEARANCE_PREFIX: &str = "world_rune/";
/// Canonical `BootDescriptor::appearances` key prefix for dropped ground loot props. [source: derived:internal pack appearance namespace]
pub const WORLD_LOOT_APPEARANCE_PREFIX: &str = "world_loot/";
/// Canonical `BootDescriptor::appearances` name for default dropped ground loot box. [source: derived:WORLD_LOOT_APPEARANCE_PREFIX and DROPPED_ITEM_BOX_MODEL]
pub const WORLD_LOOT_DEFAULT_APPEARANCE: &str = "world_loot/default";
/// Canonical `BootDescriptor::appearances` name for neutral dropped ground loot box. [source: derived:WORLD_LOOT_APPEARANCE_PREFIX and DROPPED_NEUTRAL_BOX_MODEL]
pub const WORLD_LOOT_NEUTRAL_APPEARANCE: &str = "world_loot/neutral";
/// Canonical `BootDescriptor::appearances` name for dropped recipe scroll. [source: derived:WORLD_LOOT_APPEARANCE_PREFIX and DROPPED_RECIPE_MODEL]
pub const WORLD_LOOT_RECIPE_APPEARANCE: &str = "world_loot/recipe";
/// Canonical `BootDescriptor::appearances` name for the Lotus Pool fallback basin model. [source: derived:LOTUS_POOL_MODEL]
pub const WORLD_LOTUS_POOL_APPEARANCE: &str = "world_prop/lotus_pool";
/// Canonical `BootDescriptor::appearances` name for floating Healing Lotus orbs inside a Lotus Pool. [source: derived:LOTUS_ORB_MODEL]
pub const WORLD_LOTUS_ORB_APPEARANCE: &str = "world_prop/lotus_orb";

/// Static world-prop appearances cooked into on-demand unit buckets: `(appearance_key, model_path, particle_path)`. [source: derived:RUNE_*_MODEL, RUNE_*_PARTICLE, DROPPED_*_MODEL, DROPPED_ITEM_PARTICLE, LOTUS_POOL_MODEL, LOTUS_ORB_MODEL, LOTUS_POOL_ACTIVE_PARTICLE]
pub const WORLD_PROP_APPEARANCES: &[(&str, &str, Option<&str>)] = &[
    (
        "world_rune/water",
        RUNE_WATER_MODEL,
        Some(RUNE_WATER_PARTICLE),
    ),
    (
        "world_rune/bounty",
        RUNE_BOUNTY_MODEL,
        Some(RUNE_BOUNTY_PARTICLE),
    ),
    (
        "world_rune/haste",
        RUNE_HASTE_MODEL,
        Some(RUNE_HASTE_PARTICLE),
    ),
    (
        "world_rune/doubledamage",
        RUNE_DOUBLE_DAMAGE_MODEL,
        Some(RUNE_DOUBLE_DAMAGE_PARTICLE),
    ),
    (
        "world_rune/arcane",
        RUNE_ARCANE_MODEL,
        Some(RUNE_ARCANE_PARTICLE),
    ),
    (
        "world_rune/regeneration",
        RUNE_REGENERATION_MODEL,
        Some(RUNE_REGENERATION_PARTICLE),
    ),
    (
        "world_rune/illusion",
        RUNE_ILLUSION_MODEL,
        Some(RUNE_ILLUSION_PARTICLE),
    ),
    (
        "world_rune/invisibility",
        RUNE_INVISIBILITY_MODEL,
        Some(RUNE_INVISIBILITY_PARTICLE),
    ),
    (
        "world_rune/shield",
        RUNE_SHIELD_MODEL,
        Some(RUNE_SHIELD_PARTICLE),
    ),
    (
        WORLD_LOOT_DEFAULT_APPEARANCE,
        DROPPED_ITEM_BOX_MODEL,
        Some(DROPPED_ITEM_PARTICLE),
    ),
    (
        WORLD_LOOT_NEUTRAL_APPEARANCE,
        DROPPED_NEUTRAL_BOX_MODEL,
        Some(DROPPED_ITEM_PARTICLE),
    ),
    (
        WORLD_LOOT_RECIPE_APPEARANCE,
        DROPPED_RECIPE_MODEL,
        Some(DROPPED_ITEM_PARTICLE),
    ),
    (
        WORLD_LOTUS_POOL_APPEARANCE,
        LOTUS_POOL_MODEL,
        Some(LOTUS_POOL_ACTIVE_PARTICLE),
    ),
    (WORLD_LOTUS_ORB_APPEARANCE, LOTUS_ORB_MODEL, None),
];

/// What Alt lays over the world and what the match itself throws up from it. [source: derived:TOWER_RANGE_PARTICLE, CAMP_BOX_PARTICLE, LAST_HIT_COINS_PARTICLE, CRITICAL_STRIKE_PARTICLE, MISS_PARTICLE]
pub const WORLD_PARTICLE_PATHS: [&str; 5] = [
    TOWER_RANGE_PARTICLE,
    CAMP_BOX_PARTICLE,
    LAST_HIT_COINS_PARTICLE,
    CRITICAL_STRIKE_PARTICLE,
    MISS_PARTICLE,
];

/// Ambient particles cooked on world-prop appearances (runes, dropped loot, Lotus Pools) and
/// hydrated strictly on demand when their backing world entity appears in a match. [source: derived:RUNE_WATER_PARTICLE, RUNE_BOUNTY_PARTICLE, RUNE_HASTE_PARTICLE, RUNE_DOUBLE_DAMAGE_PARTICLE, RUNE_ARCANE_PARTICLE, RUNE_REGENERATION_PARTICLE, RUNE_ILLUSION_PARTICLE, RUNE_INVISIBILITY_PARTICLE, RUNE_SHIELD_PARTICLE, RUNE_WISDOM_PARTICLE, DROPPED_ITEM_PARTICLE, DROPPED_AEGIS_PARTICLE, DROPPED_GEM_PARTICLE, DROPPED_RAPIER_PARTICLE, DROPPED_REFRESHER_SHARD_PARTICLE, DROPPED_DUST_PARTICLE, DROPPED_SMOKE_PARTICLE, DROPPED_TANGO_PARTICLE, LOTUS_POOL_ACTIVE_PARTICLE]
pub const WORLD_PROP_PARTICLE_PATHS: [&str; 19] = [
    RUNE_WATER_PARTICLE,
    RUNE_BOUNTY_PARTICLE,
    RUNE_HASTE_PARTICLE,
    RUNE_DOUBLE_DAMAGE_PARTICLE,
    RUNE_ARCANE_PARTICLE,
    RUNE_REGENERATION_PARTICLE,
    RUNE_ILLUSION_PARTICLE,
    RUNE_INVISIBILITY_PARTICLE,
    RUNE_SHIELD_PARTICLE,
    RUNE_WISDOM_PARTICLE,
    DROPPED_ITEM_PARTICLE,
    DROPPED_AEGIS_PARTICLE,
    DROPPED_GEM_PARTICLE,
    DROPPED_RAPIER_PARTICLE,
    DROPPED_REFRESHER_SHARD_PARTICLE,
    DROPPED_DUST_PARTICLE,
    DROPPED_SMOKE_PARTICLE,
    DROPPED_TANGO_PARTICLE,
    LOTUS_POOL_ACTIVE_PARTICLE,
];

// --- Units ---

/// The classes besides those of the heroes themselves that the game counts as heroes: the class,
/// less the prefix all of them share. [source: binary:npc_dota_lone_druid_bear]
pub const HERO_CLASSES: &[&str] = &["lone_druid_bear"];
