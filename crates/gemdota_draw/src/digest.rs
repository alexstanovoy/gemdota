//! Canonical `DrawFrame`, `DrawKey`, `ResidencyKey`, and deterministic `FrameDigest`
//! (`blake3` over canonical little-endian serialization, rejecting NaN and
//! normalizing `-0.0 -> +0.0`).
use crate::{
    Bone, ClipRegion, DrawError, Environment, FaceOffset, GameTime, Gradient, Instance,
    OverlayPageId, ParticleRow, PointLightDraw, Quad, SheetRate, SpriteDraw, SpriteShape, View,
};
use gemdota_assets::{Asset, Link, Model, StaticPropInstance, Texture, TreeSpot, World};
use gemdota_gpu_types::{InstanceKey, Transform as BracketTransform};
use std::sync::Arc;

const DIGEST_DOMAIN: &[u8] = b"gemdota.draw_frame.v1";

/// Content-addressed 256-bit BLAKE3 key identifying a resident mesh, material, world,
/// texture, or UI draw list independently of GPU backend handles.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ResidencyKey(pub [u8; 32]);

impl ResidencyKey {
    pub const ZERO: Self = Self([0; 32]);

    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    #[must_use]
    pub fn from_tagged(tag: &[u8], bytes: &[u8]) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(tag);
        h.update(bytes);
        Self(*h.finalize().as_bytes())
    }

    #[must_use]
    pub fn from_link<T: Asset>(link: Link<T>) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(&[T::KIND as u8]);
        h.update(&link.digest());
        Self(*h.finalize().as_bytes())
    }

    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    #[must_use]
    pub fn to_hex(&self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }
}

/// Canonical pass ordering for `DrawKey`.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum DrawPass {
    Shadow = 0,
    Opaque = 1,
    Water = 2,
    Transparent = 3,
    Particles = 4,
    Overlay = 5,
}

/// Canonical total-order draw sort key independent of GPU backend IDs.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct DrawKey {
    pub pass: DrawPass,
    pub variant: u16,
    pub material_key: ResidencyKey,
    pub mesh_key: ResidencyKey,
    pub instance_key: InstanceKey,
    pub part: u32,
}

/// One posed entity model or attached wearable in a canonical `DrawFrame`.
#[derive(Clone, Debug, PartialEq)]
pub struct ActorDraw {
    pub draw_key: DrawKey,
    pub model: Link<Model>,
    pub skin: u16,
    /// Hero vs unit template class (determines deterministic GPU actor pool capacity).
    pub is_hero: bool,
    /// True for isolated offscreen portrait/scene-panel rigs excluded from main & shadow passes.
    pub offscreen: bool,
    pub bracket: [BracketTransform; 2],
    pub instance: Instance,
    /// Number of skeleton joints on this mesh (used to size identity spawn palette).
    pub bone_count: u16,
    /// Canonical BLAKE3 digest of this actor's deterministic GPU animation program state.
    pub anim_digest: ResidencyKey,
    /// Where speech holds the vertices of its face. Empty at rest.
    pub face: Vec<FaceOffset>,
}

/// One GPU-independent particle sprite draw span keyed by pack texture `Link<Texture>`.
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleDraw {
    pub texture: Link<Texture>,
    pub texture_key: ResidencyKey,
    /// The texture of its layer.
    pub layer: Option<Link<Texture>>,
    /// The pages are the presenter's to resolve.
    pub draw: SpriteDraw,
}

/// Complete particle frame emitted by the CPU particle stage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParticleFrame {
    pub rows: Vec<ParticleRow>,
    pub draws: Vec<ParticleDraw>,
    /// Canonical BLAKE3 digest of active GPU-evaluated live spell/projectile effects.
    pub live_effects_digest: ResidencyKey,
}

/// One blurred panel layer packed into the bounded offscreen blur atlas (`OverlayPageId::BLUR`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlurRegion {
    /// Destination pixel rectangle `[x, y, w, h]` inside `BlurPass::atlas_size`.
    pub atlas_rect: [u32; 4],
    /// Deviation of the Gaussian blur in atlas texels.
    pub sigma_texels: f32,
    /// Contiguous `[start, end)` quad slice inside `BlurPass::quads` belonging to this layer.
    pub quad_range: [u32; 2],
}

/// Per-panel layer Gaussian blur offscreen pre-pass (`blur: gaussian(σx[, σy[, passes]])`).
#[derive(Clone, Debug, PartialEq)]
pub struct BlurPass {
    pub target_page: OverlayPageId,
    pub atlas_size: [u32; 2],
    /// Source quads for every active blur layer, transformed into atlas Q26.6 coordinates.
    pub quads: Vec<Quad>,
    /// Complex ancestor clips referenced by `quads`, transformed into atlas Q26.6 coordinates.
    pub clips: Vec<ClipRegion>,
    /// Analytical CSS gradients referenced by `quads`.
    pub gradients: Vec<Gradient>,
    /// Disjoint packed regions in `target_page` to blur independently.
    pub regions: Vec<BlurRegion>,
}

/// A texture of a backdrop. The first shows `uv * scale + offset` of it where the panel has `uv`,
/// and the second one where the first has `uv`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackdropLayer {
    pub texture: Link<Texture>,
    pub texture_key: ResidencyKey,
    pub ycocg: bool,
    pub scale: [f32; 2],
    pub offset: [f32; 2],
}

/// Cooked `PortraitBackgroundTexture` and its tints, `PortraitBackgroundColor1..4` as authored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortraitBackground {
    pub layer: BackdropLayer,
    /// What the first is multiplied by.
    pub second: Option<BackdropLayer>,
    pub tints: [[f32; 3]; 4],
    /// How many times as bright as its texture and its tints it is.
    pub intensity: f32,
}

impl PortraitBackground {
    pub fn layers(&self) -> impl Iterator<Item = &BackdropLayer> {
        std::iter::once(&self.layer).chain(&self.second)
    }
}

