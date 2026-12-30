//! Round B1 harness: asserts every shared numeric vector in
//! `numeric_vectors.json` against the Rust codec.
//!
//! Accept vectors: the hex is decoded with `wire_decode::<T>` through ONE
//! exhaustive type-dispatch table and the decoded value is re-encoded with
//! `wire_encode`; the re-encoded bytes must equal the hex exactly.
//! Reject vectors: the shared typed-error classifier of
//! `wire/codec/tests/derive/typed_error_contract.rs` must name the class
//! recorded in the vector's `error` field.
//!
//! No typed value is built in this file: the JSON vectors are the source.

use super::subscription_vectors::{observe_reject, roundtrip, Expected, ObserveFn, RoundtripFn};
use super::vector_parse::{expected_from_name, parse_vector};
use crate::admin::types::function_ops::{
    AlterFunctionOp, CheckFunctionOp, CheckFunctionSpec, CreateFunctionOp, DropFunctionOp,
    RenameFunctionOp,
};
use crate::admin::types::schema_migration::SchemaMigrationMetadata;
use crate::admin::types::validator_ops::{
    BindValidatorOp, CreateValidatorOp, DropValidatorOp, RenameValidatorOp, UnbindValidatorOp,
};
use crate::admin::types::{DropTableOp, RemoveSchemaRuleOp, RenameTableOp, Retention};
use crate::admin::{
    ActivityKind, ActivityRequestState, ActivityRow, ActivityScope, ActivityTxState, CancelOutcome,
    ChgrpOp, ChmodOp, ChownOp, CompareDto, ConstraintsDto, CreateIndexOp, FkAction, ForeignKeyDto,
    GroupRef, ListOp, ListShapeStatsReq, PurgeHistoryOp, PurgeScope, RequestExecId,
    ResetShapeStatsReq, ResourceRef, ShapeStatsPage, ShapeStatsTotals,
};
use crate::admin::{CreateDbOp, DropDbOp, GetBufferConfigOp};
use crate::auth::SecretString;
use crate::batch::{
    BatchOp, BatchRequest, BatchResponse, ForEachOp, InternerDelta, IsolationLevel, QueryEntry,
    ResultEncoding, TransactionInfo, VisibilityPendingReason, VisibilityState, VisibilityWait,
};
use crate::call::CallOp;
use crate::read::filter::{Filter, FilterExprOp, FilterValue, FnCall, ValueCompareOp};
use crate::read::{
    AggFunc, At, CorruptRecordRef, DdlOpKind, DdlOpState, GroupBy, OrderBy, OrderByItem,
    OrderDirection, Pagination, QueryRecord, SelectItem,
};
use crate::security::validator::WriteOp;
use crate::subscribe::{DeliverMode, SubscribeOp};
use crate::wire::repl::ReplResponse;
use crate::wire::{
    ChangePasswordSecrets, CursorId, DbRequest, DbResponse, ReplRequest, StatusReplication,
    StatusRole, StatusStampOutcome, StatusWal, WireFault,
};
use crate::write::{
    DeleteOp, DeleteSelect, InsertOp, InsertSelect, InsertedRecord, UpdateReturnMode, UpdateSelect,
};
// Round SW6a: the subscription families ride the sibling dispatch tables.
use super::subscription_vectors;
use super::write_vectors;
// Round C4j: the QueryValue data terminal and the status request payload.
use crate::admin::types::schema_migration::protocol::SchemaMigrationStatusRequest;
use shamir_types::types::value::QueryValue;
// Round C4d: the byte-array struct (a `use` keeps the dispatch arm short;
// clippy::absolute_paths rejects the long qualified path inline).
use crate::admin::types::schema_migration::protocol::{
    SchemaMigrationPredecessor, SchemaMigrationTarget,
};

const VECTORS_JSON: &str = include_str!("numeric_vectors.json");

