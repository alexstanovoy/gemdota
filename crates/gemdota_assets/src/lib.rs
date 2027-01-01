#![deny(clippy::float_arithmetic)]
//! Immutable, typed Pack v13 assets for the native and browser clients.
//! Offline cooking of installed game data lives in `gemdota_cooker`.
#![forbid(unsafe_code)]
pub mod aligned;
mod ambient;
pub mod appearance;
mod assets;
mod body;
#[cfg(all(feature = "cache", not(target_arch = "wasm32")))]
pub mod cache;
pub mod constants;
mod cue;
mod cursor;
pub mod deform;
pub mod descriptor;
pub mod hud;
pub mod index;
pub mod loader;
pub mod material;
pub mod model;
pub mod pack;
mod particle;
mod schema;
mod template;
pub mod texture;
pub mod world;
pub use ambient::{AMBIENT_PHASES, AmbientProp, MAX_AMBIENT_PROPS};
pub use gemdota_wire::{panorama_tags, tsv};
pub use world::World;
mod wire;

pub use aligned::{AlignedBuf, AlignedBufMut, BulkBytes, BulkSlice, ByteSpan};
pub use appearance::{
    AnimBindings, Appearance, AttackAnimData, BodyPlace, BodyPoint, CastAnimData, Expression,
    ExpressionControl, ExpressionMove, LoadoutPortrait, ModifierTier, Selection, WornEffect,
};
pub use assets::{AssetKey, AssetState, Assets, Census, Completion, Epoch, MissingReason};
pub use body::{BodyChange, BodyLimit, GestureBinding, GestureCause, GestureMoment, PoseCue};
#[cfg(all(feature = "cache", not(target_arch = "wasm32")))]
pub use cache::{Cache, GcStats, Previous, WriteLease};
pub use cue::{
    Ahead, Amount, Bearers, Cue, CuePoint, CueRow, FanOut, Flown, Given, MAX_CONTROL_POINTS,
    Numbers, Orbit, Place, Product, Quotient, Repeat, Scaled, Sector, Source, Spot, Spread, Term,
    Trigger, Until, Who, parse_cue_row,
};
pub use cursor::{CursorImage, CursorKind, MAX_CURSOR_SIDE};
pub use descriptor::{
    Aghanim, AppearanceBinding, BootDescriptor, FormBinding, FormCause, FormSide,
    HERO_LOADOUT_SCENE_BUCKET, HeroDemoAddon, HeroDemoArgKind, HeroDemoEmoticon, HeroDemoHandler,
    HeroDemoJsAction, HeroDemoUnitSpawner, HeroScriptMeta, MapAssets, MatchDescriptor,
    NamedParticle, NamedPath, ObjectivePose, ObjectiveState, ParticleBinding, PingLook, PlacedUnit,
    SceneCamera, SceneParticleEmitter, SceneWorldEntry, ScriptUpgrade, UnitCombatMeta,
};
pub use hud::{
    DefaultKeymap, HeroArt, IconArt, ItemFace, ItemFaceArt, KeyBinding, KeymapTemplate, MinimapArt,
    MinimapIcon, ShopCatalog, ShopCategory, ShopItem, ShopTab, ability_icon_path,
    unit_picture_name,
};
pub use index::{CurrentIndex, format_hex32, parse_hex32};
pub use loader::{
    BLOCKING_RETRY_BASE_NS, BLOCKING_RETRY_MAX_NS, CompleteOutcome, JobId, JobOutcome, LoadJob,
    Loader, MAX_TRANSIENT_RETRIES, Priority,
};
pub use material::Material;
pub use model::Model;
pub use pack::{
    Abi, Bucket, BucketId, BucketRole, BucketSpec, CLIENT_ABI, Codec, DecodedBundle, EncodedBundle,
    EncodedStore, FORMAT_VERSION, FrameRow, HeroBuckets, Identity, MapBuckets, Pack,
    PartitionLayout, PreparedEntry, Request, SCHEMA_VERSION, SceneBuckets, Screen, ScreenPlan,
    UiParticleBucket, UnitBucket, Writer,
};
pub use particle::ParticleSet;
pub use schema::{
    Asset, Compression, Id, Kind, Link, SCHEMA_SHAPE, SoundBank, SourceMap, SourceModel,
    SourcePanorama, SourceParticle, SourceSnapshot, SourceSound, Target, Tier,
};
pub use template::{HeroId, Placement, Scale, TemplateId};
pub use texture::{Texture, TextureParts};
pub use world::{
    COLOR_LUT_BYTES, COLOR_LUT_SIZE, CampBox, FowBlocker, HeightField, LightZone,
    MAX_HEIGHTFIELD_SIDE, MAX_WORLD_CHUNK_BYTES, MapFrame, PointLight, StaticPropGroup,
    StaticPropInstance, StaticVertex, TerrainVertex, TreeFall, TreeGroup, TreeSpot, WorldChunk,
    WorldChunkVertices, WorldCookStats, WorldLighting, ZoneShade,
};

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("{}", Abi::mismatch_message(*found, *expected))]
    Incompatible { found: Abi, expected: Abi },
    #[error("pack identity {found}, expected {expected}")]
    Identity {
        found: Box<Identity>,
        expected: Box<Identity>,
    },
    #[error("duplicate asset or completion")]
    Duplicate,
    #[error("stale epoch or graph")]
    Stale,
    #[error("unresolved dependency")]
    Dependency,
    #[error("asset I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("exceeded {0} limit")]
    Limit(&'static str),
}

impl From<gemdota_wire::WireError> for Error {
    fn from(err: gemdota_wire::WireError) -> Self {
        match err {
            gemdota_wire::WireError::Invalid(s) => Self::Invalid(s),
            gemdota_wire::WireError::Limit(s) => Self::Limit(s),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;
