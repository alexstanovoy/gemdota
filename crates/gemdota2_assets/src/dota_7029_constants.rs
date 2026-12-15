//! Canonical binary-verified Dota 2 `7.42a` (`build 7029`) ConVar and shader constants.
//!
//! Every constant in this module is traced to a specific ConVar, symbol, or compiled shader
//! inside the installed Dota 2 `7029` client (`libclient.so` / `pak01_dir.vpk`).
//! Product crates import these constants rather than defining ad-hoc numbers locally.

/// Fixed-point Q16.16 scale (`1 << 16`).
pub const Q16: i64 = 1 << 16;

// --- Camera ConVars (`libclient.so`, Dota 2 7.42a build 7029) ---

/// `dota_camera_speed = 3000.0` (`libclient.so`).
pub const CAMERA_SPEED_Q16: i64 = 3000 * Q16;

/// `dota_camera_distance = 1200.0` (`libclient.so`).
pub const CAMERA_DISTANCE_Q16: i64 = 1200 * Q16;

/// `dota_camera_distance_min = 1134.0` (`libclient.so`).
pub const CAMERA_DISTANCE_MIN_Q16: i64 = 1134 * Q16;

/// `dota_camera_distance_teamspec = 2600.0` (`libclient.so`).
pub const CAMERA_DISTANCE_TEAMSPEC_Q16: i64 = 2600 * Q16;

/// `dota_camera_yaw = 90.0` deg (+Y north = `16384` brads, `libclient.so`).
pub const CAMERA_YAW_BRADS: u16 = 16384;

/// `dota_camera_pitch_max = 60.0` deg (-60 deg downward = `54613` brads, `libclient.so`).
pub const CAMERA_PITCH_MAX_BRADS: u16 = 54613;

/// `dota_camera_pitch_min = 38.0` deg (-38 deg downward = `58618` brads, `libclient.so`).
pub const CAMERA_PITCH_MIN_BRADS: u16 = 58618;

/// Denominator for Hor+ focal-length-to-viewport-height ratios below.
pub const CAMERA_FOCAL_SCALE: u64 = 1_000_000;

/// Calibrated default focal ratio (`829 / 1080 = 0.767593`, 66.1° vertical FOV matching live
/// Dota 2 7.42a calibration at `dota_camera_fov_max = 70.0`).
pub const CAMERA_FOCAL_RATIO_DEFAULT: i64 = 767_593;

/// Calibrated zoom-in focal ratio derived with the same factor as `CAMERA_FOCAL_RATIO_DEFAULT`
/// from `dota_camera_fov_min = 45.0` (`libclient.so`).
pub const CAMERA_FOCAL_RATIO_ZOOM_IN: i64 = 1_297_578;

/// Calibrated team-spectator focal ratio derived with the same factor as `CAMERA_FOCAL_RATIO_DEFAULT`
/// from `dota_camera_fov_min_teamspec = 55.0` (`libclient.so`).
pub const CAMERA_FOCAL_RATIO_TEAMSPEC: i64 = 1_032_479;

/// `dota_camera_smooth_count = 8` (`libclient.so`, 17x17 sample offsets `-8..=+8`).
pub const CAMERA_SMOOTH_HALF_EXTENT: i32 = 8;

/// `dota_camera_smooth_distance = 96.0` (`libclient.so`, sample step `1.5 * 96 = 144` world units).
pub const CAMERA_SMOOTH_STEP_Q16: i32 = 144 << 16;

/// Valid ground height threshold in `CDOTA_Camera` ground smoothing (`z > -1000.0`, `libclient.so`).
pub const CAMERA_VALID_GROUND_MIN_Q16: i32 = -1000 << 16;

/// `dota_camera_terrain_sample_timer_duration = 0.1` s (`libclient.so`).
pub const CAMERA_TERRAIN_SAMPLE_PERIOD_NS: u64 = 100_000_000;

