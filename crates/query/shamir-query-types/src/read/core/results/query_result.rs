//! QueryResult and QueryStats — query execution results.

use crate::ops::subscription_wire::SubscriptionResultValue;
use crate::ops::write::operand::DVal;
use crate::read::core::field_path::OpSlot;
use crate::read::ddl::DdlOpState;
use serde::de::{Deserializer, Error as DeError, Visitor};
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use shamir_types::types::record_id::RecordId;
use std::collections::BTreeMap;
use std::str::FromStr;

use super::query_record::QueryRecord;
use super::raw_scan;
use super::raw_value::RawQueryResultValueVisitor;
use crate::read::PaginationInfo;

/// Request-directed interpretation of the `QueryResult.value` wire slot.
///
/// These values intentionally have no common serialized discriminator: the
/// request determines which shape is valid, so decoding requires this kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryResultValueKind {
    /// CALL result encoded as a DVal (literal/reflection, never executable).
    Call,
    /// Nested sub-batch map keyed by unsigned operation slots.
    SubBatch,
    /// Ordered loop iterations, each a sub-batch map.
    Loop,
    /// Subscription grant union (tags 9 / 10).
    Grant,
}

/// Wire index of the `QueryResult::value` field in the indexed-keys wire map
/// (declaration order: receipt=0, records=1, stats=2, pagination=3, value=4).
const VALUE_WIRE_SLOT: u64 = 4;

/// Typed value carried in the row-14 `QueryResult.value` slot.
#[derive(Debug, Clone, PartialEq)]
pub enum QueryResultValue {
    /// Raw MessagePack value awaiting request-directed interpretation.
    Unresolved(rmpv::Value),
    /// Byte-preserving unresolved value: the EXACT MessagePack bytes of the
    /// original wire payload, retained unmodified from decode time.
    /// Produced ONLY by the raw-byte entry points
    /// ([`QueryResult::decode_preserving_value`] and the raw sub-batch / loop
    /// decode inside [`QueryResultValue::decode`]); generic
    /// `wire_decode::<QueryResult>` still yields [`QueryResultValue::Unresolved`]
    /// (lossy rmpv buffering) so existing ingress and tests are unchanged.
    /// [`QueryResultValue::resolve`] dispatches these exact bytes to
    /// [`QueryResultValue::decode`] — no re-encoding, so signed-positive
    /// markers reach the strict typed decoders with their original
    /// provenance and are refused there where identifiers require unsigned
    /// markers (§A), closing the laundering vector the contextual guards
    /// (e.g. rule member 12 `default: FilterValue::FieldRef` field paths,
    /// which the generic visitor does not arm) leave open.
    UnresolvedRaw(Vec<u8>),
    /// CALL result: dynamic values and reflective keys, never executable operands.
    Call(DVal),
    /// Child operation results, keyed by request-local operation slots.
    SubBatch(BTreeMap<OpSlot, QueryResult>),
    /// Ordered iteration results.
    Loop(Vec<BTreeMap<OpSlot, QueryResult>>),
    /// Reused subscription result grant value (tags 9 / 10).
    Grant(SubscriptionResultValue),
}

/// Field-level deserializer for `QueryResult::value`.
///
/// Only invoked when the key is present, so absence still yields `None` via
/// `#[serde(default)]`. A present nil becomes `Some(Unresolved(Nil))` instead
/// of conflating with absence.
fn nil_preserving_query_result_value<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<QueryResultValue>, D::Error> {
    struct NilPreservingVisitor;

    impl<'de> Visitor<'de> for NilPreservingVisitor {
        type Value = Option<QueryResultValue>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a query result value or nil")
        }

        fn visit_unit<E: DeError>(self) -> Result<Self::Value, E> {
            Ok(Some(QueryResultValue::Unresolved(rmpv::Value::Nil)))
        }

        fn visit_none<E: DeError>(self) -> Result<Self::Value, E> {
            Ok(Some(QueryResultValue::Unresolved(rmpv::Value::Nil)))
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Self::Value, D::Error> {
            QueryResultValue::deserialize(deserializer).map(Some)
        }
    }

    deserializer.deserialize_option(NilPreservingVisitor)
}