/// Bounded offscreen 3D sub-viewport pre-pass for one `<DOTAScenePanel>` / `<DOTAPortrait>` packed into an atlas region.
#[derive(Clone, Debug, PartialEq)]
pub struct ScenePanelPass {
    pub panel_id: u32,
    pub target_page: OverlayPageId,
    /// Packed `[x, y, width, height]` region inside `SCENE_PANEL_ATLAS_SIZE`.
    pub atlas_rect: [u32; 4],
    pub actor_key: Option<InstanceKey>,
    pub model_key: Option<ResidencyKey>,
    pub scene_key: ResidencyKey,
    pub view: View,
    pub clear_color: [f32; 4],
    /// Whether the hard steps along the edges of its bodies are smoothed.
    pub smooth_edges: bool,
    /// Cooked `PortraitBackgroundTexture` tinted by `PortraitBackgroundColor1..4`, drawn behind 3D geometry.
    pub background: Option<PortraitBackground>,
    /// Isolated offscreen 3D actors staged at origin for this panel (never drawn into the main world).
    pub actors: Vec<ActorDraw>,
    /// What plays on them.
    pub effect: ParticleFrame,
    /// Optional cooked standalone map world for `<DOTAScenePanel map=...>`.
    pub world_link: Option<Link<World>>,
    pub world_key: Option<ResidencyKey>,
}

/// Bounded offscreen UI particle pre-pass for one `<DOTAParticleScenePanel>` packed into an atlas region.
#[derive(Clone, Debug, PartialEq)]
pub struct ParticleScenePass {
    pub panel_id: u32,
    pub target_page: OverlayPageId,
    /// Packed `[x, y, width, height]` region inside `SCENE_PANEL_ATLAS_SIZE`.
    pub atlas_rect: [u32; 4],
    pub scene_key: ResidencyKey,
    pub view: View,
    pub clear_color: [f32; 4],
    pub particles: ParticleFrame,
}

/// One picture of a film, four sRGB bytes a pixel.
#[derive(Clone, Debug, PartialEq)]
pub struct FilmPicture {
    pub size: [u32; 2],
    /// Which picture of which film it is.
    pub key: ResidencyKey,
    pub pixels: std::sync::Arc<[u8]>,
}

/// Bounded offscreen Panorama GPU pre-passes executed before final overlay compositing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OffscreenPasses {
    pub blur: Option<BlurPass>,
    /// Size of the atlas the scene panels are packed in. None means `SCENE_PANEL_ATLAS_SIZE`.
    pub scene_atlas_size: Option<[u32; 2]>,
    pub scene_panels: Vec<ScenePanelPass>,
    pub particle_scenes: Vec<ParticleScenePass>,
    /// What is in each slot of `OverlayPageId::FILMS`. An empty one shows nothing.
    pub films: [Option<FilmPicture>; crate::MAX_FILMS],
}

/// Complete retained Panorama overlay frame emitted by the UI stage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OverlayFrame {
    /// Canonical BLAKE3 digest of the UI `DrawList` (ops, clips, glyph keys, quads, text).
    pub draw_list_digest: ResidencyKey,
    /// Per-page content identity table (`OverlayPageId(i)` -> `page_keys[i]`).
    pub page_keys: Vec<ResidencyKey>,
    /// Full retained paint-ordered quads currently on screen.
    pub quads: Vec<Quad>,
    /// Full active complex ancestor clip table.
    pub clips: Vec<ClipRegion>,
    /// Full active analytical CSS gradient table.
    pub gradients: Vec<Gradient>,
    /// Bounded offscreen GPU pre-passes feeding reserved dynamic `OverlayPageId` slots (`1..5`).
    pub offscreen: OffscreenPasses,
}

/// What a match has changed about the trees of its map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Forest {
    /// The trees of the map that are down, ascending.
    pub felled: Vec<TreeSpot>,
    /// Those put up during the match, in the coordinates of the match.
    pub planted: Vec<StaticPropInstance>,
}

/// What of a model some of the things that move on a map by themselves are drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AmbientKind {
    pub model: Link<Model>,
    pub skin: u16,
    /// The mesh groups shown.
    pub mask: u64,
    /// How many of them the map has.
    pub count: u32,
}

/// One of what moves on a map by itself, as it is this moment.
#[derive(Clone, Debug, PartialEq)]
pub struct AmbientDraw {
    /// Its number among those of the map.
    pub prop: u32,
    pub kind: AmbientKind,
    pub instance: Instance,
    /// Shared with all that are the same way.
    pub pose: Arc<[Bone]>,
}

/// Complete, deterministic, GPU-independent CPU→GPU frame description.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawFrame {
    pub viewport: [u32; 2],
    pub game_time: GameTime,
    pub view: View,
    pub world_key: Option<ResidencyKey>,
    pub sim_offset_q16: [i32; 2],
    pub forest: Forest,
    /// Visible local deferred point lights sorted canonically by `PointLightDraw::id`.
    pub point_lights: Vec<PointLightDraw>,
    /// Sorted strictly by `ActorDraw::draw_key`.
    pub actors: Vec<ActorDraw>,
    /// Those that may be in view, in the order of the map.
    pub ambient: Vec<AmbientDraw>,
    pub fog_size: [u32; 2],
    /// Complete row-major R8 visibility grid (`fog_size[0] * fog_size[1]` bytes).
    pub fog_visibility: Vec<u8>,
    pub particles: ParticleFrame,
    /// Dedicated world-space Panorama underlay (stock overhead healthbars & marquee box),
    /// composited underneath `overlay` so `MatchHud` remains strictly incremental.
    pub world_overlay: OverlayFrame,
    pub overlay: OverlayFrame,
}

/// Canonical 256-bit BLAKE3 digest over a `DrawFrame`.
#[cfg_attr(feature = "fixture", derive(serde::Serialize, serde::Deserialize))]
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct FrameDigest(pub [u8; 32]);

impl FrameDigest {
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    #[must_use]
    pub fn to_hex(&self) -> String {
        blake3::Hash::from_bytes(self.0).to_hex().to_string()
    }
}

struct CanonicalHasher {
    hasher: blake3::Hasher,
}

