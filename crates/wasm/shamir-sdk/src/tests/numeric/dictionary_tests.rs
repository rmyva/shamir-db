//! Guest field-dictionary tests (FKD1 lane 6): snapshot load, flat fault
//! mapping, touch, refresh, and scoped builder translation through the
//! native import seam.

#![cfg(feature = "query-builder")]

use crate::api::db::batch_request;
use crate::dictionary::FieldScope;
use crate::error::ErrorKind;
use crate::host_imports::{with_native_imports, NativeReply};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_builder::shamir_collections::{new_map, TMap};
use shamir_query_builder::shamir_query_types::read::FieldId;
use shamir_query_builder::shamir_query_types::read::{
    OpSlot, QueryRecord, QueryResult, ScopeTable,
};
use shamir_query_builder::shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_builder::shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_query_builder::shamir_query_types::write::DVal;
use shamir_query_builder::write::{DictionarySnapshot, SlotLabels};
use std::rc::Rc;

fn fixture_snapshot(repo: &str) -> DictionarySnapshot {
    DictionarySnapshot {
        repo: repo.to_owned(),
        inc: [0u8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        watermark: 3,
        pairs: vec![(1, "n".into()), (2, "label".into())],
    }
}

#[test]
fn load_builds_dictionary_and_scope_from_the_snapshot() {
    let snapshot = fixture_snapshot("main");
    let bytes = snapshot.encode().expect("encode snapshot");
    with_native_imports(
        move |operation, table, request| {
            assert_eq!(operation, "db_dictionary");
            assert_eq!(table, "");
            assert!(request.is_empty(), "dump carries no guest payload");
            NativeReply::Raw(bytes.clone())
        },
        || {
            let scope = FieldScope::load("main").expect("snapshot load");
            assert_eq!(scope.scope.repo, "main");
            assert_eq!(scope.scope.incarnation, snapshot.inc.to_vec());
            assert_eq!(scope.dict.watermark(), 3);
            assert_eq!(
                FieldResolver::field(&scope.dict, "n").expect("n"),
                FieldId::new(1).unwrap()
            );
            assert_eq!(
                FieldResolver::field(&scope.dict, "label").expect("label"),
                FieldId::new(2).unwrap()
            );
        },
    );
}

#[test]
fn flat_numeric_fault_maps_to_a_guest_error_through_the_shared_table() {
    let fault =
        wire_encode(&WireFault::code(WireFaultCode::AccessDenied)).expect("encode flat fault");
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_dictionary");
            NativeReply::Raw(fault.clone())
        },
        || {
            let error = FieldScope::load("main").unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Host);
            assert!(
                error.message().contains("db fault 3 (access_denied)"),
                "numeric code surfaced: {}",
                error.message()
            );
        },
    );
}

#[test]
fn malformed_dictionary_reply_fails_closed() {
    with_native_imports(
        |operation, _, _| {
            assert_eq!(operation, "db_dictionary");
            NativeReply::Raw(vec![0x81, 0xa1])
        },
        || {
            assert_eq!(
                FieldScope::load("main").unwrap_err().kind(),
                ErrorKind::Codec
            );
        },
    );
}

#[test]
fn touch_merges_minted_ids_in_request_order() {
    let snapshot = fixture_snapshot("main");
    let mut scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: snapshot.inc.to_vec(),
        },
    };
    let reply = DictionarySnapshot {
        repo: "main".into(),
        inc: snapshot.inc,
        watermark: 3,
        pairs: vec![(9, "x".into()), (4, "extra".into())],
    }
    .encode()
    .expect("encode touch reply");
    with_native_imports(
        move |operation, table, request| {
            assert_eq!(operation, "db_touch_fields");
            assert_eq!(table, "");
            let names: Vec<String> = rmp_serde::from_slice(request).expect("decode touch names");
            assert_eq!(names, vec!["x", "extra"]);
            NativeReply::Raw(reply.clone())
        },
        || {
            scope.touch(&["x", "extra"]).expect("touch");
            assert_eq!(
                FieldResolver::field(&scope.dict, "x").expect("x"),
                FieldId::new(9).unwrap()
            );
            assert_eq!(
                FieldResolver::field(&scope.dict, "extra").expect("extra"),
                FieldId::new(4).unwrap()
            );
            // Sparse touch never raises the contiguous watermark.
            assert_eq!(scope.dict.watermark(), 3);
        },
    );
}

