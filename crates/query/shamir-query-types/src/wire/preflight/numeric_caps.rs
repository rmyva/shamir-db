//! Numeric-alias preflight walker over raw MessagePack request bodies
//! (brief #217, item 3).
//!
//! Given the raw bytes of a *numeric* body (root grammar: a one-entry
//! external-enum map `{unsigned DbRequest id: payload}` or a bare unsigned
//! unit id), this module walks the protocol schema-context to every
//! alias/repo/return-only collection and enforces
//! `BatchLimits::CEILING.max_queries` occurrences per collection:
//!
//! - `BatchRequest` numeric field 7 (`queries`): a map of unsigned
//!   operation-slot -> `QueryEntry`; every raw occurrence counts toward the
//!   cap, which is enforced before the entry's value is read. Duplicate wire
//!   keys are NOT refused here: the typed top-level `TMap` collapses them,
//!   so this wire counter is the network boundary (see
//!   `preflight_hostile_tests::q302_huge_duplicate_map_and_alias_array_terminate_fast`).
//! - `SubBatchOp` numeric field 1 (`bind`): a map of unsigned binding slot ->
//!   `FilterValue`; occurrences are capped and duplicates refused before the
//!   value is walked.
//! - `BatchRequest` numeric field 9 (`return_only`): nil/absent or an array
//!   of alias strings; every element counts.
//!
//! Retired members are REFUSED at the raw layer before any typed decode:
//! `BatchRequest` numeric fields 11 (`interner_epochs`) and 12
//! (`result_encoding`) are tombstoned ambient-name channels (FK1 §B) and
//! yield [`NumericPreflightError::Malformed`]; member 13 (`scopes`) is the
//! scope table, walked as an array of `[repo: str, incarnation: exact
//! BIN16]` tuples. GetRecord's `key`, every scope incarnation, every
//! `InsertOp.records_idmsgpack` row element, and `SubscriptionPush.data`
//! are checked here as raw MessagePack BIN markers (scope incarnations: bin8
//! of exactly 16 payload bytes; rows and push data: bin8/16/32 of any
//! length): rmp-serde's `deserialize_any` cannot prove marker provenance
//! (an invalid-UTF-8 STR falls back to the same `visit_bytes` callback as a
//! genuine BIN), so the marker type is enforced on the raw bytes before the
//! typed decoder runs.
//! The count resets for each collection and for each nested batch: the walk
//! follows `BatchOp` ids 66 (`Batch` -> `SubBatchOp` field 0) and 67
//! (`ForEach` -> `ForEachOp` field 2) into nested `BatchRequest`s. `ForEachOp` fields `over` and `bind_row` are skipped and
//! never descended into; all other fields and ops, and all
//! user record-data maps are structurally skipped — their keys are never
//! interpreted as protocol IDs.
//!
//! Ordering guarantee: on a collection map, the alias/repo key is parsed as a
//! complete MessagePack string, the occurrence counter is incremented, and an
//! over-cap entry is rejected **before** that entry's value is read. A
//! truncated duplicate-key flood therefore yields
//! [`NumericPreflightError::AliasCapExceeded`] rather than
//! [`NumericPreflightError::Truncated`].
//!
//! Protocol maps are parsed only with unsigned id markers
//! (`read_unsigned_id`); non-unsigned keys are typed
//! [`NumericPreflightError::Malformed`]. Duplicate known field IDs are
//! rejected; unknown struct IDs and unknown enum variant payloads are
//! structurally skipped (the typed strict decoder remains the authority for
//! type-specific unknown IDs), and a second entry in a root/`BatchOp`
//! external-enum map is [`NumericPreflightError::Malformed`].
//!
//! The combined cap+depth helper (`validate_numeric_request_caps`) keeps its
//! original public semantics for standalone callers and runs its own raw walk;
//! the shared request entry calls the alias-only helper after its single
//! whole-body raw walk, so no second raw pass occurs there.
//!
//! Depth is a single physical ledger from the body root: every structurally
//! skipped subtree uses `skip_value_at_depth` with the owning schema depth.

use crate::batch::batch_limits::BatchLimits;

use std::collections::BTreeSet;

use super::raw_cursor::{
    read_frame, read_unsigned_id, skip_value_at_depth, walk_filter_value, walk_raw_body, Frame,
    RawCursor, RawCursorError, MAX_RAW_WIRE_DEPTH,
};

/// Alias-entry ceiling: `BatchLimits::CEILING.max_queries`.
const MAX_ALIAS_ENTRIES: usize = BatchLimits::CEILING.max_queries;

/// Which capped collection rejected a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AliasCollection {
    /// `BatchRequest.queries` alias map (field 7).
    Queries,
    /// `BatchRequest.interner_epochs` repo-name map (field 11).
    ///
    /// RETIRED (FK1 §B): member 11 is a tombstone and is refused outright
    /// by the walker; the variant remains only so legacy diagnostics and
    /// existing callers keep compiling until the retirement lands fully.
    InternerEpochs,
    /// `BatchRequest.return_only` alias array (field 9).
    ReturnOnly,
    /// `SubBatchOp.bind` slot-keyed map (field 1).
    Bind,
}

impl core::fmt::Display for AliasCollection {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let msg = match self {
            AliasCollection::Queries => "queries",
            AliasCollection::InternerEpochs => "interner_epochs",
            AliasCollection::ReturnOnly => "return_only",
            AliasCollection::Bind => "bind",
        };
        f.write_str(msg)
    }
}