impl QueryResultValue {
    /// Resolve nested `SubBatch` / `Loop` children with caller-supplied
    /// context, invoked once per child together with its operation slot.
    /// Non-nested values resolve trivially.
    pub fn resolve_nested<F>(&mut self, mut resolver: F) -> Result<(), String>
    where
        F: FnMut(OpSlot, &mut QueryResult) -> Result<(), String>,
    {
        match self {
            Self::SubBatch(children) => {
                for (slot, child) in children.iter_mut() {
                    resolver(*slot, child)?;
                }
            }
            Self::Loop(batches) => {
                for batch in batches {
                    for (slot, child) in batch.iter_mut() {
                        resolver(*slot, child)?;
                    }
                }
            }
            Self::Unresolved(_) | Self::UnresolvedRaw(_) | Self::Call(_) | Self::Grant(_) => {}
        }
        Ok(())
    }

    /// Resolve a generic value with the result role supplied by its request.
    pub fn resolve(self, expected: QueryResultValueKind) -> Result<Self, String> {
        let raw = match self {
            Self::Unresolved(value) => value,
            Self::UnresolvedRaw(bytes) => {
                // Byte-preserving carrier: the ORIGINAL wire bytes are
                // dispatched to the strict typed decoder unchanged — no
                // re-encoding, so marker provenance is exact.
                return Self::decode(&bytes, expected);
            }
            other => {
                let matches = matches!(
                    (&other, expected),
                    (Self::Call(_), QueryResultValueKind::Call)
                        | (Self::SubBatch(_), QueryResultValueKind::SubBatch)
                        | (Self::Loop(_), QueryResultValueKind::Loop)
                        | (Self::Grant(_), QueryResultValueKind::Grant)
                );
                return if matches {
                    Ok(other)
                } else {
                    Err(format!(
                        "query result value does not match expected kind {expected:?}"
                    ))
                };
            }
        };
        // Wire deserialization checks marker provenance BEFORE buffering (see
        // `RawQueryResultValueVisitor`). Manually constructed or buffered
        // `Unresolved` values no longer retain that provenance; resolution
        // re-encodes them canonically here. Callers decoding wire bytes
        // should use `QueryResult::decode_preserving_value` on the original
        // bytes instead — its `UnresolvedRaw` carrier dispatches the exact
        // bytes here with no re-encoding.
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &raw).map_err(|error| error.to_string())?;
        Self::decode(&bytes, expected)
    }

    /// Decode a value payload from the ORIGINAL byte stream, only with the
    /// result role supplied by its request.
    ///
    /// Wire deserialization checks MessagePack marker provenance before
    /// buffering (see `RawQueryResultValueVisitor`); manually constructed or
    /// buffered `Unresolved` values no longer retain that provenance and
    /// `resolve` re-encodes them canonically. Callers decoding wire bytes
    /// should use this `decode(original_bytes, expected)` raw-byte path, which
    /// dispatches the original bytes directly to the strict decoder for the
    /// request kind: slot-map and loop payloads are split by the bounded raw
    /// scanner (`raw_scan`) and each child `QueryResult` is decoded from its
    /// own original bytes via `QueryResult::decode_preserving_value` (so
    /// nested children preserve their value payload bytes and duplicate
    /// slots are refused exactly as the previous typed `SlotMap` visitor
    /// did), while `Call` and `Grant` payloads decode through wire codecs
    /// that preserve identifier callbacks, validated by their own strict
    /// decoders.
    pub fn decode(bytes: &[u8], expected: QueryResultValueKind) -> Result<Self, String> {
        match expected {
            QueryResultValueKind::Call => {
                let value: DVal =
                    crate::wire::codec::wire_decode(bytes).map_err(|error| error.to_string())?;
                if contains_executable(&value) {
                    return Err("executable DVal is not valid in a row result value".to_owned());
                }
                Ok(Self::Call(value))
            }
            QueryResultValueKind::SubBatch => decode_slot_map(bytes).map(Self::SubBatch),
            QueryResultValueKind::Loop => decode_loop(bytes).map(Self::Loop),
            QueryResultValueKind::Grant => crate::wire::codec::wire_decode(bytes)
                .map(Self::Grant)
                .map_err(|error| error.to_string()),
        }
    }
}

