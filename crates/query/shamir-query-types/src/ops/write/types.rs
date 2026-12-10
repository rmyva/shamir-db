//! Write operation types.
//!
//! Core types for database write operations.

use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use shamir_types::types::value::QueryValue;

use crate::filter::Filter;
use crate::write::insert_conflict::InsertConflict;
use crate::write::operand::{
    deserialize_value, deserialize_values, serialize_value, serialize_values,
};
use crate::TableRef;

// ============================================================================
// UPDATE / DELETE / INSERT SELECT TYPES
// ============================================================================

/// Mode for returning records from UPDATE operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpdateReturnMode {
    /// Return all records that matched the filter.
    All,

    /// Return only records that were actually changed.
    #[default]
    Changed,

    /// Return only records that matched but were not changed.
    Unchanged,
}

/// Configuration for selecting results from UPDATE operation.
///
/// `return_mode` selects which matched rows are returned (changed/unchanged/all);
/// `fields`, when present, restricts each returned row to the named fields
/// (a projection).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateSelect {
    #[serde(default)]
    pub return_mode: UpdateReturnMode,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
}

/// Configuration for returning records from DELETE operation.
///
/// DELETE has no "changed/unchanged" distinction — every matched row is
/// removed — so the only knob is whether to return rows at all (the mere
/// presence of `DeleteSelect` on [`DeleteOp`] opts in) and an optional
/// field projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DeleteSelect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
}

/// Optional projection applied to records returned from INSERT.
///
/// Mirrors the `fields` half of [`UpdateSelect`] / [`DeleteSelect`]. INSERT
/// has no row-filtering mode — every inserted row is returned when the
/// caller asks for results — so only the projection is configurable. The
/// mere presence of an `InsertSelect` on [`InsertOp`] is a no-op marker
/// (records already come back by default via `return_result`); it only
/// matters when `fields` is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct InsertSelect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
}

// ============================================================================
// WRITE OPERATIONS
// ============================================================================

/// Insert operation - inserts new records into a table.
///
/// Returned records follow input order within each channel: `values` first,
/// then `records_idmsgpack`.
///
/// Conflict handling: when `on_conflict` is `Some(InsertConflict)` with
/// `ConflictAction::Select`, an insert becomes an atomic get-or-create — a
/// row whose target columns match an existing row (via the named unique
/// index) is returned instead of inserted (nothing is written); otherwise the
/// record is inserted as usual. In implicit (non-interactive) batches a
/// commit-time unique violation on the target index is retried; explicit
/// transactions never retry and surface `unique_violation` as today.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InsertOp {
    /// Target table (optionally qualified with repo).
    pub insert_into: TableRef,

    /// Records to insert (format-agnostic; deserialized directly from wire).
    #[serde(
        serialize_with = "serialize_values",
        deserialize_with = "deserialize_values"
    )]
    pub values: Vec<QueryValue>,

    /// Each element is ONE record's id-keyed storage msgpack (the bytes
    /// `query_value_to_storage_bytes` emits). Used by the pass-through write
    /// path for fully-literal, client-interned records; records containing
    /// `$fn`/computed markers stay on `values`. Mutually-exclusive-per-record
    /// with `values` semantically; both may be present in one op (different
    /// records).
    ///
    /// Serializes as msgpack `bin` (not seq-of-u8) via `serde_bytes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub records_idmsgpack: Vec<ByteBuf>,

    /// Optional projection over the returned inserted records.
    ///
    /// Backward-compatible: when `None` (the default), inserted records
    /// come back unchanged. When `Some(InsertSelect { fields: Some(names) }),
    /// each returned row is restricted to the named fields.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<InsertSelect>,

    /// Optional conflict handling (atomic get-or-create). Backward-
    /// compatible: absent (`None`) on the wire by default, and the old
    /// serialized bytes are unchanged. See [`InsertConflict`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_conflict: Option<InsertConflict>,
}

/// Update operation - updates records matching a filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateOp {
    /// Target table (optionally qualified with repo).
    pub update: TableRef,

    /// Filter condition (all records if omitted).
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "where")]
    pub where_clause: Option<Filter>,

    /// Fields to update (partial) or full record (format-agnostic).
    #[serde(
        serialize_with = "serialize_value",
        deserialize_with = "deserialize_value"
    )]
    pub set: QueryValue,

    /// Optional select configuration for returning updated records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<UpdateSelect>,

    /// Optimistic concurrency control: when `Some(v)`, every row this
    /// operation would match must currently be at version `v` — if ANY
    /// matched row's committed version differs, the ENTIRE operation is
    /// rejected with a `version_conflict` error and NO row is modified (no
    /// partial application). `None` (default) disables the check — existing
    /// callers are unaffected.
    ///
    /// The version is the same `MvccStore::version_of` value surfaced by
    /// `QueryResult::versions` when `ReadQuery::with_version == true`.
    /// Combined with the existing SSI read-set contour (the executor
    /// registers each matched key as a tx read at `expected_version`), this
    /// closes the race window between the check and commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u64>,
}

/// Set operation - upsert by key (update if exists, insert if not).
///
/// Upsert has no `on_conflict` option: its semantics are already
/// "on conflict do update". Unlike [`InsertOp`] with
/// `ConflictAction::Select`, a concurrent commit-time unique violation on
/// the upsert key inside an implicit batch is retried (re-run merges into
/// the committed row); explicit transactions surface `unique_violation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetOp {
    /// Target table (optionally qualified with repo).
    pub set: TableRef,

    /// Key to match (id or unique field, format-agnostic).
    #[serde(
        serialize_with = "serialize_value",
        deserialize_with = "deserialize_value"
    )]
    pub key: QueryValue,

    /// Value to set (merged with existing on update, format-agnostic).
    #[serde(
        serialize_with = "serialize_value",
        deserialize_with = "deserialize_value"
    )]
    pub value: QueryValue,
}

/// Delete operation - deletes records matching a filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteOp {
    /// Target table (optionally qualified with repo).
    pub delete_from: TableRef,

    /// Filter condition (required for safety).
    #[serde(rename = "where")]
    pub where_clause: Filter,

    /// Optional RETURNING configuration. When `None`, no rows are returned
    /// (only `affected`). When `Some`, the matched-and-deleted rows are
    /// returned, optionally restricted to a field projection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<DeleteSelect>,

    /// Optimistic concurrency control — see [`UpdateOp::expected_version`].
    /// Same semantics: when `Some(v)`, every matched row must currently be
    /// at version `v` or the whole delete aborts with `version_conflict`
    /// and no row is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u64>,
}
