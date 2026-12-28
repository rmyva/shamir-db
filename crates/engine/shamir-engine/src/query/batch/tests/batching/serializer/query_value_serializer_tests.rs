//! Contract test for the direct `Serialize` → [`QueryValue`] conversion (F5).
//!
//! The pre-F5 oracle (`rmp_serde::to_vec_named` → `from_slice::<QueryValue>`)
//! is dead: `QueryRecord::Direct`/`Inserted`/`IdBytes` rows are local-only and
//! now REFUSE serialization, and the numeric-keyed record envelopes
//! (`{24: {0: value}}`, …) cannot decode into a string-keyed `QueryValue` via
//! a msgpack round-trip. Each test therefore asserts `to_query_value` against
//! an explicit expected `QueryValue` tree:
//! - `Direct`/`Inserted`/`IdBytes` rows → `Err` (the serializer propagates the
//!   `Serialize` refusal from `QueryRecord`),
//! - numeric rows → the numeric envelope with unsigned member keys
//!   stringified (`"24"`, `"0"`),
//! - `skip_serializing_if` semantics for the optional `QueryResult` fields
//!   (`None`/empty/false omitted),
//! - the Unified u64 contract (`<= i64::MAX` → `Int`, above → `Big`).

use shamir_query_types::read::{
    ExplainPlan, FieldId, PaginationInfo, PlanType, QueryRecord, QueryResult, QueryStats,
};
use shamir_query_types::write::{ByteBuf, DVal, InsertedRecord};
use shamir_types::mpack;
use shamir_types::types::common::{new_map, new_set, TMap};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use shamir_types::codecs::basic::to_query_value;

// ── helpers ─────────────────────────────────────────────────────────────────