fn contains_executable(value: &DVal) -> bool {
    match value {
        DVal::Executable(_) => true,
        DVal::Array(values) => values.iter().any(contains_executable),
        DVal::Map(values) => values.values().any(contains_executable),
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        | DVal::Uint(_)
        | DVal::Float(_)
        | DVal::Binary(_)
        | DVal::String(_)
        | DVal::ReflectiveKey { .. } => false,
    }
}

fn decode_slot_map(bytes: &[u8]) -> Result<BTreeMap<OpSlot, QueryResult>, String> {
    // Raw slot-map decode: each child QueryResult is decoded from its OWN
    // original bytes via `decode_preserving_value`, so nested children
    // preserve their value payload bytes too (no re-encoding anywhere in
    // the chain). Duplicate slots are refused, matching the previous typed
    // `SlotMap` visitor.
    raw_scan::scan_toplevel(bytes).map_err(|error| error.to_string())?;
    let entries = raw_scan::map_entries(bytes, 0).map_err(|error| error.to_string())?;
    let mut values = BTreeMap::new();
    for entry in entries {
        let child =
            QueryResult::decode_preserving_value(&bytes[entry.value_start..entry.value_end])?;
        if values.insert(OpSlot(entry.key_value), child).is_some() {
            return Err("duplicate operation slot".to_owned());
        }
    }
    Ok(values)
}

fn decode_loop(bytes: &[u8]) -> Result<Vec<BTreeMap<OpSlot, QueryResult>>, String> {
    // Raw array-of-slot-maps decode; every iteration's children preserve
    // their own value bytes via `decode_slot_map`.
    raw_scan::scan_toplevel(bytes).map_err(|error| error.to_string())?;
    let elements = raw_scan::array_elements(bytes, 0).map_err(|error| error.to_string())?;
    elements
        .into_iter()
        .map(|(start, end)| decode_slot_map(&bytes[start..end]))
        .collect()
}

impl Serialize for QueryResultValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Unresolved(_) | Self::UnresolvedRaw(_) => Err(serde::ser::Error::custom(
                "unresolved query result values must be resolved before serialization",
            )),
            Self::Call(value) => {
                if contains_executable(value) {
                    return Err(serde::ser::Error::custom(
                        "executable DVal is not valid in a row result value",
                    ));
                }
                value.serialize(serializer)
            }
            Self::SubBatch(value) => value.serialize(serializer),
            Self::Loop(value) => value.serialize(serializer),
            Self::Grant(value) => value.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for QueryResultValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Raw visitor: map keys are inspected from serde callbacks BEFORE any
        // rmpv conversion, so signed-integer key markers are rejected at the
        // point of observation (see `RawQueryResultValueVisitor`).
        deserializer
            .deserialize_any(RawQueryResultValueVisitor::value_visitor())
            .map(Self::Unresolved)
    }
}

/// Plan type chosen by the read planner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PlanType {
    /// Keyset-seek via sorted index (Pagination::After).
    KeysetSeek,
    /// ORDER BY + LIMIT K fast path via sorted index.
    OrderLimitFast,
    /// Index2 accelerated path (FTS / functional / vector).
    Index2,
    /// BTree index equality / In scan.
    IndexScan,
    /// Sorted index range scan (Between / Gte / Lte / Gt / Lt).
    SortedIndexScan,
    /// Range predicate extracted from AND filter + sorted index.
    AndRangeIndexScan,
    /// Counter shortcut (COUNT(*) without WHERE).
    CounterShortcut,
    /// MIN/MAX aggregate via sorted index.
    MinMaxIndex,
    /// Full table scan (streaming / collecting / counting).
    FullScan,
}