/// The exhaustive accept table: `(type name, roundtrip fn)`. Every accept
/// vector's `type` must appear here exactly once, and every entry must be
/// exercised by at least one vector.
const TABLE: &[(&str, RoundtripFn)] = &[
    ("Filter", roundtrip::<Filter>),
    // Row 4 `FilterValue` grammar values (field-id-wire.md §A row 4): tags
    // 1-15, incl. FieldRef `{7:{0:P}}`, QueryRef `{8:{...}}`, Param
    // `{12:{0:B}}`; accepts decode through the hand-written FilterValue
    // decoder and re-encode to the canonical bytes.
    ("FilterValue", roundtrip::<FilterValue>),
    ("WireFault", roundtrip::<WireFault>),
    ("ResourceRef", roundtrip::<ResourceRef>),
    ("BatchOp", roundtrip::<BatchOp>),
    ("BatchRequest", roundtrip::<BatchRequest>),
    ("BatchResponse", roundtrip::<BatchResponse>),
    ("QueryEntry", roundtrip::<QueryEntry>),
    ("ReplRequest", roundtrip::<ReplRequest>),
    ("ReplResponse", roundtrip::<ReplResponse>),
    (
        "ReplicatedEvent",
        roundtrip::<crate::wire::replicated::ReplicatedEvent>,
    ),
    ("ActivityRow", roundtrip::<ActivityRow>),
    ("ResetShapeStatsReq", roundtrip::<ResetShapeStatsReq>),
    ("ListShapeStatsReq", roundtrip::<ListShapeStatsReq>),
    // Round B2 roots (`roots_side/` oracles): numeric root = one-entry map
    // `{id: payload}`, unit variants as the bare id.
    ("DbRequest", roundtrip::<DbRequest>),
    ("DbResponse", roundtrip::<DbResponse>),
    ("ReadLogReq", roundtrip::<crate::admin::ReadLogReq>),
    ("ReadLogReply", roundtrip::<crate::admin::ReadLogReply>),
    ("ReadAuditReq", roundtrip::<crate::admin::ReadAuditReq>),
    ("ReadAuditReply", roundtrip::<crate::admin::ReadAuditReply>),
    (
        "ServerMetricsReq",
        roundtrip::<crate::admin::ServerMetricsReq>,
    ),
    (
        "ServerMetricsReply",
        roundtrip::<crate::admin::ServerMetricsReply>,
    ),
    ("LogRecord", roundtrip::<crate::admin::LogRecord>),
    ("LogLevel", roundtrip::<crate::admin::LogLevel>),
    ("ReadLogSource", roundtrip::<crate::admin::ReadLogSource>),
    ("AuditRecord", roundtrip::<crate::admin::AuditRecord>),
    ("MetricLabel", roundtrip::<crate::admin::MetricLabel>),
    ("MetricBucket", roundtrip::<crate::admin::MetricBucket>),
    ("MetricSample", roundtrip::<crate::admin::MetricSample>),
    ("MetricKind", roundtrip::<crate::admin::MetricKind>),
    // Item-3 scalar roots: plain std / serde_bytes types that `wire_decode`
    // already accepts at the root through `StrictIds` (scalar `deserialize_*`
    // calls and `deserialize_byte_buf` are forwarded unchanged); no new
    // production type is needed. `serde_bytes::ByteBuf` is an existing
    // dependency of this crate and encodes/decodes as a bin frame.
    ("u64", roundtrip::<u64>),
    ("i64", roundtrip::<i64>),
    ("f32", roundtrip::<f32>),
    ("f64", roundtrip::<f64>),
    ("String", roundtrip::<String>),
    ("serde_bytes::ByteBuf", roundtrip::<serde_bytes::ByteBuf>),
    // Round C3 nested slice: one standalone family per nested struct / unit
    // enum / transparent newtype whose canonical value/encoding a converted
    // Rust oracle pins (`wire/codec/tests/derive/converted/`); the vectors
    // carry the CANONICAL encoding of a sample whose members avoid every
    // `skip_serializing_if` omission (written forms, `Some`, one element,
    // `FkAction::Cascade`).
    ("ActivityKind", roundtrip::<ActivityKind>),
    ("ActivityRequestState", roundtrip::<ActivityRequestState>),
    ("ActivityScope", roundtrip::<ActivityScope>),
    ("ActivityTxState", roundtrip::<ActivityTxState>),
    ("AggFunc", roundtrip::<AggFunc>),
    ("AlterFunctionOp", roundtrip::<AlterFunctionOp>),
    ("BindValidatorOp", roundtrip::<BindValidatorOp>),
    ("CancelOutcome", roundtrip::<CancelOutcome>),
    // Task #242 continuation 2: the simple batch-op payload structs, pinned
    // byte for byte by the converted batch-op oracle
    // (`batch_op_tests.rs::batch_op_hand_derived_numeric_bytes_pin_the_simple_payloads`).
    ("CreateDbOp", roundtrip::<CreateDbOp>),
    ("DropDbOp", roundtrip::<DropDbOp>),
    ("GetBufferConfigOp", roundtrip::<GetBufferConfigOp>),
    ("ChangePasswordSecrets", roundtrip::<ChangePasswordSecrets>),
    ("CheckFunctionOp", roundtrip::<CheckFunctionOp>),
    ("CheckFunctionSpec", roundtrip::<CheckFunctionSpec>),
    ("CompareDto", roundtrip::<CompareDto>),
    ("CreateFunctionOp", roundtrip::<CreateFunctionOp>),
    ("CreateValidatorOp", roundtrip::<CreateValidatorOp>),
    ("CursorId", roundtrip::<CursorId>),
    ("DropFunctionOp", roundtrip::<DropFunctionOp>),
    ("DropTableOp", roundtrip::<DropTableOp>),
    ("DropValidatorOp", roundtrip::<DropValidatorOp>),
    ("FilterExprOp", roundtrip::<FilterExprOp>),
    ("FkAction", roundtrip::<FkAction>),
    ("ForeignKeyDto", roundtrip::<ForeignKeyDto>),
    ("IsolationLevel", roundtrip::<IsolationLevel>),
    ("OrderDirection", roundtrip::<OrderDirection>),
    ("RenameFunctionOp", roundtrip::<RenameFunctionOp>),
    ("RenameTableOp", roundtrip::<RenameTableOp>),
    ("RenameValidatorOp", roundtrip::<RenameValidatorOp>),
    ("RequestExecId", roundtrip::<RequestExecId>),
    ("ResultEncoding", roundtrip::<ResultEncoding>),
    ("Retention", roundtrip::<Retention>),
    (
        "SchemaMigrationMetadata",
        roundtrip::<SchemaMigrationMetadata>,
    ),
    ("SecretString", roundtrip::<SecretString>),
    ("ShapeStatsPage", roundtrip::<ShapeStatsPage>),
    ("ShapeStatsTotals", roundtrip::<ShapeStatsTotals>),
    ("StatusReplication", roundtrip::<StatusReplication>),
    ("StatusRole", roundtrip::<StatusRole>),
    ("StatusStampOutcome", roundtrip::<StatusStampOutcome>),
    ("StatusWal", roundtrip::<StatusWal>),
    ("UnbindValidatorOp", roundtrip::<UnbindValidatorOp>),
    ("ValueCompareOp", roundtrip::<ValueCompareOp>),
    (
        "VisibilityPendingReason",
        roundtrip::<VisibilityPendingReason>,
    ),
    // Round C4a: the externally tagged enums with unit and struct variants,
    // pinned byte for byte by the converted read-side oracle
    // (`converted/read_side/visibility_tests.rs` lines 43-113): a unit
    // variant is the bare id, a struct variant the one-entry map
    // `{index: payload-map}`.
    ("VisibilityState", roundtrip::<VisibilityState>),
    ("VisibilityWait", roundtrip::<VisibilityWait>),
    ("At", roundtrip::<At>),
    ("DdlOpKind", roundtrip::<DdlOpKind>),
    ("DdlOpState", roundtrip::<DdlOpState>),
    ("GroupBy", roundtrip::<GroupBy>),
    ("OrderBy", roundtrip::<OrderBy>),
    ("OrderByItem", roundtrip::<OrderByItem>),
    // Round C4a continuation: the newly eligible externally tagged enums,
    // pinned byte for byte by their converted read-side oracles
    // (`tagged/list_op_tests.rs` lines 44-112 and
    // `untagged/group_ref_tests.rs` lines 14-87).
    ("GroupRef", roundtrip::<GroupRef>),
    ("ListOp", roundtrip::<ListOp>),
    ("WriteOp", roundtrip::<WriteOp>),
    // Round R-O1 part c: the nine buffer/repo/subscription oracle types,
    // pinned byte for byte by the converted oracle
    // (`converted/ddl_side/repo_repl_source_tests/`); fully qualified paths
    // keep this block the only edit in this file.
    (
        "BufferConfigDto",
        roundtrip::<crate::admin::BufferConfigDto>,
    ),
    (
        "BufferConfigPatch",
        roundtrip::<crate::admin::BufferConfigPatch>,
    ),
    (
        "SetBufferConfigOp",
        roundtrip::<crate::admin::SetBufferConfigOp>,
    ),
    (
        "AlterBufferConfigOp",
        roundtrip::<crate::admin::AlterBufferConfigOp>,
    ),
    ("CreateRepoOp", roundtrip::<crate::admin::CreateRepoOp>),
    ("AlterRepoOp", roundtrip::<crate::admin::AlterRepoOp>),
    ("SubAction", roundtrip::<crate::admin::SubAction>),
    (
        "SubscriptionSource",
        roundtrip::<crate::subscribe::SubscriptionSource>,
    ),
    (
        "AlterSubscriptionOp",
        roundtrip::<crate::admin::AlterSubscriptionOp>,
    ),
    // Round R-O1d / R-O2 write-subscribe slice: pinned byte for byte by the
    // converted write_ops oracles (`converted/roots_side/write_ops/`). The
    // nested BatchRequest bytes come ONLY from the existing execute FRAME C
    // golden (`roots_side/execute_oracle_tests.rs` `frame_c_numeric`);
    // `DeliverMode::Call` is deliberately unpinned (no existing exact CallOp
    // golden supplies that payload).
    // `InsertedRecord` has no numeric wire representation; its hand-written
    // Serialize and Deserialize unconditionally refuse with the fixed
    // "requires numeric wire encoding" error because numeric rows travel
    // through `QueryRecord`; its vectors assert that refusal in the reject
    // table instead of a standalone accept round trip.
    ("DeliverMode", roundtrip::<DeliverMode>),
    ("ForEachOp", roundtrip::<ForEachOp>),
    ("SubscribeOp", roundtrip::<SubscribeOp>),
    // Round C4c-1: the newtype-variant / plain-struct standalone types whose
    // exact numeric bytes a converted oracle pins. Fully qualified paths keep
    // this block the only edit in this file.
    // - `AggregateField` (`converted/read_side/untagged/aggregate_field_tests.rs`
    //   lines 15-27: `Field(["x"])` = `81 00 91 a1 78`, `All` = bare `01`,
    //   empty `Field` = `81 00 90`).
    ("AggregateField", roundtrip::<crate::read::AggregateField>),
    // - `NumDto` (`converted/read_side/untagged/num_dto_tests.rs` lines
    //   17-38: `Int(5)` = `81 00 05`, `F64(1.5)` = `81 01 cb 3f f8 ..`).
    ("NumDto", roundtrip::<crate::admin::types::NumDto>),
    // - `SelectExprValue` (`converted/read_side/untagged/
    //   select_expr_value_tests.rs` lines 20-56: unit `Null` = bare `00`,
    //   `Bool`/`Int`/`Float`/`String` as one-entry maps `81 01 c3`,
    //   `81 02 05`, `81 03 cb ..`, `81 04 a1 78`).
    ("SelectExprValue", roundtrip::<crate::read::SelectExprValue>),
    // - `BatchLimits` (`converted/roots_side/execute_oracle_tests.rs`
    //   `LIMITS_NUMERIC` lines 200-220, asserted at lines 618-632: fixmap
    //   `8a`, ten members, 41 bytes). The vector carries the canonical
    //   encoding of `BatchLimits::default()` (every member present, no
    //   `skip_serializing_if` fires).
    ("BatchLimits", roundtrip::<crate::batch::BatchLimits>),
    // Round R-O1 part b: the ten plain-Serde indexed types pinned byte for
    // byte by `converted/batch_side/small_ops/` (access ops, purge ops,
    // corrupt record ref, delete/call ops, interner delta); the serde_bytes
    // ByteBuf bin vector pins through the existing scalar entry above.
    ("ChgrpOp", roundtrip::<ChgrpOp>),
    ("ChownOp", roundtrip::<ChownOp>),
    ("ChmodOp", roundtrip::<ChmodOp>),
    ("PurgeScope", roundtrip::<PurgeScope>),
    ("PurgeHistoryOp", roundtrip::<PurgeHistoryOp>),
    ("CorruptRecordRef", roundtrip::<CorruptRecordRef>),
    ("DeleteOp", roundtrip::<DeleteOp>),
    ("CallOp", roundtrip::<CallOp>),
    ("InternerDelta", roundtrip::<InternerDelta>),
    // Round C4c-2: the hand-written adapter types, pinned byte for byte by
    // their converted oracles.
    // - `TableRef` (`converted/batch_side/table_ref_tests.rs` lines 13-16:
    //   NUMERIC_MAIN = `a5 "users"`, NUMERIC_OTHER = the 2-string array).
    ("TableRef", roundtrip::<crate::TableRef>),
    // - `RecordId`: the bare `RecordId` type CANNOT be dispatched here — its
    //   own serde binds borrowed bytes and uses the base58 sites, and the
    //   `record_id_wire` bin codec is a PRIVATE module (`db_message.rs`
    //   lines 401-403). The vector is dispatched through the IDENTICAL
    //   public codec the module uses internally,
    //   `serde_bytes::ByteArray<16>` (`db_message.rs` lines 405-421: the
    //   bin8 c4 10 frame, exactly 16 bytes), so the bytes and the exact-16
    //   bound are the same as the `get_record` site.
    ("RecordId", roundtrip::<serde_bytes::ByteArray<16>>),
    // - `DurabilityOverride` (`converted/ddl_side/repo_repl_source_tests/
    //   repo_ops_tests.rs` lines 54-81: CREATE_DURABILITY_FULL, the
    //   `80` default and the ALTER_DURABILITY_U64_MAX decimal-string
    //   extreme).
    (
        "DurabilityOverride",
        roundtrip::<crate::durability::DurabilityOverride>,
    ),
    // - `TransactionInfo` (`converted/batch_side/transaction_info_tests.rs`
    //   lines 5-32 and 190-246: minimal/populated/indeterminate and the two
    //   committed-with-visibility frames).
    ("TransactionInfo", roundtrip::<TransactionInfo>),
    // Round C4d: the hand-written admin requests and the byte-array struct,
    // each pinned byte for byte by its converted oracle.
    // - `ListActivityReq` (`converted/admin_side/requests/
    //   list_activity_req_tests.rs` NUMERIC lines 15-18 and the
    //   declaration-index grid lines 106-110).
    (
        "ListActivityReq",
        roundtrip::<crate::admin::ListActivityReq>,
    ),
    // - `SchemaMigrationPredecessor` (`converted/admin_side/
    //   schema_migration_admin_op_tests.rs` `PLAN_NUMERIC` lines 191-199:
    //   the checksum is a msgpack ARRAY16 of 32 integers, `dc 00 20 ...`).
    (
        "SchemaMigrationPredecessor",
        roundtrip::<SchemaMigrationPredecessor>,
    ),
    // Round C4f (task #2115, item 5): the base58-member, response-side and
    // status-side standalone types; fully qualified paths keep this block the
    // only edit in this file.
    // - `SchemaMigrationTarget` (base58 `database_identity` member; the
    //   STATUS_NUMERIC target payload, `schema_migration_admin_op_tests.rs`
    //   lines 177-185; the unknown-member reject cites lines 288-296).
    ("SchemaMigrationTarget", roundtrip::<SchemaMigrationTarget>),
    // - `DropIndexOp` / `RenameIndexOp` (skipped `hmac`/`if_exists`/absent
    //   `request_id`; the hand-derived canonical frames are re-encoded by the
    //   REAL `wire_encode` here).
    ("DropIndexOp", roundtrip::<crate::admin::DropIndexOp>),
    ("RenameIndexOp", roundtrip::<crate::admin::RenameIndexOp>),
    // - `DdlOpStatus` (`read/clause/ddl.rs` lines 12-19: op_id base58, kind
    //   ext enum, state unit id; `DdlOpKind::Other` = variant id 10,
    //   `DdlOpState::InProgress` = 0).
    ("DdlOpStatus", roundtrip::<crate::read::DdlOpStatus>),
    // - `ActivityPage` (`admin/activity/activity_page.rs` lines 8-14: rows =
    //   member 0, `continuation` skipped when `None`).
    ("ActivityPage", roundtrip::<crate::admin::ActivityPage>),
    // - `SelectExpr` (`converted/read_side/tagged/select_expr_tests.rs`
    //   lines 49-113 and 137-223: exact numeric literals for every frame).
    ("SelectExpr", roundtrip::<crate::read::SelectExpr>),
    // - `StatusRepository` / `OperatorStatus` (the root-oracle sample,
    //   `converted/roots_side/response_tests.rs` builder lines 72-107).
    (
        "StatusRepository",
        roundtrip::<crate::wire::StatusRepository>,
    ),
    ("OperatorStatus", roundtrip::<crate::wire::OperatorStatus>),
    // Round C4j (task #2137): the operand-bearing write ops and the data
    // terminals, each pinned byte for byte by its converted oracle.
    // - `QueryValue` (shamir-types `value.rs` serialize lines 60-95, the
    //   deserialize_any visitor lines 165-318; golden slots:
    //   `set_op_tests.rs` SET_PLAIN lines 17-19, `inserted_record_tests.rs`
    //   lines 28/45/54, `execute_oracle_tests.rs` line 511).
    ("QueryValue", roundtrip::<QueryValue>),
    // - `InsertOp` (the `execute_oracle_tests.rs` ENTRY_I_NUMERIC values
    //   slot, lines 330-333, asserted inside frame A lines 618-632).
    ("InsertOp", roundtrip::<InsertOp>),
    // - `UpdateSelect` / `UpdateReturnMode` (`update_op_tests.rs`
    //   UPDATE_SELECT lines 49-56, UPDATE_DEFAULTS lines 60-72,
    //   UPDATE_UNCHANGED lines 74-81).
    ("UpdateSelect", roundtrip::<UpdateSelect>),
    ("UpdateReturnMode", roundtrip::<UpdateReturnMode>),
    // Design row 5: the Insert/Delete RETURNING selectors share the
    // `fields`-only shape (member id 0); the positive bytes are the
    // hand-derived `{0: [Source([17]), RecordIdentity]}` frame from
    // `update_op_tests.rs::update_select_serialize_refuses_invalid_returning_fields_and_keeps_valid`.
    ("DeleteSelect", roundtrip::<DeleteSelect>),
    ("InsertSelect", roundtrip::<InsertSelect>),
    // - `SchemaMigrationStatusRequest` (the STATUS_NUMERIC payload, bytes
    //   2.., `schema_migration_admin_op_tests.rs` lines 158-163, asserted
    //   184-190).
    (
        "SchemaMigrationStatusRequest",
        roundtrip::<SchemaMigrationStatusRequest>,
    ),
    // Round C4j-2 (task #2140): the read-chain enums and the DDL DTOs, each
    // pinned byte for byte by its converted oracle.
    // - `Pagination` (all four variants; `pagination_tests.rs` lines 65-380:
    //   numeric and named twin bytes, rejects; the `After` members are the
    //   `Vec<DVal>` key and the base58 `after_id`).
    ("Pagination", roundtrip::<Pagination>),
    // - `SelectItem` (`select_item_tests.rs` lines 109-617: exact bytes per
    //   variant, rejects; the numeric null of an `input` FilterValue is the
    //   unit index `00`).
    // - `QueryRecord` (`converted/read_side/core/query_record_tests.rs`:
    //   the Direct passthrough slots and the bin `IdBytes` routing frame).
    ("QueryRecord", roundtrip::<QueryRecord>),
    // - `Select` (`converted/read_side/filter/read_query_tests.rs`: the
    //   `Select::all()` sub-frame of the ReadQuery golden, NUMERIC bytes
    //   10-15; the Field item follows `select_item_tests.rs` 109-617).
    ("Select", roundtrip::<crate::read::Select>),
    ("SelectItem", roundtrip::<SelectItem>),
    // Round C4k: `Temporal` is mixed (Latest unit; AsOf and History payloads);
    // its standalone Latest and AsOf bytes are established by temporal_tests.rs
    // and ReadQuery FULL_NUMERIC respectively.
    ("Temporal", roundtrip::<crate::read::Temporal>),
    // - `ConstraintsDto` (`constraints_dto_wire_tests.rs` lines 92-347: the
    //   default, each member alone, all members; closed via
    //   `deny_unknown_fields`).
    ("ConstraintsDto", roundtrip::<ConstraintsDto>),
    // Standalone row-10 `FnCall` vector (§A row 10: nonempty args carry tags
    // 13/14/15; pinned byte for byte by the converted oracle
    // `fn_call_tests.rs::fn_call_nonempty_row10_args_numeric_vector`).
    ("FnCall", roundtrip::<FnCall>),
    // - `CreateIndexOp` (`create_index_op_tests.rs` lines 92-302: `unique`
    //   and `sorted` are ALWAYS written, the minimal op is fixmap6, and the
    //   FTS tokenizer validator accepts plain names, bare `ngram`, a positive
    //   ngram width and a stemmed language).
    ("CreateIndexOp", roundtrip::<CreateIndexOp>),
    ("RemoveSchemaRuleOp", roundtrip::<RemoveSchemaRuleOp>),
    // Round C4k (task #2030, prompt 277): the flat 21-field `FieldRuleDto`
    // numeric-only serde pair (`converted/ddl_side/field_rule_tests.rs`
    // `MINIMAL_NUMERIC` lines 117-121, `SIMPLE_NUMERIC` lines 94-100,
    // `KEYSET_MIN_NUMERIC` lines 106-112 and `FULL_NUMERIC` lines 175-199:
    // `SIMPLE`/`KEYSET_MIN`/`FULL` are exact encoder-asserted goldens
    // (`field_rule_numeric_simple_oracles_round_trip` and
    // `field_rule_numeric_full_round_trip_and_absence`, lines 290-446);
    // `MINIMAL_NUMERIC` lines 117-121 is DECODER coverage only.
    // `FieldRuleDto` has sourced NUMERIC goldens in the C4k adapter controls;
    // `QueryRecord` has six numeric round-trips plus its bin routing golden in
    // query_record_tests.rs. Its direct non-finite float rejects are dispatched
    // through the typed reject table below.
    ("FieldRuleDto", roundtrip::<crate::admin::FieldRuleDto>),
    // Round C4k remainder (task #2030, prompt 350): exact-byte Rust oracle
    // branch `wire-dict-4-oracle-c4k2b` (f1ec38025) pins ReadQuery, QueryResult,
    // all three DDL ops, Temporal's mixed forms, Select and QueryRecord.
    ("ReadQuery", roundtrip::<crate::read::ReadQuery>),
    ("QueryResult", subscription_vectors::call_result_roundtrip),
    (
        "AddSchemaRuleOp",
        roundtrip::<crate::admin::AddSchemaRuleOp>,
    ),
    ("CreateTableOp", roundtrip::<crate::admin::CreateTableOp>),
    (
        "SetTableSchemaOp",
        roundtrip::<crate::admin::SetTableSchemaOp>,
    ),
    // Round S8a (task #2072 reader side): the live replication-status reply
    // family — the typed carrier at reply-record ID 8, the strict envelope,
    // the 23-field repository row and the raw catalogue record whose
    // numeric projection maps the modelled keys onto contract indexes.
    // Exact bytes are pinned by the seed_status reply oracles and by the
    // typed_slot client oracles.
    ("TypedReplyDto", roundtrip::<crate::read::TypedReplyDto>),
    (
        "SeedSubscriptionLiveStatus",
        roundtrip::<crate::admin::SeedSubscriptionLiveStatus>,
    ),
    (
        "SeedRepositoryLiveStatus",
        roundtrip::<crate::admin::SeedRepositoryLiveStatus>,
    ),
    (
        "SeedCatalogueLiveStatus",
        roundtrip::<crate::admin::SeedCatalogueLiveStatus>,
    ),
    // Round SW6a (registry lane, #459): the numeric subscription path
    // joins through the sibling `subscription_vectors.rs` tables (see
    // `accept_table()` / `reject_table()` below).
];

