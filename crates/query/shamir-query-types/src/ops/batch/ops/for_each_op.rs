//! [`ForEachOp`] — a data-dependent loop: execute a nested [`BatchRequest`]
//! once per element of `over`, binding the current element to `bind_row`.

use serde::de::Deserializer;
use serde::ser::{Error as SerError, Serializer};
use serde::{Deserialize, Serialize};

use crate::filter::FilterValue;
use crate::read::BindingSlot;

use crate::batch::batch_request::BatchRequest;

/// A `for_each` loop — runs `batch` once per element of `over`, with the
/// current element bound (as a `$param`) under the name `bind_row`.
///
/// Structurally a sibling of [`SubBatchOp`](super::SubBatchOp): `batch` is
/// reused verbatim, and `bind_row` plays the same "current scope injected
/// parameter" role as `SubBatchOp::bind`'s values — the difference is that
/// `ForEachOp` runs the body K times (once per element of `over`) instead
/// of once, per
/// `docs/dev-artifacts/design/oql-04-loops-foreach-adr.md` Decision 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForEachOp {
    /// The value-producing expression that yields the list of elements to
    /// iterate over (e.g. `@alias[].field` or a literal array).
    pub over: FilterValue,

    /// The numeric binding slot under which the current iteration's element
    /// is declared in the child scope.
    pub bind_row: BindingSlot,

    /// The loop body, planned once and executed K times (ADR Decision 1).
    ///
    /// Wire-renamed to `for_each` (not `batch`) so the dispatcher in
    /// `batch_op.rs` can distinguish a `ForEachOp` from a `SubBatchOp` by
    /// wire key alone — both structs would otherwise emit a `"batch"` key,
    /// making them indistinguishable on the wire.
    #[serde(
        rename = "for_each",
        deserialize_with = "reject_nested_scopes_de",
        serialize_with = "reject_nested_scopes_ser"
    )]
    pub batch: BatchRequest,
}

fn reject_nested_scopes_de<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BatchRequest, D::Error> {
    // §B.6: member 13 belongs to the outer request only; the nested decoder
    // refuses any scopes presence (even an empty array) before conversion.
    BatchRequest::deserialize_nested(deserializer)
}

fn reject_nested_scopes_ser<S: Serializer>(
    batch: &BatchRequest,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    if !batch.scopes.is_empty() {
        return Err(SerError::custom(NESTED_SCOPES));
    }
    batch.serialize(serializer)
}

/// Nested `scopes` refusal (§B.6: a nested batch inherits the outer scope
/// table and must not re-declare member 13). Static: no untrusted bytes.
const NESTED_SCOPES: &str = "nested for_each batch must not re-declare scopes (§B.6: nested batches inherit the outer scope table)";