/// EXPLAIN plan preview — returned when `ReadQuery::explain == true`.
///
/// Contains the plan the planner WOULD choose, without materialising
/// any rows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplainPlan {
    /// Which execution strategy the planner selected.
    pub plan_type: PlanType,
    /// Name of the index used (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub index_used: Option<String>,
    /// Estimated records to scan (when the planner knows before execution).
    /// `None` when the estimate is unavailable without materialisation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_rows: Option<u64>,
}

/// Query execution statistics
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QueryStats {
    /// Was an index used?
    pub index_used: Option<String>,
    /// Number of records scanned
    pub records_scanned: u64,
    /// Number of records returned
    pub records_returned: u64,
    /// Execution time in microseconds
    pub execution_time_us: u64,
}

/// A single record that failed to decode during a scan — reported instead
/// of silently dropped from the result set.
///
/// The row is still skipped from `QueryResult::records` (unchanged
/// behaviour); this struct only makes that skip visible to the caller
/// instead of the result count silently coming up one row short.
///
/// Wire shape: `{ "table": <str>, "id": <str> }` — `id` is the record's
/// base58 string form (via `RecordId::to_string`/`FromStr`), the SAME
/// convention every other `RecordId` uses on the wire (e.g.
/// `InsertedRecord`'s `_id`, and a read result row's own `_id` field) —
/// NOT raw msgpack bytes, despite `RecordId`'s own derived `Serialize`
/// impl emitting `bin`. The Rust-side field stays typed as `RecordId` for
/// ergonomic call sites; only the wire encoding is customised.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CorruptRecordRef {
    /// Name of the table the corrupt record belongs to.
    pub table: String,
    /// The record's id (still resolvable even though its VALUE failed to
    /// decode — ids are read independently of the value payload). Encoded
    /// on the wire as a base58 string (see struct doc comment), not raw
    /// bytes.
    #[serde(with = "id_as_base58_string")]
    pub id: RecordId,
}

/// Custom (de)serialization for `CorruptRecordRef::id` — base58 string on
/// the wire, typed `RecordId` in Rust. Mirrors `InsertedRecord`'s
/// `id.to_string()` convention (`crates/query/shamir-query-types/src/write/
/// inserted_record.rs`) rather than `RecordId`'s own derived `Serialize`
/// (which emits raw msgpack `bin`).
mod id_as_base58_string {
    use super::{DeError, Deserializer, FromStr, RecordId, Serializer};
    use serde::Deserialize;

