//! Shared fixtures for the `DbRequest` root-family oracles: the nested
//! TxExecute batch frame builders, the legacy named refusal fixtures for
//! Execute/TxExecute/CreateCursor, and the `GetRecord` design fixture.
use crate::batch::{BatchOp, BatchRequest, ForEachOp, QueryEntry, SubBatchOp};
use crate::filter::{Filter, FilterValue};
use crate::read::{BindingSlot, FieldId, IdPath};
use crate::read::{OpSlot, ReadQuery, ScopeTable, Select};
use crate::wire::DbRequest;
use crate::TableRef;
use shamir_collections::TMap;

pub(crate) fn read_query() -> ReadQuery {
    ReadQuery {
        from: TableRef::new("users"),
        select: Select {
            items: Vec::new(),
            distinct: false,
        },
        r#where: None,
        group_by: None,
        order_by: None,
        pagination: Default::default(),
        count_total: false,
        temporal: Default::default(),
        with_version: false,
        explain: false,
    }
}

pub(crate) fn batch_request() -> BatchRequest {
    // §B member 13: the design-required data-request scope table
    // `[[repo,Inc]…]` = [["main", Inc16 of 00..0f]] — the merged typed
    // `BatchRequest.scopes` field carries it and the manual numeric Serialize
    // emits member 13 exactly when the table is nonempty. Member 1 `name` is
    // a tombstone (never written) and retired member 12 `result_encoding` is
    // a tombstone (never written, refused on decode).
    let mut queries = TMap::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Read(read_query()),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_visibility_wait(None)
        .with_queries(queries)
        .with_return_all(false)
        .with_return_only(None)
        .with_limits(Default::default())
        .with_interner_epochs(TMap::default())
        .with_scopes(scope_table())
}

/// The canonical §B.6 scope table: exactly one `[repo, Inc16]` entry
/// binding repo `"main"` to incarnation bin16 of 00..0f.
pub(crate) fn scope_table() -> Vec<ScopeTable> {
    vec![ScopeTable {
        repo: "main".into(),
        incarnation: (0..=15u8).collect(),
    }]
}

pub(crate) fn secret_bytes(n: u8) -> Vec<u8> {
    vec![n; 8]
}

// ---------------------------------------------------------------------------
// TxExecute (variant id 5) has an outer batch with nested Batch and ForEach entries;
// `after` + `when` gate, and both bodies share one empty-queries inner
// batch. Numeric query map OpSlots are 0 and 1. Grammar facts:
// - `DbRequest::TxExecute` (`wire/db_message.rs`): numeric root `81 05`,
//   payload fields 0 query_version, 1 db, 2 tx_handle, 3 batch; named root
//   `{"op":"tx_execute", ...}` (snake_case tag values).
// - `BatchOp::Batch` id 66, `BatchOp::ForEach` id 67 (declaration order,
//   mirrored by the wire-dictionary ops array); numeric = {id: payload}.
// - `SubBatchOp` (`ops/batch/ops/sub_batch_op.rs`): ids 0 batch,
//   1 bind (skip-empty) -> the payload is a ONE-entry map.
// - `ForEachOp` (`ops/batch/ops/for_each_op.rs`): ids 0 over, 1 bind_row,
//   2 batch (wire key "for_each"); all three fields always written.
// - `QueryEntry` wire keys {0 op, 1 return_result, 2 after, 3 when}; the
//   for-each entry fills ALL FOUR (after at the id-2 hole), the sub-batch
//   entry keeps the plain {0, 1} shape.
// - The nested Batch/ForEach values are wrapped by their BatchOp variant
//   tags: `81 42` ({66: SubBatchOp}) and `81 43` ({67: ForEachOp}), pinned
//   by the standalone constants below.
// - `FilterValue::Int(7)`: numeric `{2: 7}`, named bare `07`.
// ---------------------------------------------------------------------------

