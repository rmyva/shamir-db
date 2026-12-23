//! SDK conformance tests for the guest `db_touch_fields`
//! `DictionarySnapshot` contract: reply shape, request-order merge,
//! sparse watermark semantics, and flat fault mapping.

#![cfg(feature = "query-builder")]

use crate::dictionary::FieldScope;
use crate::error::ErrorKind;
use crate::host_imports::{with_native_imports, NativeReply};
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::shamir_query_types::read::{FieldId, ScopeTable};
use shamir_query_builder::shamir_query_types::wire::codec::wire_encode;
use shamir_query_builder::shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_query_builder::write::DictionarySnapshot;

const INC: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

fn fixture_snapshot() -> DictionarySnapshot {
    DictionarySnapshot {
        repo: "main".to_string(),
        inc: INC,
        watermark: 3,
        pairs: vec![(1, "n".to_string()), (2, "label".to_string())],
    }
}

fn fixture_scope() -> FieldScope {
    FieldScope {
        dict: LocalFieldDictionary::from_snapshot(fixture_snapshot()).expect("fixture dictionary"),
        scope: ScopeTable {
            repo: "main".to_string(),
            incarnation: INC.to_vec(),
        },
    }
}

fn snapshot_reply(watermark: u64, pairs: &[(u64, &str)]) -> Vec<u8> {
    DictionarySnapshot {
        repo: "main".to_string(),
        inc: INC,
        watermark,
        pairs: pairs
            .iter()
            .map(|(id, name)| (*id, (*name).to_string()))
            .collect(),
    }
    .encode()
    .expect("encode snapshot reply")
}

fn unchanged(scope: &FieldScope) -> bool {
    scope.dict
        == LocalFieldDictionary::from_snapshot(fixture_snapshot()).expect("fixture dictionary")
}

#[test]
fn touch_rejects_a_legacy_bare_ids_array_reply() {
    let legacy = rmp_serde::to_vec(&[9u64]).expect("encode bare ids array");
    let mut scope = fixture_scope();
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_touch_fields");
            NativeReply::Raw(legacy.clone())
        },
        || {
            let error = scope.touch(&["x"]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(
                error.message().contains("decode dictionary reply"),
                "{}",
                error.message()
            );
            assert!(unchanged(&scope));
            assert_eq!(scope.dict.watermark(), 3);
        },
    );
}

#[test]
fn touch_accepts_existing_and_newly_minted_names_in_one_reply() {
    let reply = snapshot_reply(4, &[(1, "n"), (4, "x")]);
    let mut scope = fixture_scope();
    with_native_imports(
        move |operation, table, request| {
            assert_eq!(operation, "db_touch_fields");
            assert_eq!(table, "");
            let names: Vec<String> = rmp_serde::from_slice(request).expect("decode touch names");
            assert_eq!(names, vec!["n", "x"]);
            NativeReply::Raw(reply.clone())
        },
        || {
            scope.touch(&["n", "x"]).expect("touch");
            assert_eq!(
                FieldResolver::field(&scope.dict, "n").expect("n"),
                FieldId::new(1).unwrap()
            );
            assert_eq!(
                FieldResolver::field(&scope.dict, "x").expect("x"),
                FieldId::new(4).unwrap()
            );
            // Sparse touch does not claim completeness.
            assert_eq!(scope.dict.watermark(), 3);
            assert_eq!(
                FieldResolver::field(&scope.dict, "label").expect("label"),
                FieldId::new(2).unwrap()
            );
        },
    );
}

#[test]
fn touch_refuses_a_duplicate_id_pair_without_merging() {
    let reply = snapshot_reply(3, &[(9, "x"), (9, "y")]);
    let mut scope = fixture_scope();
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_touch_fields");
            NativeReply::Raw(reply.clone())
        },
        || {
            let error = scope.touch(&["x", "y"]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(
                error.message().contains("already bound"),
                "{}",
                error.message()
            );
            assert!(unchanged(&scope));
            assert!(FieldResolver::field(&scope.dict, "x").is_err());
            assert!(FieldResolver::field(&scope.dict, "y").is_err());
        },
    );
}