    pub fn serialize<S: Serializer>(id: &RecordId, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(id)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<RecordId, D::Error> {
        let s = String::deserialize(deserializer)?;
        RecordId::from_str(&s).map_err(DeError::custom)
    }
}

/// Query result
///
/// Derives `Default` (F-10, #800) so that adding a field here does not force
/// hand-editing every one of the ~90 existing `QueryResult { .. }` literal
/// construction sites scattered across the workspace — every field already
/// has a natural `Default` (`Vec::new()`, `None`, `false`), so this derive is
/// purely mechanical, not a behavioural change.
///
/// `value` requires request-directed interpretation. Consequently the derived
/// deserializer cannot decode a result-bearing `QueryResult`; callers must
/// decode the value payload separately with `QueryResultValue::decode`.
///
/// `#[non_exhaustive]`: result metadata grows (new optional sections), so
/// downstream code must construct via [`QueryResult::default`] plus the
/// `with_*` builders instead of struct literals; field reads stay direct.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct QueryResult {
    /// Known implicit commit outcome, retained even when row data is suppressed.
    /// The position is scoped to the write alias's repository, never a retry signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<crate::batch::TransactionInfo>,
    /// Result records.
    pub records: Vec<QueryRecord>,
    /// Execution statistics
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<QueryStats>,
    /// Pagination metadata (present when pagination was used)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pagination: Option<PaginationInfo>,
    /// Typed result value. Generic deserialization preserves raw MessagePack
    /// until the caller supplies the request-directed value kind.
    /// `None` and `Some(Unresolved(Nil))` remain distinct: a present nil is
    /// decoded as `Some(Unresolved(Nil))` (absence stays `None`), while
    /// serialization keeps its skip-none behaviour.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "nil_preserving_query_result_value"
    )]
    pub value: Option<QueryResultValue>,
    /// EXPLAIN plan preview (present only when `ReadQuery::explain == true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explain: Option<ExplainPlan>,
    /// Conditional-execution status (Epic03/B, #645): `true` when this
    /// alias's op did NOT run — either its own `when` evaluated `false`, or
    /// it was cascade-skipped because a `DataFlow`/`Both`-provenance
    /// dependency was itself skipped. `false` (the default, omitted from
    /// the wire) means the op executed normally; existing peers that don't
    /// know this field never observe it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skipped: bool,
    /// Per-record version, index-aligned with `records` (i.e.
    /// `versions[i]` is the version of `records[i]`). `Some` only when the
    /// originating `ReadQuery::with_version == true`; `None`/omitted
    /// otherwise (backward-compatible — existing peers that don't ask for
    /// versions never see this field).
    ///
    /// The version is the canonical per-key committed version reported by
    /// `MvccStore::version_of` (the same source SSI read-set validation
    /// uses). A client captures this value, mutates conditionally, and
    /// supplies it back as `UpdateOp`/`DeleteOp::expected_version` for
    /// optimistic concurrency control (CAS). Paths that cannot
    /// structurally attribute a single record version to a result row
    /// (aggregates, ORDER BY / DISTINCT which reorder rows after the
    /// version is read, or tables without an MVCC backing store) leave
    /// this field `None` even when `with_version == true` — opt-in
    /// assistance, never a correctness contract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub versions: Option<Vec<u64>>,
    /// Records that failed to decode during this scan — dropped from
    /// `records`, but reported here as `(table, id)` pairs instead of
    /// silently vanishing. Empty (and omitted from the wire) on the common
    /// case where nothing was corrupt.
    ///
    /// SDK note (F-22, #815): `crates/client/shamir-client` and `shamir-sdk` return
    /// this exact `QueryResult` type directly (no separate "SDK response"
    /// wrapper struct) — any Rust consumer already has direct, typed field
    /// access to `result.corrupt_records` / `CorruptRecordRef` with no
    /// additional plumbing. The TypeScript SDK mirrors this shape as
    /// `CorruptRecordRef` / `QueryResult.corrupt_records` in
    /// `crates/client/shamir-client-ts/src/core/types/batch.ts`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corrupt_records: Vec<CorruptRecordRef>,
    /// DDL operation ID for recoverable DDL operations (minted by the server).
    ///
    /// Present only for DDL ops that have crash-recovery tombstones (e.g.,
    /// `DROP INDEX` / `RENAME INDEX`). The client uses this to poll the
    /// operation's status via `DbRequest::GetDdlOpStatus` — especially
    /// important for crash-recovered ops where the synchronous response was
    /// lost or never sent.
    ///
    /// Backward-compatible: `#[serde(default, skip_serializing_if = "Option::is_none")]`
    /// → old peers never see this field.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::wire::record_id_string::option"
    )]
    pub op_id: Option<RecordId>,
    /// DDL operation status (populated for the synchronous `Succeeded` case).
    ///
    /// This field is authoritative ONLY for the inline-succeeded common case.
    /// For crash-recovered operations, the client MUST poll via `op_id` and
    /// `DbRequest::GetDdlOpStatus` to see `SucceededViaCrashRecovery` — the
    /// synchronous response (if any) does NOT carry that state.
    ///
    /// Backward-compatible: `#[serde(default, skip_serializing_if = "Option::is_none")]`
    /// → old peers never see this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ddl_status: Option<DdlOpState>,
}

