use crate::batch::{TransactionInfo, VisibilityState};
use crate::read::{
    CorruptRecordRef, ExplainPlan, PaginationInfo, PlanType, QueryRecord, QueryResult, QueryStats,
};
use crate::wire::codec::{wire_decode, wire_encode};
use shamir_collections::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

// QueryResult is a plain derived struct (read/core/query_result.rs:122-207):
// declaration-order member ids 0 receipt(skip-None), 1 records (ALWAYS
// written), 2 stats(skip-None), 3 pagination(skip-None), 4 value(skip-None),
// 5 explain(skip-None), 6 skipped(skip-false), 7 versions(skip-None),
// 8 corrupt_records(skip-empty), 9 op_id(skip-None, base58 string via
// record_id_string::option), 10 ddl_status(skip-None). Numeric mode
// substitutes ids for keys (indexed_keys.rs); named mode keeps the string
// keys, so each golden below names its decoder: NUMERIC frames use the
// strict numeric root decoder `wire_decode`, NAMED frames use the named
// decoder `rmp_serde::from_slice`.

fn id16() -> RecordId {
    // 16 zero bytes; base58 displays as sixteen '1' chars (pinned in
    // tagged/pagination_tests.rs and reused here for both op_id and
    // corrupt_records).
    RecordId::try_from_bytes(&[0u8; 16]).unwrap()
}

#[test]
fn query_result_empty_and_rows_have_exact_numeric_and_named_bytes() {
    let empty = QueryResult::default();
    // NUMERIC, 3 bytes; recount: map1 (1) + records key 0x01 (1) + empty
    // array 0x90 (1) = 3 (records is always written; every other member is
    // skipped by its default rule).
    const EMPTY_NUMERIC: &[u8] = &[0x81, 0x01, 0x90];
    // NAMED, 10 bytes; recount: map1 (1) + "records" a7+7 (8) + 0x90 (1).
    const EMPTY_NAMED: &[u8] = &[0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x90];
    assert_eq!(wire_encode(&empty).unwrap(), EMPTY_NUMERIC);
    assert_eq!(wire_decode::<QueryResult>(EMPTY_NUMERIC).unwrap(), empty);
    assert_eq!(rmp_serde::to_vec_named(&empty).unwrap(), EMPTY_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<QueryResult>(EMPTY_NAMED).unwrap(),
        empty
    );

    // Rows are QueryRecords; Direct(Int(7)) -> bare 0x07, Direct(Str("x")) ->
    // fixstr (QueryRecord passthrough, pinned in core/query_record_tests.rs).
    let rows = QueryResult {
        records: vec![
            QueryRecord::Direct(QueryValue::Int(7)),
            QueryRecord::Direct(QueryValue::Str("x".into())),
        ],
        ..QueryResult::default()
    };
    // NUMERIC, 6 bytes; recount: map1 (1) + key 0x01 (1) + array 0x92 (1)
    // + 0x07 (1) + a1"x" (2) = 6. NAMED has the same row bytes after the
    // "records" key (10 -> 13 bytes).
    const ROWS_NUMERIC: &[u8] = &[0x81, 0x01, 0x92, 0x07, 0xa1, b'x'];
    const ROWS_NAMED: &[u8] = &[
        0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x92, 0x07, 0xa1, b'x',
    ];
    assert_eq!(wire_encode(&rows).unwrap(), ROWS_NUMERIC);
    assert_eq!(wire_decode::<QueryResult>(ROWS_NUMERIC).unwrap(), rows);
    assert_eq!(rmp_serde::to_vec_named(&rows).unwrap(), ROWS_NAMED);
    assert_eq!(
        rmp_serde::from_slice::<QueryResult>(ROWS_NAMED).unwrap(),
        rows
    );
}