#[test]
fn touch_deduplicates_names_and_keeps_request_order() {
    let snapshot = fixture_snapshot("main");
    let mut scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: snapshot.inc.to_vec(),
        },
    };
    let reply = DictionarySnapshot {
        repo: "main".into(),
        inc: snapshot.inc,
        watermark: 3,
        pairs: vec![(9, "x".into()), (4, "extra".into())],
    }
    .encode()
    .expect("encode touch reply");
    with_native_imports(
        move |operation, table, request| {
            assert_eq!(operation, "db_touch_fields");
            assert_eq!(table, "");
            let names: Vec<String> = rmp_serde::from_slice(request).expect("decode touch names");
            assert_eq!(names, vec!["x", "extra"]);
            NativeReply::Raw(reply.clone())
        },
        || {
            scope.touch(&["x", "x", "extra"]).expect("touch");
            assert_eq!(
                FieldResolver::field(&scope.dict, "x").expect("x"),
                FieldId::new(9).unwrap()
            );
            assert_eq!(
                FieldResolver::field(&scope.dict, "extra").expect("extra"),
                FieldId::new(4).unwrap()
            );
            assert_eq!(scope.dict.watermark(), 3);
        },
    );
}

#[test]
fn touch_refuses_an_incarnation_mismatch() {
    let fixture = fixture_snapshot("main");
    let mut scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: fixture.inc.to_vec(),
        },
    };
    let mut other_inc = fixture.inc;
    other_inc[0] ^= 0xff;
    let reply = DictionarySnapshot {
        repo: "main".into(),
        inc: other_inc,
        watermark: 3,
        pairs: vec![(9, "x".into())],
    }
    .encode()
    .expect("encode touch reply");
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_touch_fields");
            NativeReply::Raw(reply.clone())
        },
        || {
            let error = scope.touch(&["x"]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(
                error.message().contains("incarnation"),
                "{}",
                error.message()
            );
            assert!(FieldResolver::field(&scope.dict, "x").is_err());
        },
    );
}

#[test]
fn touch_refuses_a_regressed_watermark() {
    let fixture = fixture_snapshot("main");
    let mut scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: fixture.inc.to_vec(),
        },
    };
    let reply = DictionarySnapshot {
        repo: "main".into(),
        inc: fixture.inc,
        watermark: 2,
        pairs: vec![(9, "x".into())],
    }
    .encode()
    .expect("encode touch reply");
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_touch_fields");
            NativeReply::Raw(reply.clone())
        },
        || {
            let error = scope.touch(&["x"]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(error.message().contains("watermark"), "{}", error.message());
            assert!(FieldResolver::field(&scope.dict, "x").is_err());
            assert_eq!(scope.dict.watermark(), 3);
        },
    );
}

#[test]
fn touch_refuses_a_zero_id_and_does_not_merge() {
    let fixture = fixture_snapshot("main");
    let mut scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: fixture.inc.to_vec(),
        },
    };
    let reply = DictionarySnapshot {
        repo: "main".into(),
        inc: fixture.inc,
        watermark: 3,
        pairs: vec![(0, "x".into())],
    }
    .encode()
    .expect("encode touch reply");
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_touch_fields");
            NativeReply::Raw(reply.clone())
        },
        || {
            let error = scope.touch(&["x"]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(error.message().contains("zero id"), "{}", error.message());
            assert!(FieldResolver::field(&scope.dict, "x").is_err());
        },
    );
}

#[test]
fn refresh_applies_entries_above_the_watermark() {
    let mut scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: fixture_snapshot("main").inc.to_vec(),
        },
    };
    let mut delta = fixture_snapshot("main");
    delta.watermark = 4;
    delta.pairs.push((3, "late".into()));
    let bytes = delta.encode().expect("encode refresh payload");
    with_native_imports(
        move |operation, _, request| {
            assert_eq!(operation, "db_refresh");
            // since = local watermark, carried as an i64 cell in the request
            // — undecodable payload, asserted by absence here.
            assert!(request.is_empty());
            NativeReply::Raw(bytes.clone())
        },
        || {
            scope.refresh().expect("refresh");
            assert_eq!(scope.dict.watermark(), 4);
            assert_eq!(
                FieldResolver::field(&scope.dict, "late").expect("late"),
                FieldId::new(3).unwrap()
            );
        },
    );
}

#[test]
fn refresh_refuses_an_incarnation_mismatch_without_updating_the_scope() {
    let fixture = fixture_snapshot("main");
    let original_inc = fixture.inc.to_vec();
    let mut scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: original_inc.clone(),
        },
    };
    let mut delta = fixture_snapshot("main");
    delta.inc[0] ^= 0xff;
    let bytes = delta.encode().expect("encode refresh payload");
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_refresh");
            NativeReply::Raw(bytes.clone())
        },
        || {
            let error = scope.refresh().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(
                error.message().contains("incarnation"),
                "{}",
                error.message()
            );
            assert_eq!(scope.scope.incarnation, original_inc);
            assert_eq!(
                scope.dict,
                LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
                    .expect("fixture dictionary")
            );
        },
    );
}

#[test]
fn refresh_refuses_a_regressed_watermark() {
    let fixture = fixture_snapshot("main");
    let original_inc = fixture.inc.to_vec();
    let mut scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: original_inc.clone(),
        },
    };
    let mut delta = fixture_snapshot("main");
    delta.watermark = 2;
    delta.pairs.push((3, "late".into()));
    let bytes = delta.encode().expect("encode refresh payload");
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_refresh");
            NativeReply::Raw(bytes.clone())
        },
        || {
            let error = scope.refresh().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(error.message().contains("watermark"), "{}", error.message());
            assert_eq!(scope.scope.incarnation, original_inc);
            assert_eq!(
                scope.dict,
                LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
                    .expect("fixture dictionary")
            );
        },
    );
}