/// Why a numeric request body was refused by the preflight walkers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NumericPreflightError {
    /// A capped collection declared its 1001st alias/repo/element occurrence.
    /// Raised before that entry's value is read.
    AliasCapExceeded(AliasCollection),
    /// MessagePack container nesting exceeded
    /// `MAX_RAW_WIRE_DEPTH`.
    DepthExceeded,
    /// A marker, header, or declared payload extends past the frame.
    Truncated,
    /// A non-unsigned protocol-map key, a duplicate known field id, a second
    /// external-enum entry, a wrong container shape at a schema position, a
    /// malformed marker, or trailing bytes.
    Malformed,
}

/// Why the alias walk refused a numeric request body.
///
/// [`AliasWalkError::Raw`] carries the refusals the typed strict decoder
/// cannot reproduce itself: retired tombstones and raw MessagePack BIN
/// marker provenance (rmp-serde routes an invalid-UTF-8 STR to the same
/// serde bytes callback as a genuine BIN). [`AliasWalkError::Typed`]
/// carries schema-shape refusals the typed strict decode is the authority
/// for; `decode_db_request` defers to it, keeping the raw class only when
/// the typed decoder accepts the bytes.
pub(super) enum AliasWalkError {
    Cap(AliasCollection),
    Raw(NumericPreflightError),
    Typed(NumericPreflightError),
}

impl AliasWalkError {
    fn flat(self) -> NumericPreflightError {
        match self {
            AliasWalkError::Cap(collection) => NumericPreflightError::AliasCapExceeded(collection),
            AliasWalkError::Raw(error) | AliasWalkError::Typed(error) => error,
        }
    }
}

/// Structural read errors inside the schema walk: the typed strict decode
/// reproduces them (or, when unreachable, the decode-entry fallback keeps
/// the raw class).
fn typed(error: RawCursorError) -> AliasWalkError {
    AliasWalkError::Typed(NumericPreflightError::from(error))
}

/// Raw-only refusals the typed decoder cannot reproduce.
fn raw(error: RawCursorError) -> AliasWalkError {
    AliasWalkError::Raw(NumericPreflightError::from(error))
}

impl From<RawCursorError> for NumericPreflightError {
    fn from(error: RawCursorError) -> Self {
        match error {
            RawCursorError::Truncated => NumericPreflightError::Truncated,
            RawCursorError::Malformed => NumericPreflightError::Malformed,
            RawCursorError::DepthExceeded => NumericPreflightError::DepthExceeded,
        }
    }
}

impl core::fmt::Display for NumericPreflightError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            NumericPreflightError::AliasCapExceeded(collection) => write!(
                f,
                "{collection} exceeds the {MAX_ALIAS_ENTRIES}-entry alias cap"
            ),
            NumericPreflightError::DepthExceeded => write!(
                f,
                "messagepack container nesting exceeds raw wire depth bound ({MAX_RAW_WIRE_DEPTH})"
            ),
            NumericPreflightError::Truncated => f.write_str("truncated messagepack frame"),
            NumericPreflightError::Malformed => f.write_str("malformed numeric request shape"),
        }
    }
}

impl std::error::Error for NumericPreflightError {}

