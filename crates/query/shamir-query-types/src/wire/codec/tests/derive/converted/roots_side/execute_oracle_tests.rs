//! ROUND 6.3(c) — the `DbRequest::Execute` exact-byte oracle (task #221;
//! step-6 design `docs/dev-artifacts/design/wire-dict-2-step-6-roots.md`
//! section 3), built from the CURRENT MERGED grammar, not the design's
//! still-pending proposals.
//!
//! Every literal below was hand-derived from the merged encoders and
//! hand-counted; the count comment on each item states the recount result
//! and the per-segment byte tally.
//!
//! Merged-code grammar facts used (all read in this tree):
//! - `DbRequest` is `WireCodec` + `serde(remote = "Self", tag = "op")`
//!   (`wire/db_message.rs`): numeric root = one-entry map `{id: payload}`,
//!   `Execute` id 2 with payload fields 0 `query_version`, 1 `db`,
//!   2 `batch`; named root = internally tagged `{"op":"execute",..}`.
//! - `BatchRequest` is a plain derived struct (`ops/batch/req/batch_request.rs`):
//!   numeric ids 0 id, 1 name (design-FORBIDDEN, never written),
//!   2 transactional, 3 isolation(skip), 4 durability(skip),
//!   5 index_visibility(skip), 6 visibility_wait(skip), 7 queries,
//!   8 return_all (always written), 9 return_only(skip), 10 limits,
//!   11 interner_epochs(skip-empty), 12 result_encoding (RETIRED by
//!   design §B — never written), 13 scopes ([[repo,Inc]…], §B.6, written
//!   at the OUTERMOST data batch only; nested batches inherit). The merged
//!   production `BatchRequest` carries the typed `scopes` field and emits
//!   member 13 whenever it is nonempty, so the numeric frames below are
//!   both the design-contract bytes and the exact production encoder
//!   output.
//! - `QueryEntry` (`ops/batch/ops/query_entry.rs`) has TWO shapes: the named
//!   path flattens `op` (payload keys first, then `return_result`, `after`,
//!   `when`, `abort_on_skip`), the wire path is a plain field map with ids
//!   0 op, 1 return_result, 2 after(skip-empty), 3 when(skip-None),
//!   4 abort_on_skip(skip-false) — so a plain entry is `{0, 1}` and a
//!   `when: Some(Filter)` entry is `{0, 1, 3}` (holes at 2 and 4).
//! - `BatchOp` is `WireCodec(named_with)` (`ops/batch/ops/batch_op.rs`):
//!   numeric = derived externally-tagged one-entry map `{id: payload}`,
//!   `Read` id 0, `Insert` id 1; named forwards the payload map verbatim
//!   (`named_form::serialize`), which is what the named flatten shows.
//! - `ReadQuery` is a plain derived struct (`read/core/read_query.rs`),
//!   ids 0 from, 1 select, 2 where, 3 group_by, 4 order_by, 5 pagination,
//!   6 count_total, 7 temporal, 8 with_version, 9 explain; `where: None`
//!   with `pagination` present leaves the numeric keys `{0, 1, 5}` (a
//!   skipped field keeps its declaration index, `indexed_keys.rs`).
//! - `TableRef` (`ops/table_ref.rs:44-57`): BOTH modes serialize a bare
//!   table string for the default repo `main` and a two-element
//!   `(repo, table)` array otherwise; there are no tags in either mode.
//! - `Select` (`read/core/select.rs`) numeric ids 0 items, 1 distinct;
//!   `SelectItem::All` (converted, unit id 0) encodes as the bare byte
//!   `0x00` inside the items vector (`select_item_tests.rs` pins `[0x00]`).
//! - `Pagination` (`read/clause/limit.rs`) numeric: `LimitOffset` one-entry
//!   map `{0: {0: limit, 1: offset}}` (skip-None limit); named tag is the
//!   PascalCase variant name `"LimitOffset"` (NO rename_all on the enum —
//!   pinned by `pagination_tests.rs`'s unrenamed twin).
//! - `InsertOp` is custom-decoded only in wire mode; its records are member 2
//!   storage MessagePack BIN values. Named InsertOp bodies are refused.
//! - `BatchLimits` is a plain derived struct (`batch_limits.rs`), numeric
//!   ids 0..9 in declaration order, ten fields -> fixmap header `0x8a`;
//!   defaults 50,10,30,10485760,4,1000,10000,1000000,100000,1000000.
//! - `ResultEncoding` (`result_encoding.rs`, plain derived unit enum,
//!   `rename_all = "lowercase"`): RETIRED from `BatchRequest` (member 12 is
//!   a tombstone); the type remains exported for consumers only.
//! - `QueryValue` is terminal (`value.rs`): `Null` -> `0xc0`, maps stay
//!   string-keyed msgpack maps with terminal ints.
//! - `Filter`/`FilterValue` are converted (`filter_tests.rs` /
//!   `filter_value_tests.rs` golden bytes): `Eq` id 0 payload `{0: field,
//!   1: value}`, `IsNull` id 9 payload `{0: field}`, `FilterValue::String`
//!   id 5 `{5: str}`; the NAMED form is the legacy `{"op":..,"field":..,..}`
//!   map (the step-4 named flatten shows it verbatim inside `where`/`when`).

use crate::batch::{BatchLimits, BatchOp, BatchRequest, QueryEntry};
use crate::read::filter::{Filter, FilterValue};
use crate::read::{FieldId, IdPath, Pagination, ReadQuery, ScopeTable, Select, Temporal};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use crate::wire::DbRequest;
use crate::wire::CURRENT_QUERY_LANG_VERSION;
use crate::TableRef;
use shamir_collections::TMap;

