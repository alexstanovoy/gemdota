//! The presentation side of the scene boundary. A host supplies the device, target,
//! sampled time and an ordered stream of facts already projected to one viewer.

#[cfg(all(
    gemdota_product,
    any(
        feature = "snapshot",
        feature = "fixture",
        feature = "deterministic-render"
    )
))]
compile_error!("product builds cannot enable renderer verification features");

pub const PRODUCT_SAFE: bool = gemdota2_draw::PRODUCT_SAFE
    && !cfg!(any(
        feature = "snapshot",
        feature = "fixture",
        feature = "deterministic-render"
    ));

mod animation;
mod cull;
mod device;
mod films;
mod forest;
mod geometry;
mod gpu {
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}
pub mod material;
mod offscreen;
mod overlay;
pub mod particles;
mod pipeline;
mod projection;
mod ranges;
mod renderer;
mod resident;
#[cfg(feature = "snapshot")]
pub mod snapshot;
mod state;
mod status;
mod texture;
mod timer;
mod upload;

pub use animation::{RefusedPose, WearableMerge};
pub use device::{RenderDevice, ShaderWarmProgress};
pub use forest::ForestSlots;
pub use gemdota2_anim::{Animator, gpu::MAX_BONES as MAX_ANIM_BONES};
pub use gemdota2_draw::{
    ActorDraw, Batch, Batching, Blend, BlurPass, Bone, ClipRegion, Config, CubePageId, Delta,
    DrawError, DrawFrame, DrawKey, DrawPass, Environment, Epoch, FACE_REACH, FaceOffset, Finish,
    FrameDigest, FrameStats, GameTime, Gradient, GradientStop, Image, Instance, InstanceId, Layer,
    MAX_GEOMETRY_CHUNK_BYTES, MAX_PARTICLE_DRAWS, MAX_SURFACE_BUCKETS, MAX_VISIBLE_POINT_LIGHTS,
    Material, MaterialId, Model, ModelId, NormalPacking, OffscreenPasses, OpacityMask, Overlay,
    OverlayBlend, OverlayFrame, OverlayImage, OverlayPageId, OverlayShadow, OwnedPage,
    PORTABLE_MAX_BUFFER_BYTES, Page, PageFormat, PageId, Part, ParticleDraw, ParticleFrame,
    ParticleRow, ParticleScenePass, PointLightDraw, Quad, QuadIndex, RadialClip, ResidencyKey,
    Sample, Scene, ScenePanelPass, SpriteDraw, SpriteOrientation, StatusDetail, StatusDraw, Style,
    Surface, Transform, Vertex, VertexFamily, View, Water, overlay as panorama,
};
pub use material::{
    TexturePageMeta, pack_texture_residency_key, status_page, texture_page, texture_page_meta,
};
pub use offscreen::{
    OffscreenBackdropLayer, OffscreenBlur, OffscreenParticleBatch, OffscreenParticleScene,
    OffscreenPlan, OffscreenPortraitBg, OffscreenScenePanel,
};
pub use particles::{
    BlobPoint, LiveBlob, LiveDispatchOutcome, LiveEffectInput, LiveModel, LiveParticleEngine,
    LiveSystemSprite, ParticleAssetId, ParticleControlPoints, ParticleCue, ParticleEffectId,
    ParticleStart, ParticleSystemDefinition, StatusLook,
};
pub use projection::{Body, Projection};
pub use renderer::{Renderer, SheetFrame, SheetSequence};
pub use resident::{Identity, Kept, ResidencyBudget, StaticWorldHandle};
pub use status::{MAX_STATUS_LOOKS, StatusPicture};
pub use texture::{Tier, from_wgpu_format, to_wgpu_format};
pub use timer::Timing;
pub use upload::{
    Dress, Upload, WorldAdmissionSpec, WorldUploadBudget, WorldUploadCursor, WorldUploadStats,
};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("game time bracket must increase")]
    Time,
    #[error("animation program rejected: {0:?}")]
    Animation(gemdota2_anim::gpu::Error),
    #[error("wrong viewer epoch, expected {expected:?}, received {actual:?}")]
    Epoch { expected: Epoch, actual: Epoch },
    #[error("scene sequence gap, expected {expected}, received {actual}")]
    Sequence { expected: u64, actual: u64 },
    #[error("invalid or stale instance {0:?}")]
    Instance(InstanceId),
    #[error("invalid scene field: {0}")]
    Invalid(&'static str),
    #[error("render limit exceeded: {0}")]
    Limit(&'static str),
    #[error("draw budget exceeded: {0}")]
    DrawBudget(&'static str),
    #[error("invalid texture page {0:?}: {1}")]
    Page(PageId, &'static str),
    #[error("invalid overlay texture page {0:?}: {1}")]
    OverlayPage(OverlayPageId, &'static str),
    #[error("no supported block compression tier")]
    Compression,
    #[cfg(feature = "snapshot")]
    #[error("readback failed: {0}")]
    Readback(&'static str),
}

impl From<DrawError> for Error {
    fn from(err: DrawError) -> Self {
        match err {
            DrawError::Time => Self::Time,
            DrawError::Invalid(msg) | DrawError::NaN(msg) | DrawError::NonFinite(msg) => {
                Self::Invalid(msg)
            }
            DrawError::DrawBudget(msg) => Self::DrawBudget(msg),
            _ => Self::Invalid("draw error"),
        }
    }
}