/// Declaration-position wire IDs for the numeric request grammar, pinned by
/// the `id_table_tests` snapshot test against
/// `docs/guide-docs/client-server-protocol-spec/wire-dictionary.json`.
#[allow(dead_code)]
pub(crate) struct IdTable {
    /// `DbRequest::Ping` external variant declaration index (bare unit id).
    pub(crate) db_request_ping: u64,
    /// `DbRequest::Execute` external variant declaration index.
    pub(crate) db_request_execute: u64,
    /// `DbRequest::TxExecute` external variant declaration index.
    pub(crate) db_request_tx_execute: u64,
    /// `DbRequest::Execute` payload `query_version` field id.
    pub(crate) execute_query_version_field: u64,
    /// `DbRequest::Execute` payload `db` field id.
    pub(crate) execute_db_field: u64,
    /// `DbRequest::Execute` payload `batch` field id.
    pub(crate) execute_batch_field: u64,
    /// `DbRequest::TxExecute` payload `query_version` field id.
    pub(crate) tx_execute_query_version_field: u64,
    /// `DbRequest::TxExecute` payload `db` field id.
    pub(crate) tx_execute_db_field: u64,
    /// `DbRequest::TxExecute` payload `tx_handle` field id.
    pub(crate) tx_execute_tx_handle_field: u64,
    /// `DbRequest::TxExecute` payload `batch` field id.
    pub(crate) tx_execute_batch_field: u64,
    /// `BatchRequest.id` field id.
    pub(crate) batch_request_id: u64,
    /// `BatchRequest.name` field id.
    pub(crate) batch_request_name: u64,
    /// `BatchRequest.transactional` field id.
    pub(crate) batch_request_transactional: u64,
    /// `BatchRequest.isolation` field id.
    pub(crate) batch_request_isolation: u64,
    /// `BatchRequest.durability` field id.
    pub(crate) batch_request_durability: u64,
    /// `BatchRequest.index_visibility` field id.
    pub(crate) batch_request_index_visibility: u64,
    /// `BatchRequest.visibility_wait` field id.
    pub(crate) batch_request_visibility_wait: u64,
    /// `BatchRequest.queries` field id.
    pub(crate) batch_request_queries: u64,
    /// `BatchRequest.return_all` field id.
    pub(crate) batch_request_return_all: u64,
    /// `BatchRequest.return_only` field id.
    pub(crate) batch_request_return_only: u64,
    /// `BatchRequest.limits` field id.
    pub(crate) batch_request_limits: u64,
    /// Retired `BatchRequest.interner_epochs` tombstone id (refused).
    pub(crate) batch_request_interner_epochs: u64,
    /// Retired `BatchRequest.result_encoding` tombstone id (refused).
    pub(crate) batch_request_result_encoding: u64,
    /// `BatchRequest.scopes` field id (outermost batch only; FK1 §B.6).
    pub(crate) batch_request_scopes: u64,
    /// `DbRequest::CreateCursor` external variant declaration index.
    pub(crate) db_request_create_cursor: u64,
    /// `DbRequest::GetRecord` external variant declaration index.
    pub(crate) db_request_get_record: u64,
    /// `CreateCursor` payload `query_version` field id.
    pub(crate) create_cursor_query_version_field: u64,
    /// `CreateCursor` payload `db` field id.
    pub(crate) create_cursor_db_field: u64,
    /// `CreateCursor` payload `query` field id.
    pub(crate) create_cursor_query_field: u64,
    /// `CreateCursor` payload `page_size` field id.
    pub(crate) create_cursor_page_size_field: u64,
    /// `CreateCursor` payload `scopes` field id.
    pub(crate) create_cursor_scopes_field: u64,
    /// `GetRecord` payload `db` field id.
    pub(crate) get_record_db_field: u64,
    /// `GetRecord` payload `repo` field id.
    pub(crate) get_record_repo_field: u64,
    /// `GetRecord` payload `table` field id.
    pub(crate) get_record_table_field: u64,
    /// `GetRecord` payload `key` field id (exact BIN16).
    pub(crate) get_record_key_field: u64,
    /// `GetRecord` payload `scopes` field id.
    pub(crate) get_record_scopes_field: u64,
    /// `QueryEntry.op` field id.
    pub(crate) query_entry_op: u64,
    /// `QueryEntry.return_result` field id.
    pub(crate) query_entry_return_result: u64,
    /// `QueryEntry.after` field id.
    pub(crate) query_entry_after: u64,
    /// `QueryEntry.when` field id.
    pub(crate) query_entry_when: u64,
    /// `QueryEntry.abort_on_skip` field id.
    pub(crate) query_entry_abort_on_skip: u64,
    /// `BatchOp::Insert` external variant declaration index.
    pub(crate) batch_op_insert: u64,
    /// `BatchOp::Batch` external variant declaration index.
    pub(crate) batch_op_batch: u64,
    /// `BatchOp::ForEach` external variant declaration index.
    pub(crate) batch_op_for_each: u64,
    /// `BatchOp::CancelTx` external variant declaration index.
    pub(crate) batch_op_cancel_tx: u64,
    /// `InsertOp.insert_into` field id.
    pub(crate) insert_op_insert_into: u64,
    /// Retired `InsertOp.values` field id (tombstone; never reused).
    pub(crate) insert_op_values_tombstone: u64,
    /// `InsertOp.records_idmsgpack` field id (raw BIN row array).
    pub(crate) insert_op_records_idmsgpack: u64,
    /// `InsertOp.select` field id.
    pub(crate) insert_op_select: u64,
    /// `InsertOp.on_conflict` field id.
    pub(crate) insert_op_on_conflict: u64,
    /// `SubscriptionPush.kind` field id.
    pub(crate) subscription_push_kind: u64,
    /// `SubscriptionPush.sub` field id.
    pub(crate) subscription_push_sub: u64,
    /// `SubscriptionPush.seq` field id.
    pub(crate) subscription_push_seq: u64,
    /// `SubscriptionPush.data` field id (raw BIN marker, any width).
    pub(crate) subscription_push_data: u64,
    /// `SubscriptionPush.gap_at` field id.
    pub(crate) subscription_push_gap_at: u64,
    /// `FilterValue::Int` external variant declaration index.
    pub(crate) filter_value_int: u64,
    /// `SubBatchOp.batch` field id.
    pub(crate) sub_batch_op_batch: u64,
    /// `SubBatchOp.bind` field id.
    pub(crate) sub_batch_op_bind: u64,
    /// `ForEachOp.over` field id.
    pub(crate) foreach_over: u64,
    /// `ForEachOp.bind_row` field id.
    pub(crate) foreach_bind_row: u64,
    /// `ForEachOp.batch` field id.
    pub(crate) foreach_op_batch: u64,
}

/// The one ID table; every protocol id used by the walker lives here.
pub(crate) const IDS: IdTable = IdTable {
    db_request_ping: 0,
    db_request_execute: 2,
    db_request_tx_execute: 5,
    execute_query_version_field: 0,
    execute_db_field: 1,
    execute_batch_field: 2,
    tx_execute_query_version_field: 0,
    tx_execute_db_field: 1,
    tx_execute_tx_handle_field: 2,
    tx_execute_batch_field: 3,
    batch_request_id: 0,
    batch_request_name: 1,
    batch_request_transactional: 2,
    batch_request_isolation: 3,
    batch_request_durability: 4,
    batch_request_index_visibility: 5,
    batch_request_visibility_wait: 6,
    batch_request_queries: 7,
    batch_request_return_all: 8,
    batch_request_return_only: 9,
    batch_request_limits: 10,
    batch_request_interner_epochs: 11,
    batch_request_result_encoding: 12,
    batch_request_scopes: 13,
    db_request_create_cursor: 17,
    db_request_get_record: 22,
    create_cursor_query_version_field: 0,
    create_cursor_db_field: 1,
    create_cursor_query_field: 2,
    create_cursor_page_size_field: 3,
    create_cursor_scopes_field: 4,
    get_record_db_field: 0,
    get_record_repo_field: 1,
    get_record_table_field: 2,
    get_record_key_field: 3,
    get_record_scopes_field: 4,
    query_entry_op: 0,
    query_entry_return_result: 1,
    query_entry_after: 2,
    query_entry_when: 3,
    query_entry_abort_on_skip: 4,
    batch_op_insert: 1,
    batch_op_batch: 66,
    batch_op_for_each: 67,
    batch_op_cancel_tx: 89,
    insert_op_insert_into: 0,
    insert_op_values_tombstone: 1,
    insert_op_records_idmsgpack: 2,
    insert_op_select: 3,
    insert_op_on_conflict: 4,
    subscription_push_kind: 0,
    subscription_push_sub: 1,
    subscription_push_seq: 2,
    subscription_push_data: 3,
    subscription_push_gap_at: 4,
    sub_batch_op_batch: 0,
    sub_batch_op_bind: 1,
    foreach_over: 0,
    foreach_bind_row: 1,
    foreach_op_batch: 2,
    filter_value_int: 2,
};