#[test]
fn touch_refuses_a_conflicting_pair_for_a_held_spelling() {
    let reply = snapshot_reply(3, &[(7, "n")]);
    let mut scope = fixture_scope();
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_touch_fields");
            NativeReply::Raw(reply.clone())
        },
        || {
            let error = scope.touch(&["n"]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(
                error.message().contains("conflicting"),
                "{}",
                error.message()
            );
            assert!(unchanged(&scope));
            assert_eq!(
                FieldResolver::field(&scope.dict, "n").expect("n"),
                FieldId::new(1).unwrap()
            );
            assert!(scope.dict.name(FieldId::new(7).unwrap()).is_none());
        },
    );
}

#[test]
fn touch_refuses_wrong_reply_order() {
    let reply = snapshot_reply(3, &[(9, "y"), (10, "x")]);
    let mut scope = fixture_scope();
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_touch_fields");
            NativeReply::Raw(reply.clone())
        },
        || {
            let error = scope.touch(&["x", "y"]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(
                error.message().contains("request order"),
                "{}",
                error.message()
            );
            assert!(unchanged(&scope));
        },
    );
}

#[test]
fn touch_refuses_a_missing_pair() {
    let reply = snapshot_reply(3, &[(9, "x")]);
    let mut scope = fixture_scope();
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_touch_fields");
            NativeReply::Raw(reply.clone())
        },
        || {
            let error = scope.touch(&["x", "y"]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(
                error.message().contains("cardinality"),
                "{}",
                error.message()
            );
            assert!(unchanged(&scope));
        },
    );
}

#[test]
fn touch_refuses_an_extra_duplicate_pair() {
    let reply = snapshot_reply(3, &[(9, "x"), (9, "x")]);
    let mut scope = fixture_scope();
    with_native_imports(
        move |operation, _, _| {
            assert_eq!(operation, "db_touch_fields");
            NativeReply::Raw(reply.clone())
        },
        || {
            let error = scope.touch(&["x"]).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert!(
                error.message().contains("cardinality"),
                "{}",
                error.message()
            );
            assert!(unchanged(&scope));
        },
    );
}

#[test]
fn touch_sparse_reply_above_watermark_gap_keeps_watermark_until_complete_refresh() {
    let mut scope = fixture_scope();
    with_native_imports(
        |operation, table, _| {
            assert_eq!(table, "");
            match operation {
                "db_touch_fields" => NativeReply::Raw(snapshot_reply(10, &[(10, "x")])),
                "db_refresh" => NativeReply::Raw(snapshot_reply(
                    10,
                    &[
                        (4, "a"),
                        (5, "b"),
                        (6, "c"),
                        (7, "d"),
                        (8, "e"),
                        (9, "f"),
                        (10, "x"),
                    ],
                )),
                other => panic!("unexpected operation {other}"),
            }
        },
        || {
            scope.touch(&["x"]).expect("sparse touch");
            assert_eq!(
                FieldResolver::field(&scope.dict, "x").expect("x"),
                FieldId::new(10).unwrap()
            );
            // Sparse touch must not advance the watermark past unreceived ids 4..9.
            assert_eq!(scope.dict.watermark(), 3);
            scope.refresh().expect("complete refresh");
            assert_eq!(scope.dict.watermark(), 10);
            for (id, name) in [
                (4u64, "a"),
                (5, "b"),
                (6, "c"),
                (7, "d"),
                (8, "e"),
                (9, "f"),
            ] {
                assert_eq!(
                    FieldResolver::field(&scope.dict, name).expect(name),
                    FieldId::new(id).unwrap()
                );
            }
            assert_eq!(
                FieldResolver::field(&scope.dict, "x").expect("x"),
                FieldId::new(10).unwrap()
            );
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
fn touch_fault_replies_keep_access_denied_quota_and_internal_codes() {
    for code in [
        WireFaultCode::AccessDenied,
        WireFaultCode::InternerQuotaExceeded,
        WireFaultCode::Internal,
    ] {
        let fault = wire_encode(&WireFault::code(code)).expect("encode flat fault reply");
        let mut scope = fixture_scope();
        with_native_imports(
            move |operation, _, _| {
                assert_eq!(operation, "db_touch_fields");
                NativeReply::Raw(fault.clone())
            },
            || {
                let error = scope.touch(&["x"]).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::Host);
                let expected = format!("db fault {} ({})", code as u64, code.label());
                assert!(
                    error.message().contains(&expected),
                    "expected {expected:?} in {:?}",
                    error.message()
                );
                assert!(unchanged(&scope));
                assert!(FieldResolver::field(&scope.dict, "x").is_err());
                assert_eq!(scope.dict.watermark(), 3);
            },
        );
    }
}
