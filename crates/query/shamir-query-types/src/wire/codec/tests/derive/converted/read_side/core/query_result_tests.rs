use crate::batch::{TransactionInfo, TransactionStatus, VisibilityState};
use crate::read::query_result::{QueryResultValue, QueryResultValueKind};
use crate::read::{
    CorruptRecordRef, ExplainPlan, PaginationInfo, PlanType, QueryRecord, QueryResult, QueryStats,
};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::DVal;
use shamir_types::types::record_id::RecordId;

fn id16() -> RecordId {
    RecordId::try_from_bytes(&[0; 16]).unwrap()
}

fn populated() -> QueryResult {
    let id = id16();
    QueryResult {
        receipt: Some(TransactionInfo {
            tx_id: 9,
            status: TransactionStatus::Committed,
            reason: None,
            abort_code: None,
            error: None,
            snapshot_version: Some(4),
            commit_version: Some(5),
            materialized: true,
            visibility: Some(VisibilityState::Visible),
        }),
        records: vec![
            QueryRecord::Result(DVal::Int(7), None),
            QueryRecord::Result(DVal::String("x".into()), None),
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
        value: Some(QueryResultValue::Call(DVal::String("answer".into()))),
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
    }
}

#[test]
fn query_result_empty_and_rows_have_exact_numeric_and_named_bytes() {
    let empty = QueryResult::default();
    const EMPTY_NUMERIC: &[u8] = &[0x81, 0x01, 0x90];
    const EMPTY_NAMED: &[u8] = &[0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x90];
    assert_eq!(wire_encode(&empty).unwrap(), EMPTY_NUMERIC);
    assert_eq!(wire_decode::<QueryResult>(EMPTY_NUMERIC).unwrap(), empty);
    assert!(wire_decode::<QueryResult>(EMPTY_NAMED).is_err());

    let rows = QueryResult {
        records: vec![
            QueryRecord::Result(DVal::Int(7), None),
            QueryRecord::Result(DVal::String("x".into()), None),
        ],
        ..QueryResult::default()
    };
    // §14 row-tag encoding: each legal non-map data row travels as
    // `{24: {0: resultValue}}` (member 1 `record_id` absent when None), so
    // scalars 7 and "x" are wrapped, never bare.
    const ROWS_NUMERIC: &[u8] = &[
        0x81, 0x01, 0x92, 0x81, 0x18, 0x81, 0x00, 0x07, 0x81, 0x18, 0x81, 0x00, 0xa1, b'x',
    ];
    // Old malformed frame: numeric outer member 1 (`records`) carrying bare
    // `Direct` rows (`[7, "x"]`, the canonical non-wire row shape). Design §14
    // defines no Direct row wire: the numeric decoder must refuse the whole
    // frame, not unwrap the rows.
    const ROWS_NAMED: &[u8] = &[0x81, 0x01, 0x92, 0x07, 0xa1, b'x'];
    assert!(wire_decode::<QueryResult>(ROWS_NAMED).is_err());
    // An outer-named frame that nonetheless embeds §14 numeric tag rows is
    // refused as well (named key is not a legal QueryResult member).
    const ROWS_NAMED_NUMERIC_TAG_ROWS: &[u8] = &[
        0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x92, 0x81, 0x18, 0x81, 0x00, 0x07,
        0x81, 0x18, 0x81, 0x00, 0xa1, b'x',
    ];
    assert!(wire_decode::<QueryResult>(ROWS_NAMED_NUMERIC_TAG_ROWS).is_err());
    assert_eq!(wire_encode(&rows).unwrap(), ROWS_NUMERIC);
    assert_eq!(wire_decode::<QueryResult>(ROWS_NUMERIC).unwrap(), rows);
}

#[test]
fn query_result_fully_populated_has_exact_numeric_bytes() {
    let value = populated();
    const FULL_NUMERIC: &[u8] = &[
        0x8b, 0x00, 0x86, 0x00, 0x09, 0x01, 0x00, 0x05, 0x04, 0x06, 0x05, 0x07, 0xc3, 0x08, 0x00,
        0x01, 0x92, 0x81, 0x18, 0x81, 0x00, 0x07, 0x81, 0x18, 0x81, 0x00, 0xa1, b'x', 0x02, 0x84,
        0x00, 0xa3, b'i', b'd', b'x', 0x01, 0x0a, 0x02, 0x02, 0x03, 0x03, 0x03, 0x86, 0x00, 0x04,
        0x01, 0x01, 0x02, 0x01, 0x03, 0x02, 0x04, 0xc3, 0x05, 0xc2, 0x04, 0xa6, b'a', b'n', b's',
        b'w', b'e', b'r', 0x05, 0x83, 0x00, 0x03, 0x01, 0xa2, b'i', b'3', 0x02, 0x0b, 0x06, 0xc3,
        0x07, 0x92, 0x03, 0x04, 0x08, 0x91, 0x82, 0x00, 0xa1, b't', 0x01, 0xb0, 0x31, 0x31, 0x31,
        0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x09, 0xb0,
        0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31, 0x31,
        0x31, 0x0a, 0x81, 0x01, 0x81, 0x00, 0x07,
    ];
    assert_eq!(wire_encode(&value).unwrap(), FULL_NUMERIC);
    let mut decoded = wire_decode::<QueryResult>(FULL_NUMERIC).unwrap();
    decoded.resolve_value(QueryResultValueKind::Call).unwrap();
    assert_eq!(decoded, value);
}

#[test]
fn reflective_key_call_value_matches_ext_plus2_wire_shape() {
    // Design §10: EXT +2 in computed result values carries exactly one
    // `[R, F]` tuple. With R=300 and F=7 the CALL value is
    // `c7 05 02 92 cd 01 2c 07` and the reflective map is
    // `{1: [], 4: EXT}`, so the two-member QueryResult outer map is
    // `82 01 90 04` prefixed (records is always a present member).
    let f7 = crate::read::FieldId::new(7).unwrap();
    // Built with explicit `records: Vec::new()` (not `with_value`) so the
    // always-present `records` member is preserved and the outer numeric map
    // is exactly the two-member `{1: [], 4: EXT}` shape.
    let value = QueryResult {
        value: Some(QueryResultValue::Call(DVal::ReflectiveKey {
            scope: 300,
            field: f7,
        })),
        records: Vec::new(),
        ..QueryResult::default()
    };
    let bytes = wire_encode(&value).unwrap();
    assert_eq!(
        bytes,
        [0x82, 0x01, 0x90, 0x04, 0xc7, 0x05, 0x02, 0x92, 0xcd, 0x01, 0x2c, 0x07,]
    );

    // The decoded outer numeric shape is exactly the one-member map with the
    // raw EXT at member 4, and request-directed CALL resolution succeeds.
    let mut decoded = wire_decode::<QueryResult>(&bytes).unwrap();
    assert_eq!(decoded.records, Vec::new());
    assert_eq!(
        decoded.value,
        Some(QueryResultValue::Unresolved(rmpv::Value::Ext(
            2,
            vec![0x92, 0xcd, 0x01, 0x2c, 0x07]
        )))
    );
    decoded
        .resolve_value(QueryResultValueKind::Call)
        .expect("reflective CALL value resolves");
    assert_eq!(
        decoded.value,
        Some(QueryResultValue::Call(DVal::ReflectiveKey {
            scope: 300,
            field: f7,
        }))
    );

    // Executable operands stay refused in result values, and non-integer
    // inner-key scalars never gain the reflective meaning.
    let executable = QueryResult::with_value(QueryResultValue::Call(DVal::Executable(
        crate::read::filter::FilterValue::Param {
            slot: crate::read::BindingSlot(1),
        },
    )));
    assert!(wire_encode(&executable).is_err());
    let plain_int = [0x82, 0x01, 0x90, 0x04, 0x07];
    // §14: the request-directed Call outer map is the two-member
    // `{1: records, 4: value}` shape (`records` always present), so a bare
    // one-member `{4: 7}` frame is never a legal QueryResult encoding.
    let mut resolved_plain = wire_decode::<QueryResult>(&plain_int).unwrap();
    assert_eq!(resolved_plain.records, Vec::<QueryRecord>::new());
    resolved_plain
        .resolve_value(QueryResultValueKind::Call)
        .unwrap();
    assert_eq!(
        resolved_plain.value,
        Some(QueryResultValue::Call(DVal::Int(7)))
    );
}

#[test]
fn query_result_value_resolution_is_request_directed() {
    let absent = QueryResult::default();
    let absent_decoded = wire_decode::<QueryResult>(&wire_encode(&absent).unwrap()).unwrap();
    assert_eq!(absent_decoded.value, None);

    let present_nil = QueryResult::with_value(QueryResultValue::Call(DVal::Null));
    let encoded_nil = wire_encode(&present_nil).unwrap();
    let mut decoded_nil = wire_decode::<QueryResult>(&encoded_nil).unwrap();
    // §14: `None` and `Some(Unresolved(Nil))` remain distinct on the wire.
    // The production `nil_preserving_query_result_value` field deserializer
    // preserves the encoded Nil as `Some(Unresolved(Nil))`, so this strict
    // assertion holds (former production mismatch is fixed).
    assert_eq!(
        decoded_nil.value,
        Some(QueryResultValue::Unresolved(rmpv::Value::Nil))
    );
    decoded_nil
        .resolve_value(QueryResultValueKind::Call)
        .unwrap();
    assert_eq!(decoded_nil.value, Some(QueryResultValue::Call(DVal::Null)));

    let mut unresolved = QueryResult::with_value(QueryResultValue::Unresolved(
        rmpv::Value::String("answer".into()),
    ));
    let original = unresolved.clone();
    assert!(wire_encode(&unresolved).is_err());
    assert!(unresolved
        .resolve_value(QueryResultValueKind::Grant)
        .is_err());
    assert_eq!(unresolved, original);

    let mut typed_call =
        QueryResult::with_value(QueryResultValue::Call(DVal::String("answer".into())));
    assert!(typed_call
        .resolve_value(QueryResultValueKind::Grant)
        .is_err());
}