/// What the walker does with a known protocol struct field.
#[derive(Clone, Copy)]
pub(super) enum FieldAction {
    /// Structurally skip the value (data, never a protocol id source).
    Skip,
    /// Descend into a nested `BatchRequest`.
    Batch,
    /// Count the alias-keyed queries map and descend each `QueryEntry`.
    Queries,
    /// Count the return-only alias array.
    ReturnOnly,
    /// Count the bind map and walk each `FilterValue`.
    Bind,
    /// Refuse a retired tombstone member outright (never skip as unknown).
    Retired,
    /// Walk the scopes table: array of `[repo: str, incarnation: BIN16]`.
    Scopes,
    /// Require an exact raw MessagePack BIN marker of exactly 16 bytes.
    Bin16,
    /// Require every element of the array to be a raw MessagePack BIN marker
    /// (bin8/bin16/bin32, any length).
    BinRows,
    /// Require a raw MessagePack BIN marker (bin8/bin16/bin32, any length).
    BinAny,
    /// Descend into the `BatchOp` external-enum map.
    Op,
}

/// Full schema field tables for every traversed protocol struct. Every
/// schema-known id appears exactly once, with [`FieldAction::Skip`] for
/// untraversed fields, so `walk_struct` rejects duplicate occurrences of all
/// of them; unknown ids remain structurally skipped (typed strict decode
/// stays the authority for type-specific unknown ids).
///
/// `DbRequest::Execute` payload struct fields.
pub(super) const EXECUTE_FIELDS: [(u64, FieldAction); 3] = [
    (IDS.execute_query_version_field, FieldAction::Skip),
    (IDS.execute_db_field, FieldAction::Skip),
    (IDS.execute_batch_field, FieldAction::Batch),
];

/// `DbRequest::TxExecute` payload struct fields.
const TX_EXECUTE_FIELDS: [(u64, FieldAction); 4] = [
    (IDS.tx_execute_query_version_field, FieldAction::Skip),
    (IDS.tx_execute_db_field, FieldAction::Skip),
    (IDS.tx_execute_tx_handle_field, FieldAction::Skip),
    (IDS.tx_execute_batch_field, FieldAction::Batch),
];

/// `BatchRequest` struct fields. Retired members 11/12 are tombstones and
/// refuse outright; member 13 is the scope table (FK1 §B.6).
const BATCH_REQUEST_FIELDS: [(u64, FieldAction); 14] = [
    (IDS.batch_request_id, FieldAction::Skip),
    (IDS.batch_request_name, FieldAction::Skip),
    (IDS.batch_request_transactional, FieldAction::Skip),
    (IDS.batch_request_isolation, FieldAction::Skip),
    (IDS.batch_request_durability, FieldAction::Skip),
    (IDS.batch_request_index_visibility, FieldAction::Skip),
    (IDS.batch_request_visibility_wait, FieldAction::Skip),
    (IDS.batch_request_queries, FieldAction::Queries),
    (IDS.batch_request_return_all, FieldAction::Skip),
    (IDS.batch_request_return_only, FieldAction::ReturnOnly),
    (IDS.batch_request_limits, FieldAction::Skip),
    (IDS.batch_request_interner_epochs, FieldAction::Retired),
    (IDS.batch_request_result_encoding, FieldAction::Retired),
    (IDS.batch_request_scopes, FieldAction::Scopes),
];

/// `CreateCursor` payload struct fields (`scopes` is the scope table).
const CREATE_CURSOR_FIELDS: [(u64, FieldAction); 5] = [
    (IDS.create_cursor_query_version_field, FieldAction::Skip),
    (IDS.create_cursor_db_field, FieldAction::Skip),
    (IDS.create_cursor_query_field, FieldAction::Skip),
    (IDS.create_cursor_page_size_field, FieldAction::Skip),
    (IDS.create_cursor_scopes_field, FieldAction::Scopes),
];

/// `GetRecord` payload struct fields (`key` must be an exact raw BIN16;
/// `scopes` is the scope table).
const GET_RECORD_FIELDS: [(u64, FieldAction); 5] = [
    (IDS.get_record_db_field, FieldAction::Skip),
    (IDS.get_record_repo_field, FieldAction::Skip),
    (IDS.get_record_table_field, FieldAction::Skip),
    (IDS.get_record_key_field, FieldAction::Bin16),
    (IDS.get_record_scopes_field, FieldAction::Scopes),
];

/// `InsertOp` struct fields. Retired member 1 refuses outright; member 2 is
/// the row array whose elements must each be a raw BIN marker before the
/// typed decoder runs (an invalid-UTF-8 STR would otherwise reach the same
/// serde bytes callback as a genuine BIN). Row contents stay opaque here —
/// the insert template/storage walker validates them before staging.
const INSERT_OP_FIELDS: [(u64, FieldAction); 5] = [
    (IDS.insert_op_insert_into, FieldAction::Skip),
    (IDS.insert_op_values_tombstone, FieldAction::Retired),
    (IDS.insert_op_records_idmsgpack, FieldAction::BinRows),
    (IDS.insert_op_select, FieldAction::Skip),
    (IDS.insert_op_on_conflict, FieldAction::Skip),
];