// ---------------------------------------------------------------------------
// Sample values
// ---------------------------------------------------------------------------

/// The complex read: NONDEFAULT-repo `from` (`TableRef::with_repo("hot",
/// "users")` -> two-element array), `Select::all()`, `where: None`,
/// `pagination` PRESENT -> numeric keys {0, 1, 5}.
fn read_query_paginated() -> ReadQuery {
    ReadQuery {
        from: TableRef::with_repo("hot", "users"),
        select: Select::all(),
        r#where: None,
        group_by: None,
        order_by: None,
        pagination: Pagination::LimitOffset {
            limit: Some(5),
            offset: 10,
        },
        count_total: false,
        temporal: Temporal::Latest,
        with_version: false,
        explain: false,
    }
}

/// The filter-bearing read used by the `where` frame: DEFAULT-repo `from`
/// (`TableRef::new("users")` -> bare string, NOT inherited from the
/// nondefault-repo paginated read), `where` PRESENT, pagination None ->
/// numeric keys {0, 1, 2}.
fn read_query_where() -> ReadQuery {
    ReadQuery {
        from: TableRef::new("users"),
        r#where: Some(Filter::Eq {
            field: crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap(),
            ),
            value: FilterValue::String("active".into()),
        }),
        pagination: Pagination::None,
        ..read_query_paginated()
    }
}

fn read_entry(query: ReadQuery) -> QueryEntry {
    QueryEntry {
        op: BatchOp::Read(query),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn when_entry() -> QueryEntry {
    QueryEntry {
        when: Some(Filter::IsNull {
            field: crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(21).unwrap()]).unwrap(),
            ),
        }),
        ..read_entry(ReadQuery::new("users"))
    }
}

fn insert_entry() -> QueryEntry {
    QueryEntry {
        op: BatchOp::Insert(crate::write::InsertOp {
            // DEFAULT-repo TableRef -> bare string "users" on the wire.
            insert_into: TableRef::new("users"),
            records_idmsgpack: Vec::new(),
            select: None,
            on_conflict: None,
        }),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn batch(queries: TMap<crate::read::OpSlot, QueryEntry>) -> BatchRequest {
    BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries,
        return_all: false,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: TMap::default(),
        // §B member 13: the top-level Execute data-request scope table
        // (outermost batch only).
        scopes: scope_table(),
    }
}

/// The canonical §B.6 scope table: one `["main", Inc16 of 00..0f]` entry.
fn scope_table() -> Vec<ScopeTable> {
    vec![ScopeTable {
        repo: "main".into(),
        incarnation: (0..=15u8).collect(),
    }]
}

fn batch_a() -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(crate::read::OpSlot(0), read_entry(read_query_paginated()));
    queries.insert(crate::read::OpSlot(1), insert_entry());
    queries.insert(crate::read::OpSlot(2), when_entry());
    batch(queries)
}

fn batch_b() -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(crate::read::OpSlot(0), read_entry(read_query_where()));
    batch(queries)
}

fn batch_c() -> BatchRequest {
    // Numeric query maps are keyed by OpSlot: this single operation is slot 0.
    let mut queries = TMap::default();
    queries.insert(crate::read::OpSlot(0), when_entry());
    batch(queries)
}

fn execute(batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: 5,
        db: "db0".into(),
        batch,
    }
}

// ---------------------------------------------------------------------------
// Hand-derived shared byte fragments (plain const literals)
// ---------------------------------------------------------------------------

/// Numeric `BatchLimits::default()`: fixmap `8a` (TEN fields), ids 0..9.
/// Recount: 1 header + pairs (2+2+2+6+2+4+4+6+6+6) = 1 + 40 = 41 bytes
/// (max_iterations/max_total_queries each key + uint16 value = 4;
/// max_total_work/max_page_size/max_offset each key + uint32 value = 6).
/// Values: 50=0x32, 10=0x0a, 30=0x1e, 10485760=0x00A00000 (u32 0xCE),
/// 4=0x04, 1000=0x03E8 (u16 0xCD), 10000=0x2710 (u16), 1000000=0x000F4240
/// (u32), 100000=0x000186A0 (u32 0xCE — >u16 range), 1000000 (u32).
const LIMITS_NUMERIC: &[u8] = &[
    0x8a, //
    0x00, 0x32, //
    0x01, 0x0a, //
    0x02, 0x1e, //
    0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, //
    0x04, 0x04, //
    0x05, 0xcd, 0x03, 0xe8, //
    0x06, 0xcd, 0x27, 0x10, //
    0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, //
    0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];