#[test]
fn query_result_fully_populated_has_exact_numeric_and_named_bytes() {
    let id = id16();
    let mut fields = TMap::default();
    fields.insert("b".to_string(), QueryValue::Int(7));
    let value = QueryResult {
        receipt: Some(TransactionInfo {
            tx_id: 9,
            status: "committed".into(),
            reason: None,
            abort_code: None,
            error: None,
            snapshot_version: Some(4),
            commit_version: Some(5),
            materialized: true,
            // Required for a committed outcome (transaction_info.rs:156-171
            // rejects committed + None as "malformed transaction visibility
            // metadata"); the settled-prefix oracle in
            // batch_side/transaction_info_tests.rs pins Visible as the bare
            // unit id 0 numeric / {"state":"visible"} named.
            visibility: Some(VisibilityState::Visible),
        }),
        records: vec![
            QueryRecord::Direct(QueryValue::Int(7)),
            QueryRecord::Direct(QueryValue::Str("x".into())),
        ],
        stats: Some(QueryStats {
            index_used: Some("idx".into()),
            records_scanned: 10,
            records_returned: 2,
            execution_time_us: 3,
        }),
        pagination: Some(PaginationInfo {
            total_count: Some(4),
            total_pages: Some(1),
            current_page: Some(1),
            page_size: Some(2),
            has_next: true,
            has_prev: false,
        }),
        value: Some(QueryValue::Str("answer".into())),
        explain: Some(ExplainPlan {
            plan_type: PlanType::IndexScan,
            index_used: Some("i3".into()),
            estimated_rows: Some(11),
        }),
        skipped: true,
        versions: Some(vec![3, 4]),
        corrupt_records: vec![CorruptRecordRef {
            table: "t".into(),
            id,
        }],
        op_id: Some(id),
        ddl_status: Some(crate::read::DdlOpState::Succeeded { completed_at: 7 }),
    };

    // NUMERIC, 128 bytes; recount by segment: map11 header (1) + receipt
    // entry (1 + 22: map6 1 + tx_id 2 + status 11 + snapshot 2 + commit 2 +
    // materialized 2 + visibility 2) + records entry (1 + 4) + stats entry
    // (1 + 12) + pagination entry (1 + 13) + value entry (1 + 7) + explain
    // entry (1 + 9) + skipped entry (2) + versions entry (1 + 3) +
    // corrupt_records entry (1 + 23) + op_id entry (1 + 17) + ddl_status
    // entry (1 + 5) = 128.
    //
    // Sub-encodings pinned: TransactionInfo {0:9, 1:"committed", 5:4, 6:5,
    // 7:true, 8: VisibilityState::Visible bare unit id 0}; QueryStats
    // {0:"idx",1:10,2:2,3:3}; PaginationInfo
    // {0:4,1:1,2:1,3:2,4:true,5:false}; ExplainPlan {0:PlanType::IndexScan
    // bare unit index 3, 1:"i3", 2:11}; CorruptRecordRef numeric ids
    // {0:"t", 1: base58 str}; op_id Some -> bare base58 str (no Option
    // wrapper); DdlOpState::Succeeded {1:{0:7}}.
    const FULL_NUMERIC: &[u8] = &[
        0x8b, // 11 present members
        // receipt = 0
        0x00, 0x86, 0x00, 0x09, 0x01, 0xa9, b'c', b'o', b'm', b'm', b'i', b't', b't', b'e', b'd',
        0x05, 0x04, 0x06, 0x05, 0x07, 0xc3, 0x08, 0x00, // records = 1
        0x01, 0x92, 0x07, 0xa1, b'x', // stats = 2
        0x02, 0x84, 0x00, 0xa3, b'i', b'd', b'x', 0x01, 0x0a, 0x02, 0x02, 0x03, 0x03,
        // pagination = 3
        0x03, 0x86, 0x00, 0x04, 0x01, 0x01, 0x02, 0x01, 0x03, 0x02, 0x04, 0xc3, 0x05, 0xc2,
        // value = 4
        0x04, 0xa6, b'a', b'n', b's', b'w', b'e', b'r', // explain = 5
        0x05, 0x83, 0x00, 0x03, 0x01, 0xa2, b'i', b'3', 0x02, 0x0b, // skipped = 6
        0x06, 0xc3, // versions = 7
        0x07, 0x92, 0x03, 0x04, // corrupt_records = 8
        0x08, 0x91, 0x82, 0x00, 0xa1, b't', 0x01, 0xb0, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
        0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
        // op_id = 9 (base58 string, not bin)
        0x09, 0xb0, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
        0x31, 0x31, 0x31, // ddl_status = 10: Succeeded{completed_at:7} -> {1:{0:7}}
        0x0a, 0x81, 0x01, 0x81, 0x00, 0x07,
    ];
    assert_eq!(wire_encode(&value).unwrap(), FULL_NUMERIC);
    assert_eq!(wire_decode::<QueryResult>(FULL_NUMERIC).unwrap(), value);

    // NAMED, 478 bytes; recount by segment: map11 header (1) + receipt
    // (8 + 99: tx_id 7 + status 17 + snapshot 18 + commit 16 + materialized
    // 14 + visibility {"state":"visible"} 26, plus the 0x86 map header) +
    // records (8 + 4) + stats (6 + 70) + pagination (11 + 72) + value
    // (6 + 7) + explain (8 + 51) + skipped (8 + 1) + versions (9 + 3) +
    // corrupt_records (16 + 30) + op_id (6 + 17) + ddl_status (11 + 26) =
    // 478. Named-only facts: PlanType keeps its default PascalCase tag
    // "IndexScan" (no rename_all on PlanType), DdlOpState tag is
    // snake_case "succeeded", TransactionInfo/PaginationInfo keep their
    // string keys in declaration order, and VisibilityState is an
    // internally-tagged {"state":"visible"} singleton (pinned in
    // batch_side/transaction_info_tests.rs).
    const FULL_NAMED: &[u8] = &[
        0x8b, // 11 named members
        // "receipt": TransactionInfo named (99)
        0xa7, b'r', b'e', b'c', b'e', b'i', b'p', b't', 0x86, 0xa5, b't', b'x', b'_', b'i', b'd',
        0x09, 0xa6, b's', b't', b'a', b't', b'u', b's', 0xa9, b'c', b'o', b'm', b'm', b'i', b't',
        b't', b'e', b'd', 0xb0, b's', b'n', b'a', b'p', b's', b'h', b'o', b't', b'_', b'v', b'e',
        b'r', b's', b'i', b'o', b'n', 0x04, 0xae, b'c', b'o', b'm', b'm', b'i', b't', b'_', b'v',
        b'e', b'r', b's', b'i', b'o', b'n', 0x05, 0xac, b'm', b'a', b't', b'e', b'r', b'i', b'a',
        b'l', b'i', b'z', b'e', b'd', 0xc3, 0xaa, b'v', b'i', b's', b'i', b'b', b'i', b'l', b'i',
        b't', b'y', 0x81, 0xa5, b's', b't', b'a', b't', b'e', 0xa7, b'v', b'i', b's', b'i', b'b',
        b'l', b'e', // "records"
        0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x92, 0x07, 0xa1, b'x',
        // "stats" (70)
        0xa5, b's', b't', b'a', b't', b's', 0x84, 0xaa, b'i', b'n', b'd', b'e', b'x', b'_', b'u',
        b's', b'e', b'd', 0xa3, b'i', b'd', b'x', 0xaf, b'r', b'e', b'c', b'o', b'r', b'd', b's',
        b'_', b's', b'c', b'a', b'n', b'n', b'e', b'd', 0x0a, 0xb0, b'r', b'e', b'c', b'o', b'r',
        b'd', b's', b'_', b'r', b'e', b't', b'u', b'r', b'n', b'e', b'd', 0x02, 0xb1, b'e', b'x',
        b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b't', b'i', b'm', b'e', b'_', b'u', b's',
        0x03, // "pagination" (72)
        0xaa, b'p', b'a', b'g', b'i', b'n', b'a', b't', b'i', b'o', b'n', 0x86, 0xab, b't', b'o',
        b't', b'a', b'l', b'_', b'c', b'o', b'u', b'n', b't', 0x04, 0xab, b't', b'o', b't', b'a',
        b'l', b'_', b'p', b'a', b'g', b'e', b's', 0x01, 0xac, b'c', b'u', b'r', b'r', b'e', b'n',
        b't', b'_', b'p', b'a', b'g', b'e', 0x01, 0xa9, b'p', b'a', b'g', b'e', b'_', b's', b'i',
        b'z', b'e', 0x02, 0xa8, b'h', b'a', b's', b'_', b'n', b'e', b'x', b't', 0xc3, 0xa8, b'h',
        b'a', b's', b'_', b'p', b'r', b'e', b'v', 0xc2, // "value"
        0xa5, b'v', b'a', b'l', b'u', b'e', 0xa6, b'a', b'n', b's', b'w', b'e', b'r',
        // "explain" (51)
        0xa7, b'e', b'x', b'p', b'l', b'a', b'i', b'n', 0x83, 0xa9, b'p', b'l', b'a', b'n', b'_',
        b't', b'y', b'p', b'e', 0xa9, b'I', b'n', b'd', b'e', b'x', b'S', b'c', b'a', b'n', 0xaa,
        b'i', b'n', b'd', b'e', b'x', b'_', b'u', b's', b'e', b'd', 0xa2, b'i', b'3', 0xae, b'e',
        b's', b't', b'i', b'm', b'a', b't', b'e', b'd', b'_', b'r', b'o', b'w', b's', 0x0b,
        // "skipped"
        0xa7, b's', b'k', b'i', b'p', b'p', b'e', b'd', 0xc3, // "versions"
        0xa8, b'v', b'e', b'r', b's', b'i', b'o', b'n', b's', 0x92, 0x03, 0x04,
        // "corrupt_records" (30)
        0xaf, b'c', b'o', b'r', b'r', b'u', b'p', b't', b'_', b'r', b'e', b'c', b'o', b'r', b'd',
        b's', 0x91, 0x82, 0xa5, b't', b'a', b'b', b'l', b'e', 0xa1, b't', 0xa2, b'i', b'd', 0xb0,
        0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
        0x31, // "op_id"
        0xa5, b'o', b'p', b'_', b'i', b'd', 0xb0, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
        0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, // "ddl_status" (26)
        0xaa, b'd', b'd', b'l', b'_', b's', b't', b'a', b't', b'u', b's', 0x81, 0xa9, b's', b'u',
        b'c', b'c', b'e', b'e', b'd', b'e', b'd', 0x81, 0xac, b'c', b'o', b'm', b'p', b'l', b'e',
        b't', b'e', b'd', b'_', b'a', b't', 0x07,
    ];
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(named, FULL_NAMED);
    // Named decoder round-trip.
    assert_eq!(rmp_serde::from_slice::<QueryResult>(&named).unwrap(), value);
    assert!(!crate::wire::codec::is_wire_mode());
    // Cross-references: TransactionInfo's numeric ids are
    // ops/batch/req/transaction_info.rs:9-65 (0 tx_id, 1 status, 2 reason,
    // 3 abort_code, 4 error, 5 snapshot_version, 6 commit_version,
    // 7 materialized always-written, 8 visibility written here as
    // Some(Visible) — committed + None fails the v3 validate on decode).
    // Big/Dec/Set are NOT pinned here — no sourced golden exists for their
    // encoder output in this crate's oracles, so they are deliberately left
    // unpinned rather than guessed.
}