/// `dota_camera_z_interp_speed = 10.0` s^-1 (`libclient.so`).
pub const CAMERA_Z_INTERP_SPEED_PER_SEC: u64 = 10;

/// `dota_camera_edgemove_tolerance = 0.008` numerator (`libclient.so`, fraction of viewport extent).
pub const CAMERA_EDGEMOVE_TOLERANCE_NUM: u32 = 8;

/// `dota_camera_edgemove_tolerance = 0.008` denominator (`libclient.so`, fraction of viewport extent).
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

// --- Overhead Healthbar & Selection ConVars (`libclient.so`, Dota 2 7.42a build 7029) ---

/// `dota_health_per_vertical_marker = 250.0` (`libclient.so`).
pub const HEALTH_PER_VERTICAL_MARKER: u32 = 250;

/// Major vertical HP marker interval (4× `dota_health_per_vertical_marker`, `libclient.so`).
pub const HEALTH_MAJOR_VERTICAL_MARKER: u32 = 1000;

/// `dota_hud_new_healthbar_local` default RGB `(64, 128, 64)` (`libclient.so`).
pub const HEALTHBAR_LOCAL_RGB: [u8; 3] = [64, 128, 64];

/// `dota_hud_new_healthbar_ally` default RGB `(48, 80, 48)` (`libclient.so`).
pub const HEALTHBAR_ALLY_RGB: [u8; 3] = [48, 80, 48];

/// `dota_hud_new_healthbar_enemy` default RGB `(96, 48, 48)` (`libclient.so`).
pub const HEALTHBAR_ENEMY_RGB: [u8; 3] = [96, 48, 48];

/// Stock unit selection ground ring particle (`C_DOTA_BaseNPC::UpdateSelectionRing`, `pak01_dir.vpk`).
pub const SELECTION_UNIT_PARTICLE: &str = "particles/ui_mouseactions/select_unit.vpcf";

/// Stock active hero selection ground ring particle (`C_DOTA_BaseNPC::UpdateSelectionRing`, `pak01_dir.vpk`).
pub const SELECTION_HERO_ACTIVE_PARTICLE: &str =
    "particles/ui_mouseactions/select_hero_active.vpcf";

/// Stock secondary selected-unit ring particle (`libclient.so`, `pak01_dir.vpk`).
pub const SELECTION_SELECTED_RING_PARTICLE: &str = "particles/ui_mouseactions/selected_ring.vpcf";

/// Stock target-hit selection ring particle (`libclient.so`, `pak01_dir.vpk`).
pub const SELECTION_SELECTED_RING_HIT_PARTICLE: &str =
    "particles/ui_mouseactions/selected_ring_hit.vpcf";

/// Stock marquee drag-selected ring particle (`libclient.so`, `pak01_dir.vpk`).
pub const SELECTION_DRAG_RING_PARTICLE: &str = "particles/ui_mouseactions/drag_selected_ring.vpcf";

/// Stock hover unit highlight ring particle (`libclient.so`, `pak01_dir.vpk`).
pub const SELECTION_UNIT_HIGHLIGHT_PARTICLE: &str = "particles/ui_mouseactions/unit_highlight.vpcf";

/// Complete list of stock Dota 7029 unit selection & hover `.vpcf` particle systems cooked into packs.
pub const SELECTION_PARTICLE_PATHS: [&str; 6] = [
    SELECTION_UNIT_PARTICLE,
    SELECTION_HERO_ACTIVE_PARTICLE,
    SELECTION_SELECTED_RING_PARTICLE,
    SELECTION_SELECTED_RING_HIT_PARTICLE,
    SELECTION_DRAG_RING_PARTICLE,
    SELECTION_UNIT_HIGHLIGHT_PARTICLE,
];

/// `C_DOTA_BaseNPC::UpdateSelectionRing` (`libclient.so`) CP1 RGB (0..255 scale) for friendly/selected ring.
pub const SELECTION_RING_FRIENDLY_CP1: [f32; 3] = [0.0, 255.0, 0.0];