/// `SubscriptionPush` struct fields (`data` must be a raw BIN marker when
/// present; optional members are absent, never present nil).
const SUBSCRIPTION_PUSH_FIELDS: [(u64, FieldAction); 5] = [
    (IDS.subscription_push_kind, FieldAction::Skip),
    (IDS.subscription_push_sub, FieldAction::Skip),
    (IDS.subscription_push_seq, FieldAction::Skip),
    (IDS.subscription_push_data, FieldAction::BinAny),
    (IDS.subscription_push_gap_at, FieldAction::Skip),
];

/// `QueryEntry` struct fields.
const QUERY_ENTRY_FIELDS: [(u64, FieldAction); 5] = [
    (IDS.query_entry_op, FieldAction::Op),
    (IDS.query_entry_return_result, FieldAction::Skip),
    (IDS.query_entry_after, FieldAction::Skip),
    (IDS.query_entry_when, FieldAction::Skip),
    (IDS.query_entry_abort_on_skip, FieldAction::Skip),
];

/// `SubBatchOp` struct fields (`bind` is walked as a slot-keyed
/// `FilterValue` map).
const SUB_BATCH_OP_FIELDS: [(u64, FieldAction); 2] = [
    (IDS.sub_batch_op_batch, FieldAction::Batch),
    (IDS.sub_batch_op_bind, FieldAction::Bind),
];

/// `ForEachOp` struct fields (`over`/`bind_row` are skipped; never descended
/// into).
const FOR_EACH_OP_FIELDS: [(u64, FieldAction); 3] = [
    (IDS.foreach_over, FieldAction::Skip),
    (IDS.foreach_bind_row, FieldAction::Skip),
    (IDS.foreach_op_batch, FieldAction::Batch),
];

/// Maximum known fields per walked struct; bounds the fixed seen-id buffer.
const MAX_KNOWN_FIELDS: usize = 14;

/// Compile-time guard that every schema field table fits the seen buffer.
const _: () = {
    let tables = [
        EXECUTE_FIELDS.len(),
        TX_EXECUTE_FIELDS.len(),
        BATCH_REQUEST_FIELDS.len(),
        QUERY_ENTRY_FIELDS.len(),
        SUB_BATCH_OP_FIELDS.len(),
        FOR_EACH_OP_FIELDS.len(),
        CREATE_CURSOR_FIELDS.len(),
        GET_RECORD_FIELDS.len(),
        INSERT_OP_FIELDS.len(),
        SUBSCRIPTION_PUSH_FIELDS.len(),
    ];
    let mut max_len = 0usize;
    let mut i = 0usize;
    while i < tables.len() {
        if tables[i] > max_len {
            max_len = tables[i];
        }
        i += 1;
    }
    assert!(
        max_len <= MAX_KNOWN_FIELDS,
        "field table exceeds seen buffer"
    );
};

/// Validate the alias-entry caps and raw-depth bound of a raw numeric request
/// body. Kept for standalone callers that do not already run the shared
/// whole-body raw walk; the request entry composes the alias-only helper with
/// its own single raw walk instead.
pub fn validate_numeric_request_caps(body: &[u8]) -> Result<(), NumericPreflightError> {
    match walk_aliases(body) {
        Err(cap @ AliasWalkError::Cap(_)) => Err(cap.flat()),
        alias => match walk_raw_body(body) {
            Ok(()) => alias.map_err(AliasWalkError::flat),
            Err(raw_error) => Err(NumericPreflightError::from(raw_error)),
        },
    }
}

/// Validate only schema-aware alias caps. `decode_db_request` runs this after
/// its single whole-body raw walk; standalone callers wanting cap+depth in one
/// call use [`validate_numeric_request_caps`].
pub(super) fn validate_numeric_request_alias_caps(body: &[u8]) -> Result<(), AliasWalkError> {
    walk_aliases(body)
}

/// Test-only window onto the alias cursor: runs exactly the alias-only shared
/// cursor routine used by request decode and reports where it stopped, so tests
/// can assert early stop before a rejected entry's value/suffix.
#[cfg(test)]
pub(super) fn alias_walk_with_cursor_position(
    body: &[u8],
) -> (Result<(), NumericPreflightError>, usize) {
    let mut cursor = RawCursor::new(body);
    let result = walk_aliases_cursor(&mut cursor).map_err(AliasWalkError::flat);
    (result, cursor.position())
}

/// Walk the numeric request grammar and enforce the per-collection alias caps.
fn walk_aliases(body: &[u8]) -> Result<(), AliasWalkError> {
    let mut cursor = RawCursor::new(body);
    walk_aliases_cursor(&mut cursor)
}

/// The shared alias-cursor routine over one body.
fn walk_aliases_cursor(cursor: &mut RawCursor<'_>) -> Result<(), AliasWalkError> {
    // Bare unsigned unit id: no collection exists; nothing to count.
    if is_unsigned_marker(cursor.peek_marker().map_err(typed)?) {
        return Ok(());
    }
    // Root: exactly one entry in the external DbRequest enum map.
    let root_entries = match read_frame(cursor).map_err(typed)? {
        Frame::Map(entries) => entries,
        // A non-map root cannot be a request enum: raw-only class (pinned by
        // request_decode_tests' second-root-entry table row).
        _ => return Err(AliasWalkError::Raw(NumericPreflightError::Malformed)),
    };
    if root_entries != 1 {
        // A second external-enum entry is malformed before typed decode.
        return Err(AliasWalkError::Raw(NumericPreflightError::Malformed));
    }
    let variant = read_unsigned_id(cursor).map_err(typed)?;
    if variant == IDS.db_request_execute {
        walk_struct(cursor, 1, &EXECUTE_FIELDS)
    } else if variant == IDS.db_request_tx_execute {
        walk_struct(cursor, 1, &TX_EXECUTE_FIELDS)
    } else if variant == IDS.db_request_create_cursor {
        walk_struct(cursor, 1, &CREATE_CURSOR_FIELDS)
    } else if variant == IDS.db_request_get_record {
        walk_struct(cursor, 1, &GET_RECORD_FIELDS)
    } else {
        // Other DB request variants carry no capped collection. The root
        // external-enum map is level 1, so the skipped payload starts at
        // base depth 1 (its own first container becomes level 2).
        skip_value_at_depth(cursor, 1).map_err(typed)
    }
}