impl CanonicalHasher {
    fn new() -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(DIGEST_DOMAIN);
        Self { hasher }
    }

    fn u8(&mut self, value: u8) {
        self.hasher.update(&[value]);
    }

    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    fn u16(&mut self, value: u16) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn u32(&mut self, value: u32) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn u64(&mut self, value: u64) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn i32(&mut self, value: i32) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn i64(&mut self, value: i64) {
        self.hasher.update(&value.to_le_bytes());
    }

    fn bytes(&mut self, bytes: &[u8]) {
        self.u64(bytes.len() as u64);
        self.hasher.update(bytes);
    }

    fn fixed_bytes(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
    }

    /// Hash one `f32` in canonical little-endian IEEE-754 encoding:
    /// rejects NaN and non-finite values, and normalizes `-0.0` to `+0.0`.
    fn f32(&mut self, field: &'static str, value: f32) -> Result<(), DrawError> {
        if value.is_nan() {
            return Err(DrawError::NaN(field));
        }
        if !value.is_finite() {
            return Err(DrawError::NonFinite(field));
        }
        let bits = if value == 0.0 {
            0.0_f32.to_bits()
        } else {
            value.to_bits()
        };
        self.hasher.update(&bits.to_le_bytes());
        Ok(())
    }

    fn f32_slice(&mut self, field: &'static str, values: &[f32]) -> Result<(), DrawError> {
        for &v in values {
            self.f32(field, v)?;
        }
        Ok(())
    }

    fn mat4(&mut self, field: &'static str, m: &[[f32; 4]; 4]) -> Result<(), DrawError> {
        for col in m {
            self.f32_slice(field, col)?;
        }
        Ok(())
    }

    fn residency_key(&mut self, key: ResidencyKey) {
        self.fixed_bytes(key.as_bytes());
    }

    fn draw_key(&mut self, key: DrawKey) {
        self.u8(key.pass as u8);
        self.u16(key.variant);
        self.residency_key(key.material_key);
        self.residency_key(key.mesh_key);
        self.u32(key.instance_key.slot);
        self.u32(key.instance_key.generation);
        self.u32(key.part);
    }

    fn environment(&mut self, env: &Environment) -> Result<(), DrawError> {
        let Environment {
            sky_tint,
            ambient_direction,
            ambient_unscaled,
            is_unlit,
            shade,
            shade_unscaled,
            ground,
            sun_scale,
            specular,
            specular_direction,
            specular_power,
            specular_independence,
            ambient_shadow_amount,
            distance_fog,
            fog_start,
            fog_end,
            fog_exponent,
            fog_max_density,
            camera_distance,
            camera_forward,
            no_reflection_fog,
            veil_tint,
            veil_darkness,
            bloom_scale,
            color_lut_enabled,
            water_z,
            sky_yaw_rad,
            height_fog_color,
            height_fog_density,
            height_fog_max_z,
            height_fog_falloff,
            height_fog_exclusion_inner_radius,
            height_fog_exclusion_height_bias,
            height_fog_scale,
            height_fog_rotation,
            height_fog_scroll0,
            height_fog_scroll1,
            height_fog_type,
            cloud_scale,
            cloud1_dir_speed,
            cloud2_dir_speed,
            suppress_fow_clouds,
        } = env;
        self.f32_slice("environment.sky_tint", sky_tint)?;
        self.f32_slice("environment.ambient_direction", ambient_direction)?;
        self.f32_slice("environment.ambient_unscaled", ambient_unscaled)?;
        self.bool(*is_unlit);
        self.f32_slice("environment.shade", shade)?;
        self.f32_slice("environment.shade_unscaled", shade_unscaled)?;
        self.f32_slice("environment.ground", ground)?;
        self.f32("environment.sun_scale", *sun_scale)?;
        self.f32_slice("environment.specular", specular)?;
        self.f32_slice("environment.specular_direction", specular_direction)?;
        self.f32("environment.specular_power", *specular_power)?;
        self.f32("environment.specular_independence", *specular_independence)?;
        self.f32("environment.ambient_shadow_amount", *ambient_shadow_amount)?;
        self.f32_slice("environment.distance_fog", distance_fog)?;
        self.f32("environment.fog_start", *fog_start)?;
        self.f32("environment.fog_end", *fog_end)?;
        self.f32("environment.fog_exponent", *fog_exponent)?;
        self.f32("environment.fog_max_density", *fog_max_density)?;
        self.f32("environment.camera_distance", *camera_distance)?;
        self.f32_slice("environment.camera_forward", camera_forward)?;
        self.bool(*no_reflection_fog);
        self.f32_slice("environment.veil_tint", veil_tint)?;
        self.f32("environment.veil_darkness", *veil_darkness)?;
        self.f32("environment.bloom_scale", *bloom_scale)?;
        self.bool(*color_lut_enabled);
        self.f32("environment.water_z", *water_z)?;
        self.f32("environment.sky_yaw_rad", *sky_yaw_rad)?;
        self.f32_slice("environment.height_fog_color", height_fog_color)?;
        self.f32("environment.height_fog_density", *height_fog_density)?;
        self.f32("environment.height_fog_max_z", *height_fog_max_z)?;
        self.f32("environment.height_fog_falloff", *height_fog_falloff)?;
        self.f32(
            "environment.height_fog_exclusion_inner_radius",
            *height_fog_exclusion_inner_radius,
        )?;
        self.f32(
            "environment.height_fog_exclusion_height_bias",
            *height_fog_exclusion_height_bias,
        )?;
        self.f32_slice("environment.height_fog_scale", height_fog_scale)?;
        self.f32_slice("environment.height_fog_rotation", height_fog_rotation)?;
        self.f32_slice("environment.height_fog_scroll0", height_fog_scroll0)?;
        self.f32_slice("environment.height_fog_scroll1", height_fog_scroll1)?;
        self.u8(*height_fog_type);
        self.f32("environment.cloud_scale", *cloud_scale)?;
        self.f32_slice("environment.cloud1_dir_speed", cloud1_dir_speed)?;
        self.f32_slice("environment.cloud2_dir_speed", cloud2_dir_speed)?;
        self.bool(*suppress_fow_clouds);
        Ok(())
    }

    fn view(&mut self, view: &View) -> Result<(), DrawError> {
        match &view.environment {
            Some(env) => {
                self.u8(1);
                self.environment(env)?;
            }
            None => self.u8(0),
        }
        self.u32(view.sample.raw());
        self.mat4("view.view_projection", &view.view_projection)?;
        self.mat4("view.light_projection", &view.light_projection)?;
        for v in view.eye {
            self.i32(v);
        }
        self.f32_slice("view.light_direction", &view.light_direction)?;
        self.f32_slice("view.sun", &view.sun)?;
        self.f32_slice("view.ambient", &view.ambient)?;
        self.f32_slice("view.fog_bounds", &view.fog_bounds)?;
        self.f32("view.fog_light", view.fog_light)?;
        self.f32("view.exposure", view.exposure)?;
        Ok(())
    }

    fn transform(&mut self, field: &'static str, t: &crate::Transform) -> Result<(), DrawError> {
        for v in t.origin {
            self.i32(v);
        }
        self.u16(t.facing);
        self.f32_slice(field, &t.rotation)?;
        self.f32(field, t.scale)?;
        Ok(())
    }

    fn actor(&mut self, actor: &ActorDraw) -> Result<(), DrawError> {
        self.draw_key(actor.draw_key);
        self.fixed_bytes(&actor.model.digest());
        self.u16(actor.skin);
        self.bool(actor.is_hero);
        self.bool(actor.offscreen);
        for end in actor.bracket {
            self.i32(end.xy[0]);
            self.i32(end.xy[1]);
            self.u16(end.facing);
        }
        self.transform("actor.instance.from", &actor.instance.from)?;
        self.transform("actor.instance.to", &actor.instance.to)?;
        self.u16(actor.instance.radius);
        self.f32_slice("actor.instance.tint", &actor.instance.tint)?;
        if let Some(cut) = actor.instance.cut {
            self.f32_slice("actor.instance.cut", &[cut])?;
        }
        self.u16(actor.bone_count);
        self.residency_key(actor.anim_digest);
        self.face(&actor.face);
        Ok(())
    }

    /// A face at rest adds nothing.
    fn face(&mut self, face: &[FaceOffset]) {
        if face.is_empty() {
            return;
        }
        self.u64(face.len() as u64);
        for offset in face {
            for value in offset.position.into_iter().chain(offset.normal) {
                self.i32(value);
            }
        }
    }

    fn particle_row(&mut self, row: &ParticleRow) -> Result<(), DrawError> {
        self.u32(row.id[0]);
        self.u32(row.id[1]);
        self.u32(row.parent[0]);
        self.u32(row.parent[1]);
        self.f32_slice("particle.position", &row.position)?;
        self.f32("particle.radius", row.radius)?;
        self.f32_slice("particle.previous", &row.previous)?;
        self.f32("particle.trail_length", row.trail_length)?;
        self.f32_slice("particle.velocity", &row.velocity)?;
        self.f32("particle.age", row.age)?;
        self.f32_slice("particle.color", &row.color)?;
        self.f32("particle.alpha", row.alpha)?;
        self.f32_slice("particle.normal", &row.normal)?;
        self.f32("particle.alpha2", row.alpha2)?;
        self.f32("particle.rotation", row.rotation)?;
        self.f32("particle.roll_speed", row.roll_speed)?;
        self.f32("particle.yaw", row.yaw)?;
        self.f32("particle.pitch", row.pitch)?;
        self.u32(row.sequence);
        self.f32("particle.second_sequence", row.second_sequence)?;
        self.f32("particle.lifetime", row.lifetime)?;
        Ok(())
    }

    fn gradient(&mut self, grad: &Gradient) -> Result<(), DrawError> {
        self.bool(grad.radial);
        self.f32_slice("gradient.points", &grad.points)?;
        self.f32_slice("gradient.radii", &grad.radii)?;
        self.u8(grad.stop_count);
        for stop in grad.stops.iter().take(usize::from(grad.stop_count).min(8)) {
            self.f32("gradient.stop.offset", stop.offset)?;
            self.f32_slice("gradient.stop.srgb", &stop.srgb)?;
        }
        Ok(())
    }

    fn overlay_page_ref(&mut self, page: OverlayPageId, page_keys: &[ResidencyKey]) {
        if let Some(&key) = page_keys.get(page.get() as usize) {
            self.u8(2);
            self.residency_key(key);
        } else {
            self.u8(1);
            self.u32(page.get());
        }
    }

    fn quad(&mut self, quad: &Quad, page_keys: &[ResidencyKey]) -> Result<(), DrawError> {
        match quad.page {
            Some(p) => self.overlay_page_ref(p, page_keys),
            None => self.u8(0),
        }
        self.f32_slice("quad.filters", &quad.filters)?;
        self.f32("quad.hue", quad.hue)?;
        self.i32(quad.radius);
        for r in quad.radii {
            self.i32(r);
        }
        for b in quad.border {
            self.i32(b);
        }
        match quad.progress {
            Some(p) => {
                self.u8(1);
                self.f32("quad.progress", p)?;
            }
            None => self.u8(0),
        }
        match quad.radial_clip {
            Some(rc) => {
                self.u8(1);
                self.f32_slice("quad.radial_clip.center", &rc.center)?;
                self.f32("quad.radial_clip.start", rc.start)?;
                self.f32("quad.radial_clip.sweep", rc.sweep)?;
            }
            None => self.u8(0),
        }
        self.i32(quad.shadow_blur);
        self.u8(quad.shadow_mode as u8);
        self.bool(quad.silhouette);
        self.u8(quad.blend as u8);
        match quad.gradient {
            Some(g) => {
                self.u8(1);
                self.u32(g);
            }
            None => self.u8(0),
        }
        match quad.opacity_mask {
            Some(m) => {
                self.u8(1);
                self.overlay_page_ref(m.page, page_keys);
                self.u32(m.layer);
                self.f32_slice("quad.opacity_mask.uv", &m.uv)?;
                self.bool(m.ycocg);
                self.f32("quad.opacity_mask.strength", m.strength)?;
                self.bool(m.modulate_rgba);
            }
            None => self.u8(0),
        }
        self.u32(quad.opacity_brush);
        for corner in quad.corners {
            self.i32(corner[0]);
            self.i32(corner[1]);
        }
        for c in quad.clip {
            self.i32(c);
        }
        // Validate every UV float for NaN/non-finite first. For glyph/solid atlas quads
        // (`mask && page.is_none()`), hash normalized glyph dimensions (u1-u0, v1-v0) so the
        // digest is invariant to mutable shelf-packing history while `draw_list_digest`
        // pins exact glyph identity `(font, glyph_id, em)`.
        for &u in &quad.uv {
            if u.is_nan() {
                return Err(DrawError::NaN("quad.uv"));
            }
            if !u.is_finite() {
                return Err(DrawError::NonFinite("quad.uv"));
            }
        }
        if quad.mask && quad.page.is_none() {
            self.f32("quad.uv.width", quad.uv[2] - quad.uv[0])?;
            self.f32("quad.uv.height", quad.uv[3] - quad.uv[1])?;
        } else {
            self.f32_slice("quad.uv", &quad.uv)?;
        }
        self.u32(quad.layer);
        self.f32_slice("quad.tint", &quad.tint)?;
        self.bool(quad.mask);
        self.bool(quad.ycocg);
        self.u32(quad.clip_node);
        Ok(())
    }

    fn view_section(&mut self, frame: &DrawFrame) -> Result<(), DrawError> {
        self.u32(frame.viewport[0]);
        self.u32(frame.viewport[1]);
        self.i64(frame.game_time.micros());
        self.view(&frame.view)
    }

    fn world_section(&mut self, frame: &DrawFrame) -> Result<(), DrawError> {
        match frame.world_key {
            Some(key) => {
                self.u8(1);
                self.residency_key(key);
            }
            None => self.u8(0),
        }
        self.i32(frame.sim_offset_q16[0]);
        self.i32(frame.sim_offset_q16[1]);
        self.forest(&frame.forest)?;
        self.u64(frame.point_lights.len() as u64);
        for light in &frame.point_lights {
            let PointLightDraw {
                id,
                origin,
                color,
                radius,
                start_falloff,
            } = light;
            self.u32(*id);
            self.f32_slice("point_light.origin", origin)?;
            self.f32_slice("point_light.color", color)?;
            self.f32("point_light.radius", *radius)?;
            self.f32("point_light.start_falloff", *start_falloff)?;
        }
        Ok(())
    }

    fn forest(&mut self, forest: &Forest) -> Result<(), DrawError> {
        self.u64(forest.felled.len() as u64);
        for TreeSpot { group, tree } in &forest.felled {
            self.u32(*group);
            self.u32(*tree);
        }
        self.u64(forest.planted.len() as u64);
        for planted in &forest.planted {
            let StaticPropInstance {
                origin_q16,
                rotation,
                scale,
                radius,
                tint,
            } = planted;
            for axis in origin_q16 {
                self.i32(*axis);
            }
            self.f32_slice("planted.rotation", rotation)?;
            self.f32("planted.scale", *scale)?;
            self.u32(u32::from(*radius));
            self.f32_slice("planted.tint", tint)?;
        }
        Ok(())
    }

    fn actors_section(&mut self, frame: &DrawFrame) -> Result<(), DrawError> {
        self.u64(frame.actors.len() as u64);
        for actor in &frame.actors {
            self.actor(actor)?;
        }
        self.ambient(&frame.ambient)
    }

    /// A map where nothing moves by itself adds nothing.
    fn ambient(&mut self, ambient: &[AmbientDraw]) -> Result<(), DrawError> {
        if ambient.is_empty() {
            return Ok(());
        }
        self.u64(ambient.len() as u64);
        for draw in ambient {
            let AmbientDraw {
                prop,
                kind:
                    AmbientKind {
                        model,
                        skin,
                        mask,
                        count,
                    },
                instance,
                pose,
            } = draw;
            self.u32(*prop);
            self.fixed_bytes(&model.digest());
            self.u16(*skin);
            self.u64(*mask);
            self.u32(*count);
            self.transform("ambient.instance.from", &instance.from)?;
            self.transform("ambient.instance.to", &instance.to)?;
            self.u16(instance.radius);
            self.f32_slice("ambient.instance.tint", &instance.tint)?;
            if let Some(cut) = instance.cut {
                self.f32_slice("ambient.instance.cut", &[cut])?;
            }
            self.u64(pose.len() as u64);
            for value in pose.iter().flat_map(|bone| bone.0).flatten() {
                self.i32(value);
            }
        }
        Ok(())
    }

    fn fog_section(&mut self, frame: &DrawFrame) {
        self.u32(frame.fog_size[0]);
        self.u32(frame.fog_size[1]);
        self.bytes(&frame.fog_visibility);
    }

    fn particle_frame(&mut self, particles: &ParticleFrame) -> Result<(), DrawError> {
        self.u64(particles.rows.len() as u64);
        for row in &particles.rows {
            self.particle_row(row)?;
        }
        self.u64(particles.draws.len() as u64);
        for ParticleDraw {
            texture,
            texture_key,
            layer,
            draw,
        } in &particles.draws
        {
            self.fixed_bytes(&texture.digest());
            self.residency_key(*texture_key);
            self.bool(layer.is_some());
            if let Some(layer) = layer {
                self.fixed_bytes(&layer.digest());
            }
            self.sprite_draw(draw)?;
        }
        self.residency_key(particles.live_effects_digest);
        Ok(())
    }

    fn sprite_draw(&mut self, draw: &SpriteDraw) -> Result<(), DrawError> {
        let look = &draw.look;
        let (SheetRate::Sequences(rate) | SheetRate::Frames(rate)) = look.playback.rate;
        let (blend, over) = look
            .layer
            .map_or_else(Default::default, |layer| (layer.blend, layer.mix));
        let (shape, pieces, on, figure) = match look.shape {
            SpriteShape::Card => (0, 0, false, Vec::new()),
            SpriteShape::Decal(decal) => {
                let ends = [decal.reach, decal.slope, decal.rim];
                let figure = ends
                    .into_iter()
                    .flat_map(|ends| ends.unwrap_or([f32::MAX; 2]));
                (3, 0, decal.keeps_opaque, figure.collect())
            }
            SpriteShape::Trail(trail) => {
                let [r, g, b] = trail.tail_color;
                let figure = vec![
                    trail.least,
                    trail.most,
                    trail.length_scale,
                    trail.fade_in,
                    trail.radius_to_length,
                    trail.forward_shift,
                    trail.head_radius,
                    trail.tail_radius,
                    r,
                    g,
                    b,
                    trail.tail_alpha,
                ];
                (1, 0, trail.per_step, figure)
            }
            SpriteShape::Rope(rope) => {
                let figure = vec![
                    rope.texture_length,
                    rope.texture_offset,
                    rope.texture_scroll,
                ];
                (2, rope.pieces, rope.closed, figure)
            }
        };
        let proxy = look.visibility.map(|proxy| {
            let scales = [proxy.alpha, proxy.size].concat();
            let square = [proxy.radius, proxy.strength];
            [&proxy.center[..], &square, &scales].concat()
        });
        self.u32(draw.count);
        let codes = [
            draw.blend as u8,
            draw.orientation as u8,
            look.base.channels,
            blend,
            over.channels,
            shape,
            pieces,
        ];
        let switches = [
            draw.ignore_fow,
            look.saturate,
            look.gamma_colors,
            look.projected,
            look.lit,
            look.ignore_depth,
            look.bloom_only,
            look.playback.blend_frames,
            matches!(look.playback.rate, SheetRate::Frames(_)),
            look.size_limits.is_some(),
            look.layer.is_some(),
            look.visibility.is_some(),
            on,
        ];
        self.fixed_bytes(&codes);
        self.fixed_bytes(&switches.map(u8::from));
        let numbers: [&[f32]; 12] = [
            &draw.uv,
            &[draw.overbright, draw.radius_scale, draw.alpha_scale],
            &look.color_scale,
            &[look.add_self, look.depth_bias, rate],
            &look.base.scale,
            &look.base.offset,
            &over.scale,
            &over.offset,
            &look.size_limits.unwrap_or_default(),
            &[draw.clock.age, draw.clock.step],
            &figure,
            proxy.as_deref().unwrap_or_default(),
        ];
        self.f32_slice("particle.draw", &numbers.concat())
    }

    fn particles_section(&mut self, frame: &DrawFrame) -> Result<(), DrawError> {
        self.particle_frame(&frame.particles)
    }

    fn clip_region(&mut self, clip: &ClipRegion) {
        self.u32(clip.parent);
        for c in clip.corners {
            self.i32(c[0]);
            self.i32(c[1]);
        }
        self.bool(clip.axes[0]);
        self.bool(clip.axes[1]);
        self.i32(clip.radius);
        for r in clip.radii {
            self.i32(r);
        }
    }

    fn offscreen_passes(
        &mut self,
        offscreen: &OffscreenPasses,
        page_keys: &[ResidencyKey],
    ) -> Result<(), DrawError> {
        match &offscreen.blur {
            Some(blur) => {
                self.u8(1);
                self.u32(blur.target_page.get());
                self.u32(blur.atlas_size[0]);
                self.u32(blur.atlas_size[1]);
                self.u64(blur.regions.len() as u64);
                for region in &blur.regions {
                    for v in region.atlas_rect {
                        self.u32(v);
                    }
                    let sigma = [region.sigma_texels];
                    self.f32_slice("offscreen.blur.region.sigma_texels", &sigma)?;
                    self.u32(region.quad_range[0]);
                    self.u32(region.quad_range[1]);
                }
                self.u64(blur.clips.len() as u64);
                for clip in &blur.clips {
                    self.clip_region(clip);
                }
                self.u64(blur.gradients.len() as u64);
                for grad in &blur.gradients {
                    self.gradient(grad)?;
                }
                self.u64(blur.quads.len() as u64);
                for quad in &blur.quads {
                    self.quad(quad, page_keys)?;
                }
            }
            None => self.u8(0),
        }
        let [width, height] = offscreen
            .scene_atlas_size
            .unwrap_or(crate::SCENE_PANEL_ATLAS_SIZE);
        self.u32(width);
        self.u32(height);
        self.u64(offscreen.scene_panels.len() as u64);
        for panel in &offscreen.scene_panels {
            self.u32(panel.panel_id);
            self.u32(panel.target_page.get());
            for v in panel.atlas_rect {
                self.u32(v);
            }
            match panel.actor_key {
                Some(key) => {
                    self.u8(1);
                    self.u32(key.slot);
                    self.u32(key.generation);
                }
                None => self.u8(0),
            }
            match panel.model_key {
                Some(key) => {
                    self.u8(1);
                    self.residency_key(key);
                }
                None => self.u8(0),
            }
            self.residency_key(panel.scene_key);
            self.view(&panel.view)?;
            self.f32_slice("offscreen.scene_panel.clear_color", &panel.clear_color)?;
            self.bool(panel.smooth_edges);
            match &panel.background {
                Some(bg) => {
                    self.u8(1 + u8::from(bg.second.is_some()));
                    for layer in bg.layers() {
                        self.residency_key(layer.texture_key);
                        self.bool(layer.ycocg);
                        self.f32_slice("offscreen.scene_panel.bg.scale", &layer.scale)?;
                        self.f32_slice("offscreen.scene_panel.bg.offset", &layer.offset)?;
                    }
                    for tint in &bg.tints {
                        self.f32_slice("offscreen.scene_panel.bg.tint", tint)?;
                    }
                    self.f32_slice("offscreen.scene_panel.bg.intensity", &[bg.intensity])?;
                }
                None => self.u8(0),
            }
            self.u64(panel.actors.len() as u64);
            for actor in &panel.actors {
                self.actor(actor)?;
            }
            let has_effect = !panel.effect.draws.is_empty();
            self.u8(u8::from(panel.world_key.is_some()) | u8::from(has_effect) << 1);
            if let Some(key) = panel.world_key {
                self.residency_key(key);
            }
            if has_effect {
                self.particle_frame(&panel.effect)?;
            }
        }
        self.u64(offscreen.particle_scenes.len() as u64);
        for scene in &offscreen.particle_scenes {
            self.u32(scene.panel_id);
            self.u32(scene.target_page.get());
            for v in scene.atlas_rect {
                self.u32(v);
            }
            self.residency_key(scene.scene_key);
            self.view(&scene.view)?;
            self.f32_slice("offscreen.particle_scene.clear_color", &scene.clear_color)?;
            self.particle_frame(&scene.particles)?;
        }
        for film in &offscreen.films {
            match film {
                Some(picture) => {
                    self.u8(1);
                    self.residency_key(picture.key);
                }
                None => self.u8(0),
            }
        }
        Ok(())
    }

    fn overlay_meta(&mut self, overlay: &OverlayFrame) -> Result<(), DrawError> {
        self.residency_key(overlay.draw_list_digest);
        let mut canonical_pages = overlay.page_keys.clone();
        canonical_pages.sort();
        self.u64(canonical_pages.len() as u64);
        for &key in &canonical_pages {
            self.residency_key(key);
        }
        self.u64(overlay.clips.len() as u64);
        for clip in &overlay.clips {
            self.clip_region(clip);
        }
        self.u64(overlay.gradients.len() as u64);
        for grad in &overlay.gradients {
            self.gradient(grad)?;
        }
        self.offscreen_passes(&overlay.offscreen, &overlay.page_keys)?;
        Ok(())
    }

    fn overlay_meta_section(&mut self, frame: &DrawFrame) -> Result<(), DrawError> {
        self.overlay_meta(&frame.world_overlay)?;
        self.overlay_meta(&frame.overlay)
    }

    fn overlay_quads(&mut self, overlay: &OverlayFrame) -> Result<(), DrawError> {
        self.u64(overlay.quads.len() as u64);
        for quad in &overlay.quads {
            self.quad(quad, &overlay.page_keys)?;
        }
        Ok(())
    }

    fn overlay_quads_section(&mut self, frame: &DrawFrame) -> Result<(), DrawError> {
        self.overlay_quads(&frame.world_overlay)?;
        self.overlay_quads(&frame.overlay)
    }

    fn finish(self) -> FrameDigest {
        FrameDigest(*self.hasher.finalize().as_bytes())
    }
}

