//! [`ResultEncoding`] — fixed ID-encoding marker / internal compatibility
//! type (§14).

use serde::{Deserialize, Serialize};

/// Internal compatibility marker: the result encoding is now fixed to ID
/// encoding (§14). This is **not** a request knob — there is no wire member
/// for it and none is accepted (`BatchRequest` member 12 is tombstoned); the
/// server always returns id-keyed [`QueryRecord::IdBytes`] and the client
/// de-interns via its FieldMap.
///
/// The type remains a single-variant enum (with `Id` as `Default`) only so
/// in-flight consumers keep compiling until they migrate off it; do not
/// branch on it.
///
/// [`BatchResponse`]: super::batch_response::BatchResponse
/// [`QueryRecord::IdBytes`]: crate::read::QueryRecord
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ResultEncoding {
    /// Sole variant: server returns raw id-keyed storage msgpack; the client
    /// de-interns via its FieldMap. Kept as the `Default` for consumer
    /// compatibility.
    #[default]
    Id,
}