/// Is this marker an unsigned-integer identifier (fixint or uint8/16/32/64)?
fn is_unsigned_marker(marker: u8) -> bool {
    matches!(marker, 0x00..=0x7f | 0xcc..=0xcf)
}

/// Enter one more protocol container, enforcing [`MAX_RAW_WIRE_DEPTH`].
fn enter(depth: usize) -> Result<usize, AliasWalkError> {
    let next = depth
        .checked_add(1)
        .ok_or_else(|| raw(RawCursorError::DepthExceeded))?;
    if next > MAX_RAW_WIRE_DEPTH {
        return Err(raw(RawCursorError::DepthExceeded));
    }
    Ok(next)
}

/// Walk one protocol struct map: unsigned id keys, duplicate known ids
/// rejected, unknown ids structurally skipped.
fn walk_struct(
    cursor: &mut RawCursor<'_>,
    depth: usize,
    fields: &[(u64, FieldAction)],
) -> Result<(), AliasWalkError> {
    let depth = enter(depth)?;
    let entries = match read_frame(cursor).map_err(typed)? {
        Frame::Map(entries) => entries,
        _ => return Err(typed(RawCursorError::Malformed)),
    };
    let mut seen = [0u64; MAX_KNOWN_FIELDS];
    let mut seen_count = 0usize;
    for _ in 0..entries {
        let id = read_unsigned_id(cursor).map_err(typed)?;
        let action = fields.iter().find(|(known, _)| *known == id);
        if let Some((_, action)) = action {
            // Duplicate known field ids are refused by the typed strict
            // decode (duplicate field), so the typed class is authoritative.
            if seen[..seen_count].contains(&id) {
                return Err(typed(RawCursorError::Malformed));
            }
            seen[seen_count] = id;
            seen_count += 1;
            apply_field(cursor, depth, *action)?;
        } else {
            // Unknown struct id: structurally skip at the struct's depth so
            // the physical depth ledger stays shared with the schema walk;
            // typed strict decode remains the authority for type-specific
            // unknown ids.
            skip_value_at_depth(cursor, depth).map_err(typed)?;
        }
    }
    Ok(())
}

/// Apply one known struct field action to its value at the cursor.
fn apply_field(
    cursor: &mut RawCursor<'_>,
    depth: usize,
    action: FieldAction,
) -> Result<(), AliasWalkError> {
    match action {
        FieldAction::Skip => skip_value_at_depth(cursor, depth).map_err(typed),
        FieldAction::Batch => walk_struct(cursor, depth, &BATCH_REQUEST_FIELDS),
        FieldAction::Queries => count_alias_map(cursor, depth),
        FieldAction::ReturnOnly => count_return_only(cursor, depth),
        FieldAction::Retired => {
            // Retired tombstone member: refused before its value is read;
            // never skipped as an unknown extension (FK1 §A "How to read").
            // Raw-only class: pinned by the decode_cap_tests and
            // preflight_inflation_tests tombstone refusals.
            Err(AliasWalkError::Raw(NumericPreflightError::Malformed))
        }
        FieldAction::Scopes => read_scope_table(cursor, depth),
        FieldAction::Bin16 => read_exact_bin16(cursor).map_err(raw),
        FieldAction::BinRows => read_bin_rows(cursor, depth),
        FieldAction::BinAny => read_bin_any(cursor).map_err(raw),
        FieldAction::Bind => count_bind_map(cursor, depth),
        FieldAction::Op => walk_batch_op(cursor, depth),
    }
}

/// Walk the one-entry `BatchOp` external-enum map at the cursor.
///
/// Only `Insert` (-> `InsertOp`), `Batch` (-> `SubBatchOp`) and `ForEach`
/// (-> `ForEachOp`) payloads are followed; unknown variant payloads are
/// structurally skipped and a second enum entry is malformed.
fn walk_batch_op(cursor: &mut RawCursor<'_>, depth: usize) -> Result<(), AliasWalkError> {
    let depth = enter(depth)?;
    match read_frame(cursor).map_err(typed)? {
        Frame::Map(1) => {}
        _ => return Err(typed(RawCursorError::Malformed)),
    }
    let variant = read_unsigned_id(cursor).map_err(typed)?;
    if variant == IDS.batch_op_insert {
        walk_struct(cursor, depth, &INSERT_OP_FIELDS)
    } else if variant == IDS.batch_op_batch {
        walk_struct(cursor, depth, &SUB_BATCH_OP_FIELDS)
    } else if variant == IDS.batch_op_for_each {
        walk_struct(cursor, depth, &FOR_EACH_OP_FIELDS)
    } else {
        // Unknown BatchOp variant payload: skipped at the enum-map's depth.
        skip_value_at_depth(cursor, depth).map_err(typed)
    }
}

