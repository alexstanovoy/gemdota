//! Deterministic, target-independent frame capture specification, execution,
//! and structured scene/UI/GPU inspection shared by native Vulkan and WebGPU
//! capture harnesses. Compiled strictly behind `feature = "snapshot"`.
mod duel;
mod sound;

use crate::{
    Client, DashboardView, GpuScene, HostEvent, LocalRecording, MenuCapabilities, Modifiers,
    PageFormat, PresentError, Presenter,
};
use dotaoss_proto::{
    Audience, Body, CaptainsModePhase, CaptainsModeState, Fixed, Heard, Line, LobbySlot, PickPhase,
    PlayerId, Role, SeatKey, ServerMsg, SlotId, Speaker, Team, TickMode, UnitView, Vec2, WorldView,
};
pub use duel::{DuelPlace, DuelStep};
use gemdota_assets::{Link, Model, Texture, World};
use gemdota_client::{
    effects::LiveEffect,
    hydrate::{HydrationCache, ParticleModel},
};
use gemdota_draw::{AmbientDraw, AmbientKind};
use gemdota_engine::api::{
    AllyClick, CameraRig, Control, Duration, FrameHeader, Gesture, Input, Instant, Perspective,
    Tick, UnitSample,
};
use gemdota_render::{
    Batching, Bone, Environment, FrameStats, RenderDevice, View,
    particles::{ParticleSystemDefinition, SpriteShape},
    snapshot::{Draw, Snapshot},
};
use gemdota_ui::{
    ImageSource, PanelId, Pointer, Ui,
    draw::{DrawList, Source as DrawSource},
    hud::{Edge, WorldBars},
};
use serde::{Deserialize, Serialize};
use sound::Ear;
pub use sound::SoundSnapshot;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

const Q16_INV: f32 = 1.0 / 65536.0;
const BASE_NANOS: u64 = 1_000_000_000;
const STEP_GAP_NANOS: u64 = 100_000;

/// Serializable perspective selector matching `gemdota_engine::api::Perspective`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapturePerspective {
    Spectator,
    Radiant,
    Dire,
    /// Seated Radiant player view over a recording (keeps full player atmospheric haze).
    RadiantPlayer,
}

impl CapturePerspective {
    #[must_use]
    pub const fn to_engine(self) -> Perspective {
        match self {
            Self::Spectator => Perspective::Spectator,
            Self::Radiant | Self::RadiantPlayer => Perspective::Team(Team::Radiant),
            Self::Dire => Perspective::Team(Team::Dire),
        }
    }

    #[must_use]
    pub const fn seat(self) -> Option<SlotId> {
        match self {
            Self::RadiantPlayer => Some(SlotId::of::<0>()),
            Self::Spectator | Self::Radiant | Self::Dire => None,
        }
    }

    #[must_use]
    pub const fn from_engine(perspective: Perspective) -> Self {
        match perspective {
            Perspective::Spectator => Self::Spectator,
            Perspective::Team(Team::Radiant) => Self::Radiant,
            Perspective::Team(_) => Self::Dire,
        }
    }
}

/// Deterministic camera framing target applied before capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraTarget {
    FocusSeat(u8),
    FocusPoint([i32; 2]),
    KeepInitial,
}

/// Deterministic pointer gesture applied in `PointerStep`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerGesture {
    Move,
    Down,
    Up,
    Context,
    Lost,
    /// The window loses its focus, and with it the pointer and every key.
    FocusLost,
}

/// One ordered deterministic keyboard edge applied before capturing a frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyStep {
    pub code: String,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub shift: bool,
    pub down: bool,
    /// Deterministic UI clock advance (nanoseconds) after applying this key edge.
    #[serde(default)]
    pub settle_ns: u64,
}

impl KeyStep {
    #[must_use]
    pub fn down(code: &str, settle_ns: u64) -> Self {
        Self {
            code: code.to_owned(),
            alt: false,
            ctrl: false,
            shift: false,
            down: true,
            settle_ns,
        }
    }

    #[must_use]
    pub fn up(code: &str, settle_ns: u64) -> Self {
        Self {
            code: code.to_owned(),
            alt: false,
            ctrl: false,
            shift: false,
            down: false,
            settle_ns,
        }
    }
}

/// One ordered deterministic pointer action applied before capturing a frame.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PointerStep {
    /// Physical pixel `[x, y]`. When `None`, resolved from `panel_path` after HUD layout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel: Option<[u32; 2]>,
    /// Hierarchical Panorama panel IDs resolved from HUD root to physical panel position.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panel_path: Vec<String>,
    /// Normalized percentage `[0..=100, 0..=100]` inside the resolved panel bounds (`None` = center).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset_pct: Option<[u8; 2]>,
    pub gesture: PointerGesture,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub alt: bool,
    /// Deterministic UI clock advance (nanoseconds) after applying this pointer step.
    #[serde(default)]
    pub settle_ns: u64,
}

impl PointerStep {
    #[must_use]
    pub fn move_pixel(pixel: [u32; 2], settle_ns: u64) -> Self {
        Self {
            pixel: Some(pixel),
            panel_path: Vec::new(),
            offset_pct: None,
            gesture: PointerGesture::Move,
            shift: false,
            alt: false,
            settle_ns,
        }
    }

    #[must_use]
    pub fn pixel_gesture(pixel: [u32; 2], gesture: PointerGesture, settle_ns: u64) -> Self {
        Self {
            pixel: Some(pixel),
            panel_path: Vec::new(),
            offset_pct: None,
            gesture,
            shift: false,
            alt: false,
            settle_ns,
        }
    }

    #[must_use]
    pub fn hover_panel(path: &[&str], settle_ns: u64) -> Self {
        Self {
            pixel: None,
            panel_path: path.iter().map(|s| (*s).to_owned()).collect(),
            offset_pct: None,
            gesture: PointerGesture::Move,
            shift: false,
            alt: false,
            settle_ns,
        }
    }

    #[must_use]
    pub fn panel_gesture(path: &[&str], gesture: PointerGesture, settle_ns: u64) -> Self {
        Self {
            pixel: None,
            panel_path: path.iter().map(|s| (*s).to_owned()).collect(),
            offset_pct: None,
            gesture,
            shift: false,
            alt: false,
            settle_ns,
        }
    }

    #[must_use]
    pub fn panel_gesture_at(
        path: &[&str],
        offset_pct: [u8; 2],
        gesture: PointerGesture,
        settle_ns: u64,
    ) -> Self {
        Self {
            pixel: None,
            panel_path: path.iter().map(|s| (*s).to_owned()).collect(),
            offset_pct: Some(offset_pct),
            gesture,
            shift: false,
            alt: false,
            settle_ns,
        }
    }
}

/// GPU culling/batching mode used during capture. Defaults to production `Indirect`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureBatching {
    #[default]
    Indirect,
    Direct,
}

impl CaptureBatching {
    #[must_use]
    pub const fn to_render(self) -> Batching {
        match self {
            Self::Indirect => Batching::Indirect,
            Self::Direct => Batching::Direct,
        }
    }
}

/// Which application screen/phase `execute_capture` stages before running steps and snapshotting.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureScene {
    #[default]
    Match,
    /// A match with every tick since `play_from_tick` drawn, as a player's client does. What
    /// outlives its cause, such as the burst of a missile that has hit, only shows here.
    Playback {
        /// Some streaks are as long as their particle flies in a frame.
        frames_per_tick: u8,
    },
    Dashboard {
        #[serde(default)]
        open_play: bool,
        #[serde(default)]
        show_recordings: bool,
        #[serde(default)]
        popup_blur: bool,
    },
    Settings {
        #[serde(default)]
        section: String,
        #[serde(default)]
        native_capabilities: bool,
        #[serde(default)]
        over_hud: bool,
    },
    HeroPick {
        #[serde(default)]
        captains_mode: bool,
    },
    HeroDemo {
        hero_id: u16,
        #[serde(default)]
        steps: u32,
    },
    LiveDeathCorpse {
        hero_id: u16,
        victim_hero_id: u16,
        #[serde(default)]
        post_death_steps: u32,
        /// Remove the victim instead of killing it: the same instant, without a corpse.
        #[serde(default)]
        corpse_free: bool,
    },
    BootShaderLoading {
        compiled: u32,
        total: u32,
    },
    /// The local demo of a hero, played live by a script of key presses and clicks.
    Duel {
        hero_id: u16,
        script: Vec<DuelStep>,
    },
}

impl CaptureScene {
    #[must_use]
    pub const fn is_match(&self) -> bool {
        matches!(
            self,
            Self::Match | Self::Playback { .. } | Self::Settings { over_hud: true, .. }
        )
    }

    #[must_use]
    pub const fn has_world(&self) -> bool {
        self.is_match()
            || matches!(
                self,
                Self::HeroDemo { .. } | Self::LiveDeathCorpse { .. } | Self::Duel { .. }
            )
    }
}

/// Platform-independent runtime specification executed identically by Native and Web harnesses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureSpec {
    pub id: String,
    #[serde(default)]
    pub scene: CaptureScene,
    pub tick: u32,
    /// Optional earlier tick to seek to and play forward from (stepping tick-by-tick through normal
    /// playback so transient events like combat kills fire at their real timestamps without relying
    /// on pre-target seek re-feed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub play_from_tick: Option<u32>,
    #[serde(default)]
    pub fraction_q16: u16,
    pub perspective: CapturePerspective,
    pub viewport: [u32; 2],
    pub camera: CameraTarget,
    #[serde(default)]
    pub zoom_steps: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub key_steps: Vec<KeyStep>,
    #[serde(default)]
    pub pointer_steps: Vec<PointerStep>,
    #[serde(default)]
    pub batching: CaptureBatching,
}

impl CaptureSpec {
    pub fn from_json(json: &str) -> Result<Self, PresentError> {
        serde_json::from_str(json)
            .map_err(|e| PresentError::Capture(format!("capture spec json: {e}")))
    }

    pub fn to_json(&self) -> Result<String, PresentError> {
        serde_json::to_string(self)
            .map_err(|e| PresentError::Capture(format!("capture spec json: {e}")))
    }
}

/// Metadata recorded by `Presenter::present` on the most recently emitted frame.
#[derive(Clone, Debug)]
pub struct LastPresent {
    pub frame_digest_blake3: String,
    pub camera: CameraSnapshot,
    pub view: ViewSnapshot,
    pub frame_stats: FrameStatsSnapshot,
    pub tick: u32,
    pub fraction_q16: u16,
    pub game_micros: i64,
    pub offscreen_blur: bool,
    pub offscreen_scene_panel: bool,
    pub offscreen_particle_scene_rows: usize,
    pub blur_regions: Vec<BlurRegionSnapshot>,
    pub scene_panel_regions: Vec<ScenePanelRegionSnapshot>,
    /// What moves on the map by itself, as far as it was drawn.
    pub ambient: Vec<AmbientDraw>,
}