/// `C_DOTA_BaseNPC::UpdateSelectionRing` (`libclient.so`) CP1 RGB (0..255 scale) for enemy ring.
pub const SELECTION_RING_ENEMY_CP1: [f32; 3] = [255.0, 0.0, 0.0];

/// `C_DOTA_BaseNPC::UpdateSelectionRing` (`libclient.so`) CP1 RGB (0..255 scale) for neutral/unseated ring.
pub const SELECTION_RING_NEUTRAL_CP1: [f32; 3] = [255.0, 255.0, 0.0];

/// `C_DOTA_BaseNPC::UpdateSelectionRing` (`libclient.so`) CP2.y opacity scalar (`255.0`).
pub const SELECTION_RING_CP2_ALPHA: f32 = 255.0;

/// `C_DOTA_BaseNPC::UpdateSelectionRing` (`libclient.so`) CP2.z active flag (`1.0`).
pub const SELECTION_RING_CP2_FLAG: f32 = 1.0;

// --- Rendering & Shader Constants (`libclient.so` & `multiblend_vulkan_50_vs.vcs`, build 7029) ---

/// `r_dota_shadow_ambient_light = 1.5` (`libclient.so`, Dota 2 7.42a build 7029).
pub const SHADOW_AMBIENT_LIGHT_SCALE: f32 = 1.5;

/// `multiblend_vulkan_50_vs.vcs` (`S_WORLDSPACE_UVS=1`): world-to-UV divisor `1.0 / 128.0`.
pub const TERRAIN_WORLDSPACE_UV_SCALE: f32 = 0.0078125;

// --- Minimap Marker Tints (`CDOTA_Minimap` / `dota_*_color`, `libclient.so`, build 7029) ---

/// `dota_friendly_color` default minimap Radiant/ally marker RGBA (`libclient.so`).
pub const MINIMAP_RADIANT_RGBA: [u8; 4] = [102, 230, 102, 255];

/// `dota_enemy_color` default minimap Dire/enemy marker RGBA (`libclient.so`).
pub const MINIMAP_DIRE_RGBA: [u8; 4] = [238, 76, 66, 255];

/// `dota_neutral_color` default minimap neutral marker RGBA (`libclient.so`).
pub const MINIMAP_NEUTRAL_RGBA: [u8; 4] = [230, 210, 120, 255];

/// `CDOTA_Minimap` observer ward icon tint RGBA (`libclient.so`).
pub const MINIMAP_OBSERVER_WARD_RGBA: [u8; 4] = [255, 224, 96, 255];

/// `CDOTA_Minimap` sentry ward icon tint RGBA (`libclient.so`).
pub const MINIMAP_SENTRY_WARD_RGBA: [u8; 4] = [96, 188, 255, 255];

/// `CDOTA_Minimap` rune icon tint RGBA (`libclient.so`).
pub const MINIMAP_RUNE_RGBA: [u8; 4] = [255, 215, 64, 255];

/// `CDOTA_Minimap` Scan radar enemy-detected pulse tint RGBA (`libclient.so`).
pub const MINIMAP_RADAR_FOUND_RGBA: [u8; 4] = [255, 64, 64, 255];

/// `CDOTA_Minimap` Scan radar clear pulse tint RGBA (`libclient.so`).
pub const MINIMAP_RADAR_CLEAR_RGBA: [u8; 4] = [96, 235, 128, 255];

/// `CDOTA_Minimap` active teleport ring tint RGBA (`libclient.so`).
pub const MINIMAP_TELEPORT_RGBA: [u8; 4] = [160, 210, 255, 255];

/// `CDOTA_Minimap` default map ping pulse tint RGBA (`libclient.so`).
pub const MINIMAP_PING_RGBA: [u8; 4] = [255, 224, 64, 255];