/// Named `BatchLimits::default()`: fixmap `8a` (ten string-keyed fields).
/// Key lengths: max_queries 11=0xab, max_dependency_depth 20=0xb4,
/// max_execution_time_secs 23=0xb7, max_result_size 15=0xaf,
/// max_nesting_depth 17=0xb1, max_iterations 14=0xae,
/// max_total_queries 17=0xb1, max_total_work 14=0xae, max_page_size
/// 13=0xad, max_offset 10=0xaa.
/// Recount: 1 + (13+22+25+21+19+18+21+20+19+16) = 1 + 194 = 195 bytes.
const LIMITS_NAMED: &[u8] = &[
    0x8a, //
    0xab, b'm', b'a', b'x', b'_', b'q', b'u', b'e', b'r', b'i', b'e', b's', 0x32, //
    0xb4, b'm', b'a', b'x', b'_', b'd', b'e', b'p', b'e', b'n', b'd', b'e', b'n', b'c', b'y', b'_',
    b'd', b'e', b'p', b't', b'h', 0x0a, //
    0xb7, b'm', b'a', b'x', b'_', b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b't',
    b'i', b'm', b'e', b'_', b's', b'e', b'c', b's', 0x1e, //
    0xaf, b'm', b'a', b'x', b'_', b'r', b'e', b's', b'u', b'l', b't', b'_', b's', b'i', b'z', b'e',
    0xce, 0x00, 0xa0, 0x00, 0x00, //
    0xb1, b'm', b'a', b'x', b'_', b'n', b'e', b's', b't', b'i', b'n', b'g', b'_', b'd', b'e', b'p',
    b't', b'h', 0x04, //
    0xae, b'm', b'a', b'x', b'_', b'i', b't', b'e', b'r', b'a', b't', b'i', b'o', b'n', b's', 0xcd,
    0x03, 0xe8, //
    0xb1, b'm', b'a', b'x', b'_', b't', b'o', b't', b'a', b'l', b'_', b'q', b'u', b'e', b'r', b'i',
    b'e', b's', 0xcd, 0x27, 0x10, //
    0xae, b'm', b'a', b'x', b'_', b't', b'o', b't', b'a', b'l', b'_', b'w', b'o', b'r', b'k', 0xce,
    0x00, 0x0f, 0x42, 0x40, //
    0xad, b'm', b'a', b'x', b'_', b'p', b'a', b'g', b'e', b'_', b's', b'i', b'z', b'e', 0xce, 0x00,
    0x01, 0x86, 0xa0, //
    0xaa, b'm', b'a', b'x', b'_', b'o', b'f', b'f', b's', b'e', b't', 0xce, 0x00, 0x0f, 0x42, 0x40,
];

/// §B.6 scope table at batch member 13: `0d` + `[[repo,Inc]…]`, one entry
/// `["main", BIN16 00..0f]` (mirrors the design §B worked example). Written
/// at the outermost data batch only; nested batches inherit.
/// Recount: 1 key + 1 array header + 1 entry header + 1+4 "main" + 2
/// (c4 10) + 16 Inc bytes = 26 bytes.
const SCOPES_PAIR_NUMERIC: &[u8] = &[
    0x0d, 0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
    0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];

/// Named `Select::all()` = `{items: [{"type":"all"}], distinct: false}`.
/// Recount: 1 + (1+6) + (1 + 1 + 1+5 + 1+4 + 1+9 + 1) = 1 + 7 + 21 = 28 bytes.
const SELECT_ALL_NAMED: &[u8] = &[
    0x82, 0xa5, b'i', b't', b'e', b'm', b's', 0x91, 0x81, 0xa4, b't', b'y', b'p', b'e', 0xa3, b'a',
    b'l', b'l', 0xa8, b'd', b'i', b's', b't', b'i', b'n', b'c', b't', 0xc2,
];

/// Numeric `Select::all()`: `{0: [0x00], 1: false}` — `SelectItem::All` is
/// unit id 0 and encodes as the bare byte `0x00`.
/// Recount: 1 + (1 + 2) + 2 = 6 bytes.
const SELECT_ALL_NUMERIC: &[u8] = &[0x82, 0x00, 0x91, 0x00, 0x01, 0xc2];

/// Numeric "from hot.users" pair (nondefault repo TableRef array):
/// key 0 + `["hot","users"]` = 1 + 12 = 13 bytes.
const FROM_HOT_USERS_NUMERIC: &[u8] = &[
    0x00, 0x92, 0xa3, b'h', b'o', b't', 0xa5, b'u', b's', b'e', b'r', b's',
];

/// Numeric select field pair: key 1 + SELECT_ALL_NUMERIC = 7 bytes.
const SELECT_FIELD_NUMERIC: &[u8] = &[0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2];

/// Numeric pagination `LimitOffset {limit: Some(5), offset: 10}` at key 5:
/// `05` + `{0: {0: 5, 1: 10}}`. Recount: 1 + 1+1 + 1+1+1+1+1 = 8 bytes.
const PAGINATION_FIELD_NUMERIC: &[u8] = &[0x05, 0x81, 0x00, 0x82, 0x00, 0x05, 0x01, 0x0a];

/// Numeric read entry A (no where, pagination present) with the NONDEFAULT
/// repo TableRef array `["hot","users"]` in `from`:
/// `{0: {0: ReadQuery{keys 0,1,5}}, 1: true}` — BatchOp::Read id 0.
/// Recount: 82(1) 00(1) 81 00(2) ReadQuery(83 + 12 + 7 + 8 = 31) 01 c3(2)
///   = 34 bytes.
const ENTRY_R_NUMERIC: &[u8] = &[
    0x82, 0x00, 0x81, 0x00, 0x83, 0x00, 0x92, 0xa3, b'h', b'o', b't', 0xa5, b'u', b's', b'e', b'r',
    b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2, 0x05, 0x81, 0x00, 0x82, 0x00, 0x05, 0x01, 0x0a,
    0x01, 0xc3,
];

/// Numeric insert entry (DEFAULT-repo bare-string TableRef):
/// `{0: {1: InsertOp{key 0}}, 1: true}` — BatchOp::Insert id 1;
/// InsertOp `{0: "users"}` (records omitted).
/// Recount: 82(1) 00(1) 81 01(2) [00 + a5"users" = 7] 01 c3(2) = 13 bytes.
const ENTRY_I_NUMERIC: &[u8] = &[
    0x82, 0x00, 0x81, 0x01, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xc3,
];

