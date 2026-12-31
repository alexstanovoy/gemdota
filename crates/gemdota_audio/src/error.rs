use thiserror::Error;

/// What clips at hand share, and may run out of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum Room {
    #[error("another streaming decoder")]
    Streams,
    #[error("the samples of a clip")]
    Samples,
    #[error("a compressed clip")]
    Encoded,
}

/// Typed errors produced when cooking, encoding, decoding, validating, or streaming audio assets.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum AudioError {
    #[error("invalid asset name {path:?}")]
    InvalidAssetName { path: String },
    #[error("invalid sound bank magic")]
    InvalidBankMagic,
    #[error("unsupported sound bank version {version} (expected {expected})")]
    UnsupportedBankVersion { version: u16, expected: u16 },
    #[error("wire codec: {0}")]
    Wire(String),
    #[error("sound resource: {0}")]
    Resource(String),
    #[error("{path}: {detail}")]
    Scoped { path: String, detail: String },
    #[error("{0}")]
    InvalidFormat(&'static str),
    #[error("{0}")]
    InvalidValue(String),
    #[error("{0}")]
    LimitExceeded(&'static str),
    #[error("{0}")]
    UnsupportedFormat(&'static str),
    #[error("duplicate clip registration")]
    DuplicateClip,
    /// All of it is in use. The clip fits once something else goes.
    #[error("no room left for {0}")]
    NoRoom(Room),
    #[error("{0}")]
    Validation(String),
}
