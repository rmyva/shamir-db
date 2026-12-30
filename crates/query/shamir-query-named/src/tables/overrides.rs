//! Where the dictionary and the codec differ, or where a member has a named
//! form of its own. Each entry says why; a test fails when the dictionary
//! already says the same.

use self::Change::{Add, Drop, Flatten, Set, Tag};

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
    /// A member the dictionary lacks, in the form of `wire.txt`.
    Add(&'static str),
    /// Another member under the same number.
    Set(&'static str),
    /// A number no request writes.
    Drop(u64),
    /// The members of another struct, numbered from here on.
    Flatten { from: &'static str, first: u64 },
    /// The member that names the variant.
    Tag(&'static str),
}

const SCOPES: &str = "the codec has the scope table, filled in from the dictionaries of the \
     caller (wire/db_message.rs, ops/batch/req/batch_request.rs)";
const RETIRED: &str = "retired: refused on decode (ops/batch/req/batch_request.rs)";
const ENTRY: &str = "hand-written codec, the dictionary has only a note of the default \
     (ops/batch/ops/query_entry.rs)";
const NO_NONE: &str = "hand-written codec leaves out `None`, the dictionary has only a note";
const SLOT: &str = "the wire carries the ordinal of the item, the label stays with the caller";
const WRITE_SLOT: &str = "a write slot takes executable operands (ops/write/operand.rs)";
const RETURNING: &str = "one-segment field paths or the record id (ops/write/types.rs)";
const FIELD_PATH: &str = "a path of field ids, not of texts (admin/types/db/schema_ops.rs)";
const WIDER: &str = "left out it would reach further than one may have meant, and both clients \
     always write it";
const FLAT_RULE: &str = "the wire struct `FieldRuleWire` is flat (admin/types/db/schema_ops.rs)";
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
    of("DbRequest::create_cursor", Add("4 scopes Scopes"), SCOPES),
    of("DbRequest::get_record", Add("4 scopes Scopes"), SCOPES),
    of("DbRequest::kick_sessions", Set("1 session Option<u64> required"), WIDER),
    of("ChgrpOp", Set("1 group Option<u64> required"), WIDER),
    of("BatchRequest", Add("13 scopes Scopes skip=Vec::is_empty"), SCOPES),
    of("BatchRequest", Drop(1), RETIRED),
    of("BatchRequest", Drop(11), RETIRED),
    of("BatchRequest", Drop(12), RETIRED),
    of("BatchRequest", Set("0 id RequestId"), "the codec takes an unsigned integer only"),
    of("BatchRequest", Set("7 queries Queries"), "aliases become operation slots"),
    of("BatchRequest", Set("8 return_all bool default"), "the TypeScript client writes `false` for a left-out member, so that `return_result` of each entry decides (c4m/batch-request.ts)"),
    of("BatchRequest", Set("9 return_only Option<Vec<OpAlias>> default;skip=Option::is_none"), "aliases become operation slots"),
    of("QueryEntry", Set("1 return_result bool default=default_return_all"), ENTRY),
    of("QueryEntry", Set("2 after Vec<OpAlias> default;skip=Vec::is_empty"), ENTRY),
    of("QueryEntry", Set("3 when Option<Filter> default;skip=Option::is_none"), ENTRY),
    of("QueryEntry", Set("4 abort_on_skip bool default;skip=is_false"), ENTRY),
    of("ReplRequest", Tag("variant"), "the TypeScript builders tag it with `variant`, `op` is the root's (builders/stream/replication.ts)"),
    of("SelectItem::field", Set("1 alias OutputSlot"), SLOT),
    of("SelectItem::aggregate", Set("3 alias OutputSlot"), SLOT),
    of("SelectItem::count_all", Set("0 alias OutputSlot"), SLOT),
    of("SelectItem::aggregate_fn", Set("4 alias OutputSlot"), SLOT),
    of("SelectItem::function", Set("2 alias OutputSlot"), SLOT),
    of("SelectItem::expr", Set("1 alias OutputSlot"), SLOT),
    of("GroupBy", Set("0 fields Vec<IdPath>"), "a grouping key is a path, never an output or the record id (read/clause/group_by.rs)"),
    of("GroupBy", Add("2 output_slots OutputSlots"), "the codec has the output slots of the keys (read/clause/group_by.rs)"),
    of("UpdateOp", Set("2 set WriteDVal"), WRITE_SLOT),
    of("SetOp", Set("1 key WriteDVal"), WRITE_SLOT),
    of("SetOp", Set("2 value WriteDVal"), WRITE_SLOT),
    of("InsertOp", Drop(1), "retired number of the named rows"),
    of("InsertOp", Set("2 values Vec<InsertRow> skip=Vec::is_empty"), "the named rows; the wire member `records_idmsgpack` carries each as a BIN keyed by field ids"),
    of("InsertSelect", Set("0 fields Option<Vec<ReturningField>> default;skip=Option::is_none"), RETURNING),
    of("UpdateSelect", Set("1 fields Option<Vec<ReturningField>> default;skip=Option::is_none"), RETURNING),
    of("DeleteSelect", Set("0 fields Option<Vec<ReturningField>> default;skip=Option::is_none"), RETURNING),
    of("InsertConflict", Set("0 target Vec<FieldName>"), "each target is a field name, sent as a one-segment path (ops/write/insert_conflict.rs)"),
    of("FieldRuleDto", Drop(3), FLAT_RULE),
    of("FieldRuleDto", Set("2 keyset_safe bool default;skip=is_false"), FLAT_RULE),
    of("FieldRuleDto", Flatten { from: "ConstraintsDto", first: 3 }, FLAT_RULE),
    of("FieldRuleDto", Set("0 path IdPath"), FIELD_PATH),
    of("CompareDto", Set("0 other IdPath"), FIELD_PATH),
    of("ForeignKeyDto", Set("1 ref_field FieldName"), "a one-segment path of field ids (admin/types/db/schema_ops.rs)"),
    of("CreateIndexOp", Set("10 functional_args Option<Vec<DVal>> default;skip=Option::is_none"), "literal values with maps keyed by field ids (admin/types/ddl/index_ops.rs)"),
    of("SubscriptionSource", Set("4 filter Option<Filter> default;skip=Option::is_none"), NO_NONE),
    of("ListActivityReq", Set("2 limit Option<u32> default;skip=Option::is_none"), NO_NONE),
    of("ListActivityReq", Set("3 continuation Option<String> default;skip=Option::is_none"), NO_NONE),
    of("ListShapeStatsReq", Set("1 limit Option<u32> default;skip=Option::is_none"), NO_NONE),
    // Replies.
    of("QueryResult", Set("4 value Option<ResultValue> default;skip=Option::is_none"), "what the value is depends on the operation (read/core/results/query_result.rs)"),
    of("TransactionInfo", Set("2 reason Option<FaultLabel> default;skip=Option::is_none"), LABEL),
    of("TransactionInfo", Set("4 error Option<FaultLabel> default;skip=Option::is_none"), LABEL),
    of("ChangesSinceRecordChange", Set("1 key RecordKey"), PACKED),
    of("ChangesSinceRecordChange", Set("3 value Option<PackedRecord>"), PACKED),
    of("ReplResponse", Tag("variant"), "the TypeScript client tags it with `variant`, as it does the request (c4l/repl-roots.ts)"),
    of("ReplResponse::error", Set("1 fault_code u64"), "a number in the named form of the TypeScript client (c4l/repl-roots.ts)"),
];