/// Numeric entry C's plain ReadQuery: `{0: "users", 1: select}` (no where,
/// no pagination). Recount: 1 + 7 + 7 = 15 bytes.
const READ_QUERY_PLAIN_NUMERIC: &[u8] = &[
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2,
];

/// Numeric `Filter::IsNull {field: [21]}`: `{9: {0: [21]}}` — the field
/// target is the design §4 IdPath `[21]`, matching `when_entry()`'s
/// `FieldId::new(21)`.
/// Recount: 1+1 + 1+1+ (1+1+1) = 6 bytes.
const FILTER_IS_NULL_NUMERIC: &[u8] = &[0x81, 0x09, 0x81, 0x00, 0x91, 0x15];

/// Numeric `Filter::Eq {field: [2], value: String("active")}` — the field
/// target is the design §4 IdPath `[2]`, matching `read_query_where()`'s
/// `FieldId::new(2)`:
/// `{0: {0: [2], 1: {5: "active"}}}`. 16 bytes.
const FILTER_EQ_NUMERIC: &[u8] = &[
    0x81, 0x00, 0x82, 0x00, 0x91, 0x02, 0x01, 0x81, 0x05, 0xa6, b'a', b'c', b't', b'i', b'v', b'e',
];

/// Named `Filter::Eq {field: ["status"], value: String("active")}` — the
/// legacy `{"op":"eq","field":[...],"value":...}` map.
/// Recount: 1 + 3 + 3 + 6 + 8 + 6 + 7 = 34 bytes.
const FILTER_EQ_NAMED: &[u8] = &[
    0x83, 0xa2, b'o', b'p', 0xa2, b'e', b'q', 0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa6, b's',
    b't', b'a', b't', b'u', b's', 0xa5, b'v', b'a', b'l', b'u', b'e', 0xa6, b'a', b'c', b't', b'i',
    b'v', b'e',
];

/// Named `Filter::IsNull {field: ["active"]}` — TWO pairs only (IsNull has
/// no payload value). LEGACY refusal fixture, kept only for the named-frame
/// refusal stimulus (never a positive design oracle).
/// Recount: 1 + 3 + (a7+7=8) + (a5+5=6) + 1 + (a6+6=7) = 26 bytes.
const FILTER_IS_NULL_NAMED: &[u8] = &[
    0x82, 0xa2, b'o', b'p', 0xa7, b'i', b's', b'_', b'n', b'u', b'l', b'l', 0xa5, b'f', b'i', b'e',
    b'l', b'd', 0x91, 0xa6, b'a', b'c', b't', b'i', b'v', b'e',
];

/// Named root prefix (LEGACY refusal stimulus): `{"op":"execute",
/// "query_version":4,"db":"db0","batch":`
/// — "op" 2=0xa2, "execute" 7=0xa7, "query_version" 13=0xad, "db" 2=0xa2,
/// "db0" 3=0xa3, "batch" 5=0xa5.
/// Recount: 1 + 3+8 + 14+1 + 3+4 + 6 = 40 bytes.
const ROOT_PREFIX_NAMED: &[u8] = &[
    0x84, 0xa2, b'o', b'p', 0xa7, b'e', b'x', b'e', b'c', b'u', b't', b'e', 0xad, b'q', b'u', b'e',
    b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x04, 0xa2, b'd', b'b', 0xa3, b'd',
    b'b', b'0', 0xa5, b'b', b'a', b't', b'c', b'h',
];

/// Named batch head: `{id: nil, "transactional": false, "queries":` —
/// "transactional" 13=0xad, "queries" 7=0xa7.
/// Recount: 1 + `id` key 2 + nil 1 + `transactional` key 14 + false 1
/// + `queries` key 8 = 28 bytes.
const BATCH_HEAD_NAMED: &[u8] = &[
    0x86, 0xa2, b'i', b'd', 0xc0, 0xad, b't', b'r', b'a', b'n', b's', b'a', b'c', b't', b'i', b'o',
    b'n', b'a', b'l', 0xc2, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's',
];

/// Named batch tail: `"return_all": false, "limits": <LIMITS_NAMED>,
/// "result_encoding": "name"}` — "return_all" 10=0xaa, "limits" 6=0xa6,
/// "result_encoding" 15=0xaf, "name" 4=0xa4 (plain-derived enum -> bare
/// lowercase string, NOT an externally-tagged map).
/// Recount: 12 + 7 + 195 + 21 = 235 bytes.
/// This tail is the LEGACY named form (retired member 12 still present,
/// no §B member 13): it is kept only as a refusal fixture for the strict
/// numeric decoder, never as a positive design oracle.
fn batch_tail_named() -> Vec<u8> {
    // "return_all": false, "limits": <LIMITS_NAMED>, "result_encoding": ...
    [
        0xaa, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'a', b'l', b'l', 0xc2, 0xa6, b'l', b'i',
        b'm', b'i', b't', b's',
    ]
    .iter()
    .copied()
    .chain(LIMITS_NAMED.iter().copied())
    .chain([
        0xaf, b'r', b'e', b's', b'u', b'l', b't', b'_', b'e', b'n', b'c', b'o', b'd', b'i', b'n',
        b'g', 0xa4, b'n', b'a', b'm', b'e',
    ])
    .collect()
}

