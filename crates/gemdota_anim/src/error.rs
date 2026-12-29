use thiserror::Error;

/// Typed errors produced when decoding or validating animation resources,
/// skeletons, clips, blends, cloth definitions, facial rules, or KV bindings.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum DecodeError {
    #[error("{0}")]
    Resource(String),
    #[error("{0}")]
    InvalidFormat(&'static str),
    #[error("{0}")]
    InvalidValue(String),
    #[error("{0}")]
    BudgetExceeded(&'static str),
    #[error("cyclic animation at {sequence}")]
    CyclicGraph { sequence: String },
    #[error("{key} has cyclic animation base class {cursor}")]
    CyclicBaseClass { key: String, cursor: String },
    #[error("{key} exceeds 16 animation base classes")]
    BaseClassDepthExceeded { key: String },
    #[error("{key} has unknown gesture slot {value}")]
    UnknownGestureSlot { key: String, value: String },
    #[error("invalid animation point {value:?}")]
    InvalidPoint { value: String },
    #[error("ambiguous ability declaration for {name}")]
    AmbiguousAbility { name: String },
    #[error("duplicate animation binding {id}")]
    DuplicateBinding { id: String },
    #[error("missing definition for {key}")]
    MissingDefinition { key: String },
    #[error("missing actor ability slot {slot}")]
    MissingAbilitySlot { slot: usize },
    #[error("attack activity outside model")]
    ActivityOutsideModel,
    #[error("unresolved animation reference {name}")]
    UnresolvedReference { name: String },
    #[error("singular bind transform on bone {bone}")]
    SingularBind { bone: usize },
    #[error("non-finite inverse bind")]
    NonFiniteInverseBind,
    #[error("{context}: {source}")]
    Scoped {
        context: String,
        #[source]
        source: Box<DecodeError>,
    },
}

impl DecodeError {
    pub(crate) fn scoped(context: impl Into<String>, source: Self) -> Self {
        Self::Scoped {
            context: context.into(),
            source: Box::new(source),
        }
    }
}
