//! Typed protocol failures for the numeric subscription wire roots.

/// Why a numeric subscription grant, inner-data or push-outer payload
/// could not be decoded or produced.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SubscriptionWireError {
    /// The payload is not the expected one-entry / map shape at all
    /// (array, scalar, empty input, second union entry).
    #[error("subscription wire payload has an invalid shape: {0}")]
    InvalidShape(&'static str),
    /// A union tag or struct field id is outside the allocated set.
    #[error("unknown subscription wire tag or field id: {0}")]
    UnknownTag(u64),
    /// The same field id appeared twice in one map.
    #[error("duplicate subscription wire field id: {0}")]
    DuplicateField(u64),
    /// A required field id was absent from the map.
    #[error("missing required subscription wire field: {0}")]
    MissingField(&'static str),
    /// A field carried the wrong type or a semantically impossible value
    /// (false marker, both `sub` and `error`, kind/field conflicts).
    #[error("invalid subscription wire value: {0}")]
    InvalidValue(&'static str),
    /// Bytes remained after the complete MessagePack value.
    #[error("trailing bytes after the complete subscription wire value")]
    TrailingBytes,
    /// The inner `data` bin was empty; a complete `SubscriptionData`
    /// root is required at that boundary.
    #[error("empty subscription data bin")]
    EmptyData,
    /// MessagePack decoding failed.
    #[error("subscription wire MessagePack decode failed: {0}")]
    Decode(String),
    /// MessagePack encoding failed.
    #[error("subscription wire MessagePack encode failed: {0}")]
    Encode(String),
    /// The decoded grant contradicts the request-directed expectation
    /// (alias kind, sources count or unsubscribe id mismatch).
    #[error("subscription grant does not match the request expectation: {0}")]
    ExpectationMismatch(&'static str),
}