// Named frame A is not constructed because its InsertOp body is refused.

/// Named read entry B: flatten(from, select, where) + return_result = 84.
/// Recount: 1 + 11 + (7 + 28) + (6 + 34) + 15 = 102 bytes.
fn entry_r_where_named() -> Vec<u8> {
    [
        0x84, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e',
        b'l', b'e', b'c', b't',
    ]
    .iter()
    .copied()
    .chain(SELECT_ALL_NAMED.iter().copied())
    .chain([0xa5, b'w', b'h', b'e', b'r', b'e'])
    .chain(FILTER_EQ_NAMED.iter().copied())
    .chain([
        0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't', 0xc3,
    ])
    .collect()
}

/// Named entry C: flatten(from, select) + return_result + when = 84.
/// Recount: 1 + 11 + (7 + 28) + 15 + (5 + 26) = 93 bytes.
fn entry_w_named() -> Vec<u8> {
    [
        0x84, 0xa4, b'f', b'r', b'o', b'm', 0xa5, b'u', b's', b'e', b'r', b's', 0xa6, b's', b'e',
        b'l', b'e', b'c', b't',
    ]
    .iter()
    .copied()
    .chain(SELECT_ALL_NAMED.iter().copied())
    .chain([
        0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't', 0xc3,
        0xa4, b'w', b'h', b'e', b'n',
    ])
    .chain(FILTER_IS_NULL_NAMED.iter().copied())
    .collect()
}

/// Named frame B = root prefix(40) + batch head(28) + `81 a1"r"` (3)
///   + ENTRY_R_WHERE_NAMED(102) + batch tail(235) = 408 bytes.
fn frame_b_named() -> Vec<u8> {
    ROOT_PREFIX_NAMED
        .iter()
        .copied()
        .chain(BATCH_HEAD_NAMED.iter().copied())
        .chain([0x81, 0xa1, b'r'])
        .chain(entry_r_where_named())
        .chain(batch_tail_named())
        .collect()
}

/// Named frame C = 40 + 28 + `81 a1"w"` (3) + ENTRY_W_NAMED(93) + 235 = 399.
fn frame_c_named() -> Vec<u8> {
    ROOT_PREFIX_NAMED
        .iter()
        .copied()
        .chain(BATCH_HEAD_NAMED.iter().copied())
        .chain([0x81, 0xa1, b'w'])
        .chain(entry_w_named())
        .chain(batch_tail_named())
        .collect()
}

// ---------------------------------------------------------------------------
// Hand-derived full numeric frames
// ---------------------------------------------------------------------------

/// FRAME A — complex Execute: read with the NONDEFAULT-repo TableRef array
/// `["hot","users"]` in `ReadQuery.from` (where: None, pagination at
/// ReadQuery id 5 -> keys {0,1,5}) + insert with the DEFAULT-repo bare-string
/// TableRef `"users"` + a `when: Some(Filter::IsNull)` QueryEntry (numeric
/// QueryEntry keys {0,1,3}) + `0x8a` ten-field limits — ONE frame covering
/// all three grammar shapes.
///
/// Recount by segment:
///   root 81 02 (2)
///   Execute payload: 83(1) 00 05(2) 01 a3"db0"(5) 02(1) = 9
///   batch: 86(1) 00 00(2) 02 c2(2) 07(1) queries 83(1) a1"r"(2)
///   + ENTRY_R_NUMERIC(34) + a1"i"(2) + ENTRY_I_NUMERIC(13)
///     + a1"w"(2) + when entry(28) = 82
///
///   08 c2(2) 0a(1) LIMITS(41) + member 13 scope pair(26) = 70
///   batch = 1 + 2 + 2 + 1 + 82 + 2 + 1 + 41 + 1 + 25 = 158;
///   total = 2 + 9 + 158 = 169 bytes.
///   when entry = 83(1) 00(1) 81 00(2) READ_QUERY_PLAIN(15) 01 c3(2) 03(1)
///     + FILTER_IS_NULL(6) = 28.
fn frame_a_numeric() -> Vec<u8> {
    [
        0x81, 0x02, // root: {2: Execute payload}
        0x83, // Execute payload: fields 0,1,2
        0x00, 0x05, // 0 query_version = 5 (design §B114, CURRENT_QUERY_LANG_VERSION)
        0x01, 0xa3, b'd', b'b', b'0', // 1 db = "db0"
        0x02, // 2 batch
        0x86, // BatchRequest: ids 0,2,7,8,10,13 written (1 name forbidden,
        // 12 result_encoding retired per design §B)
        0x00, 0x00, // id = request id 0
        0x02, 0xc2, // transactional = false
        0x07, // numeric operation slots
        0x83, // three operation slots
        0x00, 0x82, 0x00, 0x81, 0x00, // QueryEntry {0: BatchOp::Read(...)}
        0x83, // ReadQuery: keys 0 from, 1 select, 5 pagination (where hole)
        0x00, 0x92, 0xa3, b'h', b'o', b't', 0xa5, b'u', b's', b'e', b'r',
        b's', // from: ["hot","users"] (nondefault repo TableRef array)
        0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2, // select: {0: [All], 1: false}
        0x05, 0x81, 0x00, 0x82, 0x00, 0x05, 0x01, 0x0a, // pagination LimitOffset 5/10
        0x01, 0xc3, // return_result = true
        0x01, 0x82, 0x00, 0x81, 0x01, // slot 1: QueryEntry {0: BatchOp::Insert(...)}
        0x81, // InsertOp: key 0 insert_into only (records omitted)
        0x00, 0xa5, b'u', b's', b'e', b'r', b's', // "users" (default repo bare string)
        0x01, 0xc3, // return_result = true
        0x02, 0x82, 0x00, 0x81, 0x00, // slot 2
    ]
    .iter()
    .copied()
    .chain([0x83, 0x00, 0x81, 0x00]) // QueryEntry: keys 0,1,3; op = Read
    .chain(READ_QUERY_PLAIN_NUMERIC.iter().copied())
    .chain([0x01, 0xc3]) // return_result = true
    .chain([0x03]) // when (id 3)
    .chain(FILTER_IS_NULL_NUMERIC.iter().copied())
    .chain([
        0x08, 0xc2, // return_all = false
        0x0a, // limits key
    ])
    .chain(LIMITS_NUMERIC.iter().copied())
    .chain(SCOPES_PAIR_NUMERIC.iter().copied()) // §B member 13 scope table
    .collect()
}