impl QueryResult {
    /// Sets `receipt` — known implicit commit outcome.
    pub fn with_receipt(mut self, receipt: Option<crate::batch::TransactionInfo>) -> Self {
        self.receipt = receipt;
        self
    }
    /// Sets `records` — the result records.
    pub fn with_records(mut self, records: Vec<QueryRecord>) -> Self {
        self.records = records;
        self
    }
    /// Pushes one result record, preserving order.
    pub fn with_record(mut self, record: QueryRecord) -> Self {
        self.records.push(record);
        self
    }
    /// Sets `stats` — execution statistics.
    pub fn set_stats(mut self, stats: Option<QueryStats>) -> Self {
        self.stats = stats;
        self
    }
    /// Sets `value` — the typed result value.
    pub fn set_value(mut self, value: Option<QueryResultValue>) -> Self {
        self.value = value;
        self
    }
    /// Sets `explain` — EXPLAIN plan preview.
    pub fn set_explain(mut self, explain: Option<ExplainPlan>) -> Self {
        self.explain = explain;
        self
    }
    /// Sets `skipped` — conditional-execution status (Epic03/B, #645).
    pub fn with_skipped(mut self, skipped: bool) -> Self {
        self.skipped = skipped;
        self
    }
    /// Sets `op_id` — DDL operation ID for recoverable DDL operations.
    pub fn with_op_id(mut self, op_id: Option<RecordId>) -> Self {
        self.op_id = op_id;
        self
    }
    /// Sets `ddl_status` — DDL operation status for the synchronous succeeded case.
    pub fn with_ddl_status(mut self, ddl_status: Option<DdlOpState>) -> Self {
        self.ddl_status = ddl_status;
        self
    }
}

impl QueryResult {
    /// Raw-byte decode entrypoint: decodes a `QueryResult` from the ORIGINAL
    /// wire bytes and preserves the exact bytes of the `value` payload in
    /// [`QueryResultValue::UnresolvedRaw`] instead of buffering them into
    /// `rmpv::Value`.
    ///
    /// Pipeline (no mutation before validation):
    /// 1. a bounded raw scanner ([`raw_scan`]) validates the ENTIRE buffer:
    ///    well-formedness, depth cap (1024), strict wire keys (unsigned
    ///    integer / string / BIN markers only), and absence of trailing
    ///    bytes;
    /// 2. the generic typed decode runs on the same ORIGINAL bytes (strict
    ///    identifiers, marker-provenance value guards);
    /// 3. only then is the value slot overwritten with the exact payload
    ///    bytes located at wire slot 4 in the top-level indexed map (the
    ///    slot is located by scanning unsigned keys; duplicates and
    ///    non-unsigned keys are refused).
    ///
    /// Nested `SubBatch` / `Loop` children preserve their own value bytes:
    /// [`QueryResultValue::decode`] decodes each child from its own original
    /// span with this same entrypoint. Resolve afterwards with
    /// [`QueryResult::resolve_value`] / [`QueryResultValue::resolve`], which
    /// dispatch the preserved bytes to [`QueryResultValue::decode`] directly
    /// — the request supplies the kind exactly as before.
    pub fn decode_preserving_value(bytes: &[u8]) -> Result<Self, String> {
        raw_scan::scan_toplevel(bytes).map_err(|error| error.to_string())?;
        let entries = raw_scan::map_entries(bytes, 0).map_err(|error| error.to_string())?;
        let value_payload = entries
            .iter()
            .find(|entry| entry.key_value == VALUE_WIRE_SLOT)
            .map(|entry| &bytes[entry.value_start..entry.value_end]);
        let mut result: QueryResult =
            crate::wire::codec::wire_decode(bytes).map_err(|error| error.to_string())?;
        if let Some(payload) = value_payload {
            result.value = Some(QueryResultValue::UnresolvedRaw(payload.to_vec()));
        }
        Ok(result)
    }