impl DrawFrame {
    /// Compute the deterministic canonical BLAKE3 digest of this frame.
    /// Rejects any NaN or non-finite floating-point value and normalizes `-0.0` to `+0.0`.
    pub fn digest(&self) -> Result<FrameDigest, DrawError> {
        let mut h = CanonicalHasher::new();
        h.view_section(self)?;
        h.world_section(self)?;
        h.actors_section(self)?;
        h.fog_section(self);
        h.particles_section(self)?;
        h.overlay_meta_section(self)?;
        h.overlay_quads_section(self)?;
        Ok(h.finish())
    }

    /// Compute per-section canonical BLAKE3 digests (`view`, `world`, `actors`, `fog`,
    /// `particles`, `overlay_meta`, `overlay_quads`) to localize any cross-target divergence.
    pub fn section_digests(&self) -> Result<[(&'static str, FrameDigest); 7], DrawError> {
        let mut hv = CanonicalHasher::new();
        hv.view_section(self)?;

        let mut hw = CanonicalHasher::new();
        hw.world_section(self)?;

        let mut ha = CanonicalHasher::new();
        ha.actors_section(self)?;

        let mut hf = CanonicalHasher::new();
        hf.fog_section(self);

        let mut hp = CanonicalHasher::new();
        hp.particles_section(self)?;

        let mut hom = CanonicalHasher::new();
        hom.overlay_meta_section(self)?;

        let mut hoq = CanonicalHasher::new();
        hoq.overlay_quads_section(self)?;

        Ok([
            ("view", hv.finish()),
            ("world", hw.finish()),
            ("actors", ha.finish()),
            ("fog", hf.finish()),
            ("particles", hp.finish()),
            ("overlay_meta", hom.finish()),
            ("overlay_quads", hoq.finish()),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Sample, Transform};

    fn sample_frame() -> DrawFrame {
        DrawFrame {
            viewport: [1280, 720],
            game_time: GameTime::from_micros(36_000_000),
            view: View {
                environment: Some(Environment {
                    sky_tint: [1.0, 1.0, 1.0],
                    ambient_direction: [0.0, 0.0, 1.0],
                    shade: [0.1, 0.1, 0.2],
                    ground: [0.05, 0.05, 0.08],
                    specular: [1.0, 0.9, 0.8],
                    specular_direction: [0.0, 0.0, 1.0],
                    distance_fog: [0.2, 0.3, 0.4],
                    fog_start: 1200.0,
                    fog_end: 4500.0,
                    fog_exponent: 2.0,
                    veil_tint: [0.01, 0.02, 0.03],
                    ..Environment::default()
                }),
                sample: Sample::from_q16(0),
                view_projection: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
                light_projection: [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ],
                eye: [0, 0, 65536 * 1000],
                light_direction: [0.0, 0.0, 1.0],
                sun: [2.0, 1.8, 1.5],
                ambient: [0.3, 0.4, 0.5],
                fog_bounds: [-256.0, -256.0, 18944.0, 18944.0],
                fog_light: 0.35,
                exposure: 1.0,
            },
            world_key: Some(ResidencyKey::from_bytes(b"dota_world")),
            sim_offset_q16: [9216 << 16, 9216 << 16],
            forest: Forest::default(),
            point_lights: Vec::new(),
            actors: vec![ActorDraw {
                draw_key: DrawKey {
                    pass: DrawPass::Opaque,
                    variant: 0,
                    material_key: ResidencyKey::ZERO,
                    mesh_key: ResidencyKey::from_bytes(b"axe"),
                    instance_key: InstanceKey {
                        slot: 7,
                        generation: 1,
                    },
                    part: 0,
                },
                model: Link::from_digest([3; 16]),
                skin: 0,
                is_hero: true,
                offscreen: false,
                bracket: [
                    BracketTransform {
                        xy: [100, 200],
                        facing: 16384,
                    },
                    BracketTransform {
                        xy: [100, 200],
                        facing: 16384,
                    },
                ],
                instance: Instance {
                    from: Transform::IDENTITY,
                    to: Transform::IDENTITY,
                    radius: 256,
                    tint: [1.0, 1.0, 1.0, 1.0],
                    cut: None,
                },
                bone_count: 1,
                anim_digest: ResidencyKey::from_bytes(b"axe.idle"),
                face: Vec::new(),
            }],
            ambient: Vec::new(),
            fog_size: [2, 2],
            fog_visibility: vec![255, 128, 64, 0],
            particles: ParticleFrame::default(),
            world_overlay: OverlayFrame::default(),
            overlay: OverlayFrame {
                draw_list_digest: ResidencyKey::from_bytes(b"hud_v1"),
                page_keys: vec![ResidencyKey::from_bytes(b"overlay.glyph_atlas")],
                quads: vec![Quad::default()],
                clips: Vec::new(),
                gradients: Vec::new(),
                offscreen: OffscreenPasses::default(),
            },
        }
    }

    #[test]
    fn frame_digest_canonical_and_nan_safe() {
        let base = sample_frame();
        let d1 = base.digest().expect("valid frame digests cleanly");
        let d2 = base.digest().expect("digest is repeatable");
        assert_eq!(d1, d2);
        assert_eq!(d1.to_hex().len(), 64);

        // -0.0 must normalize identically to +0.0 everywhere (view, actor, overlay, particles).
        let mut neg_zero = base.clone();
        neg_zero.view.view_projection[0][1] = -0.0;
        neg_zero.view.light_direction[0] = -0.0;
        neg_zero
            .view
            .environment
            .as_mut()
            .unwrap()
            .ambient_direction[0] = -0.0;
        neg_zero.actors[0].instance.from.rotation[0] = -0.0;
        neg_zero.overlay.quads[0].hue = -0.0;
        neg_zero.overlay.quads[0].uv[0] = -0.0;
        assert_eq!(
            neg_zero.digest().expect("-0.0 normalizes cleanly"),
            d1,
            "-0.0 must hash identically to +0.0"
        );

        // Distinct non-zero values must produce distinct digests.
        let mut perturbed = base.clone();
        perturbed.view.exposure = 1.0001;
        assert_ne!(perturbed.digest().unwrap(), d1);

        let mut speaking = base.clone();
        speaking.actors[0].face = vec![FaceOffset::default()];
        assert_ne!(speaking.digest().unwrap(), d1);

        let mut fog_changed = base.clone();
        fog_changed.fog_visibility[3] = 1;
        assert_ne!(fog_changed.digest().unwrap(), d1);

        let mut page_changed = base.clone();
        page_changed
            .overlay
            .page_keys
            .push(ResidencyKey::from_bytes(b"overlay.pack.img"));
        assert_ne!(page_changed.digest().unwrap(), d1);

        // NaN in any float field must be rejected with DrawError::NaN.
        let mut nan_view = base.clone();
        nan_view.view.exposure = f32::NAN;
        assert_eq!(nan_view.digest(), Err(DrawError::NaN("view.exposure")));

        let mut nan_actor = base.clone();
        nan_actor.actors[0].instance.tint[2] = f32::NAN;
        assert_eq!(
            nan_actor.digest(),
            Err(DrawError::NaN("actor.instance.tint"))
        );

        let mut nan_quad = base.clone();
        nan_quad.overlay.quads[0].filters[1] = f32::NAN;
        assert_eq!(nan_quad.digest(), Err(DrawError::NaN("quad.filters")));

        let mut nan_uv = base.clone();
        nan_uv.overlay.quads[0].uv[3] = f32::NAN;
        assert_eq!(nan_uv.digest(), Err(DrawError::NaN("quad.uv")));

        // Infinities are also rejected cleanly with DrawError::NonFinite.
        let mut inf_view = base.clone();
        inf_view.view.fog_light = f32::INFINITY;
        assert_eq!(
            inf_view.digest(),
            Err(DrawError::NonFinite("view.fog_light"))
        );
    }

    #[test]
    fn all_that_an_ambient_draw_is_drawn_with_tells_it_apart() {
        let mut frame = sample_frame();
        let bare = frame.digest().unwrap();
        frame.ambient = vec![AmbientDraw {
            prop: 3,
            kind: AmbientKind {
                model: Link::from_digest([5; 16]),
                skin: 0,
                mask: 1,
                count: 2,
            },
            instance: frame.actors[0].instance,
            pose: Arc::from([]),
        }];
        let changes: [fn(&mut AmbientDraw); 5] = [
            |_| {},
            |draw| draw.prop += 1,
            |draw| draw.instance.from.origin[0] += 1,
            |draw| draw.instance.to.origin[0] += 1,
            |draw| draw.instance.cut = Some(0.5),
        ];
        let mut digests = vec![bare];
        for change in changes {
            let mut other = frame.clone();
            change(&mut other.ambient[0]);
            let digest = other.digest().unwrap();
            assert!(!digests.contains(&digest), "{:?}", other.ambient);
            digests.push(digest);
        }
    }

    #[test]
    fn frame_digest_hashes_multi_panel_scene_and_particle_passes_deterministically() {
        let mut frame = sample_frame();
        let base_digest = frame.digest().expect("base digest");

        let panel_a = ScenePanelPass {
            panel_id: 10,
            target_page: OverlayPageId::SCENE_PORTRAIT,
            atlas_rect: [0, 0, 256, 256],
            actor_key: Some(InstanceKey {
                slot: 1,
                generation: 1,
            }),
            model_key: Some(ResidencyKey::from_bytes(b"model.a")),
            scene_key: ResidencyKey::from_bytes(b"scene.a"),
            view: frame.view,
            clear_color: [0.1, 0.2, 0.3, 1.0],
            smooth_edges: true,
            effect: ParticleFrame::default(),
            background: None,
            actors: Vec::new(),
            world_link: None,
            world_key: None,
        };
        let panel_b = ScenePanelPass {
            panel_id: 20,
            target_page: OverlayPageId::SCENE_PORTRAIT,
            atlas_rect: [258, 0, 320, 240],
            actor_key: None,
            model_key: None,
            scene_key: ResidencyKey::from_bytes(b"scene.b"),
            view: frame.view,
            clear_color: [0.2, 0.1, 0.4, 1.0],
            smooth_edges: true,
            effect: ParticleFrame::default(),
            background: None,
            actors: Vec::new(),
            world_link: None,
            world_key: None,
        };
        let particle_a = ParticleScenePass {
            panel_id: 30,
            target_page: OverlayPageId::SCENE_PARTICLE,
            atlas_rect: [0, 0, 192, 192],
            scene_key: ResidencyKey::from_bytes(b"particle.a"),
            view: frame.view,
            clear_color: [0.0, 0.0, 0.0, 0.0],
            particles: ParticleFrame::default(),
        };

        frame.overlay.offscreen.scene_panels.push(panel_a);
        let d_one = frame.digest().expect("one scene panel");
        assert_ne!(d_one, base_digest);

        frame.overlay.offscreen.scene_panels.push(panel_b);
        frame.overlay.offscreen.particle_scenes.push(particle_a);
        let d_multi = frame.digest().expect("multi panel digest");
        assert_ne!(d_multi, d_one);
        assert_eq!(d_multi, frame.digest().expect("repeat multi panel digest"));

        // Perturbing panel_id, atlas_rect, scene_key, or clear_color must change the digest.
        let mut rect_changed = frame.clone();
        rect_changed.overlay.offscreen.scene_panels[1].atlas_rect[0] = 260;
        assert_ne!(rect_changed.digest().unwrap(), d_multi);

        let mut id_changed = frame.clone();
        id_changed.overlay.offscreen.scene_panels[1].panel_id = 21;
        assert_ne!(id_changed.digest().unwrap(), d_multi);

        let mut clear_changed = frame.clone();
        clear_changed.overlay.offscreen.scene_panels[0].clear_color[0] = 0.5;
        assert_ne!(clear_changed.digest().unwrap(), d_multi);

        let mut edges_changed = frame.clone();
        edges_changed.overlay.offscreen.scene_panels[0].smooth_edges = false;
        assert_ne!(edges_changed.digest().unwrap(), d_multi);

        let mut particle_rect_changed = frame.clone();
        particle_rect_changed.overlay.offscreen.particle_scenes[0].atlas_rect[2] = 200;
        assert_ne!(particle_rect_changed.digest().unwrap(), d_multi);
    }
}