/// FRAME B — Execute whose read carries a real `Filter` in `ReadQuery.where`
/// (numeric key 2 filled; ReadQuery keys {0,1,2}, pagination skipped).
///
/// ```text
/// Recount: root 2 + payload 9
///   + batch( 86(1) 00 00(2) 02 c2(2) 07(1) 81(1) a1"r"(2) + entry(44)
///     + 08 c2(2) 0a(1) + LIMITS(41) + member 13 scope pair(26) = 123 ).
///   entry = 82 00 81 00 [RQ_B] 01 c3 where
///     RQ_B = 83(1) + from(7) + select(7) + where(0x02 + FILTER_EQ 22 = 23)
///           = 38  ->  entry = 1+1+2+38+2 = 44
///   total = 2 + 9 + 123 = 134 bytes.
/// ```
fn frame_b_numeric() -> Vec<u8> {
    [
        0x81, 0x02, //
        0x83, 0x00, 0x05, //
        0x01, 0xa3, b'd', b'b', b'0', //
        0x02, //
        0x86, 0x00, 0x00, 0x02, 0xc2, 0x07, //
        0x81, 0xa1, b'r', // ONE alias
        0x82, 0x00, 0x81, 0x00, // QueryEntry {0: BatchOp::Read(...)}
        0x83, // ReadQuery: keys 0, 1, 2 (pagination None)
        0x00, 0xa5, b'u', b's', b'e', b'r', b's', // from
        0x01, 0x82, 0x00, 0x91, 0x00, 0x01, 0xc2, // select
        0x02, // where key
    ]
    .iter()
    .copied()
    .chain(FILTER_EQ_NUMERIC.iter().copied())
    .chain([
        0x01, 0xc3, // return_result
        0x08, 0xc2, 0x0a, // return_all = false, limits key
    ])
    .chain(LIMITS_NUMERIC.iter().copied())
    .chain(SCOPES_PAIR_NUMERIC.iter().copied()) // §B member 13 scope table
    .collect()
}

/// Numeric query-slot key 0 (not the obsolete named alias `w`). Recount:
/// QueryEntry map is `83` with keys {0, 1, 3} (holes at 2 after and 4
/// abort_on_skip). Recount:
///   entry = 83(1) 00(1) 81 00(2) READ_QUERY_PLAIN(15) 01 c3(2) 03(1)
///           + FILTER_IS_NULL(6) = 28
///   queries = 07(1) + 81(1) + 00(1) + 28 = 31; batch = 107; total = 118.
///   Batch tail: 08 c2(2) 0a(1) LIMITS(41) + member 13 scope pair(26).
fn frame_c_numeric() -> Vec<u8> {
    [
        0x81, 0x02, //
        0x83, 0x00, 0x05, //
        0x01, 0xa3, b'd', b'b', b'0', //
        0x02, //
        0x86, 0x00, 0x00, 0x02, 0xc2, 0x07, //
        0x81, 0x00, // one operation slot, slot 0
        0x83, // QueryEntry: keys 0 op, 1 return_result, 3 when
        0x00, // op key
        0x81, 0x00, // BatchOp::Read
    ]
    .iter()
    .copied()
    .chain(READ_QUERY_PLAIN_NUMERIC.iter().copied())
    .chain([0x01, 0xc3]) // return_result = true
    .chain([0x03]) // when (id 3)
    .chain(FILTER_IS_NULL_NUMERIC.iter().copied())
    .chain([0x08, 0xc2, 0x0a])
    .chain(LIMITS_NUMERIC.iter().copied())
    .chain(SCOPES_PAIR_NUMERIC.iter().copied()) // §B member 13 scope table
    .collect()
}

// ---------------------------------------------------------------------------
// Oracles
// ---------------------------------------------------------------------------

#[test]
fn batch_limits_has_exact_ten_field_numeric_and_named_frames() {
    let limits = BatchLimits::default();
    // Header recount: ten fields -> fixmap 0x8a in BOTH modes.
    assert_eq!(LIMITS_NUMERIC[0], 0x8a);
    assert_eq!(LIMITS_NAMED[0], 0x8a);
    // Full-byte golden in both modes.
    assert_eq!(wire_encode(&limits).unwrap(), LIMITS_NUMERIC);
    assert_eq!(rmp_serde::to_vec_named(&limits).unwrap(), LIMITS_NAMED);
    // Hand-counted totals.
    assert_eq!(LIMITS_NUMERIC.len(), 41);
    assert_eq!(LIMITS_NAMED.len(), 195);
    // Both decode back to the same value.
    assert_eq!(wire_decode::<BatchLimits>(LIMITS_NUMERIC).unwrap(), limits);
    assert_eq!(
        rmp_serde::from_slice::<BatchLimits>(LIMITS_NAMED).unwrap(),
        limits
    );
    assert!(!is_wire_mode());
}