#[test]
fn refresh_refuses_a_zero_id_entry() {
    let fixture = fixture_snapshot("main");
    let original_inc = fixture.inc.to_vec();
    let mut scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: original_inc.clone(),
        },
    };
    let mut delta = fixture_snapshot("main");
    delta.watermark = 4;
    delta.pairs = vec![(0, "bad".into())];
    let bytes = delta.encode().expect("encode refresh payload");
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_refresh");
            NativeReply::Raw(bytes.clone())
        },
        || {
            let error = scope.refresh().unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(
                error.message().contains("nonzero") || error.message().contains("id"),
                "{}",
                error.message()
            );
            assert_eq!(scope.scope.incarnation, original_inc);
            assert_eq!(
                scope.dict,
                LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
                    .expect("fixture dictionary")
            );
        },
    );
}

#[test]
fn named_rows_decode_kf_keys_through_the_reverse_dictionary() {
    let scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: Vec::new(),
        },
    };
    let mut fields: TMap<FieldId, DVal> = new_map();
    fields.insert(FieldId::new(1).unwrap(), DVal::Int(41));
    fields.insert(FieldId::new(2).unwrap(), DVal::String("legacy".into()));
    let record = QueryRecord::Full(DVal::Map(fields), None);
    let mut results: TMap<OpSlot, QueryResult> = new_map();
    results.insert(OpSlot(0), QueryResult::records_only(vec![record]));
    let resp = shamir_query_builder::BatchResponse::default()
        .with_id(7)
        .with_results(results)
        .with_execution_plan(vec![vec![OpSlot(0)]])
        .with_edge_provenance(new_map())
        .with_execution_time_us(7)
        .with_transaction(None)
        .with_interner_delta(new_map());
    let labels: SlotLabels = new_map();
    let rows = scope
        .named_rows(&resp, OpSlot(0), &labels)
        .expect("named rows");
    assert_eq!(
        rows,
        vec![crate::Value::Map(vec![
            ("n".into(), crate::Value::Int(41)),
            ("label".into(), crate::Value::Str("legacy".into())),
        ])]
    );
}

#[test]
fn unknown_result_slot_is_a_codec_error() {
    let scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: Vec::new(),
        },
    };
    let resp = shamir_query_builder::BatchResponse::default()
        .with_id(7)
        .with_results(new_map())
        .with_execution_plan(Vec::new())
        .with_edge_provenance(new_map())
        .with_execution_time_us(7)
        .with_transaction(None)
        .with_interner_delta(new_map());
    let labels: SlotLabels = new_map();
    assert_eq!(
        scope
            .named_rows(&resp, OpSlot(0), &labels)
            .unwrap_err()
            .kind(),
        ErrorKind::Codec
    );
}

#[test]
fn scoped_builder_request_carries_the_numeric_scope_and_slots() {
    let scope = FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot("main"))
            .expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".into(),
            incarnation: fixture_snapshot("main").inc.to_vec(),
        },
    };
    let expected_scope = scope.scope.clone();
    let dict = scope.dict.clone();
    let mut b = Batch::new();
    b.id(7);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "rows",
        Query::from("items")
            .with_scope(Rc::new(dict))
            .where_gte("n", 2_i64),
    )
    .expect("scoped registration");
    let req = batch_request(&b).expect("numeric request");
    assert_eq!(req.id, 7);
    assert_eq!(req.scopes, vec![expected_scope]);
    assert!(
        req.queries.contains_key(&OpSlot(0)),
        "op slots are numeric, never alias strings"
    );
    let bytes = wire_encode(&req).expect("numeric encode");
    let decoded: shamir_query_builder::BatchRequest =
        wire_decode(&bytes).expect("numeric round trip");
    assert_eq!(decoded, req);
    // The response decode helper walks `results` by slot, not by alias.
    assert_eq!(decoded.queries.len(), req.queries.len());
}

#[test]
fn new_m1_fault_codes_map_to_host_db_faults_with_canonical_labels() {
    for code in [
        WireFaultCode::UnknownDb,
        WireFaultCode::UnknownRepo,
        WireFaultCode::UnknownTable,
        WireFaultCode::CursorNotFound,
        WireFaultCode::TableRenameInProgress,
        WireFaultCode::ResultTooLarge,
    ] {
        let error = crate::dictionary::fault_error(&WireFault::code(code));
        assert_eq!(error.kind(), ErrorKind::Host);
        assert!(
            error
                .message()
                .contains(&format!("db fault {} ({})", code as u64, code.label())),
            "new code {} must keep its numeric code and canonical label: {}",
            code as u64,
            error.message()
        );
    }
}