    /// Resolve the value using the result role supplied by its request.
    ///
    /// If resolution fails, the original value is retained unchanged.
    ///
    /// Wire deserialization checks MessagePack marker provenance before
    /// buffering; manually constructed or buffered `Unresolved` values no
    /// longer retain that provenance and `resolve` re-encodes them
    /// canonically. Callers holding the original wire bytes must decode via
    /// [`QueryResult::decode_preserving_value`] instead; its
    /// [`QueryResultValue::UnresolvedRaw`] carrier resolves here by
    /// dispatching the exact bytes with no re-encoding.
    pub fn resolve_value(&mut self, expected: QueryResultValueKind) -> Result<(), String> {
        if let Some(value) = &self.value {
            let resolved = value.clone().resolve(expected)?;
            self.value = Some(resolved);
        }
        Ok(())
    }

    /// Create a `QueryResult` with only a `value` field set (function/procedure return values).
    ///
    /// All other fields are set to their defaults: empty records, no stats, no pagination,
    /// no explain, not skipped, no versions, no corrupt records.
    pub fn with_value(value: QueryResultValue) -> Self {
        Self {
            receipt: None,
            records: Vec::new(),
            stats: None,
            pagination: None,
            value: Some(value),
            explain: None,
            skipped: false,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }

    /// Create a `QueryResult` with only an `explain` field set (EXPLAIN queries).
    ///
    /// All other fields are set to their defaults: empty records, no stats, no pagination,
    /// no value, not skipped, no versions, no corrupt records.
    pub fn with_explain(plan: ExplainPlan) -> Self {
        Self {
            receipt: None,
            records: Vec::new(),
            stats: None,
            pagination: None,
            value: None,
            explain: Some(plan),
            skipped: false,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }

    /// Create a `QueryResult` with `records` and `stats` set.
    ///
    /// Use builder methods to optionally add pagination, versions, or corrupt records:
    /// ```ignore
    /// QueryResult::with_stats(records, stats)
    ///     .with_pagination(pagination)
    ///     .with_versions(versions)
    /// ```
    pub fn with_stats(records: Vec<QueryRecord>, stats: QueryStats) -> Self {
        Self {
            receipt: None,
            records,
            stats: Some(stats),
            pagination: None,
            value: None,
            explain: None,
            skipped: false,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }

    /// Create a `QueryResult` with only `records` set (minimal result).
    ///
    /// All other fields are set to their defaults. This is primarily useful for test fixtures.
    pub fn records_only(records: Vec<QueryRecord>) -> Self {
        Self {
            receipt: None,
            records,
            stats: None,
            pagination: None,
            value: None,
            explain: None,
            skipped: false,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }

    /// Builder method: set `pagination` field.
    pub fn with_pagination(mut self, pagination: Option<PaginationInfo>) -> Self {
        self.pagination = pagination;
        self
    }

    /// Builder method: set `versions` field.
    pub fn with_versions(mut self, versions: Option<Vec<u64>>) -> Self {
        self.versions = versions;
        self
    }

    /// Builder method: set `corrupt_records` field.
    pub fn with_corrupt_records(mut self, corrupt_records: Vec<CorruptRecordRef>) -> Self {
        self.corrupt_records = corrupt_records;
        self
    }

    /// Create a `QueryResult` for a skipped operation (`skipped: true`).
    ///
    /// All other fields are set to their defaults: empty records, no stats, no pagination,
    /// no value, no explain, no versions, no corrupt records.
    pub fn skipped() -> Self {
        Self {
            receipt: None,
            records: Vec::new(),
            stats: None,
            pagination: None,
            value: None,
            explain: None,
            skipped: true,
            versions: None,
            corrupt_records: Vec::new(),
            op_id: None,
            ddl_status: None,
        }
    }
}