/// Count the entries of the unsigned-slot-keyed `queries` map at the cursor.
///
/// Keys are unsigned operation slots; values are walked as `QueryEntry`
/// structs. EVERY wire occurrence counts toward the cap — the cap is
/// enforced before the entry's value is read, and duplicate slots are left
/// to the typed decoder (the top-level `TMap` collapses them, so this raw
/// wire counter is the network boundary).
fn count_alias_map(cursor: &mut RawCursor<'_>, depth: usize) -> Result<(), AliasWalkError> {
    let depth = enter(depth)?;
    let entries = match read_frame(cursor).map_err(typed)? {
        Frame::Map(entries) => entries,
        _ => return Err(typed(RawCursorError::Malformed)),
    };
    let mut count = 0usize;
    for _ in 0..entries {
        read_unsigned_id(cursor).map_err(typed)?;
        count += 1;
        if count > MAX_ALIAS_ENTRIES {
            // Rejected before reading this entry's value.
            return Err(AliasWalkError::Cap(AliasCollection::Queries));
        }
        walk_struct(cursor, depth, &QUERY_ENTRY_FIELDS)?;
    }
    Ok(())
}

/// Count the `SubBatchOp.bind` slot-keyed map and walk each `FilterValue`.
///
/// Keys are unsigned binding slots; duplicates are refused and occurrences
/// are capped before each entry's value is read. Values are walked with the
/// shared raw `FilterValue` walk at the bind map's own depth.
fn count_bind_map(cursor: &mut RawCursor<'_>, depth: usize) -> Result<(), AliasWalkError> {
    let depth = enter(depth)?;
    let entries = match read_frame(cursor).map_err(typed)? {
        Frame::Map(entries) => entries,
        _ => return Err(typed(RawCursorError::Malformed)),
    };
    let mut count = 0usize;
    let mut seen = BTreeSet::new();
    for _ in 0..entries {
        let slot = read_unsigned_id(cursor).map_err(typed)?;
        if !seen.insert(slot) {
            // Duplicate binding slot: the typed bind TMap collapses
            // duplicates, so this is a raw-only refusal before its value.
            return Err(AliasWalkError::Raw(NumericPreflightError::Malformed));
        }
        count += 1;
        if count > MAX_ALIAS_ENTRIES {
            // Rejected before reading this entry's value.
            return Err(AliasWalkError::Cap(AliasCollection::Bind));
        }
        walk_filter_value(cursor, depth).map_err(raw)?;
    }
    Ok(())
}

/// Count `return_only`: nil/absent or an array of unsigned operation slots.
///
/// `nil` is a scalar and takes no depth level; the slot array charges one
/// container level. Element 1001 is rejected before its bytes are consumed.
fn count_return_only(cursor: &mut RawCursor<'_>, depth: usize) -> Result<(), AliasWalkError> {
    match cursor.peek_marker().map_err(typed)? {
        0xc0 => {
            read_frame(cursor).map_err(typed)?;
            Ok(())
        }
        0x90..=0x9f | 0xdc | 0xdd => {
            enter(depth)?;
            let elements = match read_frame(cursor).map_err(typed)? {
                Frame::Array(elements) => elements,
                _ => return Err(typed(RawCursorError::Malformed)),
            };
            let mut count = 0usize;
            for _ in 0..elements {
                count += 1;
                if count > MAX_ALIAS_ENTRIES {
                    // Rejected before consuming this element.
                    return Err(AliasWalkError::Cap(AliasCollection::ReturnOnly));
                }
                read_unsigned_id(cursor).map_err(typed)?;
            }
            Ok(())
        }
        _ => Err(typed(RawCursorError::Malformed)),
    }
}

/// Test-only access to [`count_return_only`] at an explicit base depth.
#[cfg(test)]
pub(super) fn count_return_only_at(
    cursor: &mut RawCursor<'_>,
    depth: usize,
) -> Result<(), AliasWalkError> {
    count_return_only(cursor, depth)
}

/// Walk a scope table (FK1 §B.6): an array whose entries are exact 2-tuples
/// `[repo: str, incarnation: exact BIN16]`, capped at the alias ceiling.
/// The incarnation marker type is checked on the raw bytes here because the
/// serde layer cannot distinguish a genuine BIN from an invalid-UTF-8 STR
/// fallback in rmp-serde's `deserialize_any`.
fn read_scope_table(cursor: &mut RawCursor<'_>, depth: usize) -> Result<(), AliasWalkError> {
    let depth = enter(depth)?;
    let entries = match read_frame(cursor).map_err(raw)? {
        Frame::Array(entries) => entries,
        _ => return Err(AliasWalkError::Raw(NumericPreflightError::Malformed)),
    };
    if entries > MAX_ALIAS_ENTRIES {
        return Err(AliasWalkError::Raw(NumericPreflightError::Malformed));
    }
    for _ in 0..entries {
        // Each entry is an exact 2-tuple; sibling tuples are validated from
        // the same parent depth, never accumulated across entries.
        let _entry_depth = enter(depth)?;
        match read_frame(cursor).map_err(raw)? {
            Frame::Array(2) => {}
            _ => return Err(AliasWalkError::Raw(NumericPreflightError::Malformed)),
        }
        // Repo name: any MessagePack str width, consumed whole.
        match cursor.peek_marker().map_err(raw)? {
            0xa0..=0xbf | 0xd9..=0xdb => {
                read_frame(cursor).map_err(raw)?;
            }
            _ => return Err(AliasWalkError::Raw(NumericPreflightError::Malformed)),
        }
        read_exact_bin16(cursor).map_err(raw)?;
    }
    Ok(())
}