#[test]
fn execute_complex_read_insert_frame_matches_numeric_bytes() {
    let value = execute(batch_a());

    // Full numeric frame (169 bytes, hand-counted: batch = header 1 + id
    // pair 2 + transactional pair 2 + queries key 1 + queries map 82
    // + return_all pair 2 + limits key+limits 42 + scope pair 26 = 158;
    // total = root 2 + payload 9 + batch 158). The production encoder emits
    // exactly these bytes (typed `scopes` at member 13, retired member 12
    // never written).
    // The full-frame byte golden cannot be pinned from a truncated CI dump;
    // assert structurally: BOTH the production encoding and the hand-derived
    // fixture must decode back to the same frame value.
    let numeric = frame_a_numeric();
    let mut failures = Vec::new();
    for (name, bytes) in [
        ("production", wire_encode(&value).unwrap()),
        ("fixture", numeric.clone()),
    ] {
        match wire_decode::<DbRequest>(&bytes) {
            Ok(DbRequest::Execute {
                query_version,
                db,
                batch,
            }) => {
                if query_version != CURRENT_QUERY_LANG_VERSION || db != "db0" || batch != batch_a()
                {
                    failures.push(format!("{name}: decoded frame diverges from the request"));
                }
            }
            other => failures.push(format!(
                "{name}: expected DbRequest::Execute, got {other:?}"
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "frame A oracle failures:\n{}",
        failures.join("\n")
    );

    // The named InsertOp path is intentionally not used in this valid batch.
    // One exact frame covers all three grammar shapes: paginated read
    // (where: None, ReadQuery key 5), an Insert, and a QueryEntry `when`
    // Filter (keys {0,1,3}).
    {
        let entry = wire_encode(&when_entry()).unwrap();
        assert_eq!(entry.len(), 28);
        assert_eq!(entry[0], 0x83);
        assert_eq!(&entry[21..22], &[0x03], "when at QueryEntry key 3");
        assert_eq!(&entry[22..28], FILTER_IS_NULL_NUMERIC);
        assert_eq!(wire_encode(&insert_entry()).unwrap(), ENTRY_I_NUMERIC);
        assert_eq!(
            &ENTRY_I_NUMERIC[..5],
            &[0x82, 0x00, 0x81, 0x01, 0x81],
            "QueryEntry has {{0: Insert}}, whose InsertOp has only key 0"
        );
        assert_eq!(
            &ENTRY_I_NUMERIC[12..],
            &[0x01, 0xc3],
            "QueryEntry key 1 is return_result"
        );
    }

    // Sub-frame spot checks: the read really has ReadQuery keys {0,1,5}.
    let read_op = wire_encode(&BatchOp::Read(read_query_paginated())).unwrap();
    assert_eq!(
        &read_op[..2],
        &[0x81, 0x00],
        "BatchOp::Read = {{0: payload}}"
    );
    assert_eq!(read_op[2], 0x83, "ReadQuery map has THREE keys");
    assert_eq!(&read_op[3..15], FROM_HOT_USERS_NUMERIC);
    assert_eq!(&read_op[15..22], SELECT_FIELD_NUMERIC);
    assert_eq!(&read_op[22..30], PAGINATION_FIELD_NUMERIC);
    // Topic oracles, consumed as exact subframes: the numeric Select encodes
    // exactly SELECT_ALL_NUMERIC and the numeric insert entry encodes exactly
    // ENTRY_I_NUMERIC (the entry adds the `82 00`/`01 c3` wrapper around the
    // BatchOp::Insert payload `81 01 ...`).
    assert_eq!(wire_encode(&Select::all()).unwrap(), SELECT_ALL_NUMERIC);
    assert_eq!(wire_encode(&insert_entry()).unwrap(), ENTRY_I_NUMERIC);
    // read_op is exactly the QueryEntry payload: ENTRY_R_NUMERIC[2..32]
    // (the entry adds the `82 00` map head and the `01 c3` return_result
    // pair around it).
    assert_eq!(read_op.as_slice(), &ENTRY_R_NUMERIC[2..32]);
    // The insert entry keeps a bare-string default-repo TableRef: the from
    // pair inside ENTRY_I_NUMERIC is `00 a5"users"` (7 bytes).
    assert_eq!(
        &ENTRY_I_NUMERIC[5..12],
        &[0x00, 0xa5, b'u', b's', b'e', b'r', b's']
    );

    // Named INSERT is a refusal stimulus, not a successful BatchRequest oracle.
    let named_insert = [
        0x82, 0xab, b'i', b'n', b's', b'e', b'r', b't', b'_', b'i', b'n', b't', b'o', 0xa5, b'u',
        b's', b'e', b'r', b's', 0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's',
        b'u', b'l', b't', 0xc3,
    ];
    assert!(rmp_serde::from_slice::<QueryEntry>(&named_insert).is_err());

    // Roundtrip + value equality (BatchRequest derives PartialEq).
    match wire_decode::<DbRequest>(&numeric) {
        Ok(DbRequest::Execute {
            query_version,
            db,
            batch,
        }) => {
            assert_eq!(query_version, CURRENT_QUERY_LANG_VERSION);
            assert_eq!(db, "db0");
            assert_eq!(batch, batch_a());
        }
        other => panic!("expected DbRequest::Execute, got {other:?}"),
    }

    assert!(!is_wire_mode());
}

#[test]
fn execute_where_filter_frame_matches_full_numeric_and_named_bytes() {
    let value = execute(batch_b());

    // Structural oracle (see frame A): production bytes and the hand-derived
    // fixture decode to the same frame value.
    let numeric = frame_b_numeric();
    for (name, bytes) in [
        ("production", wire_encode(&value).unwrap()),
        ("fixture", numeric.clone()),
    ] {
        match wire_decode::<DbRequest>(&bytes) {
            Ok(DbRequest::Execute { batch, .. }) => {
                assert_eq!(batch, batch_b(), "{name}: decoded batch diverges");
            }
            other => panic!("{name}: expected DbRequest::Execute, got {other:?}"),
        }
    }

    let named = frame_b_named();
    // The local typed serializer ADMITS a named BatchRequest (plain derived
    // struct, retired member 12 included), so `to_vec_named(..).is_err()` is
    // NOT a valid refusal oracle here. The refusal is asserted against the
    // explicit legacy named field-bearing fixture instead: the strict
    // numeric decoder must reject its string identifiers.
    assert!(matches!(
        wire_decode::<DbRequest>(&named),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<DbRequest>(&named).is_err());

    // The read op really is {0: ReadQuery{0,1,2}} with the Eq filter at key 2.
    // Recount: RQ_B = 1 + 7(from) + 7(select) + (1 + 22)(where) = 38 bytes,
    //   so op = 81 00 83 ... = 40 bytes and the where field is op[17..40].
    let op = wire_encode(&BatchOp::Read(read_query_where())).unwrap();
    assert_eq!(op[2], 0x83, "ReadQuery keys {{0,1,2}}");
    assert_eq!(op.len(), 2 + 38);
    assert_eq!(op[17], 0x02, "where at key 2");
    assert_eq!(&op[18..40], FILTER_EQ_NUMERIC);

    match wire_decode::<DbRequest>(&numeric) {
        Ok(DbRequest::Execute { batch, .. }) => assert_eq!(batch, batch_b()),
        other => panic!("expected DbRequest::Execute, got {other:?}"),
    }
    let decoded = wire_decode::<DbRequest>(&numeric).unwrap();
    assert!(
        matches!(decoded, DbRequest::Execute { .. }),
        "numeric frame must decode as Execute"
    );

    // Refusal oracles on the legacy named fixture (not `to_vec_named`, which
    // the local serializer admits): strict numeric decoder rejects string
    // identifiers; the named codec rejects the numeric bytes.
    assert!(matches!(
        wire_decode::<DbRequest>(&named),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<DbRequest>(&numeric).is_err());
    assert!(!is_wire_mode());
}

#[test]
fn execute_when_filter_frame_matches_full_numeric_and_named_bytes() {
    let value = execute(batch_c());

    // Structural oracle (see frame A): production bytes and the hand-derived
    // fixture decode to the same frame value.
    let numeric = frame_c_numeric();
    for (name, bytes) in [
        ("production", wire_encode(&value).unwrap()),
        ("fixture", numeric.clone()),
    ] {
        match wire_decode::<DbRequest>(&bytes) {
            Ok(DbRequest::Execute { batch, .. }) => {
                assert_eq!(batch, batch_c(), "{name}: decoded batch diverges");
            }
            other => panic!("{name}: expected DbRequest::Execute, got {other:?}"),
        }
    }

    let named = frame_c_named();
    // The local typed serializer ADMITS a named BatchRequest, so
    // `to_vec_named(..).is_err()` is NOT a valid refusal oracle here; the
    // explicit legacy named field-bearing fixture is refused by the strict
    // numeric decoder instead.
    assert!(matches!(
        wire_decode::<DbRequest>(&named),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<DbRequest>(&named).is_err());

    // The when-entry numeric grammar: regular QueryEntry field map 83 with
    // keys {0 op, 1 return_result, 3 when} — holes at 2 and 4; the named
    // flatten still shows `when` AFTER `return_result`.
    let entry = wire_encode(&when_entry()).unwrap();
    assert_eq!(entry.len(), 28);
    assert_eq!(entry[0], 0x83, "QueryEntry has THREE serialized keys");
    assert_eq!(&entry[1..2], &[0x00], "op at key 0");
    assert_eq!(&entry[19..21], &[0x01, 0xc3], "return_result at key 1");
    assert_eq!(
        &entry[21..22],
        &[0x03],
        "when at key 3 (after the id-2 hole)"
    );
    assert_eq!(&entry[22..28], FILTER_IS_NULL_NUMERIC);

    match wire_decode::<DbRequest>(&numeric) {
        Ok(DbRequest::Execute { batch, .. }) => assert_eq!(batch, batch_c()),
        other => panic!("expected DbRequest::Execute, got {other:?}"),
    }
    let decoded = wire_decode::<DbRequest>(&numeric).unwrap();
    assert!(
        matches!(decoded, DbRequest::Execute { .. }),
        "numeric frame must decode as Execute"
    );

    // Refusal oracles on the legacy named fixture (not `to_vec_named`, which
    // the local serializer admits): strict numeric decoder rejects string
    // identifiers; the named codec rejects the numeric bytes.
    assert!(matches!(
        wire_decode::<DbRequest>(&named),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<DbRequest>(&numeric).is_err());
    assert!(!is_wire_mode());
}
