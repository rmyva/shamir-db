//! Where the dictionary and the codec differ, or where a member has a named
//! form of its own. Each entry says why; a test fails when the dictionary
//! already says the same.

use self::Change::{Drop, Flatten, Set, Tag};

/// One correction.
#[derive(Debug)]
pub(crate) struct Override {
    /// `Type` or `Enum::variant`.
    pub(crate) owner: &'static str,
    pub(crate) change: Change,
    pub(crate) reason: &'static str,
}

#[derive(Debug)]
pub(crate) enum Change {
    /// Another member under the same number, in the form of `wire.txt`.
    Set(&'static str),
    /// A number no request writes.
    Drop(u64),
    /// The members of another struct, numbered from here on.
    Flatten { from: &'static str, first: u64 },
    /// The member that names the variant.
    Tag(&'static str),
}

const SCOPES: &str = "filled in from the dictionaries of the caller \
     (wire/db_message.rs, ops/batch/req/batch_request.rs)";
const ALIAS: &str = "aliases become operation slots";
const WRITE_SLOT: &str = "a write slot takes executable operands (ops/write/operand.rs)";
const RETURNING: &str = "one-segment field paths or the record id (ops/write/types.rs)";
const WIDER: &str = "left out it would reach further than one may have meant, and both clients \
     always write it";
const FLAT_RULE: &str =
    "the wire struct `FieldRuleWire` is flat, the generated text does not tell \
     (admin/types/db/schema_ops.rs)";
const LABEL: &str = "the code; the whole fault stands beside it as `fault` (reply/walk/fault)";
const PACKED: &str = "a storage record keyed by field ids, and its id \
     (execute/admin_db/admin_retention.rs)";

const fn of(owner: &'static str, change: Change, reason: &'static str) -> Override {
    Override {
        owner,
        change,
        reason,
    }
}

#[rustfmt::skip]
pub(crate) const OVERRIDES: &[Override] = &[
    of("DbRequest::kick_sessions", Set("1 session Option<u64> required"), WIDER),
    of("ChgrpOp", Set("1 group Option<u64> required"), WIDER),
    of("BatchRequest", Set("0 id RequestId"), "a text stays with the caller, the wire gets 0"),
    of("BatchRequest", Set("7 queries Queries"), ALIAS),
    of("BatchRequest", Set("8 return_all bool default"), "the TypeScript client writes `false` for a left-out member, so that `return_result` of each entry decides (c4m/batch-request.ts)"),
    of("BatchRequest", Set("9 return_only Option<Vec<OpAlias>> default;skip=Option::is_none"), ALIAS),
    of("BatchRequest", Set("13 scopes Scopes skip=Vec::is_empty"), SCOPES),
    of("QueryEntry", Set("2 after Vec<OpAlias> default;skip=Vec::is_empty"), ALIAS),
    of("ReplRequest", Tag("variant"), "the TypeScript builders tag it with `variant`, `op` is the root's (builders/stream/replication.ts)"),
    of("GroupBy", Set("2 output_slots OutputSlots"), "the slots of the grouping keys, counted here (lower/read/shape.rs)"),
    of("OrderByItem", Set("1 direction OrderDirection default"), "the codec wants it; left out it is `asc` here"),
    of("UpdateOp", Set("2 set WriteDVal"), WRITE_SLOT),
    of("SetOp", Set("1 key WriteDVal"), WRITE_SLOT),
    of("SetOp", Set("2 value WriteDVal"), WRITE_SLOT),
    of("InsertOp", Set("2 values Vec<InsertRow> skip=Vec::is_empty"), "the named rows; the wire member `records_idmsgpack` carries each as a BIN keyed by field ids"),
    of("InsertSelect", Set("0 fields Option<Vec<ReturningField>> default;skip=Option::is_none"), RETURNING),
    of("UpdateSelect", Set("1 fields Option<Vec<ReturningField>> default;skip=Option::is_none"), RETURNING),
    of("DeleteSelect", Set("0 fields Option<Vec<ReturningField>> default;skip=Option::is_none"), RETURNING),
    of("InsertConflict", Set("0 target Vec<FieldName>"), "each target is a field name, sent as a one-segment path (ops/write/insert_conflict.rs)"),
    of("FieldRuleDto", Drop(3), FLAT_RULE),
    of("FieldRuleDto", Flatten { from: "ConstraintsDto", first: 3 }, FLAT_RULE),
    of("ForeignKeyDto", Set("1 ref_field FieldName"), "a one-segment path of field ids (admin/types/db/schema_ops.rs)"),
    // Replies.
    of("QueryResult", Set("4 value Option<ResultValue> default;skip=Option::is_none"), "what the value is depends on the operation (read/core/results/query_result.rs)"),
    of("TransactionInfo", Set("2 reason Option<FaultLabel> default;skip=Option::is_none"), LABEL),
    of("TransactionInfo", Set("4 error Option<FaultLabel> default;skip=Option::is_none"), LABEL),
    of("ChangesSinceRecordChange", Set("1 key RecordKey"), PACKED),
    of("ChangesSinceRecordChange", Set("3 value Option<PackedRecord>"), PACKED),
    of("AuditRecord", Set("8 details PackedValue"), "one MessagePack value inside of a BIN, its members named by texts (admin/types/repl/observe/audit.rs)"),
    of("ReplResponse", Tag("variant"), "the TypeScript client tags it with `variant`, as it does the request (c4l/repl-roots.ts)"),
    of("ReplResponse::error", Set("1 fault_code u64"), "a number in the named form of the TypeScript client (c4l/repl-roots.ts)"),
];