/// Reject dispatch: `(type name, classifier fn)`. `FilterValue` is the stable
/// decoded type whose shape satisfies the shared contract (unit variant at id 0,
/// payload variant at id 1); the roots `DbRequest` and `DbResponse` have the
/// same shape (unit id 0, payload id 1), and `roots_side/typed_error_tests.rs`
/// loops every one of the 13 shared negative bytes through BOTH roots, so the
/// same cases are asserted per root through the SAME classifier source as
/// `typed_error_contract.rs`.
const REJECT_TABLE: &[(&str, ObserveFn)] = &[
    // QueryResult refusals are observed through the CALL-resolving sibling of
    // the accept helper (see `subscription_vectors.rs`).
    (
        "QueryResult",
        subscription_vectors::observe_call_result_reject,
    ),
    (
        "ReplicatedEvent",
        observe_reject::<crate::wire::replicated::ReplicatedEvent>,
    ),
    ("FilterValue", observe_reject::<FilterValue>),
    ("BatchRequest", observe_reject::<BatchRequest>),
    ("WireFault", observe_reject::<WireFault>),
    // Task #242 continuation 2: the nested slice struct with required
    // `FkAction` members — a wrong member type (string where the unit enum
    // is expected) and an out-of-range unit-enum index are both `Decode`.
    ("ForeignKeyDto", observe_reject::<ForeignKeyDto>),
    // Round C4a: the externally tagged enum with struct variants — a wrong
    // member type (string where the u64 is expected) is `Decode`, and the
    // exact one-entry unknown external variant map `{2: nil}` (`8102c0`,
    // variant id 2 owned by neither `Visible` nor `Pending`) is
    // `InvalidIdentifier` per `typed_error_contract.rs` unknown-id /
    // `converted/read_side/visibility_tests.rs` lines 121-155.
    ("VisibilityState", observe_reject::<VisibilityState>),
    // Round C4a continuation: the newly eligible externally tagged enums —
    // the oracle-pinned cases (`group_ref_tests.rs` lines 99/112,
    // `list_op_tests.rs` lines 165/175): an unknown outer variant id is
    // `InvalidIdentifier` and a wrong member type is `Decode`.
    ("GroupRef", observe_reject::<GroupRef>),
    ("ListOp", observe_reject::<ListOp>),
    // Round C4c-1: `AggregateField` — the oracle-pinned classes
    // (`converted/read_side/untagged/aggregate_field_tests.rs` lines 60-90):
    // the one-entry unknown-variant map `{2: nil}` (`81 02 c0`) is
    // `InvalidIdentifier` and the string payload where the `FieldPath`
    // string array is expected (`81 00 a1 78`) is `Decode`.
    (
        "AggregateField",
        observe_reject::<crate::read::AggregateField>,
    ),
    // Round B2 roots: `roots_side/typed_error_tests.rs` loops EVERY shared
    // contract case through BOTH root types, so all 13 cases apply per root.
    ("DbRequest", observe_reject::<DbRequest>),
    ("DbResponse", observe_reject::<DbResponse>),
    ("ReadLogReq", observe_reject::<crate::admin::ReadLogReq>),
    ("ReadAuditReq", observe_reject::<crate::admin::ReadAuditReq>),
    (
        "ServerMetricsReq",
        observe_reject::<crate::admin::ServerMetricsReq>,
    ),
    ("InsertedRecord", observe_reject::<InsertedRecord>),
    // Round C4gh item 4: the plain derived enums and structs of the
    // access/purge/DDL/subscription selection — every class is the exact
    // oracle case: an unknown UNSIGNED variant identifier of a plain
    // `#[derive(Serialize, Deserialize)]` enum is `Decode`
    // (`at_tests.rs:143-151` `{2: nil}`, `ddl_op_kind_tests.rs:238` id 11,
    // `ddl_op_state_tests.rs:182,192` id 5,
    // `subscription_tests.rs:271` id 3, `purge_tests.rs:241` id 2), a wrong
    // member type is `Decode` (`order_by_tests.rs:98-106`,
    // `purge_tests.rs:245`), an unknown member under `deny_unknown_fields`
    // is `Decode` (`order_by_tests.rs:98-106`,
    // `purge_tests.rs:273-279`), and an unknown nested variant inside a
    // struct member is `Decode` (`subscription_tests.rs:303`).
    ("At", observe_reject::<At>),
    ("DdlOpKind", observe_reject::<DdlOpKind>),
    ("DdlOpState", observe_reject::<DdlOpState>),
    ("SubAction", observe_reject::<crate::admin::SubAction>),
    ("PurgeScope", observe_reject::<PurgeScope>),
    ("OrderByItem", observe_reject::<OrderByItem>),
    ("PurgeHistoryOp", observe_reject::<PurgeHistoryOp>),
    (
        "AlterSubscriptionOp",
        observe_reject::<crate::admin::AlterSubscriptionOp>,
    ),
    // Round C4c-2: the adapter-owned standalone rejects. `TableRef` keeps
    // its own `InvalidShape` class (`table_ref_tests.rs` lines 85-113) and
    // the trailing-bytes case stays `Decode` (lines 105-113); `RecordId`
    // rides the same `serde_bytes::ByteArray<16>` codec as the accept arm
    // (wrong length / non-bin are `Decode`, `db_message.rs` lines 413-419);
    // `DurabilityOverride` rejects the unknown member, the zero retention
    // and the wrong member type as `Decode` (`repo_ops_tests.rs` lines
    // 230-302); `TransactionInfo` rejects the malformed fields and every
    // `validate()` failure as `Decode` (`transaction_info_tests.rs` lines
    // 115-187).
    ("TableRef", observe_reject::<crate::TableRef>),
    ("RecordId", observe_reject::<serde_bytes::ByteArray<16>>),
    (
        "DurabilityOverride",
        observe_reject::<crate::durability::DurabilityOverride>,
    ),
    ("TransactionInfo", observe_reject::<TransactionInfo>),
    // Round grammar (task #2114): the oracle-pinned reject classes of the
    // double-option and tuple-pair types — `BufferConfigPatch` rejects the
    // unknown member under `deny_unknown_fields`, the string where the
    // double-option u64 is expected, the trailing bytes and the string
    // member identifier (`buffer_config_tests.rs` lines 384-409);
    // `InternerDelta` rejects the wrong epoch type, the pair of the wrong
    // length and the scalar struct site (`interner_delta_tests.rs` lines
    // 87-97).
    (
        "BufferConfigPatch",
        observe_reject::<crate::admin::BufferConfigPatch>,
    ),
    ("InternerDelta", observe_reject::<InternerDelta>),
    // Round C4e: the `Filter` typed-error contract
    // (`converted/read_side/filter/filter_tests.rs` lines 327-360): the
    // signed identifier is `InvalidIdentifier`, the scalar payload / wrong
    // member type / trailing bytes are `Decode`, and the second map entry is
    // `MultipleEntries` (the identifier/shape cases shared with the
    // pre-existing `FilterValue` rejects stay pinned there; only unique,
    // oracle-exact rejects live in the C4e JSON block).
    ("Filter", observe_reject::<Filter>),
    // Round C4d: the three request adapters — every class is the exact
    // oracle case: an unknown member id under the wire-mode
    // `deny_unknown_fields` `Wire` struct is `Decode`
    // (`list_activity_req_tests.rs` lines 133-137,
    // `list_shape_stats_req_tests.rs` lines 73-76,
    // `reset_shape_stats_req_tests.rs` lines 64-67), a string or signed
    // identifier is `InvalidIdentifier` (`list_activity_req_tests.rs`
    // lines 140-145, `list_shape_stats_req_tests.rs` lines 82-90,
    // `reset_shape_stats_req_tests.rs` lines 68-70) and nil at the struct
    // site is `Decode` (`list_activity_req_tests.rs` line 146).
    (
        "ListActivityReq",
        observe_reject::<crate::admin::ListActivityReq>,
    ),
    (
        "ListShapeStatsReq",
        observe_reject::<crate::admin::ListShapeStatsReq>,
    ),
    (
        "ResetShapeStatsReq",
        observe_reject::<crate::admin::ResetShapeStatsReq>,
    ),
    // Round C4hi: the rejects of the six newly TypeScript-owned standalone
    // structs and the serde_bytes ByteBuf adapter — every class is the exact
    // converted-oracle case: `DeleteOp` rejects the undeclared member id 5
    // as Decode and the nil `TableRef` member as InvalidShape
    // (`delete_op_tests.rs` lines 213-233); `CallOp` the undeclared id 3 and
    // the wrong `call` member type as Decode (`call_op_tests.rs` lines
    // 69-81); `GroupBy` the undeclared id 2 and the scalar struct site as
    // Decode (`group_by_tests.rs` lines 90-96); `CreateRepoOp` the undeclared
    // id 6, the wrong `create_repo` type and the NESTED unknown
    // `DurabilityOverride` member as Decode (`repo_ops_tests.rs` lines
    // 231-250); `AlterRepoOp` the undeclared id 2 and the wrong durability
    // type as Decode (`repo_ops_tests.rs` lines 268-295);
    // `SubscriptionSource` the undeclared id 3 and the nil `events` member
    // as Decode (`subscription_tests.rs` lines 339-370); `ByteBuf` the map
    // and scalar sites and the trailing bytes as Decode
    // (`byte_buf_tests.rs` lines 75-89).
    ("DeleteOp", observe_reject::<DeleteOp>),
    ("CallOp", observe_reject::<CallOp>),
    ("GroupBy", observe_reject::<GroupBy>),
    ("CreateRepoOp", observe_reject::<crate::admin::CreateRepoOp>),
    ("AlterRepoOp", observe_reject::<crate::admin::AlterRepoOp>),
    (
        "SubscriptionSource",
        observe_reject::<crate::subscribe::SubscriptionSource>,
    ),
    (
        "serde_bytes::ByteBuf",
        observe_reject::<serde_bytes::ByteBuf>,
    ),
    // Round C4f (task #2115, item 5): every reject class is the exact oracle
    // case. `CorruptRecordRef`: the bin payload where the base58 string is
    // expected and the non-16-byte base58 text are both `Decode`
    // (`corrupt_record_ref_tests.rs` lines 84-98). `SchemaMigrationTarget`:
    // the unknown member id under `deny_unknown_fields` is `Decode`
    // (`schema_migration_admin_op_tests.rs` lines 288-296) and the
    // wrong-length base58 text hits the exact-16 bound (`Decode`).
    // `DropIndexOp`: the bin payload and the invalid base58 text at the
    // Option `request_id` site are `Decode` (`record_id_string_tests.rs`
    // lines 165-178). `SelectExpr`: the ten handwritten typed-error cases of
    // `select_expr_tests.rs` lines 247-262.
    ("CorruptRecordRef", observe_reject::<CorruptRecordRef>),
    (
        "SchemaMigrationTarget",
        observe_reject::<SchemaMigrationTarget>,
    ),
    ("DropIndexOp", observe_reject::<crate::admin::DropIndexOp>),
    ("SelectExpr", observe_reject::<crate::read::SelectExpr>),
    // Round C4j (task #2137): every class is the exact converted-oracle
    // case. `SchemaMigrationStatusRequest`: the extra request field under
    // `deny_unknown_fields` is Decode — the direct bare-struct frame, i.e.
    // the payload bytes 2.. of the enum-prefixed oracle case
    // (`schema_migration_admin_op_tests.rs` lines 279-287, prefix `81 00`
    // stripped because the shared JSON decodes the bare struct directly). `SetOp`: the undeclared member id 3 is Decode, the
    // bool at the TableRef site is InvalidShape (the wire TableRef visitor,
    // ops/table_ref.rs lines 177-179), the trailing bytes and the scalar
    // struct site are Decode (`set_op_tests.rs` lines 117-149).
    // `UpdateOp`: the undeclared id 5 and the string at the u64
    // `expected_version` site are Decode, the bool at the TableRef site is
    // InvalidShape, the trailing bytes and the scalar site are Decode
    // (`update_op_tests.rs` lines 231-273).
    (
        "SchemaMigrationStatusRequest",
        observe_reject::<SchemaMigrationStatusRequest>,
    ),
    // Design row 5 (task-scoped completeness): the RETURNING selectors refuse
    // the multi-segment Source path and the output-alias target `{0: slot}`
    // as Decode — the exact oracle cases of
    // `update_op_tests.rs::update_select_serialize_refuses_invalid_returning_fields_and_keeps_valid`.
    ("UpdateSelect", observe_reject::<UpdateSelect>),
    ("DeleteSelect", observe_reject::<DeleteSelect>),
    ("InsertSelect", observe_reject::<InsertSelect>),
    // Round 373 (`InsertOp.on_conflict` wire closure): the typed refusals of
    // the conflict clause — the unknown `ConflictAction` action id (id 1
    // beyond the single declared `Select`, a plain-enum unknown unsigned
    // identifier), the NIL marker at the numeric variant site of
    // `InsertConflict.action`, and the frame truncated inside the
    // `on_conflict` payload — are all the `Decode` class, pinned by
    // `converted/roots_side/insert_conflict_tests.rs`
    // `insert_on_conflict_typed_refusals_name_the_exact_contract_class`.
    ("InsertOp", observe_reject::<InsertOp>),
    // Round C4j-2 (task #2140): every class is the exact converted-oracle
    // case. `Pagination`: the unknown After/Page member ids are Decode
    // (`pagination_tests.rs` lines 311-380), the string/signed identifiers
    // are InvalidIdentifier, the empty map is InvalidShape and the
    // multi-entry map is MultipleEntries (lines 348-361).
    // `SelectItem`: the unknown Field/Aggregate/AggregateFn/Function member
    // ids are Decode (lines 258-272, 563-580) and the bare nil `c0` in the
    // `input` slot is InvalidShape (lines 593-617). `CreateIndexOp`: the
    // unknown member id 16 under `deny_unknown_fields` is Decode
    // (`create_index_op_tests.rs` lines 284-301).
    ("Pagination", observe_reject::<Pagination>),
    ("SelectItem", observe_reject::<SelectItem>),
    ("CreateIndexOp", observe_reject::<CreateIndexOp>),
    // Round C4k (task #2030, prompt 277): `FieldRuleDto` rejects the scalar
    // struct frame — the bare nil `c0` and the bare fixint `00` both arrive
    // at the struct header site as the serde `invalid_shape` -> `decode`
    // mapping (`field_rule_tests.rs` lines 505-514: scalar map keys ->
    // `InvalidIdentifier`; the scalar-at-struct-site cases follow the same
    // handwritten typed-error contract).
    ("FieldRuleDto", observe_reject::<crate::admin::FieldRuleDto>),
    // Standalone row-10 `FnCall` refusals: a duplicate known member (name)
    // inside the Complex payload map is the serde `duplicate field` Decode.
    ("FnCall", observe_reject::<FnCall>),
    ("CompareDto", observe_reject::<CompareDto>),
    // `ConstraintsDto` is closed via `deny_unknown_fields`; its reject
    // vectors (duplicate known member, unknown member) decode in this
    // harness.
    ("ConstraintsDto", observe_reject::<ConstraintsDto>),
    ("RemoveSchemaRuleOp", observe_reject::<RemoveSchemaRuleOp>),
    // Round C4k remainder: `QueryRecord` refuses the three non-finite
    // top-level f64 frames as Decode (`query_record.rs` visit_f64
    // 117-120; the JSON carries the exact NaN / +Inf / -Inf literals).
    ("QueryRecord", observe_reject::<QueryRecord>),
    // Round C4k remainder: the three DDL ops reject the undeclared member id
    // beyond their declaration range as Decode (the exact oracle frames:
    // `add_schema_rule_op_tests.rs` id 3 beyond 0..2,
    // `create_table_op_tests.rs` id 5 beyond 0..4,
    // `set_table_schema_op_tests.rs` id 4 beyond 0..3), and the cursor roots
    // reject the two-entry root map as MultipleEntries and the nil `Record`
    // payload as Decode (`cursor_roots_tests.rs`
    // `cursor_roots_reject_unknown_tag_and_wrong_member_count`).
    (
        "AddSchemaRuleOp",
        observe_reject::<crate::admin::AddSchemaRuleOp>,
    ),
    (
        "CreateTableOp",
        observe_reject::<crate::admin::CreateTableOp>,
    ),
    (
        "SetTableSchemaOp",
        observe_reject::<crate::admin::SetTableSchemaOp>,
    ),
    // Round S8a: the seed-status reply family rejects. `TypedReplyDto`
    // refuses the reserved ID 3, string/signed reply keys and multiple
    // reply entries as InvalidIdentifier/InvalidShape/MultipleEntries and
    // the trailing bytes as Decode (the carrier visitor, receipts/
    // typed_reply_dto_decode.rs); a bad row tag beyond {0,1} is
    // InvalidIdentifier (seed_subscription/row.rs). The envelope refuses a
    // string row element, the repository row refuses a missing member and
    // a 15-byte lineage, and the catalogue record refuses the unmodelled
    // index 14.
    (
        "TypedReplyDto",
        observe_reject::<crate::read::TypedReplyDto>,
    ),
    (
        "SeedSubscriptionLiveStatus",
        observe_reject::<crate::admin::SeedSubscriptionLiveStatus>,
    ),
    (
        "SeedRepositoryLiveStatus",
        observe_reject::<crate::admin::SeedRepositoryLiveStatus>,
    ),
    (
        "SeedCatalogueLiveStatus",
        observe_reject::<crate::admin::SeedCatalogueLiveStatus>,
    ),
    // Task #2329 completeness: the remaining reject-capable families drive the
    // same public `wire_decode` entry point as their accept twins.
    ("Select", observe_reject::<crate::read::Select>),
    ("ReadQuery", observe_reject::<crate::read::ReadQuery>),
    ("ReplResponse", observe_reject::<ReplResponse>),
];