/// The shared inner batch: the EXECUTE grammar with an EMPTY queries map.
/// Nested batches inherit the outer scope table (§B: member 13 is written at
/// the outermost batch only), so the written ids are {0, 2, 7, 8, 10}; the
/// retired member 12 `result_encoding` is omitted. Member 0 id = fixint 0;
/// member 1 `name` is forbidden and never written.
/// 51 bytes; recount: 1 + 2 + 2 + 1 + 1 + 2 + 1 + 41 = 51.
pub(crate) fn inner_batch() -> BatchRequest {
    BatchRequest {
        queries: TMap::default(),
        // Nested batch: scopes are INHERITED from the enclosing outer batch
        // (§B.6) — the inner table stays empty so member 13 is written only
        // at the outermost batch, never re-declared here.
        scopes: Vec::new(),
        ..batch_request()
    }
}

pub(crate) fn tx_execute(batch: BatchRequest) -> DbRequest {
    DbRequest::TxExecute {
        query_version: 5,
        db: "db0".into(),
        tx_handle: 9,
        batch,
    }
}

pub(crate) fn nested_batch() -> BatchRequest {
    let mut queries = TMap::default();
    queries.insert(
        crate::read::OpSlot(0),
        QueryEntry {
            op: BatchOp::Batch(SubBatchOp {
                batch: inner_batch(),
                bind: TMap::default(),
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    queries.insert(
        crate::read::OpSlot(1),
        QueryEntry {
            op: BatchOp::ForEach(ForEachOp {
                over: FilterValue::Int(7),
                bind_row: BindingSlot(0),
                batch: inner_batch(),
            }),
            return_result: true,
            after: vec![crate::read::OpSlot(0)],
            when: Some(Filter::IsNull {
                field: crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(21).unwrap()]).unwrap(),
                ),
            }),
            abort_on_skip: false,
        },
    );
    BatchRequest {
        queries,
        ..batch_request()
    }
}

/// Numeric pieces of the nested frame (each hand-counted, then checked
/// against the real encoder below).
/// INNER_BATCH_NUMERIC.len() = 51. Recount (1): 85 | 00 00 | 02 c2 | 07 80
/// | 08 c2 | 0a + 8a + 40 limit body bytes = 41 → 1+2+2+2+2+42 = 51.
/// Recount (2): five pairs (2+2+2+2+42) + header = 51 bytes.
/// INNER_BATCH_NUMERIC_LEN: the 51-byte shared inner batch length. The
/// production encoder emits exactly these bytes (no member 13: nested
/// batches inherit the outer scope table).
pub(crate) const INNER_BATCH_NUMERIC_LEN: usize = 51;
pub(crate) const INNER_BATCH_NUMERIC: &[u8] = &[
    0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02,
    0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27,
    0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00,
    0x0f, 0x42, 0x40,
];
/// SUB_BATCH_OP_NUMERIC.len() = 53. Recount (1): 81 00 | inner(51) = 53.
/// Recount (2): one-field map header + field id + 51 = 53 bytes for const
/// SUB_BATCH_OP_NUMERIC.
pub(crate) const SUB_BATCH_OP_NUMERIC_LEN: usize = 53;
pub(crate) const SUB_BATCH_OP_NUMERIC: &[u8] = &[
    0x81, 0x00, 0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01,
    0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06,
    0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09,
    0xce, 0x00, 0x0f, 0x42, 0x40,
];
/// FOR_EACH_OP_NUMERIC.len() = 59. Recount (1): 83(1) | 00 81 02 07 over
/// (4) | 01 00 bind_row (2) | 02 + inner(51) = 52 → 1+4+2+52 = 59.
/// Recount (2): header plus pair bytes 4+2+52 = 59 bytes for const
/// FOR_EACH_OP_NUMERIC.
pub(crate) const FOR_EACH_OP_NUMERIC_LEN: usize = 59;
pub(crate) const FOR_EACH_OP_NUMERIC: &[u8] = &[
    0x83, 0x00, 0x81, 0x02, 0x07, 0x01, 0x00, 0x02, 0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08,
    0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04,
    0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08,
    0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];
/// BATCH_OP_BATCH_NUMERIC.len() = 55. Recount (1): 81 42 | 53 = 55.
/// Recount (2): one-entry map + id 66 + SUB_BATCH_OP_NUMERIC = 55 bytes
/// for const BATCH_OP_BATCH_NUMERIC.
pub(crate) const BATCH_OP_BATCH_NUMERIC_LEN: usize = 55;
pub(crate) const BATCH_OP_BATCH_NUMERIC: &[u8] = &[
    0x81, 0x42, 0x81, 0x00, 0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00,
    0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05, 0xcd, 0x03,
    0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00, 0x01, 0x86,
    0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];
/// BATCH_OP_FOR_EACH_NUMERIC.len() = 61. Recount (1): 81 43 | 59 = 61.
/// Recount (2): one-entry map + id 67 + FOR_EACH_OP_NUMERIC = 61 bytes
/// for const BATCH_OP_FOR_EACH_NUMERIC.
pub(crate) const BATCH_OP_FOR_EACH_NUMERIC_LEN: usize = 61;
pub(crate) const BATCH_OP_FOR_EACH_NUMERIC: &[u8] = &[
    0x81, 0x43, 0x83, 0x00, 0x81, 0x02, 0x07, 0x01, 0x00, 0x02, 0x85, 0x00, 0x00, 0x02, 0xc2, 0x07,
    0x80, 0x08, 0xc2, 0x0a, 0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00,
    0x00, 0x04, 0x04, 0x05, 0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42,
    0x40, 0x08, 0xce, 0x00, 0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40,
];

pub(crate) const TX_EXECUTE_NESTED_NUMERIC_LEN: usize = 226;
pub(crate) const TX_EXECUTE_NESTED_NUMERIC: &[u8] = &[
    // root: {5: TxExecute payload}; design §B114 pins query_version = 5.
    0x81, 0x05, //
    0x84, 0x00, 0x05, 0x01, 0xa3, b'd', b'b', b'0', 0x02, 0x09, 0x03, //
    // outer batch: ids {0, 2, 7, 8, 10, 13}; nested batches inherit the
    // scope table, so member 13 lives ONLY here (§B).
    0x86, 0x00, 0x00, 0x02, 0xc2, 0x07, //
    0x82, // queries: {0: sub-batch entry, 1: for-each entry}
    0x00, // slot 0
    0x82, 0x00, // QueryEntry {0: BatchOp::Batch(...)}
    0x81, 0x42, // BatchOp::Batch = {66: payload}
    0x81, 0x00, // SubBatchOp {0: batch}
    //   inner batch (51 bytes, ids {0, 2, 7, 8, 10})
    0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x01, 0xc3, // return_result
    0x01, // slot 1
    0x84, 0x00, // QueryEntry {0: BatchOp::ForEach(...)}
    0x81, 0x43, // BatchOp::ForEach = {67: payload}
    0x83, 0x00, 0x81, 0x02, 0x07, 0x01, 0x00, 0x02, // ForEachOp
    //   inner batch (51 bytes, shared)
    0x85, 0x00, 0x00, 0x02, 0xc2, 0x07, 0x80, 0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x01, 0xc3, // return_result
    0x02, 0x91, 0x00, // after = [slot 0]
    0x03, 0x81, 0x09, 0x81, 0x00, 0x91, 0x15, // when: IsNull path [21] = 91 15
    // outer batch tail: return_all, limits, §B scope table
    0x08, 0xc2, 0x0a, //
    0x8a, 0x00, 0x32, 0x01, 0x0a, 0x02, 0x1e, 0x03, 0xce, 0x00, 0xa0, 0x00, 0x00, 0x04, 0x04, 0x05,
    0xcd, 0x03, 0xe8, 0x06, 0xcd, 0x27, 0x10, 0x07, 0xce, 0x00, 0x0f, 0x42, 0x40, 0x08, 0xce, 0x00,
    0x01, 0x86, 0xa0, 0x09, 0xce, 0x00, 0x0f, 0x42, 0x40, //
    0x0d, 0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
    0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
]; // 226 bytes: root 13 + outer batch 213; numeric OpSlot keys are 0 and 1.
   // Recount: root 81 05(2) + payload 84 00 05 01 a3"db0" 02 09 03(11) = 13;
   // outer batch = 86(1) 00 00(2) 02 c2(2) 07(1) queries 82(1) slot0(1)
   //   + entry_b( 82 00(2) 81 42(2) 81 00(2) inner(51) 01 c3(2) = 59 )
   //   + slot1(1) + entry_f( 84 00(2) 81 43(2) ForEach(59) 01 c3(2)
   //     02 91 00(3) 03+IsNull[21](7) = 75 )
   //   + 08 c2(2) 0a(1) + limits(41) + member 13 scope pair(26) = 213.
   // The production encoder emits exactly this frame (member 13 only at the
   // outermost batch; retired member 12 never written).

/// The 195-byte named `BatchLimits::default()` — mirrors the verified
/// `LIMITS_NAMED` in `execute_oracle_tests.rs` (private there, so the
/// literal is copied; both are checked against the real named encoder).
/// NESTED_LIMITS_NAMED.len() = 195. Recount (1): 8a + ten pairs =
/// 1 + (1+11+1) + (1+20+1) + (1+23+1) + (1+15+5) + (1+17+1) + (1+14+3) +
/// (1+17+3) + (1+14+5) + (1+13+5) + (1+10+5) = 195. Recount (2): header 1
/// plus pair bytes 13+22+25+21+19+18+21+20+19+16 = 195 bytes for const
/// NESTED_LIMITS_NAMED.
pub(crate) const NESTED_LIMITS_NAMED_LEN: usize = 195;
pub(crate) const NESTED_LIMITS_NAMED: &[u8] = &[
    0x8a, 0xab, b'm', b'a', b'x', b'_', b'q', b'u', b'e', b'r', b'i', b'e', b's', b'2', 0xb4, b'm',
    b'a', b'x', b'_', b'd', b'e', b'p', b'e', b'n', b'd', b'e', b'n', b'c', b'y', b'_', b'd', b'e',
    b'p', b't', b'h', 0x0a, 0xb7, b'm', b'a', b'x', b'_', b'e', b'x', b'e', b'c', b'u', b't', b'i',
    b'o', b'n', b'_', b't', b'i', b'm', b'e', b'_', b's', b'e', b'c', b's', 0x1e, 0xaf, b'm', b'a',
    b'x', b'_', b'r', b'e', b's', b'u', b'l', b't', b'_', b's', b'i', b'z', b'e', 0xce, 0x00, 0xa0,
    0x00, 0x00, 0xb1, b'm', b'a', b'x', b'_', b'n', b'e', b's', b't', b'i', b'n', b'g', b'_', b'd',
    b'e', b'p', b't', b'h', 0x04, 0xae, b'm', b'a', b'x', b'_', b'i', b't', b'e', b'r', b'a', b't',
    b'i', b'o', b'n', b's', 0xcd, 0x03, 0xe8, 0xb1, b'm', b'a', b'x', b'_', b't', b'o', b't', b'a',
    b'l', b'_', b'q', b'u', b'e', b'r', b'i', b'e', b's', 0xcd, 0x27, 0x10, 0xae, b'm', b'a', b'x',
    b'_', b't', b'o', b't', b'a', b'l', b'_', b'w', b'o', b'r', b'k', 0xce, 0x00, 0x0f, b'B', b'@',
    0xad, b'm', b'a', b'x', b'_', b'p', b'a', b'g', b'e', b'_', b's', b'i', b'z', b'e', 0xce, 0x00,
    0x01, 0x86, 0xa0, 0xaa, b'm', b'a', b'x', b'_', b'o', b'f', b'f', b's', b'e', b't', 0xce, 0x00,
    0x0f, b'B', b'@',
]; // 195 bytes

/// Named pieces of the nested frame, composed from the shared grammar
/// fragments (hand-counted, then checked against the real named encoder).
/// Named composed lengths pinned by the recounts inside the helpers.
pub(crate) const INNER_BATCH_NAMED_LEN: usize = 264;
pub(crate) fn inner_batch_named() -> Vec<u8> {
    // inner_batch_named().len() = 264. Recount (1): 86 | a2"id" c0 (4) |
    // ad"transactional" c2 (15) | a7"queries" 80 (9) | aa"return_all" c2
    // (12) | a6"limits" (7) | NESTED_LIMITS_NAMED (195) | af"result_encoding"
    // a4"name" (21) = 1+4+15+9+12+7+195+21 = 264. Recount (2): header 1 +
    // pairs 4+15+9+12+7+21 + 195 = 264 bytes (asserted against the real
    // named encoder by the test above).
    let inner = [
        0x86, 0xa2, b'i', b'd', 0xc0, 0xad, b't', b'r', b'a', b'n', b's', b'a', b'c', b't', b'i',
        b'o', b'n', b'a', b'l', 0xc2, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's', 0x80, 0xaa,
        b'r', b'e', b't', b'u', b'r', b'n', b'_', b'a', b'l', b'l', 0xc2, 0xa6, b'l', b'i', b'm',
        b'i', b't', b's',
    ]
    .iter()
    .copied()
    .chain(NESTED_LIMITS_NAMED.iter().copied())
    .chain([
        0xaf, b'r', b'e', b's', b'u', b'l', b't', b'_', b'e', b'n', b'c', b'o', b'd', b'i', b'n',
        b'g', 0xa4, b'n', b'a', b'm', b'e',
    ])
    .collect::<Vec<u8>>();
    assert_eq!(
        inner.len(),
        INNER_BATCH_NAMED_LEN,
        "inner named batch length recount"
    );
    inner
}

pub(crate) const ENTRY_B_LEN: usize = 286;
pub(crate) const ENTRY_F_LEN: usize = 344;
pub(crate) fn tx_execute_nested_named() -> Vec<u8> {
    let inner = inner_batch_named();
    // Sub-batch entry: flatten(SubBatchOp) = `batch:` then return_result;
    // abort_on_skip=false is skipped. entry_b.len() = 7 + 264 + 15 = 286.
    // Recount (1): 82 (1) | a5"batch" (6) | inner(264) | ad"return_result"
    // c3 (15) = 7+264+15 = 286. Recount (2): header 1 + pair 6+264+14+1 =
    // 286 bytes (asserted below against ENTRY_B_LEN).
    let entry_b = [0x82, 0xa5, b'b', b'a', b't', b'c', b'h']
        .iter()
        .copied()
        .chain(inner.iter().copied())
        .chain([
            0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't',
            0xc3,
        ])
        .collect::<Vec<u8>>();
    // For-each entry: flatten(ForEachOp) = `over`, `bind_row`, `for_each`
    // (the wire-renamed body key), then return_result, after, when;
    // abort_on_skip=false is skipped, so the map holds SIX pairs. Names:
    // Field id 1 uses the unsigned integer `0` for BindingSlot(0).
    // (when key 5 + the 26-byte is_null filter map = 31);
    let entry_f = [
        0x86, 0xa4, b'o', b'v', b'e', b'r', 0x07, 0xa8, b'b', b'i', b'n', b'd', b'_', b'r', b'o',
        b'w', 0x00, 0xa8, b'f', b'o', b'r', b'_', b'e', b'a', b'c', b'h',
    ]
    .iter()
    .copied()
    .chain(inner.iter().copied())
    .chain([
        0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't', 0xc3,
        0xa5, b'a', b'f', b't', b'e', b'r', 0x91, 0x00, 0xa4, b'w', b'h', b'e', b'n',
    ])
    .chain([
        0x82, 0xa2, b'o', b'p', 0xa7, b'i', b's', b'_', b'n', b'u', b'l', b'l', 0xa5, b'f', b'i',
        b'e', b'l', b'd', 0x91, 0xa6, b'a', b'c', b't', b'i', b'v', b'e',
    ])
    .collect::<Vec<u8>>();
    assert_eq!(entry_b.len(), ENTRY_B_LEN);
    assert_eq!(entry_f.len(), ENTRY_F_LEN);
    // Outer batch named component lengths are asserted below.
    let batch = legacy_outer_batch_named();
    // Five-field legacy batch is retained only to assert refusal; slot keys
    // are numeric 0 and 1 (the queries map header is 0x82 — TWO entries).
    // This named fixture is the LEGACY form (retired
    // member 12 `result_encoding`, no §B member 13 `scopes`); the
    // design-contract bytes live in `TX_EXECUTE_NESTED_NUMERIC` above.
    // Root: {"op":"tx_execute","query_version":5,"db":"db0","tx_handle":9,
    // "batch": <outer batch>} — FIVE pairs, so the map is 0x85; the head
    // is 54 bytes, so named = 54 + 898 = 952. Recount (1): 85 (1) |
    // a2"op" aa"tx_execute" (14) |
    // ad"query_version" 05 (15) | a2"db" a3"db0" (7) | a9"tx_handle" 09
    // (11) | a5"batch" (6) = 1+14+15+7+11+6 = 54. Recount (2): header 1 +
    // op pair 3+11 + query_version pair 14+1 + db pair 3+4 + tx_handle
    // pair 10+1 + batch key 6 = 1+14+15+7+11+6 = 54 bytes (asserted
    // against the real named encoder).
    let mut named = Vec::new();
    named.extend_from_slice(&[
        0x85, 0xa2, b'o', b'p', 0xaa, b't', b'x', b'_', b'e', b'x', b'e', b'c', b'u', b't', b'e',
        0xad, b'q', b'u', b'e', b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x05,
        0xa2, b'd', b'b', 0xa3, b'd', b'b', b'0', 0xa9, b't', b'x', b'_', b'h', b'a', b'n', b'd',
        b'l', b'e', 0x09, 0xa5, b'b', b'a', b't', b'c', b'h',
    ]);
    named.extend_from_slice(&batch);
    named
}

/// The shared LEGACY named outer-batch payload (retired member 12
/// `result_encoding` still present, no §B member 13 `scopes`), used by both
/// the TxExecute and the Execute refusal fixtures. Recount: 86(1) id/txn(19)
/// queries-key(9) + queries map 82(1) slot0(1) entry_b(286) slot1(1)
/// entry_f(344) + return_all(12) limits-key(7) + limits(195) +
/// result_encoding pair(22) = 1+19+9+1+1+286+1+344+12+7+195+22 = 898.
pub(crate) fn legacy_outer_batch_named() -> Vec<u8> {
    let inner = inner_batch_named();
    // entry_b / entry_f are identical to the TxExecute fixture's parts.
    let entry_b = [0x82, 0xa5, b'b', b'a', b't', b'c', b'h']
        .iter()
        .copied()
        .chain(inner.iter().copied())
        .chain([
            0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't',
            0xc3,
        ])
        .collect::<Vec<u8>>();
    let entry_f = [
        0x86, 0xa4, b'o', b'v', b'e', b'r', 0x07, 0xa8, b'b', b'i', b'n', b'd', b'_', b'r', b'o',
        b'w', 0x00, 0xa8, b'f', b'o', b'r', b'_', b'e', b'a', b'c', b'h',
    ]
    .iter()
    .copied()
    .chain(inner.iter().copied())
    .chain([
        0xad, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'r', b'e', b's', b'u', b'l', b't', 0xc3,
        0xa5, b'a', b'f', b't', b'e', b'r', 0x91, 0x00, 0xa4, b'w', b'h', b'e', b'n',
    ])
    .chain([
        0x82, 0xa2, b'o', b'p', 0xa7, b'i', b's', b'_', b'n', b'u', b'l', b'l', 0xa5, b'f', b'i',
        b'e', b'l', b'd', 0x91, 0xa6, b'a', b'c', b't', b'i', b'v', b'e',
    ])
    .collect::<Vec<u8>>();
    assert_eq!(entry_b.len(), ENTRY_B_LEN);
    assert_eq!(entry_f.len(), ENTRY_F_LEN);
    let mut batch = Vec::new();
    batch.extend_from_slice(&[
        0x86, 0xa2, b'i', b'd', 0xc0, 0xad, b't', b'r', b'a', b'n', b's', b'a', b'c', b't', b'i',
        b'o', b'n', b'a', b'l', 0xc2, 0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's',
    ]);
    batch.extend_from_slice(&[0x82, 0x00]);
    batch.extend_from_slice(&entry_b);
    batch.extend_from_slice(&[0x01]);
    batch.extend_from_slice(&entry_f);
    batch.extend_from_slice(&[
        0xaa, b'r', b'e', b't', b'u', b'r', b'n', b'_', b'a', b'l', b'l', 0xc2, 0xa6, b'l', b'i',
        b'm', b'i', b't', b's',
    ]);
    batch.extend_from_slice(NESTED_LIMITS_NAMED);
    batch.extend_from_slice(&[
        0xaf, b'r', b'e', b's', b'u', b'l', b't', b'_', b'e', b'n', b'c', b'o', b'd', b'i', b'n',
        b'g', 0xa4, b'n', b'a', b'm', b'e',
    ]);
    batch
}

/// Per-root exact LEGACY named refusal fixture for `Execute` (variant id 2):
/// {"op":"execute","query_version":5,"db":"db0","batch":<legacy batch>} —
/// FOUR pairs, so the map is 0x84; the head is
/// 1 + (3+8) + (14+1) + (3+4) + 6 = 40 bytes. Refusal stimulus only (never a
/// positive oracle): retired member 12 present, no §B member 13 `scopes`.
pub(crate) const EXECUTE_LEGACY_HEAD_LEN: usize = 40;
pub(crate) fn execute_legacy_named() -> Vec<u8> {
    let mut named = Vec::new();
    let head = [
        0x84, 0xa2, b'o', b'p', 0xa7, b'e', b'x', b'e', b'c', b'u', b't', b'e', 0xad, b'q', b'u',
        b'e', b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x05, 0xa2, b'd', b'b',
        0xa3, b'd', b'b', b'0', 0xa5, b'b', b'a', b't', b'c', b'h',
    ];
    assert_eq!(head.len(), EXECUTE_LEGACY_HEAD_LEN);
    named.extend_from_slice(&head);
    named.extend_from_slice(&legacy_outer_batch_named());
    named
}

/// Per-root exact LEGACY named refusal fixture for `CreateCursor` (variant id
/// 17): {"op":"create_cursor","query_version":5,"db":"db0","page_size":10} —
/// FOUR pairs, so the map is 0x84 (the header matches the pairs actually
/// written). The `query` payload is deliberately omitted: the local named
/// serializer's output for a batch-bearing value embeds the numeric-keyed
/// manual `BatchRequest` grammar (never a genuine named frame), so this
/// hand-built frame is the refusal stimulus only (never a positive oracle)
/// — the string `op` identifier is what the strict numeric decoder must
/// reject.
/// Recount: 1 + (2+14) + (14+1) + (2+4) + (10+1) + 2 = 51 bytes.
pub(crate) const CREATE_CURSOR_LEGACY_NAMED_LEN: usize = 51;
pub(crate) fn create_cursor_legacy_named() -> Vec<u8> {
    let named = [
        0x84, 0xa2, b'o', b'p', 0xad, b'c', b'r', b'e', b'a', b't', b'e', b'_', b'c', b'u', b'r',
        b's', b'o', b'r', 0xad, b'q', b'u', b'e', b'r', b'y', b'_', b'v', b'e', b'r', b's', b'i',
        b'o', b'n', 0x05, 0xa2, b'd', b'b', 0xa3, b'd', b'b', b'0', 0xa9, b'p', b'a', b'g', b'e',
        b'_', b's', b'i', b'z', b'e', 0x0a,
    ];
    assert_eq!(named.len(), CREATE_CURSOR_LEGACY_NAMED_LEN);
    named.to_vec()
}

/// Design fixture for `GetRecord` (variant id 22) scopes (design §B
/// member 4: exactly one `[repo, Inc16]` target-repo scope). The merged
/// typed `DbRequest::GetRecord` carries `scopes: Vec<ScopeTable>`, so the
/// typed sample produces this frame POSITIVELY (asserted in the oracle
/// above, independent of the malformed/legacy refusal fixtures). Frame
/// (66 bytes): root {22: payload}, payload map ids {0 db, 1 repo, 2 table,
/// 3 key, 4 scopes}; scopes = [["main", bin16(00..0f)]].
/// Recount: 81 16 (2) | 85 (1) | 00 a3"db0" (5) | 01 a4"main" (6) |
/// 02 a5"users" (7) | 03 c4 10 + 16x07 (19) |
/// 04 91 92 a4"main" c4 10 + 16 bytes (26) = 66.
pub(crate) const GET_RECORD_DESIGN_NUMERIC_LEN: usize = 66;
pub(crate) const GET_RECORD_DESIGN_NUMERIC: &[u8] = &[
    0x81, 0x16, //
    0x85, 0x00, 0xa3, b'd', b'b', b'0', //
    0x01, 0xa4, b'm', b'a', b'i', b'n', //
    0x02, 0xa5, b'u', b's', b'e', b'r', b's', //
    0x03, 0xc4, 0x10, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07, 0x07,
    0x07, 0x07, 0x07, //
    0x04, 0x91, 0x92, 0xa4, b'm', b'a', b'i', b'n', 0xc4, 0x10, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
    0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];