impl LastPresent {
    pub(crate) fn from_present(
        prepared: &crate::PreparedFrame,
        rig: &CameraRig,
        stats: FrameStats,
        offscreen_flags: (bool, bool),
    ) -> Self {
        let camera = &prepared.camera;
        let render_view = prepared.draw.view;
        let cut = prepared.cut;
        let game_micros = prepared.draw.game_time.micros();
        let digest = prepared.digest;
        let eye_raw = camera.eye().raw();
        let eye_q16 = [
            eye_raw[0].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            eye_raw[1].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            eye_raw[2].clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        ];
        let eye = eye_q16.map(|v| v as f32 * Q16_INV);
        let yaw_brads = rig.yaw().brads;
        let pitch_brads = rig.pitch().brads;
        let yaw_deg = f32::from(yaw_brads) * (360.0 / 65536.0);
        let pitch_signed = pitch_brads as i16;
        let pitch_deg = f32::from(pitch_signed) * (360.0 / 65536.0);
        let h = camera.size()[1].max(1) as f32;
        let focal = (camera.focal_q6() as f32 / 64.0).max(1.0);
        let fov_deg = (2.0 * libm::atanf(h / (2.0 * focal))).to_degrees();
        let distance = rig.distance().raw as f32 * Q16_INV;

        let blur_regions = prepared
            .draw
            .overlay
            .offscreen
            .blur
            .as_ref()
            .map(|blur| {
                blur.regions
                    .iter()
                    .map(|r| BlurRegionSnapshot {
                        panel_id: String::new(),
                        atlas_rect: r.atlas_rect,
                        sigma_milli: libm::roundf(r.sigma_texels * 1000.0).max(0.0) as u32,
                        quad_count: r.quad_range[1].saturating_sub(r.quad_range[0]),
                    })
                    .collect()
            })
            .unwrap_or_default();

        let scene_panel_regions = prepared
            .draw
            .overlay
            .offscreen
            .scene_panels
            .iter()
            .map(|sp| ScenePanelRegionSnapshot {
                panel_slot: sp.panel_id,
                panel_id: String::new(),
                atlas_rect: sp.atlas_rect,
                eye_q16: sp.view.eye,
                activities: Vec::new(),
            })
            .collect();

        let offscreen_particle_scene_rows = prepared
            .draw
            .overlay
            .offscreen
            .particle_scenes
            .iter()
            .map(|ps| ps.particles.rows.len())
            .sum();

        Self {
            frame_digest_blake3: digest.to_hex(),
            camera: CameraSnapshot {
                eye,
                eye_q16,
                yaw_brads,
                yaw_deg,
                pitch_brads,
                pitch_deg,
                fov_deg,
                distance,
                view_projection: render_view.view_projection,
            },
            view: ViewSnapshot::from_render(render_view, prepared.draw.point_lights.len()),
            frame_stats: FrameStatsSnapshot {
                frame: stats.frame,
                draws: stats.draws,
                uploaded_bytes: stats.uploaded_bytes,
                compute_dispatches: stats.compute_dispatches,
            },
            tick: cut.tick,
            fraction_q16: cut.fraction,
            game_micros,
            offscreen_blur: offscreen_flags.0,
            offscreen_scene_panel: offscreen_flags.1,
            offscreen_particle_scene_rows,
            blur_regions,
            scene_panel_regions,
            ambient: prepared.draw.ambient.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureMeta {
    pub id: String,
    pub backend: String,
    pub deterministic_render: bool,
    pub tick: u32,
    pub fraction_q16: u16,
    pub game_micros: i64,
    #[serde(default)]
    pub capture_at_ns: u64,
    pub perspective: CapturePerspective,
    pub viewport: [u32; 2],
    pub resolved_pointer_pixels: Vec<Option<[u32; 2]>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraSnapshot {
    pub eye: [f32; 3],
    pub eye_q16: [i32; 3],
    pub yaw_brads: u16,
    pub yaw_deg: f32,
    pub pitch_brads: u16,
    pub pitch_deg: f32,
    pub fov_deg: f32,
    pub distance: f32,
    pub view_projection: [[f32; 4]; 4],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EnvironmentSnapshot {
    pub sky_tint: [f32; 3],
    pub ambient_direction: [f32; 3],
    #[serde(default)]
    pub ambient_unscaled: [f32; 3],
    #[serde(default)]
    pub is_unlit: bool,
    pub shade: [f32; 3],
    #[serde(default)]
    pub shade_unscaled: [f32; 3],
    pub ground: [f32; 3],
    #[serde(default)]
    pub sun_scale: f32,
    pub specular: [f32; 3],
    pub specular_direction: [f32; 3],
    #[serde(default)]
    pub specular_power: f32,
    #[serde(default)]
    pub specular_independence: f32,
    #[serde(default)]
    pub ambient_shadow_amount: f32,
    pub distance_fog: [f32; 3],
    pub fog_start: f32,
    pub fog_end: f32,
    pub fog_exponent: f32,
    #[serde(default)]
    pub fog_max_density: f32,
    #[serde(default)]
    pub camera_distance: f32,
    #[serde(default)]
    pub no_reflection_fog: bool,
    pub veil_tint: [f32; 3],
    #[serde(default)]
    pub veil_darkness: f32,
    #[serde(default)]
    pub bloom_scale: f32,
    #[serde(default)]
    pub color_lut_enabled: bool,
    #[serde(default)]
    pub water_z: f32,
    #[serde(default)]
    pub sky_yaw_rad: f32,
    #[serde(default)]
    pub height_fog_color: [f32; 3],
    #[serde(default)]
    pub height_fog_density: f32,
    #[serde(default)]
    pub height_fog_max_z: f32,
    #[serde(default)]
    pub height_fog_falloff: f32,
    #[serde(default)]
    pub height_fog_exclusion_inner_radius: f32,
    #[serde(default)]
    pub height_fog_type: u8,
    #[serde(default)]
    pub cloud_scale: f32,
}

impl From<Environment> for EnvironmentSnapshot {
    fn from(e: Environment) -> Self {
        Self {
            sky_tint: e.sky_tint,
            ambient_direction: e.ambient_direction,
            ambient_unscaled: e.ambient_unscaled,
            is_unlit: e.is_unlit,
            shade: e.shade,
            shade_unscaled: e.shade_unscaled,
            ground: e.ground,
            sun_scale: e.sun_scale,
            specular: e.specular,
            specular_direction: e.specular_direction,
            specular_power: e.specular_power,
            specular_independence: e.specular_independence,
            ambient_shadow_amount: e.ambient_shadow_amount,
            distance_fog: e.distance_fog,
            fog_start: e.fog_start,
            fog_end: e.fog_end,
            fog_exponent: e.fog_exponent,
            fog_max_density: e.fog_max_density,
            camera_distance: e.camera_distance,
            no_reflection_fog: e.no_reflection_fog,
            veil_tint: e.veil_tint,
            veil_darkness: e.veil_darkness,
            bloom_scale: e.bloom_scale,
            color_lut_enabled: e.color_lut_enabled,
            water_z: e.water_z,
            sky_yaw_rad: e.sky_yaw_rad,
            height_fog_color: e.height_fog_color,
            height_fog_density: e.height_fog_density,
            height_fog_max_z: e.height_fog_max_z,
            height_fog_falloff: e.height_fog_falloff,
            height_fog_exclusion_inner_radius: e.height_fog_exclusion_inner_radius,
            height_fog_type: e.height_fog_type,
            cloud_scale: e.cloud_scale,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewSnapshot {
    pub environment: Option<EnvironmentSnapshot>,
    pub light_direction: [f32; 3],
    pub sun: [f32; 3],
    pub ambient: [f32; 3],
    pub fog_bounds: [f32; 4],
    pub fog_light: f32,
    pub exposure: f32,
    pub light_projection: [[f32; 4]; 4],
    #[serde(default)]
    pub point_light_count: usize,
}

impl ViewSnapshot {
    fn from_render(view: View, point_light_count: usize) -> Self {
        Self {
            environment: view.environment.map(EnvironmentSnapshot::from),
            light_direction: view.light_direction,
            sun: view.sun,
            ambient: view.ambient,
            fog_bounds: view.fog_bounds,
            fog_light: view.fog_light,
            exposure: view.exposure,
            light_projection: view.light_projection,
            point_light_count,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbilitySnapshot {
    pub id: u16,
    pub key: Option<String>,
    pub level: Option<u8>,
    pub cooldown_left: u32,
    pub visible: bool,
    pub passive: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSnapshot {
    pub slot: u8,
    pub id: u16,
    pub key: Option<String>,
    pub charges: Option<u8>,
    pub cooldown_left: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuffSnapshot {
    pub id: u16,
    pub key: Option<String>,
    pub stacks: Option<u32>,
    pub ticks_left: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnitSnapshot {
    pub id: u32,
    pub generation: u32,
    pub kind: String,
    pub template: Option<String>,
    pub team: String,
    pub pos_q16: [i32; 2],
    pub hp: i32,
    pub max_hp: i32,
    pub mana: i32,
    pub max_mana: i32,
    pub level: u8,
    pub gold: Option<i32>,
    pub abilities: Vec<AbilitySnapshot>,
    pub items: Vec<ItemSnapshot>,
    pub buffs: Vec<BuffSnapshot>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drawn: bool,
    /// The height it stands at, in Q16.16 world units.
    pub ground_q16: i32,
    /// Visual airborne/perch/flight height above standing ground, in Q16.16 world units.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub lift_q16: i32,
    /// How large its body is drawn, in Q16.16 of its model. Zero for one without a body.
    #[serde(default)]
    pub scale_q16: i32,
    /// The sequence its body plays, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<String>,
    /// How fast that goes, in ten-thousandths of what it is made for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence_rate_bp: Option<u32>,
    /// The sequence of the gesture that the code of the game has it make on top of that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gesture: Option<String>,
    /// How its body is turned in the world in Q16.16, for one that rolls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_q16: Option<[i32; 4]>,
    /// What the live match has the pose parameters of its body at, in Q16.16.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub poses_q16: BTreeMap<String, i32>,
    /// The modifier or the ability whose form its body is drawn in, with the level of that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
    /// The status effect that its body is painted by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint: Option<String>,
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldSnapshot {
    pub tick: u32,
    pub viewer: Option<String>,
    pub units: Vec<UnitSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_attack_projectile_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub active_corpses: usize,
    /// Ground point each active corpse fell on, in Q16.16 world units.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corpse_ground_q16: Vec<[i32; 3]>,
    /// How large each of them is drawn against its model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corpse_scale_q16: Vec<i32>,
    /// Trees of the map drawn as the stump they leave.
    #[serde(default)]
    pub felled_trees: usize,
    /// Trees put up during the match, in whole world units.
    #[serde(default)]
    pub planted_trees: Vec<[i32; 3]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelSnapshot {
    pub slot: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_slot: Option<u32>,
    pub id: String,
    pub kind: String,
    pub classes: Vec<String>,
    pub rect_q6: [i32; 4],
    pub clip_q6: [i32; 4],
    pub image_dimensions: Option<[u16; 2]>,
    pub image_quad_size_q6: Option<[i32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_uv_q16: Option<[u32; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_fit: Option<String>,
    #[serde(default)]
    pub has_opacity_mask: bool,
    pub has_gradient_quad: bool,
    pub has_image: bool,
    pub minimap_marker_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub minimap_markers_norm_q16: Vec<[i32; 2]>,
    #[serde(default)]
    pub minimap_has_frustum: bool,
    #[serde(default)]
    pub minimap_ping_count: usize,
    pub text: Option<String>,
    pub visible: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hovered: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub selected: bool,
    #[serde(default)]
    pub opacity_q16: i32,
    #[serde(default)]
    pub clip_radii_q6: [i32; 4],
    #[serde(default)]
    pub quad_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TooltipSnapshot {
    pub panel_id: String,
    pub kind: String,
    pub target_panel_id: Option<String>,
    pub anchor_side: String,
    pub rect_q6: [i32; 4],
    pub rect_px: [i32; 4],
    #[serde(default)]
    pub opacity_q16: i32,
    pub quad_count: usize,
    pub title: Option<String>,
    pub body_texts: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlurRegionSnapshot {
    #[serde(default)]
    pub panel_id: String,
    pub atlas_rect: [u32; 4],
    pub sigma_milli: u32,
    pub quad_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScenePanelRegionSnapshot {
    pub panel_slot: u32,
    #[serde(default)]
    pub panel_id: String,
    pub atlas_rect: [u32; 4],
    /// Where its camera is, in Q16.16 units of the space of the model.
    #[serde(default)]
    pub eye_q16: [i32; 3],
    /// The activities of the sequence that the body in it plays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activities: Vec<String>,
}

/// Overhead healthbar on screen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldPlateSnapshot {
    /// Style class that gives the bar its colours, such as `PlateEnemyHero`.
    pub class: String,
    pub name: Option<String>,
    /// `[x, y, width, height]` of the HP bar in Q26.6 physical pixels.
    pub hp_bar_q6: [i32; 4],
    /// The same of all of the bar, with its frame.
    #[serde(default)]
    pub frame_q6: [i32; 4],
}

/// A number that rises over the world.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FloaterSnapshot {
    /// What it counts: `physical`, `magical`, `pure` or `gold`.
    pub kind: String,
    pub text: String,
    pub critical: bool,
    pub scale_q16: i32,
    pub opacity_q16: i32,
    /// `[x, y, width, height]` of its label in Q26.6 physical pixels, before it is scaled.
    pub bounds_q6: [i32; 4],
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSnapshot {
    pub quad_count: usize,
    #[serde(default)]
    pub world_overlay_quad_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub world_plates: Vec<WorldPlateSnapshot>,
    /// The numbers over the world.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub floaters: Vec<FloaterSnapshot>,
    pub text_count: usize,
    pub clip_count: usize,
    pub draw_list_blake3: String,
    #[serde(default)]
    pub clamped_frames: u64,
    #[serde(default)]
    pub complex_clips: u32,
    #[serde(default)]
    pub complex_clip_fallbacks: u64,
    #[serde(default)]
    pub offscreen_blur: bool,
    #[serde(default)]
    pub offscreen_scene_panel: bool,
    #[serde(default)]
    pub offscreen_particle_scene_rows: usize,
    #[serde(default)]
    pub glyph_atlas_side: u32,
    #[serde(default)]
    pub glyph_atlas_used_rows: u32,
    #[serde(default)]
    pub glyph_atlas_glyph_count: usize,
    #[serde(default)]
    pub glyph_atlas_overflows: u64,
    #[serde(default)]
    pub blur_regions: Vec<BlurRegionSnapshot>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scene_panel_regions: Vec<ScenePanelRegionSnapshot>,
    pub panels: Vec<PanelSnapshot>,
    pub active_tooltip: Option<TooltipSnapshot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameStatsSnapshot {
    pub frame: u64,
    pub draws: u32,
    pub uploaded_bytes: u64,
    pub compute_dispatches: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuSnapshot {
    pub bucket_count: usize,
    pub draw_count: usize,
    pub shadow_draw_count: usize,
    pub visible_instances: usize,
    pub shadow_visible_instances: usize,
    pub visible_triangles: u64,
    pub palette_count: usize,
    #[serde(default)]
    pub non_identity_bones: usize,
    /// Units drawn without their animation, which was refused.
    #[serde(default)]
    pub refused_poses: usize,
    pub particle_count: usize,
    #[serde(default)]
    pub active_selection_effects: usize,
    #[serde(default)]
    pub active_projectile_effects: usize,
    pub frame_stats: FrameStatsSnapshot,
    pub draws_blake3: String,
    #[serde(default)]
    pub palettes_blake3: String,
    #[serde(default)]
    pub particles_blake3: String,
}

/// An effect in the world on the captured frame, in the order effects started.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectSnapshot {
    /// The system its tree grows from.
    pub root: String,
    pub started_micros: i64,
    /// It goes on with something of the match or the map, which need not tell since when.
    pub lasts: bool,
    /// Its control points 0 to 3 and 9. Those of a missile are where it was launched, where it is
    /// to land, its speed along X, the missile itself and the hand it left.
    pub points: [[f32; 3]; 5],
    /// What its renderers draw, in the order of its tree.
    pub draws: Vec<EffectDraw>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectDraw {
    pub system: String,
    pub primitive: EffectPrimitive,
    /// None for a model, which its materials blend.
    pub blend: Option<String>,
    /// It feeds the bloom and is not drawn itself.
    pub bloom_only: bool,
    /// Its particles. Those that show no part of their model are left out.
    pub count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EffectPrimitive {
    Sprites,
    Trails,
    Ropes,
    Models,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageMeta {
    pub width: u32,
    pub height: u32,
    pub rgba_blake3: String,
    pub depth_blake3: Option<String>,
}

/// Complete structured + pixel frame capture emitted by Native or Web deterministic harnesses.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FrameCapture {
    pub frame_digest_blake3: String,
    pub meta: CaptureMeta,
    pub camera: CameraSnapshot,
    pub view: ViewSnapshot,
    pub world: WorldSnapshot,
    pub ui: UiSnapshot,
    pub gpu: GpuSnapshot,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<EffectSnapshot>,
    #[serde(default)]
    pub sound: SoundSnapshot,
    pub image: ImageMeta,
    #[serde(skip)]
    pub rgba8: Vec<u8>,
}

impl FrameCapture {
    pub fn to_json(&self) -> Result<String, PresentError> {
        serde_json::to_string(self)
            .map_err(|e| PresentError::Capture(format!("frame capture json: {e}")))
    }

    pub fn to_json_pretty(&self) -> Result<String, PresentError> {
        serde_json::to_string_pretty(self)
            .map_err(|e| PresentError::Capture(format!("frame capture json: {e}")))
    }

    pub fn from_json(json: &str, rgba8: Vec<u8>) -> Result<Self, PresentError> {
        let mut capture: Self = serde_json::from_str(json)
            .map_err(|e| PresentError::Capture(format!("frame capture json: {e}")))?;
        capture.rgba8 = rgba8;
        Ok(capture)
    }
}

fn advance_ns(at: Instant, nanos: u64) -> Result<Instant, PresentError> {
    at.after(Duration::from_nanos(nanos))
        .map_err(|e| PresentError::Capture(format!("capture clock: {e:?}")))
}

#[cfg(target_arch = "wasm32")]
const MAX_CACHED_SCENES: usize = 2;
#[cfg(not(target_arch = "wasm32"))]
const MAX_CACHED_SCENES: usize = 12;

type ActorRigKey = (Link<Model>, u16, bool, Vec<(Link<Model>, u16)>);

/// Complete bijection over every input consumed by initial incremental GPU scene admission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SceneSignature {
    phase_tag: u8,
    pack_graph: Option<[u8; 32]>,
    pack_ready_count: usize,
    format: PageFormat,
    batching: Batching,
    has_overlay: bool,
    base_overlay_keys_hash: [u8; 32],
    has_world: bool,
    desc_world: Option<Link<World>>,
    water_flow: Option<Link<Texture>>,
    actor_rigs: Vec<ActorRigKey>,
    particle_textures: Vec<Link<Texture>>,
    particle_models: Vec<ParticleModel>,
    /// With whether its clip has come, before which it is not admitted.
    ambient_bodies: Vec<(AmbientKind, bool)>,
}

const fn phase_tag(phase: gemdota_engine::api::Phase) -> u8 {
    use gemdota_engine::api::Phase;
    match phase {
        Phase::Offline => 0,
        Phase::Connecting => 1,
        Phase::Lobby => 2,
        Phase::Selecting => 3,
        Phase::Starting => 4,
        Phase::Playing => 5,
        Phase::Ended(_) => 6,
        Phase::Disconnected => 7,
    }
}

impl SceneSignature {
    pub(crate) fn from_client(format: PageFormat, batching: Batching, client: &Client) -> Self {
        let app = client.session().app();
        let (pack_graph, pack_ready_count, has_world, desc_world, water_flow) =
            if let (Some(pack), Some(assets)) = (app.pack(), app.assets()) {
                let desc = app.boot_descriptor();
                let active_map = client.active_map_id();
                (
                    Some(pack.graph()),
                    assets.census().ready,
                    gemdota_client::hydrate::ready_world(pack, assets, desc, active_map).is_some(),
                    gemdota_client::hydrate::active_map_assets(desc, active_map).map(|m| m.world),
                    gemdota_client::hydrate::ready_water_flow(pack, assets, desc, active_map),
                )
            } else {
                (None, 0, false, None, None)
            };
        let mut h = blake3::Hasher::new();
        let keys = client.overlay_page_keys();
        h.update(&(keys.len() as u64).to_le_bytes());
        for key in keys {
            h.update(&key.0);
        }
        let base_overlay_keys_hash = *h.finalize().as_bytes();
        let actor_rigs = client
            .cast()
            .every_rig()
            .map(|(_, rig)| {
                let wearables = rig
                    .wearables
                    .iter()
                    .map(|w| (w.model, w.skin))
                    .collect::<Vec<_>>();
                (rig.model, rig.skin, rig.is_hero, wearables)
            })
            .collect();
        let particle_textures = client.particle_texture_links().iter().copied().collect();
        let particle_models = client.particle_models().iter().copied().collect();
        Self {
            phase_tag: phase_tag(client.phase()),
            pack_graph,
            pack_ready_count,
            format,
            batching,
            has_overlay: client.has_overlay(),
            base_overlay_keys_hash,
            has_world,
            desc_world,
            water_flow,
            actor_rigs,
            particle_textures,
            particle_models,
            ambient_bodies: client.ambient().kinds().collect(),
        }
    }
}

#[derive(Default)]
pub(crate) struct ScenePool {
    scenes: Vec<(SceneSignature, GpuScene)>,
}

impl ScenePool {
    pub(crate) fn take_scene(&mut self, sig: &SceneSignature) -> Option<GpuScene> {
        let pos = self.scenes.iter().position(|(s, _)| s == sig)?;
        Some(self.scenes.remove(pos).1)
    }

    pub(crate) fn put_scene(&mut self, sig: SceneSignature, scene: GpuScene) {
        if let Some(pos) = self.scenes.iter().position(|(s, _)| s == &sig) {
            self.scenes.remove(pos);
        }
        while self.scenes.len() >= MAX_CACHED_SCENES {
            self.scenes.remove(0);
        }
        self.scenes.push((sig, scene));
    }
}

#[derive(Clone, Default)]
pub(crate) struct SharedScenePool {
    #[cfg(not(target_arch = "wasm32"))]
    inner: Arc<std::sync::Mutex<ScenePool>>,
    #[cfg(target_arch = "wasm32")]
    inner: std::rc::Rc<std::cell::RefCell<ScenePool>>,
}

impl SharedScenePool {
    pub(crate) fn with_mut<R>(&self, f: impl FnOnce(&mut ScenePool) -> R) -> Option<R> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.inner.lock().ok().map(|mut guard| f(&mut guard))
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.inner
                .try_borrow_mut()
                .ok()
                .map(|mut guard| f(&mut guard))
        }
    }
}

/// Reusable deterministic capture session shared across Native Vulkan and Chromium WebGPU.
/// Caches immutable device pipelines, content-addressed textures, CPU pack decode artifacts,
/// pre-baked world geometry, and reset-clean GPU scenes without leaking state between frames.
pub struct CaptureSession {
    render_device: RenderDevice,
    hydration_caches: BTreeMap<[u8; 32], Arc<HydrationCache>>,
    scene_pool: SharedScenePool,
    targets: Vec<(
        [u32; 2],
        wgpu::TextureFormat,
        wgpu::Texture,
        wgpu::TextureView,
    )>,
}

impl CaptureSession {
    #[must_use]
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        Self {
            render_device: RenderDevice::new(device, queue),
            hydration_caches: BTreeMap::new(),
            scene_pool: SharedScenePool::default(),
            targets: Vec::new(),
        }
    }

    #[must_use]
    pub fn render_device(&self) -> &RenderDevice {
        &self.render_device
    }

    pub fn hydration_cache(&mut self, graph: [u8; 32]) -> Arc<HydrationCache> {
        Arc::clone(
            self.hydration_caches
                .entry(graph)
                .or_insert_with(|| Arc::new(HydrationCache::new(graph))),
        )
    }

    fn target_texture(
        &mut self,
        viewport: [u32; 2],
        format: wgpu::TextureFormat,
    ) -> (wgpu::Texture, wgpu::TextureView) {
        if let Some((_, _, tex, view)) = self
            .targets
            .iter()
            .find(|(vp, fmt, _, _)| *vp == viewport && *fmt == format)
        {
            return (tex.clone(), view.clone());
        }
        let texture = create_capture_target(self.render_device.device(), viewport, format);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.targets
            .push((viewport, format, texture.clone(), view.clone()));
        (texture, view)
    }
}

fn create_capture_target(
    device: &wgpu::Device,
    viewport: [u32; 2],
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("gemdota-capture-target"),
        size: wgpu::Extent3d {
            width: viewport[0],
            height: viewport[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

struct CaptureTarget<'a> {
    format: wgpu::TextureFormat,
    viewport: [u32; 2],
    texture: &'a wgpu::Texture,
    view: &'a wgpu::TextureView,
}

/// Where the timeline of a capture stands once it has played, and what that sounded like.
struct Played {
    at: Instant,
    first_cut: Option<FrameHeader>,
    sound: SoundSnapshot,
}

/// Pure-CPU prepared capture state (hydrated UI, sought timeline, synced first cut)
/// ready for sequential GPU presentation on a `CaptureSession`.
pub struct PreparedCaptureCpu {
    presenter: Presenter,
    played: Played,
    spec: CaptureSpec,
}

/// Execute the pure-CPU prefix of a capture (`hydrate_pack`, timeline/menu setup, camera,
/// and the first `advance_frame` + `sync_scene_state`) with zero GPU access.
pub fn prepare_capture_cpu(
    mut presenter: Presenter,
    base: Instant,
    spec: CaptureSpec,
) -> Result<PreparedCaptureCpu, PresentError> {
    let played = play_capture_cpu(&mut presenter, base, &spec)?;
    Ok(PreparedCaptureCpu {
        presenter,
        played,
        spec,
    })
}

fn play_capture_cpu(
    presenter: &mut Presenter,
    base: Instant,
    spec: &CaptureSpec,
) -> Result<Played, PresentError> {
    let mut ear = None;
    let at = prepare_capture_scene_cpu(presenter, base, spec, &mut ear)?;
    let first_cut = presenter.prepare_cpu_frame(at)?;
    let sound = ear.map(Ear::finish).unwrap_or_default();
    Ok(Played {
        at,
        first_cut,
        sound,
    })
}

/// Finish a `PreparedCaptureCpu` on GPU reusing immutable device/pack/scene caches owned
/// by `session`. Produces bitwise identical output to `execute_capture_cached` / `execute_capture`.
pub async fn execute_prepared_capture_cached(
    session: &mut CaptureSession,
    mut prepared: PreparedCaptureCpu,
    format: wgpu::TextureFormat,
    backend: &str,
) -> Result<FrameCapture, PresentError> {
    let viewport = [
        prepared.spec.viewport[0].max(1),
        prepared.spec.viewport[1].max(1),
    ];
    if let Some(pack) = prepared.presenter.client().session().app().pack() {
        let cache = session.hydration_cache(pack.graph());
        prepared.presenter.set_hydration_cache(cache);
    }
    prepared.presenter.attach_render_device(
        session.render_device.clone(),
        format,
        viewport,
        prepared.spec.batching.to_render(),
    )?;
    match &prepared.spec.scene {
        CaptureScene::BootShaderLoading { compiled, total } => {
            prepared
                .presenter
                .set_shader_warm_progress_for_capture(*compiled, *total);
            prepared.presenter.hydrate_pack(prepared.played.at);
        }
        _ => {
            prepared.presenter.precompile_all_shaders();
        }
    }
    prepared
        .presenter
        .set_capture_pool(Some(session.scene_pool.clone()));
    let (texture, target_view) = session.target_texture(viewport, format);
    let target = CaptureTarget {
        format,
        viewport,
        texture: &texture,
        view: &target_view,
    };
    let result = execute_capture_from_prepared(
        &mut prepared.presenter,
        prepared.played,
        &target,
        &prepared.spec,
        backend,
    )
    .await;
    prepared.presenter.return_cached_scene();
    prepared.presenter.set_capture_pool(None);
    result
}

/// Execute `spec` on an already-mounted `Presenter` reusing immutable device/pack/scene
/// caches owned by `session`. Every mutable GPU buffer, texture, overlay surface, and
/// frame counter is reset to cold-equivalent state before rendering.
pub async fn execute_capture_cached(
    session: &mut CaptureSession,
    presenter: &mut Presenter,
    base: Instant,
    format: wgpu::TextureFormat,
    spec: &CaptureSpec,
    backend: &str,
) -> Result<FrameCapture, PresentError> {
    let viewport = [spec.viewport[0].max(1), spec.viewport[1].max(1)];
    if let Some(pack) = presenter.client().session().app().pack() {
        let cache = session.hydration_cache(pack.graph());
        presenter.set_hydration_cache(cache);
    }
    presenter.attach_render_device(
        session.render_device.clone(),
        format,
        viewport,
        spec.batching.to_render(),
    )?;
    presenter.set_capture_pool(Some(session.scene_pool.clone()));
    let (texture, target_view) = session.target_texture(viewport, format);
    let target = CaptureTarget {
        format,
        viewport,
        texture: &texture,
        view: &target_view,
    };
    let result = execute_capture_body(presenter, base, &target, spec, backend).await;
    presenter.return_cached_scene();
    presenter.set_capture_pool(None);
    result
}

/// Execute `spec` on an already-mounted `Presenter` (either live `dotaoss_server` or `.drp` recording,
/// with pack shards loaded) and read back canonical `FrameDigest`, RGBA8 pixels, depth hash,
/// draws, UI draw list, and WorldView through ONE unified presentation pipeline.
pub async fn execute_capture(
    presenter: &mut Presenter,
    base: Instant,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    format: wgpu::TextureFormat,
    spec: &CaptureSpec,
    backend: &str,
) -> Result<FrameCapture, PresentError> {
    let viewport = [spec.viewport[0].max(1), spec.viewport[1].max(1)];
    presenter.attach_gpu(
        device.clone(),
        queue.clone(),
        format,
        viewport,
        spec.batching.to_render(),
    )?;
    let texture = create_capture_target(device, viewport, format);
    let target_view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let target = CaptureTarget {
        format,
        viewport,
        texture: &texture,
        view: &target_view,
    };
    execute_capture_body(presenter, base, &target, spec, backend).await
}

async fn execute_capture_body(
    presenter: &mut Presenter,
    base: Instant,
    target: &CaptureTarget<'_>,
    spec: &CaptureSpec,
    backend: &str,
) -> Result<FrameCapture, PresentError> {
    match &spec.scene {
        CaptureScene::BootShaderLoading { compiled, total } => {
            presenter.set_shader_warm_progress_for_capture(*compiled, *total);
        }
        _ => {
            presenter.precompile_all_shaders();
        }
    }
    let played = play_capture_cpu(presenter, base, spec)?;
    execute_capture_from_prepared(presenter, played, target, spec, backend).await
}

fn prepare_capture_scene_cpu(
    presenter: &mut Presenter,
    base: Instant,
    spec: &CaptureSpec,
    ear: &mut Option<Ear>,
) -> Result<Instant, PresentError> {
    let auth = presenter.match_snapshot(base).authority;
    if matches!(
        spec.scene,
        CaptureScene::Match
            | CaptureScene::Playback { .. }
            | CaptureScene::Settings { over_hud: true, .. }
    ) {
        // All of it is at hand, so the match shows from the first frame on, whenever a GPU comes.
        presenter.client_mut().set_gpu_upload_barrier(false);
    }
    let at = match &spec.scene {
        CaptureScene::Match
        | CaptureScene::Playback { .. }
        | CaptureScene::Settings { over_hud: true, .. }
            if auth.seek.is_some() =>
        {
            presenter.hydrate_pack(base);
            // When the caller passes an explicit non-zero timestamp `base` (e.g. matching a live
            // capture instant), seek and pause directly at `base` so both Live and Recorded run at
            // the exact same host `UiTime`. When starting at 0, advance to `BASE_NANOS` as before.
            let mut t = if base.nanos() == 0 {
                advance_ns(base, BASE_NANOS)?
            } else {
                base
            };
            let seek_tick = spec
                .play_from_tick
                .filter(|&start| start < spec.tick)
                .unwrap_or(spec.tick);
            presenter.input(t, Input::Transport(Control::Seek(Tick::new(seek_tick))))?;
            let settled = if matches!(spec.scene, CaptureScene::Playback { .. }) {
                // Played once there is something to draw on.
                t
            } else {
                if seek_tick < spec.tick {
                    *ear = Some(Ear::attach(presenter)?);
                }
                t = play_forward(presenter, t, spec, |presenter, at, nanos| match ear {
                    Some(ear) => ear.step(presenter, at, nanos),
                    None => presenter.step_headless(at),
                })?;
                pause_playback(presenter, t, base.nanos() == 0)?
            };
            if let CaptureScene::Settings {
                section,
                native_capabilities,
                over_hud: true,
            } = &spec.scene
            {
                let caps = if *native_capabilities {
                    MenuCapabilities::default()
                } else {
                    MenuCapabilities::web()
                };
                presenter.set_menu_capabilities(caps);
                presenter.open_settings(true);
                presenter.hydrate_pack(settled);
                if !section.is_empty() && !presenter.select_settings_section(section)? {
                    return Err(PresentError::Capture(format!(
                        "missing settings section {section:?}"
                    )));
                }
            }
            settled
        }
        CaptureScene::Match | CaptureScene::Playback { .. } => {
            presenter.hydrate_pack(base);
            base
        }
        CaptureScene::Settings {
            section,
            native_capabilities,
            over_hud: true,
        } => {
            let caps = if *native_capabilities {
                MenuCapabilities::default()
            } else {
                MenuCapabilities::web()
            };
            presenter.set_menu_capabilities(caps);
            presenter.open_settings(true);
            presenter.hydrate_pack(base);
            if !section.is_empty() && !presenter.select_settings_section(section)? {
                return Err(PresentError::Capture(format!(
                    "missing settings section {section:?}"
                )));
            }
            base
        }
        CaptureScene::Dashboard {
            open_play,
            show_recordings,
            popup_blur,
        } => {
            let t = if base.nanos() == 0 {
                advance_ns(base, BASE_NANOS)?
            } else {
                base
            };
            presenter.set_menu_capabilities(MenuCapabilities::default());
            presenter.hydrate_pack(t);
            presenter.set_local_recordings(vec![
                LocalRecording::compatible(
                    "mid_solo_sample.drp".into(),
                    "mid_solo_sample.drp".into(),
                    2,
                    10,
                ),
                LocalRecording {
                    label: "old_build_sample.drp".into(),
                    path: "old_build_sample.drp".into(),
                    players: 10,
                    capacity: 10,
                    compatible: false,
                    status_note: Some("Recorded with a different build".into()),
                },
            ]);
            if *show_recordings {
                presenter.set_dashboard_view(DashboardView::Watch);
            } else {
                let _ = open_play;
                presenter.set_dashboard_view(DashboardView::Home);
            }
            if *popup_blur {
                presenter.set_dashboard_popup_blur(true)?;
            }
            t
        }
        CaptureScene::Settings {
            section,
            native_capabilities,
            over_hud: false,
        } => {
            let t = if base.nanos() == 0 {
                advance_ns(base, BASE_NANOS)?
            } else {
                base
            };
            let caps = if *native_capabilities {
                MenuCapabilities::default()
            } else {
                MenuCapabilities::web()
            };
            presenter.set_menu_capabilities(caps);
            presenter.open_settings(true);
            presenter.hydrate_pack(t);
            if !section.is_empty() && !presenter.select_settings_section(section)? {
                return Err(PresentError::Capture(format!(
                    "missing settings section {section:?}"
                )));
            }
            t
        }
        CaptureScene::HeroPick { captains_mode } => {
            let t0 = if base.nanos() == 0 {
                advance_ns(base, BASE_NANOS)?
            } else {
                base
            };
            presenter.input(
                t0,
                Input::Connect {
                    name: "PlayerOne".into(),
                    role: Role::Player,
                },
            )?;
            let t1 = advance_ns(t0, STEP_GAP_NANOS)?;
            presenter.on_server_msg(
                t1,
                ServerMsg::Welcome {
                    player_id: PlayerId(1),
                    slot: Some(SlotId::of::<0>()),
                    tick_rate: 30,
                    mode: TickMode::Realtime,
                    rejoin: SeatKey([0u8; 32]),
                },
            )?;
            let mut slots = Vec::with_capacity(10);
            for slot in SlotId::all() {
                let i = slot.index();
                let team = if i < 5 { Team::Radiant } else { Team::Dire };
                let picked = match i {
                    1 => dotaoss_core::HEROES.get(1).map(|h| h.id),
                    2 => dotaoss_core::HEROES.get(4).map(|h| h.id),
                    5 => dotaoss_core::HEROES.get(2).map(|h| h.id),
                    6 => dotaoss_core::HEROES.get(5).map(|h| h.id),
                    _ => None,
                };
                slots.push(LobbySlot {
                    slot,
                    team,
                    name: format!("Player{}", i + 1),
                    role: Some(Role::Player),
                    hero: picked,
                    ready: picked.is_some(),
                });
            }
            let pool: Vec<_> = dotaoss_core::HEROES.iter().map(|h| h.id).collect();
            let pick = if *captains_mode {
                PickPhase::CaptainsMode(Box::new(CaptainsModeState {
                    phase: CaptainsModePhase::Ban {
                        index: 0,
                        team: Team::Radiant,
                    },
                    first_pick: Team::Radiant,
                    radiant_captain: Some(SlotId::of::<0>()),
                    dire_captain: Some(SlotId::of::<5>()),
                    bans: Vec::new(),
                    radiant_picks: Vec::new(),
                    dire_picks: Vec::new(),
                    phase_left: dotaoss_proto::GameSpan::from_millis(30_000),
                    radiant_reserve: dotaoss_proto::GameSpan::from_millis(130_000),
                    dire_reserve: dotaoss_proto::GameSpan::from_millis(130_000),
                }))
            } else {
                PickPhase::Selecting {
                    left: dotaoss_proto::GameSpan::from_millis(28_000),
                }
            };
            let t2 = advance_ns(t1, STEP_GAP_NANOS)?;
            presenter.on_server_msg(
                t2,
                ServerMsg::LobbyState {
                    slots,
                    same_heroes: false,
                    pick: Box::new(pick),
                    heroes: pool,
                },
            )?;
            let t3 = advance_ns(t2, STEP_GAP_NANOS)?;
            presenter.on_server_msg(
                t3,
                ServerMsg::Heard(Heard {
                    tick: None,
                    from: Speaker::Seat(SlotId::of::<1>()),
                    line: Line {
                        to: Audience::Team,
                        body: Body::Text("Heading offlane, any support?".into()),
                    },
                }),
            )?;
            let t4 = advance_ns(t3, STEP_GAP_NANOS)?;
            presenter.on_server_msg(
                t4,
                ServerMsg::Heard(Heard {
                    tick: None,
                    from: Speaker::Seat(SlotId::of::<2>()),
                    line: Line {
                        to: Audience::Team,
                        body: Body::Text("Got you covered, picking now.".into()),
                    },
                }),
            )?;
            presenter.hydrate_pack(t4);
            t4
        }
        CaptureScene::BootShaderLoading { compiled, total } => {
            let t = if base.nanos() == 0 {
                advance_ns(base, BASE_NANOS)?
            } else {
                base
            };
            presenter.set_menu_capabilities(MenuCapabilities::default());
            presenter.set_shader_warm_progress_for_capture(*compiled, *total);
            presenter.hydrate_pack(t);
            presenter.set_dashboard_view(DashboardView::Home);
            t
        }
        CaptureScene::HeroDemo { hero_id, steps } => {
            let mut t = if base.nanos() == 0 {
                advance_ns(base, BASE_NANOS)?
            } else {
                base
            };
            presenter.client_mut().set_gpu_upload_barrier(false);
            presenter.launch_demo(t, dotaoss_proto::HeroId(*hero_id))?;
            presenter.hydrate_pack(t);
            let tick_span_ns = 33_333_334_u64;
            let ear = ear.insert(Ear::attach(presenter)?);
            for _ in 0..*steps {
                t = advance_ns(t, tick_span_ns)?;
                ear.step(presenter, t, tick_span_ns)?;
            }
            t
        }
        CaptureScene::Duel { hero_id, .. } => {
            let start = if base.nanos() == 0 {
                advance_ns(base, BASE_NANOS)?
            } else {
                base
            };
            presenter.client_mut().set_gpu_upload_barrier(false);
            presenter.launch_demo(start, dotaoss_proto::HeroId(*hero_id))?;
            presenter.hydrate_pack(start);
            start
        }
        CaptureScene::LiveDeathCorpse {
            hero_id,
            victim_hero_id,
            post_death_steps,
            corpse_free,
        } => {
            let mut t = if base.nanos() == 0 {
                advance_ns(base, BASE_NANOS)?
            } else {
                base
            };
            let tick_span_ns = 33_333_334_u64;
            presenter.client_mut().set_gpu_upload_barrier(false);
            presenter.launch_demo(t, dotaoss_proto::HeroId(*hero_id))?;
            presenter.hydrate_pack(t);
            for _ in 0..6 {
                t = advance_ns(t, tick_span_ns)?;
                presenter.step_headless(t)?;
            }
            // Spawn enemy hero beside the player's hero in live Hero Demo.
            let (stamp, sf_pos) = {
                let snap = presenter.match_snapshot(t);
                let f = snap
                    .frame
                    .as_ref()
                    .ok_or_else(|| PresentError::Capture("missing live hero demo frame".into()))?;
                let pos = f
                    .hero(SlotId::of::<0>())
                    .ok_or_else(|| PresentError::Capture("missing local demo hero".into()))?
                    .observation()
                    .pos;
                (f.presented(), pos)
            };
            let victim_pos = dotaoss_proto::Vec2::from_ints(
                (sf_pos.x.raw >> 16) + 180,
                (sf_pos.y.raw >> 16) + 40,
            );
            presenter.input(
                t,
                Input::Play(
                    stamp,
                    gemdota_engine::api::Action::Cheat(dotaoss_proto::Cheat::CreateHero {
                        hero: dotaoss_proto::HeroId(*victim_hero_id),
                        enemy: true,
                        at: victim_pos,
                    }),
                ),
            )?;
            let mut victim_id = None;
            for _ in 0..12 {
                t = advance_ns(t, tick_span_ns)?;
                presenter.step_headless(t)?;
                if let Some(view) = presenter.client().world_view(t)
                    && let Some(u) = view.units.iter().find(|u| {
                        u.hero == Some(dotaoss_proto::HeroId(*victim_hero_id))
                            && u.team == Team::Dire
                    })
                {
                    victim_id = Some(u.id);
                    break;
                }
            }
            let victim_id = victim_id
                .ok_or_else(|| PresentError::Capture("spawned live victim hero missing".into()))?;
            for _ in 0..6 {
                t = advance_ns(t, tick_span_ns)?;
                presenter.step_headless(t)?;
            }
            let stamp = presenter
                .match_snapshot(t)
                .frame
                .as_ref()
                .ok_or_else(|| PresentError::Capture("missing frame before kill".into()))?
                .presented();
            let end_victim = if *corpse_free {
                presenter.input(t, Input::Select(stamp, victim_id))?;
                gemdota_engine::api::Action::UnitCheat {
                    cheat: dotaoss_proto::Cheat::RemoveHero,
                    skip_own_hero: true,
                }
            } else {
                gemdota_engine::api::Action::Cheat(dotaoss_proto::Cheat::Destroy {
                    target: dotaoss_proto::Target::Unit(victim_id),
                })
            };
            presenter.input(t, Input::Play(stamp, end_victim))?;
            let steps = (*post_death_steps).max(1);
            for _ in 0..steps {
                t = advance_ns(t, tick_span_ns)?;
                presenter.step_headless(t)?;
            }
            t
        }
    };

    if spec.scene.has_world() {
        aim_camera(presenter, at, spec.camera)?;
        if spec.zoom_steps != 0 {
            presenter.on_wheel(at, spec.zoom_steps);
        }
    }
    Ok(at)
}

fn aim_camera(
    presenter: &mut Presenter,
    at: Instant,
    camera: CameraTarget,
) -> Result<(), PresentError> {
    match camera {
        CameraTarget::FocusSeat(seat) => {
            let slot = SlotId::new(seat)
                .ok_or_else(|| PresentError::Capture(format!("invalid seat {seat}")))?;
            presenter.input(at, Input::Focus(Some(slot)))?;
            presenter.center_on_hero(at);
        }
        CameraTarget::FocusPoint([x, y]) => {
            presenter.focus_point(at, Vec2::from_ints(x, y));
        }
        CameraTarget::KeepInitial => {}
    }
    Ok(())
}

/// Plays on from the tick it is at to the moment `spec` asks for, taking `step` for each frame with
/// the nanoseconds since the last.
fn play_forward(
    presenter: &mut Presenter,
    mut at: Instant,
    spec: &CaptureSpec,
    mut step: impl FnMut(&mut Presenter, Instant, u64) -> Result<(), PresentError>,
) -> Result<Instant, PresentError> {
    let position = |presenter: &Presenter, at| {
        let frame = presenter.match_snapshot(at).frame;
        frame.map(|f| {
            let tick = f.header().tick + (f.since_snapshot_q16() >> 16);
            (tick, f.rate().per_second().max(1))
        })
    };
    let missing = || PresentError::Capture("missing frame after seek".into());
    let start = spec.play_from_tick.filter(|&start| start < spec.tick);
    if let Some(start) = start {
        let (_, rate_hz) = position(presenter, at).ok_or_else(missing)?;
        let tick_span_ns = 1_000_000_000_u64.div_ceil(u64::from(rate_hz));
        let frames = match spec.scene {
            CaptureScene::Playback { frames_per_tick } => u64::from(frames_per_tick.max(1)),
            _ => 1,
        };
        let max_steps = spec.tick.saturating_sub(start).saturating_add(8);
        for step_index in 0..u64::from(max_steps) * frames {
            let current = position(presenter, at).map_or(start, |(tick, _)| tick);
            if current >= spec.tick {
                break;
            }
            let [begin, end] = [0, 1].map(|n| tick_span_ns * (step_index % frames + n) / frames);
            at = advance_ns(at, end - begin)?;
            step(presenter, at, end - begin)?;
        }
    }
    if spec.fraction_q16 > 0 {
        let (_, rate_hz) = position(presenter, at).ok_or_else(missing)?;
        let tick_span_ns = 1_000_000_000_u128 / u128::from(rate_hz);
        let advance = (u128::from(spec.fraction_q16) * 1_000_000_000)
            .div_ceil(65536 * u128::from(rate_hz))
            .min(tick_span_ns.saturating_sub(1)) as u64;
        at = advance_ns(at, advance)?;
    }
    Ok(at)
}

fn pause_playback(
    presenter: &mut Presenter,
    at: Instant,
    settle: bool,
) -> Result<Instant, PresentError> {
    presenter.input(at, Input::Transport(Control::Pause))?;
    if settle {
        advance_ns(at, 1_000_000)
    } else {
        Ok(at)
    }
}

async fn execute_capture_from_prepared(
    presenter: &mut Presenter,
    played: Played,
    target: &CaptureTarget<'_>,
    spec: &CaptureSpec,
    backend: &str,
) -> Result<FrameCapture, PresentError> {
    let Played {
        mut at,
        first_cut,
        mut sound,
    } = played;
    let format = target.format;
    let viewport = target.viewport;
    let texture = target.texture;
    let target_view = target.view;
    let mut pending_first_cut: Option<Option<FrameHeader>> = Some(first_cut);
    let mut present_once = |presenter: &mut Presenter,
                            at: Instant,
                            target_view: &wgpu::TextureView|
     -> Result<Option<FrameStats>, PresentError> {
        if let Some(cut_opt) = pending_first_cut.take() {
            match cut_opt {
                Some(cut) => presenter.present_with_cut(at, cut, target_view),
                None => Ok(None),
            }
        } else {
            presenter.present(at, target_view)
        }
    };

    let seekable = presenter.match_snapshot(at).authority.seek.is_some();
    if matches!(spec.scene, CaptureScene::Playback { .. }) && seekable {
        let mut ear = Ear::attach(presenter)?;
        present_once(presenter, at, target_view)?;
        at = play_forward(presenter, at, spec, |presenter, at, nanos| {
            present_once(presenter, at, target_view)?;
            ear.hear(presenter, nanos);
            Ok(())
        })?;
        sound = ear.finish();
        at = pause_playback(presenter, at, true)?;
        aim_camera(presenter, at, spec.camera)?;
    }
    if let CaptureScene::Duel { script, .. } = &spec.scene {
        let mut ear = Ear::attach(presenter)?;
        let mut duel = duel::Duel {
            presenter,
            draw: &mut |presenter, at| present_once(presenter, at, target_view).map(drop),
            ear: &mut ear,
            at,
            pixel: [0, 0],
        };
        duel.play(script)?;
        at = duel.at;
        sound = ear.finish();
    }

    let mut resolved_pointer_pixels = Vec::with_capacity(spec.pointer_steps.len());
    if !matches!(
        spec.scene,
        CaptureScene::Match
            | CaptureScene::Playback { .. }
            | CaptureScene::HeroDemo { .. }
            | CaptureScene::Duel { .. }
    ) {
        let initial = present_once(presenter, at, target_view)?;
        if initial.is_none() {
            return Err(PresentError::Capture(
                "initial menu present returned None".into(),
            ));
        }
        // Let Panorama menu CSS transitions (PlaySlideOut, PopupBackgroundBlur, LobbyBrowser) settle.
        at = advance_ns(at, 1_000_000_000)?;
    }
    if !spec.key_steps.is_empty() || !spec.pointer_steps.is_empty() {
        let initial = present_once(presenter, at, target_view)?;
        if initial.is_none() {
            return Err(PresentError::Capture(
                "initial layout present returned None".into(),
            ));
        }
        for (idx, step) in spec.key_steps.iter().enumerate() {
            at = advance_ns(at, STEP_GAP_NANOS)?;
            presenter.on_event(
                at,
                HostEvent::Key {
                    code: &step.code,
                    modifiers: Modifiers {
                        alt: step.alt,
                        ctrl: step.ctrl,
                        shift: step.shift,
                    },
                    down: step.down,
                    repeat: false,
                },
            )?;
            let has_more = idx + 1 < spec.key_steps.len() || !spec.pointer_steps.is_empty();
            if step.settle_ns > 0 {
                // Present once at the event timestamp so CSS transitions start at `at`.
                present_once(presenter, at, target_view)?;
                at = advance_ns(at, step.settle_ns)?;
                if has_more {
                    present_once(presenter, at, target_view)?;
                }
            } else if has_more {
                present_once(presenter, at, target_view)?;
            }
        }
        for (idx, step) in spec.pointer_steps.iter().enumerate() {
            at = advance_ns(at, STEP_GAP_NANOS)?;
            if step.alt {
                presenter.on_event(
                    at,
                    HostEvent::Key {
                        code: "AltLeft",
                        modifiers: Modifiers {
                            alt: true,
                            ctrl: false,
                            shift: step.shift,
                        },
                        down: true,
                        repeat: false,
                    },
                )?;
            }
            let lost = match step.gesture {
                PointerGesture::Lost => Some(HostEvent::PointerLost {
                    source: Pointer::Mouse,
                }),
                PointerGesture::FocusLost => Some(HostEvent::FocusLost),
                _ => None,
            };
            if let Some(lost) = lost {
                presenter.on_event(at, lost)?;
                resolved_pointer_pixels.push(None);
            } else {
                let pixel = if let Some(px) = step.pixel {
                    px
                } else {
                    let ui = presenter.active_ui().ok_or_else(|| {
                        PresentError::Capture("UI not mounted for panel pointer step".into())
                    })?;
                    resolve_panel_point(ui, &step.panel_path, step.offset_pct)?
                };
                let gesture = match step.gesture {
                    PointerGesture::Move => Gesture::Move,
                    PointerGesture::Down => Gesture::Down,
                    PointerGesture::Up => Gesture::Up,
                    PointerGesture::Context => Gesture::Context(AllyClick::Follow),
                    PointerGesture::Lost | PointerGesture::FocusLost => unreachable!(),
                };
                presenter.on_pointer(at, Pointer::Mouse, gesture, pixel, step.shift)?;
                resolved_pointer_pixels.push(Some(pixel));
            }
            if step.alt {
                presenter.on_event(
                    at,
                    HostEvent::Key {
                        code: "AltLeft",
                        modifiers: Modifiers {
                            alt: false,
                            ctrl: false,
                            shift: step.shift,
                        },
                        down: false,
                        repeat: false,
                    },
                )?;
            }
            let has_more = idx + 1 < spec.pointer_steps.len();
            if step.settle_ns > 0 {
                // Present once at the event timestamp so state-driven transitions start at `at`.
                present_once(presenter, at, target_view)?;
                at = advance_ns(at, step.settle_ns)?;
                if has_more {
                    present_once(presenter, at, target_view)?;
                }
            } else if has_more
                && matches!(
                    step.gesture,
                    PointerGesture::Down | PointerGesture::Up | PointerGesture::Context
                )
            {
                present_once(presenter, at, target_view)?;
            }
        }
    }

    let final_stats = present_once(presenter, at, target_view)?;
    if final_stats.is_none() {
        return Err(PresentError::Capture("final present returned None".into()));
    }
    let snap = presenter.snapshot(texture).await?;
    let last = presenter
        .last_capture_meta()
        .cloned()
        .ok_or_else(|| PresentError::Capture("missing last capture metadata".into()))?;
    let drawn_visible_slots: BTreeSet<u32> = snap
        .draws
        .iter()
        .filter(|d| !d.shadow)
        .flat_map(|d| d.visible.iter().map(|v| v[0]))
        .collect();
    let match_snap = presenter.match_snapshot(at);
    let auto_attack_projectile_sources: Vec<String> = match_snap
        .frame
        .as_ref()
        .map(|f| {
            let mut kinds = BTreeSet::new();
            for proj in f.projectiles() {
                if proj.homing
                    && gemdota_engine::api::is_attack_projectile(proj.inflictor)
                    && let Some(src_id) = proj.source
                    && let Some(src) = f.unit(src_id)
                {
                    kinds.insert(format!("{:?}", src.observation().kind));
                }
            }
            kinds.into_iter().collect()
        })
        .unwrap_or_default();
    let active_corpses = presenter.client().cast().active_corpse_count();
    let terrain = presenter.client().terrain();
    let corpse_ground_q16: Vec<[i32; 3]> = presenter
        .client()
        .cast()
        .corpse_positions()
        .map(|at| [at.x.raw, at.y.raw, terrain.height_at(at).raw])
        .collect();
    let around = surroundings(presenter);
    let paints = presenter.paints();
    let mut world = match presenter.world_view(at) {
        Some(view) => snapshot_world(
            &view,
            |unit| {
                let sample = match_snap.frame.as_ref()?.unit(unit.id)?;
                let slot = presenter.drawn_instance_slot(sample.key());
                Some(Standing {
                    drawn: slot.is_some_and(|slot| drawn_visible_slots.contains(&slot)),
                    ground: sample.ground(terrain),
                    lift: sample.lift(),
                    scale: presenter
                        .client()
                        .cast()
                        .drawn_scale(unit.id)
                        .unwrap_or(0.0),
                    sequence: presenter.client().cast().sequence(unit.id),
                    sequence_rate_bp: sequence_rate_bp(presenter, unit),
                    gesture: presenter.client().cast().gesture(unit.id),
                    turn: turn_of(presenter, &sample),
                    poses: presenter.client().cast().poses(unit.id).collect(),
                    form: drawn_form(presenter, unit),
                    paint: paints.get(&sample.key()).map(|&effect| effect.to_owned()),
                })
            },
            auto_attack_projectile_sources,
            active_corpses,
            corpse_ground_q16,
            around,
        ),
        None if !spec.scene.has_world() => WorldSnapshot {
            tick: 0,
            viewer: None,
            units: Vec::new(),
            auto_attack_projectile_sources: Vec::new(),
            active_corpses,
            corpse_ground_q16,
            corpse_scale_q16: Vec::new(),
            felled_trees: 0,
            planted_trees: Vec::new(),
        },
        None => {
            return Err(PresentError::Capture(
                "missing world view for capture".into(),
            ));
        }
    };
    let scales = presenter.client().cast().corpse_scales();
    let scales = scales.map(|scale| (scale * 65536.0).round() as i32);
    world.corpse_scale_q16 = scales.collect();
    let mut ui_snapshot = presenter
        .active_ui()
        .map(|ui| {
            snapshot_ui(
                ui,
                presenter.active_texture_links(),
                presenter.active_image_paths(),
            )
        })
        .unwrap_or_else(empty_ui_snapshot);
    ui_snapshot.world_overlay_quad_count = presenter.world_overlay_quad_count();
    ui_snapshot.world_plates = presenter
        .client()
        .world_overlay()
        .bars()
        .map(snapshot_world_plates)
        .unwrap_or_default();
    ui_snapshot.floaters = snapshot_floaters(presenter.client());
    ui_snapshot.clamped_frames = presenter.clamped_frames();
    ui_snapshot.complex_clips = presenter.complex_clips();
    ui_snapshot.complex_clip_fallbacks = presenter.complex_clip_fallbacks();
    ui_snapshot.offscreen_blur = last.offscreen_blur;
    ui_snapshot.offscreen_scene_panel = last.offscreen_scene_panel;
    ui_snapshot.offscreen_particle_scene_rows = last.offscreen_particle_scene_rows;
    if let Some((stats, overflows)) = presenter.active_glyph_atlas_stats() {
        ui_snapshot.glyph_atlas_side = stats.side;
        ui_snapshot.glyph_atlas_used_rows = stats.used_rows;
        ui_snapshot.glyph_atlas_glyph_count = stats.glyph_count;
        ui_snapshot.glyph_atlas_overflows = overflows;
    }
    let mut blur_regions = last.blur_regions;
    let mut scene_panel_regions = last.scene_panel_regions;
    for region in &mut scene_panel_regions {
        let mut bodies = presenter.client().portrait_animators();
        let body = bodies.find(|body| body.instance_key.slot == region.panel_slot);
        region.activities = body.map_or_else(Vec::new, played_activities);
    }
    let ui_layers: Vec<&gemdota_ui::Ui> = presenter
        .base_ui()
        .into_iter()
        .chain(presenter.active_ui())
        .collect();
    if !ui_layers.is_empty() {
        let mut blur_idx = 0usize;
        for &ui in &ui_layers {
            let list = ui.draw_list();
            for layer in list.blur_layers() {
                if let Some(region) = blur_regions.get_mut(blur_idx)
                    && let Ok(panel) = ui.panel(layer.panel)
                    && let Some(name) = panel.name.as_deref()
                {
                    region.panel_id = name.to_owned();
                }
                blur_idx += 1;
            }
        }
        for sp in &mut scene_panel_regions {
            for &ui in &ui_layers {
                if let Some(panel) = ui.panels().iter().find(|p| p.id.slot() == sp.panel_slot)
                    && let Some(name) = panel.name.as_deref()
                {
                    sp.panel_id = name.to_owned();
                    break;
                }
            }
        }
    }
    ui_snapshot.blur_regions = blur_regions;
    ui_snapshot.scene_panel_regions = scene_panel_regions;
    let actual_perspective =
        CapturePerspective::from_engine(presenter.match_snapshot(at).viewpoint.perspective);

    let depth_blake3 = Some(hash_depth(&snap.depth));
    let mut gpu = snapshot_gpu(&snap, last.frame_stats);
    gpu.active_selection_effects = presenter.active_selection_effect_count();
    gpu.active_projectile_effects = presenter.active_projectile_effect_count();
    gpu.refused_poses = presenter.refused_poses().len();
    let rgba8 = normalize_rgba8(snap.color, format);
    let rgba_blake3 = blake3::hash(&rgba8).to_hex().to_string();

    Ok(FrameCapture {
        frame_digest_blake3: last.frame_digest_blake3,
        meta: CaptureMeta {
            id: spec.id.clone(),
            backend: backend.to_owned(),
            deterministic_render: cfg!(feature = "deterministic-render"),
            tick: last.tick,
            fraction_q16: last.fraction_q16,
            game_micros: last.game_micros,
            capture_at_ns: at.nanos(),
            perspective: actual_perspective,
            viewport,
            resolved_pointer_pixels,
        },
        camera: last.camera,
        view: last.view,
        world,
        ui: ui_snapshot,
        gpu,
        effects: presenter.effect_snapshots(),
        sound,
        image: ImageMeta {
            width: viewport[0],
            height: viewport[1],
            rgba_blake3,
            depth_blake3,
        },
        rgba8,
    })
}

impl Presenter {
    /// Every effect that has started by the last frame, and what it drew there.
    #[must_use]
    pub fn effect_snapshots(&self) -> Vec<EffectSnapshot> {
        let Some(scene) = &self.scene else {
            return Vec::new();
        };
        let now = self
            .last_capture
            .as_ref()
            .map_or(0, |last| last.game_micros);
        self.client
            .live_effects()
            .filter(|effect| effect.start.at.micros() <= now)
            .map(|effect| snapshot_effect(effect, scene))
            .collect()
    }

    /// World positions of every resident particle model drawn on the last frame whose root effect
    /// path ends with `root_suffix`, paired with its drawing system path.
    #[must_use]
    pub fn drawn_particle_model_positions(&self, root_suffix: &str) -> Vec<(String, [f32; 3])> {
        let Some(scene) = &self.scene else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for effect in self.client.live_effects() {
            if !effect.tree.definition.path.ends_with(root_suffix) {
                continue;
            }
            let mut systems = Vec::new();
            name_systems(&effect.tree.definition, &mut systems);
            let id = effect.start.id;
            for drawn in &scene.drawn_models {
                if drawn.live.key.effect == id && scene.particle_models.contains_key(&drawn.key) {
                    let sys = systems
                        .get(drawn.live.key.system as usize)
                        .cloned()
                        .unwrap_or_default();
                    out.push((sys, drawn.live.position));
                }
            }
        }
        out
    }

    /// For every resident particle model drawn on the last frame whose root effect path ends with
    /// `root_suffix`, returns `(system_path, peak_height_above_origin, is_animated)` computed from
    /// its skinned vertices and live particle transform.
    #[must_use]
    pub fn drawn_particle_model_peaks(&self, root_suffix: &str) -> Vec<(String, f32, bool)> {
        let Some(scene) = &self.scene else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for effect in self.client.live_effects() {
            if !effect.tree.definition.path.ends_with(root_suffix) {
                continue;
            }
            let mut systems = Vec::new();
            name_systems(&effect.tree.definition, &mut systems);
            let id = effect.start.id;
            for drawn in &scene.drawn_models {
                if drawn.live.key.effect != id {
                    continue;
                }
                let Some(pool) = scene.particle_models.get(&drawn.key) else {
                    continue;
                };
                let Some(model) = self.client.model(drawn.key.link) else {
                    continue;
                };
                let sys = systems
                    .get(drawn.live.key.system as usize)
                    .cloned()
                    .unwrap_or_default();
                let animated = drawn.pose.as_ref().is_some_and(|pose| !pose.is_empty());
                let pose = drawn.pose.as_deref().unwrap_or(&[]);
                let mut base = drawn.live.position;
                if drawn.live.center_offset {
                    let scaled = pool.center.map(|c| c * drawn.live.scale);
                    let shift = crate::rotate_by_quat(drawn.live.rotation, scaled);
                    for axis in 0..3 {
                        base[axis] -= shift[axis];
                    }
                }
                let mut max_z = f32::NEG_INFINITY;
                for mesh in &model.meshes {
                    for buf in &mesh.buffers {
                        for idx in 0..buf.positions.len() {
                            let Some(raw_pos) = buf.positions.get(idx) else {
                                continue;
                            };
                            let p = raw_pos.map(|v| v as f32 / 65536.0);
                            let local = if let Some(w) = buf.skin.get(idx)
                                && !pose.is_empty()
                            {
                                let mut acc = [0.0_f32; 3];
                                let mut add = |weights: &gemdota_assets::model::Weights| {
                                    for lane in 0..4 {
                                        let weight = f32::from(weights.weights[lane]) / 32768.0;
                                        if weight == 0.0 {
                                            continue;
                                        }
                                        let joint = usize::from(weights.joints[lane]);
                                        let Some(bone) = pose.get(joint) else {
                                            continue;
                                        };
                                        for (row, dst) in bone.0.iter().zip(&mut acc) {
                                            let m = row.map(|v| v as f32 / 65536.0);
                                            *dst += weight
                                                * (m[0] * p[0] + m[1] * p[1] + m[2] * p[2] + m[3]);
                                        }
                                    }
                                };
                                add(w);
                                if let Some(sec) = buf.secondary.get(idx) {
                                    add(sec);
                                }
                                acc
                            } else {
                                p
                            };
                            let scaled = local.map(|v| v * drawn.live.scale);
                            let rotated = crate::rotate_by_quat(drawn.live.rotation, scaled);
                            let world_z = base[2] + rotated[2];
                            if world_z > max_z {
                                max_z = world_z;
                            }
                        }
                    }
                }
                let height = if max_z.is_finite() {
                    max_z - drawn.live.position[2]
                } else {
                    0.0
                };
                out.push((sys, height, animated));
            }
        }
        out
    }
}

fn snapshot_effect(effect: &LiveEffect, scene: &GpuScene) -> EffectSnapshot {
    let mut systems = Vec::new();
    name_systems(&effect.tree.definition, &mut systems);
    let name = |system: u32| systems.get(system as usize).cloned().unwrap_or_default();
    let id = effect.start.id;
    let sprites = scene.live_particles.sprites().iter();
    let sprites = sprites.filter(|sprite| sprite.effect == id);
    let mut draws: Vec<(u32, EffectDraw)> = sprites
        .map(|sprite| {
            let draw = EffectDraw {
                system: name(sprite.system),
                primitive: match sprite.draw.look.shape {
                    SpriteShape::Card | SpriteShape::Decal(_) => EffectPrimitive::Sprites,
                    SpriteShape::Trail(_) => EffectPrimitive::Trails,
                    SpriteShape::Rope(_) => EffectPrimitive::Ropes,
                },
                blend: Some(format!("{:?}", sprite.draw.blend)),
                bloom_only: sprite.draw.look.bloom_only,
                count: sprite.draw.count,
            };
            (sprite.system, draw)
        })
        .collect();
    let models = scene.drawn_models.iter();
    let models = models.filter(|drawn| scene.particle_models.contains_key(&drawn.key));
    let models: Vec<_> = models
        .map(|drawn| drawn.live.key)
        .filter(|key| key.effect == id)
        .collect();
    draws.extend(models.chunk_by(|a, b| a.system == b.system).map(|models| {
        let system = models[0].system;
        let draw = EffectDraw {
            system: name(system),
            primitive: EffectPrimitive::Models,
            blend: None,
            bloom_only: false,
            count: models.len() as u32,
        };
        (system, draw)
    }));
    for blob in scene
        .live_particles
        .blobs()
        .iter()
        .filter(|blob| blob.effect == id)
    {
        if effect
            .tree
            .blob_materials
            .iter()
            .any(|(slot, _)| *slot == blob.material)
        {
            let key = (blob.effect, blob.system, blob.renderer);
            if scene.blob_models.contains_key(&key) {
                draws.push((
                    blob.system,
                    EffectDraw {
                        system: name(blob.system),
                        primitive: EffectPrimitive::Models,
                        blend: None,
                        bloom_only: false,
                        count: blob.points.len() as u32,
                    },
                ));
            }
        }
    }
    draws.sort_by_key(|(system, _)| *system);
    EffectSnapshot {
        root: name(0),
        started_micros: effect.start.at.micros(),
        lasts: effect.lasts(),
        points: effect.missile_points(),
        draws: draws.into_iter().map(|(_, draw)| draw).collect(),
    }
}

/// The paths of a tree's systems, each before its children.
fn name_systems(system: &ParticleSystemDefinition, names: &mut Vec<String>) {
    names.push(system.path.to_string());
    for child in &system.children {
        name_systems(&child.definition, names);
    }
}

fn resolve_panel_point(
    ui: &Ui,
    path: &[String],
    offset_pct: Option<[u8; 2]>,
) -> Result<[u32; 2], PresentError> {
    if path.is_empty() {
        return Err(PresentError::Capture(
            "pointer step needs either pixel or non-empty panel_path".into(),
        ));
    }
    let mut cur = ui.root();
    for seg in path {
        if let Some(kind) = seg.strip_prefix("@first:") {
            let desc = ui
                .descendants(cur)
                .map_err(|e| PresentError::Capture(format!("descendants of {path:?}: {e}")))?;
            cur = desc
                .iter()
                .find(|p| p.geometry.visible && p.kind == kind)
                .map(|p| p.id)
                .ok_or_else(|| {
                    PresentError::Capture(format!("no visible {kind:?} descendant in {path:?}"))
                })?;
        } else {
            cur = ui.resolve(cur, seg).map_err(|e| {
                PresentError::Capture(format!("resolve panel {path:?} at {seg:?}: {e}"))
            })?;
        }
    }
    let bounds = ui
        .panel(cur)
        .map_err(|e| PresentError::Capture(format!("panel {path:?}: {e}")))?
        .geometry
        .bounds();
    let phys = ui.viewport().physical(bounds);
    let [px_pct, py_pct] = offset_pct.unwrap_or([50, 50]);
    let cx = (i64::from(phys[0].raw())
        + i64::from(phys[2].raw()) * i64::from(px_pct.min(100)) / 100)
        / 64;
    let cy = (i64::from(phys[1].raw())
        + i64::from(phys[3].raw()) * i64::from(py_pct.min(100)) / 100)
        / 64;
    Ok([cx.max(0) as u32, cy.max(0) as u32])
}

fn normalize_rgba8(mut bytes: Vec<u8>, format: wgpu::TextureFormat) -> Vec<u8> {
    if matches!(
        format,
        wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
    ) {
        for px in bytes.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
    }
    bytes
}

fn hash_depth(depth: &[u32]) -> String {
    let mut hasher = blake3::Hasher::new();
    for &bits in depth {
        hasher.update(&bits.to_le_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

/// How a unit is drawn on the captured frame.
#[derive(Clone, Default)]
struct Standing<'a> {
    drawn: bool,
    ground: Fixed,
    lift: Fixed,
    scale: f32,
    sequence: Option<&'a str>,
    sequence_rate_bp: Option<u32>,
    gesture: Option<&'a str>,
    turn: Option<[i32; 4]>,
    poses: BTreeMap<String, i32>,
    form: Option<String>,
    paint: Option<String>,
}

fn sequence_rate_bp(presenter: &Presenter, unit: &UnitView) -> Option<u32> {
    let rate = presenter.client().cast().sequence_rate(unit.id)?;
    let rate = u64::from(rate.clip) * 10_000 / u64::from(rate.game.get());
    u32::try_from(rate).ok()
}

fn turn_of(presenter: &Presenter, unit: &UnitSample<'_>) -> Option<[i32; 4]> {
    let turn = presenter.client().cast().turn(unit)?.to_array();
    Some(turn.map(|part| (part * 65536.0).round() as i32))
}

fn drawn_form(presenter: &Presenter, unit: &UnitView) -> Option<String> {
    let drawn = presenter.client().cast().drawn_form(unit.id)?;
    let app = presenter.client().session().app();
    let known = app.assets()?.match_descriptor(app.pack()?)?;
    let form = known.forms.iter().find(|form| form.appearance == drawn)?;
    let side = form.side.map(|side| format!("/{side:?}"));
    let side = side.unwrap_or_default();
    Some(format!("{}/{}{side}", form.name, form.level))
}

/// What a frame has of the world besides its units.
#[derive(Default)]
struct Surroundings {
    felled_trees: usize,
    planted_trees: Vec<[i32; 3]>,
}

fn surroundings(presenter: &Presenter) -> Surroundings {
    let forest = presenter.shown_forest().cloned().unwrap_or_default();
    let whole = |place: [i32; 3]| place.map(|axis| axis >> 16);
    let planted = forest.planted.iter().map(|tree| whole(tree.origin_q16));
    Surroundings {
        felled_trees: forest.felled.len(),
        planted_trees: planted.collect(),
    }
}

fn snapshot_world<'a>(
    view: &WorldView,
    standing: impl Fn(&UnitView) -> Option<Standing<'a>>,
    auto_attack_projectile_sources: Vec<String>,
    active_corpses: usize,
    corpse_ground_q16: Vec<[i32; 3]>,
    around: Surroundings,
) -> WorldSnapshot {
    let mut player_gold: BTreeMap<SlotId, Option<i32>> = BTreeMap::new();
    for p in &view.players {
        player_gold.insert(p.slot, p.gold());
    }
    let mut sorted_units: Vec<&UnitView> = view.units.iter().collect();
    sorted_units.sort_by_key(|u| (u.id.index(), u.id.generation()));
    let units = sorted_units
        .into_iter()
        .map(|u| {
            let gold = u
                .owner
                .and_then(|slot| player_gold.get(&slot).copied().flatten());
            let abilities = u
                .abilities
                .iter()
                .map(|a| AbilitySnapshot {
                    id: a.id.0,
                    key: dotaoss_core::ability_def(a.id).map(|d| d.key.to_owned()),
                    level: a.level,
                    cooldown_left: a.cooldown_left().count(),
                    visible: true,
                    passive: a.passive,
                })
                .collect();
            let mut items = Vec::new();
            for (slot, item) in u.items.iter().enumerate() {
                if let Some(it) = item {
                    items.push(ItemSnapshot {
                        slot: slot as u8,
                        id: it.id.0,
                        key: dotaoss_core::item_def(it.id).map(|d| d.key.to_owned()),
                        charges: it.charges,
                        cooldown_left: it.cooldown_left().count(),
                    });
                }
            }
            if let Some(tp) = &u.town_portal {
                items.push(ItemSnapshot {
                    slot: 9,
                    id: tp.id.0,
                    key: dotaoss_core::item_def(tp.id).map(|d| d.key.to_owned()),
                    charges: tp.charges,
                    cooldown_left: tp.cooldown_left().count(),
                });
            }
            if let Some(neutral) = &u.neutral
                && let Some(artifact) = neutral.artifact
            {
                items.push(ItemSnapshot {
                    slot: 10,
                    id: artifact.0,
                    key: dotaoss_core::item_def(artifact).map(|d| d.key.to_owned()),
                    charges: None,
                    cooldown_left: neutral.cooldown_left().count(),
                });
            }
            let buffs = u
                .effects
                .iter()
                .map(|e| BuffSnapshot {
                    id: e.id.0,
                    key: dotaoss_core::effect_def(e.id).map(|d| d.key.to_owned()),
                    stacks: e.stacks,
                    ticks_left: e.time.map(|time| time.left.count()),
                })
                .collect();
            let Standing {
                drawn,
                ground,
                lift,
                scale,
                sequence,
                sequence_rate_bp,
                gesture,
                turn,
                poses,
                form,
                paint,
            } = standing(u).unwrap_or_default();
            UnitSnapshot {
                id: u.id.index(),
                generation: u.id.generation(),
                kind: format!("{:?}", u.kind),
                template: u.template.and_then(|t| t.key()).map(str::to_owned),
                team: format!("{:?}", u.team),
                pos_q16: [u.pos.x.raw, u.pos.y.raw],
                hp: u.hp,
                max_hp: u.max_hp,
                mana: u.mana,
                max_mana: u.max_mana,
                level: u.level,
                gold,
                abilities,
                items,
                buffs,
                drawn,
                ground_q16: ground.raw,
                lift_q16: lift.raw,
                scale_q16: (scale * 65536.0).round() as i32,
                sequence: sequence.map(str::to_owned),
                sequence_rate_bp,
                gesture: gesture.map(str::to_owned),
                turn_q16: turn,
                poses_q16: poses,
                form,
                paint,
            }
        })
        .collect();
    WorldSnapshot {
        tick: view.tick.index(),
        viewer: view.viewer.map(|t| format!("{t:?}")),
        units,
        auto_attack_projectile_sources,
        active_corpses,
        corpse_ground_q16,
        corpse_scale_q16: Vec::new(),
        felled_trees: around.felled_trees,
        planted_trees: around.planted_trees,
    }
}

fn snapshot_floaters(client: &gemdota_client::Client) -> Vec<FloaterSnapshot> {
    let Some(bars) = client.world_overlay().bars() else {
        return Vec::new();
    };
    let viewport = bars.ui().viewport();
    let shown = client.floaters().shown().iter().zip(bars.shown_floaters());
    shown
        .map(|(floater, label)| FloaterSnapshot {
            kind: format!("{:?}", floater.kind).to_lowercase(),
            text: label.text.as_deref().unwrap_or_default().to_owned(),
            critical: floater.critical,
            scale_q16: floater.scale.raw(),
            opacity_q16: floater.opacity.raw(),
            bounds_q6: viewport.physical(label.geometry.bounds()).map(|p| p.raw()),
        })
        .collect()
}

fn snapshot_world_plates(bars: &WorldBars) -> Vec<WorldPlateSnapshot> {
    let viewport = bars.ui().viewport();
    bars.shown_plates()
        .map(|plate| WorldPlateSnapshot {
            class: plate.kind.class().to_owned(),
            name: plate.name.map(str::to_owned),
            hp_bar_q6: viewport
                .physical(plate.hp_bar.geometry.bounds())
                .map(|p| p.raw()),
            frame_q6: viewport
                .physical(plate.frame.geometry.bounds())
                .map(|p| p.raw()),
        })
        .collect()
}

fn empty_ui_snapshot() -> UiSnapshot {
    UiSnapshot {
        quad_count: 0,
        world_overlay_quad_count: 0,
        world_plates: Vec::new(),
        floaters: Vec::new(),
        text_count: 0,
        clip_count: 0,
        draw_list_blake3: blake3::hash(&[]).to_hex().to_string(),
        clamped_frames: 0,
        complex_clips: 0,
        complex_clip_fallbacks: 0,
        offscreen_blur: false,
        offscreen_scene_panel: false,
        offscreen_particle_scene_rows: 0,
        glyph_atlas_side: 0,
        glyph_atlas_used_rows: 0,
        glyph_atlas_glyph_count: 0,
        glyph_atlas_overflows: 0,
        blur_regions: Vec::new(),
        scene_panel_regions: Vec::new(),
        panels: Vec::new(),
        active_tooltip: None,
    }
}

fn snapshot_ui(
    ui: &Ui,
    texture_links: &[gemdota_assets::Link<gemdota_assets::Texture>],
    image_paths: &[String],
) -> UiSnapshot {
    let list = ui.draw_list();
    let draw_list_blake3 =
        gemdota_client::hud::hash_draw_list(&list, texture_links, image_paths).to_hex();

    let mut image_quad_sizes: BTreeMap<u32, [i32; 2]> = BTreeMap::new();
    let mut image_quad_uvs: BTreeMap<u32, [u32; 4]> = BTreeMap::new();
    let mut gradient_panels: BTreeSet<u32> = BTreeSet::new();
    let mut panel_quad_counts: BTreeMap<u32, u32> = BTreeMap::new();
    for q in list.quads() {
        let slot = q.panel.slot();
        *panel_quad_counts.entry(slot).or_insert(0) += 1;
        if matches!(q.source, DrawSource::Image(_)) && !q.silhouette {
            let w = (q.corners[1][0] - q.corners[0][0]).abs();
            let h = (q.corners[2][1] - q.corners[1][1]).abs();
            // Later quads for the same panel are foreground `panel.image` (emitted after CSS
            // `background-image`), matching the precedence of `image_dimensions` and `image_fit`.
            image_quad_sizes.insert(slot, [w, h]);
            image_quad_uvs.insert(slot, q.uv_q16);
        }
        if matches!(q.source, DrawSource::Gradient(_)) && q.gradient.is_some() {
            gradient_panels.insert(slot);
        }
    }
    for q in list.blur_layers().iter().flat_map(|l| l.quads.iter()) {
        let slot = q.panel.slot();
        if matches!(q.source, DrawSource::Image(_)) && !q.silhouette {
            let w = (q.corners[1][0] - q.corners[0][0]).abs();
            let h = (q.corners[2][1] - q.corners[1][1]).abs();
            image_quad_sizes.insert(slot, [w, h]);
            image_quad_uvs.insert(slot, q.uv_q16);
        }
    }
    let mut panel_clip_radii: BTreeMap<u32, [i32; 4]> = BTreeMap::new();
    for clip in list.clips() {
        panel_clip_radii
            .entry(clip.panel.slot())
            .or_insert(clip.radii);
    }

    fn panel_image_fit(panel: &gemdota_ui::Panel) -> Option<&'static str> {
        if panel.image.is_some() {
            return match gemdota_ui::ImageScaling::parse(panel.attr("scaling"), &panel.kind) {
                gemdota_ui::ImageScaling::Stretch => None,
                gemdota_ui::ImageScaling::Contain => Some("contain"),
                gemdota_ui::ImageScaling::Cover => Some("cover"),
                gemdota_ui::ImageScaling::FitX => Some("fit-x"),
                gemdota_ui::ImageScaling::FitY => Some("fit-y"),
                gemdota_ui::ImageScaling::None => Some("none"),
            };
        }
        if panel
            .style
            .property("background-image")
            .and_then(extract_css_url)
            .is_some()
        {
            return match panel.style.background_size {
                gemdota_ui::BackgroundSize::Cover => Some("cover"),
                gemdota_ui::BackgroundSize::Contain => Some("contain"),
                _ => None,
            };
        }
        None
    }

    fn snapshot_label(panel: &gemdota_ui::Panel) -> Option<&str> {
        if let Some(name) = panel.name.as_deref() {
            Some(name)
        } else if panel.classes.iter().any(|c| c == "ScoreboardGold") {
            Some("ScoreboardGold")
        } else if panel
            .classes
            .iter()
            .any(|c| c == "PopupBackgroundBlur" || c == "HighResTopBar")
        {
            Some(panel.kind.as_str())
        } else if panel_image_fit(panel).is_some() {
            Some(panel.classes.first().map(String::as_str).unwrap_or(""))
        } else if panel.classes.iter().any(|c| {
            matches!(
                c.as_str(),
                "InnateIcon"
                    | "Connector"
                    | "ShopItemRowContainer"
                    | "TickBox"
                    | "RadioBox"
                    | "HorizontalRule"
            )
        }) || panel.kind == "DOTAHotkey"
            || (panel.kind == "Label"
                && panel.text.as_deref().is_some_and(|t| !t.trim().is_empty()))
        {
            Some("")
        } else {
            None
        }
    }

    let vp = ui.viewport();
    let mut panels = Vec::new();
    for panel in ui.panels() {
        if !panel.geometry.visible {
            continue;
        }
        let Some(name) = snapshot_label(panel) else {
            continue;
        };
        let rect_q6 = vp.physical(panel.geometry.bounds()).map(|p| p.raw());
        let clip_q6 = vp.physical(panel.geometry.clip).map(|p| p.raw());
        let image_dimensions = panel
            .image
            .as_ref()
            .and_then(|img| {
                img.dimensions().or_else(|| match img.source() {
                    ImageSource::Stock(p) => ui.image_dimensions(p),
                    ImageSource::Texture(_) | ImageSource::Live(_) => None,
                })
            })
            .or_else(|| {
                panel
                    .style
                    .property("background-image")
                    .and_then(extract_css_url)
                    .and_then(|p| ui.image_dimensions(p))
            });
        let slot = panel.id.slot();
        let mut parent_slot = None;
        let mut ancestor = panel.parent;
        while let Some(pid) = ancestor {
            if let Ok(ap) = ui.panel(pid) {
                if ap.geometry.visible && snapshot_label(ap).is_some() {
                    parent_slot = Some(ap.id.slot());
                    break;
                }
                ancestor = ap.parent;
            } else {
                break;
            }
        }
        let image_fit = panel_image_fit(panel).map(str::to_owned);
        panels.push(PanelSnapshot {
            slot,
            parent_slot,
            id: name.to_owned(),
            kind: panel.kind.clone(),
            classes: panel.classes.clone(),
            rect_q6,
            clip_q6,
            image_dimensions,
            image_quad_size_q6: image_quad_sizes.get(&slot).copied(),
            image_uv_q16: image_quad_uvs.get(&slot).copied(),
            image_fit,
            has_opacity_mask: panel.style.opacity_mask.is_some(),
            has_gradient_quad: gradient_panels.contains(&slot),
            has_image: panel.image.is_some(),
            minimap_marker_count: panel.map.as_ref().map_or(0, |m| m.markers.len()),
            minimap_markers_norm_q16: panel
                .map
                .as_ref()
                .map(|m| {
                    m.markers
                        .iter()
                        .map(|marker| [marker.center[0].raw(), marker.center[1].raw()])
                        .collect()
                })
                .unwrap_or_default(),
            minimap_has_frustum: panel.map.as_ref().is_some_and(|m| m.frustum.is_some()),
            minimap_ping_count: panel.map.as_ref().map_or(0, |m| m.pings.len()),
            text: panel.text.clone(),
            visible: panel.geometry.visible,
            hovered: panel.state.hovered,
            active: panel.state.active,
            selected: panel.state.selected,
            opacity_q16: panel.geometry.opacity.raw(),
            clip_radii_q6: panel_clip_radii.get(&slot).copied().unwrap_or([0; 4]),
            quad_count: panel_quad_counts.get(&slot).copied().unwrap_or(0),
        });
    }

    let active_tooltip = snapshot_tooltip(ui, &list);
    UiSnapshot {
        quad_count: list.quads().len(),
        world_overlay_quad_count: 0,
        world_plates: Vec::new(),
        floaters: Vec::new(),
        text_count: list.text().len(),
        clip_count: list.clips().len(),
        draw_list_blake3,
        clamped_frames: 0,
        complex_clips: 0,
        complex_clip_fallbacks: 0,
        offscreen_blur: false,
        offscreen_scene_panel: false,
        offscreen_particle_scene_rows: 0,
        glyph_atlas_side: 0,
        glyph_atlas_used_rows: 0,
        glyph_atlas_glyph_count: 0,
        glyph_atlas_overflows: 0,
        blur_regions: Vec::new(),
        scene_panel_regions: Vec::new(),
        panels,
        active_tooltip,
    }
}

fn snapshot_tooltip(ui: &Ui, list: &DrawList) -> Option<TooltipSnapshot> {
    let (window, target, _arrow, side) = ui.tooltip_anchor()?;
    let panel = ui.panel(window).ok()?;
    if !panel.geometry.visible {
        return None;
    }
    let descendants = ui.descendants(window).ok()?;
    let mut ids: BTreeSet<PanelId> = descendants.iter().map(|p| p.id).collect();
    ids.insert(window);
    let quad_count = list
        .quads()
        .iter()
        .filter(|q| ids.contains(&q.panel))
        .count();
    let mut body_texts = Vec::new();
    let mut title = None;
    for child in descendants {
        if !child.geometry.visible {
            continue;
        }
        let Some(raw) = child.text.as_deref() else {
            continue;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if title.is_none()
            && matches!(
                child.name.as_deref(),
                Some("AbilityName" | "BuffName" | "Title" | "Header")
            )
        {
            title = Some(trimmed.to_owned());
        }
        body_texts.push(trimmed.to_owned());
    }
    if title.is_none() {
        title = body_texts.first().cloned();
    }
    let rect_q6 = ui
        .viewport()
        .physical(panel.geometry.bounds())
        .map(|p| p.raw());
    let rect_px = [
        rect_q6[0].div_euclid(64),
        rect_q6[1].div_euclid(64),
        (rect_q6[2] + 63).div_euclid(64),
        (rect_q6[3] + 63).div_euclid(64),
    ];
    let target_panel_id = ui.panel(target).ok().and_then(|p| p.name.clone());
    let anchor_side = match side {
        Edge::Left => "Left",
        Edge::Right => "Right",
        Edge::Above => "Above",
        Edge::Below => "Below",
        Edge::Over => "Over",
    }
    .to_owned();
    Some(TooltipSnapshot {
        panel_id: panel.name.clone().unwrap_or_else(|| panel.kind.clone()),
        kind: panel.kind.clone(),
        target_panel_id,
        anchor_side,
        rect_q6,
        rect_px,
        opacity_q16: panel.geometry.opacity.raw(),
        quad_count,
        title,
        body_texts,
    })
}

fn extract_css_url(value: &str) -> Option<&str> {
    let path = value
        .strip_prefix("url(")?
        .split_once(')')?
        .0
        .trim()
        .trim_matches(['\'', '"']);
    Some(path.strip_prefix("s2r://").unwrap_or(path))
}

/// The activities the sequence of a portrait may be drawn for.
fn played_activities(portrait: &gemdota_client::PortraitAnim) -> Vec<String> {
    let graph = portrait.animator.graph();
    let playing = portrait.playing();
    let plays = |id| {
        let variants = graph.variants(id).unwrap_or_default();
        let mut sequences = variants.iter().map(|variant| variant.sequence);
        sequences.any(|sequence| playing == Some(sequence))
    };
    let played = graph.activities().filter(|&(_, id)| plays(id));
    played.map(|(name, _)| name.to_owned()).collect()
}

fn snapshot_gpu(snap: &Snapshot, frame_stats: FrameStatsSnapshot) -> GpuSnapshot {
    let mut draw_count = 0usize;
    let mut shadow_draw_count = 0usize;
    let mut visible_instances = 0usize;
    let mut shadow_visible_instances = 0usize;
    let mut visible_triangles = 0_u64;
    for draw in &snap.draws {
        if draw.visible.is_empty() {
            continue;
        }
        if draw.shadow {
            shadow_draw_count += 1;
            shadow_visible_instances += draw.visible.len();
        } else {
            draw_count += 1;
            visible_instances += draw.visible.len();
            visible_triangles = visible_triangles
                .saturating_add(u64::from(draw.index_count / 3) * draw.visible.len() as u64);
        }
    }
    let non_identity_bones = snap
        .palettes
        .iter()
        .filter(|bone| **bone != Bone::IDENTITY)
        .count();
    GpuSnapshot {
        bucket_count: snap.draws.len(),
        draw_count,
        shadow_draw_count,
        visible_instances,
        shadow_visible_instances,
        visible_triangles,
        palette_count: snap.palettes.len(),
        non_identity_bones,
        refused_poses: 0,
        particle_count: snap.particles.len(),
        active_selection_effects: 0,
        active_projectile_effects: 0,
        frame_stats,
        draws_blake3: hash_draws(&snap.draws),
        palettes_blake3: hash_palettes(&snap.palettes),
        particles_blake3: hash_particles(&snap.particles),
    }
}

fn hash_palettes(palettes: &[Bone]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(&(palettes.len() as u64).to_le_bytes());
    for bone in palettes {
        for row in bone.0 {
            for word in row {
                h.update(&word.to_le_bytes());
            }
        }
    }
    h.finalize().to_hex().to_string()
}

fn hash_particles(particles: &[([u32; 4], [i32; 4])]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(&(particles.len() as u64).to_le_bytes());
    for (id, center_radius) in particles {
        for word in id {
            h.update(&word.to_le_bytes());
        }
        for word in center_radius {
            h.update(&word.to_le_bytes());
        }
    }
    h.finalize().to_hex().to_string()
}

fn hash_draws(draws: &[Draw]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(&(draws.len() as u64).to_le_bytes());
    for draw in draws {
        h.update(&[u8::from(draw.shadow)]);
        h.update(&draw.index_count.to_le_bytes());
        h.update(&draw.first_index.to_le_bytes());
        h.update(&draw.base_vertex.to_le_bytes());
        h.update(&draw.first_instance.to_le_bytes());
        h.update(&(draw.visible.len() as u64).to_le_bytes());
        for pair in &draw.visible {
            h.update(&pair[0].to_le_bytes());
            h.update(&pair[1].to_le_bytes());
        }
    }
    h.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dotaoss_proto::MapId;
    use gemdota_assets::{AmbientProp, StaticPropInstance};
    use gemdota_client::ambient::Ambient;
    use gemdota_engine::api::Manual;
    use gemdota_feed::Match;

    /// A scene that was made without them would be taken for whole, and never get them.
    #[test]
    fn a_scene_is_another_one_with_what_moves_on_its_map() {
        let at = Manual::instant(0);
        let mut client = Client::new(Match::network(), at, [1280, 720]);
        let signed = |client: &Client| {
            SceneSignature::from_client(PageFormat::R8Unorm, Batching::Direct, client)
        };
        let bare = signed(&client);
        assert_eq!(signed(&client), bare);
        let prop = AmbientProp {
            model: Link::from_digest([7; 16]),
            skin: 0,
            mask: 1,
            sequence: 0,
            bone: 0,
            phase: 0,
            place: StaticPropInstance {
                origin_q16: [0; 3],
                rotation: [0.0, 0.0, 0.0, 1.0],
                scale: 1.0,
                radius: 100,
                tint: [1.0; 4],
            },
            by_day: true,
            by_night: true,
            in_fog: true,
        };
        client.swap_ambient(&mut Ambient::of(MapId(0), &[prop], [0, 0]));
        assert_ne!(signed(&client), bare);
    }
}