/// Round SW6a (#459): the subscription families join the exhaustive
/// dispatch through the sibling tables; the concatenated view keeps the
/// "every accept/reject type appears exactly once and every entry is
/// exercised" guarantees over the full set.
fn accept_table() -> Vec<(&'static str, RoundtripFn)> {
    subscription_vectors::accept_table(TABLE)
        .into_iter()
        .chain(write_vectors::ACCEPT_TABLE.iter().copied())
        .collect()
}

fn reject_table() -> Vec<(&'static str, ObserveFn)> {
    subscription_vectors::reject_table(REJECT_TABLE)
        .into_iter()
        .chain(write_vectors::REJECT_TABLE.iter().copied())
        .collect()
}

#[test]
fn wire_dictionary_numeric_vectors() {
    let parsed: Vec<serde_json::Value> =
        serde_json::from_str(VECTORS_JSON).expect("numeric_vectors.json must be a JSON array");
    let mut failures = Vec::new();
    let mut vectors = Vec::new();
    for value in &parsed {
        match parse_vector(value) {
            Ok(v) => vectors.push(v),
            Err(e) => failures.push(format!("vector parse: {e}")),
        }
    }

    // Every vector name is unique.
    for i in 1..vectors.len() {
        if vectors[..i].iter().any(|v| v.name == vectors[i].name) {
            failures.push(format!("duplicate vector name `{}`", vectors[i].name));
        }
    }

    // The three session envelopes are defined in shamir-connect, which pins
    // these vectors byte for byte in its own tests; they have no table entry here.
    const CONNECT_OWNED: &[&str] = &[
        "RequestEnvelope",
        "ResponseEnvelope",
        "ErrorEnvelope",
        "PushEnvelope",
    ];
    vectors.retain(|v| !(v.family == "session-envelope" && CONNECT_OWNED.contains(&v.ty.as_str())));

    // Accepts: dispatch through the exhaustive table, assert exact bytes.
    // A `nilForm` vector carries the `{id: nil}` map form of a unit variant:
    // it must decode, and the canonical re-encode is the bare id of its
    // non-nil bare-id twin (same type + variant) in this fixture.
    for v in vectors.iter().filter(|v| v.kind == "accept") {
        let Some(&(_, roundtrip)) = accept_table().iter().find(|(ty, _)| *ty == v.ty) else {
            failures.push(format!(
                "`{}` (family `{}`): type `{}` is not in the table",
                v.name, v.family, v.ty
            ));
            continue;
        };
        if v.nil_form {
            // The `{id: nil}` map form decodes to the unit variant whose
            // canonical re-encode is the BARE id; require it to equal the
            // bytes of the non-nil bare-id vector of the SAME type + variant
            // (grounded in the fixture, no hardcoded ids here).
            let twin = vectors.iter().find(|w| {
                w.kind == "accept"
                    && w.family == "root"
                    && !w.nil_form
                    && w.ty == v.ty
                    && w.variant == v.variant
            });
            let Some(twin) = twin else {
                failures.push(format!(
                    "`{}`: nil-form vector has no bare-id accept twin for type `{}` variant `{}`",
                    v.name,
                    v.ty,
                    v.variant.as_deref().unwrap_or("?")
                ));
                continue;
            };
            match roundtrip(&v.bytes) {
                Ok(reencoded) if reencoded == twin.bytes => {}
                Ok(reencoded) => failures.push(format!(
                    "`{}`: nil-form re-encode must be the bare id of the twin `{}` ({:02x?}), got {:02x?}",
                    v.name, twin.name, twin.bytes, reencoded
                )),
                Err(e) => failures.push(format!("`{}`: nil-form decode failed: {e}", v.name)),
            }
            continue;
        }
        let expected = v.canonical_bytes.as_deref().unwrap_or(&v.bytes);
        match roundtrip(&v.bytes) {
            Ok(reencoded) if reencoded == expected => {}
            Ok(reencoded) => failures.push(format!(
                "`{}`: re-encode mismatch: expected {:02x?}, got {:02x?}",
                v.name, expected, reencoded
            )),
            Err(e) => failures.push(format!("`{}`: roundtrip failed: {e}", v.name)),
        }
    }

    // Rejects: the shared classifier must name the recorded class.
    for v in vectors.iter().filter(|v| v.kind == "reject") {
        let Some(&(_, observe)) = reject_table().iter().find(|(ty, _)| *ty == v.ty) else {
            failures.push(format!(
                "`{}` (family `{}`): reject type `{}` is not in the reject table",
                v.name, v.family, v.ty
            ));
            continue;
        };
        let Some(expected) = v.error.as_deref().and_then(expected_from_name) else {
            failures.push(format!(
                "`{}` (family `{}`): unknown error class `{:?}`",
                v.name, v.family, v.error
            ));
            continue;
        };
        match observe(&v.bytes) {
            Some(observed) if observed == expected => {}
            Some(observed) => failures.push(format!(
                "`{}` (family `{}`): observed error class {observed:?}, expected {expected:?}",
                v.name, v.family
            )),
            None => failures.push(format!(
                "`{}` (family `{}`): decode unexpectedly succeeded",
                v.name, v.family
            )),
        }
    }

    // Every class of the shared contract must have at least one reject vector.
    for class in [
        Expected::InvalidIdentifier,
        Expected::InvalidShape,
        Expected::MultipleEntries,
        Expected::Decode,
    ] {
        let covered = vectors.iter().any(|v| {
            v.kind == "reject" && v.error.as_deref().and_then(expected_from_name) == Some(class)
        });
        if !covered {
            failures.push(format!("typed-error class {class:?} has no reject vector"));
        }
    }

    // No table entry without a vector: an unused type fails.
    for (ty, _) in accept_table() {
        if !vectors.iter().any(|v| v.kind == "accept" && v.ty == ty) {
            failures.push(format!("table entry `{ty}` has no accept vector"));
        }
    }
    for (ty, _) in reject_table() {
        if !vectors.iter().any(|v| v.kind == "reject" && v.ty == ty) {
            failures.push(format!("reject table entry `{ty}` has no reject vector"));
        }
    }

    assert!(
        failures.is_empty(),
        "vector failures:\n{}",
        failures.join("\n")
    );
}