/// Require and consume a raw MessagePack BIN marker (bin8/bin16/bin32, any
/// length) at the cursor. STR of any width is refused: marker provenance is
/// only provable at this raw layer (an invalid-UTF-8 STR routes to the same
/// serde bytes callback as a genuine BIN in rmp-serde's `deserialize_any`).
fn read_bin_any(cursor: &mut RawCursor<'_>) -> Result<(), RawCursorError> {
    let marker = cursor.peek_marker()?;
    if !matches!(marker, 0xc4..=0xc6) {
        return Err(RawCursorError::Malformed);
    }
    cursor.take(1)?;
    let width = 1usize << (usize::from(marker - 0xc4));
    let mut header = [0u8; 4];
    header[..width].copy_from_slice(cursor.take(width)?);
    let len = match width {
        1 => usize::from(header[0]),
        2 => usize::from(u16::from_be_bytes([header[0], header[1]])),
        _ => usize::try_from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ]))
        .map_err(|_| RawCursorError::Malformed)?,
    };
    cursor.take(len)?;
    Ok(())
}

/// Walk `InsertOp.records_idmsgpack`: an array whose every element must be a
/// raw MessagePack BIN marker (any width, any length) before the typed
/// decoder runs. Row contents are never parsed or allocated here; the
/// existing insert template/storage walker validates them later.
fn read_bin_rows(cursor: &mut RawCursor<'_>, depth: usize) -> Result<(), AliasWalkError> {
    enter(depth)?;
    let rows = match read_frame(cursor).map_err(raw)? {
        Frame::Array(rows) => rows,
        _ => return Err(AliasWalkError::Raw(NumericPreflightError::Malformed)),
    };
    for _ in 0..rows {
        read_bin_any(cursor).map_err(raw)?;
    }
    Ok(())
}

/// Raw preflight for `SubscriptionPush` payloads, run by the push-decode
/// caller before typed `wire_decode`: when numeric member 3 (`data`) is
/// present, its value must be a raw MessagePack BIN marker
/// (bin8/bin16/bin32, any length), never a STR of any width. Duplicate
/// known ids, non-unsigned keys and unknown-id handling follow the shared
/// raw struct walk.
pub fn validate_subscription_push_raw_data(body: &[u8]) -> Result<(), NumericPreflightError> {
    walk_raw_body(body).map_err(NumericPreflightError::from)?;
    let mut cursor = RawCursor::new(body);
    walk_struct(&mut cursor, 0, &SUBSCRIPTION_PUSH_FIELDS).map_err(AliasWalkError::flat)
}

/// Minimal raw proof for `decode_push`: true when numeric member 3
/// (`data`) is either absent or a raw MessagePack BIN marker
/// (bin8/bin16/bin32). Any structural oddity (duplicate ids, non-unsigned
/// keys, truncation, trailing bytes) returns true so the typed decoder
/// keeps producing its established per-cause refusals; only a present
/// member 3 that is not a raw BIN fails the proof, because rmp-serde
/// routes an invalid-UTF-8 STR to the same bytes callback as a genuine
/// BIN. Writes a manual map walk (read_frame + read_unsigned_id +
/// skip_value_at_depth + the same 0xc4..=0xc6 marker test as
/// read_bin_any) — do NOT reuse walk_struct, whose aggregate Malformed
/// cannot attribute the failure to member 3.
pub fn push_data_is_raw_bin(body: &[u8]) -> bool {
    let mut cursor = RawCursor::new(body);
    // Root: the `SubscriptionPush` struct map itself, entered at depth 0
    // exactly like `walk_struct(cursor, 0, ...)`.
    let depth = match enter(0) {
        Ok(depth) => depth,
        Err(_) => return true,
    };
    let entries = match read_frame(&mut cursor) {
        Ok(Frame::Map(entries)) => entries,
        _ => return true,
    };
    let mut seen = BTreeSet::new();
    for _ in 0..entries {
        let id = match read_unsigned_id(&mut cursor) {
            Ok(id) => id,
            Err(_) => return true,
        };
        if !seen.insert(id) {
            // Duplicate field id: a structural oddity the typed decoder
            // already refuses with its own cause.
            return true;
        }
        if id == IDS.subscription_push_data {
            // Present member 3: its value must be a raw BIN marker
            // (bin8/bin16/bin32), the same 0xc4..=0xc6 marker test as
            // read_bin_any, consumed with the same header/len layout.
            let marker = match cursor.peek_marker() {
                Ok(marker) => marker,
                Err(_) => return true,
            };
            if !matches!(marker, 0xc4..=0xc6) {
                return false;
            }
            if cursor.take(1).is_err() {
                return true;
            }
            let width = 1usize << (usize::from(marker - 0xc4));
            let mut header = [0u8; 4];
            match cursor.take(width) {
                Ok(prefix) => header[..width].copy_from_slice(prefix),
                Err(_) => return true,
            }
            let len = match width {
                1 => usize::from(header[0]),
                2 => usize::from(u16::from_be_bytes([header[0], header[1]])),
                _ => match usize::try_from(u32::from_be_bytes([
                    header[0], header[1], header[2], header[3],
                ])) {
                    Ok(len) => len,
                    Err(_) => return true,
                },
            };
            if cursor.take(len).is_err() {
                return true;
            }
        } else {
            // Any other member: structurally skipped at the struct's depth.
            if skip_value_at_depth(&mut cursor, depth).is_err() {
                return true;
            }
        }
    }
    true
}

/// Require and consume an exact raw MessagePack BIN marker (bin 8, `0xc4`)
/// whose payload is exactly 16 bytes. Marker provenance is provable only at
/// this raw layer; the typed decoder alone would also accept an
/// invalid-UTF-8 STR routed to the same serde bytes callback.
fn read_exact_bin16(cursor: &mut RawCursor<'_>) -> Result<(), RawCursorError> {
    if cursor.peek_marker()? != 0xc4 {
        return Err(RawCursorError::Malformed);
    }
    cursor.take(1)?;
    let len = usize::from(cursor.take(1)?[0]);
    if len != 16 {
        return Err(RawCursorError::Malformed);
    }
    cursor.take(16)?;
    Ok(())
}