/// Build a `TMap<String, QueryResult>` from alias/result pairs.
fn results_map(
    pairs: impl IntoIterator<Item = (&'static str, QueryResult)>,
) -> TMap<String, QueryResult> {
    let mut m: TMap<String, QueryResult> = new_map();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    m
}

/// Minimal `QueryResult` (only `records`, everything else default/absent).
fn qr(records: Vec<QueryRecord>) -> QueryResult {
    QueryResult::records_only(records)
}

/// A string-keyed QueryValue map from pairs.
fn qmap(pairs: impl IntoIterator<Item = (&'static str, QueryValue)>) -> QueryValue {
    let mut m = new_map();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    QueryValue::Map(m)
}

/// The expected QueryValue tree for one numeric Result row
/// (`QueryRecord::Result(DVal::Int(n), None)` → `{"24": {"0": n}}`).
fn result_row(n: i64) -> QueryValue {
    qmap([("24", qmap([("0", QueryValue::Int(n))]))])
}

// ── edge cases: empty map, multiple aliases ─────────────────────────────────

#[test]
fn empty_results_map() {
    let m: TMap<String, QueryResult> = new_map();
    assert_eq!(
        to_query_value(&m).unwrap(),
        QueryValue::Map(new_map()),
        "an empty alias map converts to an empty QueryValue map"
    );
}

#[test]
fn two_aliases() {
    let m = results_map([
        ("users", qr(vec![QueryRecord::Result(DVal::Int(1), None)])),
        ("count", qr(vec![QueryRecord::Result(DVal::Int(7), None)])),
    ]);
    assert_eq!(
        to_query_value(&m).unwrap(),
        qmap([
            (
                "users",
                qmap([("records", QueryValue::List(vec![result_row(1)]))])
            ),
            (
                "count",
                qmap([("records", QueryValue::List(vec![result_row(7)]))])
            ),
        ]),
        "struct fields serialize by name; records carry numeric envelopes with \
         stringified member keys"
    );
}

// ── record variants: Direct / Inserted / IdBytes refuse serialization ────────

#[test]
fn direct_record_nested_shapes() {
    // Local-only rows: even simple scalar Direct records refuse serialization,
    // so the whole results-map conversion is an Err (the serializer
    // propagates QueryRecord's Serialize refusal).
    let m = results_map([("reads", qr(vec![QueryRecord::Result(DVal::Int(1), None)]))]);
    // Sanity: the numeric sibling row converts fine...
    assert!(to_query_value(&m).is_ok());
    // ...while a Direct row is refused.
    let refused = results_map([("reads", qr(vec![QueryRecord::Direct(mpack!(7))]))]);
    let err =
        to_query_value(&refused).expect_err("Direct rows are local-only and refuse serialization");
    assert!(
        err.to_string()
            .contains("Direct rows require numeric row encoding"),
        "unexpected refusal: {err}"
    );
}

#[test]
fn inserted_record_with_id_midpoint_interleave() {
    let mut fields = new_map();
    fields.insert("name".to_string(), QueryValue::Str("widget".into()));
    fields.insert("qty".to_string(), QueryValue::Int(42));
    fields.insert("_created".to_string(), QueryValue::Bool(true));
    let rec = QueryRecord::Inserted(InsertedRecord {
        id: Some(RecordId::system("rec-0001")),
        fields: QueryValue::Map(fields),
    });
    let m = results_map([("writes", qr(vec![rec]))]);
    let err =
        to_query_value(&m).expect_err("Inserted rows are local-only and refuse serialization");
    assert!(
        err.to_string()
            .contains("Inserted rows require numeric row encoding"),
        "unexpected refusal: {err}"
    );
}

#[test]
fn inserted_record_with_id_both_ends() {
    let front = QueryRecord::Inserted(InsertedRecord {
        id: Some(RecordId::system("rec-0002")),
        fields: mpack!({ "zzz": 1, "name": "x" }),
    });
    let back = QueryRecord::Inserted(InsertedRecord {
        id: Some(RecordId::system("rec-0003")),
        fields: mpack!({ "Aaa": 1, "_aaa": 2 }),
    });
    let m = results_map([("writes", qr(vec![front, back]))]);
    let err =
        to_query_value(&m).expect_err("Inserted rows are local-only and refuse serialization");
    assert!(
        err.to_string()
            .contains("Inserted rows require numeric row encoding"),
        "unexpected refusal: {err}"
    );
}

#[test]
fn inserted_record_without_id() {
    let rec = QueryRecord::Inserted(InsertedRecord {
        id: None,
        fields: mpack!({ "name": "widget", "qty": 42 }),
    });
    let m = results_map([("updates", qr(vec![rec]))]);
    let err =
        to_query_value(&m).expect_err("Inserted rows are local-only and refuse serialization");
    assert!(
        err.to_string()
            .contains("Inserted rows require numeric row encoding"),
        "unexpected refusal: {err}"
    );
}

#[test]
fn id_bytes_becomes_bin_not_null() {
    // IdBytes rows are opaque and refuse serialization outright — the message
    // names the refusal (this is NOT a silent Null coercion).
    let rec = QueryRecord::IdBytes(ByteBuf::from(vec![0x82u8, 0x01, 0xa3, b'a', b'b', b'c']));
    let m = results_map([("ids", qr(vec![rec]))]);
    let err = to_query_value(&m).expect_err("opaque id bytes refuse serialization");
    assert!(
        err.to_string()
            .contains("opaque id bytes are not numeric row records"),
        "unexpected refusal: {err}"
    );
}

// ── value-level coercions: Dec → Str, Big → Str, Set → List ──────────────────

#[test]
fn dec_big_set_coercions_match_round_trip() {
    // Value::Dec / Value::Big serialize as strings; Value::Set serializes as
    // a seq — the serializer drives the same Serialize impls, so the tree is
    // Str / Str / List. Tested directly on the value map (no QueryRecord).
    let mut tag_set = new_set::<QueryValue>();
    tag_set.insert(QueryValue::Int(1));
    tag_set.insert(QueryValue::Int(2));

    let mut price_map = new_map();
    price_map.insert(
        "price".to_string(),
        QueryValue::Dec(rust_decimal::Decimal::new(314, 2)),
    );
    price_map.insert(
        "big".to_string(),
        QueryValue::Big(num_bigint::BigInt::from(999_999_999_999_999_i64)),
    );
    price_map.insert("tags".to_string(), QueryValue::Set(tag_set));

    assert_eq!(
        to_query_value(&price_map).unwrap(),
        qmap([
            ("price", QueryValue::Str("3.14".to_string())),
            ("big", QueryValue::Str("999999999999999".to_string())),
            (
                "tags",
                QueryValue::List(vec![QueryValue::Int(1), QueryValue::Int(2)])
            ),
        ]),
        "Dec/Big land as strings and Set as a list"
    );
}

// ── skip_serializing_if: stats / pagination / value / explain / skipped ─────

#[test]
fn optional_fields_present() {
    // Every Option field present — confirms nested struct (stats / pagination
    // / explain) serialization by field name. Note: `value` cannot be
    // exercised here — since the field-id wire cutover it is
    // `Option<QueryResultValue>`, whose serialization is wire-mode-only
    // (`Unresolved` never serializes); the field is left `None`.
    let res = QueryResult::default()
        .with_records(vec![QueryRecord::Result(DVal::Int(1), None)])
        .set_stats(Some(QueryStats {
            index_used: Some("idx_users".to_string()),
            records_scanned: 100,
            records_returned: 10,
            execution_time_us: 500,
        }))
        .with_pagination(Some(PaginationInfo {
            total_count: Some(100),
            total_pages: Some(10),
            current_page: Some(1),
            page_size: Some(10),
            has_next: true,
            has_prev: false,
        }))
        .set_value(None)
        .set_explain(Some(ExplainPlan {
            plan_type: PlanType::IndexScan,
            index_used: Some("idx_users".to_string()),
            estimated_rows: Some(100),
        }))
        .with_skipped(false)
        .with_versions(None)
        .with_corrupt_records(vec![]);
    let m = results_map([("full", res)]);
    let new = to_query_value(&m).expect("numeric rows convert");
    assert_eq!(
        &new["full"]["records"][0],
        &result_row(1),
        "records carry the numeric envelope"
    );
    assert_eq!(
        &new["full"]["stats"]["records_scanned"],
        &QueryValue::Int(100),
        "stats serialize by field name"
    );
    assert_eq!(
        &new["full"]["stats"]["index_used"],
        &QueryValue::Str("idx_users".to_string()),
        "stats.index_used serializes as a string"
    );
    assert_eq!(
        &new["full"]["pagination"]["total_count"],
        &QueryValue::Int(100),
        "pagination.total_count serializes as an int"
    );
    assert_eq!(
        &new["full"]["explain"]["plan_type"],
        &QueryValue::Str("IndexScan".to_string()),
        "unit enum variants serialize as variant-name strings"
    );
    assert_eq!(
        &new["full"]["explain"]["estimated_rows"],
        &QueryValue::Int(100),
        "explain.estimated_rows serializes as an int"
    );
    assert!(
        !matches!(&new["full"], QueryValue::Map(inner) if inner.contains_key("skipped")),
        "skipped=false must be absent"
    );
    assert!(
        !matches!(&new["full"], QueryValue::Map(inner) if inner.contains_key("value")),
        "value=None must be absent"
    );
}

#[test]
fn optional_fields_absent() {
    // All Option fields None — confirms `skip_serializing_if = "Option::is_none"`
    // OMITS them (a None field must NOT appear as a null-valued key).
    let res = QueryResult::records_only(vec![QueryRecord::Result(DVal::Int(1), None)]);
    let m = results_map([("bare", res)]);
    // Directly confirm the QueryResult-as-map has ONLY the "records" key
    // (skipped=false is omitted too).
    let new = to_query_value(&m).expect("new ok");
    match &new["bare"] {
        QueryValue::Map(inner) => {
            let keys: Vec<&String> = inner.keys().collect();
            assert_eq!(
                keys,
                vec!["records"],
                "None fields + skipped=false must be absent"
            );
        }
        other => panic!("expected Map for QueryResult, got {other:?}"),
    }
}

#[test]
fn skipped_true_emitted() {
    // skip_serializing_if = "std::ops::Not::not": skipped=false is OMITTED,
    // skipped=true is EMITTED. Confirms the serializer matches, not just
    // "represents bool correctly".
    let res_false = QueryResult::records_only(Vec::new());
    let res_true = QueryResult::default()
        .with_records(Vec::new())
        .set_stats(None)
        .with_pagination(None)
        .set_value(None)
        .set_explain(None)
        .with_skipped(true)
        .with_versions(None)
        .with_corrupt_records(Vec::new())
        .with_op_id(None);
    let m = results_map([("a", res_false), ("b", res_true)]);
    let new = to_query_value(&m).expect("new ok");
    assert!(
        !matches!(&new["a"], QueryValue::Map(m) if m.contains_key("skipped")),
        "skipped=false must be absent"
    );
    assert!(
        matches!(&new["b"], QueryValue::Map(m) if m.get("skipped") == Some(&QueryValue::Bool(true))),
        "skipped=true must be present as Bool(true)"
    );
}

// ── combined kitchen-sink shape ─────────────────────────────────────────────

#[test]
fn kitchen_sink() {
    // One alias with a mix of numeric record variants + all optional fields,
    // plus a second alias — a single input exercising every branch at once.
    let rich = QueryResult::default()
        .with_records(vec![
            QueryRecord::Result(DVal::Int(1), None),
            QueryRecord::Result(DVal::Int(2), None),
            QueryRecord::Full(map_dval(), None),
        ])
        .set_stats(Some(QueryStats {
            index_used: None,
            records_scanned: 5,
            records_returned: 5,
            execution_time_us: 1234,
        }))
        .with_pagination(Some(PaginationInfo {
            total_count: None,
            total_pages: None,
            current_page: None,
            page_size: Some(5),
            has_next: false,
            has_prev: true,
        }))
        .set_value(None)
        .set_explain(Some(ExplainPlan {
            plan_type: PlanType::FullScan,
            index_used: None,
            estimated_rows: None,
        }))
        .with_skipped(false)
        .with_versions(None)
        .with_corrupt_records(vec![]);
    let simple = qr(vec![QueryRecord::Result(DVal::Int(7), None)]);
    let m = results_map([("rich", rich), ("simple", simple)]);
    let new = to_query_value(&m).expect("numeric rows convert");

    // Result rows: {24: {0: n}}.
    assert_eq!(&new["rich"]["records"][0], &result_row(1));
    assert_eq!(&new["rich"]["records"][1], &result_row(2));
    assert_eq!(&new["simple"]["records"][0], &result_row(7));

    // Full row: the DVal map is BIN-wrapped under {22: {0: <bin>}} — the
    // payload is opaque at the QueryValue level, so only assert the envelope
    // keys and the Bin variant.
    let full = &new["rich"]["records"][2];
    match full {
        QueryValue::Map(inner) if inner.len() == 1 => match inner.get("22") {
            Some(QueryValue::Map(payload)) => match payload.get("0") {
                Some(QueryValue::Bin(_)) => {}
                other => panic!("Full row payload must be Bin, got {other:?}"),
            },
            other => panic!("Full row must be {{\"22\": {{\"0\": …}}}}, got {other:?}"),
        },
        other => panic!("Full row must be a one-entry numeric envelope, got {other:?}"),
    }

    // Optional metadata by field name.
    assert_eq!(
        &new["rich"]["stats"]["execution_time_us"],
        &QueryValue::Int(1234)
    );
    assert_eq!(&new["rich"]["pagination"]["page_size"], &QueryValue::Int(5));
    assert_eq!(
        &new["rich"]["explain"]["plan_type"],
        &QueryValue::Str("FullScan".to_string())
    );
}

/// A minimal valid `DVal::Map` row payload for a Full record.
fn map_dval() -> DVal {
    let mut m = new_map();
    m.insert(FieldId::new(1).expect("nonzero field id"), DVal::Int(9));
    DVal::Map(m)
}

// ── F-8 (#798): serialize_u64 must promote to Big above i64::MAX ──────────────

#[test]
fn u64_fits_in_i64_stays_int() {
    // Values <= i64::MAX stay as Int — the unchanged half of the Unified u64
    // contract. Confirms the F-8 fix didn't alter the in-bounds behaviour.
    assert_eq!(
        to_query_value(&42u64).unwrap(),
        QueryValue::Int(42),
        "small u64 stays Int"
    );
    assert_eq!(
        to_query_value(&(i64::MAX as u64)).unwrap(),
        QueryValue::Int(i64::MAX),
        "i64::MAX boundary stays Int"
    );
}

#[test]
fn u64_above_i64_max_promotes_to_big() {
    // Values > i64::MAX promote losslessly to Big — the "Unified u64
    // contract". Before F-8 the plain `v as i64` cast silently sign-flipped
    // these (e.g. `u64::MAX` -> `Int(-1)`).
    let boundary = (i64::MAX as u64) + 1;
    assert_eq!(
        to_query_value(&boundary).unwrap(),
        QueryValue::Big(num_bigint::BigInt::from(boundary)),
        "i64::MAX + 1 promotes to Big"
    );
    assert_eq!(
        to_query_value(&u64::MAX).unwrap(),
        QueryValue::Big(num_bigint::BigInt::from(u64::MAX)),
        "u64::MAX promotes to Big (not Int(-1))"
    );

    // Exact numeric round-trip — the Big value's full magnitude is preserved,
    // not just its variant tag.
    match to_query_value(&u64::MAX).unwrap() {
        QueryValue::Big(b) => {
            assert_eq!(
                b.to_string(),
                u64::MAX.to_string(),
                "Big round-trips u64::MAX exactly"
            );
        }
        other => panic!("u64::MAX must promote to Big, got {other:?}"),
    }
}

#[test]
fn u64_overflow_field_promotes_in_real_stats_and_pagination() {
    // End-to-end: `QueryStats` / `PaginationInfo` carry raw `u64` counter
    // fields that flow through `serialize_u64`. With values > `i64::MAX` they
    // must promote to `Big` in the real `to_query_value` path — proving the
    // F-8 fix reaches the real call sites this serializer exists to serve.
    let res = QueryResult::default()
        .with_records(vec![QueryRecord::Result(DVal::Int(1), None)])
        .set_stats(Some(QueryStats {
            index_used: None,
            records_scanned: u64::MAX,
            records_returned: (i64::MAX as u64) + 1,
            // A u64 that still fits stays Int end-to-end.
            execution_time_us: 42,
        }))
        .with_pagination(Some(PaginationInfo {
            // `Option<u64>` field — `Some(u64::MAX)` must also promote.
            total_count: Some(u64::MAX),
            total_pages: None,
            current_page: None,
            page_size: Some(7),
            has_next: false,
            has_prev: false,
        }))
        .set_value(None)
        .set_explain(None)
        .with_skipped(false)
        .with_versions(None)
        .with_corrupt_records(vec![]);
    let m = results_map([("huge", res)]);

    // Directly confirm the promoted Big values land with exact magnitude in
    // the new path (not sign-flipped Ints), and that in-bounds u64 fields
    // stay Int.
    let new = to_query_value(&m).expect("new ok");
    assert_eq!(
        &new["huge"]["stats"]["records_scanned"],
        &QueryValue::Big(num_bigint::BigInt::from(u64::MAX)),
        "records_scanned=u64::MAX must promote to Big"
    );
    assert_eq!(
        &new["huge"]["stats"]["records_returned"],
        &QueryValue::Big(num_bigint::BigInt::from((i64::MAX as u64) + 1)),
        "records_returned=i64::MAX+1 must promote to Big"
    );
    assert_eq!(
        &new["huge"]["stats"]["execution_time_us"],
        &QueryValue::Int(42),
        "execution_time_us=42 stays Int"
    );
    assert_eq!(
        &new["huge"]["pagination"]["total_count"],
        &QueryValue::Big(num_bigint::BigInt::from(u64::MAX)),
        "pagination.total_count=u64::MAX must promote to Big"
    );
    assert_eq!(
        &new["huge"]["pagination"]["page_size"],
        &QueryValue::Int(7),
        "pagination.page_size=7 stays Int"
    );
}
